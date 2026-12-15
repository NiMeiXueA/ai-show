// Read Antigravity request usage straight from the local conversation transcripts
// (~/.gemini/antigravity/brain/<conv>/.system_generated/logs/transcript_full.jsonl for the
// desktop app, ~/.gemini/antigravity-cli/brain/... for the CLI).
// Step timings (TTFT / latency) come from <app dir>/conversations/<conv id>.db. Rows are returned in the same shape
// as cc-switch's proxy_request_logs; request_id uses cc-switch's own
// "agy:<conversation id>:<step index>" format so rows it already imported are de-duplicated.
const fs = require('fs');
const os = require('os');
const path = require('path');
const { DatabaseSync } = require('node:sqlite');
const { findPrice } = require('./claudeSessionLogs');

const fileCache = new Map(); // filePath -> { offset, remainder, rows: Map }
const timingCache = new Map(); // conversation db path -> Map(step idx -> { start, firstToken, end })

function getAppDirs() {
  const home = os.homedir();
  return [path.join(home, '.gemini', 'antigravity'), path.join(home, '.gemini', 'antigravity-cli')];
}

// --- step timings -----------------------------------------------------------------
// <app dir>/conversations/<conv id>.db has a `steps` table (idx = transcript step_index)
// whose `metadata` blob is a protobuf with google.protobuf.Timestamp fields:
//   1 = step created (request sent), 6 = first token, 7 = finished.
// cc-switch's TTFT / latency for Antigravity are exactly 6 - 1 and 7 - 1.
function readVarint(buf, pos) {
  let result = 0;
  let mul = 1;
  for (;;) {
    if (pos >= buf.length) throw new Error('truncated varint');
    const b = buf[pos++];
    result += (b & 0x7f) * mul;
    if (!(b & 0x80)) return [result, pos];
    mul *= 128;
  }
}

function parseTimestampMs(buf) {
  let pos = 0;
  let sec = 0;
  let nanos = 0;
  while (pos < buf.length) {
    let key;
    [key, pos] = readVarint(buf, pos);
    const field = Math.floor(key / 8);
    const wt = key & 7;
    if (wt !== 0) return null;
    let v;
    [v, pos] = readVarint(buf, pos);
    if (field === 1) sec = v;
    else if (field === 2) nanos = v;
  }
  return sec ? sec * 1000 + nanos / 1e6 : null;
}

// Only top-level fields 1, 6 and 7 are needed; everything else is skipped.
function parseStepTimes(buf) {
  const out = {};
  let pos = 0;
  try {
    while (pos < buf.length) {
      let key;
      [key, pos] = readVarint(buf, pos);
      const field = Math.floor(key / 8);
      const wt = key & 7;
      if (wt === 0) {
        [, pos] = readVarint(buf, pos);
      } else if (wt === 1) {
        pos += 8;
      } else if (wt === 5) {
        pos += 4;
      } else if (wt === 2) {
        let len;
        [len, pos] = readVarint(buf, pos);
        if (field === 1 || field === 6 || field === 7) out[field] = parseTimestampMs(buf.subarray(pos, pos + len));
        pos += len;
      } else {
        break;
      }
    }
  } catch {
    // partial blob: use whatever was parsed
  }
  return out;
}

function readStepTimings(dbPath, wantedIdx) {
  let cache = timingCache.get(dbPath);
  if (!cache) {
    cache = new Map();
    timingCache.set(dbPath, cache);
  }
  // A step's "finished" time is written when it completes, so keep asking until it is there.
  const missing = wantedIdx.filter((i) => !cache.get(i)?.end);
  if (missing.length && fs.existsSync(dbPath)) {
    let db;
    try {
      db = new DatabaseSync(dbPath, { readOnly: true });
      const stmt = db.prepare(`SELECT idx, metadata FROM steps WHERE idx IN (${missing.map(() => '?').join(',')})`);
      for (const r of stmt.all(...missing)) {
        if (!r.metadata) continue;
        const t = parseStepTimes(Buffer.from(r.metadata));
        cache.set(Number(r.idx), { start: t[1] || null, firstToken: t[6] || null, end: t[7] || null });
      }
    } catch {
      // locked / schema changed: timings stay empty
    } finally {
      try {
        db?.close();
      } catch {
        // ignore
      }
    }
  }
  return cache;
}

