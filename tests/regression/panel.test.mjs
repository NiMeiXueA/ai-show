import { test, before, after } from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import path from 'node:path';
import fs from 'node:fs';
import os from 'node:os';
import { pet, write, sandbox } from './support.mjs';

let browser;
before(async () => {
  const require = createRequire(import.meta.url);
  const bundled = path.join(os.homedir(), '.cache', 'codex-runtimes', 'codex-primary-runtime',
    'dependencies', 'node', 'node_modules', 'playwright');
  let playwright;
  try { playwright = require('playwright'); }
  catch (error) {
    if (!fs.existsSync(bundled)) throw error;
    playwright = require(bundled);
  }
  const channel = process.env.CC_PET_BROWSER ?? 'chrome';
  browser = await playwright.chromium.launch({ headless: true, channel: channel || undefined });
});
after(async () => browser?.close());

async function panel(t, prepare) {
  const app = await pet(t, prepare);
  const base = 'http://127.0.0.1:' + app.be.port;
  const page = await browser.newPage({ viewport: { width: 880, height: 580 }, serviceWorkers: 'block' });
  page.setDefaultTimeout(4000);
  t.after(() => page.close());
  const errors = [];
  const requests = [];
  const dialogs = [];
  page.on('pageerror', err => errors.push(err.message));
  page.on('dialog', async dialog => { dialogs.push(dialog.message()); await dialog.dismiss(); });
  // All browser delete requests are intercepted, including tests that click the real confirm button.
  const mock = { reply: { ok: false, error: '扫描结果已过期，请重新扫描' } };
  await page.route('**/*', route => {
    const url = new URL(route.request().url());
    if (url.origin !== base) return route.abort();
    if (url.pathname === '/api/cleanup/delete') {
      requests.push(route.request().postDataJSON());
      return route.fulfill({ json: mock.reply });
    }
    return route.continue();
  });
  // The browser still connects to the real SSE stream. Record its lifecycle for synchronization.
  await page.addInitScript(() => {
    const Native = window.EventSource;
    window.EventSource = class extends Native {
      constructor(...args) {
        super(...args);
        window.testEvents = this;
        this.addEventListener('dashboard-updated', () => window.testDashCount = (window.testDashCount || 0) + 1);
        this.addEventListener('cleanup-scan-done', e => window.testScan = JSON.parse(e.data));
      }
    };
  });
  await page.goto(base + '/panel.html', { waitUntil: 'domcontentloaded' });
  // SSE can keep the network busy indefinitely. Wait for an open stream and rendered dashboard.
  await page.waitForFunction(() => window.testEvents?.readyState === 1 && document.querySelector('#countLogs')?.textContent === '0');
  await page.waitForLoadState('networkidle', { timeout: 900 }).catch(() => {});
  return { ...app, page, errors, requests, dialogs, mock };
}

async function cleanupPage(t, prepare, firstClick = false) {
  const ctx = await panel(t, prepare);
  const { page, errors } = ctx;
  // Opt-in only, to diagnose downstream cases before #04 is fixed. Never used by #04.
  if (!firstClick && process.env.CC_PET_DIAG_ESC === '1') {
    const patched = await page.evaluate(() => {
      if (typeof esc !== 'undefined' || typeof escapeHtml !== 'function') return false;
      window.esc = escapeHtml;
      return true;
    });
    if (patched) t.diagnostic('Diagnostic page only: supplied esc alias. Rerun without CC_PET_DIAG_ESC for acceptance.');
  }
  await page.click('[data-tab=cleanup]');
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => resolve())));
  assert.deepEqual(errors, [], 'Cleanup page errors: ' + errors.join(' | '));
  await page.locator('.cleanup-wrap').waitFor();
  return ctx;
}

