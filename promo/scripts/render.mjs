// Deterministic frame renderer: drives the locally installed Chrome over the DevTools protocol
// (Node's built-in WebSocket, no npm packages), calls window.__seek(t) for every frame, screenshots
// it, and streams raw BGRA frames into mfenc (Windows Media Foundation H.264/AAC).
//
//   node scripts/render.mjs                                  full video -> out/cc-pet-promo.mp4
//   node scripts/render.mjs --stills 1,5.5,13 --scale 0.5    PNG stills -> out/stills/
//   options: --from s --to s --fps 60 --workers 4 --kbps 24000 --out file --no-audio
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import zlib from 'node:zlib';
import { once } from 'node:events';
import { fileURLToPath, pathToFileURL } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const argv = process.argv.slice(2);
const opt = (k, d) => {
  const i = argv.indexOf(`--${k}`);
  return i < 0 ? d : argv[i + 1];
};
const flag = (k) => argv.includes(`--${k}`);

const W = 1920, H = 1080;
const FPS = Number(opt('fps', 60));
const WORKERS = Number(opt('workers', Math.max(2, Math.min(6, os.cpus().length >> 2))));
const OUT = path.resolve(ROOT, opt('out', 'out/cc-pet-promo.mp4'));
const KBPS = Number(opt('kbps', 12000)); // MF + NVENC lands at roughly 2x this (12000 -> ~25 Mbps)
const AUDIO = flag('no-audio') ? null : path.join(ROOT, 'assets', 'music.wav');
const STILLS = opt('stills', null);
const SCALE = Number(opt('scale', 1));
const PAGE = pathToFileURL(path.join(ROOT, 'index.html')).href + '?render=1';

const CHROME = [
  'C:/Program Files/Google/Chrome/Application/chrome.exe',
  'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
].find((p) => fs.existsSync(p));

// ------------------------------------------------------------------ chrome + CDP
async function launch() {
  const profile = path.join(ROOT, '.chrome-profile');
  fs.mkdirSync(profile, { recursive: true });
  const portFile = path.join(profile, 'DevToolsActivePort');
  try { fs.unlinkSync(portFile); } catch {}
  const proc = spawn(CHROME, [
    '--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`,
    '--no-first-run', '--no-default-browser-check', '--hide-scrollbars', '--mute-audio',
    '--allow-file-access-from-files', '--force-color-profile=srgb', '--font-render-hinting=none',
    '--disable-background-timer-throttling', '--disable-renderer-backgrounding',
    '--disable-backgrounding-occluded-windows', '--disable-features=CalculateNativeWinOcclusion',
    `--window-size=${W},${H}`, 'about:blank',
  ], { stdio: 'ignore' });
  for (let i = 0; i < 200 && !fs.existsSync(portFile); i++) await new Promise((r) => setTimeout(r, 50));
  const [port, wsPath] = fs.readFileSync(portFile, 'utf8').trim().split('\n');
  const ws = new WebSocket(`ws://127.0.0.1:${port}${wsPath}`);
  await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });
  let id = 0;
  const pending = new Map();
  ws.onmessage = (ev) => {
    const m = JSON.parse(ev.data);
    if (m.id && pending.has(m.id)) {
      const { res, rej } = pending.get(m.id);
      pending.delete(m.id);
      m.error ? rej(new Error(`${m.error.message} ${m.error.data || ''}`)) : res(m.result);
    }
  };
  const send = (method, params = {}, sessionId) => new Promise((res, rej) => {
    const msg = { id: ++id, method, params };
    if (sessionId) msg.sessionId = sessionId;
    pending.set(msg.id, { res, rej });
    ws.send(JSON.stringify(msg));
  });
  return { proc, ws, send };
}

async function openPage(send) {
  // each render page gets its own window: background tabs are throttled and may never finish loading
  const { targetId } = await send('Target.createTarget', { url: 'about:blank', newWindow: true, width: W, height: H });
  const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
  const s = (m, p) => send(m, p, sessionId);
  await s('Emulation.setDeviceMetricsOverride', { width: W, height: H, deviceScaleFactor: 1, mobile: false });
  await s('Emulation.setFocusEmulationEnabled', { enabled: true });
  await s('Page.enable');
  await s('Runtime.enable');
  await s('Page.navigate', { url: PAGE });
  let ok = false;
  for (let i = 0; i < 1800 && !ok; i++) {
    const r = await s('Runtime.evaluate', { expression: 'window.__ready === true', returnByValue: true });
    ok = r.result.value === true;
    if (!ok) await new Promise((res) => setTimeout(res, 50));
  }
  const err = await s('Runtime.evaluate', { expression: 'window.__error || ""', returnByValue: true });
  if (err.result.value) throw new Error('page error: ' + err.result.value);
  if (!ok) throw new Error('page did not become ready within 90s');
  return {
    async shot(t, scale = 1) {
      const r = await s('Runtime.evaluate', { expression: `window.__seek(${t})`, awaitPromise: true, returnByValue: true });
      if (r.exceptionDetails) throw new Error(JSON.stringify(r.exceptionDetails).slice(0, 600));
      const p = { format: 'png', optimizeForSpeed: true, captureBeyondViewport: false };
      if (scale !== 1) p.clip = { x: 0, y: 0, width: W, height: H, scale };
      const { data } = await s('Page.captureScreenshot', p);
      return Buffer.from(data, 'base64');
    },
    async duration() {
      const r = await s('Runtime.evaluate', { expression: 'window.__duration', returnByValue: true });
      return r.result.value;
    },
  };
}

