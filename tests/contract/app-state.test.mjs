// App state routes and the SSE event stream: autostart, pet visibility, panel toggling,
// live-usage lookups, refresh, preheat config and login checks.
import { test, before, after, describe } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { makeSandbox, startBackend } from './lib/harness.mjs';
import { writeAllFixtures, avoidMidnight } from './lib/fixtures.mjs';

let sb;
let be;
let sse;
before(async () => {
  await avoidMidnight();
  sb = makeSandbox();
  // no zhipu provider: preheat detection would call the real Zhipu API
  writeAllFixtures(sb.home, Date.now(), { zhipu: false });
  be = await startBackend(sb);
  sse = be.openEvents();
  await sse.ready;
});
after(async () => {
  sse?.close();
  await be?.stop();
  sb?.cleanup();
});

describe('SSE /api/events', () => {
  test('stream headers', async () => {
    const r = await new Promise((resolve, reject) => {
      import('node:http').then(({ default: http }) => {
        const req = http.get({ host: '127.0.0.1', port: be.port, path: '/api/events', headers: { Host: `127.0.0.1:${be.port}` } }, (res) => {
          resolve(res.headers);
          req.destroy();
        });
        req.on('error', reject);
      });
    });
    assert.match(r['content-type'], /^text\/event-stream/);
    assert.equal(r['cache-control'], 'no-cache');
  });

  test('get-dashboard-data also broadcasts dashboard-updated', async () => {
    const wait = sse.waitFor('dashboard-updated', (d) => d?.range === '7d');
    const r = await be.post('/api/get-dashboard-data', { range: '7d' });
    const ev = await wait;
    assert.equal(ev.ok, true);
    assert.equal(ev.summary.totalRequests, r.json.summary.totalRequests);
  });
});

describe('open at login', () => {
  test('round-trips through the autostart store', async () => {
    // get-app-settings also carries the pet behaviour config the panel's settings view reads.
    const settings = async () => {
      const j = (await be.post('/api/get-app-settings')).json;
      assert.deepEqual(Object.keys(j).sort(), ['openAtLogin', 'petBehavior']);
      assert.equal(typeof j.petBehavior, 'object');
      return j.openAtLogin;
    };
    assert.equal(await settings(), false);
    assert.deepEqual((await be.post('/api/set-open-at-login', { enabled: true })).json, { ok: true, openAtLogin: true });
    assert.ok(fs.existsSync(sb.autostartFile));
    assert.equal(await settings(), true);
    assert.deepEqual((await be.post('/api/set-open-at-login', { enabled: false })).json, { ok: true, openAtLogin: false });
    assert.ok(!fs.existsSync(sb.autostartFile));
    assert.equal(await settings(), false);
  });
});

describe('pet visibility', () => {
  test('hide / show', async () => {
    const v = (await be.get('/pet-visibility')).json;
    assert.deepEqual(Object.keys(v).sort(), ['hidden', 'hotkey', 'hotkeyRegistered']);
    assert.equal(v.hidden, false);
    assert.equal(v.hotkey, 'Ctrl+Shift+P');
    assert.equal(typeof v.hotkeyRegistered, 'boolean');
    assert.deepEqual((await be.get('/hide-pet')).json, { ok: true });
    assert.equal((await be.get('/pet-visibility')).json.hidden, true);
    assert.deepEqual((await be.get('/show-pet')).json, { ok: true });
    assert.equal((await be.get('/pet-visibility')).json.hidden, false);
  });

  test('restart-pet shows the pet again', async () => {
    await be.get('/hide-pet');
    assert.deepEqual((await be.get('/restart-pet')).json, { ok: true });
    await new Promise((r) => setTimeout(r, 300));
    assert.equal((await be.get('/pet-visibility')).json.hidden, false);
    assert.deepEqual((await be.post('/api/restart-pet')).json, { ok: true });
  });
});

