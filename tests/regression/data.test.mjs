import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { setTimeout as wait } from 'node:timers/promises';
import { REPO_ROOT } from '../contract/lib/harness.mjs';
import { AGY_CONV, writeCodexRollout } from '../contract/lib/fixtures.mjs';
import { pet, write } from './support.mjs';

function target(s, appType) {
  const providerId = '_' + appType + '_session';
  const key = appType + '::' + providerId;
  const cachedTargets = [{ key, providerId, appType, name: 'Fixture', liveQuotaKind: appType + '_oauth' }];
  write(path.join(s.userDataDir, 'preheat.json'), JSON.stringify({ targets: {}, cachedAt: Date.now(), cachedTargets }));
  return key;
}

test('#15 expired stale usage cannot certify an active preheat window', async t => {
  let key;
  const { be } = await pet(t, s => {
    key = target(s, 'claude');
    const usage = {
      kind: 'claude_oauth', usedPercent: 60, summaryText: 'old',
      windows: [{ label: '5h', windowMs: 18000000, usedPercent: 60, resetsAt: Date.now() - 7200000 }],
    };
    write(path.join(s.userDataDir, 'claude-quota.json'), JSON.stringify({ at: Date.now() - 86400000, usage }));
  });
  const r = await be.post('/api/preheat-now', { key });
  assert.equal(r.status, 200);
  assert.ok(!r.json.skipped && r.json.state?.lastResult !== 'skipped', r.text);
  // No real login and no CLI: an explicit failure/unavailable result is expected.
  assert.equal(r.json.ok, false);
  assert.ok(r.json.error);
  assert.doesNotMatch(r.json.error, /未找到该订阅目标/);
});

test('#15 an active five-hour window still skips sending', async t => {
  let key;
  const { be } = await pet(t, s => {
    key = target(s, 'codex');
    writeCodexRollout(s.home, Date.now());
  });
  const { json } = await be.post('/api/preheat-now', { key });
  assert.equal(json.ok, true);
  assert.equal(json.skipped, true);
  assert.ok(json.state.resetsAt > Date.now());
});

function relativeRollout(s, seconds) {
  const { file } = writeCodexRollout(s.home, Date.now());
  const rows = fs.readFileSync(file, 'utf8').trim().split('\n').map(line => JSON.parse(line));
  const row = rows.at(-1);
  row.timestamp = new Date().toISOString();
  delete row.payload.rate_limits.primary.resets_at;
  row.payload.rate_limits.primary.resets_in_seconds = seconds;
  write(file, rows.map(row => JSON.stringify(row)).join('\n') + '\n');
}

test('#16 rereading the same relative quota does not move the deadline', async t => {
  const { be } = await pet(t, s => relativeRollout(s, 300));
  const read = async () => (await be.get('/pet-summary?fg=codex')).json.quota5h;
  const first = await read();
  assert.equal(first.usedPercent, 42);
  assert.ok(first.resetsAt > Date.now());
  await wait(250);
  const second = await read();
  assert.equal(second.resetsAt, first.resetsAt);
});

test('#16 a one-second relative quota actually expires', async t => {
  const { be } = await pet(t, s => relativeRollout(s, 1));
  const read = async () => (await be.get('/pet-summary?fg=codex')).json.quota5h;
  await read();
  await wait(1250);
  const quota = await read();
  assert.equal(quota.usedPercent, 0);
  assert.ok(quota.resetsAt == null || quota.resetsAt <= Date.now());
});

async function recent(be) {
  const { json } = await be.post('/api/get-dashboard-data', { range: 'all' });
  assert.equal(json.ok, true, json.error);
  return json.recentLogs;
}

for (const app of ['codex', 'claude', 'agy']) {
  test('#17 ' + app + ' same-length log rewrite invalidates cache', async t => {
    let file;
    const { be } = await pet(t, s => {
      const timestamp = new Date().toISOString();
      const usage = { input_tokens: 2000, output_tokens: 100 };
      if (app === 'codex') {
        file = writeCodexRollout(s.home, Date.now()).file;
      } else if (app === 'claude') {
        file = s.p('.claude', 'projects', 'example', 'session.jsonl');
        write(file, JSON.stringify({ type: 'assistant', timestamp, message: { id: 'sample', model: 'claude-haiku-4-5', usage } }) + '\n');
      } else {
        file = s.p('.gemini', 'antigravity', 'brain', AGY_CONV, '.system_generated', 'logs', 'transcript_full.jsonl');
        write(file, JSON.stringify({ step_index: 3, source: 'MODEL', model: 'gemini-3-pro-high', created_at: timestamp, ...usage }) + '\n');
      }
      const earlier = new Date(Date.now() - 10000);
      fs.utimesSync(file, earlier, earlier);
    });
    const read = async () => (await recent(be)).map(row => [row.appType, row.outputTokens]);
    assert.deepEqual(await read(), [[app, 100]]);
    const before = fs.readFileSync(file, 'utf8');
    const after = before.replaceAll('"output_tokens":100', '"output_tokens":900');
    assert.notEqual(after, before);
    assert.equal(Buffer.byteLength(after), Buffer.byteLength(before));
    write(file, after);
    assert.deepEqual(await read(), [[app, 900]]);
  });
}

test('#17 a partial append is counted exactly once after its newline arrives', async t => {
  let file;
  const { be } = await pet(t, s => { file = writeCodexRollout(s.home, Date.now()).file; });
  const line = JSON.stringify({
    timestamp: new Date().toISOString(), type: 'token_usage_record',
    payload: { usage: { input_tokens: 1, output_tokens: 7 } },
  });
  assert.equal((await recent(be)).length, 1);
  fs.appendFileSync(file, line.slice(0, -3));
  assert.equal((await recent(be)).length, 1);
  fs.appendFileSync(file, line.slice(-3) + '\n');
  for (let i = 0; i < 2; i++) assert.deepEqual((await recent(be)).map(r => r.outputTokens), [7, 100]);
});

for (const action of ['save-custom-pet', 'reset-default-pet']) {
  test('#18 ' + action + ' surfaces write failure without replacing old frames or bumping version', async t => {
    const original = fs.readFileSync(path.join(REPO_ROOT, 'src', 'assets', 'tray-icon.png'));
    const newFrame = fs.readFileSync(path.join(REPO_ROOT, 'src', 'assets', 'icon.png')).toString('base64');
    const { be, s } = await pet(t, s => {
      // A directory in place of the config file fails reliably even under an administrator.
      fs.mkdirSync(path.join(s.userDataDir, 'pet-config.json'));
      write(path.join(s.userDataDir, 'custom-pet', 'frame_0.png'), original);
    });
    const version = async () => (await be.get('/pet-summary')).json.petConfigVersion;
    const before = await version();
    const r = await be.post('/api/' + action, action === 'save-custom-pet' ? { frames: ['data:image/png;base64,' + newFrame] } : {});
    const old = path.join(s.userDataDir, 'custom-pet', 'frame_0.png');
    assert.deepEqual({
      failureReported: r.status >= 400 || (r.json?.ok === false && Boolean(r.json.error)),
      framePreserved: fs.existsSync(old) && fs.readFileSync(old).equals(original),
      version: await version(),
    }, { failureReported: true, framePreserved: true, version: before });
  });
}
