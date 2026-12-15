// Deterministic fake data for the sandbox home. All timestamps are relative to `now`, so the
// expected numbers in the tests do not depend on when the suite runs.
//
// What gets written (paths are relative to the sandbox home):
//   .cc-switch/cc-switch.db                     proxy logs / rollups / pricing only
//   AppData/Roaming/cc-pet/providers.db         independent providers and health
//   .claude/projects/...                        Claude Code transcripts (+ sub-agent, + duplicate)
//   .codex/sessions/YYYY/MM/DD/rollout-*.jsonl  Codex rollout with a token_usage_record + rate limits
//   .gemini/antigravity/brain/<conv>/...        Antigravity transcript
//   .gemini/antigravity/conversations/<conv>.db step timings (protobuf blobs)
//   .gemini/antigravity-cli/cc-pet-quota.json   Antigravity quota cache
import fs from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';

export const CODEX_THREAD = '0199aaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee';
export const AGY_CONV = '5b1c7d3e-0000-4000-8000-00000000a6c1';

function pad(n) {
  return String(n).padStart(2, '0');
}
export function localDate(ms) {
  const d = new Date(ms);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}
const iso = (ms) => new Date(ms).toISOString();

/**
 * Wait until we are at least `minSec` seconds past local midnight, so the "today" range
 * contains every "recent" fixture row.
 */
export async function avoidMidnight(minSec = 240) {
  const now = new Date();
  const sinceMidnight = (now - new Date(now.getFullYear(), now.getMonth(), now.getDate())) / 1000;
  if (sinceMidnight < minSec) await new Promise((r) => setTimeout(r, (minSec - sinceMidnight + 1) * 1000));
}

function writeJsonl(file, objs) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, objs.map((o) => (typeof o === 'string' ? o : JSON.stringify(o))).join('\n') + '\n');
}

// ---- cc-switch database -------------------------------------------------------------------
/**
 * @param {{ zhipu?: boolean }} [opts] zhipu=false leaves out the GLM provider. Use that in any
 *   test that triggers live-quota detection (preheat), which would otherwise call the real
 *   open.bigmodel.cn API with the fixture key.
 */
