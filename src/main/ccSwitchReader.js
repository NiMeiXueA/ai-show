const fs = require('fs');
const os = require('os');
const path = require('path');
const { execFile } = require('child_process');
const { DatabaseSync } = require('node:sqlite');
const { readClaudeSessionRequests } = require('./claudeSessionLogs');
const { readAgySessionRequests } = require('./agySessionLogs');
const { readCodexSessionRequests } = require('./codexSessionLogs');

// Request usage for these apps is read only from their own local transcripts; cc-switch's
// proxy_request_logs / rollups rows for them are ignored so the pet does not depend on
// cc-switch running (and nothing is double-counted).
const LOCAL_LOG_APPS = ['claude', 'claude-desktop', 'codex', 'agy'];
const NOT_LOCAL_APP_SQL = `app_type NOT IN (${LOCAL_LOG_APPS.map((a) => `'${a}'`).join(', ')})`;

function openReadOnlyDb(dbPath) {
  return new DatabaseSync(dbPath, { readOnly: true });
}

function getDefaultDbPath() {
  return path.join(os.homedir(), '.cc-switch', 'cc-switch.db');
}

function getProviderDbPath() {
  const data = process.env.APPDATA || path.join(os.homedir(), 'AppData', 'Roaming');
  return path.join(data, 'cc-pet', 'providers.db');
}

const APP_DISPLAY_NAMES = {
  codex: 'Codex',
  claude: 'Claude',
  'claude-desktop': 'Claude Desktop',
  agy: 'Antigravity',
  gemini: 'Gemini',
  opencode: 'OpenCode',
  openclaw: 'OpenClaw',
  zcode: 'ZCode',
  grokbuild: 'Grok Build',
};

function getAppDisplayName(appType) {
  return APP_DISPLAY_NAMES[appType] || appType;
}

// "New input" = tokens this request actually added on top of the cached context.
// OpenAI-style (semantics 1): input_tokens includes the cached part -> subtract cache reads.
// Anthropic-style: input_tokens excludes the cache, and with prompt caching it is only the
// 1-3 tokens after the last cache breakpoint; the real new content is in cache_creation,
// so add it back.
function calcNewInputTokens(inputTokens, cacheReadTokens, semantics, dataSource, cacheCreationTokens) {
  const inp = Number(inputTokens || 0);
  const cache = Number(cacheReadTokens || 0);
  if (Number(semantics) === 1 || (dataSource && dataSource.endsWith('_session') && inp >= cache)) {
    return Math.max(0, inp - cache);
  }
  return inp + Number(cacheCreationTokens || 0);
}

// Total = new input + output + cache reads, i.e. every token the model processed.
// Uses newInputTokens (semantics-normalised) instead of raw input_tokens, because raw
// input_tokens means different things per app: OpenAI/Codex includes cache reads, while
// Anthropic/Claude excludes both cache reads and cache writes (often just 1-3 tokens).
function calcTotalTokens(agg) {
  return Number(agg.newInputTokens || 0) + Number(agg.outputTokens || 0) + Number(agg.cacheReadTokens || 0);
}

function calcTokPerSec(outputTokens, latencyMs) {
  const out = Number(outputTokens || 0);
  const lat = Number(latencyMs || 0);
  if (out > 0 && lat > 0) {
    return Math.round(out / (lat / 1000));
  }
  return null;
}

function findNewestCodexSessionFile(dir) {
  let newest = null;
  let newestMtime = 0;
  function walk(current) {
    let entries = [];
    try {
      entries = fs.readdirSync(current, { withFileTypes: true });
    } catch {
      return;
    }
    for (const ent of entries) {
      const full = path.join(current, ent.name);
      if (ent.isDirectory()) {
        walk(full);
      } else if (ent.isFile() && ent.name.endsWith('.jsonl')) {
        try {
          const m = fs.statSync(full).mtimeMs;
          if (m > newestMtime) {
            newestMtime = m;
            newest = full;
          }
        } catch {
          // ignore
        }
      }
    }
  }
  walk(dir);
  return newest;
}

// This runs on every pet poll (~1.5 s) while Codex is active, so avoid re-walking the
// whole sessions tree and re-reading a potentially huge rollout file each time.
const CODEX_NEWEST_CACHE_MS = 10000;
const CODEX_RATE_TAIL_BYTES = 1024 * 1024;
let codexNewestCache = { at: 0, file: null };
let codexRateCache = { file: null, mtimeMs: 0, size: -1, rl: null };

function readFileTailUtf8(filePath, maxBytes) {
  const st = fs.statSync(filePath);
  const len = Math.min(st.size, maxBytes);
  if (len <= 0) return '';
  const fd = fs.openSync(filePath, 'r');
  try {
    const buf = Buffer.alloc(len);
    const n = fs.readSync(fd, buf, 0, len, st.size - len);
    return buf.toString('utf8', 0, n);
  } finally {
    fs.closeSync(fd);
  }
}

function findRawCodexRateLimits(filePath) {
  const st = fs.statSync(filePath);
  if (
    codexRateCache.file === filePath &&
    codexRateCache.mtimeMs === st.mtimeMs &&
    codexRateCache.size === st.size
  ) {
    return codexRateCache.rl;
  }
  let found = null;
  const lines = readFileTailUtf8(filePath, CODEX_RATE_TAIL_BYTES).split(/\r?\n/);
  for (let i = lines.length - 1; i >= 0; i--) {
    const line = lines[i];
    if (!line || !line.includes('rate_limits')) continue;
    try {
      const rl = JSON.parse(line)?.payload?.rate_limits;
      if (rl) {
        found = rl;
        break;
      }
    } catch {
      // ignore malformed / truncated line
    }
  }
  codexRateCache = { file: filePath, mtimeMs: st.mtimeMs, size: st.size, rl: found };
  return found;
}

function readCodexLocalRateLimits() {
  const sessionsDir = path.join(os.homedir(), '.codex', 'sessions');
  if (!fs.existsSync(sessionsDir)) return null;
  const now = Date.now();
  if (now - codexNewestCache.at > CODEX_NEWEST_CACHE_MS || !codexNewestCache.file) {
    codexNewestCache = { at: now, file: findNewestCodexSessionFile(sessionsDir) };
  }
  const newestFile = codexNewestCache.file;
  if (!newestFile) return null;
  let rl = null;
  try {
    rl = findRawCodexRateLimits(newestFile);
  } catch {
    return null;
  }
  if (!rl) return null;
  // Formatting is redone on every call because "expired" depends on the current time
  const fmtWin = (w) => {
    if (!w) return null;
    const mins = Number(w.window_minutes || 0);
    const label = mins >= 10080 ? '周额度' : mins >= 1440 ? `${Math.round(mins / 1440)}天` : `${Math.round(mins / 60)}h额度`;
    let resetsAt = null;
    if (w.resets_at) resetsAt = Number(w.resets_at) * 1000;
    else if (w.resets_in_seconds !== undefined) resetsAt = Date.now() + Number(w.resets_in_seconds) * 1000;
    const isExpired = Boolean(resetsAt && resetsAt <= Date.now());
    return {
      label,
      usedPercent: isExpired ? 0 : Number(w.used_percent ?? 0),
      resetsAt: isExpired ? null : resetsAt,
      windowMs: mins > 0 ? mins * 60 * 1000 : null,
      expired: isExpired,
    };
  };
  return {
    primary: fmtWin(rl.primary),
    secondary: fmtWin(rl.secondary),
  };
}

function getTimeRangeBounds(range) {
  const nowSec = Math.floor(Date.now() / 1000);
  const now = new Date();
  const startOfToday = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime() / 1000;

  let minSec = 0;
  let minDateStr = '1970-01-01';

  if (range === 'today') {
    minSec = Math.floor(startOfToday);
    minDateStr = formatDate(now);
  } else if (range === '7d') {
    minSec = nowSec - 7 * 86400;
    minDateStr = formatDate(new Date((nowSec - 7 * 86400) * 1000));
  } else if (range === '30d') {
    minSec = nowSec - 30 * 86400;
    minDateStr = formatDate(new Date((nowSec - 30 * 86400) * 1000));
  }

  return { minSec, minDateStr, nowSec };
}

function formatDate(d) {
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, '0');
  const day = String(d.getDate()).padStart(2, '0');
  return `${y}-${m}-${day}`;
}

function percentile(sortedArr, p) {
  if (!sortedArr.length) return null;
  const idx = Math.min(sortedArr.length - 1, Math.max(0, Math.ceil((p / 100) * sortedArr.length) - 1));
  return sortedArr[idx];
}

function queryAll(db, sql, params = []) {
  if (!db) return []; // cc-switch not installed: only local transcripts are available
  return db.prepare(sql).all(...params);
}

// cc-switch's model_pricing table: model_id -> USD per million tokens
function readModelPricing(db) {
  const map = new Map();
  try {
    for (const r of queryAll(
      db,
      `SELECT model_id, input_cost_per_million, output_cost_per_million,
              cache_read_cost_per_million, cache_creation_cost_per_million
       FROM model_pricing`
    )) {
      map.set(r.model_id, {
        input: Number(r.input_cost_per_million) || 0,
        output: Number(r.output_cost_per_million) || 0,
        cacheRead: Number(r.cache_read_cost_per_million) || 0,
        cacheCreation: Number(r.cache_creation_cost_per_million) || 0,
      });
    }
  } catch {
    // older cc-switch without pricing table: costs stay 0
  }
  return map;
}

function safeParseJson(str, fallback = {}) {
  if (!str) return fallback;
  try {
    return JSON.parse(str);
  } catch {
    return fallback;
  }
}

function extractProviderApiInfo(settingsConfigStr) {
  const cfg = safeParseJson(settingsConfigStr, {});
  const env = cfg.env || {};
  const auth = cfg.auth || {};
  const configText = typeof cfg.config === 'string' ? cfg.config : '';

  let baseUrl = env.ANTHROPIC_BASE_URL || env.OPENAI_BASE_URL || env.GOOGLE_GEMINI_BASE_URL || cfg.baseUrl || '';
  if (!baseUrl && configText) {
    const m = configText.match(/base_url\s*=\s*["']([^"']+)["']/i);
    if (m) baseUrl = m[1];
  }

  const apiKey =
    env.ANTHROPIC_AUTH_TOKEN ||
    env.ANTHROPIC_API_KEY ||
    env.OPENAI_API_KEY ||
    env.GEMINI_API_KEY ||
    auth.OPENAI_API_KEY ||
    cfg.apiKey ||
    '';

  return { baseUrl, apiKey };
}

function zhipuOrigin(baseUrl) {
  try {
    const origin = new URL(baseUrl).origin;
    if (['https://open.bigmodel.cn', 'https://api.z.ai'].includes(origin)) return origin;
  } catch {}
  return null;
}

