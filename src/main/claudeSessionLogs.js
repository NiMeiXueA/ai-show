// Read Claude Code request usage straight from the local transcripts
// (<claude config>/projects/<project>/<session>.jsonl, incl. subagent files and the
// Claude Desktop agent dirs found by sessionDetector.getClaudeProjectRoots()).
// Requests made with an official subscription login never pass through the cc-switch
// proxy, so this is the only local record of them. Rows are returned in the same shape
// as cc-switch's proxy_request_logs; request_id uses cc-switch's own "session:<msg id>"
// format so rows cc-switch already imported can be de-duplicated.
const fs = require('fs');
const path = require('path');

const MAX_FILES = 2000;
const fileCache = new Map(); // filePath -> { size, offset, remainder, reqStart: Map, rows: Map }

function getProjectRoots() {
  // lazy require: sessionDetector is large and may itself depend on other main modules
  const { getClaudeProjectRoots } = require('./sessionDetector');
  return getClaudeProjectRoots().map((r) => r.dir);
}

function listJsonlFiles(dir, minMtimeMs, out, depth = 0) {
  if (depth > 4) return out;
  let entries;
  try {
    entries = fs.readdirSync(dir, { withFileTypes: true });
  } catch {
    return out;
  }
  for (const e of entries) {
    if (out.length >= MAX_FILES) break;
    const full = path.join(dir, e.name);
    if (e.isDirectory()) {
      if (e.name === 'memory') continue;
      listJsonlFiles(full, minMtimeMs, out, depth + 1);
    } else if (e.isFile() && e.name.endsWith('.jsonl')) {
      try {
        const st = fs.statSync(full);
        if (st.mtimeMs >= minMtimeMs) out.push({ file: full, size: st.size });
      } catch {
        // file vanished
      }
    }
  }
  return out;
}

function readRange(file, from, to) {
  const len = to - from;
  if (len <= 0) return '';
  const fd = fs.openSync(file, 'r');
  try {
    const buf = Buffer.alloc(len);
    fs.readSync(fd, buf, 0, len, from);
    return buf.toString('utf8');
  } finally {
    fs.closeSync(fd);
  }
}

function applyLine(state, line) {
  if (!line || line.charCodeAt(0) !== 123 /* { */) return;
  // Cheap pre-filter: transcripts are mostly large user / tool-result entries.
  if (!line.includes('"type":"assistant"') && !line.includes('"type":"api-request"')) return;
  let o;
  try {
    o = JSON.parse(line);
  } catch {
    return;
  }
  const ts = Date.parse(o.timestamp);
  if (o.type === 'api-request') {
    if (o.id && Number.isFinite(ts)) state.reqStart.set(o.id, ts);
    return;
  }
  if (o.type !== 'assistant') return;
  const msg = o.message;
  const usage = msg?.usage;
  if (!msg?.id || !usage || !msg.model || msg.model === '<synthetic>') return;

  let row = state.rows.get(msg.id);
  if (!row) {
    const startTs = o.requestRef ? state.reqStart.get(o.requestRef) : undefined;
    const hasStart = Number.isFinite(startTs);
    row = {
      request_id: `session:${msg.id}`,
      provider_id: '_session',
      // cc-switch files Desktop-launched sessions under 'claude' too; matching it keeps a
      // request in the same bucket before and after cc-switch imports it.
      app_type: 'claude',
      model: msg.model,
      request_model: o.requestedModel || msg.model,
      input_token_semantics: 0,
      first_token_ms: null,
      latency_ms: null,
      duration_ms: null,
      status_code: 200,
      is_streaming: 1,
      created_at: Math.floor((hasStart ? startTs : ts) / 1000),
      data_source: 'claude_jsonl',
      _startTs: hasStart ? startTs : null,
    };
    // A transcript entry is written when a content block finishes, so this is the
    // time to the first finished block — an upper bound on the real TTFT.
    if (row._startTs && Number.isFinite(ts) && ts >= row._startTs) row.first_token_ms = ts - row._startTs;
    state.rows.set(msg.id, row);
  }
  // Later blocks of the same message repeat the usage; keep the last (final) values.
  row.input_tokens = Number(usage.input_tokens || 0);
  row.output_tokens = Number(usage.output_tokens || 0);
  row.cache_read_tokens = Number(usage.cache_read_input_tokens || 0);
  row.cache_creation_tokens = Number(usage.cache_creation_input_tokens || 0);
  if (row._startTs && Number.isFinite(ts) && ts >= row._startTs) row.latency_ms = ts - row._startTs;
}

// Incremental: only the bytes appended since the last call are parsed.
function syncFile(file, size) {
  let state = fileCache.get(file);
  if (!state || size < state.offset) {
    state = { offset: 0, remainder: '', reqStart: new Map(), rows: new Map() };
    fileCache.set(file, state);
  }
  if (size > state.offset) {
    const text = state.remainder + readRange(file, state.offset, size);
    const lines = text.split('\n');
    state.remainder = lines.pop(); // possibly half-written last line
    for (const line of lines) applyLine(state, line.trim());
    state.offset = size;
  }
  return state;
}

function findPrice(pricing, model) {
  if (!pricing || !model) return null;
  if (pricing.has(model)) return pricing.get(model);
  const base = model.replace(/\[.*\]$/, '').replace(/-\d{8}$/, '');
  if (pricing.has(base)) return pricing.get(base);
  // Antigravity reports thinking-level variants, e.g. gemini-4-hydrogen-medium
  const noEffort = base.replace(/-(minimal|low|medium|high|xhigh)$/, '');
  if (noEffort !== base && pricing.has(noEffort)) return pricing.get(noEffort);
  for (const [id, p] of pricing) {
    if (id.startsWith(`${base}-`)) return p;
  }
  return null;
}

/**
 * @param {object} opts
 * @param {number} opts.sinceSec          only rows created at/after this unix second
 * @param {Set<string>} [opts.skipIds]    request_ids already present in cc-switch
 * @param {Map<string, {input:number, output:number, cacheRead:number, cacheCreation:number}>} [opts.pricing]
 * @returns {Array<object>} rows shaped like proxy_request_logs, newest first
 */
function readClaudeSessionRequests({ sinceSec, skipIds = new Set(), pricing = null } = {}) {
  const files = [];
  for (const root of getProjectRoots()) listJsonlFiles(root, sinceSec * 1000, files);
  const live = new Set(files.map((f) => f.file));
  for (const k of fileCache.keys()) if (!live.has(k)) fileCache.delete(k);

  const seen = new Set();
  const out = [];
  for (const { file, size } of files) {
    let state;
    try {
      state = syncFile(file, size);
    } catch {
      continue;
    }
    for (const row of state.rows.values()) {
      if (row.created_at < sinceSec || skipIds.has(row.request_id) || seen.has(row.request_id)) continue;
      seen.add(row.request_id);
      const price = findPrice(pricing, row.model);
      const cost = price
        ? (row.input_tokens * price.input +
            row.output_tokens * price.output +
            row.cache_read_tokens * price.cacheRead +
            row.cache_creation_tokens * price.cacheCreation) /
          1e6
        : 0;
      const { _startTs, ...pub } = row;
      out.push({ ...pub, cost_usd: cost });
    }
  }
  return out.sort((a, b) => b.created_at - a.created_at);
}

module.exports = { readClaudeSessionRequests, findPrice };
