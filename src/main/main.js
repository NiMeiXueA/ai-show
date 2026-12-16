const path = require('path');
const os = require('os');
const fs = require('fs');
const http = require('http');
const readline = require('readline');
const { spawn, execFileSync } = require('child_process');
const { getDefaultDbPath, readDashboardData, fetchLiveUsageForProvider, syncAgyQuotaViaCli, computeWindowPace, formatResetBrief } = require('./ccSwitchReader');
const { startSessionPolling, stopSessionPolling, getActiveSessions, getLiveConversations } = require('./sessionDetector');
const { checkAllLogins } = require('./loginChecker');
const { runDiagIfRequested } = require('./diag');
const { createPreheatManager } = require('./preheat');

let preheatManager = null;

let lastLoginCheck = null;
let inFlightLoginCheck = { quick: null, deep: null };

// Dedupes concurrent checks of the same kind; an online check also refreshes the quick result
function runLoginCheck(deep) {
  const kind = deep ? 'deep' : 'quick';
  if (inFlightLoginCheck[kind]) return inFlightLoginCheck[kind];
  inFlightLoginCheck[kind] = checkAllLogins({ deep })
    .then((res) => {
      lastLoginCheck = res;
      return res;
    })
    .finally(() => {
      inFlightLoginCheck[kind] = null;
    });
  return inFlightLoginCheck[kind];
}

const PANEL_WIDTH = 880;
const PANEL_HEIGHT = 580;
const RUN_REG_KEY = 'HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run';
const RUN_REG_NAME = 'CCPet';

let panelHostProcess = null;
let panelVisible = false;
let monitors = [];
const sseClients = new Set();
let isQuitting = false;
let currentRange = 'today';
let dbWatcher = null;
let codeWatchers = [];
let refreshTimer = null;
const AGY_QUOTA_SYNC_INTERVAL_MS = 5 * 60 * 1000;
let agyQuotaSyncTimer = null;
let agyQuotaSyncInFlight = false;
let wpfPetProcess = null;
let bridgeServer = null;
// Test hooks (contract tests in tests/contract rely on these; a Rust rewrite must honour them too):
//   CC_PET_PORT           bridge port (default 19847)
//   CC_PET_HEADLESS=1     no panel-host, no WPF pet, no hot reload, no diag polling
//   CC_PET_AUTOSTART_FILE store the "open at login" flag in this file instead of HKCU\...\Run
const HEADLESS = process.env.CC_PET_HEADLESS === '1';
const AUTOSTART_FILE = process.env.CC_PET_AUTOSTART_FILE || '';
let bridgePort = Number(process.env.CC_PET_PORT) > 0 ? Number(process.env.CC_PET_PORT) : 19847;
let cachedPetLiveQuota = {};
let lastPetRect = null;
let petConfigVersion = 1;
let petHidden = false;
let activeToggleHotkey = 'Ctrl+Shift+P';
let toggleHotkeyRegistered = false;
let lastForegroundHarness = null;
let manualSelectedApp = null;

const QUOTA_SYNC_COOLDOWN_MS = 12000;
const QUOTA_UNHIDE_STALE_MS = 60000;
let hasInitializedConvStates = false;
const knownConvStates = new Map();
const lastAppQuotaSyncAt = {};
const inFlightAppQuotaSync = {};
const pendingAppsWhileHidden = new Set();

const APP_ICON_ICO = path.join(__dirname, '../assets/cc-pet.ico');
const PANEL_HOST_EXE = path.join(__dirname, '../bin/panel-host.exe');

function getUserDataDir() {
  const base = process.env.APPDATA || path.join(os.homedir(), 'AppData', 'Roaming');
  return path.join(base, 'cc-pet');
}

function getPetConfigPath() {
  return path.join(getUserDataDir(), 'pet-config.json');
}

function getCustomPetDir() {
  return path.join(getUserDataDir(), 'custom-pet');
}

function loadPetConfig() {
  try {
    const p = getPetConfigPath();
    if (fs.existsSync(p)) {
      return JSON.parse(fs.readFileSync(p, 'utf8'));
    }
  } catch {}
  return { mode: 'default', name: '默认赛博小猫', framePaths: [], fps: 7 };
}

function savePetConfig(cfg) {
  const p = getPetConfigPath();
  fs.mkdirSync(path.dirname(p), { recursive: true });
  fs.writeFileSync(p, JSON.stringify(cfg, null, 2), 'utf8');
}

function listCodexPets() {
  const petsDir = path.join(os.homedir(), '.codex', 'pets');
  if (!fs.existsSync(petsDir)) return [];
  const results = [];
  try {
    const dirs = fs.readdirSync(petsDir, { withFileTypes: true });
    for (const d of dirs) {
      if (!d.isDirectory()) continue;
      const petJsonPath = path.join(petsDir, d.name, 'pet.json');
      if (!fs.existsSync(petJsonPath)) continue;
      try {
        const meta = JSON.parse(fs.readFileSync(petJsonPath, 'utf8'));
        const spritePath = path.join(petsDir, d.name, meta.spritesheetPath || 'spritesheet.webp');
        const contactPath = path.join(petsDir, d.name, 'contact-sheet.png');
        results.push({
          id: meta.id || d.name,
          displayName: meta.displayName || d.name,
          description: meta.description || '',
          spritesheetPath: fs.existsSync(spritePath) ? spritePath : null,
          contactSheetPath: fs.existsSync(contactPath) ? contactPath : null,
        });
      } catch {}
    }
  } catch {}
  return results;
}

function fileToDataUrl(filePath) {
  if (!filePath || !fs.existsSync(filePath)) return null;
  const ext = path.extname(filePath).toLowerCase().replace('.', '');
  const mime = ext === 'jpg' ? 'image/jpeg' : ext === 'svg' ? 'image/svg+xml' : `image/${ext || 'png'}`;
  const b64 = fs.readFileSync(filePath).toString('base64');
  return `data:${mime};base64,${b64}`;
}

function sendHostCommand(obj) {
  if (panelHostProcess && panelHostProcess.stdin && !panelHostProcess.stdin.destroyed) {
    try {
      panelHostProcess.stdin.write(JSON.stringify(obj) + '\n');
    } catch {}
  }
}

function sendPanelEvent(eventName, payload) {
  const data = payload === undefined ? '{}' : JSON.stringify(payload);
  const frame = `event: ${eventName}\ndata: ${data}\n\n`;
  for (const res of sseClients) {
    try {
      res.write(frame);
    } catch {
      sseClients.delete(res);
    }
  }
}

function getDisplayWorkArea(petRect = lastPetRect) {
  if (monitors.length > 0) {
    let m = monitors[0];
    if (petRect) {
      const cx = petRect.x + petRect.width / 2;
      const cy = petRect.y + petRect.height / 2;
      const hit = monitors.find(
        (item) => cx >= item.x && cx <= item.x + item.width && cy >= item.y && cy <= item.y + item.height
      );
      if (hit) m = hit;
    }
    return { x: m.x, y: m.y, width: m.width, height: Math.max(200, m.height - 48) };
  }
  return { x: 0, y: 0, width: 1920, height: 1032 };
}

