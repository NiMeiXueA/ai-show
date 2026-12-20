// Pet appearance: default / custom frames / Codex pet packs, stored in %APPDATA%\cc-pet.
import { test, before, after } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { makeSandbox, startBackend, REPO_ROOT } from './lib/harness.mjs';

const DEFAULT_CFG = { mode: 'default', name: '默认 Clawd', framePaths: [], fps: 7 };
const PNG = fs.readFileSync(path.join(REPO_ROOT, 'src', 'assets', 'icon.png'));
const dataUrl = (mime = 'image/png') => `data:${mime};base64,${PNG.toString('base64')}`;

let sb;
let be;
before(async () => {
  sb = makeSandbox();
  // two Codex pet packs: one complete, one without a sprite; plus a folder without pet.json
  const pets = path.join(sb.home, '.codex', 'pets');
  fs.mkdirSync(path.join(pets, 'kitty'), { recursive: true });
  fs.writeFileSync(path.join(pets, 'kitty', 'pet.json'), JSON.stringify({ id: 'kitty-id', displayName: 'Kitty', description: 'meow', spritesheetPath: 'sprite.webp' }));
  fs.writeFileSync(path.join(pets, 'kitty', 'sprite.webp'), 'x');
  fs.writeFileSync(path.join(pets, 'kitty', 'contact-sheet.png'), 'x');
  fs.mkdirSync(path.join(pets, 'bare'), { recursive: true });
  fs.writeFileSync(path.join(pets, 'bare', 'pet.json'), '{}');
  fs.mkdirSync(path.join(pets, 'broken'), { recursive: true });
  fs.writeFileSync(path.join(pets, 'broken', 'pet.json'), '{nope');
  fs.mkdirSync(path.join(pets, 'nojson'), { recursive: true });
  be = await startBackend(sb);
});
after(async () => {
  await be?.stop();
  sb?.cleanup();
});

const version = async () => (await be.get('/pet-summary')).json.petConfigVersion;

test('default config and Codex pet list', async () => {
  const r = await be.post('/api/get-pet-config');
  assert.equal(r.status, 200);
  assert.deepEqual(r.json.config, DEFAULT_CFG);
  const pets = [...r.json.codexPets].sort((a, b) => a.id.localeCompare(b.id));
  assert.deepEqual(pets, [
    { id: 'bare', displayName: 'bare', description: '', spritesheetPath: null, contactSheetPath: null },
    {
      id: 'kitty-id',
      displayName: 'Kitty',
      description: 'meow',
      spritesheetPath: path.join(sb.home, '.codex', 'pets', 'kitty', 'sprite.webp'),
      contactSheetPath: path.join(sb.home, '.codex', 'pets', 'kitty', 'contact-sheet.png'),
    },
  ]);
});

test('save-custom-pet writes the frames and bumps petConfigVersion', async () => {
  const v0 = await version();
  const r = await be.post('/api/save-custom-pet', {
    name: '我的猫',
    fps: 12,
    frames: [dataUrl(), 'not a data url', dataUrl('image/webp')],
  });
  assert.equal(r.status, 200);
  const dir = path.join(sb.userDataDir, 'custom-pet');
  // invalid frames are skipped but keep their index in the file name
  const expected = [path.join(dir, 'frame_0.png'), path.join(dir, 'frame_2.png')];
  assert.deepEqual(r.json, { mode: 'custom', name: '我的猫', framePaths: expected, fps: 12 });
  for (const f of expected) assert.deepEqual(fs.readFileSync(f), PNG);
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(sb.userDataDir, 'pet-config.json'), 'utf8')), r.json);
  assert.deepEqual((await be.post('/api/get-pet-config')).json.config, r.json);
  assert.equal(await version(), v0 + 1);
});

test('saving again replaces old frames; defaults for name / fps', async () => {
  const r = await be.post('/api/save-custom-pet', { frames: [dataUrl()] });
  const dir = path.join(sb.userDataDir, 'custom-pet');
  assert.deepEqual(r.json, { mode: 'custom', name: '自定义宠物', framePaths: [path.join(dir, 'frame_0.png')], fps: 7 });
  assert.deepEqual(fs.readdirSync(dir).filter((f) => f.endsWith('.png')), ['frame_0.png']);
});

test('saving with no valid frame falls back to the default mode', async () => {
  const r = await be.post('/api/save-custom-pet', { name: 'x', frames: [] });
  assert.equal(r.json.mode, 'default');
  assert.deepEqual(r.json.framePaths, []);
});

test('reset-default-pet', async () => {
  const v0 = await version();
  const r = await be.post('/api/reset-default-pet');
  assert.deepEqual(r.json, DEFAULT_CFG);
  assert.deepEqual((await be.post('/api/get-pet-config')).json.config, DEFAULT_CFG);
  assert.equal(await version(), v0 + 1);
});

test('a corrupt pet-config.json falls back to the default', async () => {
  fs.writeFileSync(path.join(sb.userDataDir, 'pet-config.json'), '{corrupt');
  assert.deepEqual((await be.post('/api/get-pet-config')).json.config, DEFAULT_CFG);
});

