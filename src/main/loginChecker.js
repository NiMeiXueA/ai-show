// Login status checks for the tools CC Pet reads quota from.
// quick (deep=false): local files only, no network — cheap enough to run on every tab open.
// deep  (deep=true):  also calls each vendor's API to prove the token / key is accepted.
// Results never include tokens or keys.
const fs = require('fs');
const os = require('os');
const path = require('path');
const { execFileSync } = require('child_process');
const reader = require('./ccSwitchReader');

const HOUR = 3600 * 1000;

const STATUS_LABELS = {
  ok: '正常',
  warn: '需注意',
  error: '失效',
  missing: '未登录',
  unknown: '无法校验',
};

function ageText(ms) {
  const abs = Math.abs(ms);
  const m = Math.round(abs / 60000);
  if (m < 60) return `${m} 分钟`;
  if (m < 1440) return `${(m / 60).toFixed(1)} 小时`;
  return `${(m / 1440).toFixed(1)} 天`;
}

function decodeJwtPayload(token) {
  try {
    const part = String(token).split('.')[1];
    if (!part) return null;
    return JSON.parse(Buffer.from(part.replace(/-/g, '+').replace(/_/g, '/'), 'base64').toString('utf8'));
  } catch {
    return null;
  }
}

function makeResult(base) {
  return {
    details: [],
    hint: '',
    inUse: true,
    verifiedOnline: false,
    ...base,
    statusLabel: STATUS_LABELS[base.status] || base.status,
  };
}

// Which provider each app is currently switched to in CC Pet (decides whether a login matters)
function readCurrentProviders() {
  const dbPath = reader.getProviderDbPath();
  const out = { byApp: {}, all: [] };
  if (!fs.existsSync(dbPath)) return out;
  let db;
  try {
    db = reader.openReadOnlyDb(dbPath);
    const rows = reader.queryAll(
      db,
      `SELECT id, app_type, name, category, provider_type, is_current, settings_config FROM providers`
    );
    for (const p of rows) {
      const { baseUrl, apiKey } = reader.extractProviderApiInfo(p.settings_config);
      let host = '';
      try {
        host = baseUrl ? new URL(baseUrl).host : '';
      } catch {
        host = '';
      }
      const info = {
        id: p.id,
        appType: p.app_type,
        name: p.name,
        isCurrent: Boolean(p.is_current),
        host,
        hasKey: Boolean(apiKey),
        kind: reader.detectLiveQuotaKind(p, p.settings_config),
        _apiKey: apiKey,
        _baseUrl: baseUrl,
      };
      out.all.push(info);
      if (info.isCurrent) out.byApp[p.app_type] = info;
    }
  } catch {
    // unreadable DB: treat as "no CC Pet info"
  } finally {
    try { db?.close(); } catch {}
  }
  return out;
}

async function checkClaude(deep, providers) {
  const current = providers.byApp.claude;
  const usesRelay = Boolean(current && current.hasKey);
  const base = {
    id: 'claude-code',
    name: 'Claude Code · Anthropic 订阅',
    appType: 'claude',
    inUse: !usesRelay,
  };
  const relayNote = usesRelay ? `CC Pet 当前让 Claude Code 走「${current.name}」，这个登录暂时用不到` : '';

  let cred;
  try {
    cred = reader.readClaudeCredentials();
  } catch {
    cred = null;
  }
  if (!cred || !(cred.accessToken || cred.refreshToken)) {
    return makeResult({
      ...base,
      status: usesRelay ? 'unknown' : 'missing',
      statusText: '未找到 Anthropic 订阅登录',
      details: [relayNote, '本机没有找到 Claude 的登录记录（~/.claude/.credentials.json）'].filter(Boolean),
      hint: '运行 claude，输入 /login，用 Pro/Max 账号登录',
    });
  }

  const details = [];
  if (relayNote) details.push(relayNote);
  if (cred.subscriptionType) details.push(`套餐: ${cred.subscriptionType}`);

  // Logged in once = logged in. The short-lived access token is refreshed by Claude Code
  // itself on its next run, so its expiry / scopes are not reported here.
  const expMs = Number(cred.expiresAt || 0);
  const tokenFresh = !expMs || expMs > Date.now();
  if (deep && tokenFresh) {
    try {
      const usage = await reader.fetchClaudeOAuthQuota();
      return makeResult({
        ...base,
        status: 'ok',
        statusText: `已登录 · 在线校验通过${usage.planLevel ? ` · ${usage.planLevel}` : ''}`,
        details,
        verifiedOnline: true,
      });
    } catch (err) {
      return makeResult({
        ...base,
        status: 'ok',
        statusText: '已登录（暂未能在线校验）',
        details: [...details, err?.message || String(err)],
        verifiedOnline: true,
      });
    }
  }

  return makeResult({ ...base, status: 'ok', statusText: '已登录', details });
}

