// Read Codex request usage straight from the local rollout files
// (~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl[.zst] and ~/.codex/archived_sessions).
// Rows are returned in the same shape as cc-switch's proxy_request_logs, with cc-switch's
// own request_id format "codex_session:thread-v1:<thread id>:<n>" (n = 1-based request
// number within the thread).
//
// Per request (one `token_usage_record` each):
//   start   = latest `token_count` event or user message before it (the request is sent
//             right after the previous tool output / the user's prompt)
//   TTFT    = first Reasoning / AgentMessage item's started_at_ms - start
//   latency = token_usage_record timestamp - start
// These reproduce cc-switch's numbers to the millisecond. Old rollouts (before
// token_usage_record existed) fall back to token_count usage without timings.
const fs = require('fs');
const os = require('os');
const path = require('path');
const zlib = require('zlib');
const { findPrice } = require('./claudeSessionLogs');

const MAX_FILES = 3000;
const MAX_REQUEST_MS = 30 * 60 * 1000;
// filePath -> parse state; .jsonl files are parsed incrementally, .zst ones whole (keyed by size+mtime)
const fileCache = new Map();

function getRoots() {
  const home = os.homedir();
  return [path.join(home, '.codex', 'sessions'), path.join(home, '.codex', 'archived_sessions')];
}

