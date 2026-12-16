// CC Pet promo — every visual is a pure function of time t, so frames render deterministically.
(() => {
'use strict';
const DUR = 65;
const W = 1920, H = 1080;
const RENDER = location.search.includes('render=1');
const $ = (id) => document.getElementById(id);
const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x));
const lerp = (a, b, t) => a + (b - a) * t;
const E = {
  lin: (t) => t,
  oc: (t) => 1 - Math.pow(1 - t, 3),
  ic: (t) => t * t * t,
  ioc: (t) => (t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2),
  oe: (t) => (t >= 1 ? 1 : 1 - Math.pow(2, -10 * t)),
  ie: (t) => (t <= 0 ? 0 : Math.pow(2, 10 * t - 10)),
  ioe: (t) => (t <= 0 ? 0 : t >= 1 ? 1 : t < 0.5 ? Math.pow(2, 20 * t - 10) / 2 : (2 - Math.pow(2, -20 * t + 10)) / 2),
  ob: (t) => { const c1 = 1.70158, c3 = c1 + 1; return 1 + c3 * Math.pow(t - 1, 3) + c1 * Math.pow(t - 1, 2); },
  oq: (t) => 1 - Math.pow(1 - t, 5),
};
const P = (t, a, b, e = E.oc) => e(clamp((t - a) / (b - a)));
function rng(seed) {
  return () => {
    seed = (seed + 0x6d2b79f5) | 0;
    let x = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    x = (x + Math.imul(x ^ (x >>> 7), 61 | x)) ^ x;
    return ((x ^ (x >>> 14)) >>> 0) / 4294967296;
  };
}
const css = (el, o, tf, blur) => {
  el.style.opacity = o.toFixed(4);
  if (tf !== undefined) el.style.transform = tf;
  if (blur !== undefined) el.style.filter = blur > 0.05 ? `blur(${blur.toFixed(2)}px)` : 'none';
};
// fade-up with blur; optional exit
function rise(el, t, tin, tout = null, o = {}) {
  const { y = 36, blur = 10, din = 0.8, dout = 0.45, s0 = 1, x = 0 } = o;
  const k = P(t, tin, tin + din, E.oe);
  const q = tout == null ? 0 : P(t, tout, tout + dout, E.ic);
  const sc = lerp(s0, 1, k);
  css(el, k * (1 - q), `translate(${x * (1 - k)}px, ${(1 - k) * y - q * y * 0.6}px) scale(${sc})`, (1 - k) * blur + q * blur);
}
// split text into per-character spans (keeps <br> and nested elements)
function split(el) {
  const out = [];
  const walk = (node, into) => {
    for (const ch of [...node.childNodes]) {
      if (ch.nodeType === 3) {
        for (const c of ch.textContent) {
          const s = document.createElement('span');
          s.className = 'ch';
          s.textContent = c;
          into.appendChild(s);
          out.push(s);
        }
      } else if (ch.nodeName === 'BR') into.appendChild(ch.cloneNode());
      else {
        const c = ch.cloneNode(false);
        into.appendChild(c);
        walk(ch, c);
      }
    }
  };
  const frag = document.createElement('div');
  walk(el, frag);
  el.innerHTML = '';
  while (frag.firstChild) el.appendChild(frag.firstChild);
  el._chars = out;
  return el;
}
function chars(el, t, t0, tout = null, o = {}) {
  const { st = 0.035, d = 0.75, y = 44, blur = 12, ost = 0.012, od = 0.4 } = o;
  el.style.opacity = 1;
  el._chars.forEach((c, i) => {
    const k = P(t, t0 + i * st, t0 + i * st + d, E.oe);
    const q = tout == null ? 0 : P(t, tout + i * ost, tout + i * ost + od, E.ic);
    css(c, k * (1 - q), `translateY(${((1 - k) * y - q * 24).toFixed(2)}px)`, (1 - k) * blur + q * 10);
  });
}
const sweep = (el, t, a, b) => { el.style.backgroundPosition = `${lerp(120, -20, P(t, a, b, E.ioc))}% 0, 0 0`; };

// ------------------------------------------------------------------ pets
const MAN = window.PET_MANIFEST;
const IMGS = {};
const PET_W = MAN.canvas[0], PET_H = MAN.canvas[1], PET_R = PET_H / PET_W;
async function loadPets() {
  const jobs = [];
  for (const [k, a] of Object.entries(MAN.actions)) {
    IMGS[k] = [];
    for (let i = 0; i < a.n; i++) {
      const img = new Image();
      img.src = `assets/pet/${k}/${String(i).padStart(2, '0')}.png`;
      IMGS[k].push(img);
      jobs.push(img.decode());
    }
  }
  await Promise.all(jobs);
}
function frameOf(action, lt) {
  const a = MAN.actions[action];
  const i = Math.max(0, Math.floor(lt * a.fps + 1e-6)) % a.n;
  return IMGS[action][i];
}
class Pet {
  constructor(parent, { res = 1, refl = false } = {}) {
    this.el = document.createElement('div');
    this.el.className = 'pet';
    this.cv = document.createElement('canvas');
    this.cv.width = Math.round(PET_W * res);
    this.cv.height = Math.round(PET_H * res);
    this.ctx = this.cv.getContext('2d');
    this.ctx.imageSmoothingQuality = 'high';
    this.el.appendChild(this.cv);
    parent.appendChild(this.el);
    if (refl) {
      this.rf = document.createElement('div');
      this.rf.className = 'pet-refl';
      this.rcv = document.createElement('canvas');
      this.rcv.width = this.cv.width; this.rcv.height = this.cv.height;
      this.rcv.style.width = '100%'; this.rcv.style.height = '100%';
      this.rf.appendChild(this.rcv);
      parent.insertBefore(this.rf, this.el);
    }
    this.last = null;
  }
  draw(action, lt) {
    const img = frameOf(action, lt);
    if (img === this.last) return;
    this.last = img;
    this.ctx.clearRect(0, 0, this.cv.width, this.cv.height);
    this.ctx.drawImage(img, 0, 0, this.cv.width, this.cv.height);
    if (this.rcv) {
      const c = this.rcv.getContext('2d');
      c.setTransform(1, 0, 0, 1, 0, 0);
      c.clearRect(0, 0, this.rcv.width, this.rcv.height);
      c.setTransform(1, 0, 0, -1, 0, this.rcv.height); // mirrored: feet on the top edge
      c.drawImage(img, 0, 0, this.rcv.width, this.rcv.height);
    }
  }
  // place by bottom-centre (feet); breathe adds a gentle idle life on top of the sprite frames
  place(t, cx, feet, w, { o = 1, s = 1, blur = 0, rot = 0, breathe = true, dy = 0, reflO = 0 } = {}) {
    const h = w * PET_R;
    const b = breathe ? Math.sin(t * 2 * Math.PI / 2.6) : 0;
    const sy = s * (1 + 0.012 * b), sx = s * (1 - 0.006 * b);
    const el = this.el.style;
    el.display = o > 0.002 ? '' : 'none';
    el.left = `${cx - w / 2}px`; el.top = `${feet - h}px`; el.width = `${w}px`; el.height = `${h}px`;
    el.opacity = o.toFixed(4);
    el.transform = `translateY(${dy - 3 * b}px) rotate(${rot}deg) scale(${sx}, ${sy})`;
    el.filter = blur > 0.05 ? `blur(${blur.toFixed(2)}px)` : 'none';
    if (this.rf) {
      const r = this.rf.style;
      r.display = reflO > 0.002 ? '' : 'none';
      r.left = `${cx - w / 2}px`; r.top = `${feet + 2}px`; r.width = `${w}px`; r.height = `${h}px`;
      r.opacity = (reflO * o).toFixed(4);
      r.transform = `translateY(${dy * -0.4}px) scale(${s})`;
    }
  }
  hide() { this.el.style.display = 'none'; if (this.rf) this.rf.style.display = 'none'; }
}

