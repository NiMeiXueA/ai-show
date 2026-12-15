import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { REPO_ROOT } from '../contract/lib/harness.mjs';
import { eventually, exe, pet, sandbox } from './support.mjs';

test('#03 static guard against terminating PowerShell by script-name substring', () => {
  // Do not run the real WPF script during this check.
  const script = fs.readFileSync(path.join(REPO_ROOT, 'src', 'pet', 'cc-pet.ps1'), 'utf8');
  const globalKill = /Get-CimInstance\s+Win32_Process[^\n]*\|\s*Where-Object\s*\{[^}]*CommandLine\s+-like\s+['"]\*cc-pet\.ps1\*['"]\s*\}\s*\|\s*ForEach-Object\s*\{\s*Stop-Process/i;
  assert.ok(!globalKill.test(script), 'The script still terminates other processes by filename substring');
});

async function launchSecond(s, port) {
  const child = spawn(exe, [], {
    cwd: s.home, windowsHide: true, timeout: 6500, stdio: ['ignore', 'pipe', 'pipe'],
    env: {
      ...s.env, SystemRoot: process.env.SystemRoot, PATH: path.join(process.env.SystemRoot, 'System32'),
      USERPROFILE: s.home, HOME: s.home, APPDATA: s.appData, LOCALAPPDATA: s.localAppData,
      CC_PET_PORT: String(port), CC_PET_HEADLESS: '1', CC_PET_AUTOSTART_FILE: s.autostartFile,
    },
  });
  let output = '';
  for (const stream of [child.stdout, child.stderr]) stream.on('data', bytes => { output += bytes; });
  const [code, signal] = await once(child, 'close');
  assert.equal(signal, null, 'Second instance timed out');
  assert.ok(Number.isInteger(code));
  return { code, output };
}

test('#12 unrelated listener on a requested port never receives toggle-panel', async t => {
  const s = sandbox();
  const requests = [];
  const server = http.createServer((req, res) => {
    requests.push(req.url);
    res.writeHead(404).end();
  });
  t.after(() => { server.close(); s.cleanup(); });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const { port } = server.address();
  const { code, output } = await launchSecond(s, port);
  assert.deepEqual({ toggled: requests.some(url => url.startsWith('/toggle-panel')), success: code === 0 },
    { toggled: false, success: false });
  assert.ok(output.includes(String(port)), 'Report the occupied port to the launching process');
});

test('#12 a genuine second instance toggles the original and exits normally', async t => {
  const { s, be, events } = await pet(t);
  const stream = await events();
  const { code, output } = await launchSecond(s, be.port);
  assert.equal(code, 0, output);
  await stream.waitFor('panel-shown', () => true, 3000);
  assert.equal((await be.get('/pet-visibility')).status, 200);
});

test('#13 graceful exit must finish while an independent SSE client remains open', async t => {
  const { be, events } = await pet(t);
  await events(); // Only test teardown closes this connection.
  assert.equal((await be.get('/quit-app')).json.ok, true);
  const code = await eventually(() => be.proc.exitCode, code => code !== null,
    'Backend still running five seconds after quit with SSE open');
  assert.equal(code, 0);
});