function computePanelPosition(petRect = lastPetRect) {
  const wa = getDisplayWorkArea(petRect);
  if (!petRect) {
    return {
      x: Math.round(wa.x + wa.width - PANEL_WIDTH - 28),
      y: Math.round(wa.y + wa.height - PANEL_HEIGHT - 28),
    };
  }
  let targetX = petRect.x - PANEL_WIDTH - 10;
  if (targetX < wa.x + 8) {
    targetX = petRect.x + petRect.width + 10;
  }
  targetX = Math.max(wa.x + 8, Math.min(targetX, wa.x + wa.width - PANEL_WIDTH - 8));

  let targetY = petRect.y + petRect.height - PANEL_HEIGHT;
  targetY = Math.max(wa.y + 8, Math.min(targetY, wa.y + wa.height - PANEL_HEIGHT - 8));
  return { x: Math.round(targetX), y: Math.round(targetY) };
}

function showPanel(petRect) {
  const pos = computePanelPosition(petRect || lastPetRect);
  panelVisible = true;
  sendHostCommand({ cmd: 'show', x: pos.x, y: pos.y });
  sendPanelEvent('panel-shown');
}

function hidePanel() {
  panelVisible = false;
  sendHostCommand({ cmd: 'hide' });
}

function positionPanelNearPet(petRect = lastPetRect) {
  const pos = computePanelPosition(petRect);
  sendHostCommand({ cmd: 'move', x: pos.x, y: pos.y });
}

function togglePanel(petRect) {
  if (panelVisible) {
    hidePanel();
  } else {
    showPanel(petRect);
  }
}

function openPetSettings(petRect) {
  showPanel(petRect);
  sendPanelEvent('open-pet-settings');
}

// Never rejects: a failed DB read (locked / missing / mid-migration) must not crash the
// process via an unhandled rejection, since many callers fire-and-forget this function.
async function broadcastDashboardData(range = currentRange) {
  currentRange = range || currentRange;
  let data;
  try {
    data = await readDashboardData({ range: currentRange });
  } catch (err) {
    data = { ok: false, error: `读取用量数据失败: ${err?.message || String(err)}` };
  }
  sendPanelEvent('dashboard-updated', data);
  return data;
}

async function safeReadDashboardData(opts) {
  try {
    return await readDashboardData(opts);
  } catch {
    return null;
  }
}

const LIVE_CACHE_OK_TTL_MS = 2 * 60 * 1000;
const LIVE_CACHE_FAIL_TTL_MS = 5 * 60 * 1000;
const inFlightPetLive = {};

function isLiveCacheFresh(entry) {
  if (!entry) return false;
  const ttl = entry.live?.ok ? LIVE_CACHE_OK_TTL_MS : LIVE_CACHE_FAIL_TTL_MS;
  return Date.now() - entry.ts < ttl;
}

// Fetch live quota without blocking the /pet-summary response (the pet polls it
// synchronously on its UI thread). Failures are cached too, so a broken token or a
// missing agy CLI is retried every few minutes instead of on every 1.5 s poll.
function refreshPetLiveQuotaInBackground(providerId, appType) {
  const key = `${appType}::${providerId}`;
  if (inFlightPetLive[key]) return inFlightPetLive[key];
  inFlightPetLive[key] = fetchLiveUsageForProvider(providerId, appType)
    .then((live) => {
      cachedPetLiveQuota[key] = { ts: Date.now(), live: live || { ok: false, error: 'empty result' } };
    })
    .catch((err) => {
      cachedPetLiveQuota[key] = { ts: Date.now(), live: { ok: false, error: err?.message || String(err) } };
    })
    .finally(() => {
      delete inFlightPetLive[key];
    });
  return inFlightPetLive[key];
}

function clearAgyQuotaCache() {
  for (const k of Object.keys(cachedPetLiveQuota)) {
    if (k.startsWith('agy::') || k === 'gemini::gemini-official') {
      delete cachedPetLiveQuota[k];
    }
  }
}

async function refreshAllDataWithAgyCli() {
  cachedPetLiveQuota = {};
  const data = await broadcastDashboardData();
  const agySub = (data?.subscriptions || []).find((s) => s.appType === 'agy' && s.hasUsageScript);
  const providerId = agySub?.id || 'agy-official';
  try {
    const usage = await syncAgyQuotaViaCli();
    const res = { ok: true, providerId, appType: 'agy', fetchedAt: Date.now(), usage };
    cachedPetLiveQuota[`agy::${providerId}`] = { ts: Date.now(), live: res };
    broadcastDashboardData();
    sendPanelEvent('agy-quota-synced', res);
    return res;
  } catch (err) {
    const res = { ok: false, providerId, appType: 'agy', error: err?.message || String(err) };
    sendPanelEvent('agy-quota-synced', res);
    return res;
  }
}

function triggerAppQuotaSync(appId, { force = false } = {}) {
  if (!appId) return null;
  if (petHidden && !force) {
    pendingAppsWhileHidden.add(appId);
    return null;
  }
  if (inFlightAppQuotaSync[appId]) {
    return inFlightAppQuotaSync[appId];
  }
  const now = Date.now();
  if (!force && now - (lastAppQuotaSyncAt[appId] || 0) < QUOTA_SYNC_COOLDOWN_MS) {
    return null;
  }
  lastAppQuotaSyncAt[appId] = now;

  const task = (async () => {
    try {
      const data = await safeReadDashboardData({ range: currentRange });
      if (appId === 'agy') {
        const agySub = (data?.subscriptions || []).find((s) => s.appType === 'agy' && s.hasUsageScript);
        const providerId = agySub?.id || 'agy-official';
        try {
          const usage = await syncAgyQuotaViaCli();
          const res = { ok: true, providerId, appType: 'agy', fetchedAt: Date.now(), usage };
          cachedPetLiveQuota[`agy::${providerId}`] = { ts: Date.now(), live: res };
          broadcastDashboardData();
          sendPanelEvent('agy-quota-synced', res);
          return res;
        } catch (err) {
          const res = { ok: false, providerId, appType: 'agy', error: err?.message || String(err) };
          sendPanelEvent('agy-quota-synced', res);
          return res;
        }
      }

      const subs = data?.subscriptions || [];
      const matchedSub =
        subs.find((s) => s.appType === appId && s.hasUsageScript && s.isCurrent) ||
        subs.find((s) => s.appType === appId && s.hasUsageScript) ||
        (appId === 'claude' ? subs.find((s) => s.appType === 'claude-desktop' && s.hasUsageScript) : null);

      let providerId = matchedSub?.id || null;
      let targetApp = matchedSub?.appType || appId;
      if (!providerId) {
        const lq = data?.latestAppQuota;
        const lqApp = lq?.activeProviderAppType || lq?.appType;
        if (lq?.activeProviderSupportsLive && lq?.activeProviderId && lqApp === appId) {
          providerId = lq.activeProviderId;
          targetApp = lqApp;
        }
      }
      if (!providerId) return null;

      const live = await fetchLiveUsageForProvider(providerId, targetApp).catch(() => null);
      if (live) {
        cachedPetLiveQuota[`${targetApp}::${providerId}`] = { ts: Date.now(), live };
        broadcastDashboardData();
      }
      return live;
    } catch {
      return null;
    } finally {
      delete inFlightAppQuotaSync[appId];
    }
  })();

  inFlightAppQuotaSync[appId] = task;
  return task;
}

