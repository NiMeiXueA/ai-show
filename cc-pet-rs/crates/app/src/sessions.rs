use serde_json::{json, Value};
use std::collections::HashMap;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};

pub fn detect_active_sessions() -> Vec<Value> {
    let mut counts: HashMap<&'static str, usize> = HashMap::new();

    unsafe {
        if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            if Process32FirstW(snap, &mut entry).is_ok() {
                loop {
                    let len = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let raw_name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                    let lower = raw_name.to_ascii_lowercase();
                    match lower.as_str() {
                        "codex.exe" | "chatgpt.exe" => *counts.entry("codex").or_insert(0) += 1,
                        "antigravity.exe" => *counts.entry("agy").or_insert(0) += 1,
                        "claude.exe" => {
                            if raw_name == "Claude.exe" {
                                *counts.entry("claude-desktop").or_insert(0) += 1;
                            } else {
                                *counts.entry("claude").or_insert(0) += 1;
                            }
                        }
                        _ => {}
                    }
                    if Process32NextW(snap, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
    }

    [
        ("codex", "Codex"),
        ("agy", "Antigravity"),
        ("claude", "Claude"),
        ("claude-desktop", "Claude Desktop"),
    ]
    .into_iter()
    .map(|(id, label)| {
        let count = counts.get(id).copied().unwrap_or(0);
        json!({
            "id": id,
            "label": label,
            "running": count > 0,
            "count": count,
        })
    })
    .collect()
}

use cc_pet_sources::{claude_config_dir, codex_home_dir, home_dir};
use serde_json::Value as JsonValue;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

fn file_mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn now_ms_conv() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn read_head_text(path: &Path, max_bytes: usize) -> String {
    let Ok(mut f) = File::open(path) else {
        return String::new();
    };
    let mut buf = vec![0u8; max_bytes];
    let n = f.read(&mut buf).unwrap_or(0);
    String::from_utf8_lossy(&buf[..n]).to_string()
}

fn read_tail_text(path: &Path, max_bytes: u64) -> String {
    let Ok(mut f) = File::open(path) else {
        return String::new();
    };
    let Ok(len) = f.metadata().map(|m| m.len()) else {
        return String::new();
    };
    let start = len.saturating_sub(max_bytes);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut buf = Vec::new();
    if f.read_to_end(&mut buf).is_err() {
        return String::new();
    }
    String::from_utf8_lossy(&buf).to_string()
}

fn clean_snippet(s: &str, max_chars: usize) -> String {
    let collapsed: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// Strip inline markdown (`code`, **bold**, [text](url), images) down to plain text.
fn strip_inline_markdown(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            // code / emphasis markers; a lone '_' (snake_case) is kept, "__" is dropped
            '`' | '*' => {}
            '_' if next == Some('_') => {
                i += 2;
                continue;
            }
            '!' if next == Some('[') => {}
            '[' => {
                // [text](url) -> text
                if let Some(close) = chars[i + 1..].iter().position(|&x| x == ']').map(|p| p + i + 1) {
                    if close + 1 < chars.len() && chars[close + 1] == '(' {
                        if let Some(end) = chars[close + 2..].iter().position(|&x| x == ')').map(|p| p + close + 2) {
                            out.extend(&chars[i + 1..close]);
                            i = end + 1;
                            continue;
                        }
                    }
                }
                out.push(c);
            }
            _ => out.push(c),
        }
        i += 1;
    }
    out
}

/// Turn an AI reply into a one-line digest for the pet's "done" bubble: drop code blocks,
/// tables, headings and list markers, then keep the first sentence (two if the first is tiny).
pub(crate) fn summarize_reply(text: &str, max_chars: usize) -> String {
    let mut in_fence = false;
    let mut parts: Vec<String> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || line.is_empty() || line.starts_with('|') || line.starts_with('#') {
            continue;
        }
        if line.chars().all(|c| matches!(c, '-' | '*' | '_' | '=' | ' ')) {
            continue;
        }
        let mut l = line.trim_start_matches('>').trim_start();
        for m in ["- ", "* ", "+ "] {
            if let Some(rest) = l.strip_prefix(m) {
                l = rest;
            }
        }
        let digits = l.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 {
            if let Some(rest) = l[digits..].strip_prefix(". ").or_else(|| l[digits..].strip_prefix(") ")) {
                l = rest;
            }
        }
        let cleaned = strip_inline_markdown(l);
        let cleaned = cleaned.trim();
        if !cleaned.is_empty() {
            parts.push(cleaned.to_string());
        }
    }
    let joined = parts.join(" ");
    let chars: Vec<char> = joined.chars().collect();
    let mut cut = chars.len();
    let mut sentences = 0;
    let mut depth = 0i32; // inside (…) / （…） / 「…」 a full stop does not end the sentence
    for (i, &c) in chars.iter().enumerate() {
        match c {
            '(' | '（' | '「' | '【' | '“' => depth += 1,
            ')' | '）' | '」' | '】' | '”' => depth = (depth - 1).max(0),
            _ => {}
        }
        let end = depth == 0
            && match c {
                '。' | '！' | '？' => true,
                '.' | '!' | '?' => i + 1 == chars.len() || chars[i + 1].is_whitespace(),
                _ => false,
            };
        if end {
            sentences += 1;
            if sentences >= 2 || i + 1 >= 8 {
                cut = i + 1;
                break;
            }
        }
    }
    let first: String = chars[..cut].iter().collect();
    clean_snippet(&first, max_chars)
}

/// Last prompt seen per Antigravity conversation. Long agent runs push the prompt far out
/// of the 64 KB tail, so remember it once found and only rescan deeper on a cold miss.
static AGY_PROMPTS: std::sync::Mutex<Option<HashMap<String, String>>> = std::sync::Mutex::new(None);

fn agy_prompt_cached(conv_id: &str, tpath: &Path, found_in_tail: &str) -> String {
    let mut guard = AGY_PROMPTS.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    if !found_in_tail.is_empty() {
        map.insert(conv_id.to_string(), found_in_tail.to_string());
        return found_in_tail.to_string();
    }
    if let Some(p) = map.get(conv_id) {
        return p.clone();
    }
    let deep = read_tail_text(tpath, 4 * 1024 * 1024);
    let prompt = deep
        .lines()
        .rev()
        .filter(|l| l.contains("\"USER_INPUT\""))
        .filter_map(|l| serde_json::from_str::<JsonValue>(l).ok())
        .filter_map(|o| o.get("content").and_then(|v| v.as_str()).map(agy_user_text))
        .find(|u| !u.is_empty())
        .unwrap_or_default();
    map.insert(conv_id.to_string(), prompt.clone());
    prompt
}

/// Antigravity wraps the typed text in `<USER_REQUEST>…</USER_REQUEST>` plus other tags.
fn agy_user_text(content: &str) -> String {
    let inner = match (content.find("<USER_REQUEST>"), content.find("</USER_REQUEST>")) {
        (Some(a), Some(b)) if b > a => &content[a + "<USER_REQUEST>".len()..b],
        (Some(a), None) => &content[a + "<USER_REQUEST>".len()..],
        _ => content,
    };
    inner.trim().to_string()
}

fn is_preheat_cwd(cwd: &str) -> bool {
    let norm = cwd.trim_end_matches(['\\', '/']).to_ascii_lowercase();
    !norm.is_empty()
        && (norm.ends_with("cc-pet\\preheat-cwd")
            || norm.ends_with("cc-pet/preheat-cwd")
            || norm.ends_with("preheat-cwd"))
}

fn infer_max_context(model: &str, app_id: &str) -> i64 {
    let m = model.to_ascii_lowercase();
    if m.contains("1m") {
        return 1_000_000;
    }
    if m.contains("gemini") {
        return 1_000_000;
    }
    if m.contains("codex") || m.contains("gpt-5") || app_id == "codex" {
        return 272_000;
    }
    200_000
}

fn parse_iso_ms(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

/// A Claude Code `user` line typed by the person (starts a turn), as opposed to a tool result
/// or an injected meta line, which share the `user` type.
fn is_claude_prompt_line(obj: &JsonValue) -> bool {
    if obj.get("isMeta").and_then(|v| v.as_bool()).unwrap_or(false) {
        return false;
    }
    match obj.get("message").and_then(|m| m.get("content")) {
        Some(JsonValue::String(s)) => !s.trim().is_empty(),
        Some(JsonValue::Array(blocks)) => {
            !blocks.is_empty()
                && blocks
                    .iter()
                    .all(|b| b.get("type").and_then(|v| v.as_str()) != Some("tool_result"))
        }
        _ => false,
    }
}

/// When the conversation's current phase began: the pending question while waiting, the turn
/// start while thinking, nothing otherwise. If the start is older than the log tail we read,
/// fall back to the earliest timestamp seen and mark it approximate ("超过 …").
pub(crate) fn phase_start(
    is_waiting: bool,
    is_thinking: bool,
    question_since: i64,
    turn_started_at: i64,
    earliest_ts: i64,
) -> (i64, bool) {
    let exact = if is_waiting {
        question_since
    } else if is_thinking {
        turn_started_at
    } else {
        return (0, false);
    };
    if exact > 0 {
        (exact, false)
    } else if earliest_ts > 0 {
        (earliest_ts, true)
    } else {
        (0, false)
    }
}

fn is_uuid_like(s: &str) -> bool {
    s.len() == 36
        && s.bytes()
            .enumerate()
            .all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() })
}

