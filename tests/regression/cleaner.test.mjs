import { test } from 'node:test';
import assert from 'node:assert/strict';
import path from 'node:path';
import fs from 'node:fs';
import { pet, preview, scan, write } from './support.mjs';

test('cleanup skips junction roots and rechecks the root at deletion', async t => {
  const app = await pet(t, s => {
    write(s.p('other', 'document.txt'), 'protected');
    fs.symlinkSync(s.p('other'), s.p('pip'), 'junction');
    write(s.p('uv', 'cache'), 'data');
  });
  const { groups, scanId } = await scan(app, 'rules');
  assert.equal(groups.some(g => g.id === 'dev.pip'), false);
  const { s } = app;
  fs.renameSync(s.p('uv'), s.p('moved'));
  fs.symlinkSync(s.p('moved'), s.p('uv'), 'junction');
  const result = await preview(app, scanId, [{ groupId: 'dev.uv', all: true }]);
  assert.deepEqual([result.deletedCount, result.skippedCount], [0, 1]);
});

test('overlapping roots produce one selectable entry per project file', async t => {
  const { app } = await project(t);
  const result = await scan(app, 'projects', [app.s.p('work'), app.s.p('work', 'DEMO'), app.s.p('work', 'demo')]);
  assert.equal(result.groups.length, 1);
  assert.equal(result.totalBytes, 777);
  assert.equal(result.totalCount, 2);
});

for (const change of ['directory', 'same size and mtime']) {
  test('changed duplicate selection is skipped for ' + change, async t => {
    const { app, scanId, groupId, items } = await copies(t);
    const item = items[1];
    if (change === 'directory') {
      fs.renameSync(item.path, app.s.p('moved'));
      write(path.join(item.path, 'new.txt'), 'new data');
    } else {
      const { atime, mtime } = fs.statSync(item.path);
      write(item.path, Buffer.alloc(item.size, 66));
      fs.utimesSync(item.path, atime, mtime);
    }
    const r = await preview(app, scanId, [{ groupId, itemIds: [item.id] }]);
    assert.deepEqual([r.deletedCount, r.freedBytes, r.skippedCount], [0, 0, 1]);
  });
}

for (const [tool, key, child] of [['npm', 'npm_config_cache', '_cacache'], ['pnpm', 'PNPM_HOME', 'store']]) {
  for (const exists of [false, true]) {
    test('#01 ' + tool + ' scans only its cache child (exists=' + exists + ')', async t => {
      const app = await pet(t, s => {
        const home = s.env[key];
        write(path.join(home, 'tools', 'notes.txt'), 'unrelated');
        if (exists) write(path.join(home, child, 'package.bin'), 'cache');
      });
      const result = await scan(app, 'rules');
      const group = result.groups.find(g => g.id === 'dev.' + tool);
      const expected = exists ? [path.join(app.s.env[key], child, 'package.bin')] : [];
      assert.deepEqual(group?.items.map(i => i.path) ?? [], expected);
      assert.equal(group?.totalCount ?? 0, expected.length);
      if (exists) {
        assert.equal(group.defaultChecked, tool === 'npm');
        const job = await preview(app, result.scanId, [{ groupId: group.id, all: true }]);
        assert.equal(job.freedBytes, 5);
        assert.equal(fs.readFileSync(expected[0], 'utf8'), 'cache');
      }
    });
  }
}

async function copies(t, count = 2) {
  const app = await pet(t, s => {
    const stamp = new Date(Math.floor(Date.now() / 1000) * 1000);
    for (let i = 0; i < count; i++) {
      const file = s.p('dups', i + '.txt');
      write(file, Buffer.alloc(2048, 65));
      fs.utimesSync(file, stamp, stamp);
    }
  });
  const result = await scan(app, 'duplicates', [app.s.p('dups')]);
  assert.equal(result.groups.length, 1);
  const { id: groupId, items } = result.groups[0];
  assert.equal(items.length, count);
  return { app, scanId: result.scanId, groupId, items };
}

test('#02 one selection per file must not remove the whole group', async t => {
  const { app, scanId, groupId, items } = await copies(t);
  const reply = await preview(app, scanId, items.map(i => ({ groupId, itemIds: [i.id] })));
  assert.equal(reply.ok, false, JSON.stringify(reply));
});

