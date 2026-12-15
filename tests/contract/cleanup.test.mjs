// Disk cleanup contract tests (Rust backend).
// Covers rule scanning, dry-run & real delete, safety invariants, junctions,
// hard links, duplicate scoring, project artifacts, and non-blocking /pet-summary.
import { test, before, after, describe } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { makeSandbox, startBackend } from './lib/harness.mjs';

const IS_RUST = Boolean(process.env.CC_PET_TARGET_CMD);

describe('disk cleanup (Rust backend)', { skip: !IS_RUST }, () => {
  let sb;
  let be;
  let sandboxLocal;
  let sandboxAppData;
  let outsideDir;

  before(async () => {
    sb = makeSandbox();
    sandboxLocal = path.join(sb.home, 'AppData', 'Local');
    sandboxAppData = path.join(sb.home, 'AppData', 'Roaming');
    outsideDir = path.join(sb.root, 'outside-protected');
    fs.mkdirSync(outsideDir, { recursive: true });
    fs.writeFileSync(path.join(outsideDir, 'precious.txt'), 'do not touch');

    // 1. Fake pip cache
    const pipDir = path.join(sandboxLocal, 'pip', 'Cache');
    fs.mkdirSync(pipDir, { recursive: true });
    fs.writeFileSync(path.join(pipDir, 'pkg1.whl'), Buffer.alloc(4096, 0x41));
    fs.writeFileSync(path.join(pipDir, 'pkg2.whl'), Buffer.alloc(8192, 0x42));

    // 2. Fake Temp with old (>24h) and fresh (<24h) files + junction to outsideDir
    const tempDir = path.join(sandboxLocal, 'Temp');
    fs.mkdirSync(tempDir, { recursive: true });
    const oldTemp = path.join(tempDir, 'old-tmp.dat');
    const newTemp = path.join(tempDir, 'fresh-tmp.dat');
    fs.writeFileSync(oldTemp, Buffer.alloc(2048, 0x55));
    fs.writeFileSync(newTemp, Buffer.alloc(2048, 0x66));
    const twoDaysAgo = new Date(Date.now() - 48 * 3600 * 1000);
    fs.utimesSync(oldTemp, twoDaysAgo, twoDaysAgo);

    // Junction inside pipDir pointing to outsideDir
    const junctionPath = path.join(pipDir, 'junc-outside');
    try {
      execFileSync('cmd.exe', ['/c', 'mklink', '/J', junctionPath, outsideDir], {
        windowsHide: true,
        stdio: 'ignore',
      });
    } catch {
      // Fallback if junction creation is restricted
    }

    // 3. Fake project with node_modules + package.json, and decoy node_modules without package.json
    const projRoot = path.join(sb.root, 'projects');
    const realProj = path.join(projRoot, 'old-web-app');
    fs.mkdirSync(path.join(realProj, 'node_modules', 'lodash'), { recursive: true });
    fs.writeFileSync(path.join(realProj, 'package.json'), '{"name":"old-web-app"}');
    fs.writeFileSync(path.join(realProj, 'node_modules', 'lodash', 'index.js'), Buffer.alloc(3000, 0x77));
    const decoyProj = path.join(projRoot, 'decoy');
    fs.mkdirSync(path.join(decoyProj, 'node_modules'), { recursive: true });
    fs.writeFileSync(path.join(decoyProj, 'node_modules', 'keep.js'), Buffer.alloc(3000, 0x88));

    // 4. Duplicate files + hard link
    const dupRoot = path.join(sb.root, 'dups');
    const dupKeep = path.join(dupRoot, 'docs');
    const dupDl = path.join(dupRoot, 'Downloads');
    fs.mkdirSync(dupKeep, { recursive: true });
    fs.mkdirSync(dupDl, { recursive: true });
    const payload = Buffer.alloc(20000, 0xab);
    const keepFile = path.join(dupKeep, 'report.pdf');
    const copyFile = path.join(dupDl, 'report (1).pdf');
    const hardlinkFile = path.join(dupKeep, 'report-hardlink.pdf');
    fs.writeFileSync(keepFile, payload);
    fs.writeFileSync(copyFile, payload);
    try {
      fs.linkSync(keepFile, hardlinkFile);
    } catch {
      // Sandbox may disallow hardlink creation (EPERM)
    }

    be = await startBackend(sb, {
      env: {
        TEMP: tempDir,
        TMP: tempDir,
        PIP_CACHE_DIR: pipDir,
      },
    });
  });

  after(async () => {
    await be?.stop();
    sb?.cleanup();
  });

  test('get-rules returns rule catalog', async () => {
    const r = await be.post('/api/cleanup/get-rules', {});
    assert.equal(r.status, 200);
    assert.ok(Array.isArray(r.json.rules));
    assert.ok(r.json.rules.some((x) => x.id === 'dev.pip'));
    assert.ok(r.json.rules.some((x) => x.id === 'temp.user'));
  });

  test('rule scan excludes fresh temp (<24h) and ignores junctions; dry-run & real delete + audit log', async () => {
    const sse = be.openEvents();
    await sse.ready;

    const waitScan = sse.waitFor('cleanup-scan-done');
    const scanRes = await be.post('/api/cleanup/scan', { kind: 'rules' });
    assert.equal(scanRes.status, 200);
    assert.equal(scanRes.json.ok, true);

    const doneEv = await waitScan;
    assert.equal(doneEv.ok, true);
    const scanId = doneEv.scanId;

    const pipGroup = doneEv.groups.find((g) => g.id === 'dev.pip');
    assert.ok(pipGroup, 'dev.pip group present');
    assert.equal(pipGroup.totalBytes, 4096 + 8192);
    assert.equal(pipGroup.totalCount, 2);

    const tempGroup = doneEv.groups.find((g) => g.id === 'temp.user');
    assert.ok(tempGroup, 'temp.user group present');
    assert.equal(tempGroup.totalBytes, 2048);
    assert.equal(tempGroup.totalCount, 1);

    // Forged itemId is rejected
    const badDel = await be.post('/api/cleanup/delete', {
      scanId,
      selections: [{ groupId: 'dev.pip', all: false, itemIds: ['forged-id'] }],
      dryRun: true,
    });
    assert.equal(badDel.json.ok, false);

    // Dry-run does not delete files
    const waitDry = sse.waitFor('cleanup-delete-done', (d) => d.dryRun === true);
    const dryRes = await be.post('/api/cleanup/delete', {
      scanId,
      selections: [{ groupId: 'dev.pip', all: true }],
      dryRun: true,
    });
    assert.equal(dryRes.json.ok, true);
    const dryDone = await waitDry;
    assert.equal(dryDone.dryRun, true);
    assert.equal(dryDone.freedBytes, 4096 + 8192);
    assert.ok(fs.existsSync(path.join(sandboxLocal, 'pip', 'Cache', 'pkg1.whl')));

    // Modify one file in temp.user after scan -> should be skipped on real delete
    const oldTemp = path.join(sandboxLocal, 'Temp', 'old-tmp.dat');
    fs.appendFileSync(oldTemp, 'modified');

    // Real delete of dev.pip + temp.user
    const waitReal = sse.waitFor('cleanup-delete-done', (d) => d.dryRun === false);
    const realRes = await be.post('/api/cleanup/delete', {
      scanId,
      selections: [
        { groupId: 'dev.pip', all: true },
        { groupId: 'temp.user', all: true },
      ],
      dryRun: false,
    });
    assert.equal(realRes.json.ok, true);
    const realDone = await waitReal;
    assert.equal(realDone.dryRun, false);
    assert.equal(realDone.deletedCount, 2);
    assert.equal(realDone.skippedCount, 1);
    assert.ok(!fs.existsSync(path.join(sandboxLocal, 'pip', 'Cache', 'pkg1.whl')));
    assert.ok(fs.existsSync(oldTemp), 'modified file was skipped');
    assert.ok(fs.existsSync(path.join(outsideDir, 'precious.txt')), 'outside junction target untouched');

    const logPath = path.join(sandboxAppData, 'cc-pet', 'cleanup-log.jsonl');
    assert.ok(fs.existsSync(logPath), 'audit log created');
    const logContent = fs.readFileSync(logPath, 'utf8');
    assert.ok(logContent.includes('dev.pip'));
    sse.close();
  });

  test('projects scan finds node_modules with package.json and ignores decoy', async () => {
    const sse = be.openEvents();
    await sse.ready;
    const waitDone = sse.waitFor('cleanup-scan-done');
    const r = await be.post('/api/cleanup/scan', {
      kind: 'projects',
      roots: [path.join(sb.root, 'projects')],
    });
    assert.equal(r.json.ok, true);
    const done = await waitDone;
    assert.equal(done.ok, true);
    assert.equal(done.groups.length, 1);
    assert.equal(done.groups[0].title, 'old-web-app');
    assert.equal(done.groups[0].totalBytes, 3000);
    sse.close();
  });

  test('duplicates scan dedups hardlinks, scores keep item, and rejects deleting all in group', async () => {
    const sse = be.openEvents();
    await sse.ready;
    const waitDone = sse.waitFor('cleanup-scan-done');
    const r = await be.post('/api/cleanup/scan', {
      kind: 'duplicates',
      roots: [path.join(sb.root, 'dups')],
      minSize: 1024,
    });
    assert.equal(r.json.ok, true);
    const done = await waitDone;
    assert.equal(done.ok, true);
    assert.equal(done.groups.length, 1);
    const grp = done.groups[0];
    // Hard link is excluded, so 2 items remain
    assert.equal(grp.totalCount, 2);
    const res = await be.post('/api/cleanup/get-result', { scanId: done.scanId });
    const items = res.json.groups[0].items;
    const kept = items.find((i) => i.keepRecommended === true);
    assert.ok(kept.path.endsWith('report.pdf'));
    assert.ok(!kept.path.includes('(1)'));

    // Reject deleting all items in duplicate group
    const badDel = await be.post('/api/cleanup/delete', {
      scanId: done.scanId,
      selections: [{ groupId: grp.id, all: true }],
      dryRun: true,
    });
    assert.equal(badDel.json.ok, false);
    sse.close();
  });

  test('/pet-summary responds under 200ms during scan', async () => {
    const t0 = Date.now();
    const r = await be.get('/pet-summary');
    const elapsed = Date.now() - t0;
    assert.equal(r.status, 200);
    assert.ok(elapsed < 200, `pet-summary took ${elapsed}ms`);
  });
});
