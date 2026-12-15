pub mod agy_logs;
pub mod claude_logs;
mod client_config;
pub mod codex_logs;
pub mod dashboard;
mod log_cursor;
pub mod providers;
pub mod types;

use regex::Regex;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub use agy_logs::AgyCache;
pub use claude_logs::ClaudeCache;
pub use codex_logs::CodexCache;
pub use dashboard::read_dashboard_data;
pub use providers::{add_provider, delete_provider, switch_provider, AddProviderInput, AddProviderResult};
pub use types::*;

#[derive(Default)]
pub struct SourcesState {
    pub claude_cache: Mutex<ClaudeCache>,
    pub codex_cache: Mutex<CodexCache>,
    pub agy_cache: Mutex<AgyCache>,
}

impl SourcesState {
    pub fn new() -> Self {
        Self::default()
    }
}

pub fn home_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("USERPROFILE").filter(|s| !s.is_empty()) {
        return PathBuf::from(p);
    }
    if let Some(p) = std::env::var_os("HOME").filter(|s| !s.is_empty()) {
        return PathBuf::from(p);
    }
    PathBuf::from(".")
}

pub fn appdata_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("APPDATA").filter(|s| !s.is_empty()) {
        return PathBuf::from(p);
    }
    home_dir().join("AppData").join("Roaming")
}

pub fn local_appdata_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("LOCALAPPDATA").filter(|s| !s.is_empty()) {
        return PathBuf::from(p);
    }
    home_dir().join("AppData").join("Local")
}

pub fn user_data_dir() -> PathBuf {
    appdata_dir().join("cc-pet")
}

pub fn default_db_path() -> PathBuf {
    home_dir().join(".cc-switch").join("cc-switch.db")
}

/// Keep provider settings independent of the optional, read-only usage database.
pub fn provider_db_path() -> PathBuf {
    user_data_dir().join("providers.db")
}

pub fn claude_config_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|s| !s.is_empty()) {
        return PathBuf::from(p);
    }
    home_dir().join(".claude")
}

pub fn codex_home_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("CODEX_HOME").filter(|s| !s.is_empty()) {
        return PathBuf::from(p);
    }
    home_dir().join(".codex")
}

pub fn open_read_only_db(path: &Path) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
}

pub fn safe_parse_json(s: Option<&str>) -> Value {
    match s {
        Some(raw) if !raw.is_empty() => serde_json::from_str(raw).unwrap_or(Value::Object(Default::default())),
        _ => Value::Object(Default::default()),
    }
}

pub fn get_app_display_name(app_type: &str) -> String {
    match app_type {
        "codex" => "Codex",
        "claude" => "Claude",
        "claude-desktop" => "Claude Desktop",
        "agy" => "Antigravity",
        "gemini" => "Gemini",
        "opencode" => "OpenCode",
        "openclaw" => "OpenClaw",
        "zcode" => "ZCode",
        "grokbuild" => "Grok Build",
        other => other,
    }
    .to_string()
}

