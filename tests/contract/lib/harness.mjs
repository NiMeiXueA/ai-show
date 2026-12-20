// Contract-test harness: starts the cc-pet backend under test inside a throw-away sandbox
// home directory and talks to it only over HTTP / SSE.
//
// Which program is started:
//   CC_PET_TARGET_CMD  JSON array, e.g. '["cc-pet-rs/target/release/cc-pet.exe"]'
//                      default: the newer of cc-pet-rs/target/{release,debug}/cc-pet.exe
// Paths in the array are resolved relative to the repo root.
//
// Environment the backend receives (the backend MUST honour all of these):
//   USERPROFILE / HOME   sandbox home (all ~/.claude, ~/.codex, ~/.cc-switch, ~/.gemini data)
//   APPDATA / LOCALAPPDATA  sandbox AppData (pet config lives in %APPDATA%\cc-pet)
//   CC_PET_PORT            port to listen on (127.0.0.1 only)
//   CC_PET_HEADLESS=1      do not start panel-host.exe / the WPF pet / hot reload
//   CC_PET_AUTOSTART_FILE  file that replaces the HKCU Run registry value
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../..');

// Picks whichever Rust build was compiled last, so `cargo build` alone is enough to test.
function defaultTargetCommand() {
  const builds = ['release', 'debug']
    .map((profile) => path.join(REPO_ROOT, 'cc-pet-rs', 'target', profile, 'cc-pet.exe'))
    .filter((p) => fs.existsSync(p))
    .sort((a, b) => fs.statSync(b).mtimeMs - fs.statSync(a).mtimeMs);
  if (!builds.length) {
    throw new Error('cc-pet.exe not found: run `cargo build --manifest-path cc-pet-rs/Cargo.toml` first, or set CC_PET_TARGET_CMD');
  }
  return [builds[0]];
}

function targetCommand() {
  const raw = process.env.CC_PET_TARGET_CMD;
  const cmd = raw ? JSON.parse(raw) : defaultTargetCommand();
  return cmd.map((part, i) => {
    if (i === 0 && part === 'node') return process.execPath;
    const abs = path.resolve(REPO_ROOT, part);
    return fs.existsSync(abs) ? abs : part;
  });
}

export function makeSandbox(prefix = 'cc-pet-contract-') {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  const home = path.join(root, 'home');
  const appData = path.join(home, 'AppData', 'Roaming');
  const localAppData = path.join(home, 'AppData', 'Local');
  for (const d of [home, appData, localAppData]) fs.mkdirSync(d, { recursive: true });
  return {
    root,
    home,
    appData,
    localAppData,
    userDataDir: path.join(appData, 'cc-pet'),
    autostartFile: path.join(root, 'autostart.flag'),
    p: (...parts) => path.join(home, ...parts),
    cleanup() {
      try {
        fs.rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
      } catch {
        // a file may still be locked for a moment on Windows; the OS temp dir is cleaned later
      }
    },
  };
}

export function getFreePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.unref();
    srv.on('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const { port } = srv.address();
      srv.close(() => resolve(port));
    });
  });
}

function rawRequest({ port, method = 'GET', pathname, headers = {}, body }) {
  return new Promise((resolve, reject) => {
    const req = http.request(
      { host: '127.0.0.1', port, method, path: pathname, headers: { Host: `127.0.0.1:${port}`, ...headers } },
      (res) => {
        const chunks = [];
        res.on('data', (c) => chunks.push(c));
        res.on('end', () => {
          const text = Buffer.concat(chunks).toString('utf8');
          let json;
          try {
            json = text ? JSON.parse(text) : undefined;
          } catch {
            json = undefined;
          }
          resolve({ status: res.statusCode, headers: res.headers, text, json });
        });
      }
    );
    req.setTimeout(30000, () => req.destroy(new Error(`timeout: ${method} ${pathname}`)));
    req.on('error', reject);
    if (body !== undefined) req.write(body);
    req.end();
  });
}

async function waitForPort(port, proc, timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (proc.exitCode !== null) throw new Error(`backend exited early with code ${proc.exitCode}`);
    try {
      const r = await rawRequest({ port, pathname: '/pet-visibility' });
      if (r.status === 200) return;
    } catch {
      // not listening yet
    }
    await new Promise((r) => setTimeout(r, 150));
  }
  throw new Error(`backend did not listen on ${port} within ${timeoutMs} ms`);
}

/**
 * Start the backend under test.
 * @param {ReturnType<typeof makeSandbox>} sandbox
 * @param {{ env?: Record<string,string> }} [opts]
 */
