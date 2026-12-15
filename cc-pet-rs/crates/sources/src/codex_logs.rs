use crate::{codex_home_dir, parse_rfc3339_ms, CodexRateLimits, LogRow, QuotaWindow};
use std::io::{Read, Seek, SeekFrom};
use cc_pet_core::{find_price, js_round, ModelPrice};
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

const MAX_FILES: usize = 3000;
const MAX_REQUEST_MS: i64 = 30 * 60 * 1000;
const CODEX_NEWEST_CACHE_MS: i64 = 10_000;
const CODEX_RATE_TAIL_BYTES: u64 = 1024 * 1024;

#[derive(Default)]
pub struct CodexCache {
    files: HashMap<PathBuf, FileState>,
    newest_at: i64,
    newest_file: Option<PathBuf>,
    rate_file: Option<PathBuf>,
    rate_file_id: Option<crate::log_cursor::FileId>,
    rate_event_offset: Option<u64>,
    rate_mtime_ms: i64,
    rate_size: u64,
    rate_limits: Option<Value>,
    rate_event_ts: Option<i64>,
    rate_first_seen_ms: i64,
}

struct FileState {
    file_thread_id: Option<String>,
    cursor: Option<crate::log_cursor::LogCursor>,
    thread_id: Option<String>,
    model: Option<String>,
    req_start: Option<i64>,
    start_locked: bool,
    first_tok: Option<i64>,
    record_count: usize,
    rows: Vec<LogRow>,
    fallback_rows: Vec<(Value, i64, Option<String>)>,
    last_total: Option<i64>,
}

impl FileState {
    fn new(file: &Path) -> Self {
        Self {
            file_thread_id: thread_id_from_file(file),
            cursor: None,
            thread_id: None,
            model: None,
            req_start: None,
            start_locked: false,
            first_tok: None,
            record_count: 0,
            rows: Vec::new(),
            fallback_rows: Vec::new(),
            last_total: None,
        }
    }
}

fn thread_id_from_file(file: &Path) -> Option<String> {
    static RE_UUID: OnceLock<Regex> = OnceLock::new();
    let re = RE_UUID.get_or_init(|| {
        Regex::new(r"(?i)[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}").unwrap()
    });
    let name = file.file_name()?.to_string_lossy();
    re.find_iter(&name).last().map(|m| m.as_str().to_string())
}

fn get_roots() -> [PathBuf; 2] {
    let base = codex_home_dir();
    [base.join("sessions"), base.join("archived_sessions")]
}

fn list_rollouts(dir: &Path, min_mtime_ms: i64, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 4 || out.len() >= MAX_FILES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for ent in entries.flatten() {
        if out.len() >= MAX_FILES {
            break;
        }
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        let name = ent.file_name().to_string_lossy().to_string();
        let full = ent.path();
        if ft.is_dir() {
            list_rollouts(&full, min_mtime_ms, out, depth + 1);
        } else if ft.is_file()
            && name.starts_with("rollout-")
            && (name.ends_with(".jsonl") || name.ends_with(".jsonl.zst"))
        {
            if let Ok(meta) = ent.metadata() {
                let mtime_ms = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                if mtime_ms >= min_mtime_ms {
                    out.push(full);
                }
            }
        }
    }
}

fn usage_row(model: Option<&str>, thread_id: &str, n: usize, usage: &Value, ts_ms: i64) -> LogRow {
    let m = model.unwrap_or("unknown").to_string();
    LogRow {
        request_id: format!("codex_session:thread-v1:{thread_id}:{n}"),
        provider_id: "_codex_session".to_string(),
        app_type: "codex".to_string(),
        model: m.clone(),
        request_model: m,
        input_tokens: usage.get("input_tokens").and_then(|v| v.as_i64()).unwrap_or(0),
        output_tokens: usage.get("output_tokens").and_then(|v| v.as_i64()).unwrap_or(0),
        cache_read_tokens: usage.get("cached_input_tokens").and_then(|v| v.as_i64()).unwrap_or(0),
        cache_creation_tokens: usage
            .get("cache_write_input_tokens")
            .and_then(|v| v.as_i64())
            .unwrap_or(0),
        input_token_semantics: Some(1),
        cost_usd: 0.0,
        latency_ms: None,
        first_token_ms: None,
        status_code: 200,
        created_at: ts_ms / 1000,
        data_source: "codex_jsonl".to_string(),
    }
}