describe('panel', () => {
  test('toggle-panel (GET, with the pet rect) shows the panel => panel-shown event', async () => {
    const n = sse.events.filter((e) => e.name === 'panel-shown').length;
    const r = await be.get('/toggle-panel?x=100&y=200&w=120&h=120');
    assert.deepEqual(r.json, { ok: true });
    await sse.waitFor('panel-shown', () => sse.events.filter((e) => e.name === 'panel-shown').length > n);
    // second toggle hides it (no event), third shows again
    assert.deepEqual((await be.post('/api/toggle-panel')).json, { ok: true });
    assert.deepEqual((await be.post('/api/hide-panel')).json, { ok: true });
  });

  test('open-pet-settings shows the panel and tells it to open the settings view', async () => {
    const wait = sse.waitFor('open-pet-settings', () => true);
    assert.deepEqual((await be.get('/open-pet-settings?x=1&y=2&w=3&h=4')).json, { ok: true });
    await wait;
    assert.ok(sse.events.some((e) => e.name === 'panel-shown'));
  });

  test('pet-moved accepts a rect; garbage is ignored', async () => {
    // The reply also says whether the panel is open, so the pet knows if it is dragging it along.
    for (const q of ['x=10&y=20&w=30&h=40', 'x=a&y=b', 'x=1&y=1&w=0&h=-5']) {
      const j = (await be.get('/pet-moved?' + q)).json;
      assert.deepEqual(Object.keys(j).sort(), ['ok', 'panelVisible']);
      assert.equal(j.ok, true);
      assert.equal(typeof j.panelVisible, 'boolean');
    }
  });
});

describe('refresh', () => {
  test('/refresh-data answers at once and reports the Antigravity sync result over SSE', async () => {
    const wait = sse.waitFor('agy-quota-synced', () => true, 30000);
    assert.deepEqual((await be.get('/refresh-data')).json, { ok: true });
    const ev = await wait;
    assert.equal(ev.appType, 'agy');
    assert.equal(ev.providerId, '_agy_session');
    assert.equal(ev.ok, false, 'no agy CLI in the sandbox');
    assert.equal(typeof ev.error, 'string');
  });
});

describe('/api/fetch-live-usage', () => {
  test('non-subscription provider', async () => {
    const r = await be.post('/api/fetch-live-usage', { providerId: 'openrouter-x', appType: 'opencode' });
    assert.deepEqual(r.json, { ok: false, error: '该供应商非订阅套餐，不支持额度查询' });
  });

  test('unknown provider of a non-OAuth app', async () => {
    const r = await be.post('/api/fetch-live-usage', { providerId: 'zzz', appType: 'opencode' });
    assert.deepEqual(r.json, { ok: false, error: 'Provider not found' });
  });

  test('Codex without a login falls back to the rate limits in the newest local rollout', async () => {
    const r = (await be.post('/api/fetch-live-usage', { providerId: 'local-codex', appType: 'codex' })).json;
    assert.equal(r.ok, true);
    assert.equal(r.providerId, 'local-codex');
    assert.equal(r.appType, 'codex');
    assert.equal(typeof r.fetchedAt, 'number');
    assert.equal(r.usage.kind, 'codex_oauth');
    assert.equal(r.usage.source, 'local');
    assert.equal(r.usage.usedPercent, 42);
    assert.deepEqual(
      r.usage.windows.map((w) => [w.label, w.usedPercent, w.windowMs, w.expired]),
      [
        ['5h额度', 42, 5 * 3600000, false],
        ['周额度', 10, 7 * 86400000, false],
      ]
    );
    assert.equal(r.usage.summaryText, '5h额度 42% · 周额度 10%（本地会话）');
  });

  test('Claude without a login (and no cached quota) fails with a message, no network needed', async () => {
    const r = (await be.post('/api/fetch-live-usage', { providerId: 'local-claude', appType: 'claude' })).json;
    assert.equal(r.ok, false);
    assert.equal(r.providerId, 'local-claude');
    assert.equal(r.appType, 'claude');
    assert.match(r.error, /Claude/);
  });
});