test('vendor switcher applies the selected app, reports the backup and keeps keys private', async t => {
  const { page, be, s, errors } = await panel(t, s => write(s.p('.claude', 'settings.json'), '{"env":{"KEEP":"yes"}}'));
  await page.click('[data-tab=providers]');
  await page.click('#openSwitchProviderBtn');
  await page.click('#switchAddProvider');
  await page.fill('#provNameInput', 'Vendor A');
  await page.fill('#provApiKeyInput', 'fixture-private');
  await page.fill('#provBaseUrlInput', 'https://vendor.invalid/v1');
  await page.fill('#provModelInput', 'small-test');
  await page.click('#provNameInput');
  assert.equal(await page.isChecked('#provSetCurrentChk'), false);
  await page.click('#submitAddProviderBtn');
  await page.locator('#addProviderModal').waitFor({ state: 'hidden' });
  const file = s.p('.claude', 'settings.json');
  assert.deepEqual(JSON.parse(fs.readFileSync(file)), { env: { KEEP: 'yes' } });
  const listing = await be.post('/api/providers/list');
  assert.ok(!listing.text.includes('fixture-private'));
  assert.equal(listing.json.providers.length, 1);
  await page.click('#openSwitchProviderBtn');
  await page.locator('[data-switch-app="codex"]').click();
  assert.equal(await page.locator('[data-provider-choice]').count(), 0);
  await page.locator('[data-switch-app="claude"]').click();
  await page.locator('[data-provider-choice]').first().check();
  assert.match(await page.locator('#switchProviderDialog').innerText(), /vendor\.invalid/);
  await page.click('#confirmSwitchProvider');
  await page.locator('#switchProviderDialog').waitFor({ state: 'hidden' });
  await page.locator('#providerNotice').waitFor();
  assert.match(await page.locator('#providerNotice').innerText(), /Vendor A/);
  assert.match(await page.locator('#providerNotice').innerText(), /provider-backups/);
  assert.equal(JSON.parse(fs.readFileSync(file)).env.ANTHROPIC_AUTH_TOKEN, 'fixture-private');
  assert.ok(!fs.existsSync(s.p('.codex', 'config.toml')));
  assert.ok(!fs.existsSync(s.p('.cc-switch')));
  assert.deepEqual(errors, []);
});

test('#04 open cleanup and all three modes without script errors', async t => {
  const { page, errors } = await cleanupPage(t, undefined, true);
  for (const mode of ['projects', 'duplicates', 'rules']) {
    await page.click('[data-cleanup-mode=' + mode + ']');
    await page.locator('[data-cleanup-mode=' + mode + '].active').waitFor();
  }
  assert.deepEqual(errors, []);
});

async function confirm(ctx) {
  await ctx.page.click('#cleanupExecuteBtn');
  const response = ctx.page.waitForResponse(r => new URL(r.url()).pathname === '/api/cleanup/delete');
  await ctx.page.click('#execCleanupConfirmBtn');
  await (await response).finished();
  assert.equal(ctx.requests.length, 1);
}

async function duplicateScan(ctx) {
  const { page, s } = ctx;
  await page.click('[data-cleanup-mode=duplicates]');
  await page.fill('#cleanupDupRootsInput', s.p('duplicates'));
  await page.click('#saveDupRootsBtn');
  await page.waitForFunction(() => window.testScan?.kind === 'duplicates');
  const result = await page.evaluate(() => window.testScan);
  assert.equal(result.ok, true, result.error);
  assert.equal(result.groups.length, 1);
  return result;
}

for (const n of [2, 51]) {
  test('#05 ' + n + ' copies: show details and select every copy except the chosen keeper', async t => {
    const ctx = await cleanupPage(t, s => {
      const content = Buffer.alloc(1024 * 1024, 42);
      for (let i = 0; i < n; i++) write(s.p('duplicates', i + '.txt'), content);
    });
    const { page, be } = ctx;
    const scan = await duplicateScan(ctx);
    const { json } = await be.post('/api/cleanup/get-result', { scanId: scan.scanId, groupId: scan.groups[0].id, limit: 500 });
    assert.equal(json.items.length, n);
    const expand = page.locator('[data-cleanup-expand]');
    await page.waitForFunction(() => document.querySelector('[data-cleanup-expand], [data-dup-keep]'))
      .catch(() => assert.fail('No detail or keep controls for ' + n + ' matching files'));
    if (await expand.count() && !(await page.locator('[data-dup-keep]').count())) await expand.first().click();
    const keep = page.locator('[data-dup-keep]:not(:checked)').last();
    await keep.waitFor();
    const keepId = await keep.inputValue();
    await keep.scrollIntoViewIfNeeded();
    const detailsTop = () => page.locator('.cleanup-items').evaluate(el => el.scrollTop);
    const before = await detailsTop();
    if (n === 51) assert.ok(before > 0);
    await keep.check();
    assert.equal(await detailsTop(), before);
    await confirm(ctx);
    const selection = ctx.requests[0].selections;
    assert.equal(selection.length, 1);
    assert.equal(selection[0].groupId, scan.groups[0].id);
    assert.ok(!selection[0].all);
    assert.deepEqual([...selection[0].itemIds].sort(), json.items.map(i => i.id).filter(id => id !== keepId).sort());
  });
}