function handleSessionUpdate({ conversations } = {}) {
  const list = Array.isArray(conversations) ? conversations : [];
  if (!hasInitializedConvStates) {
    hasInitializedConvStates = true;
    for (const c of list) {
      if (c?.appId && c?.id) {
        knownConvStates.set(`${c.appId}:${c.id}`, {
          appId: c.appId,
          isThinking: Boolean(c.isThinking),
        });
      }
    }
    return;
  }

  const triggeredApps = new Set();
  for (const c of list) {
    if (!c?.appId || !c?.id) continue;
    const convKey = `${c.appId}:${c.id}`;
    const prev = knownConvStates.get(convKey);
    const isThinking = Boolean(c.isThinking);
    const isNewConv = !prev;
    const justFinished = Boolean(prev && prev.isThinking && !isThinking);
    // delete + set moves the key to the end, so eviction below drops the least recently seen
    knownConvStates.delete(convKey);
    knownConvStates.set(convKey, { appId: c.appId, isThinking });
    if (isNewConv || justFinished) {
      triggeredApps.add(c.appId);
    }
  }

  while (knownConvStates.size > 100) {
    const oldestKey = knownConvStates.keys().next().value;
    if (oldestKey === undefined) break;
    knownConvStates.delete(oldestKey);
  }

  for (const appId of triggeredApps) {
    if (petHidden) {
      pendingAppsWhileHidden.add(appId);
    } else {
      triggerAppQuotaSync(appId);
    }
  }
}

function formatMsShort(ms) {
  if (ms === null || ms === undefined) return '--';
  if (ms >= 1000) return `${(ms / 1000).toFixed(1)}s`;
  return `${Math.round(ms)}ms`;
}

function formatTokensShort(n) {
  const v = Number(n || 0);
  if (v >= 1000000) {
    const m = v === 1048576 ? 1 : v / 1e6;
    const rounded = Math.round(m * 10) / 10;
    return Number.isInteger(rounded) ? `${rounded}M` : `${rounded.toFixed(1)}M`;
  }
  if (v >= 1e3) return `${Math.round(v / 1e3)}K`;
  return String(v);
}

function resolveActiveHarness(lq, conversations, sessions) {
  const c0 = Array.isArray(conversations) && conversations.length ? conversations[0] : null;
  if (c0 && (c0.isThinking || c0.isWaitingAnswer) && c0.appId) {
    return c0.appId;
  }
  if (lq && lq.appType) {
    return lq.appType;
  }
  if (c0 && c0.appId) {
    return c0.appId;
  }
  const running = Array.isArray(sessions) ? sessions.find((s) => s.running) : null;
  if (running && running.id) {
    return running.id;
  }
  return 'default';
}