describe('preheat', () => {
  test('targets = subscriptions whose live quota currently returns a 5h window', async () => {
    // Claude: no login, agy: no CLI in the sandbox => only Codex, whose quota comes from the
    // local rollout.
    const r = (await be.post('/api/get-preheat-config')).json;
    assert.equal(r.ok, true);
    assert.equal(typeof r.cachedAt, 'number');
    const keys = r.targets.map((t) => t.key).sort();
    assert.deepEqual(keys, ['codex::_codex_session']);
    const codex = r.targets.find((t) => t.key === 'codex::_codex_session');
    assert.deepEqual(codex, {
      key: 'codex::_codex_session',
      appType: 'codex',
      providerId: '_codex_session',
      name: 'CODEX (Local)',
      liveQuotaKind: 'codex_oauth',
      config: { enabled: false, time: '06:00', cutoffTime: '10:00', days: [1, 2, 3, 4, 5] },
      state: null,
    });
  });

  test('config is saved, persisted and returned', async () => {
    const patch = { key: 'codex::_codex_session', enabled: true, time: '07:30', cutoffTime: '11:00', days: [6, 0] };
    const r = (await be.post('/api/set-preheat-config', patch)).json;
    assert.equal(r.ok, true);
    assert.equal(r.key, 'codex::_codex_session');
    assert.equal(r.config.enabled, true);
    assert.equal(r.config.time, '07:30');
    assert.equal(r.config.cutoffTime, '11:00');
    assert.deepEqual([...r.config.days].sort(), [0, 6]);
    const again = (await be.post('/api/get-preheat-config')).json.targets.find((t) => t.key === 'codex::_codex_session');
    assert.deepEqual(again.config, r.config);
    const saved = JSON.parse(fs.readFileSync(path.join(sb.userDataDir, 'preheat.json'), 'utf8'));
    assert.ok(JSON.stringify(saved).includes('07:30'), 'persisted to %APPDATA%\\cc-pet\\preheat.json');
  });

  test('preheat-now on an unknown target', async () => {
    const r = (await be.post('/api/preheat-now', { key: 'nope::x' })).json;
    assert.deepEqual(r, { ok: false, error: '未找到该订阅目标，请先点击「重新检测」' });
  });

  test('redetect returns the same payload shape', async () => {
    const r = (await be.post('/api/redetect-preheat-targets')).json;
    assert.equal(r.ok, true);
    assert.ok(Array.isArray(r.targets));
  });
});

describe('login check (offline)', () => {
  test('reports missing Claude / Codex logins and CC Pet API-key providers', async () => {
    const r = (await be.post('/api/check-login', {})).json;
    assert.equal(r.ok, true);
    assert.equal(r.deep, false);
    assert.equal(typeof r.checkedAt, 'number');
    assert.equal(typeof r.problems, 'number');
    const byId = Object.fromEntries(r.items.map((i) => [i.id, i]));
    for (const item of r.items) {
      for (const k of ['id', 'name', 'appType', 'status', 'statusText', 'statusLabel', 'details', 'hint', 'inUse', 'verifiedOnline']) {
        assert.ok(k in item, `${item.id} missing ${k}`);
      }
      assert.equal(item.verifiedOnline, false);
    }
    assert.equal(byId['claude-code'].status, 'missing');
    assert.equal(byId['claude-code'].statusLabel, '未登录');
    assert.equal(byId.codex.status, 'missing');
    const or = byId['provider:opencode:openrouter-x'];
    assert.equal(or.status, 'unknown');
    assert.equal(or.inUse, true);
    assert.ok(or.details.includes('接口: openrouter.ai'));
    assert.ok(!JSON.stringify(r).includes('sk-fixture-not-a-real-key'));
    // problems = in-use items whose status is error / missing / warn
    assert.equal(r.problems, r.items.filter((i) => i.inUse && ['error', 'missing', 'warn'].includes(i.status)).length);
    assert.ok(r.problems >= 2);
    // in-use items come first
    const firstUnused = r.items.findIndex((i) => !i.inUse);
    assert.ok(firstUnused === -1 || r.items.slice(firstUnused).every((i) => !i.inUse));
  });
});
