// GET /pet-summary[?fg=<app>] — what the desktop pet shows (polled every ~1.5 s), and
// POST /api/set-pet-app — manual app selection from the panel.
import { test, before, after, describe } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { makeSandbox, startBackend } from './lib/harness.mjs';
import { writeAllFixtures, writeClaudeTranscripts, avoidMidnight } from './lib/fixtures.mjs';

const pad = (n) => String(n).padStart(2, '0');
const hhmm = (ms) => {
  const d = new Date(ms);
  return `${pad(d.getHours())}:${pad(d.getMinutes())}`;
};
const mmdd = (ms) => {
  const d = new Date(ms);
  return `${pad(d.getMonth() + 1)}/${pad(d.getDate())}`;
};
const near = (actual, expected, tol, msg) => assert.ok(Math.abs(actual - expected) <= tol, `${msg}: ${actual} vs ${expected}`);

const WINDOW_KEYS = ['label', 'displayText', 'usedPercent', 'remainingPercent', 'resetsAt', 'resetText', 'windowMs', 'timePercent', 'pace', 'paceLabel'];

function assertCommonShape(p) {
  for (const k of ['ok', 'appType', 'activeHarness', 'isHarnessThinking', 'petConfigVersion', 'appLabel', 'primaryText', 'secondaryText', 'latencyText', 'percent', 'sessions', 'conversations', 'notice']) {
    assert.ok(k in p, `missing key ${k}`);
  }
  assert.ok(Array.isArray(p.sessions));
  assert.ok(Array.isArray(p.conversations));
  assert.equal(typeof p.activeHarness, 'string');
  assert.equal(typeof p.petConfigVersion, 'number');
}

