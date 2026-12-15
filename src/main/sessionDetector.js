const fs = require('fs');
const os = require('os');
const path = require('path');
const { spawn } = require('child_process');

const SESSION_TARGETS = [
  { id: 'codex', label: 'Codex' },
  { id: 'agy', label: 'Antigravity' },
  { id: 'claude', label: 'Claude' },
  { id: 'claude-desktop', label: 'Claude Desktop' },
];

const PS_QUERY = [
  "Get-CimInstance Win32_Process -Filter \"Name='codex.exe' OR Name='ChatGPT.exe' OR Name='Antigravity.exe' OR Name='claude.exe' OR Name='Claude.exe' OR Name='node.exe'\"",
  '| Select-Object ProcessId, ParentProcessId, Name, ExecutablePath, CommandLine',
  '| ConvertTo-Json -Compress',
].join(' ');

const PS_WORKER_SCRIPT = [
  '[Console]::OutputEncoding = [System.Text.Encoding]::UTF8;',
  'while ($null -ne ($line = [Console]::In.ReadLine())) {',
  '  try {',
  `    $res = ${PS_QUERY};`,
  "    if ([string]::IsNullOrWhiteSpace($res)) { [Console]::Out.WriteLine('[]') } else { [Console]::Out.WriteLine($res) }",
  '  } catch {',
  "    [Console]::Out.WriteLine('[]')",
  '  }',
  '  [Console]::Out.Flush()',
  '}',
].join(' ');

let cachedSessions = SESSION_TARGETS.map((t) => ({
  id: t.id,
  label: t.label,
  running: false,
  count: 0,
}));
let cachedConversations = [];
let lastClaudeProcSnapshot = []; // for diagnostics: executable paths only, no command lines
let pollTimer = null;
let inFlight = false;
let psWorker = null;
let psStdoutBuf = '';
let pendingQuery = null;
let sessionUpdateListener = null;

function readFileSlice(filePath, offset, length) {
  const fd = fs.openSync(filePath, 'r');
  try {
    const buf = Buffer.alloc(length);
    const bytesRead = fs.readSync(fd, buf, 0, length, offset);
    return buf.toString('utf8', 0, bytesRead);
  } finally {
    fs.closeSync(fd);
  }
}

function readTail(filePath, maxBytes = 24576) {
  try {
    const stat = fs.statSync(filePath);
    if (stat.size <= 0) return '';
    const start = Math.max(0, stat.size - maxBytes);
    const len = Math.min(stat.size, maxBytes);
    return readFileSlice(filePath, start, len);
  } catch {
    return '';
  }
}

function readHead(filePath, maxBytes = 6144) {
  try {
    const stat = fs.statSync(filePath);
    if (stat.size <= 0) return '';
    const len = Math.min(stat.size, maxBytes);
    return readFileSlice(filePath, 0, len);
  } catch {
    return '';
  }
}

function cleanSnippet(text, maxLen = 84) {
  const s = String(text || '').replace(/\s+/g, ' ').trim();
  if (!s) return '';
  return s.length > maxLen ? `${s.slice(0, maxLen - 1)}…` : s;
}

function hasChinese(text) {
  return /[\u4e00-\u9fff]/.test(String(text || ''));
}

const TOOL_NAME_ZH = {
  read_file: '读取文件',
  Read: '读取文件',
  edit_file: '编辑代码',
  Edit: '编辑代码',
  write_file: '写入文件',
  Write: '写入文件',
  apply_patch: '修改代码',
  run_command: '执行命令',
  shell_command: '执行命令',
  exec_command: '执行命令',
  Bash: '执行命令',
  search_web: '搜索网页',
  WebSearch: '搜索网页',
  WebFetch: '抓取网页',
  Grep: '搜索代码',
  Glob: '查找文件',
  invoke_subagent: '调用子代理',
  Agent: '调用子代理',
  update_focus: '更新进度',
  update_steps: '更新步骤',
  // Codex Desktop (tools called from inside its `exec` JS tool)
  write_stdin: '执行命令',
  web__run: '搜索网页',
  update_plan: '更新计划',
  view_image: '查看图片',
  // Claude Code
  MultiEdit: '编辑代码',
  NotebookEdit: '编辑笔记本',
  TodoWrite: '更新待办',
  Task: '调用子代理',
  TaskCreate: '更新待办',
  TaskUpdate: '更新待办',
  Skill: '调用技能',
  ToolSearch: '加载工具',
};