async function checkCodex(deep, providers) {
  const current = providers.byApp.codex;
  const usesRelay = Boolean(current && current.hasKey);
  const base = {
    id: 'codex',
    name: 'Codex · ChatGPT 订阅',
    appType: 'codex',
    inUse: !usesRelay,
  };
  const relayNote = usesRelay ? `CC Pet 当前让 Codex 走「${current.name}」，这个登录暂时用不到` : '';

  let auth;
  try {
    auth = reader.readCodexAuthToken();
  } catch {
    auth = null;
  }
  if (!auth) {
    return makeResult({
      ...base,
      status: usesRelay ? 'unknown' : 'missing',
      statusText: '未找到 ChatGPT 登录',
      details: [relayNote, '本机没有找到 Codex 的登录记录（~/.codex/auth.json）'].filter(Boolean),
      hint: '运行 codex login 登录 Codex',
    });
  }

  const details = [];
  if (relayNote) details.push(relayNote);
  const claims = decodeJwtPayload(auth.token) || {};
  const plan = claims['https://api.openai.com/auth']?.chatgpt_plan_type || null;
  if (plan) details.push(`套餐: ${plan}`);
  // Logged in once = logged in: Codex refreshes its access token itself on its next run,
  // so a failed online check is shown as information, never as an expired login.

  if (deep) {
    try {
      const headers = {
        Authorization: `Bearer ${auth.token}`,
        Accept: 'application/json',
        'User-Agent': 'codex-cli',
      };
      if (auth.accountId) headers['ChatGPT-Account-Id'] = auth.accountId;
      const res = await reader.fetchJsonWithTimeout('https://chatgpt.com/backend-api/wham/usage', { method: 'GET', headers });
      if (res.ok) {
        const livePlan = res.json?.plan_type || plan;
        return makeResult({
          ...base,
          status: 'ok',
          statusText: `已登录 · 在线校验通过${livePlan ? ` · ${livePlan}` : ''}`,
          details,
          verifiedOnline: true,
        });
      }
      return makeResult({
        ...base,
        status: 'ok',
        statusText: '已登录（暂未能在线校验）',
        details: [...details, `HTTP ${res.status}`],
        verifiedOnline: true,
      });
    } catch (err) {
      return makeResult({
        ...base,
        status: 'ok',
        statusText: '已登录（暂未能在线校验）',
        details: [...details, err?.name === 'AbortError' ? '请求超时' : err?.message || String(err)],
        verifiedOnline: true,
      });
    }
  }

  return makeResult({ ...base, status: 'ok', statusText: '已登录', details });
}

function findAgyCli() {
  const candidates = reader.getAgyExecutableCandidates().filter((c) => c !== 'agy');
  if (candidates.length) return candidates[0];
  try {
    const cmd = process.platform === 'win32' ? 'where.exe' : 'which';
    const out = execFileSync(cmd, ['agy'], { encoding: 'utf8', windowsHide: true, timeout: 3000, stdio: ['ignore', 'pipe', 'ignore'] });
    return out.split(/\r?\n/).map((s) => s.trim()).find(Boolean) || null;
  } catch {
    return null;
  }
}