describe('with usage data', () => {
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

  test('Codex: 5h / weekly windows from the rollout rate_limits', async () => {
    const r = await be.get('/pet-summary?fg=codex');
    assert.equal(r.status, 200);
    const p = r.json;
    assertCommonShape(p);
    assert.equal(p.ok, true);
    assert.equal(p.appType, 'codex');
    assert.equal(p.appLabel, 'Codex');
    assert.equal(p.activeHarness, 'codex');
    assert.equal(p.primaryText, '5h 42%');
    assert.equal(p.secondaryText, '周 10%');
    assert.equal(p.percent, 42);
    assert.equal(p.latencyText, '首字 800ms');

    const w = p.quota5h;
    assert.deepEqual(Object.keys(w).sort(), [...WINDOW_KEYS].sort());
    assert.equal(w.label, '5h');
    assert.equal(w.displayText, '5h 42%');
    assert.equal(w.usedPercent, 42);
    assert.equal(w.remainingPercent, 58);
    assert.equal(w.resetsAt, (fx.nowSec + 7200) * 1000);
    assert.equal(w.windowMs, 5 * 3600 * 1000);
    near(w.timePercent, 60, 0.5, 'timePercent'); // 3h of 5h elapsed
    assert.equal(w.pace, 'slow'); // 42 - 60 = -18 <= -12
    assert.equal(w.paceLabel, '偏慢');
    assert.match(w.resetText, new RegExp(`^${hhmm(w.resetsAt)}更新 · (2h|1h59m)$`));

    const wk = p.quotaWeekly;
    assert.equal(wk.label, '周');
    assert.equal(wk.displayText, '周 10%');
    assert.equal(wk.usedPercent, 10);
    assert.equal(wk.remainingPercent, 90);
    assert.equal(wk.windowMs, 7 * 86400 * 1000);
    near(wk.timePercent, 57.1, 0.2, 'weekly timePercent');
    assert.equal(wk.pace, 'slow');
    assert.match(wk.resetText, new RegExp(`^${mmdd(wk.resetsAt)} ${hhmm(wk.resetsAt)} · (3天|2天23h)$`));
  });

  test('foreground app is sticky until another one is reported', async () => {
    const p = (await be.get('/pet-summary')).json;
    assert.equal(p.appType, 'codex');
    const bogus = (await be.get('/pet-summary?fg=notepad')).json;
    assert.equal(bogus.appType, 'codex', 'unknown harness names are ignored');
  });

  test('Antigravity: remaining-percent display from the quota cache', async () => {
    const p = (await be.get('/pet-summary?fg=agy')).json;
    assert.equal(p.appType, 'agy');
    assert.equal(p.appLabel, 'Antigravity');
    assert.equal(p.primaryText, '5h 剩75%');
    assert.equal(p.secondaryText, '周 剩50%');
    assert.equal(p.percent, 25);
    assert.equal(p.latencyText, '首字 1.2s');
    assert.equal(p.quota5h.usedPercent, 25);
    assert.equal(p.quota5h.remainingPercent, 75);
    near(p.quota5h.timePercent, 80, 0.5, '4h of 5h elapsed');
    assert.equal(p.quota5h.pace, 'slow');
    assert.match(p.quota5h.resetText, /^\d{2}:\d{2}更新 · (1h|60m|59m)$/);
    assert.equal(p.quotaWeekly.usedPercent, 50);
    near(p.quotaWeekly.timePercent, 71.4, 0.2, '5 of 7 days elapsed');
    assert.match(p.quotaWeekly.resetText, /^\d{2}\/\d{2} \d{2}:\d{2} · (2天|1天23h)$/);
  });

  test('Claude without a live quota: falls back to waiting text', async () => {
    const p = (await be.get('/pet-summary?fg=claude')).json;
    assert.equal(p.appType, 'claude');
    assert.equal(p.appLabel, 'Claude');
    assert.equal(p.primaryText, '5h 等待更新');
    assert.equal(p.secondaryText, '周 等待更新');
    assert.equal(p.percent, null);
    assert.equal(p.latencyText, '2次', 'latest Claude request has no TTFT => request count');
    assert.deepEqual(p.quota5h, {
      label: '5h',
      displayText: '5h 等待更新',
      usedPercent: null,
      remainingPercent: null,
      resetsAt: null,
      resetText: '',
      windowMs: 5 * 3600 * 1000,
      timePercent: null,
      pace: null,
      paceLabel: '',
    });
    assert.equal(p.quotaWeekly.displayText, '周 等待更新');
  });

  test('a failed background live fetch is shown (with a short reason) instead of waiting text', async () => {
    // claude-desktop shares Claude's subscription and is shown as Claude
    let p;
    for (let i = 0; i < 40; i++) {
      p = (await be.get('/pet-summary?fg=claude-desktop')).json;
      if (p.primaryText !== '5h 等待更新') break;
      await new Promise((r) => setTimeout(r, 250));
    }
    assert.equal(p.appType, 'claude');
    assert.equal(p.primaryText, '5h 额度获取失败');
    assert.equal(p.quota5h.displayText, '5h 额度获取失败');
    assert.ok(p.quota5h.resetText.length > 0 && p.quota5h.resetText.length <= 22, `reason: ${p.quota5h.resetText}`);
    assert.equal(p.secondaryText, '周 等待更新', 'weekly keeps the waiting fallback');
  });

  test('manual selection (/api/set-pet-app) overrides, "all" clears it', async () => {
    let r = await be.post('/api/set-pet-app', { appId: 'claude' });
    assert.deepEqual(r.json, { ok: true, appId: 'claude' });
    assert.equal((await be.get('/pet-summary')).json.appType, 'claude');

    r = await be.post('/api/set-pet-app', { appId: 'all' });
    assert.deepEqual(r.json, { ok: true, appId: null });
    // set-pet-app also forgot the foreground app => newest request overall (Antigravity)
    assert.equal((await be.get('/pet-summary')).json.appType, 'agy');

    await be.post('/api/set-pet-app', { appId: 'codex' });
    assert.equal((await be.get('/pet-summary')).json.appType, 'codex');
    // reporting a foreground app clears the manual choice
    assert.equal((await be.get('/pet-summary?fg=agy')).json.appType, 'agy');
    assert.equal((await be.get('/pet-summary')).json.appType, 'agy');
  });
});

describe('Claude live quota from the persisted cache', () => {
  test('last good quota (claude-quota.json) is used when the login is missing', async () => {
    await avoidMidnight();
    const sb = makeSandbox();
    const now = Date.now();
    writeClaudeTranscripts(sb.home, now);
    fs.mkdirSync(sb.userDataDir, { recursive: true });
    fs.writeFileSync(
      path.join(sb.userDataDir, 'claude-quota.json'),
      JSON.stringify({
        at: now - 5 * 60000,
        usage: {
          kind: 'claude_oauth',
          usedPercent: 30,
          windows: [
            { label: '5小时', usedPercent: 30, resetsAt: now + 3600000, windowMs: 5 * 3600000 },
            { label: '周', usedPercent: 20, resetsAt: now + 2 * 86400000, windowMs: 7 * 86400000 },
          ],
          summaryText: '5小时 30% · 周 20%',
        },
      })
    );
    const be = await startBackend(sb);
    try {
      const first = (await be.get('/pet-summary?fg=claude')).json;
      assert.equal(first.primaryText, '5h 等待更新', 'first poll answers at once with waiting fallback');
      // the live quota is fetched in the background; poll until it lands
      let p;
      for (let i = 0; i < 40; i++) {
        await new Promise((r) => setTimeout(r, 250));
        p = (await be.get('/pet-summary')).json;
        if (p.primaryText !== '5h 等待更新') break;
      }
      assert.equal(p.primaryText, '5h 30%');
      assert.equal(p.secondaryText, '周 20%');
      assert.equal(p.percent, 30);
      assert.equal(p.quota5h.usedPercent, 30);
      assert.equal(p.quota5h.remainingPercent, 70);
      assert.equal(p.quotaWeekly.usedPercent, 20);
    } finally {
      await be.stop();
      sb.cleanup();
    }
  });
});