// ------------------------------------------------------------------ build DOM
const petsLayer = $('pets');
let petA, petS6, petS7, petS8, petS9;
const STATES = [
  { t: 13.0, a: 'work_reading', zh: '阅读代码', en: 'READING', c: '#6fd3e0', step: '阅读' },
  { t: 14.25, a: 'work_typing', zh: '编写代码', en: 'WRITING', c: '#9db3ff', step: '编写' },
  { t: 15.5, a: 'work_running', zh: '运行命令', en: 'RUNNING', c: '#7fe0b0', step: '运行' },
  { t: 16.75, a: 'work_pondering', zh: '深度思考', en: 'THINKING', c: '#b895ff', step: '思考' },
  { t: 18.0, a: 'work_delegating', zh: '分派子任务', en: 'DELEGATING', c: '#ffb38a', step: '分派' },
  { t: 19.25, a: 'waiting', zh: '等你确认', en: 'WAITING', c: '#f7bd52', step: '等你' },
  { t: 20.75, a: 'done', zh: '任务完成', en: 'DONE', c: '#4ae3a2', step: '完成' },
];
const LINES = [
  { t: 12.7, h: '<span class="g">❯</span> 把支付模块重构成可测试的结构' },
  { t: 12.7, h: ' ' },
  { t: 13.0, h: '<span class="d">●</span> Read(<span class="dim">src/payment/</span>service.ts)' },
  { t: 13.3, h: '  <span class="dim">⎿  已读取 312 行</span>' },
  { t: 14.25, h: '<span class="d">●</span> Update(<span class="dim">src/payment/</span>service.ts)' },
  { t: 14.45, h: '  <span class="dim">⎿</span>  <span class="g">+42</span>  <span class="r">−17</span>' },
  { t: 14.6, cls: 'add', h: '+ export async function charge(order: Order) {' },
  { t: 14.75, cls: 'del', h: '- function charge(o) {' },
  { t: 15.5, h: '<span class="d">●</span> Bash(npm test)' },
  { t: 15.85, h: '  <span class="dim">⎿</span>  <span class="g">✓ 128 passed</span> <span class="dim">· 2.41s</span>' },
  { t: 16.75, h: '<span class="v">✻ Thinking…</span>  <span class="dim">权衡重试与幂等策略</span>' },
  { t: 18.0, h: '<span class="d">●</span> Task(并行审查 3 个模块)' },
  { t: 18.3, h: '  <span class="dim">⎿  3 个子代理运行中 ···</span>' },
  { t: 19.25, cls: 'ask', h: '<div class="q">允许执行  git push origin main ？</div><div class="opt"><b>❯ 1. 是</b>　　2. 否，先别推</div>' },
  { t: 20.75, h: '<span class="g">✔ 完成</span>  <span class="dim">用时 4 分 12 秒 · 128 项测试全部通过</span>' },
];
const MODELS = [
  ['claude-opus-5-5', '#9db3ff', 512, 18.4, '1.08'],
  ['claude-sonnet-5-5', '#9db3ff', 438, 11.2, '0.92'],
  ['gpt-5-codex', '#6fd3e0', 241, 6.9, '1.46'],
  ['gemini-3-pro', '#b895ff', 93, 2.1, '1.87'],
];
const HOURS = [3, 2, 1, 1, 0.5, 1, 2, 5, 11, 19, 25, 24, 15, 17, 24, 28, 26, 21, 13, 15, 21, 18, 10, 5];
const GAUGES = [
  { x: 470, name: 'Claude Code', d: '5 小时窗口 · 1 时 24 分后重置', v: 38, c: ['#ffd27a', '#f7a552'], pace: '节奏偏快', pc: '#f7bd52' },
  { x: 880, name: 'Codex', d: '本周额度 · 3 天后重置', v: 71, c: ['#8ff0c4', '#3fcf95'], pace: '节奏从容', pc: '#4ae3a2' },
  { x: 1290, name: 'Antigravity', d: '模型配额 · 4 时 10 分后重置', v: 9, c: ['#ff9d8a', '#ff5f6d'], pace: '即将用尽', pc: '#ff7474' },
];
const CLEAN = [
  { n: '项目构建产物', s: 'node_modules · target · .venv', v: 18.7, c: '#f7bd52', ic: '<path d="M4 7l8-4 8 4v10l-8 4-8-4z"/><path d="M4 7l8 4 8-4M12 11v10"/>' },
  { n: '开发工具缓存', s: 'pip · npm · cargo · gradle', v: 14.9, c: '#4ae3a2', ic: '<path d="M14.7 6.3a4 4 0 0 0-5.4 5.4L3 18l3 3 6.3-6.3a4 4 0 0 0 5.4-5.4l-2.6 2.6-2.4-.6-.6-2.4z"/>' },
  { n: '浏览器缓存', s: 'Chrome · Edge', v: 5.3, c: '#4ae3a2', ic: '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c3 3.5 3 14.5 0 18M12 3c-3 3.5-3 14.5 0 18"/>' },
  { n: '系统临时文件', s: 'Temp · 崩溃转储 · 缩略图缓存', v: 4.1, c: '#4ae3a2', ic: '<circle cx="12" cy="13" r="8"/><path d="M12 9v4l3 2M9 2h6"/>' },
  { n: '重复文件', s: '大小 → 头部哈希 → 全文件哈希', v: 3.2, c: '#9db3ff', ic: '<rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2"/>' },
];
const THEMES = ['157,179,255', '196,160,255', '124,196,255', '110,231,200', '240,184,128', '245,163,199', '200,210,230'];
const MONT = [
  { w: '双击摸头', en: 'Double-click to pet', a: 'petted', c: THEMES[0] },
  { w: '拖来拖去', en: 'Drag it anywhere', a: 'drag', c: THEMES[1] },
  { w: '趴在窗口上', en: 'Perches on your windows', a: 'perch', c: THEMES[2] },
  { w: '全屏勿扰', en: 'Quiet in fullscreen', a: 'quiet', c: THEMES[3] },
  { w: '没事就睡觉', en: 'Naps when you are away', a: 'sleeping', c: THEMES[4] },
  { w: '7 套面板主题', en: 'Seven panel themes', a: 'idle', c: THEMES[5] },
  { w: 'Rust 内核', en: 'Rebuilt in Rust', a: 'focus', c: THEMES[6] },
  { w: '开机常驻', en: 'Always by your side', a: 'walk_right', c: THEMES[0] },
];
const M0 = 52.5, MB = 0.625;

let termLines = [], tiles = [], barEls = [], rowEls = [], gaugeEls = [], cleanEls = [], mwords = [], swatches = [], progs = [], steps = [], pills = [], pulses = [];
let bubbleS3, bubbleS6, grainTiles = [], codeRain = [], bokeh = [], confettiBursts = [];