// ------------------------------------------------------------------ PNG -> BGRA
function decodePng(buf) {
  let pos = 8, w = 0, h = 0, ct = 0;
  const idat = [];
  while (pos < buf.length) {
    const len = buf.readUInt32BE(pos);
    const type = buf.toString('latin1', pos + 4, pos + 8);
    const d = buf.subarray(pos + 8, pos + 8 + len);
    if (type === 'IHDR') { w = d.readUInt32BE(0); h = d.readUInt32BE(4); ct = d[9]; if (d[8] !== 8) throw new Error('png bit depth'); }
    else if (type === 'IDAT') idat.push(d);
    else if (type === 'IEND') break;
    pos += 12 + len;
  }
  const bpp = ct === 6 ? 4 : ct === 2 ? 3 : 0;
  if (!bpp) throw new Error('png colour type ' + ct);
  const raw = zlib.inflateSync(Buffer.concat(idat));
  const stride = w * bpp;
  const out = Buffer.allocUnsafe(w * h * 4);
  let prev = new Uint8Array(stride), cur = new Uint8Array(stride);
  for (let y = 0; y < h; y++) {
    const base = y * (stride + 1), f = raw[base];
    for (let i = 0; i < stride; i++) {
      const x = raw[base + 1 + i];
      const a = i >= bpp ? cur[i - bpp] : 0, b = prev[i], c = i >= bpp ? prev[i - bpp] : 0;
      let v;
      switch (f) {
        case 0: v = x; break;
        case 1: v = x + a; break;
        case 2: v = x + b; break;
        case 3: v = x + ((a + b) >> 1); break;
        default: {
          const p = a + b - c, pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
          v = x + (pa <= pb && pa <= pc ? a : pb <= pc ? b : c);
        }
      }
      cur[i] = v & 255;
    }
    let o = y * w * 4;
    for (let i = 0; i < stride; i += bpp, o += 4) {
      out[o] = cur[i + 2]; out[o + 1] = cur[i + 1]; out[o + 2] = cur[i]; out[o + 3] = 255;
    }
    const t = prev; prev = cur; cur = t;
  }
  return out;
}

// ------------------------------------------------------------------ main
const { proc, ws, send } = await launch();
const cleanup = () => { try { ws.close(); } catch {} try { proc.kill(); } catch {} };
process.on('exit', cleanup);

try {
  if (STILLS) {
    const page = await openPage(send);
    const dir = path.join(ROOT, 'out', 'stills');
    fs.mkdirSync(dir, { recursive: true });
    for (const t of STILLS.split(',').map(Number)) {
      const png = await page.shot(t, SCALE);
      const f = path.join(dir, `t${t.toFixed(2).padStart(6, '0')}.png`);
      fs.writeFileSync(f, png);
      console.log(f);
    }
  } else {
    const pages = await Promise.all(Array.from({ length: WORKERS }, () => openPage(send)));
    const dur = await pages[0].duration();
    const from = Number(opt('from', 0)), to = Number(opt('to', dur));
    const f0 = Math.round(from * FPS), f1 = Math.round(to * FPS);
    const total = f1 - f0;
    fs.mkdirSync(path.dirname(OUT), { recursive: true });
    const encArgs = [OUT, W, H, FPS, KBPS].map(String);
    if (AUDIO && from === 0 && fs.existsSync(AUDIO)) encArgs.push(AUDIO);
    const enc = spawn(path.join(ROOT, 'encoder', 'target', 'release', 'mfenc.exe'), encArgs, { stdio: ['pipe', 'inherit', 'inherit'] });
    const encDone = once(enc, 'exit');
    console.log(`rendering ${total} frames (${from}s-${to}s @ ${FPS}fps) with ${WORKERS} tabs -> ${OUT}`);
    const started = Date.now();
    const ready = new Map();
    let nextWrite = f0, nextFrame = f0, wake = null;
    const worker = async (page) => {
      while (nextFrame < f1) {
        const f = nextFrame++;
        const png = await page.shot(f / FPS);
        ready.set(f, decodePng(png));
        if (wake) { const w = wake; wake = null; w(); }
        while (ready.size > WORKERS * 3) await new Promise((r) => setTimeout(r, 5));
      }
    };
    const writer = (async () => {
      while (nextWrite < f1) {
        if (!ready.has(nextWrite)) { await new Promise((r) => { wake = r; setTimeout(r, 20); }); continue; }
        const buf = ready.get(nextWrite);
        ready.delete(nextWrite);
        if (!enc.stdin.write(buf)) await once(enc.stdin, 'drain');
        nextWrite++;
        const n = nextWrite - f0;
        if (n % 120 === 0 || n === total) {
          const el = (Date.now() - started) / 1000;
          process.stdout.write(`  ${n}/${total} frames  ${(n / el).toFixed(1)} fps  eta ${((total - n) / (n / el)).toFixed(0)}s\n`);
        }
      }
      enc.stdin.end();
    })();
    await Promise.all([...pages.map(worker), writer]);
    const [code] = await encDone;
    if (code !== 0) throw new Error('mfenc exited with ' + code);
    console.log(`done in ${((Date.now() - started) / 1000).toFixed(1)}s -> ${OUT}`);
  }
} finally {
  cleanup();
  setTimeout(() => process.exit(0), 300);
}