async function buildPetSummaryPayload(fgApp = null) {
  const validHarnesses = new Set(['agy', 'codex', 'claude', 'claude-desktop']);
  if (fgApp && validHarnesses.has(fgApp)) {
    lastForegroundHarness = fgApp;
    manualSelectedApp = null;
  }
  const preferredApp = manualSelectedApp || lastForegroundHarness || null;

  const sessions = getActiveSessions();
  let conversations = getLiveConversations();
  if (preferredApp && Array.isArray(conversations) && conversations.length > 1) {
    const matchFn = (c) =>
      c.appId === preferredApp ||
      (preferredApp === 'claude-desktop' && c.appId === 'claude') ||
      (preferredApp === 'claude' && c.appId === 'claude-desktop');
    const idx = conversations.findIndex(matchFn);
    if (idx > 0 && !conversations[0]?.isWaitingAnswer) {
      const target = conversations[idx];
      conversations = [target, ...conversations.slice(0, idx), ...conversations.slice(idx + 1)];
    }
  }
  const formattedConversations = Array.isArray(conversations)
    ? conversations.map((c) => {
        const used = Number(c.contextTokens || 0);
        const max = Number(c.maxContextTokens || 0);
        const contextText =
          used > 0
            ? max > 0
              ? `${formatTokensShort(used)}/${formatTokensShort(max)}`
              : formatTokensShort(used)
            : '';
        return { ...c, contextText };
      })
    : [];
  const isHarnessThinking = Boolean(formattedConversations[0]?.isThinking);
  const data = await safeReadDashboardData({ range: 'today', preferredApp });
  if (!data || !data.ok) {
    return {
      ok: false,
      appType: null,
      activeHarness: resolveActiveHarness(null, formattedConversations, sessions),
      isHarnessThinking,
      petConfigVersion,
      appLabel: '未连接',
      primaryText: '--',
      secondaryText: '未找到 DB',
      latencyText: '--',
      percent: null,
      sessions,
      conversations: formattedConversations,
      notice: preheatManager ? preheatManager.getActiveNotice() : null,
    };
  }

  const lq = data.latestAppQuota;
  if (!lq) {
    return {
      ok: true,
      appType: null,
      activeHarness: resolveActiveHarness(null, formattedConversations, sessions),
      isHarnessThinking,
      petConfigVersion,
      appLabel: 'CC Switch',
      primaryText: `${data.summary.totalRequests} 次`,
      secondaryText: `${data.summary.subscriptionCount} 订阅`,
      latencyText: `首字 ${formatMsShort(data.summary.avgTtftMs)}`,
      percent: null,
      sessions,
      conversations: formattedConversations,
      notice: preheatManager ? preheatManager.getActiveNotice() : null,
    };
  }

  const buildWindowPayload = (win, prefix, fallbackWindowMs, preferRemaining = false) => {
    if (!win) return null;
    const usedPercent = win.usedPercent !== undefined && win.usedPercent !== null
      ? Number(win.usedPercent)
      : win.remainingPercent !== undefined && win.remainingPercent !== null
        ? Math.max(0, Math.round((100 - Number(win.remainingPercent)) * 10) / 10)
        : null;
    const remainingPercent = win.remainingPercent !== undefined && win.remainingPercent !== null
      ? Number(win.remainingPercent)
      : usedPercent !== null
        ? Math.max(0, Math.round((100 - usedPercent) * 10) / 10)
        : null;
    const windowMs = win.windowMs || fallbackWindowMs || null;
    const paceInfo = usedPercent !== null
      ? computeWindowPace({ usedPercent, resetsAt: win.resetsAt, windowMs })
      : null;
    const displayText = usedPercent === null
      ? `${prefix} --`
      : preferRemaining && remainingPercent !== null
        ? `${prefix} 剩${remainingPercent}%`
        : `${prefix} ${usedPercent}%`;
    return {
      label: prefix,
      displayText,
      usedPercent,
      remainingPercent,
      resetsAt: win.resetsAt || null,
      resetText: formatResetBrief(win.resetsAt, usedPercent),
      windowMs,
      timePercent: paceInfo ? paceInfo.timePercent : null,
      pace: paceInfo ? paceInfo.status : null,
      paceLabel: paceInfo ? paceInfo.label : '',
    };
  };

  let quota5h = {
    label: '5h',
    displayText: '5h 等待更新',
    usedPercent: null,
    remainingPercent: null,
    resetsAt: null,
    resetText: '',
    windowMs: 5 * 3600 * 1000,
    timePercent: null,
    pace: null,
    paceLabel: '',
  };
  let quotaWeekly = {
    label: '周',
    displayText: '周 等待更新',
    usedPercent: null,
    remainingPercent: null,
    resetsAt: null,
    resetText: '',
    windowMs: 7 * 86400 * 1000,
    timePercent: null,
    pace: null,
    paceLabel: '',
  };
  let primaryText = quota5h.displayText;
  let secondaryText = quotaWeekly.displayText;
  let percent = null;

  if (lq.appType === 'codex' && (lq.codexRateLimits?.primary || lq.codexRateLimits?.secondary)) {
    const wins = [lq.codexRateLimits.primary, lq.codexRateLimits.secondary].filter(Boolean);
    const w5h = wins.find((w) => (w.windowMs && w.windowMs <= 12 * 3600 * 1000) || /5h|5小时/i.test(w.label)) || wins[0];
    const wCycle = wins.find((w) => w !== w5h && ((w.windowMs && w.windowMs >= 3 * 86400 * 1000) || /周|7d|weekly/i.test(w.label))) || wins.find((w) => w !== w5h);
    if (w5h) quota5h = buildWindowPayload(w5h, '5h', 5 * 3600 * 1000, false);
    if (wCycle) quotaWeekly = buildWindowPayload(wCycle, '周', 7 * 86400 * 1000, false);
    primaryText = quota5h.displayText;
    secondaryText = quotaWeekly.displayText;
    percent = quota5h.usedPercent;
  } else if (lq.appType === 'agy' && lq.agyQuota) {
    const q5 = lq.agyQuota.fiveHour;
    const qw = lq.agyQuota.weekly;
    if (q5) quota5h = buildWindowPayload(q5, '5h', 5 * 3600 * 1000, true);
    if (qw) quotaWeekly = buildWindowPayload(qw, '周', 7 * 86400 * 1000, true);
    primaryText = quota5h.displayText;
    secondaryText = quotaWeekly.displayText;
    percent = quota5h.usedPercent ?? lq.agyQuota.usedPercent ?? null;
  } else if (lq.activeProviderSupportsLive && lq.activeProviderId) {
    const targetApp = lq.activeProviderAppType || lq.appType;
    const cacheKey = `${targetApp}::${lq.activeProviderId}`;
    if (!isLiveCacheFresh(cachedPetLiveQuota[cacheKey])) {
      // Don't await: answer now with the (possibly stale) cache; fresh data shows on a later poll
      refreshPetLiveQuotaInBackground(lq.activeProviderId, targetApp);
    }
    const live = cachedPetLiveQuota[cacheKey]?.live;
    if (live?.ok && (live.usage?.kind === 'gemini_oauth' || live.usage?.kind === 'agy_statusline') && live.usage.remainingPercent !== null) {
      if (live.usage.fiveHour) quota5h = buildWindowPayload(live.usage.fiveHour, '5h', 5 * 3600 * 1000, true);
      if (live.usage.weekly) quotaWeekly = buildWindowPayload(live.usage.weekly, '周', 7 * 86400 * 1000, true);
      primaryText = quota5h.displayText;
      secondaryText = quotaWeekly.displayText;
      percent = quota5h.usedPercent ?? live.usage.usedPercent ?? null;
    } else if (live?.ok && Array.isArray(live.usage?.windows) && live.usage.windows.length) {
      const w5h = live.usage.windows.find((w) => /5小时|5h/i.test(w.label) || (w.windowMs && w.windowMs <= 12 * 3600 * 1000)) || live.usage.windows[0];
      const wCycle = live.usage.windows.find((w) => w !== w5h && (/周|周期|7d|weekly/i.test(w.label) || (w.windowMs && w.windowMs >= 3 * 86400 * 1000)));
      if (w5h) quota5h = buildWindowPayload(w5h, '5h', 5 * 3600 * 1000, false);
      if (wCycle) quotaWeekly = buildWindowPayload(wCycle, '周', 7 * 86400 * 1000, false);
      primaryText = quota5h.displayText;
      secondaryText = quotaWeekly.displayText;
      percent = quota5h.usedPercent ?? live.usage.usedPercent ?? null;
    } else if (live && !live.ok) {
      // Show why the live quota is missing instead of silently falling back to request counts
      const reason = String(live.error || '未知错误').replace(/\s+/g, ' ').trim();
      quota5h = { ...quota5h, displayText: '5h 额度获取失败', resetText: reason.length > 22 ? `${reason.slice(0, 21)}…` : reason };
      primaryText = quota5h.displayText;
    }
  }

  const latencyText = lq.latestTtftMs !== null ? `首字 ${formatMsShort(lq.latestTtftMs)}` : `${lq.req5h}次`;

  return {
    ok: true,
    appType: lq.appType || null,
    activeHarness: resolveActiveHarness(lq, formattedConversations, sessions),
    isHarnessThinking,
    petConfigVersion,
    appLabel: lq.appLabel || lq.appType,
    primaryText,
    secondaryText,
    quota5h,
    quotaWeekly,
    latencyText,
    percent,
    sessions,
    conversations: formattedConversations,
    notice: preheatManager ? preheatManager.getActiveNotice() : null,
  };
}

function readJsonBody(req) {
  return new Promise((resolve) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      try {
        const raw = Buffer.concat(chunks).toString('utf8');
        resolve(raw ? JSON.parse(raw) : {});
      } catch {
        resolve({});
      }
    });
    req.on('error', () => resolve({}));
  });
}

function sendJson(res, status, obj) {
  res.writeHead(status, { 'Content-Type': 'application/json; charset=utf-8' });
  res.end(JSON.stringify(obj));
}

