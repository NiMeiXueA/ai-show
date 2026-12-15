import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { setTimeout as wait } from 'node:timers/promises';
import { startBackend } from '../contract/lib/harness.mjs';
import { CODEX_THREAD, writeCodexRollout } from '../contract/lib/fixtures.mjs';
import { eventually, exe, pet, write } from './support.mjs';

// Compile in a temporary directory and reuse the bytes in subsequent sandboxes.
let binary;
function fixture(s, destination) {
  s.env.CC_PET_FIXTURE_DIR = s.root;
  if (!binary) {
    const csc = ['Framework64', 'Framework'].map(dir =>
      path.join(process.env.SystemRoot, 'Microsoft.NET', dir, 'v4.0.30319', 'csc.exe')).find(f => fs.existsSync(f));
    assert.ok(csc, 'Desktop tests require the .NET Framework 4 C# compiler');
    const output = path.join(s.root, 'fixture.exe');
    execFileSync(csc, ['/nologo', '/target:exe', '/out:' + output, path.join(import.meta.dirname, 'DesktopFixture.cs')],
      { cwd: s.root, windowsHide: true });
    binary = fs.readFileSync(output);
  }
  write(destination, binary);
}

async function desktop(t, prepare = () => {}, monitor = { x: 0, y: 0, width: 1920, height: 1080, workHeight: 1032 }) {
  const app = await pet(t, async s => {
    const root = path.join(s.root, 'fake-app');
    s.env.CC_PET_ROOT = root;
    const ready = { event: 'ready', hotkey: 'fixture-ready', hotkeyRegistered: true, monitors: [monitor] };
    s.env.CC_PET_FIXTURE_READY = JSON.stringify(ready);
    fixture(s, path.join(root, 'src', 'bin', 'panel-host.exe'));
    write(path.join(root, 'src', 'pet', 'cc-pet.ps1'), 'param($Port, $PetConfigPath)\nexit 0\n');
    write(path.join(root, 'src', 'renderer', 'panel.html'), '<p>fixture</p>');
    // Fail closed if the backend no longer honors CC_PET_ROOT.
    const probe = await startBackend(s, { env: s.env });
    try {
      assert.equal((await probe.get('/panel.html')).text, '<p>fixture</p>');
    } finally {
      await probe.stop();
    }
    prepare(s);
    s.env.CC_PET_HEADLESS = '0';
  });
  await eventually(async () => (await app.be.get('/pet-visibility')).json.hotkey,
    value => value === 'fixture-ready', 'Fixture panel did not complete its handshake');
  return app;
}

test('#10 recent Codex transcript drives thinking, waiting and completed states', async t => {
  let file;
  function append(payload) {
    const row = { timestamp: new Date().toISOString(), type: 'event_msg', payload };
    fs.appendFileSync(file, JSON.stringify(row) + '\n');
  }
  const { be } = await desktop(t, s => {
    file = writeCodexRollout(s.home, Date.now()).file;
    append({ type: 'task_started' });
    append({ type: 'user_message', message: 'Regression session' });
  });
  const read = async () => (await be.get('/pet-summary?fg=codex')).json.conversations
    .find(c => c.appId === 'codex' && c.id === CODEX_THREAD);
  const active = await eventually(read, c => c?.isThinking, 'No active conversation');
  assert.equal(active.contextTokens, 2100);
  assert.ok(active.title && active.contextText);
  append({ type: 'exec_approval_request', command: ['echo', 'test'] });
  const pending = await eventually(read, c => c?.isWaitingAnswer, 'No pending question');
  assert.equal(pending.isThinking, false);
  assert.ok(pending.questionText);
  append({ type: 'task_complete', last_agent_message: 'done' });
  await eventually(read, c => c && !c.isThinking && !c.isWaitingAnswer, 'Question not cleared');
});

test('#11 tray refresh reaches the same event path as HTTP refresh', async t => {
  const app = await desktop(t);
  const stream = await app.events();
  write(path.join(app.s.root, 'request-refresh'), '1');
  // Make the app send a tray-state line. The fake host answers with the tray menu event.
  assert.equal((await app.be.get('/hide-pet')).json.ok, true);
  await eventually(() => fs.existsSync(path.join(app.s.root, 'refresh-sent')), Boolean, 'Fixture did not send refresh');
  await stream.waitFor('dashboard-updated', () => true, 4000);
  const event = await stream.waitFor('agy-quota-synced', () => true, 4000);
  assert.equal(event.appType, 'agy');
  assert.equal(event.ok, false, 'The isolated desktop should not have an agy login');
});

