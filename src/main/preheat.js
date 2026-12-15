const fs = require('fs');
const path = require('path');
const os = require('os');
const { execFile } = require('child_process');
const {
  getProviderDbPath,
  openReadOnlyDb,
  queryAll,
  safeParseJson,
  detectLiveQuotaKind,
  extractProviderApiInfo,
  fetchLiveUsageForProvider,
  getAgyExecutableCandidates,
  execHiddenConsoleWin32,
  readDashboardData,
} = require('./ccSwitchReader');

const FIVE_HOURS_MS = 5 * 3600 * 1000;
const TICK_INTERVAL_MS = 60 * 1000;
const SLEEP_WAKE_THRESHOLD_MS = 2 * 60 * 1000;
const CLI_TIMEOUT_MS = 90 * 1000;
const POST_SEND_QUOTA_DELAY_MS = 30 * 1000;
const RETRY_INTERVAL_MS = 10 * 60 * 1000;
const MAX_RETRY_ATTEMPTS = 3;
const NOTICE_TTL_MS = 8000;

const DEFAULT_TARGET_CONFIG = {
  enabled: false,
  time: '06:00',
  cutoffTime: '10:00',
  days: [1, 2, 3, 4, 5],
};

function getDefaultUserDataDir() {
  const base = process.env.APPDATA || path.join(os.homedir(), 'AppData', 'Roaming');
  return path.join(base, 'cc-pet');
}

function getLocalDateStr(d = new Date()) {
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, '0');
  const day = String(d.getDate()).padStart(2, '0');
  return `${y}-${m}-${day}`;
}

function formatHHMM(d = new Date()) {
  const date = d instanceof Date ? d : new Date(d);
  return `${String(date.getHours()).padStart(2, '0')}:${String(date.getMinutes()).padStart(2, '0')}`;
}

function parseTimeToMinutes(hhmm) {
  const m = String(hhmm || '').trim().match(/^([01]\d|2[0-3]):([0-5]\d)$/);
  if (!m) return null;
  return Number(m[1]) * 60 + Number(m[2]);
}

function getNowMinutes(d = new Date()) {
  return d.getHours() * 60 + d.getMinutes();
}