function build() {
  // pets
  petA = new Pet(petsLayer, { refl: true });
  petS6 = new Pet(petsLayer, { res: 0.8 });
  petS7 = new Pet(petsLayer, { res: 0.6 });
  petS8 = new Pet(petsLayer);
  petS9 = new Pet(petsLayer);
  bubbleS3 = document.createElement('div'); bubbleS3.className = 'bubble'; bubbleS3.textContent = '要你拍板啦！'; petsLayer.appendChild(bubbleS3);
  bubbleS6 = document.createElement('div'); bubbleS6.className = 'bubble'; bubbleS6.textContent = '额度快见底啦！';
  bubbleS6.style.borderColor = 'rgba(255,116,116,.8)'; bubbleS6.style.boxShadow = '0 18px 50px rgba(0,0,0,.45), 0 0 40px rgba(255,116,116,.28)';
  petsLayer.appendChild(bubbleS6);

  // S1/S2 split text
  split($('s1a')); split($('s1b')); split($('s2sub')); split($('s9tag'));

  // S3 terminal + pills + stepper
  const tl = $('termLines');
  for (const L of LINES) {
    const d = document.createElement('div');
    d.className = 'tl' + (L.cls ? ' ' + L.cls : '');
    d.innerHTML = L.h;
    tl.appendChild(d);
    termLines.push(d);
  }
  for (let i = 0; i < 3; i++) { const p = document.createElement('div'); p.className = 'pulse'; $('pulses').appendChild(p); pulses.push(p); }
  STATES.forEach((s, i) => {
    const p = document.createElement('div');
    p.className = 'pill glass abs';
    p.style.color = s.c; p.style.left = '50%';
    p.innerHTML = `<span class="pd"></span><span style="color:#fff">${s.zh}</span><span class="en">${s.en}</span>`;
    $('statePill').appendChild(p);
    pills.push(p);
    const st = document.createElement('div');
    st.className = 'step';
    st.style.left = `${(i / (STATES.length - 1)) * 100}%`;
    st.innerHTML = `<i></i>${s.step}`;
    $('stepper').appendChild(st);
    steps.push(st);
  });

  // S4 wall
  const keys = Object.keys(MAN.actions);
  keys.forEach((k, i) => {
    const c = i % 7, r = Math.floor(i / 7);
    const d = document.createElement('div');
    d.className = 'tile';
    const cv = document.createElement('canvas');
    cv.width = 240; cv.height = 228;
    d.appendChild(cv);
    d.insertAdjacentHTML('beforeend', `<div class="k">${k}</div><div class="lb">${MAN.actions[k].label}</div>`);
    $('wall').appendChild(d);
    tiles.push({ el: d, ctx: cv.getContext('2d'), key: k, c, r, x: c * 256, y: r * 276, last: null, d: Math.hypot(c - 3, (r - 2) * 1.2) });
  });
  const sc = document.createElement('div');
  sc.id = 'scan';
  sc.style.cssText = 'position:absolute;left:0;right:0;height:90px;background:linear-gradient(180deg,transparent,rgba(157,179,255,.0) 20%,rgba(190,205,255,.55) 50%,rgba(157,179,255,0) 80%,transparent);mix-blend-mode:screen';
  $('refCard').appendChild(sc);

  // S5 bars + table
  const bars = $('bars');
  HOURS.forEach((v, i) => {
    const b = document.createElement('div');
    b.className = 'b';
    const hgt = (v / 28) * 100;
    const r = rng(i + 7);
    const a = 0.52 + r() * 0.16, bb = 0.22 + r() * 0.1;
    b.style.height = `${Math.max(3, hgt)}%`;
    b.innerHTML = `<div class="s1" style="height:${a * 100}%"></div><div class="s2" style="bottom:${a * 100}%;height:${bb * 100}%"></div><div class="s3" style="bottom:${(a + bb) * 100}%;height:${(1 - a - bb) * 100}%"></div>`;
    bars.appendChild(b);
    barEls.push(b);
  });
  for (const m of MODELS) {
    const r = document.createElement('div');
    r.className = 'mrow';
    r.innerHTML = `<div class="mn"><i style="background:${m[1]};box-shadow:0 0 8px ${m[1]}"></i>${m[0]}</div><div class="r">${m[2]}</div>
      <div class="tb"><div class="track"><div class="fill" style="background:linear-gradient(90deg, ${m[1]}, ${m[1]}aa)"></div></div><span>${m[3]}M</span></div><div class="r">${m[4]}s</div>`;
    $('mtable').appendChild(r);
    rowEls.push({ el: r, fill: r.querySelector('.fill'), w: m[3] / 18.4 });
  }
  const sp = [1.62, 1.55, 1.58, 1.44, 1.41, 1.35, 1.38, 1.27, 1.3, 1.22, 1.24, 1.18, 1.21, 1.15];
  const pts = sp.map((v, i) => [10 + i * (200 / (sp.length - 1)), 12 + ((1.65 - v) / 0.5) * 0 + (v - 1.12) / 0.52 * 64]);
  const dl = pts.map((p, i) => `${i ? 'L' : 'M'}${p[0].toFixed(1)},${p[1].toFixed(1)}`).join(' ');
  $('sparkLine').setAttribute('d', dl);
  $('sparkArea').setAttribute('d', `${dl} L210,88 L10,88 Z`);

  // S6 gauges
  for (const g of GAUGES) {
    const d = document.createElement('div');
    d.className = 'gauge';
    d.style.left = `${g.x}px`;
    const id = 'gg' + g.x;
    d.innerHTML = `<svg width="300" height="300" viewBox="0 0 300 300">
      <defs><linearGradient id="${id}" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="${g.c[0]}"/><stop offset="1" stop-color="${g.c[1]}"/></linearGradient>
      <filter id="${id}f" x="-30%" y="-30%" width="160%" height="160%"><feGaussianBlur stdDeviation="9"/></filter></defs>
      <circle cx="150" cy="150" r="132" fill="none" stroke="rgba(255,255,255,.07)" stroke-width="16"/>
      <circle class="glow" cx="150" cy="150" r="132" fill="none" stroke="url(#${id})" stroke-width="16" stroke-linecap="round" transform="rotate(-90 150 150)" filter="url(#${id}f)" opacity=".55"/>
      <circle class="arc" cx="150" cy="150" r="132" fill="none" stroke="url(#${id})" stroke-width="16" stroke-linecap="round" transform="rotate(-90 150 150)"/>
      <circle cx="150" cy="150" r="104" fill="none" stroke="rgba(255,255,255,.05)" stroke-width="1"/>
      </svg>
      <div class="gv num"><span>100</span><small>%</small></div><div class="gl">剩余</div>
      <div class="gn">${g.name}</div><div class="gd">${g.d}</div>
      <div class="gp" style="color:${g.pc};background:${g.pc}1f;border:1px solid ${g.pc}55"><i></i>${g.pace}</div>`;
    $('gauges').appendChild(d);
    gaugeEls.push({ el: d, arcs: [...d.querySelectorAll('.arc, .glow')], val: d.querySelector('.gv span'), g });
  }

  // S7 rows
  for (const c of CLEAN) {
    const r = document.createElement('div');
    r.className = 'crow';
    r.innerHTML = `<div class="ci" style="background:${c.c}1c;border:1px solid ${c.c}44"><svg width="26" height="26" viewBox="0 0 24 24" fill="none" stroke="${c.c}" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round">${c.ic}</svg></div>
      <div><div class="cn">${c.n}</div><div class="cs">${c.s}</div><div class="cbar"><i style="background:linear-gradient(90deg, ${c.c}, ${c.c}88);box-shadow:0 0 10px ${c.c}"></i></div></div>
      <div class="cz num"><span>0.0</span><small>GB</small></div>`;
    $('crows').appendChild(r);
    cleanEls.push({ el: r, bar: r.querySelector('.cbar i'), num: r.querySelector('.cz span'), c });
  }

  // S8 words
  MONT.forEach((m) => {
    const w = document.createElement('div');
    w.className = 'mword';
    w.textContent = m.w;
    w.style.backgroundImage = `linear-gradient(180deg, #fff 10%, rgb(${m.c}) 120%)`;
    w.style.webkitBackgroundClip = 'text'; w.style.color = 'transparent';
    const c = document.createElement('div');
    c.className = 'mcap';
    c.textContent = m.en;
    c.style.color = `rgb(${m.c})`;
    $('s8words').appendChild(w); $('s8words').appendChild(c);
    mwords.push({ w, c });
  });
  THEMES.forEach((c) => { const i = document.createElement('i'); i.style.background = `radial-gradient(circle at 35% 30%, rgba(255,255,255,.5), rgb(${c}) 45%, rgba(${c},.6))`; $('s8sw').appendChild(i); swatches.push(i); });
  MONT.forEach(() => { const i = document.createElement('i'); $('s8prog').appendChild(i); progs.push(i); });

  // S9 shock rings
  for (let i = 0; i < 2; i++) {
    const r = document.createElement('div');
    r.className = 'abs';
    r.id = 'shock9' + i;
    r.style.cssText = `left:960px;top:440px;width:400px;height:400px;margin:-200px 0 0 -200px;border-radius:50%;border:${i ? 1 : 2}px solid rgba(255,232,210,.9);box-shadow:0 0 40px rgba(255,190,150,.6)`;
    $('s9').insertBefore(r, $('s9mark'));
  }

  // grain tiles
  for (let k = 0; k < 4; k++) {
    const c = document.createElement('canvas');
    c.width = c.height = 256;
    const x = c.getContext('2d');
    const im = x.createImageData(256, 256);
    const r = rng(1000 + k);
    for (let i = 0; i < im.data.length; i += 4) {
      const v = Math.floor(r() * 255);
      im.data[i] = im.data[i + 1] = im.data[i + 2] = v;
      im.data[i + 3] = 255;
    }
    x.putImageData(im, 0, 0);
    grainTiles.push(`url(${c.toDataURL()})`);
  }
  // code rain + bokeh seeds
  const SNIPS = ['await agent.run(task)', 'export function charge(order) {', 'const res = await fetch(url)', 'if (!quota.ok) retry()', 'tokens += usage.output',
    'git commit -m "refactor"', '✓ 128 passed', 'session.on("tool", log)', 'impl Drop for Guard {', 'let ttft = t1 - t0;', 'npm run build', 'cargo test --release',
    'fn scan(root: &Path)', 'return { ok: true }', 'model: "claude-opus"', 'stream.pipe(out)', '⎿ Read 312 lines', 'pytest -q', '● Update(gateway.ts)', 'diff --git a/ b/'];
  const r = rng(42);
  for (let i = 0; i < 46; i++) codeRain.push({ x: r() * 1920, y: r() * 1400, s: SNIPS[Math.floor(r() * SNIPS.length)], v: 26 + r() * 40, a: 0.05 + r() * 0.1, z: 14 + r() * 8 });
  for (let i = 0; i < 70; i++) bokeh.push({ x: r() * 1920, y: r() * 1080, vx: (r() - 0.5) * 14, vy: -4 - r() * 12, s: 1 + r() * 3.2, a: 0.2 + r() * 0.5, ph: r() * 6.28, f: 0.4 + r() * 1.2 });
  // confetti bursts
  const mk = (t0, x, y, n, seed, spread, power) => {
    const r2 = rng(seed);
    const cols = ['#9db3ff', '#6fd3e0', '#4ae3a2', '#f7bd52', '#ffb38a', '#b895ff', '#ffffff', '#ff8fb1'];
    const parts = [];
    for (let i = 0; i < n; i++) {
      const ang = -Math.PI / 2 + (r2() - 0.5) * spread;
      const sp = power * (0.35 + r2() * 0.75);
      parts.push({ vx: Math.cos(ang) * sp, vy: Math.sin(ang) * sp, c: cols[Math.floor(r2() * cols.length)], w: 6 + r2() * 8, h: 10 + r2() * 10,
        rot: r2() * 6.28, vr: (r2() - 0.5) * 14, fl: 4 + r2() * 10, round: r2() < 0.25, life: 2.2 + r2() * 1.2 });
    }
    confettiBursts.push({ t0, x, y, parts });
  };
  mk(20.8, 1450, 520, 110, 7, 2.2, 1500);
  mk(57.55, 960, 430, 190, 9, 2.6, 1900);
  mk(57.62, 760, 520, 60, 11, 1.4, 1500);
  mk(57.62, 1160, 520, 60, 12, 1.4, 1500);
}