// Strip markdown so a final answer reads cleanly in one line on the pet
function plainSnippet(text, maxLen) {
  const s = String(text || '')
    .replace(/```[\s\S]*?```/g, ' ')
    .replace(/\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/[*_`#>]+/g, '')
    .replace(/\s+/g, ' ')
    .trim();
  return cleanSnippet(s, maxLen);
}

function translateToolName(name) {
  const key = String(name || '').trim();
  if (!key) return '';
  return TOOL_NAME_ZH[key] || `调用 ${key}`;
}

function formatDetailZh({ isWaitingAnswer, pendingQuestion, isThinking, thinking, focus, lastTool }) {
  if (isWaitingAnswer) {
    return `❓ ${pendingQuestion}`;
  }
  if (isThinking) {
    if (thinking && hasChinese(thinking)) return `💭 ${thinking}`;
    if (focus && hasChinese(focus)) return `⚡ ${focus}`;
    if (lastTool) return `⚡ 正在${translateToolName(lastTool)}…`;
    return '💭 正在思考中…';
  }
  if (thinking && hasChinese(thinking)) return `💭 ${thinking}`;
  if (focus && hasChinese(focus)) return `✓ ${focus}`;
  if (lastTool) return `✓ 已完成${translateToolName(lastTool)}`;
  return '✓ 等待输入';
}

function extractUserRequestTitle(rawContent) {
  const m = String(rawContent || '').match(/<USER_REQUEST>\s*([\s\S]*?)\s*<\/USER_REQUEST>/i);
  const body = m ? m[1] : String(rawContent || '');
  const firstLine = body
    .split(/\r?\n/)
    .map((l) => l.trim())
    .find((l) => l && !l.startsWith('<'));
  return cleanSnippet(firstLine || '', 36);
}

function readAntigravityAnnotationTitle(convId) {
  try {
    const p = path.join(os.homedir(), '.gemini', 'antigravity', 'annotations', `${convId}.pbtxt`);
    if (!fs.existsSync(p)) return '';
    const txt = fs.readFileSync(p, 'utf8');
    const m = txt.match(/(?:^|\n)\s*(?:title|summary)\s*:\s*"([^"\r\n]+)"/i);
    if (m && m[1]) return cleanSnippet(m[1], 40);
  } catch {
    // ignore
  }
  return '';
}

// Context window of a Claude model id as written in transcripts (the API's response
// model, e.g. "claude-opus-5-5" - never carries a "[1m]" suffix). Current generation
// (Opus 4.6+, Sonnet 4.6+, Haiku 5.x, all 5.x, Fable, Mythos) is 1M; Haiku 4.5 and
// older models are 200K.
function claudeContextWindow(model) {
  const m = String(model || '').toLowerCase();
  if (/\[1m\]/.test(m)) return 1000000;
  if (!/claude|opus|sonnet|haiku|fable|mythos/.test(m)) return 200000; // non-Claude models routed through Claude Code
  if (/claude-3|claude-2|claude-instant/.test(m)) return 200000;
  if (/fable|mythos/.test(m)) return 1000000;
  const v = m.match(/(opus|sonnet|haiku)-(\d+)(?:-(\d{1,2}))?(?!\d)/);
  if (!v) return 200000;
  const [, family, majorStr, minorStr] = v;
  const major = Number(majorStr);
  const minor = minorStr ? Number(minorStr) : 0;
  if (major >= 5) return 1000000;
  if (major === 4) {
    if (family === 'haiku') return 200000;
    return minor >= 6 ? 1000000 : 200000;
  }
  return 200000;
}

function inferMaxContextTokens(model, appId) {
  const m = String(model || '');
  if (appId === 'agy') {
    if (/claude/i.test(m)) return /1m/i.test(m) ? 1000000 : 200000;
    return 1000000;
  }
  if (appId === 'claude') {
    return claudeContextWindow(m);
  }
  if (appId === 'codex') {
    return 258400;
  }
  return 0;
}

function parseMaybeJson(val) {
  if (val === null || val === undefined) return null;
  if (typeof val === 'object') return val;
  try {
    return JSON.parse(String(val));
  } catch {
    return null;
  }
}

/**
 * Parse Antigravity transcript.jsonl head + tail into a live conversation summary.
 */
function parseAntigravityTranscript(convId, headText, tailText, mtimeMs, explicitTitle = '') {
  let userTitle = '';
  if (headText) {
    for (const line of headText.split(/\r?\n/)) {
      if (!line.trim()) continue;
      try {
        const obj = JSON.parse(line);
        if (obj.type === 'USER_INPUT' && obj.content) {
          userTitle = extractUserRequestTitle(obj.content);
          if (userTitle) break;
        }
      } catch {
        // ignore partial line
      }
    }
  }
  const title = hasChinese(explicitTitle)
    ? explicitTitle
    : hasChinese(userTitle)
      ? userTitle
      : explicitTitle || userTitle;

  let thinking = '';
  let focus = '';
  let lastTool = '';
  let lastType = '';
  let lastHasTools = false;
  let lastCreatedAt = mtimeMs;
  let pendingQuestion = '';
  let pendingOptions = [];
  let contextTokens = 0;
  let maxContextTokens = 0;
  let model = '';

  const lines = String(tailText || '').split(/\r?\n/).filter((l) => l.trim());
  for (const line of lines) {
    try {
      const obj = JSON.parse(line);
      if (obj.type) lastType = obj.type;
      if (obj.created_at) {
        const ts = Date.parse(obj.created_at);
        if (Number.isFinite(ts)) lastCreatedAt = ts;
      }
      if (obj.type === 'PLANNER_RESPONSE') {
        if (obj.model) model = String(obj.model);
        const ctx =
          Number(obj.input_tokens || 0) +
          Number(obj.cache_read_tokens || 0) +
          Number(obj.output_tokens || 0);
        if (ctx > 0) contextTokens = ctx;
        if (obj.thinking) {
          thinking = cleanSnippet(obj.thinking, 96);
        }
        const tools = Array.isArray(obj.tool_calls) ? obj.tool_calls : [];
        lastHasTools = tools.length > 0;
        pendingQuestion = '';
        pendingOptions = [];
        for (const tc of tools) {
          if (tc?.name === 'update_focus' && tc?.args?.focus) {
            focus = cleanSnippet(String(tc.args.focus).replace(/^"|"$/g, ''), 64);
          } else if (tc?.name === 'ask_question' && tc?.args) {
            const qs = parseMaybeJson(tc.args.questions);
            const q0 = Array.isArray(qs) ? qs[0] : null;
            if (q0?.question) {
              pendingQuestion = cleanSnippet(q0.question, 84);
              pendingOptions = Array.isArray(q0.options)
                ? q0.options.slice(0, 3).map((o) => cleanSnippet(typeof o === 'string' ? o : o?.label || '', 24)).filter(Boolean)
                : [];
            }
          } else if (tc?.name) {
            lastTool = tc.name;
          }
        }
      } else if (obj.type === 'USER_INPUT' || obj.type === 'GENERIC') {
        lastHasTools = false;
        pendingQuestion = '';
        pendingOptions = [];
      }
    } catch {
      // ignore truncated first line from tail read
    }
  }

  const ageMs = Date.now() - Math.max(mtimeMs, lastCreatedAt);
  const isWaitingAnswer = Boolean(pendingQuestion) && ageMs < 15 * 60 * 1000;
  const isThinking =
    !isWaitingAnswer && ageMs < 60000 && (lastType === 'USER_INPUT' || lastType === 'GENERIC' || lastHasTools);

  const detail = formatDetailZh({
    isWaitingAnswer,
    pendingQuestion,
    isThinking,
    thinking,
    focus,
    lastTool,
  });

  return {
    appId: 'agy',
    appLabel: 'Antigravity',
    id: convId,
    title: title || convId.slice(0, 8),
    thinking: detail,
    isThinking,
    isWaitingAnswer,
    questionText: pendingQuestion,
    questionOptions: pendingOptions,
    contextTokens,
    maxContextTokens: inferMaxContextTokens(model, 'agy'),
    updatedAt: Math.max(mtimeMs, lastCreatedAt),
  };
}

function readAntigravityConversations(isRunning) {
  const brainDir = path.join(os.homedir(), '.gemini', 'antigravity', 'brain');
  if (!fs.existsSync(brainDir)) return [];
  const now = Date.now();
  const maxAgeMs = isRunning ? 15 * 60 * 1000 : 2 * 60 * 1000;
  const candidates = [];

  try {
    for (const ent of fs.readdirSync(brainDir, { withFileTypes: true })) {
      if (!ent.isDirectory() || ent.name.startsWith('.')) continue;
      const tPath = path.join(brainDir, ent.name, '.system_generated', 'logs', 'transcript.jsonl');
      try {
        const st = fs.statSync(tPath);
        if (now - st.mtimeMs <= maxAgeMs) {
          candidates.push({ convId: ent.name, tPath, mtimeMs: st.mtimeMs });
        }
      } catch {
        // ignore missing transcript
      }
    }
  } catch {
    return [];
  }

  candidates.sort((a, b) => b.mtimeMs - a.mtimeMs);
  return candidates.slice(0, 2).map((c) => {
    const head = readHead(c.tPath);
    const tail = readTail(c.tPath);
    const annoTitle = readAntigravityAnnotationTitle(c.convId);
    return parseAntigravityTranscript(c.convId, head, tail, c.mtimeMs, annoTitle);
  });
}

function readCodexThreadNames() {
  const map = new Map();
  const idxPath = path.join(os.homedir(), '.codex', 'session_index.jsonl');
  const tail = readTail(idxPath, 32768);
  for (const line of tail.split(/\r?\n/)) {
    if (!line.trim()) continue;
    try {
      const obj = JSON.parse(line);
      if (obj.id && obj.thread_name) {
        map.set(String(obj.id), cleanSnippet(obj.thread_name, 40));
      }
    } catch {
      // ignore
    }
  }
  return map;
}

function findRecentCodexSessions(maxAgeMs) {
  const sessionsDir = path.join(os.homedir(), '.codex', 'sessions');
  if (!fs.existsSync(sessionsDir)) return [];
  const now = Date.now();
  const results = [];

  function walk(dir, depth = 0) {
    if (depth > 4) return;
    let entries = [];
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true });
    } catch {
      return;
    }
    for (const ent of entries) {
      const full = path.join(dir, ent.name);
      if (ent.isDirectory()) {
        walk(full, depth + 1);
      } else if (ent.isFile() && ent.name.endsWith('.jsonl')) {
        try {
          const st = fs.statSync(full);
          // Windows may delay updating mtimeMs on appended rollout logs, so check today's files generously
          if (now - st.mtimeMs <= Math.max(maxAgeMs, 6 * 3600 * 1000)) {
            results.push({ path: full, name: ent.name, mtimeMs: st.mtimeMs });
          }
        } catch {
          // ignore
        }
      }
    }
  }

  walk(sessionsDir);
  results.sort((a, b) => b.mtimeMs - a.mtimeMs);
  // sub-agent rollouts also live here, so keep a few more candidates
  return results.slice(0, 8);
}

// Codex user messages wrap the request in IDE context; pull out the actual ask
function extractCodexRequestText(text) {
  const s = String(text || '');
  const m = s.match(/##\s*My request(?: for Codex)?:\s*\n([\s\S]*)$/i);
  const body = m ? m[1] : s;
  const lines = body
    .split(/\r?\n/)
    .map((l) => l.replace(/&#x?[0-9a-f]+;/gi, ' ').replace(/\\$/, '').trim())
    .filter((l) => l && !l.startsWith('<') && !l.startsWith('#'));
  // Prefer the line that reads like the actual ask (longest Chinese line: skips a link or 提取码 line above the request)
  const zh = lines.filter((l) => hasChinese(l)).sort((a, b) => b.length - a.length);
  return zh[0] || lines[0] || '';
}

function contentText(content) {
  if (typeof content === 'string') return content;
  if (!Array.isArray(content)) return '';
  return content.map((c) => (typeof c === 'string' ? c : c?.text || '')).join('');
}

// Title / cwd / model live near the start of a rollout, behind a large system prompt,
// so the head is read once per file and cached.
const codexHeadCache = new Map();

function readCodexHeadInfo(filePath) {
  const cached = codexHeadCache.get(filePath);
  if (cached && cached.title) return cached;
  const info = { title: '', cwd: '', model: '' };
  const head = readHead(filePath, 384 * 1024);
  for (const line of head.split(/\r?\n/)) {
    if (!line.trim()) continue;
    let obj;
    try {
      obj = JSON.parse(line);
    } catch {
      continue;
    }
    const p = obj.payload || {};
    if (obj.type === 'session_meta' && p.cwd) info.cwd = String(p.cwd);
    if (obj.type === 'turn_context' && p.cwd && !info.cwd) info.cwd = String(p.cwd);
    if (p.type === 'thread_settings_applied' && p.thread_settings?.model) info.model = String(p.thread_settings.model);
    if (obj.type === 'turn_context' && p.model && !info.model) info.model = String(p.model);
    if (!info.title) {
      let text = '';
      if (p.type === 'item_completed' && p.item?.type === 'UserMessage') text = contentText(p.item.content);
      else if (p.type === 'user_message' && p.message) text = String(p.message);
      if (text) info.title = plainSnippet(extractCodexRequestText(text), 36);
    }
    if (info.title && info.cwd && info.model) break;
  }
  if (codexHeadCache.size > 200) codexHeadCache.clear();
  codexHeadCache.set(filePath, info);
  return info;
}

function extractRunningSummary(input) {
  const m = String(input || '').match(/update_running_summary\??\.?\(\s*\{\s*summary\s*:\s*(["'`])([\s\S]*?)\1/);
  return m ? m[2] : '';
}