function detectLiveQuotaKind(provider, settingsConfigStr) {
  const { baseUrl, apiKey } = extractProviderApiInfo(settingsConfigStr);
  const appType = provider.app_type || provider.appType;
  if (apiKey && zhipuOrigin(baseUrl)) return 'zhipu';
  if (baseUrl || apiKey) return null;
  if (appType === 'codex') return 'codex_oauth';
  if (appType === 'claude' || appType === 'claude-desktop') return 'claude_oauth';
  if (appType === 'agy') return 'gemini_oauth';
  return null;
}

async function readDashboardData({ dbPath = getDefaultDbPath(), range = '30d', preferredApp = null } = {}) {
  // Optional CC Switch data supplies usage and pricing only.
  const db = fs.existsSync(dbPath) ? openReadOnlyDb(dbPath) : null;
  const providersPath = getProviderDbPath();
  let providersDb;

  try {
    const { minSec, minDateStr } = getTimeRangeBounds(range);

    // 1. Read providers (settings_config stays strictly in main process, never sent to renderer)
    providersDb = fs.existsSync(providersPath) ? openReadOnlyDb(providersPath) : null;
    const rawProviders = queryAll(
      providersDb,
      `SELECT p.id, p.app_type, p.name, p.website_url, p.category, p.created_at,
              p.sort_index, p.notes, p.icon, p.icon_color, p.meta, p.is_current,
              p.in_failover_queue, p.cost_multiplier, p.limit_daily_usd,
              p.limit_monthly_usd, p.provider_type, p.settings_config,
              h.is_healthy, h.consecutive_failures, h.last_success_at, h.last_failure_at, h.last_error
       FROM providers p
       LEFT JOIN provider_health h ON p.id = h.provider_id AND p.app_type = h.app_type
       ORDER BY p.is_current DESC, p.sort_index ASC, p.name ASC`
    );

    // Determine earliest log date in proxy_request_logs so rollups don't double-count
    const logBounds = queryAll(
      db,
      `SELECT MIN(created_at) AS min_ts, MAX(created_at) AS max_ts, COUNT(*) AS total_rows
       FROM proxy_request_logs WHERE ${NOT_LOCAL_APP_SQL}`
    )[0] || {};
    const earliestLogDate = logBounds.min_ts ? formatDate(new Date(logBounds.min_ts * 1000)) : '9999-12-31';

    // 2. Read proxy_request_logs in range
    const dbLogs = queryAll(
      db,
      `SELECT request_id, provider_id, app_type, model, request_model,
              input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
              input_token_semantics,
              CAST(total_cost_usd AS REAL) AS cost_usd,
              latency_ms, first_token_ms, duration_ms, status_code, is_streaming,
              created_at, data_source
       FROM proxy_request_logs
       WHERE created_at >= ? AND ${NOT_LOCAL_APP_SQL}
       ORDER BY created_at DESC`,
      [minSec]
    );

    // 2b. Claude Code / Codex / Antigravity requests, straight from their local transcripts.
    // Covers at least 7 days so the 5h / 7d windows below can use them too.
    const nowSecForJsonl = Math.floor(Date.now() / 1000);
    const jsonlSince = Math.min(minSec, nowSecForJsonl - 7 * 86400);
    const pricing = readModelPricing(db);
    const localReaders = [
      ['Claude', readClaudeSessionRequests],
      ['Codex', readCodexSessionRequests],
      ['Antigravity', readAgySessionRequests],
    ];
    let claudeJsonlLogs = []; // local transcript rows of every LOCAL_LOG_APPS app
    for (const [label, read] of localReaders) {
      try {
        claudeJsonlLogs = claudeJsonlLogs.concat(read({ sinceSec: jsonlSince, pricing }));
      } catch (err) {
        console.warn(`[ccSwitchReader] reading ${label} transcripts failed:`, err?.message || err);
      }
    }
    claudeJsonlLogs.sort((a, b) => b.created_at - a.created_at);
    const logs = dbLogs
      .concat(claudeJsonlLogs.filter((l) => l.created_at >= minSec))
      .sort((a, b) => b.created_at - a.created_at);

    // 3. Read historical usage_daily_rollups strictly before earliestLogDate
    const rollups = queryAll(
      db,
      `SELECT date, app_type, provider_id, model, request_count, success_count,
              input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
              CAST(total_cost_usd AS REAL) AS cost_usd, avg_latency_ms
       FROM usage_daily_rollups
       WHERE date >= ? AND date < ? AND ${NOT_LOCAL_APP_SQL}`,
      [minDateStr, earliestLogDate]
    );

    // Build active provider map by app_type for attributing session logs (_codex_session, _session, etc.)
    const activeByApp = {};
    for (const p of rawProviders) {
      if (p.is_current) {
        activeByApp[p.app_type] = p;
      }
    }

    const resolveProviderKey = (appType, providerId) => {
      const direct = rawProviders.find((p) => p.id === providerId && p.app_type === appType);
      if (direct) return `${direct.app_type}::${direct.id}`;
      if (providerId && providerId.startsWith('_') && activeByApp[appType]) {
        const active = activeByApp[appType];
        return `${active.app_type}::${active.id}`;
      }
      return `${appType}::${providerId || 'unknown'}`;
    };

    // Aggregate per provider & per model
    const providerUsageMap = new Map();
    const modelMap = new Map();

    const ensureProviderAgg = (key) => {
      if (!providerUsageMap.has(key)) {
        providerUsageMap.set(key, {
          requests: 0,
          inputTokens: 0,
          newInputTokens: 0,
          outputTokens: 0,
          cacheReadTokens: 0,
          cacheCreationTokens: 0,
          costUsd: 0,
          ttftValues: [],
          latencyValues: [],
          models: new Set(),
          lastUsedAt: 0,
        });
      }
      return providerUsageMap.get(key);
    };

    const ensureModelAgg = (modelName, appType) => {
      const key = `${appType}::${modelName}`;
      if (!modelMap.has(key)) {
        modelMap.set(key, {
          model: modelName,
          appType,
          requests: 0,
          successCount: 0,
          inputTokens: 0,
          newInputTokens: 0,
          outputTokens: 0,
          cacheReadTokens: 0,
          cacheCreationTokens: 0,
          costUsd: 0,
          ttftValues: [],
          latencyValues: [],
          lastUsedAt: 0,
        });
      }
      return modelMap.get(key);
    };

    for (const log of logs) {
      const pKey = resolveProviderKey(log.app_type, log.provider_id);
      const pAgg = ensureProviderAgg(pKey);
      pAgg.requests += 1;
      const newInp = calcNewInputTokens(log.input_tokens, log.cache_read_tokens, log.input_token_semantics, log.data_source, log.cache_creation_tokens);
      pAgg.newInputTokens += newInp;
      pAgg.inputTokens += Number(log.input_tokens || 0);
      pAgg.outputTokens += Number(log.output_tokens || 0);
      pAgg.cacheReadTokens += Number(log.cache_read_tokens || 0);
      pAgg.cacheCreationTokens += Number(log.cache_creation_tokens || 0);
      pAgg.costUsd += Number(log.cost_usd || 0);
      if (log.model) pAgg.models.add(log.model);
      if (log.created_at > pAgg.lastUsedAt) pAgg.lastUsedAt = log.created_at;
      if (log.first_token_ms !== null && log.first_token_ms !== undefined && Number(log.first_token_ms) > 0) {
        pAgg.ttftValues.push(Number(log.first_token_ms));
      }
      if (log.latency_ms !== null && log.latency_ms !== undefined && Number(log.latency_ms) > 0) {
        pAgg.latencyValues.push(Number(log.latency_ms));
      }

      const mAgg = ensureModelAgg(log.model || 'unknown', log.app_type);
      mAgg.requests += 1;
      if (Number(log.status_code) >= 200 && Number(log.status_code) < 400) {
        mAgg.successCount += 1;
      }
      mAgg.newInputTokens += newInp;
      mAgg.inputTokens += Number(log.input_tokens || 0);
      mAgg.outputTokens += Number(log.output_tokens || 0);
      mAgg.cacheReadTokens += Number(log.cache_read_tokens || 0);
      mAgg.cacheCreationTokens += Number(log.cache_creation_tokens || 0);
      mAgg.costUsd += Number(log.cost_usd || 0);
      const tps = calcTokPerSec(log.output_tokens, log.latency_ms);
      if (tps !== null) {
        mAgg.tpsValues = mAgg.tpsValues || [];
        mAgg.tpsValues.push(tps);
      }
      if (log.created_at > mAgg.lastUsedAt) mAgg.lastUsedAt = log.created_at;
      if (log.first_token_ms !== null && log.first_token_ms !== undefined && Number(log.first_token_ms) > 0) {
        mAgg.ttftValues.push(Number(log.first_token_ms));
      }
      if (log.latency_ms !== null && log.latency_ms !== undefined && Number(log.latency_ms) > 0) {
        mAgg.latencyValues.push(Number(log.latency_ms));
      }
    }

    for (const r of rollups) {
      const pKey = resolveProviderKey(r.app_type, r.provider_id);
      const pAgg = ensureProviderAgg(pKey);
      pAgg.requests += Number(r.request_count || 0);
      const rNewInp = calcNewInputTokens(r.input_tokens, r.cache_read_tokens, null, null, r.cache_creation_tokens);
      pAgg.newInputTokens += rNewInp;
      pAgg.inputTokens += Number(r.input_tokens || 0);
      pAgg.outputTokens += Number(r.output_tokens || 0);
      pAgg.cacheReadTokens += Number(r.cache_read_tokens || 0);
      pAgg.cacheCreationTokens += Number(r.cache_creation_tokens || 0);
      pAgg.costUsd += Number(r.cost_usd || 0);
      if (r.model) pAgg.models.add(r.model);
      if (Number(r.avg_latency_ms) > 0) {
        pAgg.latencyValues.push(Number(r.avg_latency_ms));
      }

      const mAgg = ensureModelAgg(r.model || 'unknown', r.app_type);
      mAgg.requests += Number(r.request_count || 0);
      mAgg.successCount += Number(r.success_count || 0);
      mAgg.newInputTokens += rNewInp;
      mAgg.inputTokens += Number(r.input_tokens || 0);
      mAgg.outputTokens += Number(r.output_tokens || 0);
      mAgg.cacheReadTokens += Number(r.cache_read_tokens || 0);
      mAgg.cacheCreationTokens += Number(r.cache_creation_tokens || 0);
      mAgg.costUsd += Number(r.cost_usd || 0);
      if (Number(r.avg_latency_ms) > 0) {
        mAgg.latencyValues.push(Number(r.avg_latency_ms));
      }
    }

    // Build subscriptions list. Claude Desktop uses the same subscription (and quota) as
    // Claude Code, so it gets no card of its own; its usage is already logged as 'claude'.
    const subscriptions = rawProviders.filter((p) => p.app_type !== 'claude-desktop').map((p) => {
      const key = `${p.app_type}::${p.id}`;
      const meta = safeParseJson(p.meta, {});
      const agg = providerUsageMap.get(key) || {
        requests: 0,
        inputTokens: 0,
        newInputTokens: 0,
        outputTokens: 0,
        cacheReadTokens: 0,
        cacheCreationTokens: 0,
        costUsd: 0,
        ttftValues: [],
        latencyValues: [],
        models: new Set(),
        lastUsedAt: 0,
      };

      const sortedTtft = [...agg.ttftValues].sort((a, b) => a - b);
      const sortedLatency = [...agg.latencyValues].sort((a, b) => a - b);
      const liveQuotaKind = detectLiveQuotaKind(p, p.settings_config);

      const displayName =
        p.app_type === 'agy' && liveQuotaKind === 'gemini_oauth'
          ? 'Antigravity'
          : p.name;

      return {
        key,
        id: p.id,
        appType: p.app_type,
        name: displayName,
        category: p.category || p.provider_type || 'custom',
        websiteUrl: p.website_url || null,
        isCurrent: Boolean(p.is_current),
        isHealthy: p.is_healthy === null || p.is_healthy === undefined ? true : Boolean(p.is_healthy),
        lastError: p.last_error || null,
        hasUsageScript: Boolean(liveQuotaKind),
        liveQuotaKind,
        apiFormat: meta?.apiFormat || null,
        requests: agg.requests,
        inputTokens: agg.inputTokens,
        outputTokens: agg.outputTokens,
        cacheReadTokens: agg.cacheReadTokens,
        totalTokens: calcTotalTokens(agg),
        costUsd: Number(agg.costUsd.toFixed(4)),
        avgTtftMs: sortedTtft.length ? Math.round(sortedTtft.reduce((a, b) => a + b, 0) / sortedTtft.length) : null,
        p95TtftMs: percentile(sortedTtft, 95),
        ttftSamples: sortedTtft.length,
        avgLatencyMs: sortedLatency.length ? Math.round(sortedLatency.reduce((a, b) => a + b, 0) / sortedLatency.length) : null,
        models: Array.from(agg.models),
        lastUsedAt: agg.lastUsedAt || null,
      };
    });

    // Include unattributed session apps (e.g. OpenCode) so their usage appears in Subscriptions
    for (const [pKey, agg] of providerUsageMap.entries()) {
      const exists = subscriptions.some((s) => s.key === pKey);
      if (!exists && agg.requests > 0) {
        const [appType, rawId] = pKey.split('::');
        if (appType === 'claude-desktop') continue;
        const historical = !rawId.startsWith('_');
        if (!historical && rawProviders.some((p) => p.app_type === appType)) continue;
        const sortedTtft = [...agg.ttftValues].sort((a, b) => a - b);
        const sortedLatency = [...agg.latencyValues].sort((a, b) => a - b);
        const isAgy = appType === 'agy';
        const localKind = historical ? null : isAgy
          ? 'gemini_oauth'
          : appType === 'codex'
            ? 'codex_oauth'
            : appType === 'claude' || appType === 'claude-desktop'
              ? 'claude_oauth'
              : null;
        subscriptions.push({
          key: pKey,
          id: rawId,
          appType,
          name: historical ? rawId + ' (历史用量)' : isAgy ? 'Antigravity (Local)' : `${appType.toUpperCase()} (Local)`,
          category: historical ? 'history' : 'session',
          websiteUrl: null,
          isCurrent: !historical,
          isHealthy: true,
          lastError: null,
          hasUsageScript: Boolean(localKind),
          liveQuotaKind: localKind,
          apiFormat: null,
          requests: agg.requests,
          inputTokens: agg.inputTokens,
          outputTokens: agg.outputTokens,
          cacheReadTokens: agg.cacheReadTokens,
          totalTokens: calcTotalTokens(agg),
          costUsd: Number(agg.costUsd.toFixed(4)),
          avgTtftMs: sortedTtft.length ? Math.round(sortedTtft.reduce((a, b) => a + b, 0) / sortedTtft.length) : null,
          p95TtftMs: percentile(sortedTtft, 95),
          ttftSamples: sortedTtft.length,
          avgLatencyMs: sortedLatency.length ? Math.round(sortedLatency.reduce((a, b) => a + b, 0) / sortedLatency.length) : null,
          models: Array.from(agg.models),
          lastUsedAt: agg.lastUsedAt || null,
        });
      }
    }

    // Build models list sorted by cost/requests
    const models = Array.from(modelMap.values())
      .map((m) => {
        const sortedTtft = [...m.ttftValues].sort((a, b) => a - b);
        const sortedLatency = [...m.latencyValues].sort((a, b) => a - b);
        return {
          model: m.model,
          appType: m.appType,
          appLabel: getAppDisplayName(m.appType),
          requests: m.requests,
          successRate: m.requests > 0 ? Math.round((m.successCount / m.requests) * 100) : 100,
          newInputTokens: m.newInputTokens,
          inputTokens: m.inputTokens,
          outputTokens: m.outputTokens,
          cacheReadTokens: m.cacheReadTokens,
          totalTokens: calcTotalTokens(m),
          costUsd: Number(m.costUsd.toFixed(4)),
          avgTokPerSec: m.tpsValues?.length ? Math.round(m.tpsValues.reduce((a, b) => a + b, 0) / m.tpsValues.length) : null,
          avgTtftMs: sortedTtft.length ? Math.round(sortedTtft.reduce((a, b) => a + b, 0) / sortedTtft.length) : null,
          p95TtftMs: percentile(sortedTtft, 95),
          ttftSamples: sortedTtft.length,
          avgLatencyMs: sortedLatency.length ? Math.round(sortedLatency.reduce((a, b) => a + b, 0) / sortedLatency.length) : null,
          lastUsedAt: m.lastUsedAt || null,
        };
      })
      .sort((a, b) => b.requests - a.requests || b.totalTokens - a.totalTokens);

    // Overall summary
    const allTtft = logs
      .map((l) => l.first_token_ms)
      .filter((v) => v !== null && v !== undefined && Number(v) > 0)
      .map(Number)
      .sort((a, b) => a - b);
    const allLatency = logs
      .map((l) => l.latency_ms)
      .filter((v) => v !== null && v !== undefined && Number(v) > 0)
      .map(Number)
      .sort((a, b) => a - b);

    const totalCostUsd = subscriptions.reduce((sum, s) => sum + s.costUsd, 0);
    const totalRequests = models.reduce((sum, m) => sum + m.requests, 0);
    const totalTokens = models.reduce((sum, m) => sum + m.totalTokens, 0);

    const providerNameMap = new Map(rawProviders.map((p) => [`${p.app_type}::${p.id}`, p.name]));

    const recentLogs = logs.slice(0, 200).map((l) => {
      const newInput = calcNewInputTokens(l.input_tokens, l.cache_read_tokens, l.input_token_semantics, l.data_source, l.cache_creation_tokens);
      const tokPerSec = calcTokPerSec(l.output_tokens, l.latency_ms);
      const isSession = l.provider_id && l.provider_id.startsWith('_');
      const providerLabel = ['claude_jsonl', 'codex_jsonl', 'agy_jsonl'].includes(l.data_source)
        ? '本地会话'
        : isSession
        ? '会话日志'
        : providerNameMap.get(`${l.app_type}::${l.provider_id}`) || l.provider_id || '未知';
      return {
        requestId: l.request_id,
        appType: l.app_type,
        appLabel: getAppDisplayName(l.app_type),
        providerLabel,
        model: l.model,
        firstTokenMs: l.first_token_ms !== null && l.first_token_ms !== undefined ? Number(l.first_token_ms) : null,
        latencyMs: l.latency_ms ? Number(l.latency_ms) : null,
        tokPerSec,
        newInputTokens: newInput,
        inputTokens: Number(l.input_tokens || 0),
        outputTokens: Number(l.output_tokens || 0),
        cacheReadTokens: Number(l.cache_read_tokens || 0),
        costUsd: Number(Number(l.cost_usd || 0).toFixed(4)),
        statusCode: Number(l.status_code || 0),
        createdAt: Number(l.created_at || 0),
        dataSource: l.data_source || 'proxy',
      };
    });

    // Latest active app 5h / 7d quota summary for the desktop pet pill
    const nowSec = Math.floor(Date.now() / 1000);
    const targetApp = preferredApp && preferredApp !== 'all' ? preferredApp : null;
    // Claude Desktop's Code sessions are logged as 'claude' (by cc-switch and the
    // transcript reader), so the Desktop view counts both.
    const matchApps = (app) => (app === 'claude' || app === 'claude-desktop' ? ['claude', 'claude-desktop'] : [app]);
    const targetApps = targetApp ? matchApps(targetApp) : null;
    const appPlaceholders = (apps) => apps.map(() => '?').join(', ');
    const latestGlobalRow = targetApp
      ? queryAll(
          db,
          `SELECT app_type, provider_id, model, first_token_ms, created_at,
                  input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens, input_token_semantics, data_source
           FROM proxy_request_logs
           WHERE app_type IN (${appPlaceholders(targetApps)}) AND ${NOT_LOCAL_APP_SQL}
           ORDER BY created_at DESC
           LIMIT 1`,
          targetApps
        )[0]
      : queryAll(
          db,
          `SELECT app_type, provider_id, model, first_token_ms, created_at,
                  input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens, input_token_semantics, data_source
           FROM proxy_request_logs
           WHERE ${NOT_LOCAL_APP_SQL}
           ORDER BY created_at DESC
           LIMIT 1`
        )[0];
    const latestJsonlRow = claudeJsonlLogs.find((l) => !targetApps || targetApps.includes(l.app_type));
    const latestRow =
      latestJsonlRow && (!latestGlobalRow || latestJsonlRow.created_at > Number(latestGlobalRow.created_at || 0))
        ? latestJsonlRow
        : latestGlobalRow;

    let latestAppQuota = null;
    const rawAppT = targetApp || latestRow?.app_type || null;
    // Claude Desktop shares Claude Code's account and quota: show it as Claude
    const appT = rawAppT === 'claude-desktop' ? 'claude' : rawAppT;
    if (appT) {
      let latestContextTokens = 0;
      if (latestRow) {
        const latestNewInput = calcNewInputTokens(
          latestRow.input_tokens,
          latestRow.cache_read_tokens,
          latestRow.input_token_semantics,
          latestRow.data_source,
          latestRow.cache_creation_tokens
        );
        latestContextTokens =
          latestNewInput +
          Number(latestRow.cache_read_tokens || 0) +
          Number(latestRow.output_tokens || 0);
      }
      const win5hDb = queryAll(
        db,
        `SELECT COUNT(*) AS reqs, COALESCE(SUM(CAST(total_cost_usd AS REAL)), 0) AS cost
         FROM proxy_request_logs
         WHERE app_type IN (${appPlaceholders(matchApps(appT))}) AND created_at >= ? AND ${NOT_LOCAL_APP_SQL}`,
        [...matchApps(appT), nowSec - 5 * 3600]
      )[0] || { reqs: 0, cost: 0 };
      const win7dDb = queryAll(
        db,
        `SELECT COUNT(*) AS reqs, COALESCE(SUM(CAST(total_cost_usd AS REAL)), 0) AS cost
         FROM proxy_request_logs
         WHERE app_type IN (${appPlaceholders(matchApps(appT))}) AND created_at >= ? AND ${NOT_LOCAL_APP_SQL}`,
        [...matchApps(appT), nowSec - 7 * 86400]
      )[0] || { reqs: 0, cost: 0 };

      const addJsonl = (base, sinceSec) => {
        const extra = claudeJsonlLogs.filter((l) => matchApps(appT).includes(l.app_type) && l.created_at >= sinceSec);
        return {
          reqs: Number(base.reqs || 0) + extra.length,
          cost: Number(base.cost || 0) + extra.reduce((sum, l) => sum + Number(l.cost_usd || 0), 0),
        };
      };
      const win5h = addJsonl(win5hDb, nowSec - 5 * 3600);
      const win7d = addJsonl(win7dDb, nowSec - 7 * 86400);

      const activeProv = activeByApp[appT];
      const isAgy = appT === 'agy';
      const isLocalOAuth = appT === 'codex' || appT === 'claude' || appT === 'claude-desktop';
      latestAppQuota = {
        appType: appT,
        appLabel: getAppDisplayName(appT),
        latestModel: latestRow?.model || null,
        latestContextTokens,
        latestTtftMs: latestRow?.first_token_ms !== null && latestRow?.first_token_ms !== undefined
          ? Number(latestRow.first_token_ms)
          : null,
        cost5h: Number(Number(win5h.cost || 0).toFixed(2)),
        req5h: Number(win5h.reqs || 0),
        cost7d: Number(Number(win7d.cost || 0).toFixed(2)),
        req7d: Number(win7d.reqs || 0),
        codexRateLimits: appT === 'codex' ? readCodexLocalRateLimits() : null,
        agyQuota: isAgy ? readAgyStatusLineQuota() : null,
        activeProviderId: isAgy ? (activeProv?.id || 'agy-official') : activeProv?.id || (isLocalOAuth ? `local-${appT}` : null),
        activeProviderAppType: isAgy ? 'agy' : appT,
        activeProviderSupportsLive: isAgy || isLocalOAuth
          ? true
          : activeProv
            ? Boolean(detectLiveQuotaKind(activeProv, activeProv.settings_config))
            : false,
      };
    }

    return {
      ok: true,
      dbPath,
      range,
      updatedAt: Date.now(),
      summary: {
        totalCostUsd: Number(totalCostUsd.toFixed(4)),
        totalRequests,
        totalTokens,
        subscriptionCount: subscriptions.length,
        activeSubscriptionCount: subscriptions.filter((s) => s.isCurrent).length,
        modelCount: models.length,
        avgTtftMs: allTtft.length ? Math.round(allTtft.reduce((a, b) => a + b, 0) / allTtft.length) : null,
        p95TtftMs: percentile(allTtft, 95),
        ttftSamples: allTtft.length,
        avgLatencyMs: allLatency.length ? Math.round(allLatency.reduce((a, b) => a + b, 0) / allLatency.length) : null,
      },
      subscriptions,
      models,
      recentLogs,
      latestAppQuota,
    };
  } finally {
    providersDb?.close();
    db?.close();
  }
}