// ------------------------------------------------------------------ global layers
const PAL = [
  [0, ['157,179,255', '184,149,255', '111,211,224', '255,179,138'], 0.12],
  [4.9, ['157,179,255', '255,179,138', '184,149,255', '111,211,224'], 0.62],
  [12.4, ['111,211,224', '157,179,255', '184,149,255', '157,179,255'], 0.5],
  [22.4, ['184,149,255', '157,179,255', '255,179,138', '111,211,224'], 0.55],
  [29.9, ['157,179,255', '111,211,224', '184,149,255', '157,179,255'], 0.5],
  [39.9, ['247,189,82', '157,179,255', '255,116,116', '184,149,255'], 0.42],
  [47.4, ['74,227,162', '111,211,224', '157,179,255', '74,227,162'], 0.45],
  [57.45, ['255,179,138', '184,149,255', '157,179,255', '255,200,160'], 0.7],
  [63.0, ['255,179,138', '184,149,255', '157,179,255', '255,200,160'], 0.35],
];
const mixRGB = (a, b, k) => { const A = a.split(',').map(Number), B = b.split(',').map(Number); return A.map((v, i) => Math.round(lerp(v, B[i], k))).join(','); };
function palAt(t) {
  let i = 0;
  while (i + 1 < PAL.length && PAL[i + 1][0] <= t) i++;
  const prev = PAL[Math.max(0, i - 1)], cur = PAL[i];
  const k = i === 0 ? 1 : P(t, cur[0], cur[0] + 1.1, E.ioc);
  let cols = cur[1].map((c, j) => mixRGB(prev[1][j], c, k));
  let inten = lerp(prev[2], cur[2], k);
  if (t >= M0 - 0.1 && t < 57.45) { // montage: follow the theme of the current beat
    const b = clamp(Math.floor((t - M0) / MB), 0, 7);
    const pb = clamp(b - 1, 0, 7);
    const kk = P(t, M0 + b * MB, M0 + b * MB + 0.25, E.oc);
    const c = mixRGB(MONT[pb].c, MONT[b].c, t < M0 ? 1 : kk);
    cols = [c, mixRGB(c, '255,255,255', 0.15), c, mixRGB(c, '184,149,255', 0.4)];
    inten = 0.55;
  }
  return { cols, inten };
}
const BLOBS = [$('b1'), $('b2'), $('b3'), $('b4')];
function renderBg(t) {
  const { cols, inten } = palAt(t);
  const orbit = [
    [960 - 520 + 160 * Math.sin(t * 0.21), 380 + 120 * Math.cos(t * 0.17), 1.0],
    [960 + 560 + 140 * Math.cos(t * 0.19), 640 + 140 * Math.sin(t * 0.23), 0.9],
    [960 + 60 * Math.sin(t * 0.13), 980 + 80 * Math.cos(t * 0.11), 0.75],
    [960 + 260 * Math.cos(t * 0.09), 120 + 60 * Math.sin(t * 0.15), 0.6],
  ];
  BLOBS.forEach((b, i) => {
    const [x, y, s] = orbit[i];
    const a = inten * [0.34, 0.26, 0.22, 0.18][i];
    b.style.transform = `translate(${x}px, ${y}px) scale(${s})`;
    b.style.background = `radial-gradient(circle, rgba(${cols[i]},${a.toFixed(3)}) 0%, rgba(${cols[i]},${(a * 0.4).toFixed(3)}) 32%, rgba(${cols[i]},0) 68%)`;
  });
  const g = Math.max(P(t, 12.4, 13.4) * (1 - P(t, 22.2, 22.8)), P(t, 30, 31) * (1 - P(t, 39.6, 40.2))) * 0.9;
  $('grid').style.opacity = g.toFixed(3);
  $('grid').style.transform = `translate(${(t * 6) % 80}px, ${(t * 3) % 80}px)`;
}
const fxc = $('fx').getContext('2d');
function renderFx(t) {
  fxc.clearRect(0, 0, W, H);
  // code rain (cold open)
  const rainO = P(t, 0.2, 1.2) * (1 - P(t, 4.3, 5.0));
  if (rainO > 0.001) {
    fxc.font = '18px "Mono", monospace';
    for (const c of codeRain) {
      const y = ((c.y - t * c.v) % 1400 + 1400) % 1400 - 160;
      const edge = clamp(y / 220) * clamp((1080 - y) / 220);
      fxc.globalAlpha = c.a * rainO * edge;
      fxc.fillStyle = '#b8c6ff';
      fxc.font = `${c.z.toFixed(0)}px "Mono", monospace`;
      fxc.fillText(c.s, c.x - 100, y);
    }
  }
  // bokeh dust everywhere else
  const bo = P(t, 4.9, 6.5) * (1 - P(t, 63.5, 65));
  if (bo > 0.001) {
    for (const p of bokeh) {
      const x = ((p.x + p.vx * t) % W + W) % W;
      const y = ((p.y + p.vy * t) % H + H) % H;
      const tw = 0.55 + 0.45 * Math.sin(p.ph + t * p.f * 2);
      const a = p.a * tw * bo;
      fxc.globalAlpha = a * 0.18;
      fxc.fillStyle = '#c9d4ff';
      fxc.beginPath(); fxc.arc(x, y, p.s * 4, 0, 6.283); fxc.fill();
      fxc.globalAlpha = a;
      fxc.beginPath(); fxc.arc(x, y, p.s * 0.7, 0, 6.283); fxc.fill();
    }
  }
  fxc.globalAlpha = 1;
}
const cfc = $('confetti').getContext('2d');
function renderConfetti(t) {
  cfc.clearRect(0, 0, W, H);
  const G = 1500, K = 1.9;
  for (const b of confettiBursts) {
    const lt = t - b.t0;
    if (lt < 0 || lt > 3.6) continue;
    for (const p of b.parts) {
      if (lt > p.life) continue;
      const e = 1 - Math.exp(-K * lt);
      const x = b.x + (p.vx / K) * e;
      const y = b.y + (p.vy / K) * e + (G / K) * lt - (G / (K * K)) * e;
      const a = clamp((p.life - lt) / 0.6) * clamp(lt / 0.05);
      cfc.save();
      cfc.globalAlpha = a;
      cfc.translate(x, y);
      cfc.rotate(p.rot + p.vr * lt);
      cfc.scale(1, Math.cos(p.fl * lt));
      cfc.fillStyle = p.c;
      if (p.round) { cfc.beginPath(); cfc.arc(0, 0, p.w * 0.45, 0, 6.283); cfc.fill(); }
      else cfc.fillRect(-p.w / 2, -p.h / 2, p.w, p.h);
      cfc.restore();
    }
  }
}

