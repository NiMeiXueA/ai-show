use crate::{claude_config_dir, home_dir, local_appdata_dir, appdata_dir, parse_rfc3339_ms, LogRow};
use cc_pet_core::{find_price, ModelPrice};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const MAX_FILES: usize = 2000;

#[derive(Default)]
pub struct ClaudeCache {
    files: HashMap<PathBuf, FileState>,
    desktop_roots_at: i64,
    desktop_roots: Vec<PathBuf>,
}

#[derive(Default)]
struct FileState {
    cursor: Option<crate::log_cursor::LogCursor>,
    req_start: HashMap<String, i64>,
    rows: HashMap<String, RawClaudeRow>,
}

struct RawClaudeRow {
    request_id: String,
    model: String,
    request_model: String,
    input_tokens: i64,
    output_tokens: i64,
    cache_read_tokens: i64,
    cache_creation_tokens: i64,
    first_token_ms: Option<i64>,
    latency_ms: Option<i64>,
    created_at: i64,
    start_ts: Option<i64>,
}

fn claude_desktop_data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let appdata_claude = appdata_dir().join("Claude");
    if appdata_claude.exists() {
        dirs.push(appdata_claude);
    }
    let packages = local_appdata_dir().join("Packages");
    if let Ok(entries) = std::fs::read_dir(&packages) {
        for ent in entries.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name.starts_with("Claude_") {
                let p = ent.path().join("LocalCache").join("Roaming").join("Claude");
                if p.exists() {
                    dirs.push(p);
                }
            }
        }
    }
    dirs
}

fn should_skip_desktop_dir(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "cache"
            | "gpucache"
            | "code cache"
            | "blob_storage"
            | "session storage"
            | "local storage"
            | "indexeddb"
            | "service worker"
            | "logs"
            | "crashpad"
            | "node_modules"
    )
}

fn find_claude_desktop_project_roots(cache: &mut ClaudeCache) -> Vec<PathBuf> {
    let now = chrono::Utc::now().timestamp_millis();
    if now - cache.desktop_roots_at < 60_000 {
        return cache.desktop_roots.clone();
    }
    let mut roots = Vec::new();
    let mut visited = 0usize;

    fn walk(dir: &Path, depth: usize, visited: &mut usize, roots: &mut Vec<PathBuf>) {
        if depth > 7 || *visited > 4000 || roots.len() >= 20 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for ent in entries.flatten() {
            let Ok(ft) = ent.file_type() else {
                continue;
            };
            if !ft.is_dir() {
                continue;
            }
            *visited += 1;
            let name = ent.file_name().to_string_lossy().to_string();
            let full = ent.path();
            if name == ".claude" {
                let proj = full.join("projects");
                if proj.exists() {
                    roots.push(proj);
                }
                continue;
            }
            if should_skip_desktop_dir(&name.to_ascii_lowercase()) {
                continue;
            }
            walk(&full, depth + 1, visited, roots);
        }
    }

    for base in claude_desktop_data_dirs() {
        walk(&base, 0, &mut visited, &mut roots);
    }
    cache.desktop_roots_at = now;
    cache.desktop_roots = roots.clone();
    roots
}

pub fn get_claude_project_roots(cache: &mut ClaudeCache) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |dir: PathBuf| {
        if !dir.exists() {
            return;
        }
        let key = dir.to_string_lossy().to_ascii_lowercase();
        if seen.insert(key) {
            roots.push(dir);
        }
    };
    if let Some(cfg_dir) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|s| !s.is_empty()) {
        add(PathBuf::from(cfg_dir).join("projects"));
    }
    add(home_dir().join(".claude").join("projects"));
    for d in find_claude_desktop_project_roots(cache) {
        add(d);
    }
    let _ = claude_config_dir();
    roots
}