fn apply_line(state: &mut FileState, line: &str) {
    if !line.starts_with('{') {
        return;
    }
    if !line.contains("\"token_")
        && !line.contains("\"turn_context\"")
        && !line.contains("\"session_meta\"")
        && !line.contains("\"item_completed\"")
        && !line.contains("\"task_started\"")
        && !line.contains("\"role\":\"user\"")
    {
        return;
    }
    let Ok(o) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let ts = parse_rfc3339_ms(o.get("timestamp").and_then(|v| v.as_str()));
    let p = o.get("payload").unwrap_or(&Value::Null);
    let typ = o.get("type").and_then(|v| v.as_str()).unwrap_or("");

    match typ {
        "session_meta" => {
            if state.thread_id.is_none() {
                state.thread_id = p
                    .get("id")
                    .or_else(|| p.get("session_id"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
            }
        }
        "turn_context" => {
            if let Some(m) = p.get("model").and_then(|v| v.as_str()) {
                state.model = Some(m.to_string());
            }
        }
        "response_item" => {
            if p.get("type").and_then(|v| v.as_str()) == Some("message")
                && p.get("role").and_then(|v| v.as_str()) == Some("user")
            {
                if let Some(ts_ms) = ts {
                    state.req_start = Some(ts_ms);
                    state.first_tok = None;
                    state.start_locked = true;
                }
            }
        }
        "event_msg" => {
            let p_type = p.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if p_type == "token_count" {
                if let Some(ts_ms) = ts {
                    if !state.start_locked {
                        state.req_start = Some(ts_ms);
                        state.first_tok = None;
                        state.start_locked = true;
                    }
                }
                if let Some(info) = p.get("info") {
                    if let (Some(last_u), Some(total_u)) =
                        (info.get("last_token_usage"), info.get("total_token_usage"))
                    {
                        if !last_u.is_null() && !total_u.is_null() {
                            let total = total_u
                                .get("total_tokens")
                                .and_then(|v| v.as_i64())
                                .unwrap_or(0);
                            if state.last_total != Some(total) {
                                state.last_total = Some(total);
                                if let Some(ts_ms) = ts {
                                    state.fallback_rows.push((last_u.clone(), ts_ms, state.model.clone()));
                                }
                            }
                        }
                    }
                }
            } else if p_type == "task_started" {
                if let Some(ts_ms) = ts {
                    state.req_start = Some(ts_ms);
                    state.first_tok = None;
                    state.start_locked = true;
                }
            } else if p_type == "item_completed" {
                let item_t = p
                    .get("item")
                    .and_then(|i| i.get("type"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let s = p.get("started_at_ms").and_then(|v| v.as_i64());
                if (item_t == "Reasoning" || item_t == "AgentMessage")
                    && s.is_some()
                    && state.req_start.is_some()
                {
                    let s_ms = s.unwrap();
                    let req_s = state.req_start.unwrap();
                    if s_ms >= req_s && state.first_tok.is_none_or(|ft| s_ms < ft) {
                        state.first_tok = Some(s_ms);
                    }
                }
            }
        }
        "token_usage_record" => {
            let Some(usage) = p.get("usage") else {
                return;
            };
            if usage.is_null() {
                return;
            }
            let Some(ts_ms) = ts else {
                return;
            };
            state.record_count += 1;
            let tid = state
                .file_thread_id
                .as_deref()
                .or_else(|| p.get("thread_id").and_then(|v| v.as_str()))
                .or(state.thread_id.as_deref())
                .unwrap_or("unknown")
                .to_string();
            let mut row = usage_row(state.model.as_deref(), &tid, state.record_count, usage, ts_ms);
            if let Some(req_s) = state.req_start {
                if ts_ms >= req_s && ts_ms - req_s <= MAX_REQUEST_MS {
                    row.latency_ms = Some(ts_ms - req_s);
                    if let Some(ft) = state.first_tok {
                        if ft <= ts_ms {
                            row.first_token_ms = Some(ft - req_s);
                        }
                    }
                }
            }
            state.rows.push(row);
            state.first_tok = None;
            state.start_locked = false;
        }
        _ => {}
    }
}

fn sync_file<'a>(cache: &'a mut CodexCache, file: &Path) -> std::io::Result<&'a FileState> {
    let previous = cache.files.get(file).and_then(|s| s.cursor.as_ref());
    if let Some(update) = crate::log_cursor::read_update(file, previous)? {
        let state = cache.files.entry(file.to_path_buf()).or_insert_with(|| FileState::new(file));
        if update.reset {
            *state = FileState::new(file);
        }
        for line in String::from_utf8_lossy(&update.bytes).lines() {
            apply_line(state, line.trim());
        }
        state.cursor = Some(update.cursor);
    }
    Ok(&cache.files[file])
}

pub fn read_codex_session_requests(
    cache: &mut CodexCache,
    since_sec: i64,
    pricing: &[ModelPrice],
) -> Vec<LogRow> {
    let mut files = Vec::new();
    for root in get_roots() {
        list_rollouts(&root, since_sec * 1000, &mut files, 0);
    }
    let live: HashSet<PathBuf> = files.iter().cloned().collect();
    cache.files.retain(|k, _| live.contains(k));

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for file in files {
        let Ok(state) = sync_file(cache, &file) else {
            continue;
        };
        let rows: Vec<LogRow> = if state.record_count > 0 {
            state.rows.clone()
        } else {
            let tid = state
                .file_thread_id
                .as_deref()
                .or(state.thread_id.as_deref())
                .unwrap_or("unknown");
            state
                .fallback_rows
                .iter()
                .enumerate()
                .map(|(i, (u, ts, model))| usage_row(model.as_deref(), tid, i + 1, u, *ts))
                .collect()
        };

        for mut row in rows {
            if row.created_at < since_sec || !seen.insert(row.request_id.clone()) {
                continue;
            }
            let cost = if let Some(p) = find_price(pricing, Some(&row.model)) {
                let uncached = (row.input_tokens - row.cache_read_tokens).max(0) as f64;
                (uncached * p.input
                    + row.cache_read_tokens as f64 * p.cache_read
                    + row.cache_creation_tokens as f64 * p.cache_creation
                    + row.output_tokens as f64 * p.output)
                    / 1e6
            } else {
                0.0
            };
            row.cost_usd = cost;
            out.push(row);
        }
    }
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    out
}

fn find_newest_codex_session_file(dir: &Path) -> Option<PathBuf> {
    let mut newest: Option<PathBuf> = None;
    let mut newest_mtime: i64 = 0;

    fn walk(current: &Path, newest: &mut Option<PathBuf>, newest_mtime: &mut i64) {
        let Ok(entries) = std::fs::read_dir(current) else {
            return;
        };
        for ent in entries.flatten() {
            let Ok(ft) = ent.file_type() else {
                continue;
            };
            let name = ent.file_name().to_string_lossy().to_string();
            let full = ent.path();
            if ft.is_dir() {
                walk(&full, newest, newest_mtime);
            } else if ft.is_file() && name.starts_with("rollout-") && name.ends_with(".jsonl") {
                if let Ok(meta) = ent.metadata() {
                    let mtime_ms = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_millis() as i64)
                        .unwrap_or(0);
                    if mtime_ms > *newest_mtime {
                        *newest_mtime = mtime_ms;
                        *newest = Some(full);
                    }
                }
            }
        }
    }

    walk(dir, &mut newest, &mut newest_mtime);
    newest
}

pub fn read_codex_local_rate_limits(cache: &mut CodexCache) -> Option<CodexRateLimits> {
    let sessions_dir = codex_home_dir().join("sessions");
    if !sessions_dir.exists() {
        return None;
    }
    let now = chrono::Utc::now().timestamp_millis();
    if now - cache.newest_at > CODEX_NEWEST_CACHE_MS || cache.newest_file.is_none() {
        cache.newest_at = now;
        cache.newest_file = find_newest_codex_session_file(&sessions_dir);
    }
    let newest_file = cache.newest_file.clone()?;
    let mut file = std::fs::File::open(&newest_file).ok()?;
    let id = crate::log_cursor::file_id(&file).ok()?;
    let meta = file.metadata().ok()?;
    let size = meta.len();
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);

    let now_ms = chrono::Utc::now().timestamp_millis();
    let same_file = cache.rate_file.as_ref() == Some(&newest_file)
        && cache.rate_file_id.as_ref() == Some(&id);
    let (rl_opt, event_ts_opt, first_seen_ms) = if same_file
        && cache.rate_mtime_ms == mtime_ms
        && cache.rate_size == size
    {
        (cache.rate_limits.clone(), cache.rate_event_ts, cache.rate_first_seen_ms)
    } else {
        let start = size.saturating_sub(CODEX_RATE_TAIL_BYTES);
        let mut tail = vec![0; (size - start) as usize];
        file.seek(SeekFrom::Start(start)).ok()?;
        file.read_exact(&mut tail).ok()?;
        let mut found = None;
        let mut found_ts = None;
        let mut offset = size;
        let mut found_offset = None;
        for raw in tail.split_inclusive(|&b| b == b'\n').rev() {
            offset -= raw.len() as u64;
            let Ok(line) = std::str::from_utf8(raw) else { continue };
            if !line.contains("rate_limits") {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                if let Some(rl) = v.get("payload").and_then(|p| p.get("rate_limits")) {
                    if !rl.is_null() {
                        found = Some(rl.clone());
                        found_offset = Some(offset);
                        found_ts = parse_rfc3339_ms(v.get("timestamp").and_then(|t| t.as_str()));
                        break;
                    }
                }
            }
        }
        // Appending a tool result must not reset an untimed rate-limit event.
        // A new event at a different byte offset can legitimately repeat the same values.
        if !same_file || found_offset != cache.rate_event_offset || found != cache.rate_limits {
            cache.rate_first_seen_ms = now_ms;
        }
        cache.rate_file = Some(newest_file);
        cache.rate_file_id = Some(id);
        cache.rate_event_offset = found_offset;
        cache.rate_mtime_ms = mtime_ms;
        cache.rate_size = size;
        cache.rate_limits = found.clone();
        cache.rate_event_ts = found_ts;
        (found, found_ts, cache.rate_first_seen_ms)
    };

    let rl = rl_opt?;
    let rel_base_ms = event_ts_opt.unwrap_or(first_seen_ms);
    let fmt_win = |w: Option<&Value>| -> Option<QuotaWindow> {
        let w = w?;
        if w.is_null() {
            return None;
        }
        let mins = w.get("window_minutes").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let label = if mins >= 10080.0 {
            "周额度".to_string()
        } else if mins >= 1440.0 {
            format!("{}天", js_round(mins / 1440.0) as i64)
        } else {
            format!("{}h额度", js_round(mins / 60.0) as i64)
        };
        let mut resets_at = None;
        if let Some(ra) = w.get("resets_at").and_then(|v| v.as_f64()) {
            resets_at = Some((ra * 1000.0) as i64);
        } else if let Some(ris) = w.get("resets_in_seconds").and_then(|v| v.as_f64()) {
            resets_at = Some(rel_base_ms + (ris * 1000.0) as i64);
        }
        let is_expired = resets_at.is_some_and(|t| t <= now_ms);
        let used_percent = if is_expired {
            0.0
        } else {
            w.get("used_percent").and_then(|v| v.as_f64()).unwrap_or(0.0)
        };
        Some(QuotaWindow {
            key: None,
            label,
            remaining_percent: None,
            used_percent: Some(used_percent),
            resets_at: if is_expired { None } else { resets_at },
            window_ms: if mins > 0.0 {
                Some((mins * 60.0 * 1000.0) as i64)
            } else {
                None
            },
            expired: Some(is_expired),
            reset_time: None,
            reset_in_seconds: None,
        })
    };

    Some(CodexRateLimits {
        primary: fmt_win(rl.get("primary")),
        secondary: fmt_win(rl.get("secondary")),
    })
}
