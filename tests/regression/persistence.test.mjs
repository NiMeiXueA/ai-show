import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { REPO_ROOT } from '../contract/lib/harness.mjs';
import { writeCcSwitchDb } from '../contract/lib/fixtures.mjs';
import { pet, write } from './support.mjs';

const frame = name => 'data:image/png;base64,' +
  fs.readFileSync(path.join(REPO_ROOT, 'src', 'assets', name)).toString('base64');

for (const fault of ['custom-pet', 'frame_1.png', 'pet-config.json']) {
  test('pet save rolls back on a blocked ' + fault, async t => {
    const { s, be } = await pet(t);
    const dir = path.join(s.userDataDir, 'custom-pet');
    if (fault === 'custom-pet') write(dir, 'busy');
    else {
      const first = await be.post('/api/save-custom-pet', { name: 'old', frames: [frame('tray-icon.png')] });
      assert.equal(first.status, 200);
      if (fault === 'frame_1.png') fs.mkdirSync(path.join(dir, fault));
      else {
        const cfg = path.join(s.userDataDir, fault);
        fs.renameSync(cfg, cfg + '.old');
        fs.mkdirSync(cfg);
      }
    }
    const snapshot = async () => ({
      cfg: (await be.post('/api/get-pet-config')).json.config,
      version: (await be.get('/pet-summary')).json.petConfigVersion,
      old: fault === 'custom-pet' ? null : fs.readFileSync(path.join(dir, 'frame_0.png')).toString('base64'),
    });
    const before = await snapshot();
    const r = await be.post('/api/save-custom-pet', { name: 'new', frames: [frame('icon.png'), frame('icon.png')] });
    assert.ok(r.status >= 400 && r.json.error);
    assert.deepEqual(await snapshot(), before);
  });
}

test('concurrent pet saves publish a consistent frame set and preserve unrelated files', async t => {
  const { s, be } = await pet(t);
  const other = path.join(s.userDataDir, 'custom-pet', 'note.png');
  write(other, 'keep');
  const version = async () => (await be.get('/pet-summary')).json.petConfigVersion;
  const before = await version();
  const names = ['icon.png', 'tray-icon.png'];
  const responses = await Promise.all(Array.from({ length: 8 }, (_, i) => {
    const name = names[i % 2];
    return be.post('/api/save-custom-pet', { name, frames: Array(1 + i % 2).fill(frame(name)) });
  }));
  assert.ok(responses.every(r => r.status === 200));
  const { config } = (await be.post('/api/get-pet-config')).json;
  assert.equal(config.framePaths.length, 1 + names.indexOf(config.name));
  for (const file of config.framePaths) assert.equal('data:image/png;base64,' + fs.readFileSync(file).toString('base64'), frame(config.name));
  assert.equal(await version(), before + 8);
  assert.equal(fs.readFileSync(other, 'utf8'), 'keep');
});

for (const endpoint of ['set-preheat-config', 'cleanup/set-settings', 'set-open-at-login']) {
  test('failed setting is not applied: ' + endpoint, async t => {
    const { be, s } = await pet(t, s => {
      if (endpoint === 'set-open-at-login') fs.mkdirSync(s.autostartFile);
      if (endpoint === 'cleanup/set-settings') fs.mkdirSync(path.join(s.userDataDir, 'cleanup-settings.json'));
    });
    if (endpoint === 'set-preheat-config') {
      const file = path.join(s.userDataDir, 'preheat.json');
      fs.renameSync(file, file + '.old');
      fs.mkdirSync(file);
    }
    const r = await be.post('/api/' + endpoint, { key: 'test', enabled: false, time: '07:00', projectRoots: ['test'] });
    assert.ok(r.json?.ok === false && r.json.error, r.text);
    assert.deepEqual((await be.post('/api/cleanup/get-settings')).json.projectRoots, []);
    if (endpoint === 'set-open-at-login') assert.equal((await be.post('/api/get-app-settings')).json.openAtLogin, true);
  });
}

test('provider deletion revokes the persisted preheat target and schedule', async t => {
  const id = 'claude-official', key = 'claude::' + id;
  const { be, s } = await pet(t, s => {
    writeCcSwitchDb(s.home, Date.now(), { zhipu: false });
    write(path.join(s.userDataDir, 'preheat.json'), JSON.stringify({
      targets: { [key]: { enabled: true, days: [] } },
      cachedTargets: [{ key, providerId: id, name: 'Test', appType: 'claude', liveQuotaKind: 'claude_oauth' }],
    }));
  });
  const targets = async () => (await be.post('/api/get-preheat-config')).json.targets;
  assert.equal((await targets())[0].key, key);
  assert.equal((await be.post('/api/providers/delete', { id, appType: 'claude' })).json.ok, true);
  assert.deepEqual(await targets(), []);
  const cfg = JSON.parse(fs.readFileSync(path.join(s.userDataDir, 'preheat.json')));
  assert.equal(cfg.targets[key], undefined);
  assert.deepEqual(cfg.cachedTargets, []);
});

test('historical provider rows retain usage without becoming current providers', async t => {
  const { be } = await pet(t, s => writeCcSwitchDb(s.home, Date.now(), { zhipu: false }));
  const id = 'openrouter-x';
  assert.equal((await be.post('/api/providers/delete', { id, appType: 'opencode' })).json.ok, true);
  const { json } = await be.post('/api/get-dashboard-data', { range: 'all' });
  const old = json.subscriptions.find(p => p.id === id);
  assert.equal(old.requests, 17);
  assert.equal(old.isCurrent, false);
  assert.equal(old.category, 'history');
  assert.equal(old.hasUsageScript, false);
});

test('OpenCode saves the selected default model', async t => {
  const { s, be } = await pet(t);
  const model = 'model-for-test';
  const r = await be.post('/api/providers/add', { appType: 'opencode', name: 'Test', model });
  assert.equal(r.json.ok, true);
  const db = new DatabaseSync(path.join(s.userDataDir, 'providers.db'), { readOnly: true });
  try {
    const row = db.prepare('SELECT settings_config FROM providers WHERE id=?').get(r.json.id);
    assert.equal(JSON.parse(row.settings_config).model, model);
  } finally { db.close(); }
});
