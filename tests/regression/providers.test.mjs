import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { pet, write } from './support.mjs';
import { startBackend } from '../contract/lib/harness.mjs';

const endpoint = 'https://example.invalid/v1';
const provider = (appType, name, extra = {}) => ({
  appType, name, baseUrl: endpoint, apiKey: 'fixture-key-' + name, model: 'sample-model',
  setAsCurrent: false, ...extra,
});
const add = async (be, payload) => {
  const r = await be.post('/api/providers/add', payload);
  assert.equal(r.status, 200, r.text);
  return r.json.id;
};
const activate = (be, appType, id) => be.post('/api/providers/switch', { id, appType });
const dashboard = async be => (await be.post('/api/get-dashboard-data')).json;
const json = f => JSON.parse(fs.readFileSync(f, 'utf8'));
const current = async (be, app) => (await dashboard(be)).subscriptions.filter(s => s.appType === app && s.isCurrent).map(s => s.id);

test('saved vendors ignore CC Switch accounts, credentials and current flags, including after restart', async t => {
  const { be, s } = await pet(t, s => {
    fs.mkdirSync(s.p('.cc-switch'));
    const db = new DatabaseSync(s.p('.cc-switch', 'cc-switch.db'));
    db.exec("CREATE TABLE providers (id TEXT, app_type TEXT, name TEXT, website_url TEXT, category TEXT, is_current INTEGER, provider_type TEXT, settings_config TEXT, meta TEXT, sort_index INTEGER);" +
      "CREATE TABLE provider_health (provider_id TEXT, app_type TEXT, is_healthy INTEGER, last_error TEXT);" +
      "INSERT INTO providers VALUES ('external','claude','External only','','custom',1,NULL,'{}','{}',0);");
    db.close();
  });
  const dbFile = s.p('.cc-switch', 'cc-switch.db');
  const before = fs.readFileSync(dbFile);
  assert.deepEqual((await dashboard(be)).subscriptions, []);
  const a = await add(be, provider('claude', 'A'));
  const b = await add(be, provider('claude', 'B'));
  assert.equal(fs.existsSync(s.p('.claude', 'settings.json')), false);
  assert.equal((await activate(be, 'claude', 'external')).json.ok, false);
  assert.equal((await activate(be, 'codex', a)).json.ok, false);
  assert.equal((await activate(be, 'claude', b)).json.ok, true);
  assert.deepEqual(await current(be, 'claude'), [b]);
  const login = await be.post('/api/check-login', { deep: false });
  assert.ok(!login.text.includes('External only'));
  assert.ok(!JSON.stringify(await dashboard(be)).includes('fixture-key'));
  assert.equal((await be.post('/api/providers/delete', { appType: 'claude', id: a })).json.ok, true);
  const other = await startBackend(s, { env: s.env });
  try { assert.deepEqual(await current(other, 'claude'), [b]); } finally { await other.stop(); }
  assert.deepEqual(fs.readFileSync(dbFile), before);
  assert.ok(fs.existsSync(path.join(s.userDataDir, 'providers.db')));
});

test('Claude switch backs up the original bytes and applies only provider settings', async t => {
  const old = '{"permissions":{"allow":["Read"]},"env":{"KEEP":"yes","ANTHROPIC_API_KEY":"old","ANTHROPIC_DEFAULT_OPUS_MODEL":"old"}}\n';
  const { be, s } = await pet(t, s => write(s.p('.claude', 'settings.json'), old));
  const file = s.p('.claude', 'settings.json');
  const id = await add(be, provider('claude', 'A', { haikuModel: 'small' }));
  assert.equal(fs.readFileSync(file,'utf8'), old);
  const switched = await activate(be, 'claude', id);
  assert.ok(switched.json.ok, switched.text);
  assert.ok(!switched.text.includes('fixture-key'));
  assert.ok(switched.json.backupDir.startsWith(path.join(s.userDataDir,'provider-backups')));
  assert.equal(fs.readFileSync(path.join(switched.json.backupDir,'settings.json'),'utf8'), old);
  assert.deepEqual(json(file).permissions.allow, ['Read']);
  assert.deepEqual(json(file).env, { KEEP: 'yes', ANTHROPIC_AUTH_TOKEN: 'fixture-key-A', ANTHROPIC_BASE_URL: endpoint,
    ANTHROPIC_MODEL: 'sample-model', ANTHROPIC_DEFAULT_HAIKU_MODEL: 'small' });
  const official = await add(be, { name: 'Official', category: 'official', appType: 'claude', setAsCurrent: true });
  assert.deepEqual(await current(be, 'claude'), [official]);
  assert.deepEqual(json(file).env, { KEEP: 'yes' });
  assert.ok(!fs.existsSync(s.p('.cc-switch')));
});

test('invalid client JSON and a failed backup leave files and current selection intact', async t => {
  const { be, s } = await pet(t);
  const a = await add(be, provider('claude', 'A', { setAsCurrent: true }));
  const b = await add(be, provider('claude', 'B'));
  const file = s.p('.claude', 'settings.json');
  write(file, '{broken');
  const r = await activate(be, 'claude', b);
  assert.equal(r.json.ok, false);
  assert.equal(fs.readFileSync(file,'utf8'),'{broken');
  assert.deepEqual(await current(be,'claude'), [a]);
  write(file,'{"safe":true}');
  const backups = path.join(s.userDataDir, 'provider-backups');
  if (fs.existsSync(backups)) fs.renameSync(backups, backups + '-moved');
  write(backups, 'busy');
  assert.equal((await activate(be, 'claude', b)).json.ok, false);
  assert.equal(fs.readFileSync(file, 'utf8'), '{"safe":true}');
  assert.deepEqual(await current(be,'claude'), [a]);
});