for (const m of [
  { x: 0, y: 0, width: 1920, height: 1080, workHeight: 1032 },
  { x: -800, y: 0, width: 800, height: 1200, workHeight: 1152 },
  { x: 0, y: 0, width: 1024, height: 600, workHeight: 552 },
  { x: -1280, y: -100, width: 1280, height: 850, workHeight: 730 },
]) {
  test('#14 show panel in work area ' + m.width + 'x' + m.workHeight, async t => {
    const { be, s } = await desktop(t, undefined, m);
    // The user can drag the pet over the taskbar. The panel should still respect workHeight.
    const query = new URLSearchParams({ x: m.x + m.width - 160, y: m.y + m.height - 130, w: 120, h: 120 });
    const r = await be.get('/toggle-panel?' + query).catch(e => assert.fail(e.message + '\n' + be.log));
    assert.equal(r.json?.ok, true, be.log);
    const cmd = await eventually(() => {
      const logFile = path.join(s.root, 'commands.jsonl');
      if (!fs.existsSync(logFile)) return undefined;
      const text = fs.readFileSync(logFile, 'utf8');
      return text.split('\n').slice(0, -1).map(line => JSON.parse(line)).find(c => c.cmd === 'show');
    }, Boolean, 'Host never received show');
    assert.ok(cmd.x >= m.x && cmd.y >= m.y);
    // If the desktop is smaller than the normal panel, at least its origin must remain visible.
    assert.ok(cmd.x + Math.min(880, m.width - 16) <= m.x + m.width, JSON.stringify(cmd));
    assert.ok(cmd.y + Math.min(580, m.workHeight - 16) <= m.y + m.workHeight, JSON.stringify(cmd));
    assert.equal((await be.get('/pet-visibility')).status, 200);
  });
}

test('Antigravity writes its own settings and passes the key only to the selected CLI process', async t => {
  const { s, be } = await pet(t, s => {
    fixture(s, s.p('tools', 'agy.exe'));
    s.env.PATH = s.p('tools');
    write(s.p('.gemini', '.env'), 'GEMINI_API_KEY=unrelated');
    write(s.p('.gemini', 'antigravity-cli', 'settings.json'), '{"keep":true}');
  });
  const r = await be.post('/api/providers/add', { appType: 'agy', name: 'Fixture', model: 'test',
    apiKey: 'test-agy', baseUrl: 'https://agy.invalid', setAsCurrent: true });
  assert.equal(r.json.ok, true, r.text);
  const file = s.p('.gemini', 'antigravity-cli', 'settings.json');
  assert.deepEqual(JSON.parse(fs.readFileSync(file)), { keep: true, model: 'test', modelProvider: 'gemini' });
  assert.equal(fs.readFileSync(s.p('.gemini', '.env'), 'utf8'), 'GEMINI_API_KEY=unrelated');
  const result = execFileSync(exe, ['--agy', '--check-vendor'], {
    cwd: s.root, windowsHide: true, encoding: 'utf8', timeout: 5000,
    env: { ...s.env, SystemRoot: process.env.SystemRoot, USERPROFILE: s.home, HOME: s.home,
      APPDATA: s.appData, LOCALAPPDATA: s.localAppData },
  });
  assert.equal(result.trim(), 'selected');
});

test('#20 timed-out agy CLI must stop, not just lose its waiter', { timeout: 50000 }, async t => {
  const { be, events, s } = await pet(t, s => {
    const bin = s.p('tools');
    fixture(s, path.join(bin, 'agy.exe'));
    s.env.PATH = bin;
  });
  const stream = await events();
  assert.equal((await be.get('/refresh-data')).json.ok, true);
  const marker = name => path.join(s.root, 'cli-' + name);
  try {
    await eventually(() => fs.existsSync(marker('started')), Boolean, 'Local CLI fixture not started');
    const event = await stream.waitFor('agy-quota-synced', () => true, 40000);
    assert.equal(event.ok, false);
    assert.match(event.error, /超时|timeout/i);
    // An orphan still running will observe this file and leave evidence before exiting.
    write(marker('finish'), '1');
    await wait(750);
    assert.equal(fs.existsSync(marker('finished')), false, 'CLI continued running after timeout');
  } finally {
    write(marker('finish'), '1');
    await wait(120);
  }
});
