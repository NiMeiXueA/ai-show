// POST /api/get-dashboard-data — aggregation of cc-switch DB + local Claude/Codex/Antigravity
// transcripts. Every expected number below is computed by hand from lib/fixtures.mjs.
import { test, before, after, describe } from 'node:test';
import assert from 'node:assert/strict';
import { makeSandbox, startBackend } from './lib/harness.mjs';
import { writeAllFixtures, avoidMidnight, CODEX_THREAD, AGY_CONV } from './lib/fixtures.mjs';

let sb;
let be;
let fx;

before(async () => {
  await avoidMidnight();
  sb = makeSandbox();
  fx = writeAllFixtures(sb.home);
  be = await startBackend(sb);
});
after(async () => {
  await be?.stop();
  sb?.cleanup();
});

const dash = async (range) => {
  const r = await be.post('/api/get-dashboard-data', { range });
  assert.equal(r.status, 200);
  assert.equal(r.json.ok, true, JSON.stringify(r.json));
  return r.json;
};
const sub = (d, key) => d.subscriptions.find((s) => s.key === key);
const model = (d, appType, name) => d.models.find((m) => m.appType === appType && m.model === name);

describe('range = today', () => {
  let d;
  before(async () => {
    d = await dash('today');
  });

  test('envelope', () => {
    assert.equal(d.range, 'today');
    assert.equal(typeof d.updatedAt, 'number');
    assert.ok(Math.abs(d.updatedAt - Date.now()) < 60000);
    assert.match(d.dbPath, /\.cc-switch[\\/]cc-switch\.db$/);
  });

  test('summary', () => {
    assert.deepEqual(d.summary, {
      totalCostUsd: 0.0204,
      totalRequests: 6, // p-1, p-2, msg_1, msg_2 (deduped), codex #1, agy step 3
      totalTokens: 5758,
      subscriptionCount: 5,
      activeSubscriptionCount: 4,
      modelCount: 5,
      avgTtftMs: 860, // [300, 500, 800, 1200, 1500]
      p95TtftMs: 1500,
      ttftSamples: 5,
      avgLatencyMs: 3000, // [1000, 2000, 3000, 4000, 5000]
    });
  });

  test('subscriptions: CC Pet providers first, ordered by is_current DESC, sort_index', () => {
    assert.deepEqual(
      d.subscriptions.slice(0, 3).map((s) => s.key),
      ['claude::claude-official', 'opencode::openrouter-x', 'gemini::glm-coding']
    );
    assert.deepEqual(
      d.subscriptions.map((s) => s.key).sort(),
      ['agy::_agy_session', 'claude::claude-official', 'codex::_codex_session', 'gemini::glm-coding', 'opencode::openrouter-x']
    );
    assert.ok(!d.subscriptions.some((s) => s.appType === 'claude-desktop'), 'Claude Desktop has no card of its own');
  });

  test('Claude official subscription gets the local transcript usage', () => {
    const s = sub(d, 'claude::claude-official');
    assert.deepEqual(
      { ...s, models: [...s.models].sort() },
      {
        key: 'claude::claude-official',
        id: 'claude-official',
        appType: 'claude',
        name: 'Claude Official',
        category: 'official',
        websiteUrl: 'https://claude.ai',
        isCurrent: true,
        isHealthy: true,
        lastError: null,
        hasUsageScript: true,
        liveQuotaKind: 'claude_oauth',
        apiFormat: null,
        requests: 2,
        inputTokens: 8,
        outputTokens: 70,
        cacheReadTokens: 1000,
        totalTokens: 1278, // new input (203 + 5) + output 70 + cache read 1000
        costUsd: 0.0018, // (3*3 + 50*15 + 1000*0.3 + 200*3.75) / 1e6, priced as claude-sonnet-4-5
        avgTtftMs: 1500,
        p95TtftMs: 1500,
        ttftSamples: 1,
        avgLatencyMs: 4000,
        models: ['claude-haiku-4-5', 'claude-sonnet-4-5-20250929'],
        lastUsedAt: fx.nowSec - 70,
      }
    );
  });

  test('third-party provider: health, apiFormat, no live quota; secrets never leak', () => {
    const s = sub(d, 'opencode::openrouter-x');
    assert.equal(s.name, 'OpenRouter');
    assert.equal(s.isHealthy, false);
    assert.equal(s.lastError, 'boom: 502 upstream');
    assert.equal(s.apiFormat, 'anthropic');
    assert.equal(s.liveQuotaKind, null);
    assert.equal(s.hasUsageScript, false);
    assert.equal(s.requests, 2);
    assert.equal(s.totalTokens, 1800);
    assert.equal(s.costUsd, 0.015);
    assert.equal(s.avgTtftMs, 400);
    assert.equal(s.p95TtftMs, 500);
    assert.equal(s.avgLatencyMs, 1500);
    assert.deepEqual(s.models, ['gpt-5']);
    const all = JSON.stringify(d);
    assert.ok(!all.includes('sk-fixture-not-a-real-key'), 'API keys must never be sent to the panel');
    assert.ok(!all.includes('settings_config') && !all.includes('settingsConfig'));
  });

  test('unused zhipu provider', () => {
    const s = sub(d, 'gemini::glm-coding');
    assert.equal(s.liveQuotaKind, 'zhipu');
    assert.equal(s.hasUsageScript, true);
    assert.equal(s.isCurrent, false);
    assert.equal(s.category, 'third_party', 'falls back to provider_type when category is empty');
    assert.equal(s.requests, 0);
    assert.equal(s.totalTokens, 0);
    assert.equal(s.costUsd, 0);
    assert.equal(s.avgTtftMs, null);
    assert.equal(s.p95TtftMs, null);
    assert.equal(s.avgLatencyMs, null);
    assert.equal(s.lastUsedAt, null);
    assert.deepEqual(s.models, []);
  });

  test('local-only apps get synthetic "(Local)" subscriptions', () => {
    const codex = sub(d, 'codex::_codex_session');
    assert.equal(codex.name, 'CODEX (Local)');
    assert.equal(codex.category, 'session');
    assert.equal(codex.liveQuotaKind, 'codex_oauth');
    assert.equal(codex.isCurrent, true);
    assert.equal(codex.requests, 1);
    assert.equal(codex.totalTokens, 2100);
    assert.equal(codex.costUsd, 0.0018); // (500*1.25 + 1500*0.125 + 100*10) / 1e6
    assert.equal(codex.avgTtftMs, 800);
    assert.equal(codex.avgLatencyMs, 3000);

    const agy = sub(d, 'agy::_agy_session');
    assert.equal(agy.name, 'Antigravity (Local)');
    assert.equal(agy.liveQuotaKind, 'gemini_oauth');
    assert.equal(agy.totalTokens, 580);
    assert.equal(agy.costUsd, 0.0018); // gemini-3-pro-high priced as gemini-3-pro
    assert.equal(agy.avgTtftMs, 1200); // from the protobuf step timings
    assert.equal(agy.avgLatencyMs, 5000);
  });

  test('models: per app+model, sorted by requests then totalTokens', () => {
    assert.deepEqual(
      d.models.map((m) => `${m.appType}/${m.model}`),
      ['opencode/gpt-5', 'codex/gpt-5', 'claude/claude-sonnet-4-5-20250929', 'agy/gemini-3-pro-high', 'claude/claude-haiku-4-5']
    );
    assert.deepEqual(model(d, 'opencode', 'gpt-5'), {
      model: 'gpt-5',
      appType: 'opencode',
      appLabel: 'OpenCode',
      requests: 2,
      successRate: 50, // p-2 returned 500
      newInputTokens: 1100, // semantics 1: (1000-400) + (500-0)
      inputTokens: 1500,
      outputTokens: 300,
      cacheReadTokens: 400,
      totalTokens: 1800,
      costUsd: 0.015,
      avgTokPerSec: 100,
      avgTtftMs: 400,
      p95TtftMs: 500,
      ttftSamples: 2,
      avgLatencyMs: 1500,
      lastUsedAt: fx.nowSec - 90,
    });
    const sonnet = model(d, 'claude', 'claude-sonnet-4-5-20250929');
    assert.equal(sonnet.newInputTokens, 203, 'Anthropic semantics: input + cache creation');
    assert.equal(sonnet.totalTokens, 1253);
    assert.equal(sonnet.avgTokPerSec, 13); // round(50 / 4s)
    const codex = model(d, 'codex', 'gpt-5');
    assert.equal(codex.newInputTokens, 500, 'OpenAI semantics: input - cache read');
    assert.equal(codex.avgTokPerSec, 33);
    const haiku = model(d, 'claude', 'claude-haiku-4-5');
    assert.equal(haiku.costUsd, 0, 'no pricing row => cost 0');
    assert.equal(haiku.avgTokPerSec, null);
    assert.equal(haiku.avgTtftMs, null);
    assert.equal(model(d, 'agy', 'gemini-3-pro-high').appLabel, 'Antigravity');
  });

  test('recentLogs: newest first, normalised rows', () => {
    assert.deepEqual(
      d.recentLogs.map((l) => l.requestId),
      [`agy:${AGY_CONV}:3`, `codex_session:thread-v1:${CODEX_THREAD}:1`, 'session:msg_2', 'session:msg_1', 'p-2', 'p-1']
    );
    const [agy, codex, msg2, msg1, p2] = d.recentLogs;
    assert.deepEqual(agy, {
      requestId: `agy:${AGY_CONV}:3`,
      appType: 'agy',
      appLabel: 'Antigravity',
      providerLabel: '本地会话',
      model: 'gemini-3-pro-high',
      firstTokenMs: 1200,
      latencyMs: 5000,
      tokPerSec: 16,
      newInputTokens: 400,
      inputTokens: 400,
      outputTokens: 80,
      cacheReadTokens: 100,
      costUsd: 0.0018,
      statusCode: 200,
      createdAt: fx.nowSec - 40,
      dataSource: 'agy_jsonl',
    });
    assert.equal(codex.createdAt, fx.nowSec - 57, 'created_at = token_usage_record time');
    assert.equal(codex.firstTokenMs, 800);
    assert.equal(codex.latencyMs, 3000);
    assert.equal(codex.dataSource, 'codex_jsonl');
    assert.equal(msg1.createdAt, fx.nowSec - 80, 'created_at = api-request start');
    assert.equal(msg1.firstTokenMs, 1500);
    assert.equal(msg1.latencyMs, 4000);
    assert.equal(msg1.outputTokens, 50, 'last content block wins');
    assert.equal(msg2.firstTokenMs, null, 'no api-request => no timings');
    assert.equal(msg2.dataSource, 'claude_jsonl');
    assert.equal(p2.providerLabel, 'OpenRouter');
    assert.equal(p2.statusCode, 500);
    assert.equal(p2.dataSource, 'proxy');
    assert.ok(!d.recentLogs.some((l) => l.requestId === 'p-claude'), "cc-switch's own Claude rows are ignored");
    assert.ok(!d.recentLogs.some((l) => l.requestId.includes('msg_syn')), '<synthetic> is not a request');
    assert.ok(!d.recentLogs.some((l) => l.requestId.includes('msg_mem')), 'memory/ folders are skipped');
  });

  test('latestAppQuota follows the most recent request (Antigravity)', () => {
    const q = d.latestAppQuota;
    assert.equal(q.appType, 'agy');
    assert.equal(q.appLabel, 'Antigravity');
    assert.equal(q.latestModel, 'gemini-3-pro-high');
    assert.equal(q.latestContextTokens, 580);
    assert.equal(q.latestTtftMs, 1200);
    assert.equal(q.req5h, 1);
    assert.equal(q.req7d, 1);
    assert.equal(q.cost5h, 0); // 0.00178 rounded to 2 decimals
    assert.equal(q.codexRateLimits, null);
    assert.equal(q.activeProviderId, 'agy-official');
    assert.equal(q.activeProviderAppType, 'agy');
    assert.equal(q.activeProviderSupportsLive, true);
  });

  test('Antigravity quota cache file is parsed', () => {
    const a = d.latestAppQuota.agyQuota;
    assert.equal(a.kind, 'agy_statusline');
    assert.equal(a.usedPercent, 25);
    assert.equal(a.remainingPercent, 75);
    assert.equal(a.fiveHour.key, 'gemini-5h');
    assert.equal(a.fiveHour.label, 'Gemini 5h');
    assert.equal(a.fiveHour.windowMs, 5 * 3600 * 1000);
    assert.equal(a.fiveHour.expired, false);
    assert.ok(Math.abs(a.fiveHour.resetsAt - (fx.nowMs + 3600000)) < 5);
    assert.equal(a.weekly.remainingPercent, 50);
    assert.equal(a.weekly.usedPercent, 50);
    assert.equal(a.weekly.windowMs, 7 * 86400 * 1000);
    assert.equal(a.weekly.resetInSeconds, 2 * 86400);
    const third = a.windows.find((w) => w.key === '3p-5h');
    assert.equal(third.label, 'Claude/GPT 5h');
    assert.equal(third.expired, true, 'past reset time => window treated as refilled');
    assert.equal(third.remainingPercent, 100);
    assert.equal(third.usedPercent, 0);
    assert.equal(third.resetsAt, null);
    assert.ok(!a.windows.some((w) => w.key === 'junk'));
    assert.equal(a.summaryText, 'Gemini 5h 剩75% · Gemini 周 剩50% · Claude/GPT 5h 剩100%');
  });
});