// ------------------------------------------------------------------ scenes
const SCENES = [
  ['s1', 0, 5.15], ['s2', 4.95, 12.9], ['s3', 12.2, 22.9], ['s4', 22.2, 30.35], ['s5', 29.8, 40.3],
  ['s6', 39.8, 47.8], ['s7', 47.2, 52.8], ['s8', 52.3, 57.7], ['s9', 57.4, DUR + 1],
].map(([id, a, b]) => ({ el: $(id), a, b }));

function s1(t) {
  const txt = '"把支付模块重构成可测试的结构"';
  const n = Math.floor(clamp((t - 0.35) / 1.2) * txt.length);
  $('s1type').textContent = txt.slice(0, n);
  const typing = t > 0.35 && t < 1.6;
  $('s1caret').style.opacity = typing || Math.floor(t * 2) % 2 === 0 ? 1 : 0;
  const up = P(t, 1.7, 2.35, E.ioc);
  const out = P(t, 2.35, 2.85, E.ic);
  css($('s1cmd'), P(t, 0.15, 0.5) * (1 - out) * lerp(1, 0.6, up), `translateY(${-70 * up}px) scale(${lerp(1, 0.84, up) - out * 0.04})`, out * 8);
  const lines = [...$('s1lines').children];
  lines.forEach((l, i) => {
    const k = P(t, 1.85 + i * 0.12, 2.0 + i * 0.12);
    css(l, k * 0.9 * (1 - out), `translateY(${(1 - k) * 10 - 70 * up}px)`, out * 6);
  });
  chars($('s1a'), t, 2.6, 4.3, { st: 0.05, d: 0.8 });
  chars($('s1b'), t, 3.35, 4.36, { st: 0.04, d: 0.8, y: 30 });
  const dk = P(t, 4.4, 5.0, E.ie);
  css($('s1dot'), dk * (1 - P(t, 5.0, 5.08)), `scale(${lerp(0.1, 1.8, dk)})`);
}

function s2(t) {
  // flash + shock rings (5.0)
  const r1 = P(t, 5.0, 6.3, E.oc), r2 = P(t, 5.08, 6.8, E.oc);
  css($('ring'), (1 - r1) * (t >= 5 ? 1 : 0), `scale(${lerp(0.05, 4.2, r1)})`);
  css($('ring2'), (1 - r2) * 0.7 * (t >= 5.08 ? 1 : 0), `scale(${lerp(0.05, 3.2, r2)})`);
  const exit = P(t, 11.6, 12.4, E.ic);
  const hk = P(t, 5.0, 6.2, E.oc);
  css($('halo'), hk * (0.85 + 0.15 * Math.sin(t * 1.6)) * (1 - P(t, 11.6, 12.6)), `scale(${lerp(0.6, 1, hk) + 0.02 * Math.sin(t * 1.2)})`);
  css($('pool'), hk * (1 - P(t, 11.4, 12.0)), `scaleX(${lerp(0.4, 1, hk)})`);
  rise($('s2eyebrow'), t, 5.9, 11.5, { y: 20, blur: 6 });
  $('s2eyebrow').style.letterSpacing = `${lerp(0.9, 0.5, P(t, 5.9, 7.2, E.oe))}em`;
  const mk = P(t, 6.2, 7.6, E.oe);
  const mq = P(t, 11.55, 12.1, E.ic);
  const wm = $('s2mark');
  css(wm, mk * (1 - mq), `translateY(${(1 - mk) * 50 - mq * 30}px) scale(${lerp(0.94, 1, mk)})`, (1 - mk) * 18 + mq * 12);
  wm.style.letterSpacing = `${lerp(0.12, -0.035, mk)}em`;
  sweep(wm, t, 7.3, 8.6);
  chars($('s2sub'), t, 7.25, 11.5, { st: 0.045, d: 0.8, y: 26, blur: 10 });
  rise($('s2plat'), t, 7.9, 11.45, { y: 16, blur: 6 });
  return exit;
}

function petAUpdate(t) {
  if (t < 4.98 || t > 22.95) { petA.hide(); return; }
  let action = 'idle', a0 = 5.0;
  if (t >= 9.4 && t < 10.9) { action = 'petted'; a0 = 9.4; }
  if (t >= 12.55 && t < 13.0) { action = 'to-working'; a0 = 12.55; }
  for (const s of STATES) if (t >= s.t) { action = s.a; a0 = s.t; }
  if (t >= 22.0) { action = 'idle'; a0 = 22.0; }
  if (action === 'to-working' && t - a0 > 0.45) action = 'working';
  petA.draw(action, t - a0);
  // position
  const intro = P(t, 5.0, 5.95, E.ob), introO = P(t, 5.0, 5.45);
  const mv = P(t, 11.65, 12.75, E.ioe);
  const out = P(t, 22.0, 22.6, E.ioc);
  let cx = lerp(960, 1450, mv), feet = lerp(640, 812, mv), w = lerp(470, 540, mv);
  cx = lerp(cx, 960, out); feet = lerp(feet, 690, out); w = lerp(w, 320, out);
  // in S3 each state change gives a small pop
  let pop = 0;
  for (const s of STATES) pop = Math.max(pop, 1 - P(t, s.t, s.t + 0.35, E.oc));
  const doneHop = t > 20.75 && t < 21.6 ? Math.sin(P(t, 20.75, 21.6, E.lin) * Math.PI) * 26 : 0;
  petA.place(t, cx, feet, w, {
    o: introO * (1 - P(t, 22.35, 22.62)), s: lerp(0.6, 1, intro) * (1 + 0.035 * pop * (t > 12.9 ? 1 : 0)),
    blur: (1 - introO) * 14 + out * 4, dy: (1 - intro) * 40 - doneHop, reflO: 0.14 * (1 - P(t, 11.3, 11.9)),
  });
}