fn extract_codex_thread_id(file_name: &str) -> Option<String> {
    let stem = file_name.strip_suffix(".jsonl")?;
    let bytes = stem.as_bytes();
    if bytes.len() < 36 {
        return None;
    }
    // Subagent rollouts end with <parent-uuid>_<child-uuid>.jsonl
    if bytes.len() >= 73 && bytes[bytes.len() - 37] == b'_' {
        let left = &stem[stem.len() - 73..stem.len() - 37];
        let right = &stem[stem.len() - 36..];
        if is_uuid_like(left) && is_uuid_like(right) {
            return None;
        }
    }
    let tail = &stem[stem.len() - 36..];
    if is_uuid_like(tail) {
        Some(tail.to_string())
    } else {
        None
    }
}

fn walk_codex_rollouts(dir: &Path, depth: usize, now_ms: i64, max_age_ms: i64, out: &mut Vec<(PathBuf, String, i64)>) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for ent in entries.flatten() {
        let p = ent.path();
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        if ft.is_dir() {
            walk_codex_rollouts(&p, depth + 1, now_ms, max_age_ms, out);
        } else if ft.is_file() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name.ends_with(".jsonl") {
                if let Ok(meta) = ent.metadata() {
                    let mt = file_mtime_ms(&meta);
                    if now_ms - mt <= max_age_ms {
                        out.push((p, name, mt));
                    }
                }
            }
        }
    }
}