describe('other ranges', () => {
  test('7d adds the 3-day-old proxy row only', async () => {
    const d = await dash('7d');
    assert.equal(d.summary.totalRequests, 7);
    const s = sub(d, 'opencode::openrouter-x');
    assert.equal(s.requests, 3);
    const ds = model(d, 'opencode', 'deepseek-v3');
    assert.equal(ds.newInputTokens, 320, 'semantics 0: input + cache creation');
    assert.equal(ds.totalTokens, 470);
    assert.equal(ds.avgTtftMs, null);
  });

  test('30d adds the 20-day-old session row and the rollup older than the first raw log', async () => {
    const d = await dash('30d');
    // 7 raw rows in 7d + p-4 + rollup (10 requests); rollup on/after the first raw log is skipped
    assert.equal(d.summary.totalRequests, 18);
    const s = sub(d, 'opencode::openrouter-x');
    assert.equal(s.requests, 14, '"_session" rows are attributed to the app\'s current provider');
    const gpt = model(d, 'opencode', 'gpt-5');
    assert.equal(gpt.requests, 13);
    assert.equal(gpt.successRate, 85); // (1 + 1 + 9) / 13
    assert.equal(gpt.costUsd, 0.515);
    assert.equal(d.recentLogs.find((l) => l.requestId === 'p-4').providerLabel, '会话日志');
  });

  test('all: includes the 40-day-old rollup, never the double-counting one', async () => {
    const d = await dash('all');
    assert.equal(d.summary.totalRequests, 22);
    assert.equal(model(d, 'opencode', 'gpt-5').requests, 17);
    assert.ok(!d.models.some((m) => m.requests >= 777));
  });

  test('omitted range keeps the last one used', async () => {
    await dash('7d');
    const r = await be.post('/api/get-dashboard-data', {});
    assert.equal(r.json.range, '7d');
  });

  test('custom single-day and date-range filters include only matching dates', async () => {
    const fmt = (ms) => {
      const dt = new Date(ms);
      return `${dt.getFullYear()}-${String(dt.getMonth() + 1).padStart(2, '0')}-${String(dt.getDate()).padStart(2, '0')}`;
    };
    const threeDaysAgo = fmt(fx.nowMs - 3 * 86400000);
    const fiveDaysAgo = fmt(fx.nowMs - 5 * 86400000);
    const yesterday = fmt(fx.nowMs - 1 * 86400000);

    const single = await dash(`custom:${threeDaysAgo}:${threeDaysAgo}`);
    assert.equal(single.summary.totalRequests, 1);
    assert.equal(single.recentLogs[0].requestId, 'p-3');

    const ranged = await dash(`custom:${fiveDaysAgo}:${yesterday}`);
    assert.equal(ranged.summary.totalRequests, 1);
    assert.equal(ranged.recentLogs[0].requestId, 'p-3');

    const reversed = await dash(`custom:${yesterday}:${fiveDaysAgo}`);
    assert.equal(reversed.summary.totalRequests, 1);
    assert.equal(reversed.recentLogs[0].requestId, 'p-3');
  });
});