async function projectPage(t) {
  const ctx = await cleanupPage(t, s => {
    write(s.p('projects', 'demo', 'package.json'), '{}');
    write(s.p('projects', 'demo', 'node_modules', 'a.js'), 'dependency');
    write(s.p('projects', 'demo', 'node_modules', 'b.js'), 'another dependency');
    write(s.p('duplicates', 'a.txt'), Buffer.alloc(1024 * 1024, 1));
    write(s.p('duplicates', 'b.txt'), Buffer.alloc(1024 * 1024, 1));
  });
  await ctx.page.click('[data-cleanup-mode=projects]');
  await ctx.page.fill('#cleanupProjectRootsInput', ctx.s.p('projects'));
  await ctx.page.click('#saveProjectRootsBtn');
  await ctx.page.locator('[data-cleanup-group]').first().check();
  await ctx.page.locator('#cleanupExecuteBtn:enabled').waitFor();
  return ctx;
}

test('cleanup lists and expanded details use the panel scrollbar style', async t => {
  const { page } = await projectPage(t);
  await page.locator('[data-cleanup-expand]').first().click();
  // The loading placeholder is replaced once the detail request finishes.
  await page.locator('[data-cleanup-item]').first().waitFor();
  // Compare the resting style: the hover state follows wherever the click left the mouse.
  await page.mouse.move(0, 0);
  const styles = await page.evaluate(() => {
    const bars = ['.main-body', '.cleanup-list', '.cleanup-items'].map(s => document.querySelector(s));
    return bars.map(el => {
      const bar = getComputedStyle(el, '::-webkit-scrollbar');
      const thumb = getComputedStyle(el, '::-webkit-scrollbar-thumb');
      return [bar.width, bar.height, thumb.backgroundColor, thumb.borderRadius];
    });
  });
  assert.deepEqual(styles[1], styles[0]);
  assert.deepEqual(styles[2], styles[0]);
});

test('cleanup preserves both scroll positions when selecting groups and files', async t => {
  const { page, s, errors } = await cleanupPage(t, s => {
    for (let i = 0; i < 14; i++) {
      const dir = s.p('projects', i === 7 ? 'scroll-demo' : 'app-' + i);
      write(path.join(dir, 'package.json'), '{}');
      for (let j = 0; j < (i === 7 ? 32 : 1); j++) {
        write(path.join(dir, 'node_modules', j + '.js'), Buffer.alloc(i < 7 ? 64 : 1));
      }
    }
  });
  await page.click('[data-cleanup-mode=projects]');
  await page.fill('#cleanupProjectRootsInput', s.p('projects'));
  await page.click('#saveProjectRootsBtn');
  const card = page.locator('.cleanup-card').filter({ hasText: 'scroll-demo' });
  const group = card.locator('[data-cleanup-group]');
  const button = page.locator('#cleanupExecuteBtn');
  const offsets = () => card.evaluate(el => [el.parentElement.scrollTop, el.querySelector('.cleanup-items')?.scrollTop]);
  await group.evaluate(el => el.scrollIntoView({ block: 'center' }));
  const before = await offsets();
  assert.ok(before[0] > 0);
  await group.check();
  assert.deepEqual(await offsets(), before);
  assert.ok(await button.isEnabled());
  await group.uncheck();
  assert.deepEqual(await offsets(), before);
  assert.ok(await button.isDisabled());
  await group.check();
  await card.locator('[data-cleanup-expand]').click();
  const item = card.locator('[data-cleanup-item]').nth(20);
  await item.waitFor();
  assert.equal((await offsets())[0], before[0]);
  await item.evaluate(el => el.scrollIntoView({ block: 'center' }));
  const expanded = await offsets();
  assert.ok(expanded.every(n => n > 0));
  await item.uncheck();
  assert.deepEqual(await offsets(), expanded);
  assert.equal(await page.locator('.cleanup-footer b').textContent(), '31 B');
  await item.check();
  assert.deepEqual(await offsets(), expanded);
  assert.equal(await page.locator('.cleanup-footer b').textContent(), '32 B');
  assert.deepEqual(errors, []);
});

