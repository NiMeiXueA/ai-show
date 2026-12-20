import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { setTimeout as wait } from 'node:timers/promises';
import { AGY_CONV, writeCodexRollout } from '../contract/lib/fixtures.mjs';
import { eventually, pet, write } from './support.mjs';

const time = delta => new Date(Date.now() + delta).toISOString();
const row = (type, payload, delta = 0) => JSON.stringify({ type, payload, timestamp: time(delta) }) + '\n';
const dashboard = async be => (await be.post('/api/get-dashboard-data', { range: 'all' })).json;
const summary = async (be, app = 'codex') => (await be.get('/pet-summary?fg=' + app)).json;

for (const app of ['codex', 'claude', 'agy']) {
  test(app + ' discards cached usage after replacement with the same large prefix', async t => {
    let file;
    function transcript(output) {
      const timestamp = time(-4000);
      const usage = { input_tokens: 2000, output_tokens: output };
      const event = app === 'codex' ? { type: 'token_usage_record', timestamp, payload: { usage } }
        : app === 'claude' ? { type: 'assistant', timestamp, message: { id: 'sample', model: 'claude-haiku-4-5', usage } }
        : { step_index: 3, source: 'MODEL', model: 'gemini-3-pro-high', created_at: timestamp, ...usage };
      const pad = JSON.stringify({ type: 'meta', value: 'x'.repeat(5000) }) + '\n';
      return pad + JSON.stringify(event) + '\n' + pad;
    }
    const { be, s } = await pet(t, s => {
      file = app === 'codex' ? writeCodexRollout(s.home, Date.now()).file
        : app === 'claude' ? s.p('.claude', 'projects', 'work', 'session.jsonl')
        : s.p('.gemini', 'antigravity', 'brain', AGY_CONV, '.system_generated', 'logs', 'transcript_full.jsonl');
      write(file, transcript(100));
    });
    const read = async () => (await dashboard(be)).recentLogs.map(r => r.outputTokens);
    assert.deepEqual(await read(), [100]);
    fs.renameSync(file, s.p('old-log'));
    write(file, transcript(900) + row('event_msg', { type: 'task_complete' }));
    assert.deepEqual(await read(), [900]);
  });
}

test('each token_count keeps the model in effect at that turn', async t => {
  const { be } = await pet(t, s => {
    const { file } = writeCodexRollout(s.home, Date.now());
    const usage = (output_tokens, total_tokens) => ({
      type: 'token_count', info: { last_token_usage: { input_tokens: 10, output_tokens }, total_token_usage: { total_tokens } },
    });
    write(file, row('turn_context', { model: 'first' }, -4000) + row('event_msg', usage(101, 111), -3000)
      + row('turn_context', { model: 'second' }, -2000) + row('event_msg', usage(202, 323), -1000));
  });
  const logs = (await dashboard(be)).recentLogs;
  assert.deepEqual(logs.map(r => [r.model, r.outputTokens]), [['second', 202], ['first', 101]]);
});

async function conversation(t) {
  let file;
  const { be } = await pet(t, s => {
    file = writeCodexRollout(s.home, Date.now()).file;
    fs.appendFileSync(file, row('event_msg', { type: 'task_started', turn_id: 'one' }, -3000));
  });
  const read = async () => (await summary(be)).conversations.find(c => c.appId === 'codex');
  assert.equal((await read()).isThinking, true);
  return { read, append: (type, payload, delta) => fs.appendFileSync(file, row(type, payload, delta)) };
}

test('interrupted Codex turns stop thinking and clear outstanding questions', async t => {
  const { read, append } = await conversation(t);
  append('event_msg', { type: 'turn_aborted', turn_id: 'one', reason: 'interrupted' }, -2000);
  const stopped = await read();
  assert.equal(stopped.isThinking, false);
  assert.match(stopped.thinking, /中断|取消/);
  append('event_msg', { type: 'task_started', turn_id: 'two' }, -1000);
  append('event_msg', { type: 'exec_approval_request', call_id: 'ask', command: ['echo'] }, -600);
  assert.equal((await read()).isWaitingAnswer, true);
  append('event_msg', { type: 'turn_aborted', turn_id: 'two' });
  assert.equal((await read()).isWaitingAnswer, false);
});

