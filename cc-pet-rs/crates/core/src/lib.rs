use chrono::{DateTime, Datelike, Local, NaiveDateTime, TimeZone, Timelike, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// Write beside the destination so a failed write or rename preserves the previous config.
pub fn save_json_atomic(path: &std::path::Path, value: &impl Serialize) -> std::io::Result<()> {
    save_bytes_atomic(path, &serde_json::to_vec_pretty(value)?)
}

pub fn save_bytes_atomic(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::fs;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}.{}.tmp", std::process::id(), seq));
    let mut file = fs::File::create_new(&tmp)?;
    let result = file.write_all(data).and_then(|_| file.sync_all());
    drop(file);
    if let Err(err) = result.and_then(|_| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(tmp);
        return Err(err);
    }
    Ok(())
}

/// JavaScript-compatible Math.round: rounds half towards +infinity.
pub fn js_round(x: f64) -> f64 {
    let r = (x + 0.5).floor();
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

/// Round to 4 decimal places as a numeric f64 (matching `Number(x.toFixed(4))`).
pub fn round_4(x: f64) -> f64 {
    let r = js_round(x * 10000.0) / 10000.0;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

/// Percentile matching JS `sorted[Math.min(n - 1, Math.max(0, Math.ceil(0.95 * n) - 1))]`.
pub fn percentile_95(sorted: &[f64]) -> Option<f64> {
    let n = sorted.len();
    if n == 0 {
        return None;
    }
    let idx = ((0.95 * n as f64).ceil() as isize - 1).max(0) as usize;
    let idx = idx.min(n - 1);
    Some(sorted[idx])
}

pub fn calc_new_input_tokens(
    input_tokens: i64,
    cache_read_tokens: i64,
    semantics: Option<i64>,
    data_source: Option<&str>,
    cache_creation_tokens: i64,
) -> i64 {
    let is_openai = semantics == Some(1)
        || (data_source.is_some_and(|s| s.ends_with("_session")) && input_tokens >= cache_read_tokens);
    if is_openai {
        (input_tokens - cache_read_tokens).max(0)
    } else {
        input_tokens + cache_creation_tokens
    }
}

pub fn calc_total_tokens(new_input: i64, output: i64, cache_read: i64) -> i64 {
    new_input + output + cache_read
}

pub fn calc_tok_per_sec(output_tokens: i64, latency_ms: i64) -> Option<i64> {
    if output_tokens > 0 && latency_ms > 0 {
        Some(js_round(output_tokens as f64 / (latency_ms as f64 / 1000.0)) as i64)
    } else {
        None
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowInput {
    pub used_percent: f64,
    pub resets_at: Option<i64>,
    pub window_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WindowPace {
    pub used_percent: f64,
    pub time_percent: Option<f64>,
    pub delta: Option<f64>,
    pub status: String,
    pub label: String,
}

pub fn compute_window_pace(win: &WindowInput, now_ms: i64) -> WindowPace {
    let used = win.used_percent.clamp(0.0, 100.0);
    let reset_ms = win.resets_at.unwrap_or(0);
    let win_ms = win.window_ms.unwrap_or(0);

    if reset_ms <= 0 || win_ms <= 0 || reset_ms <= now_ms {
        let (status, label) = if used >= 90.0 {
            ("danger", "告急")
        } else if used >= 70.0 {
            ("fast", "偏高")
        } else if used == 0.0 {
            ("slow", "充裕")
        } else {
            ("normal", "")
        };
        return WindowPace {
            used_percent: used,
            time_percent: None,
            delta: None,
            status: status.to_string(),
            label: label.to_string(),
        };
    }

    let rem_ms = (reset_ms - now_ms).max(0) as f64;
    let win_ms_f = win_ms as f64;
    let elapsed_ms = (win_ms_f - rem_ms).clamp(0.0, win_ms_f);
    let time_percent = js_round((elapsed_ms / win_ms_f) * 1000.0) / 10.0;
    let delta = js_round((used - time_percent) * 10.0) / 10.0;

    let (status, label) = if used >= 90.0 || (used >= 75.0 && delta >= 15.0) || delta >= 30.0 {
        ("danger", if used >= 90.0 { "告急" } else { "过快" })
    } else if delta >= 12.0 {
        ("fast", "过快")
    } else if used == 0.0 || delta <= -12.0 {
        ("slow", if used == 0.0 { "充裕" } else { "偏慢" })
    } else {
        ("normal", "适中")
    };

    WindowPace {
        used_percent: used,
        time_percent: Some(time_percent),
        delta: Some(delta),
        status: status.to_string(),
        label: label.to_string(),
    }
}

pub fn format_reset_brief(resets_at: Option<i64>, used_percent: f64, now_ms: i64) -> String {
    let t = resets_at.unwrap_or(0);
    if t <= 0 {
        return if used_percent == 0.0 {
            "未触发".to_string()
        } else {
            String::new()
        };
    }
    let diff = t - now_ms;
    if diff <= 0 {
        return "即将更新".to_string();
    }
    let dt = Local.timestamp_millis_opt(t).single();
    let Some(d) = dt else {
        return String::new();
    };
    let hh = format!("{:02}", d.hour());
    let mm = format!("{:02}", d.minute());
    let mins = js_round(diff as f64 / 60000.0) as i64;
    if mins < 60 {
        return format!("{hh}:{mm}更新 · {mins}m");
    }
    let hours = mins / 60;
    let rem_mins = mins % 60;
    if hours < 24 {
        let cd = if rem_mins != 0 {
            format!("{hours}h{rem_mins}m")
        } else {
            format!("{hours}h")
        };
        return format!("{hh}:{mm}更新 · {cd}");
    }
    let days = hours / 24;
    let rem_hours = hours % 24;
    let mo = format!("{:02}", d.month());
    let da = format!("{:02}", d.day());
    let cd = if rem_hours != 0 {
        format!("{days}天{rem_hours}h")
    } else {
        format!("{days}天")
    };
    format!("{mo}/{da} {hh}:{mm} · {cd}")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPrice {
    pub id: String,
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_creation: f64,
}

pub fn find_price<'a>(pricing: &'a [ModelPrice], model: Option<&str>) -> Option<&'a ModelPrice> {
    let model = model?;
    if model.is_empty() {
        return None;
    }
    if let Some(hit) = pricing.iter().find(|p| p.id == model) {
        return Some(hit);
    }
    static RE_CTX: OnceLock<Regex> = OnceLock::new();
    static RE_DATE: OnceLock<Regex> = OnceLock::new();
    static RE_EFFORT: OnceLock<Regex> = OnceLock::new();

    let re_ctx = RE_CTX.get_or_init(|| Regex::new(r"\[.*\]$").unwrap());
    let re_date = RE_DATE.get_or_init(|| Regex::new(r"-\d{8}$").unwrap());
    let re_effort =
        RE_EFFORT.get_or_init(|| Regex::new(r"-(minimal|low|medium|high|xhigh)$").unwrap());

    let no_ctx = re_ctx.replace(model, "");
    let base = re_date.replace(&no_ctx, "");
    if let Some(hit) = pricing.iter().find(|p| p.id == base.as_ref()) {
        return Some(hit);
    }
    let no_effort = re_effort.replace(&base, "");
    if no_effort != base {
        if let Some(hit) = pricing.iter().find(|p| p.id == no_effort.as_ref()) {
            return Some(hit);
        }
    }
    let prefix = format!("{base}-");
    pricing.iter().find(|p| p.id.starts_with(&prefix))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgyQuotaBucket {
    pub remaining_fraction: f64,
    pub reset_time: Option<String>,
    pub reset_in_seconds: Option<i64>,
}

fn tz_abbrev_offset(abbr: &str) -> Option<&'static str> {
    match abbr {
        "UTC" | "GMT" | "Z" => Some("Z"),
        "JST" | "KST" => Some("+09:00"),
        "CST" | "HKT" | "SGT" | "AWST" => Some("+08:00"),
        "IST" => Some("+05:30"),
        "CET" => Some("+01:00"),
        "CEST" => Some("+02:00"),
        "BST" => Some("+01:00"),
        "EST" | "CDT" => Some("-05:00"),
        "EDT" => Some("-04:00"),
        "MST" => Some("-07:00"),
        "MDT" => Some("-06:00"),
        "PST" => Some("-08:00"),
        "PDT" => Some("-07:00"),
        "AEST" => Some("+10:00"),
        "AEDT" => Some("+11:00"),
        _ => None,
    }
}

fn format_iso_utc(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

pub fn parse_agy_cli_reset_time(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() || s.starts_with("1970-01-01") {
        return None;
    }

    static RE_ISO_HEAD: OnceLock<Regex> = OnceLock::new();
    static RE_SPACE: OnceLock<Regex> = OnceLock::new();
    static RE_NUM_TZ: OnceLock<Regex> = OnceLock::new();

    let re_iso = RE_ISO_HEAD.get_or_init(|| Regex::new(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}").unwrap());
    if re_iso.is_match(s) {
        if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
            return Some(format_iso_utc(dt.with_timezone(&Utc)));
        }
        if let Ok(ndt) = NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S")
            .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M"))
        {
            if let Some(ldt) = Local.from_local_datetime(&ndt).single() {
                return Some(format_iso_utc(ldt.with_timezone(&Utc)));
            }
        }
        return None;
    }

    let re_space = RE_SPACE.get_or_init(|| {
        Regex::new(r"^(\d{4}-\d{2}-\d{2})\s+(\d{2}:\d{2})(?::(\d{2}))?(?:\s+([A-Z]{2,5}|[+-]\d{2}:?\d{2}))?$").unwrap()
    });
    let caps = re_space.captures(s)?;
    let date_part = caps.get(1)?.as_str();
    if date_part.starts_with("1970-01-01") {
        return None;
    }
    let hm_part = caps.get(2)?.as_str();
    let sec_part = caps.get(3).map_or("00", |m| m.as_str());
    let time_full = format!("{hm_part}:{sec_part}");

    let re_num_tz = RE_NUM_TZ.get_or_init(|| Regex::new(r"^[+-]\d{2}:?\d{2}$").unwrap());

    if let Some(tz_part) = caps.get(4).map(|m| m.as_str()) {
        let tz_suffix = if re_num_tz.is_match(tz_part) {
            if tz_part.contains(':') {
                tz_part.to_string()
            } else {
                format!("{}:{}", &tz_part[..3], &tz_part[3..])
            }
        } else if let Some(mapped) = tz_abbrev_offset(tz_part) {
            mapped.to_string()
        } else {
            String::new()
        };

        if !tz_suffix.is_empty() {
            let iso = format!("{date_part}T{time_full}{tz_suffix}");
            if let Ok(dt) = DateTime::parse_from_rfc3339(&iso) {
                return Some(format_iso_utc(dt.with_timezone(&Utc)));
            }
            return None;
        }
    }

    let naive_str = format!("{date_part}T{time_full}");
    let ndt = NaiveDateTime::parse_from_str(&naive_str, "%Y-%m-%dT%H:%M:%S").ok()?;
    let ldt = Local.from_local_datetime(&ndt).single()?;
    Some(format_iso_utc(ldt.with_timezone(&Utc)))
}

pub fn parse_agy_usage_output(stdout: &str, now_ms: i64) -> Option<BTreeMap<String, AgyQuotaBucket>> {
    static RE_LINE: OnceLock<Regex> = OnceLock::new();
    let re = RE_LINE.get_or_init(|| {
        Regex::new(r"(?i)^(Gemini Models|Claude and GPT models)\s+(Weekly Limit Remaining|Five Hour Limit Remaining)\s+(\d+(?:\.\d+)?)%(?:\s+(.+?))?\s*$").unwrap()
    });

    let mut quota = BTreeMap::new();
    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(caps) = re.captures(line) else {
            continue;
        };
        let is_gemini = caps[1].to_ascii_lowercase().starts_with("gemini");
        let is_weekly = caps[2].to_ascii_lowercase().starts_with("weekly");
        let key = format!(
            "{}-{}",
            if is_gemini { "gemini" } else { "3p" },
            if is_weekly { "weekly" } else { "5h" }
        );
        let pct = caps[3].parse::<f64>().unwrap_or(0.0).clamp(0.0, 100.0);
        let reset_iso = caps.get(4).and_then(|m| parse_agy_cli_reset_time(m.as_str()));
        let reset_in_seconds = reset_iso.as_deref().and_then(|iso| {
            DateTime::parse_from_rfc3339(iso).ok().map(|dt| {
                let diff_s = js_round((dt.timestamp_millis() - now_ms) as f64 / 1000.0) as i64;
                diff_s.max(0)
            })
        });
        quota.insert(
            key,
            AgyQuotaBucket {
                remaining_fraction: pct / 100.0,
                reset_time: reset_iso,
                reset_in_seconds,
            },
        );
    }

    if quota.is_empty() {
        None
    } else {
        Some(quota)
    }
}