function s3(t) {
  const hin = 12.75;
  rise($('s3eb'), t, hin, 22.0, { y: 20, blur: 6 });
  rise($('s3title'), t, hin + 0.12, 22.05, { y: 40, blur: 12 });
  const tk = P(t, 12.45, 13.25, E.oe), tq = P(t, 22.0, 22.55, E.ic);
  css($('term'), tk * (1 - tq), `perspective(2000px) translate(${(1 - tk) * -80 - tq * 140}px, ${(1 - tk) * 30}px) rotateY(${(1 - tk) * 12 + 4 - tq * 6}deg)`, (1 - tk) * 14 + tq * 10);
  // lines + scroll
  const VH = 520;
  let scroll = 0;
  termLines.forEach((el, i) => {
    const L = LINES[i];
    const k = P(t, L.t, L.t + 0.32, E.oe);
    css(el, k, `translateX(${(1 - k) * -14}px)`);
    const target = Math.max(0, el.offsetTop + el.offsetHeight - VH);
    scroll = lerp(scroll, Math.max(scroll, target), P(t, L.t, L.t + 0.45, E.oc));
  });
  $('termLines').style.transform = `translateY(${-scroll}px)`;
  // current state
  let si = -1;
  STATES.forEach((s, i) => { if (t >= s.t) si = i; });
  const st = si >= 0 ? STATES[si] : { zh: '准备中', c: '#9db3ff' };
  $('termStateTxt').textContent = si >= 0 ? st.zh : '准备中';
  const ts = $('termState').style;
  ts.color = st.c; ts.background = st.c + '1f'; ts.border = `1px solid ${st.c}55`;
  // pills crossfade
  pills.forEach((p, i) => {
    const s = STATES[i];
    const k = P(t, s.t, s.t + 0.35, E.oe);
    const nx = STATES[i + 1] ? STATES[i + 1].t : 99;
    const q = Math.max(P(t, nx, nx + 0.2, E.ic), P(t, 22.0, 22.4, E.ic));
    css(p, k * (1 - q), `translateX(-50%) translateY(${(1 - k) * 18 - q * 14}px) scale(${lerp(0.92, 1, k)})`, (1 - k) * 6 + q * 6);
  });
  // stepper
  const sk = P(t, 12.8, 13.4) * (1 - P(t, 22.0, 22.4));
  $('stepper').style.opacity = sk.toFixed(3);
  let fill = 0;
  STATES.forEach((s, i) => { fill = lerp(fill, i / (STATES.length - 1), P(t, s.t, s.t + 0.6, E.ioc)); });
  $('stepFill').style.width = `${fill * 100}%`;
  steps.forEach((el, i) => {
    const on = i === si, done = i < si;
    const c = STATES[i].c;
    el.style.color = on ? '#fff' : done ? 'rgba(226,231,246,.62)' : 'rgba(206,214,236,.38)';
    const dot = el.firstChild.style;
    dot.background = on || done ? c : 'rgba(255,255,255,.18)';
    dot.boxShadow = on ? `0 0 0 5px ${c}33, 0 0 18px ${c}` : 'none';
    dot.transform = on ? `scale(${1 + 0.25 * (1 - P(t, STATES[i].t, STATES[i].t + 0.4))})` : 'none';
  });
  // waiting: pulses + bubble
  const wIn = P(t, 19.3, 19.6), wOut = P(t, 20.6, 20.85);
  const wo = wIn * (1 - wOut);
  pulses.forEach((p, i) => {
    const ph = ((t - 19.3) / 1.1 + i / 3) % 1;
    const sz = lerp(200, 640, E.oc(ph));
    Object.assign(p.style, { left: `${1450 - sz / 2}px`, top: `${600 - sz / 2}px`, width: `${sz}px`, height: `${sz}px` });
    p.style.opacity = (wo * (1 - ph) * 0.8).toFixed(3);
  });
  const bk = P(t, 19.45, 19.85, E.ob), bq = P(t, 20.6, 20.8, E.ic);
  const bs = bubbleS3.style;
  bs.display = t > 19.4 && t < 20.85 ? '' : 'none';
  bs.left = '1450px'; bs.top = '338px';
  css(bubbleS3, clamp(bk) * (1 - bq), `translate(-50%, -100%) scale(${lerp(0.4, 1, bk) * (1 - bq * 0.3)}) translateY(${Math.sin(t * 5) * 3}px)`);
}

function s4(t) {
  // reference card + scan
  const ck = P(t, 22.4, 23.0, E.oe), cq = P(t, 24.05, 24.45, E.ie);
  css($('refCard'), ck * (1 - cq), `scale(${lerp(0.86, 1, ck) * lerp(1, 0.25, cq)}) rotate(${(1 - ck) * -4}deg)`, (1 - ck) * 10);
  const scan = $('scan').style;
  const sp = P(t, 23.05, 23.95, E.ioc);
  scan.top = `${lerp(-90, 360, sp)}px`;
  scan.opacity = (Math.sin(sp * Math.PI)).toFixed(3);
  rise($('refLabel'), t, 22.7, 23.95, { y: 14, blur: 6 });
  // wall
  const pan = lerp(170, -150, P(t, 24.3, 30.3, E.lin));
  const ex = P(t, 29.35, 29.98, E.ic);
  const wk = P(t, 24.25, 25.4, E.oc);
  css($('wall'), 1 - ex, `translate(-50%, -50%) rotateX(${lerp(48, 32, wk)}deg) rotateZ(-13deg) translateY(${pan}px) scale(${lerp(0.9, 1, wk) * lerp(1, 2.3, ex)})`, ex * 16);
  for (const tl of tiles) {
    const d0 = 24.32 + tl.d * 0.085;
    const k = P(t, d0, d0 + 0.95, E.oe);
    const x = lerp(883 - 115, tl.x, k), y = lerp(677 - 125, tl.y, k);
    css(tl.el, clamp(k * 3), `translate3d(${x}px, ${y}px, ${(1 - k) * 260}px) scale(${lerp(0.3, 1, k)})`);
    if (k > 0) {
      const img = frameOf(tl.key, t - d0);
      if (img !== tl.last) { tl.last = img; tl.ctx.clearRect(0, 0, 240, 228); tl.ctx.drawImage(img, 0, 0, 240, 228); }
    }
  }
  $('wallScrim').style.opacity = (P(t, 24.6, 25.4) * (1 - ex)).toFixed(3);
  // text
  const nk = P(t, 24.95, 26.5, E.oc);
  $('s4num').textContent = String(Math.round(35 * nk));
  rise($('s4num'), t, 24.9, 29.25, { y: 30, blur: 16, s0: 0.9 });
  sweep($('s4num'), t, 26.4, 27.6);
  rise($('s4title'), t, 25.55, 29.28, { y: 26, blur: 10 });
  rise($('s4sub'), t, 25.95, 29.3, { y: 18, blur: 8 });
  rise($('s4tag'), t, 26.35, 29.3, { y: 14, blur: 6 });
}