test('unrelated tool results do not dismiss a pending Codex question', async t => {
  const { read, append } = await conversation(t);
  append('response_item', { type: 'function_call', name: 'other_tool', call_id: 'other' }, -900);
  append('response_item', { type: 'function_call', name: 'request_user_input', call_id: 'ask',
    arguments: JSON.stringify({ questions: [{ question: 'Which one?' }] }) }, -800);
  assert.equal((await read()).isWaitingAnswer, true);
  append('response_item', { type: 'function_call_output', call_id: 'other', output: 'ok' }, -500);
  assert.equal((await read()).questionText, 'Which one?');
  append('response_item', { type: 'function_call_output', call_id: 'ask', output: 'first' });
  assert.equal((await read()).isWaitingAnswer, false);
});

test('untimed quota does not restart on unrelated appends, but a new event starts a window', async t => {
  let file, quota;
  const { be } = await pet(t, s => {
    file = writeCodexRollout(s.home, Date.now()).file;
    const rows = fs.readFileSync(file, 'utf8').trim().split('\n').map(l => JSON.parse(l));
    quota = rows.at(-1);
    delete quota.timestamp;
    delete quota.payload.rate_limits.primary.resets_at;
    quota.payload.rate_limits.primary.resets_in_seconds = 1;
    write(file, rows.map(o => JSON.stringify(o)).join('\n') + '\n');
  });
  const read = async () => (await summary(be)).quota5h;
  assert.equal((await read()).usedPercent, 42);
  await wait(1200);
  assert.equal((await read()).usedPercent, 0);
  fs.appendFileSync(file, row('event_msg', { type: 'task_complete' }));
  assert.equal((await read()).usedPercent, 0);
  fs.appendFileSync(file, JSON.stringify(quota) + '\n');
  assert.equal((await read()).usedPercent, 42);
});

test('offline Claude quota whose window already reset shows a fresh 0% window, not "expired"', async t => {
  const { be } = await pet(t, s => {
    const usage = { kind: 'claude_oauth', usedPercent: 98, summaryText: 'old',
      windows: [{ label: '5h', windowMs: 18000000, usedPercent: 98, resetsAt: Date.now() - 7200000 }] };
    write(path.join(s.userDataDir, 'claude-quota.json'), JSON.stringify({ at: Date.now() - 10800000, usage }));
  });
  const p = await eventually(() => summary(be, 'claude'), p => p.quota5h.stale || p.percent === 98, 'No quota received');
  assert.equal(p.quota5h.stale, true);
  assert.equal(p.percent, 0);
  assert.equal(p.quota5h.usedPercent, 0);
  assert.notEqual(p.quota5h.pace, 'danger');
  assert.doesNotMatch(p.primaryText + p.quota5h.resetText, /过期/);
});

test('third-party providers without quota support show waiting fallback', async t => {
  const { be } = await pet(t);
  const r = await be.post('/api/providers/add', { appType: 'claude', name: 'Test', baseUrl: 'https://example.invalid',
    apiKey: 'fixture', setAsCurrent: true });
  assert.equal(r.json.ok, true);
  assert.equal((await dashboard(be)).subscriptions[0].hasUsageScript, false);
  await summary(be, 'claude');
  await wait(300);
  assert.equal((await summary(be, 'claude')).primaryText, '5h 等待更新');
});

test('Antigravity with only weekly quota hides the five-hour row', async t => {
  const { be } = await pet(t, s => {
    write(s.p('.gemini', 'antigravity-cli', 'cc-pet-quota.json'), JSON.stringify({
      updatedAt: Date.now(), payload: { quota: { 'gemini-weekly': { remaining_fraction: 0.65, reset_in_seconds: 123456 } } },
    }));
  });
  const p = await summary(be, 'agy');
  assert.equal(p.has5h, false);
  assert.equal(p.percent, 35);
  assert.equal(p.secondaryText, '周 剩65%');
});