test('new duplicate scan uses its own keeper even when the group ID repeats', async t => {
  const ctx = await cleanupPage(t, s => {
    for (const dir of ['duplicates', 'second']) {
      for (const name of ['report.pdf', 'report (1).pdf']) write(s.p(dir, name), Buffer.alloc(1048576, dir.length));
    }
  });
  const { page, be, s } = ctx;
  const first = await duplicateScan(ctx);
  await page.locator('[data-cleanup-expand]').first().click();
  await page.locator('[data-dup-keep]:not(:checked)').first().check();
  await page.fill('#cleanupDupRootsInput', s.p('second'));
  await page.click('#saveDupRootsBtn');
  await page.waitForFunction(id => window.testScan.scanId !== id, first.scanId);
  await page.locator('#cleanupExecuteBtn:enabled').waitFor();
  const second = await page.evaluate(() => window.testScan);
  const { json } = await be.post('/api/cleanup/get-result', { scanId: second.scanId, groupId: second.groups[0].id });
  await confirm(ctx);
  assert.deepEqual(ctx.requests[0].selections[0].itemIds, json.items.filter(i => !i.keepRecommended).map(i => i.id));
});

test('rescan accepts a completion event before its HTTP response', async t => {
  const { page } = await projectPage(t);
  await page.route('**/api/cleanup/scan', async route => {
    const response = await route.fetch();
    const { scanId } = await response.json();
    await page.waitForFunction(id => window.testScan?.scanId === id, scanId);
    await route.fulfill({ response });
  });
  await page.click('#cleanupRescanBtn');
  await page.locator('#cleanupRescanBtn').waitFor();
  await page.locator('[data-cleanup-group]').first().check();
  await page.locator('#cleanupExecuteBtn:enabled').waitFor();
});

test('#05 excluding a project file cannot be submitted as an all-files selection', async t => {
  const ctx = await projectPage(t);
  const page = ctx.page;
  await page.locator('[data-cleanup-expand]').first().click();
  await page.locator('[data-cleanup-item]').first().uncheck();
  const included = await page.locator('[data-cleanup-item]:checked').getAttribute('data-cleanup-item');
  assert.ok(included);
  await confirm(ctx);
  const selected = ctx.requests[0].selections;
  assert.equal(selected.length, 1);
  assert.ok(!selected[0].all);
  assert.deepEqual(selected[0].itemIds, [included]);
});

test('#07 after switching scans an expired project selection cannot still be submitted', async t => {
  const ctx = await projectPage(t);
  const oldId = await ctx.page.evaluate(() => window.testScan.scanId);
  await duplicateScan(ctx);
  await ctx.page.click('[data-cleanup-mode=projects]');
  const { json } = await ctx.be.post('/api/cleanup/get-result', { scanId: oldId });
  // Either keep the snapshot valid server-side or invalidate it in the page.
  if (!json.ok) assert.equal(await ctx.page.locator('#cleanupExecuteBtn:enabled').count(), 0);
  else assert.equal(json.kind, 'projects');
});

test('#07 HTTP 200 with ok:false ends busy state and explains failure', async t => {
  const ctx = await projectPage(t);
  await confirm(ctx);
  await ctx.page.waitForFunction(() => !document.body.innerText.includes('正在清理'))
    .catch(() => assert.fail('UI stuck waiting for an event from a rejected job'));
  const text = (await ctx.page.locator('body').innerText()) + ctx.dialogs.join('');
  assert.match(text, /过期|重新扫描|重扫/);
});

test('#08 background dashboard refresh preserves unsaved project path', async t => {
  const { page, be } = await cleanupPage(t);
  await page.click('[data-cleanup-mode=projects]');
  const input = page.locator('#cleanupProjectRootsInput');
  await input.fill('unsaved-edit');
  const old = await page.evaluate(() => window.testDashCount || 0);
  await be.post('/api/get-dashboard-data', { range: 'today' });
  await page.waitForFunction(n => window.testDashCount > n, old);
  assert.equal(await input.inputValue(), 'unsaved-edit');
});