async function handleApiRoute(pathname, body) {
  switch (pathname) {
    case '/api/get-dashboard-data':
      return broadcastDashboardData(body?.range || currentRange);
    case '/api/fetch-live-usage': {
      const { providerId, appType } = body || {};
      const res = await fetchLiveUsageForProvider(providerId, appType);
      if (res?.ok && (appType === 'agy' || res.usage?.kind === 'agy_statusline')) {
        clearAgyQuotaCache();
        cachedPetLiveQuota[`${appType}::${providerId}`] = { ts: Date.now(), live: res };
        broadcastDashboardData();
      }
      return res;
    }
    case '/api/set-pet-app': {
      const appId = body?.appId;
      manualSelectedApp = appId && appId !== 'all' ? String(appId) : null;
      if (manualSelectedApp) {
        lastForegroundHarness = null;
      }
      return { ok: true, appId: manualSelectedApp };
    }
    case '/api/toggle-panel':
      togglePanel();
      return { ok: true };
    case '/api/hide-panel':
      hidePanel();
      return { ok: true };
    case '/api/get-pet-config':
      return { config: loadPetConfig(), codexPets: listCodexPets() };
    case '/api/pick-pet-image':
      return pickPetImageNative();
    case '/api/read-file-as-data-url': {
      // Only the Codex pet packs are read through this route; refuse any other path
      const petsRoot = path.resolve(os.homedir(), '.codex', 'pets') + path.sep;
      const requested = path.resolve(String(body?.filePath || ''));
      const isImage = /\.(png|jpe?g|webp|gif)$/i.test(requested);
      if (!isImage || !requested.toLowerCase().startsWith(petsRoot.toLowerCase())) {
        return { _forbidden: true };
      }
      return fileToDataUrl(requested);
    }
    case '/api/save-custom-pet': {
      // Same contract as the Rust backend: `frames` = idle loop, `states.<action>` = per-action frames
      // (an empty list clears that action). `keepIdle` / `keepStates` carry over what is already on disk,
      // so one action (or one transition clip) can be replaced without wiping the others.
      const dir = getCustomPetDir();
      fs.mkdirSync(dir, { recursive: true });
      const keepIdle = Boolean(body?.keepIdle);
      const keepStates = Boolean(body?.keepStates);
      const current = keepIdle || keepStates ? loadPetConfig() : null;
      const currentIsCustom = current?.mode === 'custom';
      const decode = (item) => {
        const m = String(item || '').match(/^data:image\/[\w.+-]+;base64,(.+)$/);
        return m ? Buffer.from(m[1], 'base64') : null;
      };
      const safeName = (n) => String(n || '').replace(/[^A-Za-z0-9_-]/g, '');
      // Invalid / unreadable frames are skipped but keep their index in the file name.
      const decodeAll = (items) => (Array.isArray(items) ? items : [])
        .map((item, idx) => ({ idx, buf: decode(item) }))
        .filter((f) => f.buf);
      const readAll = (paths) => (Array.isArray(paths) ? paths : [])
        .map((p, idx) => { try { return { idx, buf: fs.readFileSync(p) }; } catch { return null; } })
        .filter(Boolean);
      const fpsOf = (v) => (Number(v) > 0 ? Number(v) : null);

      // Everything is read into memory before any managed file is replaced.
      let idle = decodeAll(body?.frames);
      const keptIdle = keepIdle && idle.length === 0 && currentIsCustom;
      if (keptIdle) idle = readAll(current.framePaths);
      const named = body?.states && typeof body.states === 'object' ? body.states : {};
      const states = new Map();
      for (const [raw, val] of Object.entries(named)) {
        const n = safeName(raw);
        const frames = decodeAll(val?.frames);
        if (n && frames.length) states.set(n, { frames, fps: fpsOf(val?.fps) });
      }
      if (keepStates && currentIsCustom && current.states && typeof current.states === 'object') {
        for (const [raw, val] of Object.entries(current.states)) {
          const n = safeName(raw);
          if (!n || Object.prototype.hasOwnProperty.call(named, raw) || states.has(n)) continue;
          const frames = readAll(val?.framePaths);
          if (frames.length) states.set(n, { frames, fps: fpsOf(val?.fps) });
        }
      }

      for (const f of fs.readdirSync(dir)) {
        if (/^frame_\d+\.png$/.test(f) || /^state_.+\.png$/.test(f)) {
          try { fs.unlinkSync(path.join(dir, f)); } catch {}
        }
      }
      const framePaths = idle.map(({ idx, buf }) => {
        const outPath = path.join(dir, `frame_${idx}.png`);
        fs.writeFileSync(outPath, buf);
        return outPath;
      });
      const statesOut = {};
      for (const [n, st] of states) {
        const paths = st.frames.map(({ idx, buf }) => {
          const outPath = path.join(dir, `state_${n}_${idx}.png`);
          fs.writeFileSync(outPath, buf);
          return outPath;
        });
        statesOut[n] = st.fps ? { framePaths: paths, fps: st.fps } : { framePaths: paths };
      }
      const hasAny = framePaths.length > 0 || states.size > 0;
      const cfg = {
        mode: hasAny ? 'custom' : 'default',
        name: body?.name || (keptIdle && current.name) || '自定义宠物',
        framePaths,
        fps: (keptIdle && fpsOf(current.fps)) || fpsOf(body?.fps) || 7,
      };
      if (states.size) cfg.states = statesOut;
      savePetConfig(cfg);
      petConfigVersion += 1;
      ensureWpfPetRunning();
      return cfg;
    }
    case '/api/reset-default-pet': {
      const cfg = { mode: 'default', name: '默认赛博小猫', framePaths: [], fps: 7 };
      savePetConfig(cfg);
      petConfigVersion += 1;
      ensureWpfPetRunning();
      return cfg;
    }
    case '/api/restart-pet':
      startWpfPet();
      return { ok: true };
    case '/api/check-login': {
      const deep = Boolean(body?.deep);
      // Keep the result of a recent online check instead of downgrading it to a local-only one
      if (!deep && lastLoginCheck?.deep && Date.now() - lastLoginCheck.checkedAt < 5 * 60 * 1000) {
        return lastLoginCheck;
      }
      return runLoginCheck(deep);
    }
    case '/api/get-app-settings':
      return { openAtLogin: getOpenAtLogin() };
    case '/api/set-open-at-login': {
      const enabled = Boolean(body?.enabled);
      setOpenAtLogin(enabled);
      refreshTrayState();
      return { ok: true, openAtLogin: enabled };
    }
    case '/api/get-preheat-config':
      return preheatManager ? preheatManager.getFullPayload(false) : { ok: false, targets: [] };
    case '/api/set-preheat-config':
      return preheatManager ? preheatManager.updateTargetConfig(body?.key, body || {}) : { ok: false, error: '预热模块未初始化' };
    case '/api/preheat-now':
      return preheatManager ? preheatManager.preheatNow(body?.key) : { ok: false, error: '预热模块未初始化' };
    case '/api/redetect-preheat-targets':
      return preheatManager ? preheatManager.getFullPayload(true) : { ok: false, targets: [] };
    case '/api/quit-app':
      setTimeout(() => quitApp(), 60);
      return { ok: true };
    default:
      return null;
  }
}

function startBridgeServer() {
  return new Promise((resolve, reject) => {
    bridgeServer = http.createServer(async (req, res) => {
      try {
        await handleBridgeRequest(req, res);
      } catch (err) {
        try {
          if (!res.headersSent) {
            sendJson(res, 500, { ok: false, error: err?.message || String(err) });
          } else {
            res.end();
          }
        } catch {}
      }
    });

    let relaunchRetries = process.env.CC_PET_RELAUNCH === '1' ? 25 : 0;
    bridgeServer.on('error', (err) => {
      if (err && err.code === 'EADDRINUSE') {
        // Hot-reload relaunch: the old instance may still hold the port for a moment
        if (relaunchRetries > 0) {
          relaunchRetries -= 1;
          setTimeout(() => bridgeServer.listen(bridgePort, '127.0.0.1'), 200);
          return;
        }
        // Another instance is already running: toggle its panel and exit
        const req = http.get(`http://127.0.0.1:${bridgePort}/toggle-panel`, () => {
          process.exit(0);
        });
        req.on('error', () => process.exit(0));
        return;
      }
      reject(err);
    });

    bridgeServer.listen(bridgePort, '127.0.0.1', () => {
      delete process.env.CC_PET_RELAUNCH;
      resolve();
    });
  });
}