/**
 * Parse a Codex rollout .jsonl tail into a live conversation summary.
 * Handles both the CLI format (function_call / agent_reasoning) and the Codex Desktop
 * format (custom_tool_call "exec" + item_completed AgentMessage / CommandExecution).
 */
function parseCodexTranscript(fileName, tailText, mtimeMs, threadTitle = '', headInfo = null) {
  let lastTaskStartedAt = 0;
  let lastTaskCompleteAt = 0;
  let lastEventTs = 0;
  let thinking = '';
  let focus = '';
  let lastTool = '';
  let lastCommand = '';
  let finalMessage = '';
  let pendingQuestion = '';
  let pendingOptions = [];
  let contextTokens = 0;
  let maxContextTokens = 0;
  let latestUserText = '';

  for (const line of String(tailText || '').split(/\r?\n/)) {
    if (!line.trim()) continue;
    let obj;
    try {
      obj = JSON.parse(line);
    } catch {
      continue; // partial first line of the tail
    }
    const ts = obj.timestamp ? Date.parse(obj.timestamp) : 0;
    if (Number.isFinite(ts) && ts > lastEventTs) lastEventTs = ts;
    const p = obj.payload || {};

    if (obj.type === 'event_msg') {
      if (p.type === 'task_started') {
        lastTaskStartedAt = ts || mtimeMs;
        pendingQuestion = '';
        pendingOptions = [];
        finalMessage = '';
        focus = '';
        thinking = '';
      } else if (p.type === 'task_complete') {
        lastTaskCompleteAt = ts || mtimeMs;
        pendingQuestion = '';
        pendingOptions = [];
        if (p.last_agent_message) finalMessage = plainSnippet(p.last_agent_message, 96);
      } else if (p.type === 'agent_reasoning' && p.text) {
        thinking = cleanSnippet(p.text, 96);
      } else if (p.type === 'agent_message' && p.message) {
        thinking = plainSnippet(p.message, 96);
      } else if (p.type === 'user_message' && p.message) {
        latestUserText = String(p.message);
      } else if (p.type === 'exec_approval_request') {
        pendingQuestion = cleanSnippet(p.command ? `确认执行: ${[].concat(p.command).join(' ')}` : '等待命令执行确认', 84);
        pendingOptions = ['允许', '拒绝'];
      } else if (p.type === 'apply_patch_approval_request') {
        pendingQuestion = '等待文件修改确认';
        pendingOptions = ['允许', '拒绝'];
      } else if (p.type === 'token_count' && p.info?.last_token_usage) {
        const lu = p.info.last_token_usage;
        const ctx = Number(lu.total_tokens || 0) || Number(lu.input_tokens || 0) + Number(lu.output_tokens || 0);
        if (ctx > 0) contextTokens = ctx;
        const win = Number(p.info.model_context_window || 0);
        if (win > 0) maxContextTokens = win;
      } else if (p.type === 'item_completed' && p.item) {
        const it = p.item;
        if (it.type === 'AgentMessage') {
          const t = plainSnippet(contentText(it.content), 96);
          if (t) thinking = t;
        } else if (it.type === 'UserMessage') {
          latestUserText = contentText(it.content);
        } else if (it.type === 'CommandExecution') {
          const cmd = Array.isArray(it.command) ? it.command[it.command.length - 1] : it.command;
          lastCommand = cleanSnippet(String(cmd || '').split(/\r?\n/)[0], 40);
          lastTool = 'exec_command';
        } else if (it.type === 'Extension' && /search|web/i.test(String(it.kind || ''))) {
          lastTool = 'web__run';
        } else if (it.type === 'Reasoning') {
          const s = (it.summary_text || []).map((x) => (typeof x === 'string' ? x : x?.text || '')).join(' ');
          if (s.trim()) thinking = cleanSnippet(s, 96);
        }
      }
    } else if (obj.type === 'response_item') {
      if (p.type === 'custom_tool_call') {
        const summary = extractRunningSummary(p.input);
        if (summary) focus = cleanSnippet(summary, 64);
        const names = (String(p.input || '').match(/tools\.([A-Za-z0-9_]+)/g) || [])
          .map((n) => n.slice(6))
          .filter((n) => !/running_summary/.test(n));
        if (names.length) lastTool = names[names.length - 1];
        else if (p.name && p.name !== 'exec') lastTool = p.name;
      } else if (p.type === 'function_call') {
        if (p.name === 'request_user_input') {
          const args = parseMaybeJson(p.arguments);
          const q0 = Array.isArray(args?.questions) ? args.questions[0] : null;
          if (q0?.question) {
            pendingQuestion = cleanSnippet(q0.question, 84);
            pendingOptions = Array.isArray(q0.options)
              ? q0.options.slice(0, 3).map((o) => cleanSnippet(o?.label || '', 24)).filter(Boolean)
              : [];
          }
        } else if (p.name === 'update_plan') {
          const args = parseMaybeJson(p.arguments);
          const step = Array.isArray(args?.plan) ? args.plan.find((s) => s?.status === 'in_progress') : null;
          if (step?.step) focus = cleanSnippet(step.step, 64);
          lastTool = 'update_plan';
        } else if (p.name) {
          lastTool = p.name;
        }
      } else if (p.type === 'function_call_output' || p.type === 'custom_tool_call_output') {
        pendingQuestion = '';
        pendingOptions = [];
      } else if (p.type === 'reasoning' && Array.isArray(p.summary)) {
        const s = p.summary.find((x) => x?.text)?.text;
        if (s) thinking = cleanSnippet(s, 96);
      }
    }
  }

  const updatedAt = Math.max(mtimeMs, lastEventTs);
  const age = Date.now() - updatedAt;
  const turnOpen = lastTaskStartedAt > lastTaskCompleteAt;
  const isWaitingAnswer = Boolean(pendingQuestion) && lastTaskStartedAt >= lastTaskCompleteAt && age < 15 * 60 * 1000;
  // Long commands write nothing while they run, so allow a generous quiet period
  const isThinking = !isWaitingAnswer && turnOpen && age < 5 * 60 * 1000;

  let detail;
  if (isWaitingAnswer) {
    detail = `❓ ${pendingQuestion}`;
  } else if (isThinking) {
    if (focus && hasChinese(focus) && thinking && hasChinese(thinking)) detail = `⚡ ${focus} · ${thinking}`;
    else if (thinking && hasChinese(thinking)) detail = `💭 ${thinking}`;
    else if (focus) detail = `⚡ ${focus}`;
    else if (lastTool === 'exec_command' && lastCommand) detail = `⚡ 正在执行: ${lastCommand}`;
    else if (lastTool) detail = `⚡ 正在${translateToolName(lastTool)}…`;
    else detail = '💭 正在思考中…';
  } else if (finalMessage) {
    detail = `✓ ${finalMessage}`;
  } else {
    detail = formatDetailZh({ isWaitingAnswer, pendingQuestion, isThinking, thinking, focus, lastTool });
  }

  const info = headInfo || {};
  const latestAsk = plainSnippet(extractCodexRequestText(latestUserText), 36);
  const cwdName = info.cwd ? path.basename(String(info.cwd).replace(/[\\/]+$/, '')) : '';
  const idMatch = String(fileName).match(/([0-9a-f]{8}-[0-9a-f-]{27})/i);
  return {
    appId: 'codex',
    appLabel: 'Codex',
    id: idMatch ? idMatch[1] : fileName,
    title: threadTitle || info.title || latestAsk || cwdName || (idMatch ? idMatch[1].slice(0, 8) : 'Codex'),
    thinking: detail,
    isThinking,
    isWaitingAnswer,
    questionText: pendingQuestion,
    questionOptions: pendingOptions,
    contextTokens,
    maxContextTokens: maxContextTokens || inferMaxContextTokens(info.model || '', 'codex'),
    updatedAt,
  };
}