test('#02 selecting one of two identical files is allowed', async t => {
  const { app, scanId, groupId, items } = await copies(t);
  const reply = await preview(app, scanId, [{ groupId, itemIds: [items[1].id] }]);
  assert.deepEqual([reply.ok, reply.deletedCount, reply.freedBytes], [true, 1, 2048]);
});

for (const change of ['missing', 'modified', 'same-size-and-time']) {
  test('#02 do not discard the last unchanged copy when the keeper is ' + change, async t => {
    const { app, scanId, groupId, items } = await copies(t);
    const file = app.s.p('dups', '0.txt');
    const { atime, mtime } = fs.statSync(file);
    if (change === 'missing') fs.unlinkSync(file);
    if (change === 'modified') fs.appendFileSync(file, 'extra');
    if (change === 'same-size-and-time') {
      fs.writeFileSync(file, Buffer.alloc(2048, 66));
      fs.utimesSync(file, atime, mtime);
      assert.equal(fs.statSync(file).mtimeMs, mtime.getTime());
    }
    const other = items.find(i => i.path === app.s.p('dups', '1.txt'));
    const reply = await preview(app, scanId, [{ groupId, itemIds: [other.id] }]);
    assert.ok(reply.ok === false ||
      (reply.deletedCount === 0 && reply.freedBytes === 0 && reply.skippedCount === 1), JSON.stringify(reply));
  });
}

test('#05 51 duplicates can be paged without missing or repeated IDs', async t => {
  const { app, groupId, scanId, items } = await copies(t, 51);
  const all = [];
  for (const offset of [0, 50]) {
    const { json } = await app.be.post('/api/cleanup/get-result', { scanId, groupId, offset, limit: 50 });
    assert.equal(json.total, 51);
    assert.equal(json.items.length, offset === 0 ? 50 : 1);
    all.push(...json.items);
  }
  assert.deepEqual(all, items);
  assert.equal(new Set(all.map(i => i.id)).size, 51);
  assert.equal(all.filter(i => i.keepRecommended).length, 1);
});

async function project(t) {
  const app = await pet(t, s => {
    write(s.p('work', 'demo', 'package.json'), '{}');
    write(s.p('work', 'demo', 'node_modules', 'lib.js'), Buffer.alloc(321));
    write(s.p('work', 'demo', '.next', 'build.js'), Buffer.alloc(456));
  });
  const result = await scan(app, 'projects', [app.s.p('work')]);
  assert.equal(result.groups.length, 1);
  assert.equal(result.groups[0].totalCount, 2);
  return { app, group: result.groups[0], scanId: result.scanId };
}

test('#06 each artifact has its own ID and single-selection size', async t => {
  const { app, group, scanId } = await project(t);
  assert.equal(new Set(group.items.map(i => i.id)).size, 2);
  for (const item of group.items) {
    const job = await preview(app, scanId, [{ groupId: group.id, itemIds: [item.id] }]);
    assert.deepEqual([job.deletedCount, job.freedBytes], [1, item.size]);
  }
});

test('#06 whole-project preview covers both node_modules and .next', async t => {
  const { app, group, scanId } = await project(t);
  const job = await preview(app, scanId, [{ groupId: group.id, all: true }]);
  assert.deepEqual([job.deletedCount, job.freedBytes], [2, 777]);
});

for (const reverse of [false, true]) {
  test('#09 hardlink representative is stable (reverse creation=' + reverse + ')', async t => {
    const app = await pet(t, s => {
      const files = [s.p('dups', 'docs', 'report.pdf'), s.p('dups', 'docs', 'report-hardlink.pdf')];
      if (reverse) files.reverse();
      write(files[0], Buffer.alloc(20000, 65));
      fs.linkSync(files[0], files[1]);
      write(s.p('dups', 'Downloads', 'report (1).pdf'), Buffer.alloc(20000, 65));
    });
    const r = await scan(app, 'duplicates', [app.s.p('dups')]);
    assert.equal(r.groups.length, 1);
    assert.equal(r.groups[0].totalCount, 2);
    assert.equal(r.groups[0].reclaimableBytes, 20000);
    assert.deepEqual(r.groups[0].items.filter(i => i.keepRecommended).map(i => path.basename(i.path)), ['report.pdf']);
  });
}