async function fetchJsonWithTimeout(url, options = {}, timeoutMs = 10000) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const res = await fetch(url, { ...options, signal: controller.signal });
    const text = await res.text();
    let json = null;
    try {
      json = JSON.parse(text);
    } catch {
      // non-json response
    }
    return { ok: res.ok, status: res.status, json, text, retryAfter: res.headers.get('retry-after') };
  } finally {
    clearTimeout(timer);
  }
}

async function fetchZhipuQuota(apiKey, baseUrl = '') {
  // The monitor endpoint expects the raw key ("Authorization: <KEY>", no "Bearer " prefix).
  // z.ai (international) accounts use api.z.ai instead of open.bigmodel.cn.
  const host = zhipuOrigin(baseUrl);
  if (!host) throw new Error('不支持此接口的额度查询');
  const url = `${host}/api/monitor/usage/quota/limit`;
  const call = (authValue) =>
    fetchJsonWithTimeout(url, {
      method: 'GET',
      headers: {
        Authorization: authValue,
        'Content-Type': 'application/json',
      },
    });
  let res = await call(apiKey);
  if (res.status === 401 || res.status === 403) {
    // Fall back to the Bearer form in case the endpoint changes
    res = await call(`Bearer ${apiKey}`);
  }
  const success = res.json && (res.json.success === true || Number(res.json.code) === 200);
  if (!res.ok || !success) {
    if (res.status === 401 || res.status === 403) throw new Error('智谱 API Key 无效或无权查询套餐额度');
    throw new Error(res.json?.msg || `智谱额度接口 HTTP ${res.status}`);
  }
  const data = res.json.data || {};
  const limits = Array.isArray(data.limits) ? data.limits : [];
  const windows = limits.map((l) => {
    let label = l.type;
    if (l.type === 'TOKENS_LIMIT') {
      label = l.unit === 3 ? `${l.number}小时Token` : l.unit === 6 ? `周期Token` : 'Token额度';
    } else if (l.type === 'TIME_LIMIT') {
      label = `工具调用(${l.currentValue ?? 0}/${l.usage ?? 0})`;
    }
    return {
      label,
      usedPercent: Number(l.percentage ?? 0),
      remaining: l.remaining ?? null,
      total: l.usage ?? null,
      resetsAt: l.nextResetTime ? Number(l.nextResetTime) : null,
      nextResetTime: l.nextResetTime || null,
      windowMs: l.unit === 3 ? Number(l.number || 5) * 3600 * 1000 : null,
    };
  });
  const primary = limits.find((l) => l.type === 'TOKENS_LIMIT') || limits[0];
  return {
    kind: 'zhipu',
    planLevel: data.level || 'coding',
    usedPercent: primary ? Number(primary.percentage ?? 0) : null,
    windows,
    summaryText: windows.map((w) => `${w.label} ${w.usedPercent}%`).join(' · '),
  };
}