export function writeCcSwitchDb(home, nowMs, { zhipu = true } = {}) {
  const nowSec = Math.floor(nowMs / 1000);
  const dir = path.join(home, '.cc-switch');
  fs.mkdirSync(dir, { recursive: true });
  const db = new DatabaseSync(path.join(dir, 'cc-switch.db'));
  const local = path.join(home, 'AppData', 'Roaming', 'cc-pet');
  fs.mkdirSync(local, { recursive: true });
  const providers = new DatabaseSync(path.join(local, 'providers.db'));
  providers.exec(`
    CREATE TABLE providers (
      id TEXT, app_type TEXT, name TEXT, website_url TEXT, category TEXT, created_at INTEGER,
      sort_index INTEGER, notes TEXT, icon TEXT, icon_color TEXT, meta TEXT, is_current INTEGER,
      in_failover_queue INTEGER, cost_multiplier REAL, limit_daily_usd REAL, limit_monthly_usd REAL,
      provider_type TEXT, settings_config TEXT,
      PRIMARY KEY (id, app_type)
    );
    CREATE TABLE provider_health (
      provider_id TEXT, app_type TEXT, is_healthy INTEGER, consecutive_failures INTEGER,
      last_success_at INTEGER, last_failure_at INTEGER, last_error TEXT
    );
  `);
  db.exec(`
    CREATE TABLE proxy_request_logs (
      request_id TEXT PRIMARY KEY, provider_id TEXT, app_type TEXT, model TEXT, request_model TEXT,
      input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER, cache_creation_tokens INTEGER,
      input_token_semantics INTEGER, total_cost_usd TEXT, latency_ms INTEGER, first_token_ms INTEGER,
      duration_ms INTEGER, status_code INTEGER, is_streaming INTEGER, created_at INTEGER, data_source TEXT
    );
    CREATE TABLE usage_daily_rollups (
      date TEXT, app_type TEXT, provider_id TEXT, model TEXT, request_count INTEGER, success_count INTEGER,
      input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER, cache_creation_tokens INTEGER,
      total_cost_usd TEXT, avg_latency_ms INTEGER
    );
    CREATE TABLE model_pricing (
      model_id TEXT PRIMARY KEY, input_cost_per_million TEXT, output_cost_per_million TEXT,
      cache_read_cost_per_million TEXT, cache_creation_cost_per_million TEXT
    );
  `);

  const insProv = providers.prepare(`INSERT INTO providers
    (id, app_type, name, website_url, category, created_at, sort_index, meta, is_current, provider_type, settings_config)
    VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`);
  // current Claude subscription (official login: no base url, no key)
  insProv.run('claude-official', 'claude', 'Claude Official', 'https://claude.ai', 'official', nowSec - 86400 * 90, 0, '{}', 1, null, '{"env":{}}');
  // current third-party relay for OpenCode; unhealthy
  insProv.run(
    'openrouter-x', 'opencode', 'OpenRouter', 'https://openrouter.ai', 'custom', nowSec - 86400 * 60, 1,
    '{"apiFormat":"anthropic"}', 1, null,
    JSON.stringify({ env: { ANTHROPIC_BASE_URL: 'https://openrouter.ai/api', ANTHROPIC_AUTH_TOKEN: 'sk-fixture-not-a-real-key' } })
  );
  // inactive Zhipu GLM coding plan => liveQuotaKind "zhipu"
  if (zhipu) insProv.run(
    'glm-coding', 'gemini', 'GLM Coding', null, null, nowSec - 86400 * 30, 2, '{}', 0, 'third_party',
    JSON.stringify({ env: { GEMINI_API_KEY: 'fixture-key' }, baseUrl: 'https://open.bigmodel.cn/api/anthropic' })
  );
  // Claude Desktop provider: never gets its own subscription card
  insProv.run('claude-desktop-official', 'claude-desktop', 'Claude Desktop', null, 'official', nowSec - 86400 * 10, 3, '{}', 1, null, '{}');

  providers.prepare(`INSERT INTO provider_health VALUES (?, ?, ?, ?, ?, ?, ?)`).run('openrouter-x', 'opencode', 0, 3, nowSec - 3600, nowSec - 60, 'boom: 502 upstream');
  providers.close();

  const insLog = db.prepare(`INSERT INTO proxy_request_logs
    (request_id, provider_id, app_type, model, request_model, input_tokens, output_tokens, cache_read_tokens,
     cache_creation_tokens, input_token_semantics, total_cost_usd, latency_ms, first_token_ms, duration_ms,
     status_code, is_streaming, created_at, data_source)
    VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`);
  // today (and inside 5h)
  insLog.run('p-1', 'openrouter-x', 'opencode', 'gpt-5', 'gpt-5', 1000, 200, 400, 0, 1, '0.01', 2000, 500, 2000, 200, 1, nowSec - 100, 'proxy');
  insLog.run('p-2', 'openrouter-x', 'opencode', 'gpt-5', 'gpt-5', 500, 100, 0, 0, 1, '0.005', 1000, 300, 1000, 500, 1, nowSec - 90, 'proxy');
  // 3 days ago: in 7d / 30d, not today
  insLog.run('p-3', 'openrouter-x', 'opencode', 'deepseek-v3', 'deepseek-v3', 300, 50, 100, 20, 0, '0.002', null, null, null, 200, 0, nowSec - 3 * 86400, 'proxy');
  // 20 days ago, a session-log row ("_" provider => attributed to the app's current provider)
  insLog.run('p-4', '_session', 'opencode', 'gpt-5', 'gpt-5', 100, 10, 0, 0, 1, '0', 500, 100, 500, 200, 1, nowSec - 20 * 86400, 'opencode_session');
  // Claude rows in cc-switch are ignored: Claude usage comes from the local transcripts only
  insLog.run('p-claude', 'claude-official', 'claude', 'claude-sonnet-4-5', 'claude-sonnet-4-5', 99999, 99999, 0, 0, 0, '99', 100, 50, 100, 200, 1, nowSec - 50, 'proxy');

  const insRoll = db.prepare(`INSERT INTO usage_daily_rollups VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`);
  // before the earliest log (20d ago) and inside 30d => counted for 30d / all
  insRoll.run(localDate(nowMs - 25 * 86400000), 'opencode', 'openrouter-x', 'gpt-5', 10, 9, 10000, 2000, 1000, 0, '0.5', 1500);
  // older than 30 days => only "all"
  insRoll.run(localDate(nowMs - 40 * 86400000), 'opencode', 'openrouter-x', 'gpt-5', 4, 4, 4000, 400, 0, 0, '0.2', 0);
  // on/after the earliest raw log => never counted (would double count)
  insRoll.run(localDate(nowMs - 10 * 86400000), 'opencode', 'openrouter-x', 'gpt-5', 777, 777, 777, 777, 0, 0, '7.77', 100);
  // local-log apps are ignored in rollups too
  insRoll.run(localDate(nowMs - 25 * 86400000), 'claude', 'claude-official', 'claude-sonnet-4-5', 555, 555, 5, 5, 0, 0, '5.55', 100);

  const insPrice = db.prepare(`INSERT INTO model_pricing VALUES (?, ?, ?, ?, ?)`);
  insPrice.run('claude-sonnet-4-5', '3', '15', '0.3', '3.75');
  insPrice.run('gpt-5', '1.25', '10', '0.125', '0');
  insPrice.run('gemini-3-pro', '2', '12', '0.2', '0');
  db.close();
}