function applyTimings(appDir, convId, rows) {
  const need = rows.filter((r) => r.latency_ms === null);
  if (!need.length) return;
  const dbPath = path.join(appDir, 'conversations', `${convId}.db`);
  const timings = readStepTimings(dbPath, need.map((r) => r._step));
  for (const r of need) {
    const t = timings.get(r._step);
    if (!t?.start) continue;
    if (t.firstToken && t.firstToken >= t.start) r.first_token_ms = Math.round(t.firstToken - t.start);
    if (t.end && t.end >= t.start) r.latency_ms = Math.round(t.end - t.start);
  }
}

function listTranscripts(minMtimeMs) {
  const out = [];
  for (const appDir of getAppDirs()) {
    const root = path.join(appDir, 'brain');
    let convs;
    try {
      convs = fs.readdirSync(root, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const c of convs) {
      if (!c.isDirectory()) continue;
      const logDir = path.join(root, c.name, '.system_generated', 'logs');
      for (const name of ['transcript_full.jsonl', 'transcript.jsonl']) {
        const file = path.join(logDir, name);
        let st;
        try {
          st = fs.statSync(file);
        } catch {
          continue; // try the next name
        }
        if (st.mtimeMs >= minMtimeMs) out.push({ file, size: st.size, convId: c.name, appDir });
        break; // prefer transcript_full; fall back to transcript only if it is missing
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

function applyLine(state, convId, line) {
  if (!line || line.charCodeAt(0) !== 123 /* { */) return;
  // Only model responses carry usage; skip the (large) user / tool-output steps cheaply.
  if (!line.includes('"output_tokens"')) return;
  let o;
  try {
    o = JSON.parse(line);
  } catch {
    return;
  }
  if (o.source !== 'MODEL' || !o.model || o.output_tokens == null) return;
  const ts = Date.parse(o.created_at);
  if (!Number.isFinite(ts)) return;
  const requestId = `agy:${convId}:${o.step_index}`;
  state.rows.set(requestId, {
    request_id: requestId,
    provider_id: '_agy_session',
    app_type: 'agy',
    model: o.model,
    request_model: o.model,
    input_tokens: Number(o.input_tokens || 0),
    output_tokens: Number(o.output_tokens || 0),
    cache_read_tokens: Number(o.cache_read_tokens || 0),
    cache_creation_tokens: 0,
    // input_tokens here already excludes the cached part (same as cc-switch's semantics 2)
    input_token_semantics: 2,
    // filled in from the conversation db (see applyTimings)
    first_token_ms: null,
    latency_ms: null,
    duration_ms: null,
    status_code: 200,
    is_streaming: 1,
    created_at: Math.floor(ts / 1000),
    data_source: 'agy_jsonl',
    _step: Number(o.step_index),
  });
}

// Incremental: only the bytes appended since the last call are parsed.
function syncFile(file, size, convId) {
  let state = fileCache.get(file);
  if (!state || size < state.offset) {
    state = { offset: 0, remainder: '', rows: new Map() };
    fileCache.set(file, state);
  }
  if (size > state.offset) {
    const text = state.remainder + readRange(file, state.offset, size);
    const lines = text.split('\n');
    state.remainder = lines.pop(); // possibly half-written last line
    for (const line of lines) applyLine(state, convId, line.trim());
    state.offset = size;
  }
  return state;
}

/**
 * @param {object} opts
 * @param {number} opts.sinceSec          only rows created at/after this unix second
 * @param {Map<string, object>} [opts.pricing] cc-switch model pricing (USD per million)
 * @returns {Array<object>} rows shaped like proxy_request_logs, newest first
 */
function readAgySessionRequests({ sinceSec, pricing = null } = {}) {
  const files = listTranscripts(sinceSec * 1000);
  const live = new Set(files.map((f) => f.file));
  for (const k of fileCache.keys()) if (!live.has(k)) fileCache.delete(k);

  const seen = new Set();
  const out = [];
  for (const { file, size, convId, appDir } of files) {
    let state;
    try {
      state = syncFile(file, size, convId);
    } catch {
      continue;
    }
    const rows = [...state.rows.values()].filter((r) => r.created_at >= sinceSec && !seen.has(r.request_id));
    applyTimings(appDir, convId, rows);
    for (const row of rows) {
      seen.add(row.request_id);
      const price = findPrice(pricing, row.model);
      const cost = price
        ? (row.input_tokens * price.input + row.output_tokens * price.output + row.cache_read_tokens * price.cacheRead) / 1e6
        : 0;
      const { _step, ...pub } = row;
      out.push({ ...pub, cost_usd: cost });
    }
  }
  return out.sort((a, b) => b.created_at - a.created_at);
}

module.exports = { readAgySessionRequests };