pub fn extract_provider_api_info(settings_config: Option<&str>) -> (String, String) {
    let cfg = safe_parse_json(settings_config);
    let env = cfg.get("env").and_then(|v| v.as_object());
    let auth = cfg.get("auth").and_then(|v| v.as_object());
    let config_text = cfg.get("config").and_then(|v| v.as_str()).unwrap_or("");

    let mut base_url = env
        .and_then(|e| e.get("ANTHROPIC_BASE_URL").or_else(|| e.get("OPENAI_BASE_URL")).or_else(|| e.get("GOOGLE_GEMINI_BASE_URL")))
        .and_then(|v| v.as_str())
        .or_else(|| cfg.get("baseUrl").and_then(|v| v.as_str()))
        .unwrap_or("")
        .to_string();

    if base_url.is_empty() && !config_text.is_empty() {
        static RE_BASE_URL: OnceLock<Regex> = OnceLock::new();
        let re = RE_BASE_URL.get_or_init(|| Regex::new(r#"(?i)base_url\s*=\s*["']([^"']+)["']"#).unwrap());
        if let Some(caps) = re.captures(config_text) {
            if let Some(m) = caps.get(1) {
                base_url = m.as_str().to_string();
            }
        }
    }

    let api_key = env
        .and_then(|e| {
            e.get("ANTHROPIC_AUTH_TOKEN")
                .or_else(|| e.get("ANTHROPIC_API_KEY"))
                .or_else(|| e.get("OPENAI_API_KEY"))
                .or_else(|| e.get("GEMINI_API_KEY"))
        })
        .or_else(|| auth.and_then(|a| a.get("OPENAI_API_KEY")))
        .or_else(|| cfg.get("apiKey"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    (base_url, api_key)
}

pub fn zhipu_origin(base_url: &str) -> Option<&'static str> {
    let url = url::Url::parse(base_url).ok()?;
    if url.scheme() != "https" || url.port().is_some() {
        return None;
    }
    match url.host_str()? {
        "open.bigmodel.cn" => Some("https://open.bigmodel.cn"),
        "api.z.ai" => Some("https://api.z.ai"),
        _ => None,
    }
}

pub fn detect_live_quota_kind(
    _id: &str,
    app_type: &str,
    _name: &str,
    _category: Option<&str>,
    settings_config: Option<&str>,
) -> Option<String> {
    let (base_url, api_key) = extract_provider_api_info(settings_config);
    // A user-defined label (e.g. “GLM proxy”) cannot authorize sending a key
    // to a different API host.
    if !api_key.is_empty() && zhipu_origin(&base_url).is_some() {
        return Some("zhipu".into());
    }
    if !base_url.is_empty() || !api_key.is_empty() {
        return None;
    }
    match app_type {
        "codex" => Some("codex_oauth".into()),
        "claude" | "claude-desktop" => Some("claude_oauth".into()),
        "agy" => Some("gemini_oauth".into()),
        _ => None,
    }
}

pub fn read_claude_credentials() -> Option<ClaudeCredentials> {
    let cred_path = claude_config_dir().join(".credentials.json");
    let text = std::fs::read_to_string(&cred_path).ok()?;
    let data: Value = serde_json::from_str(&text).ok()?;
    let oauth = data.get("claudeAiOauth")?;
    if oauth.is_null() {
        return None;
    }
    let scopes = oauth
        .get("scopes")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();

    Some(ClaudeCredentials {
        access_token: oauth.get("accessToken").and_then(|v| v.as_str()).map(|s| s.to_string()),
        refresh_token: oauth.get("refreshToken").and_then(|v| v.as_str()).map(|s| s.to_string()),
        expires_at: oauth.get("expiresAt").and_then(|v| v.as_i64()),
        refresh_token_expires_at: oauth.get("refreshTokenExpiresAt").and_then(|v| v.as_i64()),
        subscription_type: oauth
            .get("subscriptionType")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        scopes,
        raw: data,
    })
}

pub fn read_codex_auth_token() -> Option<CodexAuthToken> {
    let cli_path = codex_home_dir().join("auth.json");
    if let Ok(text) = std::fs::read_to_string(&cli_path) {
        if let Ok(data) = serde_json::from_str::<Value>(&text) {
            if let Some(tok) = data
                .get("tokens")
                .and_then(|t| t.get("access_token"))
                .and_then(|v| v.as_str())
            {
                let account_id = data
                    .get("tokens")
                    .and_then(|t| t.get("account_id"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                return Some(CodexAuthToken {
                    token: tok.to_string(),
                    account_id,
                    source: "codex-cli".to_string(),
                });
            }
        }
    }
    None
}

pub fn read_agy_statusline_quota() -> Option<AgyStatusLineQuota> {
    let quota_file = home_dir()
        .join(".gemini")
        .join("antigravity-cli")
        .join("cc-pet-quota.json");
    let text = std::fs::read_to_string(&quota_file).ok()?;
    let cached: Value = serde_json::from_str(&text).ok()?;
    let quota_obj = cached.get("payload")?.get("quota")?.as_object()?;

    let updated_at = cached.get("updatedAt").and_then(|v| v.as_i64());
    let now_ms = chrono::Utc::now().timestamp_millis();

    let format_label = |key: &str| -> String {
        match key {
            "gemini-5h" => "Gemini 5h".to_string(),
            "gemini-weekly" => "Gemini 周".to_string(),
            "3p-5h" => "Claude/GPT 5h".to_string(),
            "3p-weekly" => "Claude/GPT 周".to_string(),
            other => other.to_string(),
        }
    };

    let mut windows = Vec::new();
    let mut keys: Vec<(&String, &Value)> = quota_obj.iter().collect();
    keys.sort_by_key(|(k, _)| text.find(&format!("\"{k}\"")).unwrap_or(usize::MAX));
    for (key, val) in keys {
        let Some(obj) = val.as_object() else {
            continue;
        };
        let Some(rem_val) = obj.get("remaining_fraction").and_then(|v| v.as_f64()) else {
            continue;
        };
        let rem_frac = rem_val.clamp(0.0, 1.0);
        let mut remaining_percent = cc_pet_core::js_round(rem_frac * 1000.0) / 10.0;
        let mut used_percent = cc_pet_core::js_round((100.0 - remaining_percent) * 10.0) / 10.0;

        let mut resets_at = None;
        let reset_time_str = obj
            .get("reset_time")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        if let Some(rt) = &reset_time_str {
            if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(rt) {
                let t = dt.timestamp_millis();
                if t > 0 {
                    resets_at = Some(t);
                }
            }
        } else if let Some(ris) = obj.get("reset_in_seconds").and_then(|v| v.as_f64()) {
            let base_ts = updated_at.unwrap_or(now_ms);
            resets_at = Some(base_ts + (ris * 1000.0) as i64);
        }

        let is_expired = resets_at.is_some_and(|t| t <= now_ms);
        if is_expired {
            remaining_percent = 100.0;
            used_percent = 0.0;
            resets_at = None;
        }
        let key_l = key.to_ascii_lowercase();
        let window_ms = if key_l.contains("5h") {
            Some(5 * 3600 * 1000)
        } else if key_l.contains("weekly") {
            Some(7 * 86400 * 1000)
        } else {
            None
        };

        windows.push(QuotaWindow {
            key: Some(key.clone()),
            label: format_label(key),
            remaining_percent: Some(remaining_percent),
            used_percent: Some(used_percent),
            resets_at,
            window_ms,
            expired: Some(is_expired),
            reset_time: reset_time_str,
            reset_in_seconds: obj.get("reset_in_seconds").and_then(|v| v.as_i64()),
        });
    }

    if windows.is_empty() {
        return None;
    }

    let five_hour = windows
        .iter()
        .find(|w| w.key.as_deref() == Some("gemini-5h"))
        .or_else(|| windows.iter().find(|w| w.key.as_deref().is_some_and(|k| k.to_ascii_lowercase().contains("5h"))))
        .cloned();
    let weekly = windows
        .iter()
        .find(|w| w.key.as_deref() == Some("gemini-weekly"))
        .or_else(|| windows.iter().find(|w| w.key.as_deref().is_some_and(|k| k.to_ascii_lowercase().contains("weekly"))))
        .cloned();
    let primary = five_hour.as_ref().unwrap_or(&windows[0]);
    let summary_text = windows
        .iter()
        .map(|w| format!("{} 剩{}%", w.label, w.remaining_percent.unwrap_or(0.0)))
        .collect::<Vec<_>>()
        .join(" · ");

    Some(AgyStatusLineQuota {
        kind: "agy_statusline".to_string(),
        updated_at,
        used_percent: primary.used_percent,
        remaining_percent: primary.remaining_percent,
        five_hour,
        weekly,
        windows,
        summary_text,
    })
}

pub fn get_agy_executable_candidates() -> Vec<String> {
    let mut candidates = vec!["agy".to_string()];
    let win_exe = local_appdata_dir().join("agy").join("bin").join("agy.exe");
    if win_exe.exists() {
        candidates.push(win_exe.to_string_lossy().to_string());
    }
    let cli_exe = home_dir().join(".gemini").join("antigravity-cli").join("bin").join("agy.exe");
    if cli_exe.exists() {
        candidates.push(cli_exe.to_string_lossy().to_string());
    }
    candidates
}

pub fn parse_rfc3339_ms(s: Option<&str>) -> Option<i64> {
    let s = s?.trim();
    if s.is_empty() {
        return None;
    }
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

pub fn read_model_pricing(db: Option<&Connection>) -> Vec<cc_pet_core::ModelPrice> {
    let Some(conn) = db else {
        return Vec::new();
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT model_id,
                CAST(input_cost_per_million AS REAL),
                CAST(output_cost_per_million AS REAL),
                CAST(cache_read_cost_per_million AS REAL),
                CAST(cache_creation_cost_per_million AS REAL)
         FROM model_pricing",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([], |row| {
        Ok(cc_pet_core::ModelPrice {
            id: row.get::<_, String>(0)?,
            input: row.get::<_, Option<f64>>(1)?.unwrap_or(0.0),
            output: row.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
            cache_read: row.get::<_, Option<f64>>(3)?.unwrap_or(0.0),
            cache_creation: row.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
        })
    }) else {
        return Vec::new();
    };
    rows.filter_map(|r| r.ok()).collect()
}

pub fn collect_provider_raw_map(db: Option<&Connection>) -> HashMap<String, ProviderRow> {
    let _ = db;
    HashMap::new()
}
