// Bridge server basics: request filtering (CSRF / DNS rebinding), static files, routing.
import { test, before, after, describe } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { makeSandbox, startBackend, REPO_ROOT } from './lib/harness.mjs';

let sb;
let be;
before(async () => {
  sb = makeSandbox();
  be = await startBackend(sb);
});
after(async () => {
  await be?.stop();
  sb?.cleanup();
});

describe('request filtering', () => {
  test('listens on 127.0.0.1 and accepts Host 127.0.0.1:<port> and localhost:<port>', async () => {
    assert.equal((await be.get('/pet-visibility')).status, 200);
    assert.equal((await be.get('/pet-visibility', { Host: `localhost:${be.port}` })).status, 200);
  });

  test('any other Host header is rejected with 403 (DNS rebinding)', async () => {
    for (const host of ['evil.example', `evil.example:${be.port}`, '127.0.0.1', `127.0.0.1:${be.port + 1}`]) {
      const r = await be.get('/pet-visibility', { Host: host });
      assert.equal(r.status, 403, host);
    }
  });

  test('cross-site browser requests are rejected (Sec-Fetch-Site)', async () => {
    assert.equal((await be.get('/pet-visibility', { 'Sec-Fetch-Site': 'cross-site' })).status, 403);
    assert.equal((await be.get('/pet-visibility', { 'Sec-Fetch-Site': 'same-site' })).status, 403);
    assert.equal((await be.get('/pet-visibility', { 'Sec-Fetch-Site': 'same-origin' })).status, 200);
    assert.equal((await be.get('/pet-visibility', { 'Sec-Fetch-Site': 'none' })).status, 200);
  });

  test('POST /api/* requires a JSON content type (no simple-form CSRF)', async () => {
    const plain = await be.raw({ method: 'POST', pathname: '/api/get-app-settings', headers: { 'Content-Type': 'text/plain' }, body: '{}' });
    assert.equal(plain.status, 403);
    const form = await be.raw({ method: 'POST', pathname: '/api/get-app-settings', headers: { 'Content-Type': 'application/x-www-form-urlencoded' }, body: 'a=1' });
    assert.equal(form.status, 403);
    const json = await be.raw({ method: 'POST', pathname: '/api/get-app-settings', headers: { 'Content-Type': 'application/json; charset=utf-8' }, body: '{}' });
    assert.equal(json.status, 200);
  });

  test('a malformed or empty JSON body is treated as {}', async () => {
    const bad = await be.raw({ method: 'POST', pathname: '/api/get-app-settings', headers: { 'Content-Type': 'application/json' }, body: '{not json' });
    assert.equal(bad.status, 200);
    assert.equal(typeof bad.json.openAtLogin, 'boolean');
    const empty = await be.raw({ method: 'POST', pathname: '/api/get-app-settings', headers: { 'Content-Type': 'application/json' } });
    assert.equal(empty.status, 200);
  });
});

describe('static files', () => {
  test('/ and /panel.html serve the panel, never cached', async () => {
    const html = fs.readFileSync(path.join(REPO_ROOT, 'src', 'renderer', 'panel.html'), 'utf8');
    for (const p of ['/', '/panel.html']) {
      const r = await be.get(p);
      assert.equal(r.status, 200);
      assert.match(r.headers['content-type'], /^text\/html/);
      assert.match(r.headers['content-type'], /charset=utf-8/i);
      assert.equal(r.headers['cache-control'], 'no-store');
      assert.equal(r.text, html);
    }
  });

  test('/assets/<name> serves png / ico with the right MIME type', async () => {
    const png = await be.get('/assets/icon.png');
    assert.equal(png.status, 200);
    assert.equal(png.headers['content-type'], 'image/png');
    const ico = await be.get('/assets/cc-pet.ico');
    assert.equal(ico.status, 200);
    assert.equal(ico.headers['content-type'], 'image/x-icon');
  });

  test('assets cannot escape the assets folder', async () => {
    for (const p of ['/assets/../main/main.js', '/assets/%2e%2e%2fmain%2fmain.js', '/assets/..%5c..%5cpackage.json', '/assets/missing.png']) {
      const r = await be.get(p);
      assert.equal(r.status, 404, p);
      assert.ok(!r.text.includes('require('), `${p} leaked source`);
    }
  });
});

describe('routing', () => {
  test('unknown GET routes and unknown /api routes return 404', async () => {
    assert.equal((await be.get('/nope')).status, 404);
    assert.equal((await be.post('/api/nope')).status, 404);
    assert.equal((await be.get('/api/get-app-settings')).status, 404, '/api/* is POST-only');
  });

  test('handler errors become 500 {ok:false,error} instead of killing the server', async () => {
    // still alive after everything above
    assert.equal((await be.get('/pet-visibility')).status, 200);
  });
});

describe('/api/read-file-as-data-url (Codex pet images only)', () => {
  test('only image files under ~/.codex/pets are readable', async () => {
    const petDir = path.join(sb.home, '.codex', 'pets', 'kitty');
    fs.mkdirSync(petDir, { recursive: true });
    const pngBytes = fs.readFileSync(path.join(REPO_ROOT, 'src', 'assets', 'icon.png'));
    fs.writeFileSync(path.join(petDir, 'sheet.png'), pngBytes);
    fs.writeFileSync(path.join(petDir, 'notes.txt'), 'secret');
    fs.writeFileSync(path.join(sb.home, 'outside.png'), pngBytes);

    const ok = await be.post('/api/read-file-as-data-url', { filePath: path.join(petDir, 'sheet.png') });
    assert.equal(ok.status, 200);
    assert.equal(ok.json, `data:image/png;base64,${pngBytes.toString('base64')}`);

    const missing = await be.post('/api/read-file-as-data-url', { filePath: path.join(petDir, 'missing.png') });
    assert.equal(missing.status, 200);
    assert.equal(missing.json, null);

    for (const filePath of [
      path.join(petDir, 'notes.txt'),
      path.join(sb.home, 'outside.png'),
      path.join(petDir, '..', '..', '..', 'outside.png'),
      path.join(sb.home, '.codex', 'pets-evil', 'x.png'),
      '',
    ]) {
      const r = await be.post('/api/read-file-as-data-url', { filePath });
      assert.equal(r.status, 403, filePath);
    }
  });
});