/// Codex keeps the rollout file's mtime frozen when a resumed thread appends to an
/// old rollout, so mtime alone misses resumed sessions. Its state DB
/// (`state_<N>.sqlite`, table `threads`) records the real activity time.
fn find_codex_state_db() -> Option<PathBuf> {
    let entries = std::fs::read_dir(codex_home_dir()).ok()?;
    entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let ver = name.strip_prefix("state_")?.strip_suffix(".sqlite")?.parse::<u32>().ok()?;
            Some((ver, e.path()))
        })
        .max_by_key(|(v, _)| *v)
        .map(|(_, p)| p)
}

fn recent_codex_threads_from_db(now_ms: i64, max_age_ms: i64) -> Vec<(PathBuf, i64)> {
    let Some(db) = find_codex_state_db() else {
        return Vec::new();
    };
    let Ok(conn) = cc_pet_sources::open_read_only_db(&db) else {
        return Vec::new();
    };
    let _ = conn.busy_timeout(std::time::Duration::from_millis(200));
    let sql = "SELECT rollout_path, MAX(COALESCE(updated_at_ms, updated_at * 1000), recency_at_ms) AS t \
               FROM threads WHERE archived = 0 AND t >= ?1 ORDER BY t DESC LIMIT 12";
    let Ok(mut stmt) = conn.prepare(sql) else {
        return Vec::new();
    };
    let rows = stmt.query_map([now_ms - max_age_ms], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)));
    let Ok(rows) = rows else {
        return Vec::new();
    };
    rows.flatten()
        .filter(|(p, _)| !p.is_empty())
        .map(|(p, t)| (PathBuf::from(p.strip_prefix(r"\\?\").unwrap_or(&p)), t))
        .collect()
}

fn read_codex_thread_names() -> HashMap<String, String> {
    let mut map = HashMap::new();
    let idx_path = codex_home_dir().join("session_index.jsonl");
    let tail = read_tail_text(&idx_path, 32 * 1024);
    for line in tail.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if let Ok(obj) = serde_json::from_str::<JsonValue>(t) {
            if let (Some(id), Some(name)) = (
                obj.get("id").and_then(|v| v.as_str()),
                obj.get("thread_name").and_then(|v| v.as_str()),
            ) {
                map.insert(id.to_string(), clean_snippet(name, 40));
            }
        }
    }
    map
}

fn read_codex_conversations(is_running: bool) -> Vec<JsonValue> {
    let sessions_dir = codex_home_dir().join("sessions");
    if !sessions_dir.exists() {
        return Vec::new();
    }
    let now = now_ms_conv();
    let max_age_ms = if is_running { 30 * 60 * 1000 } else { 5 * 60 * 1000 };
    let mut files = Vec::new();
    walk_codex_rollouts(&sessions_dir, 0, now, max_age_ms, &mut files);
    for (path, active_ms) in recent_codex_threads_from_db(now, max_age_ms) {
        let name = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        if !name.ends_with(".jsonl") {
            continue;
        }
        if let Some(existing) = files.iter_mut().find(|f| f.1.eq_ignore_ascii_case(&name)) {
            existing.2 = existing.2.max(active_ms);
        } else if path.is_file() {
            files.push((path, name, active_ms));
        }
    }
    if files.is_empty() {
        return Vec::new();
    }
    files.sort_by(|a, b| b.2.cmp(&a.2));
    let names = read_codex_thread_names();

    let mut out = Vec::new();
    for (path, name, mtime_ms) in files.into_iter().take(6) {
        let Some(thread_id) = extract_codex_thread_id(&name) else {
            continue;
        };
        let head = read_head_text(&path, 8192);
        let mut cwd = String::new();
        let mut model = String::new();
        for line in head.lines() {
            if let Ok(obj) = serde_json::from_str::<JsonValue>(line) {
                if obj.get("type").and_then(|v| v.as_str()) == Some("session_meta") {
                    if let Some(p) = obj.get("payload") {
                        if let Some(c) = p.get("cwd").and_then(|v| v.as_str()) {
                            cwd = c.to_string();
                        }
                        if let Some(m) = p.get("model").and_then(|v| v.as_str()) {
                            model = m.to_string();
                        }
                    }
                }
            }
        }
        if is_preheat_cwd(&cwd) {
            continue;
        }

        let mut tail = read_tail_text(&path, 64 * 1024);
        if !tail.contains("task_started") && !tail.contains("task_complete") {
            tail = read_tail_text(&path, 512 * 1024);
        }

        let mut last_task_started_at = 0i64;
        let mut last_task_complete_at = 0i64;
        let mut current_turn: Option<String> = None;
        let mut pending_call: Option<String> = None;
        let mut aborted = false;
        let mut last_event_ts = 0i64;
        let mut thinking = String::new();
        let mut last_tool = String::new();
        let mut final_message = String::new();
        let mut last_reply = String::new();
        let mut pending_question = String::new();
        let mut pending_options: Vec<String> = Vec::new();
        let mut context_tokens = 0i64;
        let mut max_context_tokens = 0i64;
        let mut latest_user_text = String::new();
        let mut question_since = 0i64;
        let mut earliest_ts = 0i64;

        for line in tail.lines() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            let Ok(obj) = serde_json::from_str::<JsonValue>(t) else {
                continue;
            };
            let ts = obj
                .get("timestamp")
                .and_then(|v| v.as_str())
                .and_then(parse_iso_ms)
                .unwrap_or(0);
            if ts > last_event_ts {
                last_event_ts = ts;
            }
            if ts > 0 && (earliest_ts == 0 || ts < earliest_ts) {
                earliest_ts = ts;
            }
            let ev_type = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let p = obj.get("payload").unwrap_or(&JsonValue::Null);
            let p_type = p.get("type").and_then(|v| v.as_str()).unwrap_or("");

            if ev_type == "event_msg" {
                match p_type {
                    "task_started" => {
                        current_turn = p.get("turn_id").and_then(|v| v.as_str()).map(str::to_owned);
                        aborted = false;
                        pending_call = None;
                        last_tool.clear();
                        last_task_started_at = if ts > 0 { ts } else { mtime_ms };
                        pending_question.clear();
                        pending_options.clear();
                        final_message.clear();
                        last_reply.clear();
                        thinking.clear();
                    }
                    "task_complete" | "turn_aborted" => {
                        let turn = p.get("turn_id").and_then(|v| v.as_str());
                        if turn.is_some() && current_turn.is_some() && turn != current_turn.as_deref() {
                            continue;
                        }
                        aborted = p_type == "turn_aborted";
                        pending_call = None;
                        last_task_complete_at = if ts > 0 { ts } else { mtime_ms };
                        pending_question.clear();
                        pending_options.clear();
                        if let Some(m) = p.get("last_agent_message").and_then(|v| v.as_str()) {
                            final_message = clean_snippet(m, 96);
                            last_reply = summarize_reply(m, 60);
                        }
                    }
                    "agent_reasoning" => {
                        if let Some(txt) = p.get("text").and_then(|v| v.as_str()) {
                            thinking = clean_snippet(txt, 96);
                        }
                    }
                    "agent_message" => {
                        if let Some(m) = p.get("message").and_then(|v| v.as_str()) {
                            thinking = clean_snippet(m, 96);
                            last_reply = summarize_reply(m, 60);
                        }
                    }
                    "user_message" => {
                        if let Some(m) = p.get("message").and_then(|v| v.as_str()) {
                            latest_user_text = m.to_string();
                        }
                    }
                    "exec_approval_request" => {
                        pending_call = p.get("call_id").and_then(|v| v.as_str()).map(str::to_owned);
                        let cmd_str = if let Some(arr) = p.get("command").and_then(|v| v.as_array()) {
                            arr.iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(" ")
                        } else {
                            p.get("command")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string()
                        };
                        pending_question = clean_snippet(
                            if cmd_str.is_empty() {
                                "等待命令执行确认".to_string()
                            } else {
                                format!("确认执行: {cmd_str}")
                            }
                            .as_str(),
                            84,
                        );
                        pending_options = vec!["允许".to_string(), "拒绝".to_string()];
                    }
                    "apply_patch_approval_request" => {
                        pending_call = p.get("call_id").and_then(|v| v.as_str()).map(str::to_owned);
                        pending_question = "等待文件修改确认".to_string();
                        pending_options = vec!["允许".to_string(), "拒绝".to_string()];
                    }
                    "token_count" => {
                        if let Some(info) = p.get("info") {
                            if let Some(lu) = info.get("last_token_usage") {
                                let total = lu.get("total_tokens").and_then(|v| v.as_i64()).unwrap_or(0);
                                let sum = lu.get("input_tokens").and_then(|v| v.as_i64()).unwrap_or(0)
                                    + lu.get("output_tokens").and_then(|v| v.as_i64()).unwrap_or(0);
                                let ctx = if total > 0 { total } else { sum };
                                if ctx > 0 {
                                    context_tokens = ctx;
                                }
                            }
                            if let Some(win) = info.get("model_context_window").and_then(|v| v.as_i64()) {
                                if win > 0 {
                                    max_context_tokens = win;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            } else if ev_type == "response_item" {
                match p_type {
                    "function_call" => {
                        let fn_name = p.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        if fn_name == "request_user_input" {
                            if let Some(args_str) = p.get("arguments").and_then(|v| v.as_str()) {
                                if let Ok(args) = serde_json::from_str::<JsonValue>(args_str) {
                                    if let Some(q0) = args.get("questions").and_then(|v| v.as_array()).and_then(|a| a.first()) {
                                        if let Some(q) = q0.get("question").and_then(|v| v.as_str()) {
                                            pending_question = clean_snippet(q, 84);
                                            pending_call = p.get("call_id").and_then(|v| v.as_str()).map(str::to_owned);
                                            pending_options.clear();
                                        }
                                    }
                                }
                            }
                        } else if !fn_name.is_empty() {
                            last_tool = fn_name.to_string();
                        }
                    }
                    "function_call_output" | "custom_tool_call_output" => {
                        if pending_call.as_deref() == p.get("call_id").and_then(|v| v.as_str()) {
                            pending_call = None;
                            pending_question.clear();
                            pending_options.clear();
                        }
                    }
                    _ => {}
                }
            }
            if pending_question.is_empty() {
                question_since = 0;
            } else if question_since == 0 {
                question_since = if ts > 0 { ts } else { mtime_ms };
            }
        }

        // mtime_ms here may come from the Codex state DB (real activity time).
        let updated_at = mtime_ms.max(last_event_ts);
        let age = now - updated_at;
        if age > max_age_ms {
            continue;
        }
        let turn_open = !aborted && last_task_started_at > last_task_complete_at;
        let is_waiting_answer = !aborted && !pending_question.is_empty()
            && last_task_started_at >= last_task_complete_at
            && age < 15 * 60 * 1000;
        let is_thinking = !is_waiting_answer && turn_open && age < 5 * 60 * 1000;
        let (phase_since, phase_approx) = phase_start(
            is_waiting_answer,
            is_thinking,
            question_since,
            last_task_started_at,
            earliest_ts,
        );

        let detail = if is_waiting_answer {
            format!("❓ {pending_question}")
        } else if is_thinking {
            if !thinking.is_empty() {
                format!("💭 {thinking}")
            } else if !last_tool.is_empty() {
                format!("⚡ 正在调用 {last_tool}…")
            } else {
                "💭 正在思考中…".to_string()
            }
        } else if aborted {
            "本轮已中断".to_string()
        } else if !final_message.is_empty() {
            format!("✓ {final_message}")
        } else {
            "✓ 本轮已完成".to_string()
        };

        let cwd_name = Path::new(&cwd)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let title = names
            .get(&thread_id)
            .cloned()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let s = clean_snippet(&latest_user_text, 36);
                if s.is_empty() { None } else { Some(s) }
            })
            .or_else(|| if cwd_name.is_empty() { None } else { Some(cwd_name) })
            .unwrap_or_else(|| thread_id.chars().take(8).collect());

        out.push(json!({
            "appId": "codex",
            "appLabel": "Codex",
            "id": thread_id,
            "title": title,
            "lastReply": last_reply,
            "thinking": detail,
            "isThinking": is_thinking,
            "isWaitingAnswer": is_waiting_answer,
            "questionText": pending_question,
            "questionOptions": pending_options,
            "contextTokens": context_tokens,
            "maxContextTokens": if max_context_tokens > 0 { max_context_tokens } else { infer_max_context(&model, "codex") },
            "updatedAt": updated_at,
            "phaseSince": phase_since,
            "phaseSinceApprox": phase_approx,
        }));
    }
    out
}

fn read_claude_conversations(is_running: bool) -> Vec<JsonValue> {
    let proj_dir = claude_config_dir().join("projects");
    if !proj_dir.exists() {
        return Vec::new();
    }
    let now = now_ms_conv();
    let max_age_ms = if is_running { 30 * 60 * 1000 } else { 5 * 60 * 1000 };
    let mut files: Vec<(PathBuf, String, String, i64)> = Vec::new();

    if let Ok(proj_ents) = std::fs::read_dir(&proj_dir) {
        for pe in proj_ents.flatten() {
            if !pe.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let proj_name = pe.file_name().to_string_lossy().to_string();
            if let Ok(ents) = std::fs::read_dir(pe.path()) {
                for ent in ents.flatten() {
                    if !ent.file_type().map(|t| t.is_file()).unwrap_or(false) {
                        continue;
                    }
                    let fname = ent.file_name().to_string_lossy().to_string();
                    if !fname.ends_with(".jsonl") || fname.starts_with("agent-") {
                        continue;
                    }
                    if let Ok(meta) = ent.metadata() {
                        let mt = file_mtime_ms(&meta);
                        if now - mt <= max_age_ms {
                            let sid = fname.trim_end_matches(".jsonl").to_string();
                            files.push((ent.path(), sid, proj_name.clone(), mt));
                        }
                    }
                }
            }
        }
    }

    files.sort_by(|a, b| b.3.cmp(&a.3));
    let mut out = Vec::new();
    for (path, sid, proj_name, mtime_ms) in files.into_iter().take(4) {
        let tail = read_tail_text(&path, 96 * 1024);
        let mut last_kind = "";
        let mut latest_prompt = String::new();
        let mut custom_title = String::new();
        // Text of the latest assistant message in this turn; Claude Code writes one JSONL
        // line per content block, so consecutive text blocks of one message are joined.
        let mut reply_text = String::new();
        let mut reply_msg_id = String::new();
        let mut pending_question = String::new();
        let mut context_tokens = 0i64;
        let mut model = String::new();
        let mut cwd = String::new();
        // Where this Claude Code session runs ("cli", "claude-desktop", "claude-vscode", ...),
        // so the pet can focus the right window when the row is clicked.
        let mut entrypoint = String::new();
        let mut last_ts = mtime_ms;
        // Start of the current turn (last real prompt) and of the pending question, for the
        // "已运行 / 已等" timer on the pet card. 0 = not seen in the tail.
        let mut turn_started_at = 0i64;
        let mut question_since = 0i64;
        let mut earliest_ts = 0i64;

        for line in tail.lines() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            let Ok(obj) = serde_json::from_str::<JsonValue>(t) else {
                continue;
            };
            if let Some(c) = obj.get("cwd").and_then(|v| v.as_str()) {
                cwd = c.to_string();
            }
            if let Some(e) = obj.get("entrypoint").and_then(|v| v.as_str()) {
                entrypoint = e.to_string();
            }
            let line_ts = obj.get("timestamp").and_then(|v| v.as_str()).and_then(parse_iso_ms).unwrap_or(0);
            if line_ts > 0 {
                last_ts = last_ts.max(line_ts);
                if earliest_ts == 0 || line_ts < earliest_ts {
                    earliest_ts = line_ts;
                }
            }
            let typ = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if typ == "custom-title" {
                if let Some(t) = obj.get("customTitle").and_then(|v| v.as_str()) {
                    custom_title = t.to_string();
                }
                continue;
            }
            if typ == "summary" && custom_title.is_empty() {
                if let Some(t) = obj.get("summary").and_then(|v| v.as_str()) {
                    custom_title = t.to_string();
                }
                continue;
            }
            if typ == "user" {
                last_kind = "user";
                pending_question.clear();
                question_since = 0;
                if is_claude_prompt_line(&obj) {
                    if line_ts > 0 {
                        turn_started_at = line_ts;
                    }
                    reply_text.clear();
                    reply_msg_id.clear();
                }
                if let Some(s) = obj.get("message").and_then(|m| m.get("content")).and_then(|v| v.as_str()) {
                    if !s.starts_with('<') {
                        latest_prompt = s.to_string();
                    }
                }
            } else if typ == "assistant" {
                last_kind = "assistant";
                if let Some(msg) = obj.get("message") {
                    if let Some(m) = msg.get("model").and_then(|v| v.as_str()) {
                        model = m.to_string();
                    }
                    if let Some(u) = msg.get("usage") {
                        let ctx = u.get("input_tokens").and_then(|v| v.as_i64()).unwrap_or(0)
                            + u.get("cache_read_input_tokens").and_then(|v| v.as_i64()).unwrap_or(0)
                            + u.get("cache_creation_input_tokens").and_then(|v| v.as_i64()).unwrap_or(0)
                            + u.get("output_tokens").and_then(|v| v.as_i64()).unwrap_or(0);
                        if ctx > 0 {
                            context_tokens = ctx;
                        }
                    }
                    if let Some(arr) = msg.get("content").and_then(|v| v.as_array()) {
                        let msg_id = msg.get("id").and_then(|v| v.as_str()).unwrap_or("");
                        for blk in arr {
                            if blk.get("type").and_then(|v| v.as_str()) == Some("text") {
                                let txt = blk.get("text").and_then(|v| v.as_str()).unwrap_or("").trim();
                                if !txt.is_empty() {
                                    if !msg_id.is_empty() && msg_id == reply_msg_id {
                                        reply_text.push('\n');
                                        reply_text.push_str(txt);
                                    } else {
                                        reply_text = txt.to_string();
                                        reply_msg_id = msg_id.to_string();
                                    }
                                }
                            }
                            if blk.get("type").and_then(|v| v.as_str()) == Some("tool_use") {
                                last_kind = "tool_use";
                                if blk.get("name").and_then(|v| v.as_str()) == Some("AskUserQuestion") {
                                    if let Some(q) = blk
                                        .get("input")
                                        .and_then(|i| i.get("questions"))
                                        .and_then(|qs| qs.as_array())
                                        .and_then(|a| a.first())
                                        .and_then(|q0| q0.get("question"))
                                        .and_then(|v| v.as_str())
                                    {
                                        pending_question = clean_snippet(q, 84);
                                        question_since = if line_ts > 0 { line_ts } else { last_ts };
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if last_kind.is_empty() || is_preheat_cwd(&cwd) {
            continue;
        }
        let age = now - last_ts;
        let is_waiting = !pending_question.is_empty() && age < 15 * 60 * 1000;
        let is_thinking = !is_waiting && age < 60 * 1000 && (last_kind == "user" || last_kind == "tool_use");
        let (phase_since, phase_approx) =
            phase_start(is_waiting, is_thinking, question_since, turn_started_at, earliest_ts);
        let detail = if is_waiting {
            format!("❓ {pending_question}")
        } else if is_thinking {
            "💭 正在思考中…".to_string()
        } else {
            "✓ 本轮已完成".to_string()
        };
        let title = {
            let p = if custom_title.trim().is_empty() {
                clean_snippet(&latest_prompt, 36)
            } else {
                clean_snippet(&custom_title, 36)
            };
            if !p.is_empty() {
                p
            } else {
                proj_name.split('-').rfind(|s| !s.is_empty()).unwrap_or("Claude").to_string()
            }
        };
        out.push(json!({
            "appId": "claude",
            "appLabel": "Claude Code",
            "entrypoint": entrypoint,
            "id": sid,
            "title": title,
            "lastReply": summarize_reply(&reply_text, 60),
            "thinking": detail,
            "isThinking": is_thinking,
            "isWaitingAnswer": is_waiting,
            "questionText": pending_question,
            "questionOptions": [],
            "contextTokens": context_tokens,
            "maxContextTokens": infer_max_context(&model, "claude"),
            "updatedAt": last_ts,
            "phaseSince": phase_since,
            "phaseSinceApprox": phase_approx,
        }));
    }
    out
}

fn read_antigravity_conversations(is_running: bool) -> Vec<JsonValue> {
    let brain_dir = home_dir().join(".gemini").join("antigravity").join("brain");
    if !brain_dir.exists() {
        return Vec::new();
    }
    let now = now_ms_conv();
    let max_age_ms = if is_running { 15 * 60 * 1000 } else { 2 * 60 * 1000 };
    let mut cands: Vec<(String, PathBuf, i64)> = Vec::new();
    if let Ok(ents) = std::fs::read_dir(&brain_dir) {
        for ent in ents.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || !ent.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let tpath = ent.path().join(".system_generated").join("logs").join("transcript.jsonl");
            if let Ok(meta) = std::fs::metadata(&tpath) {
                let mt = file_mtime_ms(&meta);
                if now - mt <= max_age_ms {
                    cands.push((name, tpath, mt));
                }
            }
        }
    }
    cands.sort_by(|a, b| b.2.cmp(&a.2));
    let mut out = Vec::new();
    for (conv_id, tpath, mtime_ms) in cands.into_iter().take(2) {
        let tail = read_tail_text(&tpath, 64 * 1024);
        let mut last_type = String::new();
        let mut last_has_tools = false;
        let mut pending_question = String::new();
        let mut turn_started_at = 0i64;
        let mut question_since = 0i64;
        let mut earliest_ts = 0i64;
        let mut context_tokens = 0i64;
        let mut model = String::new();
        let mut last_ts = mtime_ms;
        let mut latest_prompt = String::new();
        let mut reply_text = String::new();

        for line in tail.lines() {
            let Ok(obj) = serde_json::from_str::<JsonValue>(line) else {
                continue;
            };
            if let Some(t) = obj.get("type").and_then(|v| v.as_str()) {
                last_type = t.to_string();
            }
            let line_ts = obj.get("created_at").and_then(|v| v.as_str()).and_then(parse_iso_ms).unwrap_or(0);
            if line_ts > 0 {
                last_ts = last_ts.max(line_ts);
                if earliest_ts == 0 || line_ts < earliest_ts {
                    earliest_ts = line_ts;
                }
            }
            if last_type == "PLANNER_RESPONSE" {
                if let Some(m) = obj.get("model").and_then(|v| v.as_str()) {
                    model = m.to_string();
                }
                let ctx = obj.get("input_tokens").and_then(|v| v.as_i64()).unwrap_or(0)
                    + obj.get("cache_read_tokens").and_then(|v| v.as_i64()).unwrap_or(0)
                    + obj.get("output_tokens").and_then(|v| v.as_i64()).unwrap_or(0);
                if ctx > 0 {
                    context_tokens = ctx;
                }
                let tools = obj.get("tool_calls").and_then(|v| v.as_array()).map(|a| a.as_slice()).unwrap_or(&[]);
                last_has_tools = !tools.is_empty();
                if let Some(c) = obj.get("content").and_then(|v| v.as_str()) {
                    if !c.trim().is_empty() {
                        reply_text = c.to_string();
                    }
                }
                pending_question.clear();
                for tc in tools {
                    if tc.get("name").and_then(|v| v.as_str()) == Some("ask_question") {
                        if let Some(q) = tc
                            .get("args")
                            .and_then(|a| a.get("questions"))
                            .and_then(|qs| qs.as_array())
                            .and_then(|a| a.first())
                            .and_then(|q0| q0.get("question"))
                            .and_then(|v| v.as_str())
                        {
                            pending_question = clean_snippet(q, 84);
                        }
                    }
                }
                if pending_question.is_empty() {
                    question_since = 0;
                } else if question_since == 0 {
                    question_since = if line_ts > 0 { line_ts } else { last_ts };
                }
            } else if last_type == "USER_INPUT" || last_type == "GENERIC" {
                last_has_tools = false;
                pending_question.clear();
                question_since = 0;
                if last_type == "USER_INPUT" {
                    if line_ts > 0 {
                        turn_started_at = line_ts;
                    }
                    reply_text.clear();
                    if let Some(c) = obj.get("content").and_then(|v| v.as_str()) {
                        let u = agy_user_text(c);
                        if !u.is_empty() {
                            latest_prompt = u;
                        }
                    }
                }
            }
        }
        let age = now - last_ts;
        let is_waiting = !pending_question.is_empty() && age < 15 * 60 * 1000;
        let is_thinking = !is_waiting && age < 60 * 1000 && (last_type == "USER_INPUT" || last_type == "GENERIC" || last_has_tools);
        let (phase_since, phase_approx) =
            phase_start(is_waiting, is_thinking, question_since, turn_started_at, earliest_ts);
        let detail = if is_waiting {
            format!("❓ {pending_question}")
        } else if is_thinking {
            "💭 正在思考中…".to_string()
        } else {
            "✓ 本轮已完成".to_string()
        };
        let latest_prompt = agy_prompt_cached(&conv_id, &tpath, &latest_prompt);
        let title = {
            let p = clean_snippet(&latest_prompt, 36);
            if p.is_empty() { conv_id.chars().take(8).collect::<String>() } else { p }
        };
        out.push(json!({
            "appId": "agy",
            "appLabel": "Antigravity",
            "id": conv_id,
            "title": title,
            "lastReply": summarize_reply(&reply_text, 60),
            "thinking": detail,
            "isThinking": is_thinking,
            "isWaitingAnswer": is_waiting,
            "questionText": pending_question,
            "questionOptions": [],
            "contextTokens": context_tokens,
            "maxContextTokens": infer_max_context(&model, "agy"),
            "updatedAt": last_ts,
            "phaseSince": phase_since,
            "phaseSinceApprox": phase_approx,
        }));
    }
    out
}

fn compare_conv(a: &JsonValue, b: &JsonValue) -> std::cmp::Ordering {
    let aw = a.get("isWaitingAnswer").and_then(|v| v.as_bool()).unwrap_or(false);
    let bw = b.get("isWaitingAnswer").and_then(|v| v.as_bool()).unwrap_or(false);
    bw.cmp(&aw)
        .then_with(|| {
            let at = a.get("isThinking").and_then(|v| v.as_bool()).unwrap_or(false);
            let bt = b.get("isThinking").and_then(|v| v.as_bool()).unwrap_or(false);
            bt.cmp(&at)
        })
        .then_with(|| {
            let au = a.get("updatedAt").and_then(|v| v.as_i64()).unwrap_or(0);
            let bu = b.get("updatedAt").and_then(|v| v.as_i64()).unwrap_or(0);
            bu.cmp(&au)
        })
}

pub fn collect_live_conversations(sessions: &[JsonValue]) -> Vec<JsonValue> {
    let is_running = |id: &str| {
        sessions.iter().any(|s| {
            s.get("id").and_then(|v| v.as_str()) == Some(id)
                && s.get("running").and_then(|v| v.as_bool()).unwrap_or(false)
        })
    };

    let mut per_app: Vec<JsonValue> = Vec::new();
    for mut list in [
        read_antigravity_conversations(is_running("agy")),
        read_codex_conversations(is_running("codex")),
        read_claude_conversations(is_running("claude") || is_running("claude-desktop")),
    ] {
        list.sort_by(compare_conv);
        if let Some(first) = list.into_iter().next() {
            per_app.push(first);
        }
    }
    per_app.sort_by(compare_conv);
    per_app.truncate(2);
    per_app
}

#[cfg(test)]
mod phase_tests {
    use super::*;

    #[test]
    fn prompt_lines_exclude_tool_results_and_meta() {
        assert!(is_claude_prompt_line(&json!({ "message": { "content": "fix the bug" } })));
        assert!(is_claude_prompt_line(&json!({ "message": { "content": [{ "type": "text", "text": "hi" }] } })));
        assert!(!is_claude_prompt_line(&json!({ "message": { "content": [{ "type": "tool_result", "content": "ok" }] } })));
        assert!(!is_claude_prompt_line(&json!({ "isMeta": true, "message": { "content": "caveat" } })));
    }

    #[test]
    fn summarize_reply_keeps_first_sentence_of_prose() {
        let md = "## 结论\n\n目前宠物**不显示**回答内容，只弹出通知。后面还有很多细节。\n\n```rust\nfn x() {}\n```";
        assert_eq!(summarize_reply(md, 60), "目前宠物不显示回答内容，只弹出通知。");
        assert_eq!(summarize_reply("- Fixed the `login` bug in v1.2. Tests pass now.", 60), "Fixed the login bug in v1.2.");
        assert_eq!(summarize_reply("好的。已改完 [README](http://x) 里的说明。", 60), "好的。已改完 README 里的说明。");
        assert_eq!(summarize_reply("snake_case_name stays", 60), "snake_case_name stays");
        assert_eq!(
            summarize_reply("我看完了三组对照（它很严谨，这一步太关键了！），发现了真正根因。后续再说。", 60),
            "我看完了三组对照（它很严谨，这一步太关键了！），发现了真正根因。"
        );
        assert_eq!(summarize_reply("", 60), "");
        let long = "这是一段非常非常长的回答".repeat(10);
        assert!(summarize_reply(&long, 20).ends_with('…'));
        assert_eq!(summarize_reply(&long, 20).chars().count(), 20);
    }

    #[test]
    fn agy_user_text_unwraps_request_tag() {
        assert_eq!(agy_user_text("<USER_REQUEST>\n修复划分\n</USER_REQUEST><X>y</X>"), "修复划分");
        assert_eq!(agy_user_text("plain"), "plain");
    }

    #[test]
    fn phase_start_picks_the_right_clock() {
        assert_eq!(phase_start(true, false, 500, 100, 50), (500, false));
        assert_eq!(phase_start(false, true, 0, 100, 50), (100, false));
        assert_eq!(phase_start(false, true, 0, 0, 50), (50, true));
        assert_eq!(phase_start(false, false, 500, 100, 50), (0, false));
    }
}
