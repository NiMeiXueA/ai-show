// Runs cases/pure-functions.json against the Node implementation. The Rust rewrite loads the
// same JSON in its own `cargo test` (see tests/contract/README.md).
import { test, describe } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
import { REPO_ROOT } from './lib/harness.mjs';

const require = createRequire(import.meta.url);
const reader = require(path.join(REPO_ROOT, 'src', 'main', 'ccSwitchReader.js'));
const { findPrice } = require(path.join(REPO_ROOT, 'src', 'main', 'claudeSessionLogs.js'));
const cases = JSON.parse(fs.readFileSync(new URL('./cases/pure-functions.json', import.meta.url), 'utf8'));

// local-time string (no zone) / ISO with zone / epoch ms => epoch ms
const t = (v) => (v === null || v === undefined ? v : typeof v === 'number' ? v : new Date(v).getTime());

describe('computeWindowPace', () => {
  for (const c of cases.computeWindowPace) {
    test(c.name, () => {
      const win = { ...c.in, resetsAt: t(c.in.resetsAt) };
      assert.deepEqual(reader.computeWindowPace(win, t(c.now)), c.out);
    });
  }
});

describe('formatResetBrief', () => {
  for (const c of cases.formatResetBrief) {
    test(c.name, () => {
      assert.equal(reader.formatResetBrief(t(c.resetsAt), c.usedPercent, t(c.now)), c.out);
    });
  }
});

describe('findPrice', () => {
  const pricing = new Map(cases.findPrice._pricing.map((id) => [id, { id }]));
  for (const c of cases.findPrice.cases) {
    test(String(c.model), () => {
      const hit = findPrice(pricing, c.model);
      assert.equal(hit ? hit.id : null, c.out);
    });
  }
});

describe('parseAgyUsageOutput', () => {
  for (const c of cases.parseAgyUsageOutput) {
    test(c.name, () => {
      const got = reader.parseAgyUsageOutput(c.stdout);
      if (c.out === null) {
        assert.equal(got, null);
        return;
      }
      const stripped = Object.fromEntries(
        Object.entries(got).map(([k, v]) => [k, { remaining_fraction: v.remaining_fraction, reset_time: v.reset_time }])
      );
      assert.deepEqual(stripped, c.out);
      for (const v of Object.values(got)) {
        assert.ok(v.reset_time ? Number.isInteger(v.reset_in_seconds) && v.reset_in_seconds >= 0 : v.reset_in_seconds === null);
      }
    });
  }
});
