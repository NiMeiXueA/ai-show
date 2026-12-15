use crate::{home_dir, open_read_only_db, parse_rfc3339_ms, LogRow};
use cc_pet_core::{find_price, js_round, ModelPrice};
use rusqlite::params_from_iter;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Default)]
pub struct AgyCache {
    files: HashMap<PathBuf, FileState>,
    timings: HashMap<PathBuf, HashMap<i64, StepTiming>>,
}

#[derive(Default)]
struct FileState {
    cursor: Option<crate::log_cursor::LogCursor>,
    rows: HashMap<String, RawAgyRow>,
}

#[derive(Clone)]
struct RawAgyRow {
    request_id: String,
    model: String,
    input_tokens: i64,
    output_tokens: i64,
    cache_read_tokens: i64,
    first_token_ms: Option<i64>,
    latency_ms: Option<i64>,
    created_at: i64,
    step: i64,
}

#[derive(Default, Clone, Copy)]
struct StepTiming {
    start: Option<f64>,
    first_token: Option<f64>,
    end: Option<f64>,
}

fn get_app_dirs() -> [PathBuf; 2] {
    let base = home_dir().join(".gemini");
    [base.join("antigravity"), base.join("antigravity-cli")]
}

fn read_varint(buf: &[u8], mut pos: usize) -> Option<(u64, usize)> {
    let mut result: u64 = 0;
    let mut shift = 0u32;
    loop {
        if pos >= buf.len() || shift >= 64 {
            return None;
        }
        let b = buf[pos];
        pos += 1;
        result |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            return Some((result, pos));
        }
        shift += 7;
    }
}

fn parse_timestamp_ms(buf: &[u8]) -> Option<f64> {
    let mut pos = 0;
    let mut sec: u64 = 0;
    let mut nanos: u64 = 0;
    while pos < buf.len() {
        let (key, next) = read_varint(buf, pos)?;
        pos = next;
        let field = key >> 3;
        let wt = key & 7;
        if wt != 0 {
            return None;
        }
        let (v, next2) = read_varint(buf, pos)?;
        pos = next2;
        if field == 1 {
            sec = v;
        } else if field == 2 {
            nanos = v;
        }
    }
    if sec > 0 {
        Some(sec as f64 * 1000.0 + nanos as f64 / 1e6)
    } else {
        None
    }
}

fn parse_step_times(buf: &[u8]) -> StepTiming {
    let mut out = StepTiming::default();
    let mut pos = 0;
    while pos < buf.len() {
        let Some((key, next)) = read_varint(buf, pos) else {
            break;
        };
        pos = next;
        let field = key >> 3;
        let wt = key & 7;
        match wt {
            0 => {
                let Some((_, n)) = read_varint(buf, pos) else {
                    break;
                };
                pos = n;
            }
            1 => {
                if pos + 8 > buf.len() {
                    break;
                }
                pos += 8;
            }
            5 => {
                if pos + 4 > buf.len() {
                    break;
                }
                pos += 4;
            }
            2 => {
                let Some((len, n)) = read_varint(buf, pos) else {
                    break;
                };
                pos = n;
                let len = len as usize;
                if pos + len > buf.len() {
                    break;
                }
                if field == 1 {
                    out.start = parse_timestamp_ms(&buf[pos..pos + len]);
                } else if field == 6 {
                    out.first_token = parse_timestamp_ms(&buf[pos..pos + len]);
                } else if field == 7 {
                    out.end = parse_timestamp_ms(&buf[pos..pos + len]);
                }
                pos += len;
            }
            _ => break,
        }
    }
    out
}

fn read_step_timings<'a>(
    cache: &'a mut AgyCache,
    db_path: &Path,
    wanted_idx: &[i64],
) -> Option<&'a HashMap<i64, StepTiming>> {
    let map = cache.timings.entry(db_path.to_path_buf()).or_default();
    let missing: Vec<i64> = wanted_idx
        .iter()
        .copied()
        .filter(|i| map.get(i).is_none_or(|t| t.end.is_none()))
        .collect();

    if !missing.is_empty() && db_path.exists() {
        if let Ok(conn) = open_read_only_db(db_path) {
            let placeholders = vec!["?"; missing.len()].join(",");
            let sql = format!("SELECT idx, metadata FROM steps WHERE idx IN ({placeholders})");
            if let Ok(mut stmt) = conn.prepare(&sql) {
                if let Ok(rows) = stmt.query_map(params_from_iter(missing.iter()), |row| {
                    let idx: i64 = row.get(0)?;
                    let meta: Option<Vec<u8>> = row.get(1)?;
                    Ok((idx, meta))
                }) {
                    for r in rows.flatten() {
                        if let Some(blob) = r.1 {
                            map.insert(r.0, parse_step_times(&blob));
                        }
                    }
                }
            }
        }
    }
    cache.timings.get(db_path)
}

fn apply_timings(cache: &mut AgyCache, app_dir: &Path, conv_id: &str, rows: &mut [RawAgyRow]) {
    let wanted: Vec<i64> = rows
        .iter()
        .filter(|r| r.latency_ms.is_none())
        .map(|r| r.step)
        .collect();
    if wanted.is_empty() {
        return;
    }
    let db_path = app_dir.join("conversations").join(format!("{conv_id}.db"));
    let Some(timings) = read_step_timings(cache, &db_path, &wanted) else {
        return;
    };
    for r in rows.iter_mut() {
        if r.latency_ms.is_some() {
            continue;
        }
        let Some(t) = timings.get(&r.step) else {
            continue;
        };
        let Some(start) = t.start else {
            continue;
        };
        if let Some(ft) = t.first_token {
            if ft >= start {
                r.first_token_ms = Some(js_round(ft - start) as i64);
            }
        }
        if let Some(end) = t.end {
            if end >= start {
                r.latency_ms = Some(js_round(end - start) as i64);
            }
        }
    }
}