describe('no data at all', () => {
  test('shows the CC Switch placeholder', async () => {
    const sb = makeSandbox();
    const be = await startBackend(sb);
    try {
      const p = (await be.get('/pet-summary')).json;
      assertCommonShape(p);
      assert.equal(p.ok, true);
      assert.equal(p.appType, null);
      assert.equal(p.appLabel, 'CC Switch');
      assert.equal(p.primaryText, '0 次');
      assert.equal(p.secondaryText, '0 订阅');
      assert.equal(p.latencyText, '首字 --');
      assert.equal(p.percent, null);
      assert.equal(p.notice, null);
      assert.equal(p.petConfigVersion, 1);
      assert.equal(p.petState, 'idle');
      assert.equal(p.dnd.active, false);
      assert.equal(p.growth.daysTotal, 1);
    } finally {
      await be.stop();
      sb.cleanup();
    }
  });
});

describe('petState, DND, growth & behavior', () => {
  test('sleeping debounce, immediate wakeup, DND manual/fullscreen, and growth cooldown', async () => {
    const sb = makeSandbox();
    // Write a corrupt pet-growth.json before startup to verify graceful recovery
    fs.mkdirSync(sb.userDataDir, { recursive: true });
    fs.writeFileSync(path.join(sb.userDataDir, 'pet-growth.json'), '{bad json');
    const be = await startBackend(sb);
    try {
      // idleSec=599 stays idle
      let p = (await be.get('/pet-summary?idleSec=599')).json;
      assert.equal(p.petState, 'idle');
      assert.equal(p.growth.daysTotal, 1);

      // idleSec=600 starts 3s debounce, then transitions to sleeping
      p = (await be.get('/pet-summary?idleSec=600')).json;
      assert.equal(p.petState, 'idle');
      await new Promise((r) => setTimeout(r, 3100));
      p = (await be.get('/pet-summary?idleSec=603')).json;
      assert.equal(p.petState, 'sleeping');

      // idleSec=0 wakes up immediately without 3s debounce
      p = (await be.get('/pet-summary?idleSec=0')).json;
      assert.equal(p.petState, 'idle');

      // Manual DND
      const dndOn = await be.get('/dnd?mode=30m');
      assert.equal(dndOn.json.ok, true);
      p = (await be.get('/pet-summary')).json;
      assert.equal(p.dnd.active, true);
      assert.equal(p.dnd.reason, 'manual');

      await be.get('/dnd?mode=off');
      p = (await be.get('/pet-summary')).json;
      assert.equal(p.dnd.active, false);

      // QUNS_BUSY (2) is reported for hours on some machines with nothing fullscreen: no DND
      p = (await be.get('/pet-summary?qns=2')).json;
      assert.equal(p.dnd.active, false);

      // Fullscreen DND via qns=3 (QUNS_RUNNING_D3D_FULL_SCREEN)
      p = (await be.get('/pet-summary?qns=3')).json;
      assert.equal(p.dnd.active, true);
      assert.equal(p.dnd.reason, 'fullscreen');
      p = (await be.get('/pet-summary?qns=5')).json;
      assert.equal(p.dnd.active, false);

      // Growth petted cooldown (10s) & waitingJump
      const pet1 = (await be.get('/pet-event?kind=petted')).json;
      assert.equal(pet1.counted, true);
      assert.equal(pet1.petsToday, 1);
      const pet2 = (await be.get('/pet-event?kind=petted')).json;
      assert.equal(pet2.counted, false);
      assert.equal(pet2.petsToday, 1);

      const wj = (await be.get('/pet-event?kind=waitingJump')).json;
      assert.equal(wj.waitingJumps, 1);

      // Pet behavior settings round-trip
      const beh = await be.post('/api/set-pet-behavior', {
        snapEdges: false,
        autoHide: true,
        doubleClickPet: false,
        sleepAfterMin: 5,
        dnd: { fullscreen: true, focusAssist: false, schedule: null },
      });
      assert.equal(beh.status, 200);
      assert.equal(beh.json.ok, true);
      const settings = await be.post('/api/get-app-settings');
      assert.equal(settings.json.petBehavior.snapEdges, false);
      assert.equal(settings.json.petBehavior.autoHide, true);
      assert.equal(settings.json.petBehavior.sleepAfterMin, 5);
    } finally {
      await be.stop();
      sb.cleanup();
    }
  });
});