// Block requests that did not come from this app: other web pages open in a browser
// (CSRF via Sec-Fetch-Site / non-JSON POST) and DNS-rebinding hosts (Host header).
function isTrustedBridgeRequest(req, pathname) {
  const host = String(req.headers.host || '').toLowerCase();
  if (host !== `127.0.0.1:${bridgePort}` && host !== `localhost:${bridgePort}`) return false;
  const site = req.headers['sec-fetch-site'];
  if (site && site !== 'same-origin' && site !== 'none') return false;
  if (pathname.startsWith('/api/') && req.method === 'POST') {
    const ct = String(req.headers['content-type'] || '').toLowerCase();
    if (!ct.startsWith('application/json')) return false;
  }
  return true;
}

async function handleBridgeRequest(req, res) {
  {
      const u = new URL(req.url, `http://127.0.0.1:${bridgePort}`);
      if (!isTrustedBridgeRequest(req, u.pathname)) {
        res.writeHead(403);
        res.end();
        return;
      }
      if (u.pathname === '/panel.html' || u.pathname === '/') {
        const htmlPath = path.join(__dirname, '../renderer/panel.html');
        res.writeHead(200, {
          'Content-Type': 'text/html; charset=utf-8',
          'Cache-Control': 'no-store',
        });
        fs.createReadStream(htmlPath).pipe(res);
        return;
      }
      if (u.pathname.startsWith('/assets/')) {
        const rel = path.basename(u.pathname);
        const assetPath = path.join(__dirname, '../assets', rel);
        if (fs.existsSync(assetPath)) {
          const ext = path.extname(assetPath).toLowerCase();
          const mime = ext === '.png' ? 'image/png' : ext === '.ico' ? 'image/x-icon' : 'application/octet-stream';
          res.writeHead(200, { 'Content-Type': mime });
          fs.createReadStream(assetPath).pipe(res);
          return;
        }
      }
      if (u.pathname === '/api/events') {
        res.writeHead(200, {
          'Content-Type': 'text/event-stream; charset=utf-8',
          'Cache-Control': 'no-cache',
          'Connection': 'keep-alive',
        });
        res.write(':\n\n');
        sseClients.add(res);
        req.on('close', () => sseClients.delete(res));
        return;
      }
      if (u.pathname.startsWith('/api/') && req.method === 'POST') {
        try {
          const body = await readJsonBody(req);
          const result = await handleApiRoute(u.pathname, body);
          if (result && result._forbidden) {
            res.writeHead(403);
            res.end();
            return;
          }
          if (result === null && u.pathname !== '/api/read-file-as-data-url') {
            res.writeHead(404);
            res.end();
            return;
          }
          sendJson(res, 200, result);
        } catch (err) {
          sendJson(res, 500, { ok: false, error: err?.message || String(err) });
        }
        return;
      }
      if (u.pathname === '/pet-summary') {
        const fg = u.searchParams.get('fg') || null;
        const payload = await buildPetSummaryPayload(fg);
        sendJson(res, 200, payload);
        return;
      }
      if (u.pathname === '/toggle-panel') {
        const x = Number(u.searchParams.get('x'));
        const y = Number(u.searchParams.get('y'));
        const w = Number(u.searchParams.get('w'));
        const h = Number(u.searchParams.get('h'));
        if ([x, y, w, h].every(Number.isFinite) && w > 0 && h > 0) {
          lastPetRect = { x, y, width: w, height: h };
        }
        togglePanel(lastPetRect);
        sendJson(res, 200, { ok: true });
        return;
      }
      if (u.pathname === '/open-pet-settings') {
        const x = Number(u.searchParams.get('x'));
        const y = Number(u.searchParams.get('y'));
        const w = Number(u.searchParams.get('w'));
        const h = Number(u.searchParams.get('h'));
        if ([x, y, w, h].every(Number.isFinite) && w > 0 && h > 0) {
          lastPetRect = { x, y, width: w, height: h };
        }
        openPetSettings(lastPetRect);
        sendJson(res, 200, { ok: true });
        return;
      }
      if (u.pathname === '/restart-pet') {
        sendJson(res, 200, { ok: true });
        setTimeout(() => startWpfPet(), 60);
        return;
      }
      if (u.pathname === '/pet-visibility') {
        sendJson(res, 200, { hidden: petHidden, hotkey: activeToggleHotkey, hotkeyRegistered: toggleHotkeyRegistered });
        return;
      }
      if (u.pathname === '/hide-pet') {
        setPetHidden(true);
        sendJson(res, 200, { ok: true });
        return;
      }
      if (u.pathname === '/show-pet') {
        setPetHidden(false);
        sendJson(res, 200, { ok: true });
        return;
      }
      if (u.pathname === '/refresh-data') {
        refreshAllDataWithAgyCli().catch(() => {});
        sendJson(res, 200, { ok: true });
        return;
      }
      if (u.pathname === '/quit-app') {
        sendJson(res, 200, { ok: true });
        setTimeout(() => quitApp(), 60);
        return;
      }
      if (u.pathname === '/pet-moved') {
        const x = Number(u.searchParams.get('x'));
        const y = Number(u.searchParams.get('y'));
        const w = Number(u.searchParams.get('w'));
        const h = Number(u.searchParams.get('h'));
        const isRoam = u.searchParams.get('roam') === 'true' || u.searchParams.get('roam') === '1';
        if ([x, y, w, h].every(Number.isFinite) && w > 0 && h > 0) {
          lastPetRect = { x, y, width: w, height: h };
          if (panelVisible && !isRoam) {
            positionPanelNearPet(lastPetRect);
          }
        }
        sendJson(res, 200, { ok: true, panelVisible });
        return;
      }
      res.writeHead(404);
      res.end();
  }
}

function stopWpfPet() {
  if (wpfPetProcess && !wpfPetProcess.killed && wpfPetProcess.pid) {
    try {
      execFileSync('taskkill', ['/PID', String(wpfPetProcess.pid), '/T', '/F'], { windowsHide: true, stdio: 'ignore' });
    } catch {
      try { wpfPetProcess.kill(); } catch {}
    }
    wpfPetProcess = null;
  }
}

function setPetHidden(hidden) {
  const wasHidden = petHidden;
  petHidden = Boolean(hidden);
  if (petHidden) {
    if (panelVisible) {
      hidePanel();
    }
  } else {
    ensureWpfPetRunning();
    if (wasHidden) {
      if (pendingAppsWhileHidden.size > 0) {
        const appsToSync = Array.from(pendingAppsWhileHidden);
        pendingAppsWhileHidden.clear();
        for (const appId of appsToSync) {
          triggerAppQuotaSync(appId);
        }
      } else {
        safeReadDashboardData({ range: currentRange }).then((data) => {
          const activeApp = manualSelectedApp || data?.latestAppQuota?.appType || resolveActiveHarness(data?.latestAppQuota, getLiveConversations(), getActiveSessions());
          if (activeApp && Date.now() - (lastAppQuotaSyncAt[activeApp] || 0) > QUOTA_UNHIDE_STALE_MS) {
            triggerAppQuotaSync(activeApp);
          }
        });
      }
    }
  }
  refreshTrayState();
}

