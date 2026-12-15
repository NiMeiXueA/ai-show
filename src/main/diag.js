// One-shot Claude diagnostics. When <project>/diag-request.txt exists at startup, the running
// app writes <project>/diag-claude-output.txt and removes the request file.
// The output holds structure only (paths, sizes, entry types, model names, error messages),
// never prompt / reply text, tokens or keys.
const fs = require('fs');
const os = require('os');
const path = require('path');
const sd = require('./sessionDetector');

const PROJECT_ROOT = path.resolve(__dirname, '..', '..');
const REQUEST_FILE = path.join(PROJECT_ROOT, 'diag-request.txt');
const OUTPUT_FILE = path.join(PROJECT_ROOT, 'diag-claude-output.txt');

function fmtTime(ms) {
  return ms ? new Date(ms).toLocaleString('zh-CN', { hour12: false }) : '-';
}

function summarizeTranscript(filePath) {
  const out = {
    entryTypes: {},
    assistantModels: {},
    assistantWithUsage: 0,
    apiErrors: [],
    userPrompts: 0,
    toolResults: 0,
    lastEntries: [],
  };
  const text = sd.readTail(filePath, 2 * 1024 * 1024);
  const lines = text.split(/\r?\n/).filter((l) => l.trim());
  for (const line of lines) {
    let o;
    try {
      o = JSON.parse(line);
    } catch {
      continue;
    }
    const t = o.type || '(none)';
    out.entryTypes[t] = (out.entryTypes[t] || 0) + 1;
    if (t === 'assistant') {
      const m = o.message || {};
      const model = m.model || '(no model)';
      out.assistantModels[model] = (out.assistantModels[model] || 0) + 1;
      if (m.usage) out.assistantWithUsage += 1;
      if (o.isApiErrorMessage || model === '<synthetic>') {
        const errText = (Array.isArray(m.content) ? m.content : [])
          .map((b) => b?.text || '')
          .join(' ')
          .replace(/\s+/g, ' ')
          .slice(0, 240);
        out.apiErrors.push(`${o.timestamp || ''} ${errText}`);
      }
    } else if (t === 'user') {
      const c = o.message?.content;
      if (Array.isArray(c) && c.some((b) => b?.type === 'tool_result')) out.toolResults += 1;
      else out.userPrompts += 1;
    }
    const blocks = Array.isArray(o.message?.content) ? o.message.content.map((b) => b?.type).join('+') : typeof o.message?.content;
    out.lastEntries.push(
      `${o.timestamp || '-'} ${t}${o.isSidechain ? '(sidechain)' : ''}${o.isMeta ? '(meta)' : ''} [${blocks || ''}]` +
        `${o.message?.stop_reason ? ` stop=${o.message.stop_reason}` : ''}${o.entrypoint ? ` entrypoint=${o.entrypoint}` : ''}`
    );
  }
  out.lastEntries = out.lastEntries.slice(-12);
  out.apiErrors = out.apiErrors.slice(-5);
  return out;
}

const SKIP_DIRS = new Set(['cache', 'code cache', 'gpucache', 'dawncache', 'dawngraphitecache', 'dawnwebgpucache',
  'indexeddb', 'local storage', 'session storage', 'blob_storage', 'service worker', 'crashpad', 'shared dictionary',
  'webstorage', 'node_modules', 'sentry', 'vm_bundles']);

function listRecentDataFiles(base, maxAgeMs) {
  const now = Date.now();
  const found = [];
  let visited = 0;
  (function walk(dir, depth) {
    if (depth > 8 || visited > 6000) return;
    let entries = [];
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true });
    } catch {
      return;
    }
    for (const ent of entries) {
      visited += 1;
      const full = path.join(dir, ent.name);
      if (ent.isDirectory()) {
        if (!SKIP_DIRS.has(ent.name.toLowerCase())) walk(full, depth + 1);
      } else if (/\.jsonl?$/i.test(ent.name)) {
        try {
          const st = fs.statSync(full);
          if (now - st.mtimeMs <= maxAgeMs) found.push({ rel: path.relative(base, full), size: st.size, mtimeMs: st.mtimeMs });
        } catch {}
      }
    }
  })(base, 0);
  found.sort((a, b) => b.mtimeMs - a.mtimeMs);
  return found.slice(0, 40);
}