describe('without cc-switch', () => {
  test('local transcripts still work when the DB is missing', async () => {
    const sb2 = makeSandbox();
    const be2 = await (async () => {
      const { writeClaudeTranscripts } = await import('./lib/fixtures.mjs');
      writeClaudeTranscripts(sb2.home, Date.now());
      return startBackend(sb2);
    })();
    try {
      const r = await be2.post('/api/get-dashboard-data', { range: 'today' });
      assert.equal(r.json.ok, true);
      assert.equal(r.json.summary.totalRequests, 2);
      assert.equal(r.json.summary.totalCostUsd, 0, 'no pricing table => cost 0');
      assert.deepEqual(r.json.subscriptions.map((s) => s.name), ['CLAUDE (Local)']);
      assert.equal(r.json.subscriptions[0].liveQuotaKind, 'claude_oauth');
      assert.equal(r.json.latestAppQuota.appType, 'claude');
      assert.equal(r.json.latestAppQuota.activeProviderId, 'local-claude');
    } finally {
      await be2.stop();
      sb2.cleanup();
    }
  });

  test('empty machine', async () => {
    const sb2 = makeSandbox();
    const be2 = await startBackend(sb2);
    try {
      const r = await be2.post('/api/get-dashboard-data', { range: 'today' });
      assert.equal(r.json.ok, true);
      assert.deepEqual(r.json.subscriptions, []);
      assert.deepEqual(r.json.models, []);
      assert.deepEqual(r.json.recentLogs, []);
      assert.equal(r.json.latestAppQuota, null);
      assert.equal(r.json.summary.totalRequests, 0);
      assert.equal(r.json.summary.avgTtftMs, null);
    } finally {
      await be2.stop();
      sb2.cleanup();
    }
  });
});