// Sub-agent rollouts are named <parent-uuid>_<child-uuid>.jsonl
const CODEX_SUBAGENT_RE = /([0-9a-f]{8}-[0-9a-f-]{27})_([0-9a-f]{8}-[0-9a-f-]{27})\.jsonl$/i;

function isPreheatCwd(cwd) {
  if (!cwd) return false;
  const norm = String(cwd).replace(/[\\/]+$/, '').toLowerCase();
  return norm.endsWith('cc-pet\\preheat-cwd') || norm.endsWith('cc-pet/preheat-cwd') || norm.endsWith('preheat-cwd');
}

function readCodexConversations(isRunning) {
  const maxAgeMs = isRunning ? 30 * 60 * 1000 : 5 * 60 * 1000;
  const files = findRecentCodexSessions(maxAgeMs);
  if (!files.length) return [];
  const names = readCodexThreadNames();
  const now = Date.now();

  // A parent thread is "active" while one of its sub-agents is still writing
  const childActivity = new Map();
  for (const f of files) {
    const m = f.name.match(CODEX_SUBAGENT_RE);
    if (m) childActivity.set(m[1], Math.max(childActivity.get(m[1]) || 0, f.mtimeMs));
  }

  return files
    .filter((f) => !CODEX_SUBAGENT_RE.test(f.name))
    .map((f) => {
      const headInfo = readCodexHeadInfo(f.path);
      if (isPreheatCwd(headInfo?.cwd)) return null;
      const idMatch = f.name.match(/([0-9a-f]{8}-[0-9a-f-]{27})/i);
      const id = idMatch ? idMatch[1] : '';
      const title = id ? names.get(id) || '' : '';
      let tail = readTail(f.path, 64 * 1024);
      // A long turn with big tool outputs can push task_started out of the window,
      // which made an active turn look idle. Look further back in that case.
      if (!/task_started|task_complete/.test(tail)) {
        tail = readTail(f.path, 512 * 1024);
      }
      const mtimeMs = Math.max(f.mtimeMs, childActivity.get(id) || 0);
      return parseCodexTranscript(f.name, tail, mtimeMs, title, headInfo);
    })
    .filter((c) => c && now - c.updatedAt <= maxAgeMs);
}