struct TranscriptFile {
    file: PathBuf,
    conv_id: String,
    app_dir: PathBuf,
}

fn list_transcripts(min_mtime_ms: i64) -> Vec<TranscriptFile> {
    let mut out = Vec::new();
    for app_dir in get_app_dirs() {
        let root = app_dir.join("brain");
        let Ok(convs) = std::fs::read_dir(&root) else {
            continue;
        };
        for c in convs.flatten() {
            let Ok(ft) = c.file_type() else {
                continue;
            };
            if !ft.is_dir() {
                continue;
            }
            let conv_id = c.file_name().to_string_lossy().to_string();
            let log_dir = c.path().join(".system_generated").join("logs");
            for name in ["transcript_full.jsonl", "transcript.jsonl"] {
                let file = log_dir.join(name);
                let Ok(meta) = std::fs::metadata(&file) else {
                    continue;
                };
                let mtime_ms = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                if mtime_ms >= min_mtime_ms {
                    out.push(TranscriptFile {
                        file,
                        conv_id: conv_id.clone(),
                        app_dir: app_dir.clone(),
                    });
                }
                break;
            }
        }
    }
    out
}

fn apply_line(state: &mut FileState, conv_id: &str, line: &str) {
    if !line.starts_with('{') || !line.contains("\"output_tokens\"") {
        return;
    }
    let Ok(o) = serde_json::from_str::<Value>(line) else {
        return;
    };
    if o.get("source").and_then(|v| v.as_str()) != Some("MODEL") {
        return;
    }
    let Some(model) = o.get("model").and_then(|v| v.as_str()) else {
        return;
    };
    if o.get("output_tokens").is_none_or(|v| v.is_null()) {
        return;
    }
    let Some(ts_ms) = parse_rfc3339_ms(o.get("created_at").and_then(|v| v.as_str())) else {
        return;
    };
    let step_idx = o.get("step_index").and_then(|v| v.as_i64()).unwrap_or(0);
    let request_id = format!("agy:{conv_id}:{step_idx}");
    state.rows.insert(
        request_id.clone(),
        RawAgyRow {
            request_id,
            model: model.to_string(),
            input_tokens: o.get("input_tokens").and_then(|v| v.as_i64()).unwrap_or(0),
            output_tokens: o.get("output_tokens").and_then(|v| v.as_i64()).unwrap_or(0),
            cache_read_tokens: o.get("cache_read_tokens").and_then(|v| v.as_i64()).unwrap_or(0),
            first_token_ms: None,
            latency_ms: None,
            created_at: ts_ms / 1000,
            step: step_idx,
        },
    );
}

fn sync_file<'a>(cache: &'a mut AgyCache, file: &Path, conv_id: &str) -> std::io::Result<&'a FileState> {
    let previous = cache.files.get(file).and_then(|s| s.cursor.as_ref());
    if let Some(update) = crate::log_cursor::read_update(file, previous)? {
        let state = cache.files.entry(file.to_path_buf()).or_insert_with(FileState::default);
        if update.reset {
            *state = FileState::default();
        }
        for line in String::from_utf8_lossy(&update.bytes).lines() {
            apply_line(state, conv_id, line.trim());
        }
        state.cursor = Some(update.cursor);
    }
    Ok(&cache.files[file])
}

pub fn read_agy_session_requests(
    cache: &mut AgyCache,
    since_sec: i64,
    pricing: &[ModelPrice],
) -> Vec<LogRow> {
    let files = list_transcripts(since_sec * 1000);
    let live: HashSet<PathBuf> = files.iter().map(|f| f.file.clone()).collect();
    cache.files.retain(|k, _| live.contains(k));

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for tf in files {
        let Ok(state) = sync_file(cache, &tf.file, &tf.conv_id) else {
            continue;
        };
        let mut rows: Vec<RawAgyRow> = state
            .rows
            .values()
            .filter(|r| r.created_at >= since_sec && !seen.contains(&r.request_id))
            .cloned()
            .collect();
        apply_timings(cache, &tf.app_dir, &tf.conv_id, &mut rows);
        for r in rows {
            if !seen.insert(r.request_id.clone()) {
                continue;
            }
            let cost = if let Some(p) = find_price(pricing, Some(&r.model)) {
                (r.input_tokens as f64 * p.input
                    + r.output_tokens as f64 * p.output
                    + r.cache_read_tokens as f64 * p.cache_read)
                    / 1e6
            } else {
                0.0
            };
            out.push(LogRow {
                request_id: r.request_id,
                provider_id: "_agy_session".to_string(),
                app_type: "agy".to_string(),
                model: r.model.clone(),
                request_model: r.model,
                input_tokens: r.input_tokens,
                output_tokens: r.output_tokens,
                cache_read_tokens: r.cache_read_tokens,
                cache_creation_tokens: 0,
                input_token_semantics: Some(2),
                cost_usd: cost,
                latency_ms: r.latency_ms,
                first_token_ms: r.first_token_ms,
                status_code: 200,
                created_at: r.created_at,
                data_source: "agy_jsonl".to_string(),
            });
        }
    }
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    out
}