function s5(t) {
  const ek = P(t, 29.95, 31.3, E.oe), ex = P(t, 39.55, 40.25, E.ie);
  const ry = lerp(-42, -13, ek) + 6 * P(t, 31.3, 39.5, E.ioc) + ex * 18;
  const rx = lerp(10, 4, ek) - 2 * P(t, 31.3, 39.5, E.ioc);
  css($('panel'), ek * (1 - ex), `translateX(${(1 - ek) * 320 + ex * 260}px) rotateY(${ry}deg) rotateX(${rx}deg)`, (1 - ek) * 12 + ex * 10);
  const tx = $('s5text').children;
  [...tx].forEach((el, i) => rise(el, t, 30.3 + i * 0.16, 39.5, { y: 34, blur: 10 }));
  // counts
  const ck = P(t, 30.9, 32.7, E.oc);
  $('k1').textContent = Math.round(1284 * ck).toLocaleString('en-US');
  $('k2').innerHTML = `${(38.6 * ck).toFixed(1)}<small>M</small>`;
  $('k3').innerHTML = `${Math.round(72 * ck)}<small>%</small>`;
  $('k4').innerHTML = `${lerp(3.2, 1.15, ck).toFixed(2)}<small>s</small>`;
  $('pReq').textContent = Math.round(1284 * ck).toLocaleString('en-US');
  $('pTok').textContent = `${(38.6 * ck).toFixed(1)}M`;
  $('pTtft').textContent = ck > 0.02 ? `${lerp(3.2, 1.15, ck).toFixed(2)}s` : '—';
  $('pTabLogs').textContent = Math.round(1284 * ck).toLocaleString('en-US');
  barEls.forEach((b, i) => {
    const k = P(t, 31.2 + i * 0.045, 31.2 + i * 0.045 + 0.9, E.oe);
    b.style.transform = `scaleY(${k.toFixed(4)})`;
    b.style.opacity = clamp(k * 4).toFixed(3);
  });
  rowEls.forEach((r, i) => {
    const k = P(t, 31.9 + i * 0.14, 32.6 + i * 0.14, E.oe);
    css(r.el, k, `translateX(${(1 - k) * 40}px)`);
    r.fill.style.width = `${(r.w * P(t, 32.1 + i * 0.14, 33.3 + i * 0.14, E.oc) * 100).toFixed(2)}%`;
  });
  // TTFT focus
  const fk = P(t, 34.0, 34.7, E.oe), fq = P(t, 38.7, 39.3, E.ic);
  const f = fk * (1 - fq);
  const kt = $('kTtft').style;
  kt.transform = `scale(${1 + 0.07 * f}) translateZ(0)`;
  kt.borderColor = `rgba(111,211,224,${(0.08 + 0.7 * f).toFixed(3)})`;
  kt.boxShadow = `0 0 ${(40 * f).toFixed(1)}px rgba(111,211,224,${(0.45 * f).toFixed(3)})`;
  kt.zIndex = 2;
  const co = $('callout');
  co.style.left = '1150px'; co.style.top = '486px';
  const cbk = P(t, 34.25, 34.95, E.ob);
  css(co, clamp(P(t, 34.25, 34.6)) * (1 - fq), `perspective(1600px) translate(${(1 - cbk) * 40}px, ${(1 - cbk) * -50}px) scale(${lerp(0.8, 1, cbk)}) rotateY(-8deg)`, (1 - clamp(cbk)) * 8 + fq * 8);
  const sl = $('sparkLine');
  const len = 260;
  sl.style.strokeDasharray = len;
  sl.style.strokeDashoffset = (len * (1 - P(t, 34.6, 35.8, E.ioc))).toFixed(1);
  $('sparkArea').style.opacity = P(t, 35.2, 35.9).toFixed(3);
}

function s6(t) {
  rise($('s6head').children[0], t, 40.2, 47.2, { y: 20, blur: 6 });
  rise($('s6head').children[1], t, 40.32, 47.25, { y: 40, blur: 12 });
  const C = 2 * Math.PI * 132;
  gaugeEls.forEach((g, i) => {
    const t0 = 40.45 + i * 0.15;
    rise(g.el, t, t0, 47.2 + i * 0.05, { y: 50, blur: 12, s0: 0.92 });
    const k = P(t, t0 + 0.35, t0 + 2.6, E.ioc);
    const v = lerp(100, g.g.v, k);
    g.val.textContent = String(Math.round(v));
    for (const a of g.arcs) {
      a.setAttribute('stroke-dasharray', `${(C * v / 100).toFixed(1)} ${C.toFixed(1)}`);
    }
    const chip = g.el.querySelector('.gp');
    chip.style.opacity = P(t, t0 + 2.3, t0 + 2.7).toFixed(3);
  });
  [...$('s6chips').children].forEach((c, i) => rise(c, t, 44.55 + i * 0.16, 47.15, { y: 36, blur: 10 }));
}

function s7(t) {
  [...$('s7text').children].forEach((el, i) => rise(el, t, 47.55 + i * 0.12, 51.9, { y: 34, blur: 10 }));
  const nk = P(t, 48.0, 50.6, E.oc);
  $('s7n').textContent = (46.2 * nk).toFixed(1);
  const ck = P(t, 47.7, 48.6, E.oe), cq = P(t, 51.9, 52.35, E.ic);
  css($('cleanCard'), ck * (1 - cq), `perspective(2000px) translateX(${(1 - ck) * 120}px) rotateY(${(1 - ck) * -16 - 5}deg)`, (1 - ck) * 10 + cq * 8);
  cleanEls.forEach((r, i) => {
    const t0 = 48.1 + i * 0.22;
    const k = P(t, t0, t0 + 0.5, E.oe);
    css(r.el, k, `translateY(${(1 - k) * 16}px)`);
    const f = P(t, t0 + 0.15, t0 + 1.4, E.oc);
    r.bar.style.width = `${(f * (r.c.v / 18.7) * 100).toFixed(2)}%`;
    r.num.textContent = (r.c.v * f).toFixed(1);
  });
}

function s8(t) {
  const b = clamp(Math.floor((t - M0) / MB), 0, 7);
  $('s8idx').textContent = `0${b + 1} / 08`;
  rise($('s8idx'), t, 52.45, 57.0, { y: 10, blur: 4, din: 0.3 });
  mwords.forEach((m, i) => {
    const t0 = M0 + i * MB, t1 = i === 7 ? 57.4 : t0 + MB;
    const k = P(t, t0 - 0.02, t0 + 0.24, E.oe);
    const q = P(t, t1 - 0.1, t1 + 0.02, E.ic);
    const on = t >= t0 - 0.02 && t < t1 + 0.02;
    m.w.style.display = m.c.style.display = on ? '' : 'none';
    if (!on) return;
    css(m.w, k * (1 - q), `translate(${(1 - k) * -30}px, ${(1 - k) * 46 - q * 30}px) scale(${lerp(1.06, 1, k)})`, (1 - k) * 18 + q * 12);
    m.w.style.letterSpacing = `${lerp(0.06, -0.01, k)}em`;
    const ck = P(t, t0 + 0.06, t0 + 0.34, E.oe);
    css(m.c, ck * (1 - q), `translateY(${(1 - ck) * 16}px)`, (1 - ck) * 6);
  });
  swatches.forEach((s, i) => {
    const t0 = M0 + 5 * MB + 0.05 + i * 0.045;
    const k = P(t, t0, t0 + 0.3, E.ob);
    const q = P(t, M0 + 6 * MB - 0.1, M0 + 6 * MB, E.ic);
    css(s, clamp(k) * (1 - q), `scale(${lerp(0.3, 1, k)})`);
  });
  progs.forEach((p, i) => {
    const on = i <= b;
    p.style.background = on ? `rgb(${MONT[i].c})` : 'rgba(255,255,255,.12)';
    p.style.boxShadow = i === b ? `0 0 12px rgb(${MONT[i].c})` : 'none';
  });
  rise($('s8prog'), t, 52.45, 57.0, { y: 10, blur: 4, din: 0.3 });
  // pet
  const m = MONT[b];
  const t0 = M0 + b * MB;
  petS8.draw(m.a, t - t0);
  const pop = 1 - P(t, t0, t0 + 0.32, E.oc);
  const ink = P(t, 52.42, 52.8, E.oe), outk = P(t, 57.3, 57.5, E.ic);
  const feet = m.a === 'perch' ? 760 : 860;
  petS8.place(t, 1420, feet, 560, { o: ink * (1 - outk), s: 1 + 0.06 * pop, blur: (1 - ink) * 10 + outk * 10, dy: -pop * 14, breathe: m.a !== 'sleeping' });
}