test('save-custom-pet supports multi-state frames alongside idle', async () => {
  const r = await be.post('/api/save-custom-pet', {
    name: '多状态猫',
    fps: 7,
    frames: [dataUrl()],
    states: {
      working: { frames: [dataUrl()], fps: 12 },
      sleeping: { frames: [dataUrl()], fps: 2 },
    },
  });
  assert.equal(r.status, 200);
  const dir = path.join(sb.userDataDir, 'custom-pet');
  assert.equal(r.json.mode, 'custom');
  assert.deepEqual(r.json.framePaths, [path.join(dir, 'frame_0.png')]);
  assert.deepEqual(r.json.states.working, { framePaths: [path.join(dir, 'state_working_0.png')], fps: 12 });
  assert.deepEqual(r.json.states.sleeping, { framePaths: [path.join(dir, 'state_sleeping_0.png')], fps: 2 });
  assert.deepEqual(fs.readFileSync(path.join(dir, 'state_working_0.png')), PNG);
});

test('uploading one state keeps the idle frames and the other states', async () => {
  const dir = path.join(sb.userDataDir, 'custom-pet');
  const other = Buffer.from('waiting-frame-bytes');
  const r = await be.post('/api/save-custom-pet', {
    name: '多状态猫',
    fps: 7,
    keepIdle: true,
    keepStates: true,
    states: { waiting: { frames: [`data:image/png;base64,${other.toString('base64')}`], fps: 7 } },
  });
  assert.equal(r.status, 200);
  assert.equal(r.json.name, '多状态猫');
  assert.deepEqual(r.json.framePaths, [path.join(dir, 'frame_0.png')]);
  assert.deepEqual(Object.keys(r.json.states).sort(), ['sleeping', 'waiting', 'working']);
  assert.deepEqual(r.json.states.working, { framePaths: [path.join(dir, 'state_working_0.png')], fps: 12 });
  assert.deepEqual(r.json.states.sleeping, { framePaths: [path.join(dir, 'state_sleeping_0.png')], fps: 2 });
  assert.deepEqual(fs.readFileSync(path.join(dir, 'frame_0.png')), PNG);
  assert.deepEqual(fs.readFileSync(path.join(dir, 'state_working_0.png')), PNG);
  assert.deepEqual(fs.readFileSync(path.join(dir, 'state_waiting_0.png')), other);
  assert.deepEqual((await be.post('/api/get-pet-config')).json.config, r.json);
});

test('a new idle image keeps the state frames when asked to', async () => {
  const dir = path.join(sb.userDataDir, 'custom-pet');
  const idle = Buffer.from('new-idle-bytes');
  const r = await be.post('/api/save-custom-pet', {
    name: '新形象',
    fps: 1,
    frames: [`data:image/png;base64,${idle.toString('base64')}`],
    keepStates: true,
  });
  assert.equal(r.status, 200);
  assert.equal(r.json.name, '新形象');
  assert.equal(r.json.fps, 1);
  assert.deepEqual(fs.readFileSync(path.join(dir, 'frame_0.png')), idle);
  assert.deepEqual(Object.keys(r.json.states).sort(), ['sleeping', 'waiting', 'working']);
  assert.deepEqual(fs.readFileSync(path.join(dir, 'state_sleeping_0.png')), PNG);
});

test('an empty frame list clears just that state', async () => {
  const dir = path.join(sb.userDataDir, 'custom-pet');
  const r = await be.post('/api/save-custom-pet', {
    keepIdle: true,
    keepStates: true,
    states: { sleeping: { frames: [] } },
  });
  assert.equal(r.status, 200);
  assert.equal(r.json.name, '新形象');
  assert.deepEqual(Object.keys(r.json.states).sort(), ['waiting', 'working']);
  assert.equal(fs.existsSync(path.join(dir, 'state_sleeping_0.png')), false);
  assert.equal(fs.existsSync(path.join(dir, 'frame_0.png')), true);
});

test('without keep flags a save still replaces everything', async () => {
  const dir = path.join(sb.userDataDir, 'custom-pet');
  const r = await be.post('/api/save-custom-pet', { name: '只有 idle', frames: [dataUrl()] });
  assert.equal(r.status, 200);
  assert.equal(r.json.states, undefined);
  assert.equal(fs.existsSync(path.join(dir, 'state_working_0.png')), false);
});

test('per-action frames and transition clips can be saved without idle frames', async () => {
  const dir = path.join(sb.userDataDir, 'custom-pet');
  await be.post('/api/reset-default-pet', {});
  const r = await be.post('/api/save-custom-pet', {
    name: '只有动作',
    fps: 7,
    keepIdle: true,
    keepStates: true,
    states: {
      walk_left: { frames: [dataUrl(), dataUrl()], fps: 10 },
      'sleeping-to-idle': { frames: [dataUrl()], fps: 6 },
      'to-done': { frames: [dataUrl()] },
    },
  });
  assert.equal(r.status, 200);
  assert.equal(r.json.mode, 'custom');
  assert.equal(r.json.name, '只有动作');
  assert.deepEqual(r.json.framePaths, []);
  assert.deepEqual(Object.keys(r.json.states).sort(), ['sleeping-to-idle', 'to-done', 'walk_left']);
  assert.deepEqual(r.json.states['sleeping-to-idle'], { framePaths: [path.join(dir, 'state_sleeping-to-idle_0.png')], fps: 6 });
  assert.equal(r.json.states.walk_left.framePaths.length, 2);
  assert.deepEqual(fs.readFileSync(path.join(dir, 'state_walk_left_1.png')), PNG);
});