test('Codex changes provider and model without replacing login or other TOML tables', async t => {
  const old = '# keep this\nmodel = "old"\n[mcp_servers.demo]\ncommand = "example"\n';
  const { be, s } = await pet(t, s => {
    write(s.p('.codex','config.toml'),old);
    write(s.p('.codex','auth.json'),'{"keep":true}');
  });
  const id = await add(be, provider('codex', 'Codex Vendor'));
  const r = await activate(be, 'codex', id);
  assert.equal(r.json.ok, true, r.text);
  const file = s.p('.codex', 'config.toml');
  const cfg = fs.readFileSync(file,'utf8');
  assert.match(cfg, /model_provider\s*=\s*"cc_pet"/);
  assert.match(cfg, /\[model_providers.cc_pet\]/);
  assert.match(cfg, /model\s*=\s*"sample-model"/);
  assert.ok(cfg.includes(endpoint) && cfg.includes('fixture-key-Codex Vendor'));
  assert.ok(cfg.includes('# keep this') && cfg.includes('[mcp_servers.demo]'));
  assert.equal(fs.readFileSync(path.join(r.json.backupDir,'config.toml'),'utf8'),old);
  await add(be,{ appType:'codex', name:'Official', category:'official', setAsCurrent:true });
  assert.doesNotMatch(fs.readFileSync(file,'utf8'), /fixture-key|model_providers.cc_pet/);
  assert.equal(fs.readFileSync(s.p('.codex','auth.json'),'utf8'),'{"keep":true}');
});

test('Gemini saves both settings and .env without disturbing unrelated preferences', async t => {
  const { be, s } = await pet(t, s => {
    write(s.p('.gemini','.env'), '# keep\nKEEP=1\nGEMINI_API_KEY=old\n');
    write(s.p('.gemini','settings.json'), '{"ui":{"hideTips":true}}');
  });
  const id = await add(be,provider('gemini','G'));
  const r = await activate(be,'gemini',id);
  assert.equal(r.json.ok,true,r.text);
  const cfg = json(s.p('.gemini','settings.json'));
  assert.equal(cfg.ui.hideTips,true);
  assert.equal(cfg.security.auth.selectedType,'gemini-api-key');
  assert.equal(cfg.model.name,'sample-model');
  const env = fs.readFileSync(s.p('.gemini','.env'),'utf8');
  assert.ok(env.includes('KEEP=1') && env.includes('fixture-key-G') && env.includes(endpoint));
  assert.ok(!env.includes('=old'));
  for (const f of ['settings.json','.env']) assert.ok(fs.existsSync(path.join(r.json.backupDir,f)));
});

test('OpenCode merges a provider into the global config and preserves other providers', async t => {
  const { be, s } = await pet(t, s => write(s.p('.config','opencode','opencode.json'), '{"providers":{"other":{"name":"Kept"}}}'));
  const id = await add(be, provider('opencode','Router'));
  assert.equal((await activate(be,'opencode',id)).json.ok, true);
  const config = json(s.p('.config','opencode','opencode.json'));
  assert.equal(config.providers.other.name,'Kept');
  assert.equal(config.providers.cc_pet.settings.baseURL, endpoint);
  assert.equal(config.providers.cc_pet.settings.apiKey, 'fixture-key-Router');
  assert.equal(config.model, 'cc_pet/sample-model');
});

test('a custom vendor name does not enable quota requests to a different host', async t => {
  const { be } = await pet(t);
  const id = await add(be, provider('claude', 'GLM relay', { baseUrl: 'https://custom.invalid/open.bigmodel.cn' }));
  const sub = (await dashboard(be)).subscriptions.find(p => p.id === id);
  assert.equal(sub.hasUsageScript, false);
  const listing = await be.post('/api/providers/list');
  assert.equal(listing.json.providers[0].host, 'custom.invalid');
  assert.ok(!listing.text.includes('fixture-key'));
});

test('switching Claude preserves a previously selected Codex vendor and its TOML', async t => {
  const { be, s } = await pet(t);
  const codex = await add(be, provider('codex', 'A', { setAsCurrent: true }));
  const before = fs.readFileSync(s.p('.codex', 'config.toml'));
  const claude = await add(be, provider('claude', 'B', { setAsCurrent: true }));
  assert.deepEqual(await current(be, 'codex'), [codex]);
  assert.deepEqual(await current(be, 'claude'), [claude]);
  assert.deepEqual(fs.readFileSync(s.p('.codex', 'config.toml')), before);
});

test('legacy OpenCode JSONC keeps the legacy provider schema and the backup keeps comments', async t => {
  const old = '{\n// custom options\n"provider": {"other": {"name": "Old"}},\n}';
  const { be, s } = await pet(t, s => write(s.p('.config', 'opencode', 'opencode.jsonc'), old));
  const id = await add(be, provider('opencode','Router'));
  const r = await activate(be, 'opencode', id);
  assert.equal(r.json.ok, true, r.text);
  const config = json(s.p('.config','opencode','opencode.jsonc'));
  assert.equal(config.provider.other.name, 'Old');
  assert.equal(config.provider.cc_pet.options.baseURL, endpoint);
  assert.equal(fs.readFileSync(path.join(r.json.backupDir, 'opencode.jsonc'), 'utf8'), old);
  assert.ok(!fs.existsSync(s.p('.config','opencode','opencode.json')));
});