export async function startBackend(sandbox, { env = {} } = {}) {
  const port = await getFreePort();
  const [cmd, ...args] = targetCommand();
  const childEnv = { ...process.env };
  // never let the developer's real config leak into the sandbox
  delete childEnv.CLAUDE_CONFIG_DIR;
  delete childEnv.CODEX_HOME;
  delete childEnv.GEMINI_CLI_HOME;
  delete childEnv.XDG_CONFIG_HOME;
  delete childEnv.OPENCODE_CONFIG;
  delete childEnv.OPENCODE_CONFIG_DIR;
  delete childEnv.OPENCODE_CONFIG_CONTENT;
  delete childEnv.CC_PET_RELAUNCH;
  // Only OS directories on PATH: the developer's real claude / codex / agy CLIs must not be
  // found (they would be spawned by quota sync, login checks and preheat detection).
  const sysRoot = process.env.SystemRoot || 'C:\\Windows';
  for (const k of Object.keys(childEnv)) if (k.toUpperCase() === 'PATH') delete childEnv[k];
  childEnv.PATH = [
    path.join(sysRoot, 'System32'),
    sysRoot,
    path.join(sysRoot, 'System32', 'Wbem'),
    path.join(sysRoot, 'System32', 'WindowsPowerShell', 'v1.0'),
  ].join(path.delimiter);
  Object.assign(childEnv, {
    USERPROFILE: sandbox.home,
    HOME: sandbox.home,
    HOMEDRIVE: path.parse(sandbox.home).root.replace(/\\$/, ''),
    HOMEPATH: sandbox.home.slice(path.parse(sandbox.home).root.length - 1),
    APPDATA: sandbox.appData,
    LOCALAPPDATA: sandbox.localAppData,
    CC_PET_PORT: String(port),
    CC_PET_HEADLESS: '1',
    CC_PET_AUTOSTART_FILE: sandbox.autostartFile,
    ...env,
  });
  const proc = spawn(cmd, args, { cwd: REPO_ROOT, env: childEnv, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
  let log = '';
  proc.stdout.on('data', (c) => (log += c));
  proc.stderr.on('data', (c) => (log += c));
  try {
    await waitForPort(port, proc, 20000);
  } catch (err) {
    proc.kill();
    throw new Error(`${err.message}\n--- backend output ---\n${log}`);
  }

  const api = {
    port,
    proc,
    get log() {
      return log;
    },
    /** GET a bridge route, e.g. get('/pet-summary?fg=codex') */
    get: (pathname, headers) => rawRequest({ port, pathname, headers }),
    /** POST JSON to /api/<name>; returns {status, json} */
    post: (pathname, obj = {}, headers = {}) =>
      rawRequest({
        port,
        method: 'POST',
        pathname,
        headers: { 'Content-Type': 'application/json', ...headers },
        body: JSON.stringify(obj),
      }),
    raw: (opts) => rawRequest({ port, ...opts }),
    /** Open the SSE stream; returns { events, waitFor(name, pred, ms), close() } */
    openEvents: () => openSse(port),
    async stop() {
      if (proc.exitCode !== null) return;
      const exited = new Promise((r) => proc.once('exit', r));
      proc.kill();
      await Promise.race([exited, new Promise((r) => setTimeout(r, 3000))]);
      if (proc.exitCode === null && proc.pid) {
        try {
          spawn('taskkill', ['/PID', String(proc.pid), '/T', '/F'], { windowsHide: true, stdio: 'ignore' });
        } catch {
          // ignore
        }
      }
    },
  };
  return api;
}

function openSse(port) {
  const events = [];
  const waiters = new Set();
  let req;
  const ready = new Promise((resolve, reject) => {
    req = http.get(
      { host: '127.0.0.1', port, path: '/api/events', headers: { Host: `127.0.0.1:${port}`, Accept: 'text/event-stream' } },
      (res) => {
        let buf = '';
        res.setEncoding('utf8');
        res.on('data', (chunk) => {
          buf += chunk;
          let idx;
          while ((idx = buf.indexOf('\n\n')) >= 0) {
            const frame = buf.slice(0, idx);
            buf = buf.slice(idx + 2);
            let name = 'message';
            let data = '';
            for (const line of frame.split('\n')) {
              if (line.startsWith('event:')) name = line.slice(6).trim();
              else if (line.startsWith('data:')) data += line.slice(5).trim();
            }
            if (!data && name === 'message') continue; // comment / keep-alive
            let parsed;
            try {
              parsed = JSON.parse(data);
            } catch {
              parsed = data;
            }
            const ev = { name, data: parsed };
            events.push(ev);
            for (const w of waiters) w(ev);
          }
        });
        resolve(res);
      }
    );
    req.on('error', reject);
  });
  return {
    events,
    ready,
    waitFor(name, pred = () => true, ms = 15000) {
      const hit = events.find((e) => e.name === name && pred(e.data));
      if (hit) return Promise.resolve(hit.data);
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
          waiters.delete(w);
          reject(new Error(`no "${name}" event within ${ms} ms`));
        }, ms);
        const w = (ev) => {
          if (ev.name === name && pred(ev.data)) {
            clearTimeout(timer);
            waiters.delete(w);
            resolve(ev.data);
          }
        };
        waiters.add(w);
      });
    },
    close() {
      try {
        req.destroy();
      } catch {
        // ignore
      }
    },
  };
}