function readCodexAuthToken() {
  const codexHome = process.env.CODEX_HOME || path.join(os.homedir(), '.codex');
  const cliPath = path.join(codexHome, 'auth.json');
  if (fs.existsSync(cliPath)) {
    const data = safeParseJson(fs.readFileSync(cliPath, 'utf8'), {});
    const token = data?.tokens?.access_token;
    if (token) return { token, accountId: data?.tokens?.account_id || null, source: 'codex-cli' };
  }
  return null;
}

function codexWindowLabel(w, fallback) {
  const secs = Number(w?.limit_window_seconds || 0);
  if (!secs) return fallback;
  if (secs >= 7 * 86400) return '周额度';
  if (secs >= 86400) return `${Math.round(secs / 86400)}天额度`;
  return `${Math.round(secs / 3600)}h额度`;
}

function codexWindowResetAt(w) {
  if (!w) return null;
  if (w.reset_at) return Number(w.reset_at) * 1000;
  if (w.reset_after_seconds !== undefined) return Date.now() + Number(w.reset_after_seconds) * 1000;
  return null;
}

function buildCodexUsageFromLocal(local, reason) {
  const windows = [local.primary, local.secondary].filter(Boolean);
  return {
    kind: 'codex_oauth',
    source: 'local',
    usedPercent: local.primary ? local.primary.usedPercent : null,
    windows,
    summaryText: windows.length
      ? `${windows.map((w) => `${w.label} ${w.usedPercent}%`).join(' · ')}（本地会话）`
      : reason || '暂无额度数据',
  };
}

async function fetchCodexOAuthQuota() {
  const auth = readCodexAuthToken();
  let apiError = null;
  if (auth) {
    try {
      const headers = {
        Authorization: `Bearer ${auth.token}`,
        Accept: 'application/json',
        'User-Agent': 'codex-cli',
      };
      if (auth.accountId) headers['ChatGPT-Account-Id'] = auth.accountId;
      const res = await fetchJsonWithTimeout('https://chatgpt.com/backend-api/wham/usage', { method: 'GET', headers });
      if (!res.ok || !res.json) {
        throw new Error(res.status === 401 ? 'Codex 登录已过期，请运行 codex 重新登录' : `Codex 用量接口 HTTP ${res.status}`);
      }
      const rl = res.json.rate_limit || {};
      const pw = rl.primary_window;
      const sw = rl.secondary_window;
      const windows = [];
      const winMs = (w, fallback) => (Number(w?.limit_window_seconds || 0) * 1000) || fallback;
      if (pw) windows.push({ label: codexWindowLabel(pw, '5h额度'), usedPercent: Number(pw.used_percent ?? 0), resetsAt: codexWindowResetAt(pw), windowMs: winMs(pw, 5 * 3600 * 1000) });
      if (sw) windows.push({ label: codexWindowLabel(sw, '周额度'), usedPercent: Number(sw.used_percent ?? 0), resetsAt: codexWindowResetAt(sw), windowMs: winMs(sw, 7 * 86400 * 1000) });
      const plan = res.json.plan_type || null;
      return {
        kind: 'codex_oauth',
        source: 'api',
        planLevel: plan,
        usedPercent: pw ? Number(pw.used_percent ?? 0) : null,
        limitReached: Boolean(rl.limit_reached),
        windows,
        summaryText: `${plan ? `ChatGPT ${plan}` : 'ChatGPT'}${windows.length ? ` · ${windows.map((w) => `${w.label} ${w.usedPercent}%`).join(' · ')}` : ' · 已连接'}`,
      };
    } catch (err) {
      apiError = err?.message || String(err);
    }
  }
  // Fallback: rate_limits recorded in the newest local Codex session log
  const local = readCodexLocalRateLimits();
  if (local && (local.primary || local.secondary)) return buildCodexUsageFromLocal(local);
  throw new Error(apiError || '未找到 Codex 登录信息（请先运行 codex 登录 ChatGPT 账号）');
}