// ---------------- Claude Code transcripts ----------------
// Read straight from <config>/projects/<project>/<session>.jsonl by mtime. This no longer
// depends on ~/.claude/sessions/*.json, which not every Claude Code version writes.

const CLAUDE_DESKTOP_SKIP_DIRS = new Set([
  'cache', 'code cache', 'gpucache', 'dawncache', 'dawngraphitecache', 'dawnwebgpucache', 'indexeddb',
  'local storage', 'session storage', 'partitions', 'blob_storage', 'service worker', 'logs',
  'crashpad', 'shared dictionary', 'webstorage', 'vm_bundles', 'node_modules', 'sentry', 'extensions',
]);
let claudeDesktopRootsCache = { at: 0, roots: [] };

function getClaudeDesktopDataDirs() {
  const dirs = [];
  if (process.platform === 'win32') {
    dirs.push(path.join(process.env.APPDATA || path.join(os.homedir(), 'AppData', 'Roaming'), 'Claude'));
    // Microsoft Store (MSIX) installs redirect %APPDATA% into the package's LocalCache
    const pkgRoot = path.join(process.env.LOCALAPPDATA || path.join(os.homedir(), 'AppData', 'Local'), 'Packages');
    try {
      for (const name of fs.readdirSync(pkgRoot)) {
        if (/^(Claude|Anthropic)[^\\/]*_[a-z0-9]+$/i.test(name)) {
          dirs.push(path.join(pkgRoot, name, 'LocalCache', 'Roaming', 'Claude'));
        }
      }
    } catch {
      // no Packages folder
    }
  } else if (process.platform === 'darwin') {
    dirs.push(path.join(os.homedir(), 'Library', 'Application Support', 'Claude'));
  } else {
    dirs.push(path.join(os.homedir(), '.config', 'Claude'));
  }
  return dirs.filter((d) => fs.existsSync(d));
}

// kept for diagnostics / backwards compatibility
function getClaudeDesktopDataDir() {
  return getClaudeDesktopDataDirs()[0] || '';
}

// Claude Desktop runs its local agent sessions with their own Claude Code config dirs
// somewhere under its app-data folder; find any "<...>/.claude/projects" there.
function findClaudeDesktopProjectRoots() {
  const now = Date.now();
  if (now - claudeDesktopRootsCache.at < 60000) return claudeDesktopRootsCache.roots;
  const roots = [];
  let visited = 0;
  function walk(dir, depth) {
    if (depth > 7 || visited > 4000 || roots.length >= 20) return;
    let entries = [];
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true });
    } catch {
      return;
    }
    for (const ent of entries) {
      if (!ent.isDirectory()) continue;
      visited += 1;
      const full = path.join(dir, ent.name);
      if (ent.name === '.claude') {
        const proj = path.join(full, 'projects');
        if (fs.existsSync(proj)) roots.push(proj);
        continue;
      }
      if (CLAUDE_DESKTOP_SKIP_DIRS.has(ent.name.toLowerCase())) continue;
      walk(full, depth + 1);
    }
  }
  for (const base of getClaudeDesktopDataDirs()) walk(base, 0);
  claudeDesktopRootsCache = { at: now, roots };
  return roots;
}

function getClaudeProjectRoots() {
  const roots = [];
  const seen = new Set();
  const add = (dir, source) => {
    const key = path.resolve(dir).toLowerCase();
    if (seen.has(key) || !fs.existsSync(dir)) return;
    seen.add(key);
    roots.push({ dir, source });
  };
  if (process.env.CLAUDE_CONFIG_DIR) add(path.join(process.env.CLAUDE_CONFIG_DIR, 'projects'), 'cli');
  add(path.join(os.homedir(), '.claude', 'projects'), 'cli');
  for (const dir of findClaudeDesktopProjectRoots()) add(dir, 'desktop');
  return roots;
}