async function checkAntigravity(deep) {
  const base = { id: 'agy', name: 'Antigravity CLI', appType: 'agy' };
  const cli = findAgyCli();
  if (!cli) {
    return makeResult({
      ...base,
      status: 'missing',
      statusText: '未找到 agy 命令',
      details: ['PATH 和默认安装目录里都没有 agy'],
      hint: '安装 Antigravity CLI 并确认 agy 在 PATH 中',
    });
  }
  const details = [`agy: ${cli}`];
  let snapshot = null;
  try {
    snapshot = reader.readAgyStatusLineQuota();
  } catch {
    snapshot = null;
  }
  if (snapshot?.updatedAt) details.push(`最近一次额度快照: ${ageText(Date.now() - Number(snapshot.updatedAt))}前`);

  if (deep) {
    try {
      const usage = await reader.syncAgyQuotaViaCli();
      return makeResult({
        ...base,
        status: 'ok',
        statusText: '在线校验通过',
        details: [...details, usage?.summaryText].filter(Boolean),
        verifiedOnline: true,
      });
    } catch (err) {
      const msg = err?.message || String(err);
      const notLoggedIn = /登录|login|auth|未返回有效额度/i.test(msg);
      return makeResult({
        ...base,
        status: notLoggedIn ? 'error' : 'warn',
        statusText: notLoggedIn ? '可能未登录' : '在线校验失败',
        details: [...details, msg],
        hint: notLoggedIn ? '在终端运行 agy 完成登录' : '稍后重试，或手动运行 agy -p /usage 看输出',
        verifiedOnline: true,
      });
    }
  }

  // Locally we can only tell whether a recent quota snapshot exists
  const fresh = snapshot?.updatedAt && Date.now() - Number(snapshot.updatedAt) < 24 * HOUR;
  return makeResult({
    ...base,
    status: fresh ? 'ok' : 'unknown',
    statusText: fresh ? '近期成功获取过额度' : '本地无法判断，点「在线校验」确认',
    details,
  });
}

// API-key providers configured in CC Pet. Only Zhipu/z.ai has a key check endpoint;
// other relays are listed so you can see which key is in use, but can't be verified.
async function checkKeyProviders(deep, providers) {
  const results = [];
  const list = providers.all.filter((p) => p.hasKey && (p.isCurrent || p.kind === 'zhipu'));
  for (const p of list) {
    const base = {
      id: `provider:${p.appType}:${p.id}`,
      name: `${p.name}`,
      appType: p.appType,
      inUse: p.isCurrent,
    };
    const details = [`CC Pet · ${p.appType}${p.isCurrent ? '（当前使用）' : ''}`, p.host ? `接口: ${p.host}` : ''].filter(Boolean);
    if (p.kind !== 'zhipu') {
      results.push(makeResult({
        ...base,
        status: 'unknown',
        statusText: '已配置 API Key（第三方接口，无法在线校验）',
        details,
      }));
      continue;
    }
    if (!deep) {
      results.push(makeResult({
        ...base,
        status: 'unknown',
        statusText: '已配置 API Key，点「在线校验」确认是否有效',
        details,
      }));
      continue;
    }
    try {
      const usage = await reader.fetchZhipuQuota(p._apiKey, p._baseUrl);
      results.push(makeResult({
        ...base,
        status: 'ok',
        statusText: `在线校验通过${usage.planLevel ? ` · ${usage.planLevel}` : ''}`,
        details: [...details, usage.summaryText].filter(Boolean),
        verifiedOnline: true,
      }));
    } catch (err) {
      const msg = err?.message || String(err);
      const invalid = /无效|无权|401|403/.test(msg);
      results.push(makeResult({
        ...base,
        status: invalid ? 'error' : 'warn',
        statusText: invalid ? 'API Key 无效或没有编码套餐' : '在线校验失败',
        details: [...details, msg],
        hint: invalid ? '在智谱开放平台检查 Key 和 GLM Coding 套餐，然后在 CC Pet 里更新' : '检查网络后重试',
        verifiedOnline: true,
      }));
    }
  }
  return results;
}

const STATUS_ORDER = { error: 0, missing: 1, warn: 2, ok: 3, unknown: 4 };

async function checkAllLogins({ deep = false } = {}) {
  const providers = readCurrentProviders();
  const settle = (p, fallback) =>
    p.catch((err) =>
      makeResult({ ...fallback, status: 'warn', statusText: '检查出错', details: [err?.message || String(err)] })
    );
  const [claude, codex, agy, keyProviders] = await Promise.all([
    settle(checkClaude(deep, providers), { id: 'claude-code', name: 'Claude Code', appType: 'claude' }),
    settle(checkCodex(deep, providers), { id: 'codex', name: 'Codex', appType: 'codex' }),
    settle(checkAntigravity(deep), { id: 'agy', name: 'Antigravity CLI', appType: 'agy' }),
    checkKeyProviders(deep, providers).catch(() => []),
  ]);
  const items = [claude, codex, agy, ...keyProviders];
  // In-use problems first, then by severity
  items.sort((a, b) => (b.inUse - a.inUse) || (STATUS_ORDER[a.status] - STATUS_ORDER[b.status]));
  const problems = items.filter((i) => i.inUse && ['error', 'missing', 'warn'].includes(i.status)).length;
  return { ok: true, deep, checkedAt: Date.now(), problems, items };
}

module.exports = { checkAllLogins, decodeJwtPayload };