function readClaudeCredentials() {
  const configDir = process.env.CLAUDE_CONFIG_DIR || path.join(os.homedir(), '.claude');
  const credPath = path.join(configDir, '.credentials.json');
  if (!fs.existsSync(credPath)) return null;
  const data = safeParseJson(fs.readFileSync(credPath, 'utf8'), {});
  return data.claudeAiOauth || null;
}

// All Claude entries (claude / claude-desktop / official providers / local-*) share one
// subscription account, and /api/oauth/usage rate-limits aggressively. Share one cached
// result across callers, dedupe concurrent requests, and back off on 429.
const CLAUDE_QUOTA_TTL_MS = 60 * 1000;
const CLAUDE_QUOTA_BACKOFF_MIN_MS = 2 * 60 * 1000;
const CLAUDE_QUOTA_BACKOFF_MAX_MS = 15 * 60 * 1000;
const claudeQuotaState = { lastOk: null, lastOkAt: 0, inFlight: null, blockedUntil: 0, backoffMs: 0, lastError: null };

// The last good quota survives pet restarts, so an access token that expired while
// Claude Code was closed still shows the most recent numbers.
function claudeQuotaCachePath() {
  const base = process.env.APPDATA || path.join(os.homedir(), '.config');
  return path.join(base, 'cc-pet', 'claude-quota.json');
}

function loadClaudeQuotaCache() {
  try {
    const j = JSON.parse(fs.readFileSync(claudeQuotaCachePath(), 'utf8'));
    if (j?.usage && Number(j.at) > 0) return j;
  } catch {
    // no cache yet
  }
  return null;
}

function saveClaudeQuotaCache(usage, at) {
  try {
    const p = claudeQuotaCachePath();
    fs.mkdirSync(path.dirname(p), { recursive: true });
    fs.writeFileSync(p, JSON.stringify({ usage, at }));
  } catch {
    // cache is best-effort
  }
}

function staleClaudeQuota(reason) {
  const s = claudeQuotaState;
  if (!s.lastOk) {
    const cached = loadClaudeQuotaCache();
    if (!cached) return null;
    s.lastOk = cached.usage;
    s.lastOkAt = cached.at;
  }
  const ageMin = Math.max(1, Math.round((Date.now() - s.lastOkAt) / 60000));
  const ageText = ageMin < 60 ? `${ageMin} 分钟前` : ageMin < 1440 ? `${Math.round(ageMin / 60)} 小时前` : `${Math.round(ageMin / 1440)} 天前`;
  return { ...s.lastOk, stale: true, staleReason: reason, fetchedAt: s.lastOkAt, summaryText: `${s.lastOk.summaryText}（${ageText}）` };
}

// --- keeping the Claude login fresh ---------------------------------------------------
// The access token in ~/.claude/.credentials.json lasts a few hours and Claude Code only
// refreshes it while it runs. When it has expired the pet refreshes it itself with the
// stored refresh token, exactly like Claude Code does, and writes the new pair back.
// The refresh token is single-use, so the refresh runs under the same lock Claude Code
// takes (proper-lockfile style mkdir locks on ~/.claude/.oauth_refresh.lock and
// ~/.claude.lock, stale after 60s, mtime touched every 5s): the two never refresh at once,
// and after taking the lock the file is re-read, so a token someone else just refreshed is
// used instead of being refreshed again.
const CLAUDE_OAUTH_TOKEN_URL = 'https://platform.claude.com/v1/oauth/token';
const CLAUDE_OAUTH_CLIENT_ID = '9d1c250a-e61b-44d9-88ed-5944d1962f5e';
const CLAUDE_OAUTH_DEFAULT_SCOPES = ['user:inference', 'user:profile', 'user:sessions:claude_code'];
const CLAUDE_TOKEN_EXPIRY_MARGIN_MS = 5 * 60 * 1000;
const CLAUDE_LOCK_STALE_MS = 60 * 1000;
const CLAUDE_LOCK_UPDATE_MS = 5 * 1000;
const CLAUDE_LOCK_RETRIES = 5;
const CLAUDE_REFRESH_MIN_INTERVAL_MS = 2 * 60 * 1000;
const claudeRefreshState = { lastAttemptAt: 0, inFlight: null, deadRefreshToken: null };

function claudeConfigDir() {
  return process.env.CLAUDE_CONFIG_DIR || path.join(os.homedir(), '.claude');
}

function claudeTokenExpired(cred, marginMs = 0) {
  return Boolean(cred?.expiresAt) && Number(cred.expiresAt) - marginMs < Date.now();
}

// mkdir is atomic: whoever creates the directory holds the lock. A lock whose mtime has
// not been touched for CLAUDE_LOCK_STALE_MS belongs to a dead process and is taken over.
function tryTakeMkdirLock(lockPath) {
  try {
    fs.mkdirSync(lockPath);
    return true;
  } catch (err) {
    if (err?.code !== 'EEXIST') throw err;
  }
  let st = null;
  try {
    st = fs.statSync(lockPath);
  } catch (err) {
    if (err?.code !== 'ENOENT') throw err; // ENOENT: released in between
  }
  if (st && Date.now() - st.mtimeMs <= CLAUDE_LOCK_STALE_MS) return false;
  try {
    if (st) fs.rmSync(lockPath, { recursive: true, force: true });
    fs.mkdirSync(lockPath);
    return true;
  } catch {
    return false;
  }
}

function releaseMkdirLock(lockPath) {
  try {
    fs.rmSync(lockPath, { recursive: true, force: true });
  } catch {
    // best-effort; it goes stale after a minute anyway
  }
}

async function acquireClaudeRefreshLock() {
  const dir = claudeConfigDir();
  let realDir = dir;
  try {
    realDir = fs.realpathSync(dir);
  } catch {
    // keep the plain path
  }
  const lockPaths = [path.join(dir, '.oauth_refresh.lock'), `${realDir}.lock`];
  for (let attempt = 0; attempt <= CLAUDE_LOCK_RETRIES; attempt++) {
    if (tryTakeMkdirLock(lockPaths[0])) {
      if (tryTakeMkdirLock(lockPaths[1])) {
        const touch = setInterval(() => {
          const t = new Date();
          for (const p of lockPaths) {
            try {
              fs.utimesSync(p, t, t);
            } catch {
              // ignore
            }
          }
        }, CLAUDE_LOCK_UPDATE_MS);
        if (typeof touch.unref === 'function') touch.unref();
        return {
          release() {
            clearInterval(touch);
            releaseMkdirLock(lockPaths[1]);
            releaseMkdirLock(lockPaths[0]);
          },
        };
      }
      releaseMkdirLock(lockPaths[0]);
    }
    if (attempt < CLAUDE_LOCK_RETRIES) await new Promise((r) => setTimeout(r, 1000 + Math.random() * 1000));
  }
  return null;
}

function writeClaudeCredentialsFile(credPath, text) {
  const tmp = `${credPath}.cc-pet-${process.pid}.tmp`;
  try {
    fs.writeFileSync(tmp, text, { mode: 0o600 });
    fs.renameSync(tmp, credPath);
  } catch (err) {
    try {
      fs.unlinkSync(tmp);
    } catch {
      // ignore
    }
    // rename can fail on Windows while another process has the file open; the new
    // refresh token must not be lost, so fall back to an in-place write.
    appendSpawnDebugLog(`[claude-refresh] atomic write failed (${err?.code || err}), writing in place`);
    fs.writeFileSync(credPath, text, { mode: 0o600 });
  }
}

async function refreshClaudeTokenLocked() {
  const s = claudeRefreshState;
  const before = readClaudeCredentials();
  if (!before?.refreshToken) return false;
  if (!claudeTokenExpired(before, CLAUDE_TOKEN_EXPIRY_MARGIN_MS)) return true;
  if (before.refreshTokenExpiresAt && Number(before.refreshTokenExpiresAt) < Date.now()) return false;
  if (s.deadRefreshToken === before.refreshToken) return false;

  const lock = await acquireClaudeRefreshLock();
  if (!lock) {
    appendSpawnDebugLog('[claude-refresh] lock busy, skipped');
    // Whoever holds the lock is most likely refreshing right now.
    return !claudeTokenExpired(readClaudeCredentials());
  }
  try {
    const credPath = path.join(claudeConfigDir(), '.credentials.json');
    const raw = safeParseJson(fs.readFileSync(credPath, 'utf8'), null);
    const cur = raw?.claudeAiOauth;
    if (!cur?.refreshToken) return false;
    if (cur.accessToken !== before.accessToken || !claudeTokenExpired(cur, CLAUDE_TOKEN_EXPIRY_MARGIN_MS)) {
      appendSpawnDebugLog('[claude-refresh] already refreshed by another process');
      return !claudeTokenExpired(cur);
    }
    const scopes = Array.isArray(cur.scopes) && cur.scopes.length ? cur.scopes : CLAUDE_OAUTH_DEFAULT_SCOPES;
    const res = await fetchJsonWithTimeout(
      CLAUDE_OAUTH_TOKEN_URL,
      {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', Accept: 'application/json', 'User-Agent': 'claude-code' },
        body: JSON.stringify({
          grant_type: 'refresh_token',
          refresh_token: cur.refreshToken,
          client_id: CLAUDE_OAUTH_CLIENT_ID,
          scope: scopes.join(' '),
        }),
      },
      30000
    );
    const j = res.json;
    if (!res.ok || !j?.access_token) {
      const code = typeof j?.error === 'string' ? j.error : j?.error?.type || '';
      appendSpawnDebugLog(`[claude-refresh] failed HTTP ${res.status} ${code}`);
      // A rejected refresh token stays rejected: don't keep retrying it.
      if (res.status === 400 || res.status === 401) s.deadRefreshToken = cur.refreshToken;
      return false;
    }
    const now = Date.now();
    const next = {
      ...cur,
      accessToken: j.access_token,
      refreshToken: j.refresh_token || cur.refreshToken,
      expiresAt: now + Number(j.expires_in || 0) * 1000,
    };
    if (Number(j.refresh_token_expires_in) > 0) next.refreshTokenExpiresAt = now + Number(j.refresh_token_expires_in) * 1000;
    if (typeof j.scope === 'string' && j.scope.trim()) next.scopes = j.scope.split(/\s+/).filter(Boolean);
    writeClaudeCredentialsFile(credPath, JSON.stringify({ ...raw, claudeAiOauth: next }));
    appendSpawnDebugLog(`[claude-refresh] ok, expires ${new Date(next.expiresAt).toISOString()}`);
    return true;
  } finally {
    lock.release();
  }
}