// ---- Claude Code transcripts --------------------------------------------------------------
export function writeClaudeTranscripts(home, nowMs) {
  const t1 = (Math.floor(nowMs / 1000) - 80) * 1000; // request msg_1 sent
  const t2 = (Math.floor(nowMs / 1000) - 70) * 1000; // sub-agent msg_2
  const proj = path.join(home, '.claude', 'projects', 'D--work-demo');
  writeJsonl(path.join(proj, 'sess-a.jsonl'), [
    { type: 'user', timestamp: iso(t1 - 500), message: { role: 'user', content: 'hi' } },
    { type: 'api-request', id: 'req-1', timestamp: iso(t1) },
    {
      type: 'assistant', requestRef: 'req-1', timestamp: iso(t1 + 1500),
      message: { id: 'msg_1', model: 'claude-sonnet-4-5-20250929', usage: { input_tokens: 3, output_tokens: 10, cache_read_input_tokens: 1000, cache_creation_input_tokens: 200 } },
    },
    // later content block of the same message: final usage wins, latency = last block time
    {
      type: 'assistant', requestRef: 'req-1', timestamp: iso(t1 + 4000),
      message: { id: 'msg_1', model: 'claude-sonnet-4-5-20250929', usage: { input_tokens: 3, output_tokens: 50, cache_read_input_tokens: 1000, cache_creation_input_tokens: 200 } },
    },
    // synthetic messages are not requests
    { type: 'assistant', timestamp: iso(t1 + 4100), message: { id: 'msg_syn', model: '<synthetic>', usage: { input_tokens: 1, output_tokens: 1 } } },
    'this line is not json {',
  ]);
  const sub = {
    type: 'assistant', timestamp: iso(t2),
    message: { id: 'msg_2', model: 'claude-haiku-4-5', usage: { input_tokens: 5, output_tokens: 20 } },
  };
  writeJsonl(path.join(proj, 'sess-a', 'subagents', 'agent-1.jsonl'), [sub]);
  // the same message id in another project must be counted once
  writeJsonl(path.join(home, '.claude', 'projects', 'D--work-other', 'sess-b.jsonl'), [sub]);
  // memory folders are skipped
  writeJsonl(path.join(proj, 'memory', 'x.jsonl'), [
    { type: 'assistant', timestamp: iso(t2), message: { id: 'msg_mem', model: 'claude-haiku-4-5', usage: { input_tokens: 1, output_tokens: 1 } } },
  ]);
  return { t1, t2 };
}

