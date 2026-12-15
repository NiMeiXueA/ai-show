// Diagnose why CC Pet can't show Claude info. Run from the project folder:  node diag-claude.js
// Prints only status / booleans / hostnames - never tokens, API keys or file contents.
const fs = require('fs');
const os = require('os');
const path = require('path');
const { execFileSync } = require('child_process');

const line = (label, value) => console.log(`${label.padEnd(34)} ${value}`);
const section = (title) => console.log(`\n=== ${title} ===`);
const ageText = (ms) => {
  const m = Math.round(ms / 60000);
  return m < 60 ? `${m} 分钟` : m < 1440 ? `${(m / 60).toFixed(1)} 小时` : `${(m / 1440).toFixed(1)} 天`;
};

async function main() {
  section('环境');
  line('Node', process.version);
  line('HOME', os.homedir());
  line('CLAUDE_CONFIG_DIR', process.env.CLAUDE_CONFIG_DIR || '(未设置)');

  const configDir = process.env.CLAUDE_CONFIG_DIR || path.join(os.homedir(), '.claude');

  section('1. Claude 订阅登录凭据（额度查询需要）');
  const credPath = path.join(configDir, '.credentials.json');
  line('凭据文件', `${credPath}  ->  ${fs.existsSync(credPath) ? '存在' : '不存在'}`);
  if (fs.existsSync(credPath)) {
    try {
      const data = JSON.parse(fs.readFileSync(credPath, 'utf8'));
      const o = data.claudeAiOauth;
      line('包含 claudeAiOauth', o ? '是' : `否（顶层字段: ${Object.keys(data).join(', ') || '无'}）`);
      if (o) {
        line('有 accessToken', o.accessToken ? '是' : '否');
        line('有 refreshToken', o.refreshToken ? '是' : '否');
        if (o.expiresAt) {
          const diff = Number(o.expiresAt) - Date.now();
          line('accessToken 过期时间', `${new Date(Number(o.expiresAt)).toLocaleString()}（${diff > 0 ? `还有 ${ageText(diff)}` : `已过期 ${ageText(-diff)}`}）`);
        } else {
          line('accessToken 过期时间', '(无字段)');
        }
        line('subscriptionType', o.subscriptionType || '(无)');
        const scopes = Array.isArray(o.scopes) ? o.scopes : [];
        line('scopes', scopes.length ? scopes.join(' ') : '(无)');
        if (scopes.length && !scopes.includes('user:profile')) {
          line('⚠ 提示', '缺少 user:profile 权限，用量接口会拒绝（setup-token 生成的令牌就是这种）');
        }
      }
    } catch (err) {
      line('解析失败', err.message);
    }
  }

  section('2. 直接调用额度查询（与桌宠同一函数）');
  const reader = require('./src/main/ccSwitchReader');
  for (const appType of ['claude', 'claude-desktop']) {
    const res = await reader.fetchLiveUsageForProvider(`local-${appType}`, appType).catch((e) => ({ ok: false, error: e.message }));
    if (res.ok) {
      line(`${appType}`, `成功: ${res.usage?.summaryText || JSON.stringify(res.usage?.windows || [])}`);
    } else {
      line(`${appType}`, `失败: ${res.error}`);
    }
  }

  section('3. cc-switch 数据库里的 Claude 供应商');
  const dbPath = path.join(os.homedir(), '.cc-switch', 'cc-switch.db');
  line('数据库', `${dbPath}  ->  ${fs.existsSync(dbPath) ? '存在' : '不存在'}`);
  if (fs.existsSync(dbPath)) {
    try {
      const { DatabaseSync } = require('node:sqlite');
      const db = new DatabaseSync(dbPath, { readOnly: true });
      const provs = db
        .prepare(`SELECT id, app_type, name, category, is_current, settings_config FROM providers WHERE app_type IN ('claude','claude-desktop')`)
        .all();
      if (!provs.length) line('Claude 供应商', '无（会按本机订阅登录处理）');
      for (const p of provs) {
        let cfg = {};
        try { cfg = JSON.parse(p.settings_config || '{}'); } catch {}
        const env = cfg.env || {};
        const baseUrl = env.ANTHROPIC_BASE_URL || cfg.baseUrl || '';
        let host = '';
        try { host = baseUrl ? new URL(baseUrl).host : ''; } catch { host = '(无法解析)'; }
        const hasKey = Boolean(env.ANTHROPIC_AUTH_TOKEN || env.ANTHROPIC_API_KEY || cfg.apiKey);
        console.log(`  - [${p.app_type}] ${p.name}  id=${p.id}  category=${p.category || '-'}  当前=${p.is_current ? '是' : '否'}  baseUrl主机=${host || '(无=官方)'}  有APIKey=${hasKey ? '是' : '否'}`);
        const res = await reader.fetchLiveUsageForProvider(p.id, p.app_type).catch((e) => ({ ok: false, error: e.message }));
        console.log(`      额度查询: ${res.ok ? `成功 ${res.usage?.summaryText || ''}` : `失败 ${res.error}`}`);
      }
      const since = Math.floor(Date.now() / 1000) - 7 * 86400;
      const counts = db
        .prepare(`SELECT app_type, COUNT(*) AS c, MAX(created_at) AS last FROM proxy_request_logs WHERE created_at >= ? GROUP BY app_type`)
        .all(since);
      console.log('  近 7 天请求日志（按应用）:');
      for (const c of counts) {
        console.log(`    ${String(c.app_type).padEnd(16)} ${String(c.c).padStart(6)} 条   最近 ${ageText(Date.now() - c.last * 1000)}前`);
      }
      if (!counts.some((c) => c.app_type === 'claude' || c.app_type === 'claude-desktop')) {
        console.log('    ⚠ 没有 claude 的日志：桌宠只有在前台是 Claude 或在面板里选了 Claude 时才会显示 Claude');
      }
      db.close();
    } catch (err) {
      line('读取失败', err.message);
    }
  }

  section('4. 会话 / 进程检测（对话卡片需要）');
  const sessionsDir = path.join(configDir, 'sessions');
  const projectsDir = path.join(configDir, 'projects');
  const listJson = (d) => (fs.existsSync(d) ? fs.readdirSync(d).filter((n) => n.endsWith('.json')) : null);
  const sess = listJson(sessionsDir);
  line('sessions 目录', sess === null ? `${sessionsDir} 不存在 ⚠（对话卡片依赖它）` : `${sess.length} 个 .json`);
  if (sess && sess.length) {
    const newest = sess
      .map((n) => ({ n, m: fs.statSync(path.join(sessionsDir, n)).mtimeMs }))
      .sort((a, b) => b.m - a.m)[0];
    line('最新 session 文件', `${newest.n}（${ageText(Date.now() - newest.m)}前更新）`);
    try {
      const meta = JSON.parse(fs.readFileSync(path.join(sessionsDir, newest.n), 'utf8'));
      line('  字段', Object.keys(meta).join(', '));
    } catch {}
  }
  line('projects 目录', fs.existsSync(projectsDir) ? '存在' : '不存在');

  if (process.platform === 'win32') {
    try {
      const out = execFileSync(
        'powershell.exe',
        ['-NoProfile', '-Command', "Get-CimInstance Win32_Process -Filter \"Name='claude.exe' OR Name='Claude.exe' OR Name='node.exe'\" | Select-Object ProcessId, Name, ExecutablePath, CommandLine | ConvertTo-Json -Compress"],
        { encoding: 'utf8', windowsHide: true, timeout: 15000 }
      ).trim();
      const list = out ? [].concat(JSON.parse(out)) : [];
      const { classifyProcesses } = require('./src/main/sessionDetector');
      const res = classifyProcesses(list);
      for (const r of res.filter((x) => x.id.startsWith('claude'))) {
        line(`进程检测 ${r.id}`, r.running ? `运行中 (${r.count})` : '未检测到');
      }
      const claudeProcs = list.filter((p) => /claude/i.test(`${p.Name} ${p.ExecutablePath} ${p.CommandLine}`) && !/--type=/i.test(p.CommandLine || ''));
      for (const p of claudeProcs.slice(0, 6)) {
        console.log(`    ${p.Name}  ${p.ExecutablePath || ''}`);
      }
    } catch (err) {
      line('进程检测失败', err.message);
    }
  }
  console.log('\n把以上输出整段贴回给我即可（不含任何令牌或密钥）。');
}

main().catch((err) => {
  console.error('诊断脚本出错:', err);
  process.exit(1);
});