function findRecentClaudeTranscripts(maxAgeMs) {
  const now = Date.now();
  const results = [];
  for (const root of getClaudeProjectRoots()) {
    let projects = [];
    try {
      projects = fs.readdirSync(root.dir, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const proj of projects) {
      if (!proj.isDirectory()) continue;
      if (/cc-pet[-_]preheat[-_]cwd$/i.test(proj.name) || /preheat-cwd$/i.test(proj.name)) continue;
      const projDir = path.join(root.dir, proj.name);
      let files = [];
      try {
        files = fs.readdirSync(projDir, { withFileTypes: true });
      } catch {
        continue;
      }
      // Only top-level <session>.jsonl; sub-agent transcripts live in nested folders
      for (const f of files) {
        if (!f.isFile() || !f.name.endsWith('.jsonl')) continue;
        const full = path.join(projDir, f.name);
        try {
          const st = fs.statSync(full);
          if (now - st.mtimeMs <= maxAgeMs) {
            results.push({ path: full, sessionId: f.name.replace(/\.jsonl$/, ''), mtimeMs: st.mtimeMs, source: root.source, project: proj.name });
          }
        } catch {
          // ignore
        }
      }
    }
  }
  results.sort((a, b) => b.mtimeMs - a.mtimeMs);
  return results.slice(0, 4);
}

function isClaudeNoiseText(text) {
  const t = String(text || '').trim();
  return (
    !t ||
    t.startsWith('<') || // <command-name>, <local-command-stdout>, <system-reminder> ...
    t.startsWith('Caveat:') ||
    /^\[Request interrupted/i.test(t)
  );
}

function claudeUserText(message) {
  const c = message?.content;
  if (typeof c === 'string') return c;
  if (!Array.isArray(c)) return '';
  return c.filter((b) => b?.type === 'text').map((b) => b.text || '').join('\n');
}

function claudeToolHint(name, input) {
  const i = input || {};
  const base = (p) => (p ? path.win32.basename(String(p)) : '');
  switch (name) {
    case 'Bash':
      return cleanSnippet(i.description || String(i.command || '').split(/\r?\n/)[0], 36);
    case 'Read':
    case 'Edit':
    case 'MultiEdit':
    case 'Write':
    case 'NotebookEdit':
      return base(i.file_path || i.notebook_path);
    case 'Grep':
    case 'Glob':
      return cleanSnippet(i.pattern || '', 30);
    case 'WebSearch':
      return cleanSnippet(i.query || '', 30);
    case 'WebFetch':
      try {
        return new URL(i.url).host;
      } catch {
        return '';
      }
    case 'Task':
    case 'Agent':
      return cleanSnippet(i.description || '', 30);
    default:
      return '';
  }
}

const claudeHeadCache = new Map();

function readClaudeHeadTitle(filePath) {
  const cached = claudeHeadCache.get(filePath);
  if (cached !== undefined) return cached;
  let title = '';
  const head = readHead(filePath, 256 * 1024);
  for (const line of head.split(/\r?\n/)) {
    if (!line.trim()) continue;
    let obj;
    try {
      obj = JSON.parse(line);
    } catch {
      continue;
    }
    if (obj.type === 'user' && !obj.isMeta && !obj.isSidechain) {
      const text = claudeUserText(obj.message);
      if (!isClaudeNoiseText(text)) {
        title = plainSnippet(text.split(/\r?\n/).find((l) => l.trim()) || text, 36);
        break;
      }
    }
  }
  if (claudeHeadCache.size > 200) claudeHeadCache.clear();
  // Only cache a found title: a brand-new session may not have its first prompt yet
  if (title) claudeHeadCache.set(filePath, title);
  return title;
}

/**
 * Parse a Claude Code session transcript tail into a live conversation summary.
 */
function parseClaudeTranscript(tailText, mtimeMs, { sessionId = '', headTitle = '', source = 'cli', project = '' } = {}) {
  let explicitTitle = '';
  let latestPrompt = '';
  let lastText = '';
  let thinkingText = '';
  let focus = '';
  let lastTool = '';
  let lastToolHint = '';
  let pendingQuestion = '';
  let pendingOptions = [];
  let askToolId = '';
  let contextTokens = 0;
  let model = '';
  let lastKind = ''; // 'prompt' | 'tool_result' | 'assistant_text' | 'assistant_tool' | 'assistant_thinking' | 'interrupted'
  let endTurn = false;
  let lastApiError = '';
  const pendingTools = new Map();

  for (const line of String(tailText || '').split(/\r?\n/)) {
    if (!line.trim()) continue;
    let obj;
    try {
      obj = JSON.parse(line);
    } catch {
      continue;
    }
    if (obj.type === 'summary' && obj.summary) explicitTitle = String(obj.summary);
    if ((obj.type === 'custom-title' || obj.type === 'ai-title') && (obj.customTitle || obj.title || obj.aiTitle)) {
      explicitTitle = String(obj.customTitle || obj.title || obj.aiTitle);
    }
    if (obj.isSidechain) continue; // sub-agent chatter: the file mtime already counts as activity

    if (obj.type === 'user' && obj.message) {
      const c = obj.message.content;
      const results = Array.isArray(c) ? c.filter((b) => b?.type === 'tool_result') : [];
      for (const r of results) {
        pendingTools.delete(r.tool_use_id);
        if (r.tool_use_id && r.tool_use_id === askToolId) {
          pendingQuestion = '';
          pendingOptions = [];
          askToolId = '';
        }
      }
      const text = claudeUserText(obj.message);
      if (/^\[Request interrupted/i.test(text.trim())) {
        lastKind = 'interrupted';
        pendingTools.clear();
        pendingQuestion = '';
        continue;
      }
      if (results.length) {
        lastKind = 'tool_result';
        endTurn = false;
      } else if (!obj.isMeta && !isClaudeNoiseText(text)) {
        latestPrompt = text;
        lastKind = 'prompt';
        endTurn = false;
        lastText = '';
        thinkingText = '';
        pendingQuestion = '';
        pendingOptions = [];
      }
      continue;
    }

    if (obj.type === 'assistant' && obj.message) {
      const m = obj.message;
      lastApiError = '';
      if (obj.isApiErrorMessage || m.model === '<synthetic>') {
        // Claude Code records failed requests as synthetic assistant messages
        const errText = (Array.isArray(m.content) ? m.content : []).map((b) => b?.text || '').join(' ');
        if (/error|失败|错误/i.test(errText)) {
          lastApiError = cleanSnippet(errText.replace(/^API Error:\s*/i, ''), 80);
          lastKind = 'api_error';
          continue;
        }
      }
      if (m.model && m.model !== '<synthetic>') model = String(m.model);
      if (m.usage) {
        const u = m.usage;
        const ctx =
          Number(u.input_tokens || 0) +
          Number(u.cache_creation_input_tokens || 0) +
          Number(u.cache_read_input_tokens || 0) +
          Number(u.output_tokens || 0);
        if (ctx > 0) contextTokens = ctx;
      }
      endTurn = m.stop_reason === 'end_turn' || m.stop_reason === 'stop_sequence';
      for (const blk of Array.isArray(m.content) ? m.content : []) {
        if (blk.type === 'thinking') {
          if (blk.thinking) thinkingText = cleanSnippet(blk.thinking, 96);
          lastKind = 'assistant_thinking';
        } else if (blk.type === 'text' && blk.text) {
          lastText = blk.text;
          lastKind = 'assistant_text';
        } else if (blk.type === 'tool_use' && blk.name) {
          pendingTools.set(blk.id, blk.name);
          lastKind = 'assistant_tool';
          if (blk.name === 'AskUserQuestion') {
            const q0 = Array.isArray(blk.input?.questions) ? blk.input.questions[0] : null;
            if (q0?.question) {
              pendingQuestion = cleanSnippet(q0.question, 84);
              pendingOptions = Array.isArray(q0.options)
                ? q0.options.slice(0, 3).map((o) => cleanSnippet(typeof o === 'string' ? o : o?.label || '', 24)).filter(Boolean)
                : [];
              askToolId = blk.id;
            }
            continue;
          }
          if (blk.name === 'TodoWrite' && Array.isArray(blk.input?.todos)) {
            const cur = blk.input.todos.find((t) => t?.status === 'in_progress');
            focus = cur ? cleanSnippet(cur.activeForm || cur.content || '', 64) : focus;
          } else if ((blk.name === 'TaskUpdate' || blk.name === 'TaskCreate') && blk.input?.activeForm && (blk.input.status === 'in_progress' || blk.name === 'TaskCreate')) {
            focus = cleanSnippet(blk.input.activeForm, 64);
          }
          lastTool = blk.name;
          lastToolHint = claudeToolHint(blk.name, blk.input);
        }
      }
    }
  }

  const age = Date.now() - mtimeMs;
  const isWaitingAnswer = Boolean(pendingQuestion) && age < 15 * 60 * 1000;
  // A final text block with nothing pending means the turn is over, even if stop_reason
  // wasn't recorded; give streaming a few seconds before deciding.
  const turnOver =
    lastKind === 'interrupted' ||
    lastKind === 'api_error' ||
    endTurn ||
    (lastKind === 'assistant_text' && pendingTools.size === 0 && age > 8000);
  const quietLimit = pendingTools.size ? 10 * 60 * 1000 : 2 * 60 * 1000;
  const isThinking = !isWaitingAnswer && !turnOver && Boolean(lastKind) && age < quietLimit;

  const textSnippet = plainSnippet(lastText, 96);
  let detail;
  if (isWaitingAnswer) {
    detail = `❓ ${pendingQuestion}`;
  } else if (isThinking) {
    const said = hasChinese(textSnippet) ? textSnippet : hasChinese(thinkingText) ? thinkingText : '';
    if (focus && said) detail = `⚡ ${focus} · ${said}`;
    else if (said) detail = `💭 ${said}`;
    else if (focus) detail = `⚡ ${focus}`;
    else if (pendingTools.size && lastTool) detail = `⚡ 正在${translateToolName(lastTool)}${lastToolHint ? `: ${lastToolHint}` : '…'}`;
    else detail = '💭 正在思考中…';
  } else if (lastKind === 'api_error') {
    detail = `⚠ 请求失败: ${lastApiError}`;
  } else if (lastKind === 'interrupted') {
    detail = '⏹ 已中断';
  } else if (textSnippet) {
    detail = `✓ ${textSnippet}`;
  } else {
    detail = '✓ 等待输入';
  }

  const promptTitle = plainSnippet((latestPrompt.split(/\r?\n/).find((l) => l.trim()) || ''), 36);
  const projectName = project ? project.split('-').filter(Boolean).pop() : '';
  const isDesktop = source === 'desktop';
  return {
    appId: isDesktop ? 'claude-desktop' : 'claude',
    appLabel: isDesktop ? 'Claude Desktop' : 'Claude Code',
    id: sessionId,
    title: cleanSnippet(explicitTitle, 36) || headTitle || promptTitle || projectName || 'Claude',
    thinking: detail,
    isThinking,
    isWaitingAnswer,
    questionText: pendingQuestion,
    questionOptions: pendingOptions,
    contextTokens,
    // usage above the inferred cap means the model has a bigger window than we know of
    maxContextTokens:
      contextTokens > inferMaxContextTokens(model, 'claude') ? 1000000 : inferMaxContextTokens(model, 'claude'),
    updatedAt: mtimeMs,
    hasActivity: Boolean(lastKind),
  };
}

function readClaudeConversations(isRunning) {
  const maxAgeMs = isRunning ? 30 * 60 * 1000 : 5 * 60 * 1000;
  const files = findRecentClaudeTranscripts(maxAgeMs);
  return files
    .map((f) => {
    let tail = readTail(f.path, 96 * 1024);
    return parseClaudeTranscript(tail, f.mtimeMs, {
      sessionId: f.sessionId,
      headTitle: readClaudeHeadTitle(f.path),
      source: f.source,
      project: f.project,
    });
  })
    // a session with only slash commands (/model, /login ...) has nothing to show
    .filter((c) => c && c.hasActivity);
}

function collectLiveConversations(sessions) {
  const byId = Object.fromEntries(sessions.map((s) => [s.id, s]));
  const compareConv = (a, b) => {
    if (Boolean(a.isWaitingAnswer) !== Boolean(b.isWaitingAnswer)) return a.isWaitingAnswer ? -1 : 1;
    if (a.isThinking !== b.isThinking) return a.isThinking ? -1 : 1;
    return b.updatedAt - a.updatedAt;
  };

  const claudeConvs = readClaudeConversations(Boolean(byId.claude?.running || byId['claude-desktop']?.running));
  const perApp = [
    readAntigravityConversations(Boolean(byId.agy?.running)),
    readCodexConversations(Boolean(byId.codex?.running)),
    // Claude Code and Claude Desktop sessions compete for a slot separately
    claudeConvs.filter((c) => c.appId === 'claude'),
    claudeConvs.filter((c) => c.appId === 'claude-desktop'),
  ]
    .map((list) => {
      list.sort(compareConv);
      return list[0];
    })
    .filter(Boolean);

  perApp.sort(compareConv);

  // only real conversations are shown; no placeholder card when an app has none
  return perApp.slice(0, 2);
}

/**
 * Classify raw Win32_Process entries into active session counts per target app.
 * @param {Array<{Name?: string, ExecutablePath?: string, CommandLine?: string}>} procs
 */
function classifyProcesses(procs) {
  const counts = {
    codex: 0,
    agy: 0,
    claude: 0,
    'claude-desktop': 0,
  };

  for (const proc of procs) {
    if (!proc || !proc.Name) continue;
    const name = String(proc.Name).toLowerCase();
    const exe = String(proc.ExecutablePath || '');
    const cmd = String(proc.CommandLine || '');
    const isSubprocess = /--type=/i.test(cmd);

    if (name === 'chatgpt.exe') {
      if (!isSubprocess && (/openai\.codex/i.test(exe) || /openai\.codex/i.test(cmd))) {
        counts.codex += 1;
      }
      continue;
    }

    if (name === 'codex.exe') {
      if (!/\b(app-server|exec-server)\b/i.test(cmd)) {
        counts.codex += 1;
      }
      continue;
    }

    if (name === 'antigravity.exe') {
      if (!isSubprocess) {
        counts.agy += 1;
      }
      continue;
    }

    if (name === 'claude.exe') {
      if (isSubprocess) continue;
      const isDesktop =
        /anthropicclaude/i.test(exe) ||
        /anthropicclaude/i.test(cmd) ||
        /windowsapps[\\/]claude/i.test(exe) ||
        /windowsapps[\\/]claude/i.test(cmd) ||
        /[\\/]claude[\\/]claude\.exe/i.test(exe);
      if (isDesktop) {
        counts['claude-desktop'] += 1;
      } else {
        counts.claude += 1;
      }
      continue;
    }

    if (name === 'node.exe') {
      if (/cc-pet|ai-show|agy-statusline\.js/i.test(cmd)) continue;
      if (/@openai[\\/]codex|[\\/]codex(\.js|\.mjs|\.cjs)?(\s|"|$)/i.test(cmd)) {
        counts.codex += 1;
      } else if (/agy-node|antigravity-cli|[\\/]agy(\.js|\.mjs)?(\s|"|$)/i.test(cmd)) {
        counts.agy += 1;
      } else if (/@anthropic-ai[\\/]claude-code|claude-code|[\\/]claude[\\/]cli\.js/i.test(cmd)) {
        counts.claude += 1;
      }
    }
  }

  return SESSION_TARGETS.map((t) => ({
    id: t.id,
    label: t.label,
    running: counts[t.id] > 0,
    count: counts[t.id],
  }));
}

function stopPsWorker() {
  if (pendingQuery) {
    clearTimeout(pendingQuery.timer);
    const finish = pendingQuery.finish;
    pendingQuery = null;
    finish(null);
  }
  psStdoutBuf = '';
  const proc = psWorker;
  psWorker = null;
  if (proc) {
    try {
      proc.stdin?.end();
    } catch {}
    if (!proc.killed) {
      try {
        proc.kill();
      } catch {}
    }
  }
}

function appendSessionSpawnLog(line) {
  try {
    const logPath = path.join(os.tmpdir(), 'cc-pet-spawn.log');
    fs.appendFileSync(logPath, `${new Date().toISOString()} ${line}\n`, 'utf8');
  } catch {}
}

function ensurePsWorker() {
  if (psWorker && !psWorker.killed && psWorker.stdin && !psWorker.stdin.destroyed) {
    return psWorker;
  }
  psStdoutBuf = '';
  appendSessionSpawnLog('[session-detector] spawn powershell.exe');
  const proc = spawn(
    'powershell.exe',
    ['-NoProfile', '-NonInteractive', '-NoLogo', '-WindowStyle', 'Hidden', '-ExecutionPolicy', 'Bypass', '-Command', PS_WORKER_SCRIPT],
    { windowsHide: true, stdio: ['pipe', 'pipe', 'ignore'] }
  );
  // EPIPE on a dying worker is emitted asynchronously; without a listener it crashes the app
  proc.stdin.on('error', () => {});
  proc.stdout.setEncoding('utf8');
  proc.stdout.on('data', (chunk) => {
    psStdoutBuf += chunk;
    let nlIdx;
    while ((nlIdx = psStdoutBuf.indexOf('\n')) !== -1) {
      const line = psStdoutBuf.slice(0, nlIdx).trim();
      psStdoutBuf = psStdoutBuf.slice(nlIdx + 1);
      if (pendingQuery) {
        clearTimeout(pendingQuery.timer);
        const finish = pendingQuery.finish;
        pendingQuery = null;
        finish(line);
      }
    }
  });
  proc.on('error', () => {
    if (psWorker === proc) psWorker = null;
    if (pendingQuery) {
      clearTimeout(pendingQuery.timer);
      const finish = pendingQuery.finish;
      pendingQuery = null;
      finish(null);
    }
  });
  proc.on('exit', () => {
    if (psWorker === proc) psWorker = null;
    if (pendingQuery) {
      clearTimeout(pendingQuery.timer);
      const finish = pendingQuery.finish;
      pendingQuery = null;
      finish(null);
    }
  });
  psWorker = proc;
  return proc;
}

function refreshActiveSessions() {
  if (inFlight) return Promise.resolve({ sessions: cachedSessions, conversations: cachedConversations });
  inFlight = true;

  return new Promise((resolve) => {
    const finish = (rawLine) => {
      inFlight = false;
      if (rawLine !== null) {
        const raw = String(rawLine || '').trim();
        if (!raw) {
          cachedSessions = classifyProcesses([]);
        } else {
          try {
            const parsed = JSON.parse(raw);
            const list = Array.isArray(parsed) ? parsed : [parsed];
            cachedSessions = classifyProcesses(list);
            lastClaudeProcSnapshot = list
              .filter((x) => /claude/i.test(`${x?.Name || ''} ${x?.ExecutablePath || ''}`))
              .map((x) => ({ name: x.Name, exe: x.ExecutablePath || '', isSubprocess: /--type=/i.test(String(x.CommandLine || '')) }));
          } catch {
            // Keep last known good snapshot on transient parse errors
          }
        }
      }
      try {
        cachedConversations = collectLiveConversations(cachedSessions);
      } catch {
        // ignore
      }
      if (typeof sessionUpdateListener === 'function') {
        try {
          sessionUpdateListener({ sessions: cachedSessions, conversations: cachedConversations });
        } catch {
          // ignore listener errors
        }
      }
      resolve({ sessions: cachedSessions, conversations: cachedConversations });
    };

    try {
      const proc = ensurePsWorker();
      const timer = setTimeout(() => {
        if (pendingQuery && pendingQuery.finish === finish) {
          pendingQuery = null;
          stopPsWorker();
          finish(null);
        }
      }, 4000);
      pendingQuery = { finish, timer };
      proc.stdin.write('1\n');
    } catch {
      stopPsWorker();
      finish(null);
    }
  });
}

function getActiveSessions() {
  return cachedSessions;
}

function getLiveConversations() {
  return cachedConversations;
}

function startSessionPolling(intervalMs = 3000, onUpdate = null) {
  stopSessionPolling();
  sessionUpdateListener = typeof onUpdate === 'function' ? onUpdate : null;
  refreshActiveSessions();
  pollTimer = setInterval(() => {
    refreshActiveSessions();
  }, intervalMs);
}

function stopSessionPolling() {
  if (pollTimer) {
    clearInterval(pollTimer);
    pollTimer = null;
  }
  sessionUpdateListener = null;
  stopPsWorker();
}

module.exports = {
  // diagnostics
  getClaudeProjectRoots,
  findRecentClaudeTranscripts,
  readClaudeHeadTitle,
  readTail,
  getClaudeDesktopDataDir,
  getClaudeDesktopDataDirs,
  getLastClaudeProcSnapshot: () => lastClaudeProcSnapshot,
  SESSION_TARGETS,
  classifyProcesses,
  parseAntigravityTranscript,
  parseCodexTranscript,
  parseClaudeTranscript,
  readCodexHeadInfo,
  refreshActiveSessions,
  getActiveSessions,
  getLiveConversations,
  startSessionPolling,
  stopSessionPolling,
};
