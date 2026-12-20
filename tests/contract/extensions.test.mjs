// Global skill / MCP view contract tests (Rust backend, read-only phase).
import { test, before, after, describe } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { makeSandbox, startBackend } from './lib/harness.mjs';

const IS_RUST = Boolean(process.env.CC_PET_TARGET_CMD);
const SECRET = 'SEKRET-CONTRACT-9f3a';

describe('extensions list (Rust backend)', { skip: !IS_RUST }, () => {
  let sb;
  let be;
  let claudeJson;
  let claudeJsonBefore;

  before(async () => {
    sb = makeSandbox();
    const skillDir = path.join(sb.home, '.claude', 'skills', 'demo-skill');
    fs.mkdirSync(skillDir, { recursive: true });
    fs.writeFileSync(path.join(skillDir, 'SKILL.md'), '---\nname: demo-skill\ndescription: A demo\n---\n');
    claudeJson = path.join(sb.home, '.claude.json');
    claudeJsonBefore = JSON.stringify({
      numStartups: 7,
      mcpServers: { demo: { type: 'stdio', command: 'npx', args: ['-y', 'demo', '--token', SECRET], env: { API_KEY: SECRET } } },
    });
    fs.writeFileSync(claudeJson, claudeJsonBefore);
    be = await startBackend(sb);
  });

  after(async () => {
    await be?.stop();
    sb?.cleanup();
  });

  test('lists skills and MCP servers per client', async () => {
    const r = await be.post('/api/ext/list', {});
    assert.equal(r.status, 200);
    assert.equal(r.json.ok, true);
    const skill = r.json.skills.find(s => s.key === 'demo-skill');
    assert.ok(skill, 'skill row present');
    assert.equal(skill.description, 'A demo');
    assert.equal(skill.states.claude.state, 'enabled');
    const mcp = r.json.mcp.find(m => m.key === 'demo');
    assert.ok(mcp, 'mcp row present');
    assert.equal(mcp.states.claude.state, 'enabled');
    assert.deepEqual(mcp.server.envKeys, ['API_KEY']);
  });

  test('never returns secret values', async () => {
    const r = await be.post('/api/ext/list', {});
    assert.ok(!JSON.stringify(r.json).includes(SECRET));
  });

  test('is read-only', async () => {
    await be.post('/api/ext/list', {});
    assert.equal(fs.readFileSync(claudeJson, 'utf8'), claudeJsonBefore);
  });

  test('set-state installs unmanaged skill and MCP to Codex and supports disable/remove', async () => {
    fs.mkdirSync(path.join(sb.home, '.codex'), { recursive: true });
    fs.writeFileSync(path.join(sb.home, '.codex', 'config.toml'), '# codex keep\n');

    // Dry-run does not touch disk.
    const dry = await be.post('/api/ext/set-state', {
      kind: 'mcp',
      key: 'demo',
      client: 'codex',
      action: 'enable',
      dryRun: true,
    });
    assert.equal(dry.status, 200);
    assert.equal(dry.json.ok, true);
    assert.equal(fs.readFileSync(path.join(sb.home, '.codex', 'config.toml'), 'utf8'), '# codex keep\n');

    // Enable MCP in Codex (auto-adopts from Claude).
    const en = await be.post('/api/ext/set-state', {
      kind: 'mcp',
      key: 'demo',
      client: 'codex',
      action: 'enable',
    });
    assert.equal(en.status, 200);
    assert.equal(en.json.ok, true);

    // Disable in Codex (supported), reject disable in Claude (unsupported).
    const disCodex = await be.post('/api/ext/set-state', {
      kind: 'mcp',
      key: 'demo',
      client: 'codex',
      action: 'disable',
    });
    assert.equal(disCodex.json.ok, true);
    const disClaude = await be.post('/api/ext/set-state', {
      kind: 'mcp',
      key: 'demo',
      client: 'claude',
      action: 'disable',
    });
    assert.equal(disClaude.json.ok, false);

    // List confirms Codex is off and secret still never leaks.
    const listed = await be.post('/api/ext/list', {});
    const mcp = listed.json.mcp.find(m => m.key === 'demo');
    assert.equal(mcp.states.codex.state, 'off');
    assert.ok(!JSON.stringify(listed.json).includes(SECRET));

    // Auto-adopt and install skill from Claude to Codex.
    const sk = await be.post('/api/ext/set-state', {
      kind: 'skill',
      key: 'demo-skill',
      client: 'codex',
      action: 'enable',
    });
    assert.equal(sk.json.ok, true);
    const listed2 = await be.post('/api/ext/list', {});
    const skill = listed2.json.skills.find(s => s.key === 'demo-skill');
    assert.equal(skill.states.codex.state, 'enabled');
  });
});