// Resolves to true when the stored login is fresh afterwards. Throttled and single-flight.
function refreshClaudeLogin() {
  const s = claudeRefreshState;
  if (s.inFlight) return s.inFlight;
  if (Date.now() - s.lastAttemptAt < CLAUDE_REFRESH_MIN_INTERVAL_MS) return Promise.resolve(false);
  s.lastAttemptAt = Date.now();
  s.inFlight = refreshClaudeTokenLocked()
    .catch((err) => {
      appendSpawnDebugLog(`[claude-refresh] error: ${err?.message || err}`);
      return false;
    })
    .finally(() => {
      s.inFlight = null;
    });
  return s.inFlight;
}

async function fetchClaudeOAuthQuota() {
  const s = claudeQuotaState;
  const now = Date.now();
  if (s.lastOk && now - s.lastOkAt < CLAUDE_QUOTA_TTL_MS) return s.lastOk;
  if (now < s.blockedUntil) {
    const stale = staleClaudeQuota(s.lastError);
    if (stale) return stale;
    throw new Error(`${s.lastError || 'Claude 用量接口限流'}，${Math.ceil((s.blockedUntil - now) / 1000)} 秒后重试`);
  }
  if (s.inFlight) return s.inFlight;
  s.inFlight = fetchClaudeOAuthQuotaUncached()
    .catch(async (err) => {
      if (!err?.awaitingRefresh) throw err;
      if (!(await refreshClaudeLogin())) throw err;
      return fetchClaudeOAuthQuotaUncached();
    })
    .then((usage) => {
      s.lastOk = usage;
      s.lastOkAt = Date.now();
      saveClaudeQuotaCache(usage, s.lastOkAt);
      s.backoffMs = 0;
      s.blockedUntil = 0;
      s.lastError = null;
      return usage;
    })
    .catch((err) => {
      if (err?.rateLimited) {
        s.backoffMs = Math.min(CLAUDE_QUOTA_BACKOFF_MAX_MS, s.backoffMs ? s.backoffMs * 2 : CLAUDE_QUOTA_BACKOFF_MIN_MS);
        const retryMs = Number(err.retryAfterMs) > 0 ? Math.min(Number(err.retryAfterMs), CLAUDE_QUOTA_BACKOFF_MAX_MS) : 0;
        s.blockedUntil = Date.now() + Math.max(s.backoffMs, retryMs);
        s.lastError = '用量接口限流';
        const stale = staleClaudeQuota(s.lastError);
        if (stale) return stale;
      }
      // Any other failure (expired login, network error, timeout, proxy hiccup): keep showing
      // the last good numbers marked with their age, instead of "fetch failed".
      const reason = err?.name === 'AbortError' ? '用量接口超时' : String(err?.message || err);
      const stale = staleClaudeQuota(reason);
      if (stale) return stale;
      throw err;
    })
    .finally(() => {
      s.inFlight = null;
    });
  return s.inFlight;
}

async function fetchClaudeOAuthQuotaUncached() {
  const cred = readClaudeCredentials();
  if (!cred?.accessToken) {
    throw new Error('未找到 Claude 订阅登录信息（请先运行 claude 并用 Pro/Max 账号登录）');
  }
  if (cred.expiresAt && Number(cred.expiresAt) < Date.now()) {
    // Claude Code refreshes the access token on its next run; until then keep showing the
    // last known quota instead of an "expired" error.
    const err = new Error('等待 Claude 下次运行后更新额度');
    err.awaitingRefresh = true;
    throw err;
  }
  const res = await fetchJsonWithTimeout('https://api.anthropic.com/api/oauth/usage', {
    method: 'GET',
    headers: {
      Authorization: `Bearer ${cred.accessToken}`,
      Accept: 'application/json',
      'anthropic-beta': 'oauth-2025-04-20',
      'User-Agent': 'claude-code',
    },
  });
  if (!res.ok || !res.json) {
    if (res.status === 401) {
      const err = new Error('等待 Claude 下次运行后更新额度');
      err.awaitingRefresh = true;
      throw err;
    }
    if (res.status === 429 || res.json?.error?.type === 'rate_limit_error') {
      const err = new Error(res.json?.error?.message || 'Claude 用量接口限流');
      err.rateLimited = true;
      const ra = Number(res.retryAfter);
      if (ra > 0) err.retryAfterMs = ra * 1000;
      throw err;
    }
    throw new Error(res.json?.error?.message || `Claude 用量接口 HTTP ${res.status}`);
  }
  const j = res.json;
  const defs = [
    ['five_hour', '5h额度', 5 * 3600 * 1000],
    ['seven_day', '周额度', 7 * 86400 * 1000],
    ['seven_day_opus', '周Opus', 7 * 86400 * 1000],
    ['seven_day_sonnet', '周Sonnet', 7 * 86400 * 1000],
  ];
  const windows = [];
  for (const [field, label, windowMs] of defs) {
    const w = j[field];
    if (!w || w.utilization === null || w.utilization === undefined) continue;
    const resetMs = w.resets_at ? Date.parse(w.resets_at) : NaN;
    windows.push({
      label,
      usedPercent: Math.round(Number(w.utilization) * 10) / 10,
      resetsAt: Number.isNaN(resetMs) ? null : resetMs,
      windowMs,
    });
  }
  const plan = cred.subscriptionType || null;
  return {
    kind: 'claude_oauth',
    source: 'api',
    planLevel: plan,
    usedPercent: windows[0]?.usedPercent ?? null,
    windows,
    summaryText: `${plan ? `Claude ${plan}` : 'Claude'}${windows.length ? ` · ${windows.map((w) => `${w.label} ${w.usedPercent}%`).join(' · ')}` : ' · 已连接'}`,
  };
}

function formatAgyBucketLabel(key) {
  if (key === 'gemini-5h') return 'Gemini 5h';
  if (key === 'gemini-weekly') return 'Gemini 周';
  if (key === '3p-5h') return 'Claude/GPT 5h';
  if (key === '3p-weekly') return 'Claude/GPT 周';
  return key;
}

function readAgyStatusLineQuota() {
  const quotaFile = path.join(os.homedir(), '.gemini', 'antigravity-cli', 'cc-pet-quota.json');
  if (!fs.existsSync(quotaFile)) return null;
  const cached = safeParseJson(fs.readFileSync(quotaFile, 'utf8'), null);
  const quota = cached?.payload?.quota;
  if (!quota || typeof quota !== 'object') return null;

  const entries = Object.entries(quota).filter(
    ([, val]) => val && typeof val === 'object' && val.remaining_fraction !== undefined && val.remaining_fraction !== null
  );
  if (!entries.length) return null;

  const windows = entries.map(([key, val]) => {
    const remFrac = Math.max(0, Math.min(1, Number(val.remaining_fraction)));
    let remainingPercent = Math.round(remFrac * 1000) / 10;
    let usedPercent = Math.round((100 - remainingPercent) * 10) / 10;
    let resetsAt = null;
    if (val.reset_time) {
      const t = Date.parse(val.reset_time);
      if (!Number.isNaN(t) && t > 0) resetsAt = t;
    } else if (val.reset_in_seconds !== undefined && val.reset_in_seconds !== null) {
      const baseTs = Number(cached?.updatedAt) || Date.now();
      resetsAt = baseTs + Number(val.reset_in_seconds) * 1000;
    }
    const isExpired = Boolean(resetsAt && resetsAt <= Date.now());
    if (isExpired) {
      remainingPercent = 100;
      usedPercent = 0;
      resetsAt = null;
    }
    const windowMs = /5h/i.test(key) ? 5 * 3600 * 1000 : /weekly/i.test(key) ? 7 * 86400 * 1000 : null;
    return {
      key,
      label: formatAgyBucketLabel(key),
      remainingPercent,
      usedPercent,
      resetsAt,
      windowMs,
      expired: isExpired,
      resetTime: val.reset_time || null,
      resetInSeconds: val.reset_in_seconds !== undefined ? Number(val.reset_in_seconds) : null,
    };
  });

  const fiveHour = windows.find((w) => w.key === 'gemini-5h') || windows.find((w) => /5h/i.test(w.key)) || null;
  const weekly = windows.find((w) => w.key === 'gemini-weekly') || windows.find((w) => /weekly/i.test(w.key)) || null;
  const primary = fiveHour || windows[0];

  return {
    kind: 'agy_statusline',
    updatedAt: cached.updatedAt || null,
    usedPercent: primary ? primary.usedPercent : null,
    remainingPercent: primary ? primary.remainingPercent : null,
    fiveHour,
    weekly,
    windows,
    summaryText: windows.map((w) => `${w.label} 剩${w.remainingPercent}%`).join(' · '),
  };
}

// CST is kept as China Standard Time (+08:00), matching the previous behaviour
const TZ_ABBREV_OFFSETS = {
  UTC: 'Z', GMT: 'Z', Z: 'Z',
  JST: '+09:00', KST: '+09:00',
  CST: '+08:00', HKT: '+08:00', SGT: '+08:00', AWST: '+08:00',
  IST: '+05:30',
  CET: '+01:00', CEST: '+02:00', BST: '+01:00',
  EST: '-05:00', EDT: '-04:00', CDT: '-05:00',
  MST: '-07:00', MDT: '-06:00', PST: '-08:00', PDT: '-07:00',
  AEST: '+10:00', AEDT: '+11:00',
};

function parseAgyCliResetTime(str) {
  const s = String(str || '').trim();
  if (!s || s.startsWith('1970-01-01')) return null;
  if (/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}/.test(s)) {
    const ts = Date.parse(s);
    return Number.isNaN(ts) ? null : new Date(ts).toISOString();
  }
  const m = s.match(/^(\d{4}-\d{2}-\d{2})\s+(\d{2}:\d{2})(?::(\d{2}))?(?:\s+([A-Z]{2,5}|[+-]\d{2}:?\d{2}))?$/);
  if (!m) return null;
  const [, datePart, hmPart, secPart, tzPart] = m;
  if (datePart.startsWith('1970-01-01')) return null;
  const timeFull = `${hmPart}:${secPart || '00'}`;
  let tzSuffix = '';
  if (tzPart) {
    if (/^[+-]\d{2}:?\d{2}$/.test(tzPart)) {
      tzSuffix = tzPart.includes(':') ? tzPart : `${tzPart.slice(0, 3)}:${tzPart.slice(3)}`;
    } else {
      // Unknown abbreviations fall back to local time (no suffix) instead of producing NaN
      tzSuffix = TZ_ABBREV_OFFSETS[tzPart] || '';
    }
  }
  const ts = Date.parse(`${datePart}T${timeFull}${tzSuffix}`);
  return Number.isNaN(ts) ? null : new Date(ts).toISOString();
}