test('#08 deletion summary and skipped reasons survive automatic rescan', async t => {
  const ctx = await projectPage(t);
  ctx.mock.reply = { ok: true, jobId: 'fixture-job' };
  await confirm(ctx);
  await ctx.page.evaluate(() => {
    const data = { ok: true, dryRun: false, jobId: 'fixture-job', deletedCount: 0, freedBytes: 0,
      skippedCount: 1, skipped: [{ path: 'a.js', reason: 'fixture-busy' }] };
    window.testEvents.dispatchEvent(new MessageEvent('cleanup-delete-done', { data: JSON.stringify(data) }));
  });
  await ctx.page.locator('#toggleSkippedBtn').waitFor()
    .catch(() => assert.fail('Completed job disappeared during refresh'));
  await ctx.page.click('#toggleSkippedBtn');
  await ctx.page.getByText('fixture-busy').waitFor();
});

async function applyAtlas(t, cellSize) {
  const { page, be } = await panel(t);
  // Deterministic high-entropy pixel data exercises the real canvas slicing and PNG encoding.
  const dataUrl = await page.evaluate(side => {
    const c = document.createElement('canvas');
    c.width = side * 8;
    c.height = side * 9;
    const ctx = c.getContext('2d');
    const strip = ctx.createImageData(c.width, side);
    let seed = 42;
    for (let i = 0; i < strip.data.length; i += 4) {
      seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
      strip.data[i] = seed >>> 24;
      strip.data[i + 1] = (seed >>> 16) & 255;
      strip.data[i + 2] = (seed >>> 8) & 255;
      strip.data[i + 3] = 255;
    }
    ctx.putImageData(strip, 0, 0);
    return c.toDataURL('image/png');
  }, cellSize);
  if (cellSize === 288) assert.ok(dataUrl.length > 2 * 1024 * 1024);
  await page.route('**/api/pick-pet-image', route => route.fulfill({ json: { dataUrl, fileName: 'sample.png', canceled: false } }));
  await page.click('#customPetBtn');
  await page.check('#isSpritesheetChk');
  await page.click('#pickImageBtn');
  await page.waitForFunction(() => {
    const status = document.querySelector('#petApplyStatus').textContent;
    return status && !status.includes('处理中');
  });
  const status = await page.textContent('#petApplyStatus');
  const { json } = await be.post('/api/get-pet-config');
  return { config: json.config, status };
}

test('#19 normal atlas still saves all eight frames', async t => {
  const { config, status } = await applyAtlas(t, 64);
  assert.equal(config.mode, 'custom', status);
  assert.equal(config.framePaths.length, 8);
  assert.match(status, /已应用/);
});

test('#19 large 8-frame atlas can be applied or gets an actionable size message', async t => {
  const { config, status } = await applyAtlas(t, 288);
  if (config.mode === 'custom') {
    assert.equal(config.framePaths.length, 8);
    assert.match(status, /已应用/);
  } else {
    assert.match(status, /缩小|压缩|降低分辨率|不超过|最大.{0,12}(MB|MiB|像素)/i, status);
  }
});

test('custom range calendar supports single-day click and start-to-end range selection', async t => {
  const { page, errors } = await panel(t);
  await page.click('#rangeSelect');
  await page.click('#rangeMenu [data-range="custom"]');
  await page.locator('#rangeCalendar.open').waitFor();

  const now = new Date();
  const ym = `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, '0')}`;
  const d1 = `${ym}-10`;
  const d2 = `${ym}-15`;

  await page.click(`#calGrid [data-date="${d1}"]`);
  assert.equal(await page.getAttribute('#rangeSelect', 'data-value'), `custom:${d1}:${d1}`);
  assert.equal(await page.textContent('#rangeLabel'), `${String(now.getMonth() + 1).padStart(2, '0')}-10`);

  await page.click(`#calGrid [data-date="${d2}"]`);
  assert.equal(await page.getAttribute('#rangeSelect', 'data-value'), `custom:${d1}:${d2}`);
  assert.equal(
    await page.textContent('#rangeLabel'),
    `${String(now.getMonth() + 1).padStart(2, '0')}-10 ~ ${String(now.getMonth() + 1).padStart(2, '0')}-15`
  );

  await page.click('#calDoneBtn');
  await page.locator('#rangeCalendar.open').waitFor({ state: 'hidden' });
  assert.deepEqual(errors, []);
});