function findFiveHourWindow(windows) {
  if (!Array.isArray(windows)) return null;
  return (
    windows.find((w) => Number(w?.windowMs) === FIVE_HOURS_MS) ||
    windows.find((w) => /5\s*h|5小时/i.test(String(w?.label || ''))) ||
    null
  );
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function isDeterministicError(errMsg) {
  const s = String(errMsg || '').toLowerCase();
  return (
    s.includes('enoent') ||
    s.includes('未找到') ||
    s.includes('not found') ||
    s.includes('not logged in') ||
    s.includes('未登录') ||
    s.includes('please run /login') ||
    s.includes('please login') ||
    s.includes('unauthorized') ||
    s.includes('401') ||
    s.includes('403') ||
    s.includes('invalid_api_key') ||
    s.includes('invalid api key') ||
    s.includes('authentication') ||
    s.includes('token expired') ||
    s.includes('auth')
  );
}

function summarizeErrorShort(err) {
  const raw = String(err?.message || err || '未知错误').trim();
  const lower = raw.toLowerCase();
  if (err?.code === 'ENOENT' || lower.includes('enoent')) return 'CLI 未安装';
  if (lower.includes('not logged in') || lower.includes('please run /login') || lower.includes('unauthorized') || lower.includes('401')) {
    return '未登录或认证失效';
  }
  if (lower.includes('403')) return '认证被拒绝 (403)';
  if (err?.killed || lower.includes('timeout') || lower.includes('timed out')) return '执行超时';
  if (lower.includes('429') || lower.includes('rate limit')) return '触发限流 (429)';
  const firstLine = raw.split(/\r?\n/)[0].trim();
  return firstLine.length > 48 ? firstLine.slice(0, 48) + '…' : firstLine;
}

function resolveWin32Executable(binName) {
  if (process.platform !== 'win32') return { cmd: binName, isCmdScript: false };
  if (path.isAbsolute(binName) && fs.existsSync(binName)) {
    return { cmd: binName, isCmdScript: /\.(cmd|bat)$/i.test(binName) };
  }
  const pathDirs = String(process.env.PATH || '').split(path.delimiter).filter(Boolean);
  const exts = ['.exe', '.cmd', '.bat'];
  for (const dir of pathDirs) {
    for (const ext of exts) {
      const candidate = path.join(dir, binName + ext);
      if (fs.existsSync(candidate)) {
        return { cmd: candidate, isCmdScript: ext !== '.exe' };
      }
    }
  }
  return { cmd: binName, isCmdScript: false };
}

function runHiddenCli(binName, args, { env, cwd, timeoutMs = CLI_TIMEOUT_MS, logTag = 'preheat' }) {
  if (process.platform !== 'win32') {
    return new Promise((resolve, reject) => {
      execFile(binName, args, { env, cwd, timeout: timeoutMs, maxBuffer: 512 * 1024, windowsHide: true }, (err, stdout, stderr) => {
        if (err) {
          err.stdout = stdout;
          err.stderr = stderr;
          reject(err);
          return;
        }
        resolve(stdout || '');
      });
    });
  }
  const resolved = resolveWin32Executable(binName);
  const finalCmd = resolved.isCmdScript ? 'cmd.exe' : resolved.cmd;
  const finalArgs = resolved.isCmdScript ? ['/d', '/c', resolved.cmd, ...args] : args;
  return execHiddenConsoleWin32(finalCmd, finalArgs, timeoutMs, logTag, { env, cwd });
}

function createPreheatManager({
  userDataDir = getDefaultUserDataDir(),
  dbPath = getProviderDbPath(),
  onStatusChange = () => {},
  onQuotaRefreshed = () => {},
} = {}) {
  const configPath = path.join(userDataDir, 'preheat.json');
  const statePath = path.join(userDataDir, 'preheat-state.json');
  const logPath = path.join(userDataDir, 'preheat.log');
  const preheatCwd = path.join(userDataDir, 'preheat-cwd');

  let config = loadConfig();
  let state = loadState();
  let tickTimer = null;
  let lastTickAt = Date.now();
  let currentNotice = null;
  const inFlightKeys = new Set();
  let serialQueue = Promise.resolve();

  function ensureUserDataDir() {
    fs.mkdirSync(userDataDir, { recursive: true });
    fs.mkdirSync(preheatCwd, { recursive: true });
  }

  function appendLog(line) {
    try {
      ensureUserDataDir();
      const stamp = new Date().toISOString();
      fs.appendFileSync(logPath, `${stamp} ${line}\n`, 'utf8');
    } catch {}
  }

  function loadConfig() {
    try {
      if (fs.existsSync(configPath)) {
        const parsed = JSON.parse(fs.readFileSync(configPath, 'utf8'));
        return {
          targets: parsed?.targets && typeof parsed.targets === 'object' ? parsed.targets : {},
          cachedTargets: Array.isArray(parsed?.cachedTargets) ? parsed.cachedTargets : null,
          cachedAt: parsed?.cachedAt || null,
        };
      }
    } catch {}
    return { targets: {}, cachedTargets: null, cachedAt: null };
  }

  function saveConfig() {
    ensureUserDataDir();
    fs.writeFileSync(configPath, JSON.stringify(config, null, 2), 'utf8');
  }

  function loadState() {
    try {
      if (fs.existsSync(statePath)) {
        const parsed = JSON.parse(fs.readFileSync(statePath, 'utf8'));
        if (parsed && typeof parsed === 'object') return parsed;
      }
    } catch {}
    return {};
  }

  function saveState() {
    ensureUserDataDir();
    fs.writeFileSync(statePath, JSON.stringify(state, null, 2), 'utf8');
  }

  function getTargetConfig(key) {
    const raw = config.targets?.[key] || {};
    const days = Array.isArray(raw.days)
      ? raw.days.map(Number).filter((d) => Number.isInteger(d) && d >= 0 && d <= 6)
      : [...DEFAULT_TARGET_CONFIG.days];
    return {
      enabled: Boolean(raw.enabled),
      time: parseTimeToMinutes(raw.time) !== null ? raw.time : DEFAULT_TARGET_CONFIG.time,
      cutoffTime: parseTimeToMinutes(raw.cutoffTime) !== null ? raw.cutoffTime : DEFAULT_TARGET_CONFIG.cutoffTime,
      days,
    };
  }

  function emitStatus(key) {
    onStatusChange({
      key,
      state: state[key] || null,
      allStates: state,
    });
  }

  function setNotice(text) {
    currentNotice = {
      id: `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
      text,
      until: Date.now() + NOTICE_TTL_MS,
    };
  }

  function getActiveNotice() {
    if (!currentNotice) return null;
    if (Date.now() > currentNotice.until) {
      currentNotice = null;
      return null;
    }
    return currentNotice;
  }

  function readProviderRow(providerId, appType) {
    if (!fs.existsSync(dbPath)) return null;
    const db = openReadOnlyDb(dbPath);
    try {
      const rows = queryAll(
        db,
        `SELECT id, app_type, name, category, is_current, settings_config FROM providers WHERE id = ? AND app_type = ?`,
        [providerId, appType]
      );
      return rows[0] || null;
    } finally {
      db.close();
    }
  }

  function collectCandidateSubscriptions() {
    const candidates = [];
    const seenKeys = new Set();

    if (fs.existsSync(dbPath)) {
      const db = openReadOnlyDb(dbPath);
      try {
        const rows = queryAll(
          db,
          `SELECT id, app_type, name, category, is_current, settings_config
           FROM providers
           ORDER BY is_current DESC, sort_index ASC, name ASC`
        );
        for (const row of rows) {
          const kind = detectLiveQuotaKind(row, row.settings_config);
          if (!kind) continue;
          const key = `${row.app_type}::${row.id}`;
          seenKeys.add(key);
          const apiInfo = kind === 'zhipu' ? extractProviderApiInfo(row.settings_config) : null;
          candidates.push({
            key,
            appType: row.app_type,
            providerId: row.id,
            name: row.app_type === 'agy' && kind === 'gemini_oauth' ? 'Antigravity' : row.name || row.id,
            liveQuotaKind: kind,
            dedupeSig: apiInfo ? `zhipu::${apiInfo.baseUrl}::${apiInfo.apiKey}` : null,
          });
        }
      } finally {
        db.close();
      }
    }

    return candidates;
  }

  async function collectAllCandidatesWithLocal() {
    const candidates = collectCandidateSubscriptions();
    const seenKeys = new Set(candidates.map((c) => c.key));

    try {
      const dash = await readDashboardData({ range: 'today' });
      if (dash?.ok && Array.isArray(dash.subscriptions)) {
        for (const sub of dash.subscriptions) {
          if (!sub.liveQuotaKind || seenKeys.has(sub.key)) continue;
          seenKeys.add(sub.key);
          candidates.push({
            key: sub.key,
            appType: sub.appType,
            providerId: sub.id,
            name: sub.name || sub.id,
            liveQuotaKind: sub.liveQuotaKind,
            dedupeSig: null,
          });
        }
      }
    } catch {}

    // Deduplicate Claude Desktop and Claude Code sharing the same quota
    const deduped = [];
    let hasClaudeOAuth = false;
    const seenZhipuSig = new Set();

    // Sort so 'claude' comes before 'claude-desktop'
    candidates.sort((a, b) => {
      if (a.appType === 'claude' && b.appType === 'claude-desktop') return -1;
      if (a.appType === 'claude-desktop' && b.appType === 'claude') return 1;
      return 0;
    });

    for (const c of candidates) {
      if (c.liveQuotaKind === 'claude_oauth') {
        if (hasClaudeOAuth) continue;
        hasClaudeOAuth = true;
      }
      if (c.dedupeSig) {
        if (seenZhipuSig.has(c.dedupeSig)) continue;
        seenZhipuSig.add(c.dedupeSig);
      }
      deduped.push({
        key: c.key,
        appType: c.appType,
        providerId: c.providerId,
        name: c.name,
        liveQuotaKind: c.liveQuotaKind,
      });
    }

    return deduped;
  }

  async function detectTargets(force = false) {
    if (!force && Array.isArray(config.cachedTargets)) {
      return config.cachedTargets.filter(t => ['_session', '_codex_session', '_agy_session'].includes(t.providerId)
        || readProviderRow(t.providerId, t.appType));
    }

    const candidates = await collectAllCandidatesWithLocal();
    const detected = [];

    for (const c of candidates) {
      try {
        const res = await fetchLiveUsageForProvider(c.providerId, c.appType, dbPath);
        if (res?.ok && findFiveHourWindow(res?.usage?.windows)) {
          detected.push(c);
        }
      } catch {}
    }

    config.cachedTargets = detected;
    config.cachedAt = Date.now();
    saveConfig();
    return detected;
  }

  async function getFullPayload(forceDetect = false) {
    const targets = await detectTargets(forceDetect);
    const items = targets.map((t) => ({
      ...t,
      config: getTargetConfig(t.key),
      state: state[t.key] || null,
    }));
    return {
      ok: true,
      targets: items,
      cachedAt: config.cachedAt,
    };
  }

  function updateTargetConfig(key, patch) {
    if (!key) return { ok: false, error: '缺少订阅标识' };
    const prev = getTargetConfig(key);
    const next = {
      enabled: patch.enabled !== undefined ? Boolean(patch.enabled) : prev.enabled,
      time: patch.time !== undefined ? String(patch.time).trim() : prev.time,
      cutoffTime: patch.cutoffTime !== undefined ? String(patch.cutoffTime).trim() : prev.cutoffTime,
      days: Array.isArray(patch.days)
        ? patch.days.map(Number).filter((d) => Number.isInteger(d) && d >= 0 && d <= 6)
        : prev.days,
    };

    const startMins = parseTimeToMinutes(next.time);
    const cutoffMins = parseTimeToMinutes(next.cutoffTime);
    if (startMins === null) {
      return { ok: false, error: '预热时间格式无效（需 HH:mm）' };
    }
    if (cutoffMins === null) {
      return { ok: false, error: '截止时间格式无效（需 HH:mm）' };
    }
    if (cutoffMins <= startMins) {
      return { ok: false, error: '补发截止时间必须晚于预热时间' };
    }

    config.targets[key] = next;
    saveConfig();

    // If previously marked missed today and user extended cutoffTime past now, allow catch-up
    const today = getLocalDateStr();
    const st = state[key];
    if (st && st.lastRunDate === today && st.lastResult === 'missed' && getNowMinutes() < cutoffMins) {
      delete state[key];
      saveState();
      emitStatus(key);
    }

    return { ok: true, key, config: next };
  }

  async function executeCliForTarget(target) {
    ensureUserDataDir();
    const kind = target.liveQuotaKind;

    if (kind === 'claude_oauth') {
      const env = { ...process.env };
      delete env.ANTHROPIC_BASE_URL;
      delete env.ANTHROPIC_AUTH_TOKEN;
      delete env.ANTHROPIC_API_KEY;
      delete env.ANTHROPIC_MODEL;
      delete env.ANTHROPIC_DEFAULT_HAIKU_MODEL;
      delete env.ANTHROPIC_DEFAULT_SONNET_MODEL;
      delete env.ANTHROPIC_DEFAULT_OPUS_MODEL;
      delete env.ANTHROPIC_SMALL_FAST_MODEL;
      delete env.CLAUDE_CODE_USE_BEDROCK;
      delete env.CLAUDE_CODE_USE_VERTEX;
      delete env.CLAUDE_CODE_USE_FOUNDRY;

      const stdout = await runHiddenCli(
        'claude',
        ['-p', 'hi', '--model', 'haiku', '--setting-sources', 'local'],
        { env, cwd: preheatCwd, timeoutMs: CLI_TIMEOUT_MS, logTag: 'preheat-claude' }
      );
      if (!String(stdout || '').trim()) {
        throw new Error('Claude CLI 返回空输出');
      }
      return;
    }

    if (kind === 'zhipu') {
      const row = readProviderRow(target.providerId, target.appType);
      const parsed = safeParseJson(row?.settings_config, {});
      const cfgEnv = parsed?.env && typeof parsed.env === 'object' ? parsed.env : {};
      const env = { ...process.env, ...cfgEnv };
      const model =
        cfgEnv.ANTHROPIC_DEFAULT_HAIKU_MODEL ||
        cfgEnv.ANTHROPIC_SMALL_FAST_MODEL ||
        cfgEnv.ANTHROPIC_MODEL ||
        'haiku';

      const stdout = await runHiddenCli(
        'claude',
        ['-p', 'hi', '--model', model, '--setting-sources', 'local'],
        { env, cwd: preheatCwd, timeoutMs: CLI_TIMEOUT_MS, logTag: 'preheat-zhipu' }
      );
      if (!String(stdout || '').trim()) {
        throw new Error('Claude CLI (智谱) 返回空输出');
      }
      return;
    }

    if (kind === 'codex_oauth') {
      const env = { ...process.env };
      delete env.OPENAI_BASE_URL;
      delete env.OPENAI_API_KEY;
      delete env.OPENAI_ORG_ID;

      const stdout = await runHiddenCli(
        'codex',
        ['exec', 'hi', '--skip-git-repo-check', '--ignore-user-config', '-s', 'read-only', '-c', 'model_reasoning_effort="low"'],
        { env, cwd: preheatCwd, timeoutMs: CLI_TIMEOUT_MS, logTag: 'preheat-codex' }
      );
      if (!String(stdout || '').trim()) {
        throw new Error('Codex CLI 返回空输出');
      }
      return;
    }

    if (kind === 'gemini_oauth') {
      const candidates = getAgyExecutableCandidates();
      let lastErr = null;
      for (const cmd of candidates) {
        try {
          const stdout = await runHiddenCli(cmd, ['-p', 'hi'], {
            env: { ...process.env },
            cwd: preheatCwd,
            timeoutMs: CLI_TIMEOUT_MS,
            logTag: 'preheat-agy',
          });
          if (!String(stdout || '').trim()) {
            throw new Error('Antigravity CLI 返回空输出');
          }
          return;
        } catch (err) {
          lastErr = err;
          if (err?.code === 'ENOENT') continue;
          throw err;
        }
      }
      throw lastErr || new Error('未找到 agy CLI');
    }

    throw new Error(`不支持的预热类型: ${kind}`);
  }

  async function runPreheatInternal(target, { manual = false } = {}) {
    const key = target.key;
    const today = getLocalDateStr();
    const now = new Date();
    const nowHHMM = formatHHMM(now);
    const prevAttempts = state[key]?.lastRunDate === today ? Number(state[key]?.attempts || 0) : 0;

    // 1. Check live quota first: skip if 5h window is already active
    try {
      const usageRes = await fetchLiveUsageForProvider(target.providerId, target.appType, dbPath);
      if (usageRes?.ok) {
        const win5h = findFiveHourWindow(usageRes?.usage?.windows);
        const resetsAt = Number(win5h?.resetsAt || 0);
        const usedPct = Number(win5h?.usedPercent || 0);
        if (resetsAt > Date.now() || (usedPct > 0 && resetsAt > 0)) {
          const resetHHMM = formatHHMM(resetsAt);
          const skipReason = `窗口已在计时（${resetHHMM} 重置）`;
          state[key] = {
            lastRunDate: today,
            lastResult: 'skipped',
            lastRunAt: Date.now(),
            resetsAt,
            resetEstimated: false,
            lastError: null,
            skipReason,
            attempts: prevAttempts,
            nextRetryAt: null,
            statusText: `跳过：${skipReason}`,
          };
          saveState();
          appendLog(`[${key}] skipped (${manual ? 'manual' : 'auto'}): ${skipReason}`);
          emitStatus(key);
          return { ok: true, skipped: true, reason: skipReason, state: state[key] };
        }
      }
    } catch {
      // Do not block preheat if quota API fails
    }

    // 2. Execute CLI
    const attemptNum = prevAttempts + 1;
    state[key] = {
      ...(state[key] || {}),
      lastRunDate: today,
      lastResult: 'running',
      lastRunAt: Date.now(),
      attempts: attemptNum,
      statusText: `正在预热 ${target.name}…`,
    };
    emitStatus(key);

    try {
      await executeCliForTarget(target);

      // 3. Wait ~30s then refresh quota to get accurate resetsAt
      await sleep(POST_SEND_QUOTA_DELAY_MS);
      let resetsAt = Date.now() + FIVE_HOURS_MS;
      let resetEstimated = true;
      try {
        const afterRes = await fetchLiveUsageForProvider(target.providerId, target.appType, dbPath);
        const win5h = afterRes?.ok ? findFiveHourWindow(afterRes?.usage?.windows) : null;
        if (win5h?.resetsAt && Number(win5h.resetsAt) > Date.now()) {
          resetsAt = Number(win5h.resetsAt);
          resetEstimated = false;
        }
      } catch {}

      const resetHHMM = formatHHMM(resetsAt);
      const resetLabel = resetEstimated ? `约 ${resetHHMM} 重置` : `${resetHHMM} 重置`;
      state[key] = {
        lastRunDate: today,
        lastResult: 'success',
        lastRunAt: Date.now(),
        resetsAt,
        resetEstimated,
        lastError: null,
        skipReason: null,
        attempts: attemptNum,
        nextRetryAt: null,
        statusText: `上次预热：今天 ${nowHHMM} 成功，${resetLabel}`,
      };
      saveState();
      appendLog(`[${key}] success (${manual ? 'manual' : 'auto'}): ${resetLabel}`);
      emitStatus(key);
      setNotice(`☀️ 已预热 ${target.name}，${resetLabel}`);
      onQuotaRefreshed(target);
      return { ok: true, skipped: false, state: state[key] };
    } catch (err) {
      const shortErr = summarizeErrorShort(err);
      const deterministic = isDeterministicError(err?.message || err);
      const cfg = getTargetConfig(key);
      const cutoffMins = parseTimeToMinutes(cfg.cutoffTime);
      const canRetry = !manual && !deterministic && attemptNum < MAX_RETRY_ATTEMPTS && cutoffMins !== null && getNowMinutes() < cutoffMins;
      const nextRetryAt = canRetry ? Date.now() + RETRY_INTERVAL_MS : null;

      state[key] = {
        lastRunDate: today,
        lastResult: 'failed',
        lastRunAt: Date.now(),
        resetsAt: null,
        resetEstimated: false,
        lastError: shortErr,
        skipReason: null,
        attempts: attemptNum,
        nextRetryAt,
        statusText: `上次预热失败：${shortErr}${canRetry ? '（10 分钟后重试）' : ''}`,
      };
      saveState();
      appendLog(`[${key}] failed (${manual ? 'manual' : 'auto'}, attempt ${attemptNum}): ${shortErr}`);
      emitStatus(key);
      setNotice(`⚠️ ${target.name} 预热失败：${shortErr}`);
      return { ok: false, error: shortErr, state: state[key] };
    }
  }

  function enqueuePreheat(target, opts = {}) {
    const key = target.key;
    if (inFlightKeys.has(key)) {
      return Promise.resolve({ ok: false, error: '该订阅正在预热中，请稍候' });
    }
    inFlightKeys.add(key);
    const task = serialQueue.then(async () => {
      try {
        return await runPreheatInternal(target, opts);
      } finally {
        inFlightKeys.delete(key);
        await sleep(2000);
      }
    });
    serialQueue = task.catch(() => {});
    return task;
  }

  async function preheatNow(key) {
    const targets = await detectTargets(false);
    const target = targets.find((t) => t.key === key);
    if (!target) {
      return { ok: false, error: '未找到该订阅目标，请先点击「重新检测」' };
    }
    return enqueuePreheat(target, { manual: true });
  }

  async function checkScheduleTick() {
    const now = new Date();
    const today = getLocalDateStr(now);
    const dow = now.getDay();
    const nowMins = getNowMinutes(now);

    let targets;
    try {
      targets = await detectTargets(false);
    } catch {
      return;
    }

    for (const target of targets) {
      const key = target.key;
      if (inFlightKeys.has(key)) continue;

      const cfg = getTargetConfig(key);
      if (!cfg.enabled) continue;
      if (!cfg.days.includes(dow)) continue;

      const startMins = parseTimeToMinutes(cfg.time);
      const cutoffMins = parseTimeToMinutes(cfg.cutoffTime);
      if (startMins === null || cutoffMins === null) continue;
      if (nowMins < startMins) continue;

      const st = state[key];
      const ranToday = st && st.lastRunDate === today;
      if (ranToday && (st.lastResult === 'success' || st.lastResult === 'skipped' || st.lastResult === 'missed')) {
        continue;
      }

      if (nowMins >= cutoffMins) {
        state[key] = {
          lastRunDate: today,
          lastResult: 'missed',
          lastRunAt: Date.now(),
          resetsAt: null,
          resetEstimated: false,
          lastError: null,
          skipReason: null,
          attempts: st?.attempts || 0,
          nextRetryAt: null,
          statusText: `今天已错过预热窗口（已过截止时间 ${cfg.cutoffTime}）`,
        };
        saveState();
        appendLog(`[${key}] missed (past cutoff ${cfg.cutoffTime})`);
        emitStatus(key);
        continue;
      }

      if (ranToday && st.lastResult === 'failed') {
        if (!st.nextRetryAt || Date.now() < st.nextRetryAt || Number(st.attempts || 0) >= MAX_RETRY_ATTEMPTS) {
          continue;
        }
      }

      enqueuePreheat(target, { manual: false });
    }
  }

  function start() {
    if (tickTimer) return;
    lastTickAt = Date.now();
    // Initial check shortly after startup
    setTimeout(() => {
      checkScheduleTick().catch(() => {});
    }, 3000);

    tickTimer = setInterval(() => {
      const now = Date.now();
      const elapsed = now - lastTickAt;
      lastTickAt = now;
      if (elapsed > SLEEP_WAKE_THRESHOLD_MS) {
        appendLog(`system wake detected (gap ${Math.round(elapsed / 1000)}s)`);
      }
      checkScheduleTick().catch(() => {});
    }, TICK_INTERVAL_MS);
  }

  function stop() {
    if (tickTimer) {
      clearInterval(tickTimer);
      tickTimer = null;
    }
  }

  return {
    start,
    stop,
    detectTargets,
    getFullPayload,
    updateTargetConfig,
    preheatNow,
    checkScheduleTick,
    getActiveNotice,
    // exposed for unit testing
    _internal: {
      findFiveHourWindow,
      parseTimeToMinutes,
      isDeterministicError,
      preheatCwd,
    },
  };
}

module.exports = {
  createPreheatManager,
  findFiveHourWindow,
  parseTimeToMinutes,
  isDeterministicError,
};