function parseAgyUsageOutput(stdout) {
  const lines = String(stdout || '').split(/\r?\n/);
  const quota = {};
  for (const rawLine of lines) {
    const line = rawLine.trim();
    if (!line) continue;
    const m = line.match(
      /^(Gemini Models|Claude and GPT models)\s+(Weekly Limit Remaining|Five Hour Limit Remaining)\s+(\d+(?:\.\d+)?)%(?:\s+(.+?))?\s*$/i
    );
    if (!m) continue;
    const isGemini = /^Gemini/i.test(m[1]);
    const isWeekly = /^Weekly/i.test(m[2]);
    const key = `${isGemini ? 'gemini' : '3p'}-${isWeekly ? 'weekly' : '5h'}`;
    const pct = Math.max(0, Math.min(100, Number(m[3])));
    const resetIso = m[4] ? parseAgyCliResetTime(m[4]) : null;
    quota[key] = {
      remaining_fraction: pct / 100,
      reset_time: resetIso,
      reset_in_seconds: resetIso ? Math.max(0, Math.round((Date.parse(resetIso) - Date.now()) / 1000)) : null,
    };
  }
  return Object.keys(quota).length ? quota : null;
}

function writeAgyQuotaCache(parsedQuota) {
  const dir = path.join(os.homedir(), '.gemini', 'antigravity-cli');
  fs.mkdirSync(dir, { recursive: true });
  const target = path.join(dir, 'cc-pet-quota.json');
  const existing = fs.existsSync(target) ? safeParseJson(fs.readFileSync(target, 'utf8'), {}) : {};
  const nextDoc = {
    updatedAt: Date.now(),
    payload: {
      ...(existing?.payload && typeof existing.payload === 'object' ? existing.payload : { product: 'antigravity' }),
      source: 'agy_cli',
      quota: parsedQuota,
    },
  };
  const tmp = path.join(dir, `cc-pet-quota.${process.pid}.tmp`);
  fs.writeFileSync(tmp, JSON.stringify(nextDoc, null, 2), 'utf8');
  try {
    fs.renameSync(tmp, target);
  } catch {
    fs.writeFileSync(target, JSON.stringify(nextDoc, null, 2), 'utf8');
    try { fs.unlinkSync(tmp); } catch {}
  }
}

function getAgyExecutableCandidates() {
  const candidates = ['agy'];
  if (process.platform === 'win32') {
    const localAppData = process.env.LOCALAPPDATA || path.join(os.homedir(), 'AppData', 'Local');
    const winExe = path.join(localAppData, 'agy', 'bin', 'agy.exe');
    if (fs.existsSync(winExe)) candidates.push(winExe);
    const cliExe = path.join(os.homedir(), '.gemini', 'antigravity-cli', 'bin', 'agy.exe');
    if (fs.existsSync(cliExe)) candidates.push(cliExe);
  }
  return candidates;
}