function s9(t) {
  for (let i = 0; i < 2; i++) {
    const k = P(t, 57.5 + i * 0.08, 58.9 + i * 0.4, E.oc);
    css($('shock9' + i), (1 - k) * (t >= 57.5 + i * 0.08 ? 1 : 0) * (i ? 0.7 : 1), `scale(${lerp(0.05, 4.6, k)})`);
  }
  const rk = P(t, 57.5, 58.6, E.oc);
  css($('rays'), rk * lerp(1, 0.45, P(t, 59.5, 61)) * (1 - P(t, 63.2, 64.6)), `rotate(${t * 4}deg) scale(${lerp(0.5, 1, rk)})`);
  css($('halo9'), rk * (0.85 + 0.15 * Math.sin(t * 1.5)) * (1 - P(t, 63.4, 64.8)), `scale(${lerp(0.5, 1, rk)})`);
  const wm = $('s9mark');
  const mk = P(t, 60.0, 61.4, E.oe);
  css(wm, mk, `translateY(${(1 - mk) * 50}px) scale(${lerp(0.94, 1, mk)})`, (1 - mk) * 18);
  wm.style.letterSpacing = `${lerp(0.12, -0.035, mk)}em`;
  sweep(wm, t, 61.2, 62.5);
  chars($('s9tag'), t, 61.0, null, { st: 0.06, d: 0.9, y: 26, blur: 10 });
  rise($('s9plat'), t, 61.9, null, { y: 14, blur: 6 });
  // pet
  const action = t < 59.6 ? 'done' : 'idle';
  petS9.draw(action, t < 59.6 ? t - 57.5 : t - 59.6);
  const ik = P(t, 57.5, 58.1, E.ob), io = P(t, 57.5, 57.7);
  const mv = P(t, 59.55, 60.6, E.ioe);
  const hop = t < 59.6 ? Math.abs(Math.sin((t - 57.5) * Math.PI / 0.7)) * 22 * (1 - P(t, 58.8, 59.6)) : 0;
  petS9.place(t, 960, lerp(690, 610, mv), lerp(600, 440, mv), { o: io, s: lerp(0.5, 1, ik), blur: (1 - io) * 12, dy: -hop });
}

function renderPetsScene(t) {
  petAUpdate(t);
  // S6 pet (quota) — low battery when Antigravity runs dry
  if (t > 40.3 && t < 47.7) {
    const lowAt = 43.2;
    const action = t < lowAt ? 'idle' : 'lowbattery';
    petS6.draw(action, t < lowAt ? t - 40 : t - lowAt);
    const k = P(t, 40.5, 41.3, E.oe), q = P(t, 47.1, 47.6, E.ic);
    petS6.place(t, 1690, 800, 400, { o: k * (1 - q), blur: (1 - k) * 10 + q * 8, dy: (1 - k) * 40 });
    const bk = P(t, 43.35, 43.75, E.ob), bq = P(t, 46.9, 47.2, E.ic);
    bubbleS6.style.display = t > 43.3 && t < 47.25 ? '' : 'none';
    bubbleS6.style.left = '1690px'; bubbleS6.style.top = '478px';
    css(bubbleS6, clamp(bk) * (1 - bq), `translate(-50%, -100%) scale(${lerp(0.4, 1, bk)}) translateY(${Math.sin(t * 5) * 3}px)`);
  } else { petS6.hide(); bubbleS6.style.display = 'none'; }
  // S7 pet standing on the card, eating the junk
  if (t > 47.6 && t < 52.75) {
    petS7.draw('eat', t - 47.6);
    const k = P(t, 48.3, 48.9, E.ob), q = P(t, 51.85, 52.25, E.ic);
    petS7.place(t, 1655, 310, 290, { o: clamp(P(t, 48.3, 48.55)) * (1 - q), s: lerp(0.6, 1, k), blur: q * 8 });
  } else petS7.hide();
  if (t > 52.3 && t < 57.55) s8pet = true; else petS8.hide();
  if (t < 57.45) petS9.hide();
  if (t < 19.4 || t > 20.85) bubbleS3.style.display = 'none';
}
let s8pet = false;

function renderGlobal(t) {
  // letterbox: in for the cold open and the last shot
  const bar = 138 * Math.max(1 - P(t, 5.0, 6.3, E.ioc), P(t, 62.6, 63.8, E.ioc));
  $('barTop').style.height = $('barBot').style.height = `${bar.toFixed(1)}px`;
  const fl = Math.max(
    (1 - P(t, 5.0, 5.75, E.oc)) * (t >= 5.0 ? 1 : 0),
    (1 - P(t, 24.33, 24.8, E.oc)) * (t >= 24.33 ? 0.4 : 0),
    (1 - P(t, 57.5, 58.3, E.oc)) * (t >= 57.5 ? 0.95 : 0),
    (1 - P(t, 22.5, 22.9, E.oc)) * (t >= 22.5 ? 0.12 : 0),
    (1 - P(t, 30.0, 30.35, E.oc)) * (t >= 30.0 ? 0.14 : 0),
    (1 - P(t, 40.0, 40.35, E.oc)) * (t >= 40.0 ? 0.12 : 0),
    (1 - P(t, 47.5, 47.85, E.oc)) * (t >= 47.5 ? 0.12 : 0),
  );
  $('flash').style.opacity = fl.toFixed(3);
  $('fade').style.opacity = Math.max(1 - P(t, 0, 0.5), P(t, 63.9, 65.0, E.lin)).toFixed(3);
  const fi = Math.floor(t * 60);
  const g = $('grain').style;
  g.backgroundImage = grainTiles[fi % 4];
  g.backgroundPosition = `${(fi * 73) % 256}px ${(fi * 151) % 256}px`;
}

function seek(t) {
  t = clamp(t, 0, DUR);
  renderBg(t);
  renderFx(t);
  for (const s of SCENES) s.el.style.display = t >= s.a && t < s.b ? 'block' : 'none';
  if (t < 5.15) s1(t);
  if (t >= 4.95 && t < 12.9) s2(t);
  if (t >= 12.2 && t < 22.9) s3(t);
  if (t >= 22.2 && t < 30.35) s4(t);
  if (t >= 29.8 && t < 40.3) s5(t);
  if (t >= 39.8 && t < 47.8) s6(t);
  if (t >= 47.2 && t < 52.8) s7(t);
  renderPetsScene(t);
  if (t >= 52.3 && t < 57.7) s8(t);
  if (t >= 57.4) s9(t);
  renderConfetti(t);
  renderGlobal(t);
}

async function init() {
  try {
    await loadPets();
    const fonts = ['300 20px SC', '350 20px SC', '500 20px SC', '600 20px SC', '700 20px SC', '800 20px SC', '900 20px SC',
      '500 20px Seg', '600 20px Seg', '700 20px Seg', '600 20px Num', '400 20px Mono'];
    await Promise.all(fonts.map((f) => document.fonts.load(f, '字A1')));
    await document.fonts.ready;
    build();
    window.__seek = seek;
    window.__duration = DUR;
    seek(0);
    window.__ready = true;
    if (!RENDER) preview();
  } catch (e) {
    window.__error = String(e && e.stack || e);
    throw e;
  }
}

// realtime preview in a normal browser: click to play with music, arrow keys to scrub
function preview() {
  const audio = new Audio('assets/music.wav');
  let t0 = null, paused = true, at = 0;
  const hud = document.createElement('div');
  hud.style.cssText = 'position:absolute;left:16px;bottom:12px;font:14px Mono,monospace;color:#fff8;z-index:9';
  hud.textContent = '点击播放 · ←/→ 跳 2 秒';
  $('stage').appendChild(hud);
  const fit = () => { const s = Math.min(innerWidth / W, innerHeight / H); document.body.style.transform = `scale(${s})`; document.body.style.transformOrigin = '0 0'; };
  fit(); addEventListener('resize', fit);
  const play = () => { paused = false; t0 = performance.now() / 1000 - at; audio.currentTime = at; audio.play().catch(() => {}); };
  const pause = () => { paused = true; audio.pause(); };
  addEventListener('click', () => (paused ? play() : pause()));
  addEventListener('keydown', (e) => {
    if (e.key === 'ArrowRight' || e.key === 'ArrowLeft') { at = clamp(at + (e.key === 'ArrowRight' ? 2 : -2), 0, DUR); if (!paused) play(); else seek(at); }
    if (e.key === ' ') paused ? play() : pause();
  });
  const loop = () => {
    if (!paused) {
      at = audio.duration && !audio.paused ? audio.currentTime : performance.now() / 1000 - t0;
      if (at >= DUR) { at = 0; pause(); }
      seek(at);
      hud.textContent = `${at.toFixed(2)}s`;
    }
    requestAnimationFrame(loop);
  };
  loop();
}

init();
})();