fn list_jsonl_files(dir: &Path, min_mtime_ms: i64, out: &mut Vec<PathBuf>, depth: usize) {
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
            if name == "memory" {
                continue;
            }
            list_jsonl_files(&full, min_mtime_ms, out, depth + 1);
        } else if ft.is_file() && name.ends_with(".jsonl") {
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

fn apply_line(state: &mut FileState, line: &str) {
    if !line.starts_with('{') {
        return;
    }
    if !line.contains("\"type\":\"assistant\"") && !line.contains("\"type\":\"api-request\"") {
        return;
    }
    let Ok(o) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let ts = parse_rfc3339_ms(o.get("timestamp").and_then(|v| v.as_str()));
    let typ = o.get("type").and_then(|v| v.as_str()).unwrap_or("");
    if typ == "api-request" {
        if let (Some(id), Some(ts_ms)) = (o.get("id").and_then(|v| v.as_str()), ts) {
            state.req_start.insert(id.to_string(), ts_ms);
        }
        return;
    }
    if typ != "assistant" {
        return;
    }
    let Some(msg) = o.get("message") else {
        return;
    };
    let Some(usage) = msg.get("usage").and_then(|v| v.as_object()) else {
        return;
    };
    let Some(msg_id) = msg.get("id").and_then(|v| v.as_str()) else {
        return;
    };
    let Some(model) = msg.get("model").and_then(|v| v.as_str()) else {
        return;
    };
    if model == "<synthetic>" {
        return;
    }

    if !state.rows.contains_key(msg_id) {
        let start_ts = o
            .get("requestRef")
            .and_then(|v| v.as_str())
            .and_then(|r| state.req_start.get(r).copied());
        let created_ts = start_ts.or(ts).unwrap_or(0);
        let first_token_ms = match (start_ts, ts) {
            (Some(s), Some(t)) if t >= s => Some(t - s),
            _ => None,
        };
        let req_model = o
            .get("requestedModel")
            .and_then(|v| v.as_str())
            .unwrap_or(model)
            .to_string();
        state.rows.insert(
            msg_id.to_string(),
            RawClaudeRow {
                request_id: format!("session:{msg_id}"),
                model: model.to_string(),
                request_model: req_model,
                input_tokens: 0,
                output_tokens: 0,
                cache_read_tokens: 0,
                cache_creation_tokens: 0,
                first_token_ms,
                latency_ms: None,
                created_at: created_ts / 1000,
                start_ts,
            },
        );
    }

    if let Some(row) = state.rows.get_mut(msg_id) {
        row.input_tokens = usage.get("input_tokens").and_then(|v| v.as_i64()).unwrap_or(0);
        row.output_tokens = usage.get("output_tokens").and_then(|v| v.as_i64()).unwrap_or(0);
        row.cache_read_tokens = usage
            .get("cache_read_input_tokens")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        row.cache_creation_tokens = usage
            .get("cache_creation_input_tokens")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        if let (Some(s), Some(t)) = (row.start_ts, ts) {
            if t >= s {
                row.latency_ms = Some(t - s);
            }
        }
    }
}

fn sync_file<'a>(cache: &'a mut ClaudeCache, file: &Path) -> std::io::Result<&'a FileState> {
    let previous = cache.files.get(file).and_then(|s| s.cursor.as_ref());
    if let Some(update) = crate::log_cursor::read_update(file, previous)? {
        let state = cache.files.entry(file.to_path_buf()).or_insert_with(FileState::default);
        if update.reset {
            *state = FileState::default();
        }
        for line in String::from_utf8_lossy(&update.bytes).lines() {
            apply_line(state, line.trim());
        }
        state.cursor = Some(update.cursor);
    }
    Ok(&cache.files[file])
}

pub fn read_claude_session_requests(
    cache: &mut ClaudeCache,
    since_sec: i64,
    pricing: &[ModelPrice],
) -> Vec<LogRow> {
    let roots = get_claude_project_roots(cache);
    let mut files = Vec::new();
    for root in roots {
        list_jsonl_files(&root, since_sec * 1000, &mut files, 0);
    }
    let live: HashSet<PathBuf> = files.iter().cloned().collect();
    cache.files.retain(|k, _| live.contains(k));

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for file in files {
        let Ok(state) = sync_file(cache, &file) else {
            continue;
        };
        for row in state.rows.values() {
            if row.created_at < since_sec || !seen.insert(row.request_id.clone()) {
                continue;
            }
            let cost = if let Some(p) = find_price(pricing, Some(&row.model)) {
                (row.input_tokens as f64 * p.input
                    + row.output_tokens as f64 * p.output
                    + row.cache_read_tokens as f64 * p.cache_read
                    + row.cache_creation_tokens as f64 * p.cache_creation)
                    / 1e6
            } else {
                0.0
            };
            out.push(LogRow {
                request_id: row.request_id.clone(),
                provider_id: "_session".to_string(),
                app_type: "claude".to_string(),
                model: row.model.clone(),
                request_model: row.request_model.clone(),
                input_tokens: row.input_tokens,
                output_tokens: row.output_tokens,
                cache_read_tokens: row.cache_read_tokens,
                cache_creation_tokens: row.cache_creation_tokens,
                input_token_semantics: Some(0),
                cost_usd: cost,
                latency_ms: row.latency_ms,
                first_token_ms: row.first_token_ms,
                status_code: 200,
                created_at: row.created_at,
                data_source: "claude_jsonl".to_string(),
            });
        }
    }
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    out
}