function quoteWin32Arg(arg) {
  const s = String(arg ?? '');
  if (s.length > 0 && !/[\s"]/.test(s)) return s;
  return `"${s.replace(/(\\*)"/g, '$1$1\\"').replace(/(\\+)$/, '$1$1')}"`;
}

const HIDDEN_CONSOLE_CS = `
using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading.Tasks;

public static class CcPetHiddenRunner {
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
  struct STARTUPINFO {
    public int cb;
    public string lpReserved;
    public string lpDesktop;
    public string lpTitle;
    public int dwX, dwY, dwXSize, dwYSize;
    public int dwXCountChars, dwYCountChars, dwFillAttribute, dwFlags;
    public short wShowWindow, cbReserved2;
    public IntPtr lpReserved2, hStdInput, hStdOutput, hStdError;
  }
  [StructLayout(LayoutKind.Sequential)]
  struct PROCESS_INFORMATION {
    public IntPtr hProcess, hThread;
    public int dwProcessId, dwThreadId;
  }
  [StructLayout(LayoutKind.Sequential)]
  struct SECURITY_ATTRIBUTES {
    public int nLength;
    public IntPtr lpSecurityDescriptor;
    public bool bInheritHandle;
  }
  [DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
  static extern IntPtr CreateDesktop(string lpszDesktop, IntPtr lpszDevice, IntPtr pDevmode, int dwFlags, uint dwDesiredAccess, IntPtr lpsa);
  [DllImport("user32.dll", SetLastError = true)]
  static extern bool CloseDesktop(IntPtr hDesktop);
  [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
  static extern bool CreateProcess(string lpApp, string lpCmd, IntPtr lpPA, IntPtr lpTA, bool bInherit, uint dwFlags, IntPtr lpEnv, string lpDir, ref STARTUPINFO lpSI, out PROCESS_INFORMATION lpPI);
  [DllImport("kernel32.dll", SetLastError = true)]
  static extern bool CreatePipe(out IntPtr hRead, out IntPtr hWrite, ref SECURITY_ATTRIBUTES lpAttr, int nSize);
  [DllImport("kernel32.dll", SetLastError = true)]
  static extern bool SetHandleInformation(IntPtr hObj, int dwMask, int dwFlags);
  [DllImport("kernel32.dll", SetLastError = true)]
  static extern bool CloseHandle(IntPtr hObj);
  [DllImport("kernel32.dll", SetLastError = true)]
  static extern uint WaitForSingleObject(IntPtr hHandle, int dwMs);
  [DllImport("kernel32.dll", SetLastError = true)]
  static extern bool GetExitCodeProcess(IntPtr hProc, out int lpCode);
  [DllImport("kernel32.dll", SetLastError = true)]
  static extern bool TerminateProcess(IntPtr hProc, uint uCode);

  public static int Run(string commandLine, int timeoutMs, out string stdout, out string stderr, out int win32Err, out int deskErr) {
    stdout = ""; stderr = ""; win32Err = 0; deskErr = 0;
    IntPtr hDesk = CreateDesktop("CcPetHidden", IntPtr.Zero, IntPtr.Zero, 0, 0x000001FF, IntPtr.Zero);
    if (hDesk == IntPtr.Zero) deskErr = Marshal.GetLastWin32Error();
    var sa = new SECURITY_ATTRIBUTES { nLength = Marshal.SizeOf(typeof(SECURITY_ATTRIBUTES)), bInheritHandle = true };
    IntPtr inRead, inWrite, outRead, outWrite, errRead, errWrite;
    if (!CreatePipe(out inRead, out inWrite, ref sa, 0)) { win32Err = Marshal.GetLastWin32Error(); if (hDesk != IntPtr.Zero) CloseDesktop(hDesk); return -1; }
    if (!CreatePipe(out outRead, out outWrite, ref sa, 0)) { win32Err = Marshal.GetLastWin32Error(); CloseHandle(inRead); CloseHandle(inWrite); if (hDesk != IntPtr.Zero) CloseDesktop(hDesk); return -1; }
    if (!CreatePipe(out errRead, out errWrite, ref sa, 0)) { win32Err = Marshal.GetLastWin32Error(); CloseHandle(inRead); CloseHandle(inWrite); CloseHandle(outRead); CloseHandle(outWrite); if (hDesk != IntPtr.Zero) CloseDesktop(hDesk); return -1; }
    SetHandleInformation(inWrite, 1, 0);
    SetHandleInformation(outRead, 1, 0);
    SetHandleInformation(errRead, 1, 0);
    CloseHandle(inWrite);

    var si = new STARTUPINFO {
      cb = Marshal.SizeOf(typeof(STARTUPINFO)),
      lpDesktop = hDesk != IntPtr.Zero ? "WinSta0\\\\CcPetHidden" : null,
      dwFlags = 0x00000101,
      wShowWindow = 0,
      hStdInput = inRead,
      hStdOutput = outWrite,
      hStdError = errWrite
    };
    PROCESS_INFORMATION pi;
    // Use CREATE_NO_WINDOW (0x08000000) together with a hidden Win32 desktop so neither
    // Windows Terminal nor any grandchild console window can ever appear on the user's desktop.
    if (!CreateProcess(null, commandLine, IntPtr.Zero, IntPtr.Zero, true, 0x08000000, IntPtr.Zero, null, ref si, out pi)) {
      win32Err = Marshal.GetLastWin32Error();
      CloseHandle(inRead); CloseHandle(outRead); CloseHandle(outWrite); CloseHandle(errRead); CloseHandle(errWrite);
      if (hDesk != IntPtr.Zero) CloseDesktop(hDesk);
      return -1;
    }
    CloseHandle(inRead);
    CloseHandle(outWrite);
    CloseHandle(errWrite);

    var outTask = Task.Run(() => { using (var fs = new FileStream(new Microsoft.Win32.SafeHandles.SafeFileHandle(outRead, true), FileAccess.Read)) using (var sr = new StreamReader(fs, Encoding.UTF8)) return sr.ReadToEnd(); });
    var errTask = Task.Run(() => { using (var fs = new FileStream(new Microsoft.Win32.SafeHandles.SafeFileHandle(errRead, true), FileAccess.Read)) using (var sr = new StreamReader(fs, Encoding.UTF8)) return sr.ReadToEnd(); });

    uint wait = WaitForSingleObject(pi.hProcess, timeoutMs);
    int exitCode = -1;
    if (wait == 0x00000102) {
      TerminateProcess(pi.hProcess, 1);
      exitCode = -2;
    } else {
      GetExitCodeProcess(pi.hProcess, out exitCode);
    }
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    Task.WaitAll(outTask, errTask);
    if (hDesk != IntPtr.Zero) CloseDesktop(hDesk);
    stdout = outTask.Result;
    stderr = errTask.Result;
    return exitCode;
  }
}
`;

function appendSpawnDebugLog(line) {
  try {
    const logPath = path.join(os.tmpdir(), 'cc-pet-spawn.log');
    try {
      const st = fs.statSync(logPath);
      if (st.size > 128 * 1024) fs.truncateSync(logPath, 0);
    } catch {}
    fs.appendFileSync(logPath, `${new Date().toISOString()} ${line}\n`, 'utf8');
  } catch {}
}

function execHiddenConsoleWin32(cmd, args, timeoutMs, logTag = 'agy-cli', options = {}) {
  return new Promise((resolve, reject) => {
    const startedAt = Date.now();
    const commandLine = [cmd, ...args].map(quoteWin32Arg).join(' ');
    appendSpawnDebugLog(`[${logTag}] start cmd=${commandLine}`);
    const psScript = [
      '[Console]::OutputEncoding = [System.Text.Encoding]::UTF8',
      `Add-Type -TypeDefinition @'\n${HIDDEN_CONSOLE_CS}\n'@`,
      '$o = ""; $e = ""; $w = 0; $de = 0',
      `$c = [CcPetHiddenRunner]::Run($env:CC_PET_HIDDEN_CMD, ${Number(timeoutMs) || 30000}, [ref]$o, [ref]$e, [ref]$w, [ref]$de)`,
      'ConvertTo-Json @{ code = $c; win32Err = $w; deskErr = $de; stdout = $o; stderr = $e } -Compress',
    ].join('\n');
    const encoded = Buffer.from(psScript, 'utf16le').toString('base64');
    const baseEnv = options.env || process.env;
    const execOpts = {
      windowsHide: true,
      timeout: (Number(timeoutMs) || 30000) + 5000,
      maxBuffer: 512 * 1024,
      env: { ...baseEnv, CC_PET_HIDDEN_CMD: commandLine },
    };
    if (options.cwd) execOpts.cwd = options.cwd;
    execFile(
      'powershell.exe',
      ['-NoProfile', '-NonInteractive', '-NoLogo', '-WindowStyle', 'Hidden', '-ExecutionPolicy', 'Bypass', '-EncodedCommand', encoded],
      execOpts,
      (err, stdout, stderr) => {
        if (err) {
          appendSpawnDebugLog(`[${logTag}] ps-err ms=${Date.now() - startedAt} err=${err.message}`);
          reject(err);
          return;
        }
        let res;
        try {
          res = JSON.parse(String(stdout || '').trim());
        } catch {
          appendSpawnDebugLog(`[${logTag}] parse-err ms=${Date.now() - startedAt}`);
          reject(new Error(String(stderr || stdout || 'Hidden runner parse error').trim()));
          return;
        }
        appendSpawnDebugLog(`[${logTag}] done ms=${Date.now() - startedAt} code=${res.code} win32Err=${res.win32Err} deskErr=${res.deskErr}`);
        if (res.win32Err === 2 || res.win32Err === 3) {
          const notFoundErr = new Error('ENOENT');
          notFoundErr.code = 'ENOENT';
          reject(notFoundErr);
          return;
        }
        if (res.code === -2) {
          const timeoutErr = new Error('Timeout');
          timeoutErr.killed = true;
          reject(timeoutErr);
          return;
        }
        if (res.code !== 0) {
          const failErr = new Error(String(res.stderr || res.stdout || `Exit code ${res.code}`).trim());
          failErr.code = res.code;
          failErr.stdout = res.stdout;
          failErr.stderr = res.stderr;
          reject(failErr);
          return;
        }
        resolve(res.stdout || '');
      }
    );
  });
}

function execAgyUsageCommand() {
  const candidates = getAgyExecutableCandidates();
  const tryAt = (idx) =>
    new Promise((resolve, reject) => {
      const cmd = candidates[idx];
      const onError = (err) => {
        if (err.code === 'ENOENT' && idx + 1 < candidates.length) {
          tryAt(idx + 1).then(resolve, reject);
          return;
        }
        if (err.code === 'ENOENT') {
          reject(new Error('未找到 agy CLI，请确认已安装 Antigravity CLI 并加入 PATH'));
          return;
        }
        if (err.killed || err.signal === 'SIGTERM') {
          reject(new Error('执行 agy -p /usage 超时'));
          return;
        }
        const detail = String(err.stderr || err.stdout || err.message || '').trim().split(/\r?\n/)[0];
        reject(new Error(detail ? `agy -p /usage 执行失败: ${detail}` : `agy -p /usage 执行失败 (${err.code || 'error'})`));
      };

      if (process.platform === 'win32') {
        execHiddenConsoleWin32(cmd, ['-p', '/usage'], 30000).then(resolve, onError);
        return;
      }

      execFile(cmd, ['-p', '/usage'], { windowsHide: true, timeout: 30000, maxBuffer: 256 * 1024 }, (err, stdout, stderr) => {
        if (err) {
          err.stdout = stdout;
          err.stderr = stderr;
          onError(err);
          return;
        }
        resolve(stdout);
      });
    });
  return tryAt(0);
}

let agyCliSyncPromise = null;

function syncAgyQuotaViaCli() {
  if (agyCliSyncPromise) return agyCliSyncPromise;
  agyCliSyncPromise = (async () => {
    try {
      const stdout = await execAgyUsageCommand();
      const parsedQuota = parseAgyUsageOutput(stdout);
      if (!parsedQuota) {
        const preview = String(stdout || '').trim().split(/\r?\n/)[0];
        throw new Error(preview ? `agy -p /usage 未返回有效额度数据: ${preview}` : 'agy -p /usage 未返回有效额度数据（请确认已登录）');
      }
      writeAgyQuotaCache(parsedQuota);
      const usage = readAgyStatusLineQuota();
      if (!usage) {
        throw new Error('写入或读取 Antigravity 额度缓存失败');
      }
      return usage;
    } finally {
      agyCliSyncPromise = null;
    }
  })();
  return agyCliSyncPromise;
}

async function fetchGeminiOAuthQuota() {
  return await syncAgyQuotaViaCli();
}

async function fetchLiveUsageForProvider(providerId, appType, dbPath = getProviderDbPath()) {
  if (appType === 'agy') {
    try {
      const usage = await fetchGeminiOAuthQuota();
      return { ok: true, providerId, appType, fetchedAt: Date.now(), usage };
    } catch (err) {
      return { ok: false, providerId, appType, error: err?.message || String(err) };
    }
  }
  const runOAuth = async (kind) => {
    try {
      const usage = kind === 'codex_oauth' ? await fetchCodexOAuthQuota() : await fetchClaudeOAuthQuota();
      return { ok: true, providerId, appType, fetchedAt: Date.now(), usage };
    } catch (err) {
      return { ok: false, providerId, appType, error: err?.message || String(err) };
    }
  };
  if (!fs.existsSync(dbPath)) {
    if (appType === 'codex') return runOAuth('codex_oauth');
    if (appType === 'claude' || appType === 'claude-desktop') return runOAuth('claude_oauth');
    return { ok: false, error: 'Database not found' };
  }
  const db = openReadOnlyDb(dbPath);
  try {
    const rows = queryAll(
      db,
      `SELECT id, app_type, name, category, meta, settings_config FROM providers WHERE id = ? AND app_type = ?`,
      [providerId, appType]
    );
    if (!rows.length) {
      // Session-only entries (e.g. "CODEX (Local)") use the logged-in subscription account
      if (appType === 'codex') return await runOAuth('codex_oauth');
      if (appType === 'claude' || appType === 'claude-desktop') return await runOAuth('claude_oauth');
      return { ok: false, error: 'Provider not found' };
    }
    const row = rows[0];
    const kind = detectLiveQuotaKind(row, row.settings_config);

    if (kind === 'claude_oauth') {
      const usage = await fetchClaudeOAuthQuota();
      return { ok: true, providerId, appType, fetchedAt: Date.now(), usage };
    }

    if (kind === 'zhipu') {
      const { apiKey, baseUrl } = extractProviderApiInfo(row.settings_config);
      const usage = await fetchZhipuQuota(apiKey, baseUrl);
      return { ok: true, providerId, appType, fetchedAt: Date.now(), usage };
    }

    if (kind === 'codex_oauth') {
      const usage = await fetchCodexOAuthQuota();
      return { ok: true, providerId, appType, fetchedAt: Date.now(), usage };
    }

    if (kind === 'gemini_oauth') {
      const usage = await fetchGeminiOAuthQuota();
      return { ok: true, providerId, appType, fetchedAt: Date.now(), usage };
    }

    return { ok: false, error: '该供应商非订阅套餐，不支持额度查询' };
  } catch (err) {
    return {
      ok: false,
      providerId,
      appType,
      error: err?.message || String(err),
    };
  } finally {
    db.close();
  }
}

function computeWindowPace(win, now = Date.now()) {
  const used = Math.max(0, Math.min(100, Number(win?.usedPercent ?? 0)));
  const resetMs = Number(win?.resetsAt || 0);
  const winMs = Number(win?.windowMs || 0);
  if (!resetMs || !winMs || resetMs <= now) {
    let status = used === 0 ? 'slow' : 'normal';
    let label = used === 0 ? '充裕' : '';
    if (used >= 90) {
      status = 'danger';
      label = '告急';
    } else if (used >= 70) {
      status = 'fast';
      label = '偏高';
    }
    return {
      usedPercent: used,
      timePercent: null,
      delta: null,
      status,
      label,
    };
  }

  const remMs = Math.max(0, resetMs - now);
  const elapsedMs = Math.max(0, Math.min(winMs, winMs - remMs));
  const timePercent = Math.round((elapsedMs / winMs) * 1000) / 10;
  const delta = Math.round((used - timePercent) * 10) / 10;

  let status = 'normal';
  let label = '适中';
  if (used >= 90 || (used >= 75 && delta >= 15) || delta >= 30) {
    status = 'danger';
    label = used >= 90 ? '告急' : '过快';
  } else if (delta >= 12) {
    status = 'fast';
    label = '过快';
  } else if (used === 0 || delta <= -12) {
    status = 'slow';
    label = used === 0 ? '充裕' : '偏慢';
  }

  return {
    usedPercent: used,
    timePercent,
    delta,
    status,
    label,
  };
}

function formatResetBrief(resetsAt, usedPercent, now = Date.now()) {
  const t = Number(resetsAt || 0);
  if (!t) {
    return Number(usedPercent) === 0 ? '未触发' : '';
  }
  const diff = t - now;
  if (diff <= 0) return '即将更新';
  const d = new Date(t);
  const hh = String(d.getHours()).padStart(2, '0');
  const mm = String(d.getMinutes()).padStart(2, '0');
  const mins = Math.round(diff / 60000);
  if (mins < 60) {
    return `${hh}:${mm}更新 · ${mins}m`;
  }
  const hours = Math.floor(mins / 60);
  const remMins = mins % 60;
  if (hours < 24) {
    const cd = `${hours}h${remMins ? `${remMins}m` : ''}`;
    return `${hh}:${mm}更新 · ${cd}`;
  }
  const days = Math.floor(hours / 24);
  const remHours = hours % 24;
  const mo = String(d.getMonth() + 1).padStart(2, '0');
  const da = String(d.getDate()).padStart(2, '0');
  const cd = `${days}天${remHours ? `${remHours}h` : ''}`;
  return `${mo}/${da} ${hh}:${mm} · ${cd}`;
}

module.exports = {
  // used by loginChecker.js
  openReadOnlyDb,
  queryAll,
  safeParseJson,
  extractProviderApiInfo,
  detectLiveQuotaKind,
  fetchJsonWithTimeout,
  readClaudeCredentials,
  readCodexAuthToken,
  fetchClaudeOAuthQuota,
  fetchZhipuQuota,
  readAgyStatusLineQuota,
  getAgyExecutableCandidates,
  execHiddenConsoleWin32,
  getDefaultDbPath,
  getProviderDbPath,
  readDashboardData,
  fetchLiveUsageForProvider,
  syncAgyQuotaViaCli,
  parseAgyUsageOutput,
  computeWindowPace,
  formatResetBrief,
};