function togglePetVisibility() {
  if (!petHidden && (!wpfPetProcess || wpfPetProcess.killed)) {
    setPetHidden(false);
    return;
  }
  setPetHidden(!petHidden);
}

function startWpfPet() {
  petHidden = false;
  refreshTrayState();
  stopWpfPet();
  if (HEADLESS) return;
  const scriptPath = path.join(__dirname, '../pet/cc-pet.ps1');
  const petCfgPath = getPetConfigPath();
  const proc = spawn(
    'powershell.exe',
    [
      '-NoProfile',
      '-ExecutionPolicy',
      'Bypass',
      '-WindowStyle',
      'Hidden',
      '-File',
      scriptPath,
      '-Port',
      String(bridgePort),
      '-PetConfigPath',
      petCfgPath,
    ],
    {
      windowsHide: true,
      stdio: 'ignore',
    }
  );
  wpfPetProcess = proc;
  proc.on('exit', () => {
    if (wpfPetProcess === proc) {
      wpfPetProcess = null;
    }
  });
}

function ensureWpfPetRunning() {
  if (!wpfPetProcess || wpfPetProcess.killed) {
    startWpfPet();
  }
}

function startWatchingDb() {
  const dbPath = getDefaultDbPath();
  const dbDir = path.dirname(dbPath);
  if (fs.existsSync(dbDir)) {
    let debounceTimer = null;
    try {
      dbWatcher = fs.watch(dbDir, (_event, filename) => {
        if (filename && !filename.startsWith('cc-switch.db')) return;
        clearTimeout(debounceTimer);
        debounceTimer = setTimeout(() => {
          broadcastDashboardData();
        }, 600);
      });
    } catch {
      // Fallback to polling if fs.watch fails
    }
  }
  const agyDir = path.join(os.homedir(), '.gemini', 'antigravity-cli');
  if (fs.existsSync(agyDir)) {
    let agyDebounce = null;
    try {
      const w = fs.watch(agyDir, (_event, filename) => {
        if (filename && filename !== 'cc-pet-quota.json') return;
        clearTimeout(agyDebounce);
        agyDebounce = setTimeout(() => {
          clearAgyQuotaCache();
          broadcastDashboardData();
        }, 400);
      });
      codeWatchers.push(w);
    } catch {
      // ignore watch error
    }
  }
  refreshTimer = setInterval(() => {
    broadcastDashboardData();
  }, 15000);

  // Periodically re-query Antigravity quota via `agy -p /usage`; otherwise the
  // cached value only changes when the agy statusline runs or on manual refresh.
  if (fs.existsSync(agyDir)) {
    if (agyQuotaSyncTimer) clearInterval(agyQuotaSyncTimer);
    syncAgyQuotaIfStale();
    agyQuotaSyncTimer = setInterval(syncAgyQuotaIfStale, AGY_QUOTA_SYNC_INTERVAL_MS);
  }
}

async function syncAgyQuotaIfStale() {
  if (agyQuotaSyncInFlight) return;
  const quotaFile = path.join(os.homedir(), '.gemini', 'antigravity-cli', 'cc-pet-quota.json');
  try {
    const updatedAt = JSON.parse(fs.readFileSync(quotaFile, 'utf8'))?.updatedAt;
    if (typeof updatedAt === 'number' && Date.now() - updatedAt < AGY_QUOTA_SYNC_INTERVAL_MS) return;
  } catch {
    // missing or unreadable cache: sync
  }
  agyQuotaSyncInFlight = true;
  try {
    await syncAgyQuotaViaCli();
    clearAgyQuotaCache();
    broadcastDashboardData();
  } catch {
    // keep the previous value on failure
  } finally {
    agyQuotaSyncInFlight = false;
  }
}

function startCodeHotReload() {
  const mainDir = path.join(__dirname);
  const rendererDir = path.join(__dirname, '../renderer');
  const petDir = path.join(__dirname, '../pet');
  let mainTimer = null;
  let rendererTimer = null;
  let petTimer = null;

  try {
    codeWatchers.push(
      fs.watch(mainDir, { persistent: false }, (_event, filename) => {
        if (!filename || !filename.endsWith('.js')) return;
        clearTimeout(mainTimer);
        mainTimer = setTimeout(() => {
          relaunchApp();
        }, 450);
      })
    );
  } catch {}

  try {
    codeWatchers.push(
      fs.watch(rendererDir, { persistent: false }, (_event, filename) => {
        if (!filename) return;
        clearTimeout(rendererTimer);
        rendererTimer = setTimeout(() => {
          sendHostCommand({ cmd: 'reload' });
        }, 250);
      })
    );
  } catch {}

  try {
    codeWatchers.push(
      fs.watch(petDir, { persistent: false }, (_event, filename) => {
        if (!filename || !filename.endsWith('.ps1')) return;
        clearTimeout(petTimer);
        petTimer = setTimeout(() => {
          startWpfPet();
        }, 350);
      })
    );
  } catch {}
}

function getOpenAtLogin() {
  if (AUTOSTART_FILE) return fs.existsSync(AUTOSTART_FILE);
  if (process.platform !== 'win32') return false;
  try {
    execFileSync('reg.exe', ['query', RUN_REG_KEY, '/v', RUN_REG_NAME], { windowsHide: true, stdio: 'ignore' });
    return true;
  } catch {
    return false;
  }
}

function setOpenAtLogin(enabled) {
  if (AUTOSTART_FILE) {
    try {
      if (enabled) fs.writeFileSync(AUTOSTART_FILE, 'on', 'utf8');
      else fs.rmSync(AUTOSTART_FILE, { force: true });
    } catch {}
    return;
  }
  if (process.platform !== 'win32') return;
  try {
    if (enabled) {
      const vbsPath = path.resolve(__dirname, '../../start-pet.vbs');
      const cmdValue = `wscript.exe "${vbsPath}"`;
      execFileSync('reg.exe', ['add', RUN_REG_KEY, '/v', RUN_REG_NAME, '/t', 'REG_SZ', '/d', cmdValue, '/f'], {
        windowsHide: true,
        stdio: 'ignore',
      });
    } else {
      execFileSync('reg.exe', ['delete', RUN_REG_KEY, '/v', RUN_REG_NAME, '/f'], {
        windowsHide: true,
        stdio: 'ignore',
      });
    }
  } catch {}
}

function refreshTrayState() {
  sendHostCommand({
    cmd: 'tray-state',
    petHidden,
    hotkey: activeToggleHotkey,
    openAtLogin: getOpenAtLogin(),
  });
}