function buildReport() {
  const lines = [];
  const add = (s = '') => lines.push(s);
  add(`CC Pet Claude 诊断  ${fmtTime(Date.now())}`);
  add(`node ${process.version}  platform ${process.platform}  home ${os.homedir()}`);
  add(`CLAUDE_CONFIG_DIR=${process.env.CLAUDE_CONFIG_DIR || '(未设置)'}`);
  add();

  add('== 进程检测 ==');
  add(JSON.stringify(sd.getActiveSessions()));
  for (const p of sd.getLastClaudeProcSnapshot()) add(`  ${p.name}${p.isSubprocess ? ' (子进程)' : ''}  ${p.exe}`);
  add();

  add('== Claude 会话目录 ==');
  for (const r of sd.getClaudeProjectRoots()) add(`  [${r.source}] ${r.dir}`);
  const deskDirs = sd.getClaudeDesktopDataDirs();
  if (!deskDirs.length) add('  Claude Desktop 数据目录: 未找到（含 MSIX 路径）');
  for (const deskDir of deskDirs) {
    add(`  Claude Desktop 数据目录 ${deskDir}`);
    try {
      add(`    顶层: ${fs.readdirSync(deskDir).slice(0, 80).join(', ')}`);
    } catch (e) {
      add(`    读取失败: ${e.message}`);
    }
    add('    最近 3 天改动过的 .jsonl / .json 文件（只列路径、大小、时间）:');
    for (const f of listRecentDataFiles(deskDir, 3 * 86400 * 1000)) {
      add(`      ${f.rel}  ${f.size} bytes  ${fmtTime(f.mtimeMs)}`);
    }
  }
  add();

  add('== 最近 24 小时的会话文件 ==');
  const files = sd.findRecentClaudeTranscripts(24 * 3600 * 1000);
  if (!files.length) add('  (没有)');
  for (const f of files) {
    let size = 0;
    try {
      size = fs.statSync(f.path).size;
    } catch {}
    add(`  [${f.source}] ${f.project}${path.sep}${path.basename(f.path)}  ${size} bytes  修改于 ${fmtTime(f.mtimeMs)}`);
  }
  add();

  for (const f of files.slice(0, 3)) {
    add(`== 解析 ${f.project}${path.sep}${path.basename(f.path)} ==`);
    try {
      const sum = summarizeTranscript(f.path);
      add(`  条目类型: ${JSON.stringify(sum.entryTypes)}`);
      add(`  assistant 模型: ${JSON.stringify(sum.assistantModels)}  带用量: ${sum.assistantWithUsage}`);
      add(`  用户提问: ${sum.userPrompts}  工具结果: ${sum.toolResults}`);
      if (sum.apiErrors.length) {
        add('  API 报错:');
        for (const e of sum.apiErrors) add(`    ${e}`);
      }
      add('  最后几条:');
      for (const e of sum.lastEntries) add(`    ${e}`);
      const parsed = sd.parseClaudeTranscript(sd.readTail(f.path, 96 * 1024), f.mtimeMs, {
        sessionId: f.sessionId,
        source: f.source,
        project: f.project,
      });
      add(`  桌宠会显示: appId=${parsed.appId} 思考中=${parsed.isThinking} 提问中=${parsed.isWaitingAnswer} 上下文=${parsed.contextTokens}/${parsed.maxContextTokens}`);
      add(`               状态类型: ${String(parsed.thinking || '').slice(0, 2)}（只记录图标，不记录内容）`);
    } catch (e) {
      add(`  解析失败: ${e.message}`);
    }
    add();
  }

  add('== 当前桌宠对话列表 ==');
  for (const c of sd.getLiveConversations()) add(`  ${c.appId} 思考中=${c.isThinking} 提问中=${Boolean(c.isWaitingAnswer)} 更新于 ${fmtTime(c.updatedAt)}`);
  return lines.join('\n');
}

function runDiagIfRequested() {
  if (!fs.existsSync(REQUEST_FILE)) return false;
  let report;
  try {
    report = buildReport();
  } catch (e) {
    report = `诊断出错: ${e?.stack || e}`;
  }
  try {
    fs.writeFileSync(OUTPUT_FILE, report, 'utf8');
    fs.unlinkSync(REQUEST_FILE);
  } catch {}
  return true;
}

module.exports = { runDiagIfRequested, buildReport };