function listRollouts(dir, minMtimeMs, out, depth = 0) {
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
      listRollouts(full, minMtimeMs, out, depth + 1);
    } else if (e.isFile() && e.name.startsWith('rollout-') && (e.name.endsWith('.jsonl') || e.name.endsWith('.jsonl.zst'))) {
      try {
        const st = fs.statSync(full);
        if (st.mtimeMs >= minMtimeMs) out.push({ file: full, size: st.size, mtimeMs: st.mtimeMs });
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

// rollout-<time>-<id>.jsonl, or rollout-<time>-<parent id>_<sub-agent id>.jsonl for sub-agents,
// whose records still carry the parent's thread_id; cc-switch numbers them under the last id.
function threadIdFromFile(file) {
  const ids = path.basename(file).match(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi);
  return ids ? ids[ids.length - 1] : null;
}

function newState(file) {
  return {
    fileThreadId: threadIdFromFile(file),
    offset: 0,
    remainder: '',
    threadId: null,
    model: null,
    reqStart: null,
    startLocked: false,
    firstTok: null,
    recordCount: 0,
    rows: [], // from token_usage_record
    fallbackRows: [], // from token_count, used only if the file has no token_usage_record
    lastTotal: null,
  };
}

function usageRow(state, threadId, n, usage, ts) {
  return {
    request_id: `codex_session:thread-v1:${threadId}:${n}`,
    provider_id: '_codex_session',
    app_type: 'codex',
    model: state.model || 'unknown',
    request_model: state.model || 'unknown',
    input_tokens: Number(usage.input_tokens || 0),
    output_tokens: Number(usage.output_tokens || 0),
    cache_read_tokens: Number(usage.cached_input_tokens || 0),
    cache_creation_tokens: Number(usage.cache_write_input_tokens || 0),
    // input_tokens includes the cached part
    input_token_semantics: 1,
    first_token_ms: null,
    latency_ms: null,
    duration_ms: null,
    status_code: 200,
    is_streaming: 1,
    created_at: Math.floor(ts / 1000),
    data_source: 'codex_jsonl',
  };
}

function applyLine(state, line) {
  if (!line || line.charCodeAt(0) !== 123 /* { */) return;
  // Cheap pre-filter: skip the large tool-output / message bodies we don't need.
  if (
    !line.includes('"token_') &&
    !line.includes('"turn_context"') &&
    !line.includes('"session_meta"') &&
    !line.includes('"item_completed"') &&
    !line.includes('"task_started"') &&
    !line.includes('"role":"user"')
  ) {
    return;
  }
  let o;
  try {
    o = JSON.parse(line);
  } catch {
    return;
  }
  const ts = Date.parse(o.timestamp);
  const p = o.payload || {};
  switch (o.type) {
    case 'session_meta':
      state.threadId = state.threadId || p.id || p.session_id || null;
      return;
    case 'turn_context':
      if (p.model) state.model = p.model;
      return;
    case 'response_item':
      if (p.type === 'message' && p.role === 'user' && Number.isFinite(ts)) {
        state.reqStart = ts;
        state.firstTok = null;
        state.startLocked = true;
      }
      return;
    case 'event_msg':
      if (p.type === 'token_count') {
        // Only the first token_count after a request finished marks the next request's
        // start; later ones (rate-limit refreshes mid-request) must not move it.
        if (Number.isFinite(ts) && !state.startLocked) {
          state.reqStart = ts;
          state.firstTok = null;
          state.startLocked = true;
        }
        const info = p.info;
        if (info?.last_token_usage && info.total_token_usage) {
          const total = Number(info.total_token_usage.total_tokens || 0);
          if (total !== state.lastTotal) {
            state.lastTotal = total;
            state.fallbackRows.push({ usage: info.last_token_usage, ts });
          }
        }
      } else if (p.type === 'task_started') {
        if (Number.isFinite(ts)) {
          state.reqStart = ts;
          state.firstTok = null;
          state.startLocked = true;
        }
      } else if (p.type === 'item_completed') {
        const t = p.item?.type;
        const s = Number(p.started_at_ms);
        if ((t === 'Reasoning' || t === 'AgentMessage') && Number.isFinite(s) && state.reqStart && s >= state.reqStart) {
          if (state.firstTok === null || s < state.firstTok) state.firstTok = s;
        }
      }
      return;
    case 'token_usage_record': {
      if (!p.usage || !Number.isFinite(ts)) return;
      state.recordCount += 1;
      const row = usageRow(state, state.fileThreadId || p.thread_id || state.threadId || 'unknown', state.recordCount, p.usage, ts);
      // > 30 min means the start marker was missed (e.g. a resumed session): leave timings empty
      if (state.reqStart && ts >= state.reqStart && ts - state.reqStart <= MAX_REQUEST_MS) {
        row.latency_ms = ts - state.reqStart;
        if (state.firstTok !== null && state.firstTok <= ts) row.first_token_ms = state.firstTok - state.reqStart;
      }
      state.rows.push(row);
      state.firstTok = null;
      state.startLocked = false;
      return;
    }
    default:
  }
}

function applyText(state, text) {
  const lines = (state.remainder + text).split('\n');
  state.remainder = lines.pop(); // possibly half-written last line
  for (const line of lines) applyLine(state, line.trim());
}

function syncFile({ file, size, mtimeMs }) {
  let state = fileCache.get(file);
  if (file.endsWith('.zst')) {
    if (state && state.size === size && state.mtimeMs === mtimeMs) return state;
    state = newState(file);
    state.size = size;
    state.mtimeMs = mtimeMs;
    applyText(state, zlib.zstdDecompressSync(fs.readFileSync(file)).toString('utf8') + '\n');
    fileCache.set(file, state);
    return state;
  }
  if (!state || size < state.offset) {
    state = newState(file);
    fileCache.set(file, state);
  }
  if (size > state.offset) {
    applyText(state, readRange(file, state.offset, size));
    state.offset = size;
  }
  return state;
}

function fileRows(state) {
  if (state.recordCount > 0) return state.rows;
  const threadId = state.fileThreadId || state.threadId || 'unknown';
  return state.fallbackRows
    .filter((r) => Number.isFinite(r.ts))
    .map((r, i) => usageRow(state, threadId, i + 1, r.usage, r.ts));
}

/**
 * @param {object} opts
 * @param {number} opts.sinceSec          only rows created at/after this unix second
 * @param {Map<string, object>} [opts.pricing] model pricing (USD per million)
 * @returns {Array<object>} rows shaped like proxy_request_logs, newest first
 */
function readCodexSessionRequests({ sinceSec, pricing = null } = {}) {
  const files = [];
  for (const root of getRoots()) listRollouts(root, sinceSec * 1000, files);
  const live = new Set(files.map((f) => f.file));
  for (const k of fileCache.keys()) if (!live.has(k)) fileCache.delete(k);

  const seen = new Set();
  const out = [];
  for (const f of files) {
    let state;
    try {
      state = syncFile(f);
    } catch {
      continue;
    }
    for (const row of fileRows(state)) {
      if (row.created_at < sinceSec || seen.has(row.request_id)) continue;
      seen.add(row.request_id);
      const price = findPrice(pricing, row.model);
      const uncached = Math.max(0, row.input_tokens - row.cache_read_tokens);
      const cost = price
        ? (uncached * price.input +
            row.cache_read_tokens * price.cacheRead +
            row.cache_creation_tokens * price.cacheCreation +
            row.output_tokens * price.output) /
          1e6
        : 0;
      out.push({ ...row, cost_usd: cost });
    }
  }
  return out.sort((a, b) => b.created_at - a.created_at);
}

module.exports = { readCodexSessionRequests };