function pickPetImageNative() {
  return new Promise((resolve) => {
    const psScript = [
      'Add-Type -AssemblyName System.Windows.Forms',
      '$dlg = New-Object System.Windows.Forms.OpenFileDialog',
      '$dlg.Title = "选择自定义宠物图片或 Codex 精灵图"',
      '$dlg.Filter = "图片文件 (*.png;*.jpg;*.jpeg;*.webp;*.gif)|*.png;*.jpg;*.jpeg;*.webp;*.gif"',
      '$form = New-Object System.Windows.Forms.Form',
      '$form.TopMost = $true',
      '$res = $dlg.ShowDialog($form)',
      'if ($res -eq [System.Windows.Forms.DialogResult]::OK) { [Console]::Out.Write($dlg.FileName) }',
    ].join('; ');
    const proc = spawn(
      'powershell.exe',
      ['-NoProfile', '-STA', '-WindowStyle', 'Hidden', '-Command', psScript],
      { windowsHide: true }
    );
    const chunks = [];
    proc.stdout.on('data', (c) => chunks.push(c));
    proc.on('close', () => {
      const fp = Buffer.concat(chunks).toString('utf8').trim();
      if (!fp || !fs.existsSync(fp)) {
        resolve({ canceled: true });
        return;
      }
      resolve({
        canceled: false,
        filePath: fp,
        fileName: path.basename(fp),
        dataUrl: fileToDataUrl(fp),
      });
    });
    proc.on('error', () => resolve({ canceled: true }));
  });
}

function startPanelHost() {
  if (HEADLESS) return;
  if (!fs.existsSync(PANEL_HOST_EXE)) {
    console.error('panel-host.exe not found at:', PANEL_HOST_EXE);
    return;
  }
  const args = [
    '--url',
    `http://127.0.0.1:${bridgePort}/panel.html`,
    '--width',
    String(PANEL_WIDTH),
    '--height',
    String(PANEL_HEIGHT),
  ];
  if (fs.existsSync(APP_ICON_ICO)) {
    args.push('--icon', APP_ICON_ICO);
  }
  const proc = spawn(PANEL_HOST_EXE, args, {
    windowsHide: true,
    stdio: ['pipe', 'pipe', 'ignore'],
  });
  panelHostProcess = proc;
  // A write racing with the host's exit emits EPIPE asynchronously; without a listener
  // that becomes an uncaught exception and kills the main process.
  proc.stdin.on('error', () => {});
  proc.on('error', () => {});

  const rl = readline.createInterface({ input: proc.stdout });
  rl.on('line', (line) => {
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      return;
    }
    if (msg.event === 'ready') {
      if (Array.isArray(msg.monitors) && msg.monitors.length > 0) {
        monitors = msg.monitors;
      }
      if (msg.hotkey) activeToggleHotkey = msg.hotkey;
      toggleHotkeyRegistered = Boolean(msg.hotkeyRegistered);
      refreshTrayState();
    } else if (msg.event === 'tray-click') {
      togglePanel();
    } else if (msg.event === 'hotkey') {
      togglePetVisibility();
    } else if (msg.event === 'tray-menu') {
      switch (msg.id) {
        case 'open-panel':
          showPanel(lastPetRect);
          break;
        case 'toggle-pet':
          togglePetVisibility();
          break;
        case 'restart-pet':
          startWpfPet();
          break;
        case 'refresh':
          refreshAllDataWithAgyCli().catch(() => {});
          break;
        case 'toggle-login':
          setOpenAtLogin(!getOpenAtLogin());
          refreshTrayState();
          break;
        case 'quit':
          quitApp();
          break;
      }
    }
  });

  proc.on('exit', () => {
    if (panelHostProcess !== proc) return;
    panelHostProcess = null;
    panelVisible = false;
    if (isQuitting) return;
    // The host owns the panel and the tray icon: bring it back if it died,
    // but give up if it keeps crashing so we don't spin.
    const now = Date.now();
    panelHostRestarts = panelHostRestarts.filter((t) => now - t < 60000);
    if (panelHostRestarts.length >= 5) {
      console.error('panel-host.exe keeps exiting; not restarting it again');
      return;
    }
    panelHostRestarts.push(now);
    setTimeout(() => {
      if (!isQuitting && !panelHostProcess) startPanelHost();
    }, 1500);
  });
}

let panelHostRestarts = [];

function cleanupResources() {
  stopSessionPolling();
  stopWpfPet();
  if (panelHostProcess && !panelHostProcess.killed) {
    sendHostCommand({ cmd: 'quit' });
    try {
      setTimeout(() => {
        if (panelHostProcess && !panelHostProcess.killed) {
          try { panelHostProcess.kill(); } catch {}
        }
      }, 200);
    } catch {}
  }
  if (bridgeServer) {
    try { bridgeServer.close(); } catch {}
  }
  if (dbWatcher) {
    try { dbWatcher.close(); } catch {}
  }
  for (const w of codeWatchers) {
    try { w.close(); } catch {}
  }
  codeWatchers = [];
  if (refreshTimer) clearInterval(refreshTimer);
  if (agyQuotaSyncTimer) clearInterval(agyQuotaSyncTimer);
  if (diagTimer) clearInterval(diagTimer);
  if (preheatManager) preheatManager.stop();
}

function quitApp() {
  if (isQuitting) return;
  isQuitting = true;
  cleanupResources();
  setTimeout(() => process.exit(0), 250);
}

function relaunchApp() {
  if (isQuitting) return;
  isQuitting = true;
  cleanupResources();
  const child = spawn(process.execPath, [__filename], {
    detached: true,
    windowsHide: true,
    stdio: 'ignore',
    env: { ...process.env, CC_PET_RELAUNCH: '1' },
  });
  child.unref();
  setTimeout(() => process.exit(0), 250);
}

// Last line of defence: log instead of letting Node terminate the app
process.on('unhandledRejection', (err) => {
  console.error('Unhandled rejection:', err);
});

process.on('SIGINT', () => quitApp());
process.on('SIGTERM', () => quitApp());

async function bootstrap() {
  await startBridgeServer();
  startPanelHost();
  startSessionPolling(3000, handleSessionUpdate);
  startWpfPet();
  startWatchingDb();
  if (!HEADLESS) startCodeHotReload();
  preheatManager = createPreheatManager({
    userDataDir: getUserDataDir(),
    onStatusChange: (payload) => sendPanelEvent('preheat-status', payload),
    onQuotaRefreshed: (target) => {
      if (target?.key) delete cachedPetLiveQuota[target.key];
      broadcastDashboardData(currentRange).catch(() => {});
    },
  });
  preheatManager.start();
  // Create diag-request.txt in the project folder to get diag-claude-output.txt
  // (checked shortly after start, once process detection has run, then every 20 s)
  if (!HEADLESS) setTimeout(() => {
    try { runDiagIfRequested(); } catch {}
    diagTimer = setInterval(() => {
      try { runDiagIfRequested(); } catch {}
    }, 20000);
  }, 8000);
}

let diagTimer = null;

bootstrap().catch((err) => {
  console.error('Failed to start CC Pet:', err);
  process.exit(1);
});