// ---- Codex rollout ------------------------------------------------------------------------
export function writeCodexRollout(home, nowMs) {
  const nowSec = Math.floor(nowMs / 1000);
  const tc0 = (nowSec - 60) * 1000;
  const d = new Date(nowMs);
  const dir = path.join(home, '.codex', 'sessions', String(d.getFullYear()), pad(d.getMonth() + 1), pad(d.getDate()));
  const file = path.join(dir, `rollout-2026-12-14T10-00-00-${CODEX_THREAD}.jsonl`);
  writeJsonl(file, [
    { timestamp: iso(tc0 - 5000), type: 'session_meta', payload: { id: CODEX_THREAD } },
    { timestamp: iso(tc0 - 4000), type: 'turn_context', payload: { model: 'gpt-5' } },
    { timestamp: iso(tc0), type: 'response_item', payload: { type: 'message', role: 'user', content: [] } },
    { timestamp: iso(tc0 + 900), type: 'event_msg', payload: { type: 'item_completed', item: { type: 'Reasoning' }, started_at_ms: tc0 + 800 } },
    { timestamp: iso(tc0 + 3000), type: 'token_usage_record', payload: { thread_id: CODEX_THREAD, usage: { input_tokens: 2000, cached_input_tokens: 1500, output_tokens: 100 } } },
    {
      timestamp: iso(tc0 + 3100), type: 'event_msg',
      payload: {
        type: 'token_count',
        info: { last_token_usage: { input_tokens: 2000, cached_input_tokens: 1500, output_tokens: 100 }, total_token_usage: { total_tokens: 2100 } },
        rate_limits: {
          primary: { used_percent: 42, window_minutes: 300, resets_at: nowSec + 7200 },
          secondary: { used_percent: 10, window_minutes: 10080, resets_at: nowSec + 3 * 86400 },
        },
      },
    },
  ]);
  return { file, tc0 };
}

// ---- Antigravity --------------------------------------------------------------------------
function varint(n) {
  const out = [];
  let v = n;
  while (v >= 128) {
    out.push((v % 128) | 0x80);
    v = Math.floor(v / 128);
  }
  out.push(v);
  return out;
}
function tsMsg(ms) {
  const sec = Math.floor(ms / 1000);
  const nanos = (ms % 1000) * 1e6;
  return [0x08, ...varint(sec), 0x10, ...varint(nanos)];
}
function lenField(field, bytes) {
  return [...varint(field * 8 + 2), ...varint(bytes.length), ...bytes];
}
/** protobuf blob: 1 = created, 3 = some varint (must be skipped), 6 = first token, 7 = finished */
export function stepMetadata(startMs, firstMs, endMs) {
  return Buffer.from([...lenField(1, tsMsg(startMs)), 0x18, ...varint(12345), ...lenField(6, tsMsg(firstMs)), ...lenField(7, tsMsg(endMs))]);
}

export function writeAntigravity(home, nowMs) {
  const nowSec = Math.floor(nowMs / 1000);
  const ta = (nowSec - 40) * 1000;
  const appDir = path.join(home, '.gemini', 'antigravity');
  writeJsonl(path.join(appDir, 'brain', AGY_CONV, '.system_generated', 'logs', 'transcript_full.jsonl'), [
    { step_index: 2, source: 'USER', created_at: iso(ta - 1000), content: 'hello' },
    { step_index: 3, source: 'MODEL', model: 'gemini-3-pro-high', created_at: iso(ta), input_tokens: 400, output_tokens: 80, cache_read_tokens: 100 },
  ]);
  fs.mkdirSync(path.join(appDir, 'conversations'), { recursive: true });
  const db = new DatabaseSync(path.join(appDir, 'conversations', `${AGY_CONV}.db`));
  db.exec('CREATE TABLE steps (idx INTEGER PRIMARY KEY, metadata BLOB)');
  db.prepare('INSERT INTO steps VALUES (?, ?)').run(3, stepMetadata(ta, ta + 1200, ta + 5000));
  db.close();

  const cliDir = path.join(home, '.gemini', 'antigravity-cli');
  fs.mkdirSync(cliDir, { recursive: true });
  fs.writeFileSync(
    path.join(cliDir, 'cc-pet-quota.json'),
    JSON.stringify({
      updatedAt: nowMs,
      payload: {
        quota: {
          'gemini-5h': { remaining_fraction: 0.75, reset_time: iso(nowMs + 3600000) },
          'gemini-weekly': { remaining_fraction: 0.5, reset_in_seconds: 2 * 86400 },
          '3p-5h': { remaining_fraction: 0.2, reset_time: iso(nowMs - 1000) }, // expired => full
          junk: 'ignored',
        },
      },
    })
  );
  return { ta };
}

/** Everything at once. Returns the reference time used. */
export function writeAllFixtures(home, nowMs = Date.now(), opts = {}) {
  writeCcSwitchDb(home, nowMs, opts);
  const claude = writeClaudeTranscripts(home, nowMs);
  const codex = writeCodexRollout(home, nowMs);
  const agy = writeAntigravity(home, nowMs);
  return { nowMs, nowSec: Math.floor(nowMs / 1000), claude, codex, agy };
}
