import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { setTimeout as wait } from 'node:timers/promises';
import { makeSandbox, REPO_ROOT, startBackend } from '../contract/lib/harness.mjs';

// Never let the contract harness fall back to Node when testing the Rust rewrite.
const target = JSON.parse(process.env.CC_PET_TARGET_CMD || '["cc-pet-rs/target/debug/cc-pet.exe"]');
assert.equal(process.platform, 'win32', 'These regression tests require Windows.');
assert.ok(Array.isArray(target) && target.length === 1 && /(?:^|[\\/])cc-pet\.exe$/i.test(target[0]));
export const exe = path.resolve(REPO_ROOT, target[0]);
assert.ok(fs.existsSync(exe), 'Build the test executable first: ' + exe);
process.env.CC_PET_TARGET_CMD = JSON.stringify([exe]);

export function write(file, content) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, content);
}

export function sandbox() {
  const s = makeSandbox('cc-pet-regression-');
  // Do not discover preheat targets or call a real CLI on the background timer.
  write(path.join(s.userDataDir, 'preheat.json'), '{"targets":{},"cachedTargets":[]}');
  fs.mkdirSync(s.p('Temp'));
  s.env = {
    CC_PET_ROOT: REPO_ROOT, TEMP: s.p('Temp'), TMP: s.p('Temp'),
    npm_config_cache: s.p('npm'), PNPM_HOME: s.p('pnpm'),
    PIP_CACHE_DIR: s.p('pip'), UV_CACHE_DIR: s.p('uv'), CONDA_PKGS_DIRS: s.p('conda'),
    YARN_CACHE_FOLDER: s.p('yarn'), GRADLE_USER_HOME: s.p('gradle'),
    NUGET_PACKAGES: s.p('nuget'), CARGO_HOME: s.p('cargo'), GOCACHE: s.p('go'),
  };
  return s;
}

// Each test owns its home, port, subscriptions and backend, including on assertion failure.
export async function pet(t, prepare = () => {}) {
  const s = sandbox();
  let be;
  const streams = [];
  t.after(async () => {
    for (const stream of streams) stream.close();
    try { await be?.stop(); } finally { s.cleanup(); }
  });
  await prepare(s);
  be = await startBackend(s, { env: s.env });
  async function events() {
    const stream = be.openEvents();
    streams.push(stream);
    await stream.ready;
    return stream;
  }
  return { s, be, events };
}

export async function eventually(read, accept, message, timeout = 5000) {
  const deadline = Date.now() + timeout;
  let last;
  do {
    last = await read();
    if (accept(last)) return last;
    await wait(60);
  } while (Date.now() < deadline);
  assert.fail(message + ' (last: ' + JSON.stringify(last)?.slice(0, 260) + ')');
}

export async function scan(app, kind, roots, minSize = 1024) {
  const stream = await app.events();
  try {
    const r = await app.be.post('/api/cleanup/scan', { kind, roots, minSize });
    assert.equal(r.json?.ok, true, r.text);
    const done = await stream.waitFor('cleanup-scan-done', e => e.scanId === r.json.scanId);
    assert.equal(done.ok, true, done.error);
    const { json } = await app.be.post('/api/cleanup/get-result', { scanId: done.scanId, limit: 500 });
    assert.equal(json.ok, true, json.error);
    assert.equal(json.kind, kind);
    return json;
  } finally {
    stream.close();
  }
}

// There is intentionally no "execute" mode. A new stream avoids reusing a previous job's event.
export async function preview(app, scanId, selections) {
  const stream = await app.events();
  try {
    const r = await app.be.post('/api/cleanup/delete', { scanId, selections, dryRun: true });
    assert.equal(r.status, 200, r.text);
    if (r.json.ok === false) {
      assert.ok(r.json.error);
      return r.json;
    }
    assert.ok(r.json.jobId);
    const result = await stream.waitFor('cleanup-delete-done', e => e.jobId === r.json.jobId);
    if (result.ok) assert.equal(result.dryRun, true);
    return result;
  } finally {
    stream.close();
  }
}
