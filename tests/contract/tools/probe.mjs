// Debug helper: start the backend on the standard fixtures and print what it returns.
//   node tests/contract/tools/probe.mjs [range] [fg]
import { makeSandbox, startBackend } from '../lib/harness.mjs';
import { writeAllFixtures, avoidMidnight } from '../lib/fixtures.mjs';

const [range = 'today', fg = ''] = process.argv.slice(2);
await avoidMidnight();
const sb = makeSandbox();
const fx = writeAllFixtures(sb.home);
const be = await startBackend(sb);
try {
  const dash = await be.post('/api/get-dashboard-data', { range });
  console.log(JSON.stringify({ fixtureNowSec: fx.nowSec, dashboard: dash.json }, null, 2));
  const pet = await be.get(`/pet-summary${fg ? `?fg=${fg}` : ''}`);
  console.log(JSON.stringify({ petSummary: pet.json }, null, 2));
} finally {
  await be.stop();
  sb.cleanup();
}
