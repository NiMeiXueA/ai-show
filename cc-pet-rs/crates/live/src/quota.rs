use cc_pet_core::{js_round, parse_agy_usage_output};
use cc_pet_sources::{
    appdata_dir, claude_config_dir, provider_db_path, detect_live_quota_kind,
    extract_provider_api_info, get_agy_executable_candidates, home_dir, open_read_only_db,
    read_agy_statusline_quota, read_claude_credentials, read_codex_auth_token,
    codex_logs::read_codex_local_rate_limits, ClaudeCredentials, SourcesState,
};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

const CLAUDE_QUOTA_TTL_MS: i64 = 60 * 1000;
const CLAUDE_QUOTA_BACKOFF_MIN_MS: i64 = 2 * 60 * 1000;
const CLAUDE_QUOTA_BACKOFF_MAX_MS: i64 = 15 * 60 * 1000;
const CLAUDE_OAUTH_TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
const CLAUDE_OAUTH_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const CLAUDE_TOKEN_EXPIRY_MARGIN_MS: i64 = 5 * 60 * 1000;
const CLAUDE_LOCK_STALE_MS: u64 = 60 * 1000;
const CLAUDE_LOCK_RETRIES: usize = 5;
const CLAUDE_REFRESH_MIN_INTERVAL_MS: i64 = 2 * 60 * 1000;

#[derive(Default)]
pub struct ClaudeQuotaState {
    last_ok: Option<Value>,
    last_ok_at: i64,
    blocked_until: i64,
    backoff_ms: i64,
    last_error: Option<String>,
}

#[derive(Default)]
pub struct ClaudeRefreshState {
    last_attempt_at: i64,
    dead_refresh_token: Option<String>,
}

pub struct LiveState {
    pub http: reqwest::Client,
    pub claude_quota: Mutex<ClaudeQuotaState>,
    pub claude_fetch_lock: tokio::sync::Mutex<()>,
    pub claude_refresh: Mutex<ClaudeRefreshState>,
    pub claude_refresh_lock: tokio::sync::Mutex<()>,
    pub agy_cli_lock: tokio::sync::Mutex<()>,
}

impl Default for LiveState {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveState {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_default();
        Self {
            http,
            claude_quota: Mutex::new(ClaudeQuotaState::default()),
            claude_fetch_lock: tokio::sync::Mutex::new(()),
            claude_refresh: Mutex::new(ClaudeRefreshState::default()),
            claude_refresh_lock: tokio::sync::Mutex::new(()),
            agy_cli_lock: tokio::sync::Mutex::new(()),
        }
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub struct HttpJsonRes {
    pub ok: bool,
    pub status: u16,
    pub json: Option<Value>,
    pub retry_after: Option<String>,
}

pub async fn fetch_json_with_timeout(
    _client: &reqwest::Client,
    req: reqwest::RequestBuilder,
    timeout_ms: u64,
) -> Result<HttpJsonRes, String> {
    let resp = req
        .timeout(Duration::from_millis(timeout_ms))
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                "请求超时".to_string()
            } else {
                e.to_string()
            }
        })?;
    let status = resp.status().as_u16();
    let ok = resp.status().is_success();
    let retry_after = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let text = resp.text().await.unwrap_or_default();
    let json = serde_json::from_str::<Value>(&text).ok();
    Ok(HttpJsonRes {
        ok,
        status,
        json,
        retry_after,
    })
}

pub async fn fetch_zhipu_quota(
    client: &reqwest::Client,
    api_key: &str,
    base_url: &str,
) -> Result<Value, String> {
    let host = cc_pet_sources::zhipu_origin(base_url).ok_or("不支持此接口的额度查询")?;
    let url = format!("{host}/api/monitor/usage/quota/limit");

    let mut res = fetch_json_with_timeout(
        client,
        client
            .get(&url)
            .header("Authorization", api_key)
            .header("Content-Type", "application/json"),
        10_000,
    )
    .await?;

    if res.status == 401 || res.status == 403 {
        res = fetch_json_with_timeout(
            client,
            client
                .get(&url)
                .header("Authorization", format!("Bearer {api_key}"))
                .header("Content-Type", "application/json"),
            10_000,
        )
        .await?;
    }

    let success = res.json.as_ref().is_some_and(|j| {
        j.get("success").and_then(|v| v.as_bool()) == Some(true)
            || j.get("code").and_then(|v| v.as_i64()) == Some(200)
    });
    if !res.ok || !success {
        if res.status == 401 || res.status == 403 {
            return Err("智谱 API Key 无效或无权查询套餐额度".to_string());
        }
        let msg = res
            .json
            .as_ref()
            .and_then(|j| j.get("msg").and_then(|v| v.as_str()))
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("智谱额度接口 HTTP {}", res.status));
        return Err(msg);
    }

    let data = res
        .json
        .as_ref()
        .and_then(|j| j.get("data"))
        .cloned()
        .unwrap_or(json!({}));
    let limits = data
        .get("limits")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let windows: Vec<Value> = limits
        .iter()
        .map(|l| {
            let typ = l.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let unit = l.get("unit").and_then(|v| v.as_i64()).unwrap_or(0);
            let number = l.get("number").and_then(|v| v.as_i64()).unwrap_or(0);
            let label = if typ == "TOKENS_LIMIT" {
                if unit == 3 {
                    format!("{number}小时Token")
                } else if unit == 6 {
                    "周期Token".to_string()
                } else {
                    "Token额度".to_string()
                }
            } else if typ == "TIME_LIMIT" {
                let cv = l.get("currentValue").and_then(|v| v.as_i64()).unwrap_or(0);
                let us = l.get("usage").and_then(|v| v.as_i64()).unwrap_or(0);
                format!("工具调用({cv}/{us})")
            } else {
                typ.to_string()
            };
            let used_pct = l.get("percentage").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let next_reset = l.get("nextResetTime").and_then(|v| v.as_i64());
            let win_ms = if unit == 3 {
                Some((if number > 0 { number } else { 5 }) * 3600 * 1000)
            } else {
                None
            };
            json!({
                "label": label,
                "usedPercent": used_pct,
                "remaining": l.get("remaining").cloned().unwrap_or(Value::Null),
                "total": l.get("usage").cloned().unwrap_or(Value::Null),
                "resetsAt": next_reset,
                "nextResetTime": next_reset,
                "windowMs": win_ms,
            })
        })
        .collect();

    let primary = limits
        .iter()
        .find(|l| l.get("type").and_then(|v| v.as_str()) == Some("TOKENS_LIMIT"))
        .or_else(|| limits.first());
    let used_percent = primary.and_then(|p| p.get("percentage").and_then(|v| v.as_f64()));
    let summary_text = windows
        .iter()
        .map(|w| {
            format!(
                "{} {}%",
                w.get("label").and_then(|v| v.as_str()).unwrap_or(""),
                w.get("usedPercent").and_then(|v| v.as_f64()).unwrap_or(0.0)
            )
        })
        .collect::<Vec<_>>()
        .join(" · ");

    Ok(json!({
        "kind": "zhipu",
        "planLevel": data.get("level").and_then(|v| v.as_str()).unwrap_or("coding"),
        "usedPercent": used_percent,
        "windows": windows,
        "summaryText": summary_text,
    }))
}

fn codex_window_label(w: &Value, fallback: &str) -> String {
    let secs = w.get("limit_window_seconds").and_then(|v| v.as_f64()).unwrap_or(0.0);
    if secs <= 0.0 {
        return fallback.to_string();
    }
    if secs >= 7.0 * 86400.0 {
        "周额度".to_string()
    } else if secs >= 86400.0 {
        format!("{}天额度", js_round(secs / 86400.0) as i64)
    } else {
        format!("{}h额度", js_round(secs / 3600.0) as i64)
    }
}

fn codex_window_reset_at(w: &Value) -> Option<i64> {
    if let Some(ra) = w.get("reset_at").and_then(|v| v.as_f64()) {
        if ra > 0.0 {
            return Some((ra * 1000.0) as i64);
        }
    }
    if let Some(ras) = w.get("reset_after_seconds").and_then(|v| v.as_f64()) {
        return Some(now_ms() + (ras * 1000.0) as i64);
    }
    None
}

pub async fn fetch_codex_oauth_quota(
    live: &LiveState,
    sources: &SourcesState,
) -> Result<Value, String> {
    let auth = read_codex_auth_token();
    let mut api_error: Option<String> = None;
    if let Some(a) = auth {
        let mut req = live
            .http
            .get("https://chatgpt.com/backend-api/wham/usage")
            .header("Authorization", format!("Bearer {}", a.token))
            .header("Accept", "application/json")
            .header("User-Agent", "codex-cli");
        if let Some(aid) = &a.account_id {
            req = req.header("ChatGPT-Account-Id", aid);
        }
        match fetch_json_with_timeout(&live.http, req, 10_000).await {
            Ok(res) if res.ok && res.json.is_some() => {
                let j = res.json.unwrap();
                let rl = j.get("rate_limit").cloned().unwrap_or(json!({}));
                let pw = rl.get("primary_window");
                let sw = rl.get("secondary_window");
                let mut windows = Vec::new();
                let win_ms = |w: &Value, fb: i64| {
                    let s = w.get("limit_window_seconds").and_then(|v| v.as_i64()).unwrap_or(0);
                    if s > 0 { s * 1000 } else { fb }
                };
                if let Some(w) = pw.filter(|v| !v.is_null()) {
                    windows.push(json!({
                        "label": codex_window_label(w, "5h额度"),
                        "usedPercent": w.get("used_percent").and_then(|v| v.as_f64()).unwrap_or(0.0),
                        "resetsAt": codex_window_reset_at(w),
                        "windowMs": win_ms(w, 5 * 3600 * 1000),
                    }));
                }
                if let Some(w) = sw.filter(|v| !v.is_null()) {
                    windows.push(json!({
                        "label": codex_window_label(w, "周额度"),
                        "usedPercent": w.get("used_percent").and_then(|v| v.as_f64()).unwrap_or(0.0),
                        "resetsAt": codex_window_reset_at(w),
                        "windowMs": win_ms(w, 7 * 86400 * 1000),
                    }));
                }
                let plan = j.get("plan_type").and_then(|v| v.as_str()).map(|s| s.to_string());
                let head = match &plan {
                    Some(p) => format!("ChatGPT {p}"),
                    None => "ChatGPT".to_string(),
                };
                let tail = if windows.is_empty() {
                    "已连接".to_string()
                } else {
                    windows
                        .iter()
                        .map(|w| {
                            format!(
                                "{} {}%",
                                w["label"].as_str().unwrap_or(""),
                                w["usedPercent"].as_f64().unwrap_or(0.0)
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(" · ")
                };
                return Ok(json!({
                    "kind": "codex_oauth",
                    "source": "api",
                    "planLevel": plan,
                    "usedPercent": pw.and_then(|w| w.get("used_percent")).and_then(|v| v.as_f64()),
                    "limitReached": rl.get("limit_reached").and_then(|v| v.as_bool()).unwrap_or(false),
                    "windows": windows,
                    "summaryText": format!("{head} · {tail}"),
                }));
            }
            Ok(res) => {
                api_error = Some(if res.status == 401 {
                    "Codex 登录已过期，请运行 codex 重新登录".to_string()
                } else {
                    format!("Codex 用量接口 HTTP {}", res.status)
                });
            }
            Err(e) => {
                api_error = Some(e);
            }
        }
    }

    let local = {
        let mut c = sources.codex_cache.lock().unwrap();
        read_codex_local_rate_limits(&mut c)
    };
    if let Some(l) = local {
        if l.primary.is_some() || l.secondary.is_some() {
            let mut windows = Vec::new();
            if let Some(p) = &l.primary {
                windows.push(serde_json::to_value(p).unwrap());
            }
            if let Some(s) = &l.secondary {
                windows.push(serde_json::to_value(s).unwrap());
            }
            let summary_text = if windows.is_empty() {
                "暂无额度数据".to_string()
            } else {
                let parts: Vec<String> = windows
                    .iter()
                    .map(|w| {
                        format!(
                            "{} {}%",
                            w["label"].as_str().unwrap_or(""),
                            w["usedPercent"].as_f64().unwrap_or(0.0)
                        )
                    })
                    .collect();
                format!("{}（本地会话）", parts.join(" · "))
            };
            return Ok(json!({
                "kind": "codex_oauth",
                "source": "local",
                "usedPercent": l.primary.as_ref().and_then(|p| p.used_percent),
                "windows": windows,
                "summaryText": summary_text,
            }));
        }
    }

    Err(api_error.unwrap_or_else(|| "未找到 Codex 登录信息（请先运行 codex 登录 ChatGPT 账号）".to_string()))
}

fn claude_quota_cache_path() -> std::path::PathBuf {
    appdata_dir().join("cc-pet").join("claude-quota.json")
}

fn load_claude_quota_cache() -> Option<(Value, i64)> {
    let text = std::fs::read_to_string(claude_quota_cache_path()).ok()?;
    let j: Value = serde_json::from_str(&text).ok()?;
    let usage = j.get("usage")?.clone();
    let at = j.get("at")?.as_i64()?;
    if at > 0 && !usage.is_null() {
        Some((usage, at))
    } else {
        None
    }
}

fn save_claude_quota_cache(usage: &Value, at: i64) {
    let p = claude_quota_cache_path();
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&p, json!({ "usage": usage, "at": at }).to_string());
}

fn stale_claude_quota(live: &LiveState, reason: &str) -> Option<Value> {
    let mut s = live.claude_quota.lock().unwrap();
    if s.last_ok.is_none() {
        if let Some((usage, at)) = load_claude_quota_cache() {
            s.last_ok = Some(usage);
            s.last_ok_at = at;
        }
    }
    let last_ok = s.last_ok.as_ref()?.clone();
    let age_min = ((now_ms() - s.last_ok_at) as f64 / 60000.0).round().max(1.0) as i64;
    let age_text = if age_min < 60 {
        format!("{age_min} 分钟前")
    } else if age_min < 1440 {
        format!("{} 小时前", js_round(age_min as f64 / 60.0) as i64)
    } else {
        format!("{} 天前", js_round(age_min as f64 / 1440.0) as i64)
    };
    let mut obj = last_ok.as_object()?.clone();
    roll_over_reset_windows(&mut obj, now_ms());
    let base_summary = obj
        .get("summaryText")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    obj.insert("stale".to_string(), Value::Bool(true));
    obj.insert("staleReason".to_string(), Value::String(reason.to_string()));
    obj.insert("fetchedAt".to_string(), json!(s.last_ok_at));
    obj.insert("summaryText".to_string(), Value::String(format!("{base_summary}（{age_text}）")));
    Some(Value::Object(obj))
}

// A window whose reset time has passed in an old snapshot has started over: show it as
// 0% used (new window not started yet), instead of an "expired" snapshot.
fn roll_over_reset_windows(obj: &mut serde_json::Map<String, Value>, now: i64) {
    let Some(wins) = obj.get_mut("windows").and_then(|v| v.as_array_mut()) else {
        return;
    };
    for w in wins.iter_mut() {
        let Some(at) = w.get("resetsAt").and_then(|v| v.as_i64()) else { continue };
        if at > now {
            continue;
        }
        // The next window only starts on the next request, so its reset time is unknown.
        w["usedPercent"] = json!(0.0);
        w["resetsAt"] = Value::Null;
    }
    let first = wins.first().and_then(|w| w.get("usedPercent")).cloned();
    if let Some(p) = first {
        obj.insert("usedPercent".to_string(), p);
    }
}

/// Keeps the Claude login and quota snapshot current without waiting for Claude Code to run:
/// refreshes the OAuth access token shortly before it expires, then re-reads the quota.
pub async fn keep_claude_quota_fresh(live: &LiveState) {
    let Some(cred) = read_claude_credentials() else { return };
    if cred.refresh_token.is_none() {
        return;
    }
    if claude_token_expired(&cred, CLAUDE_TOKEN_EXPIRY_MARGIN_MS) {
        refresh_claude_login(live).await;
    }
    let _ = fetch_claude_oauth_quota(live).await;
}

fn claude_token_expired(cred: &ClaudeCredentials, margin_ms: i64) -> bool {
    cred.expires_at
        .is_some_and(|exp| exp > 0 && exp - margin_ms < now_ms())
}

fn try_take_mkdir_lock(lock_path: &Path) -> bool {
    if std::fs::create_dir(lock_path).is_ok() {
        return true;
    }
    let Ok(meta) = std::fs::metadata(lock_path) else {
        return std::fs::create_dir(lock_path).is_ok();
    };
    let stale = meta
        .modified()
        .ok()
        .and_then(|m| SystemTime::now().duration_since(m).ok())
        .is_some_and(|d| d.as_millis() as u64 > CLAUDE_LOCK_STALE_MS);
    if !stale {
        return false;
    }
    let _ = std::fs::remove_dir_all(lock_path);
    std::fs::create_dir(lock_path).is_ok()
}

async fn refresh_claude_token_locked(live: &LiveState) -> bool {
    let Some(before) = read_claude_credentials() else {
        return false;
    };
    let Some(before_rt) = before.refresh_token.clone() else {
        return false;
    };
    if !claude_token_expired(&before, CLAUDE_TOKEN_EXPIRY_MARGIN_MS) {
        return true;
    }
    if before
        .refresh_token_expires_at
        .is_some_and(|exp| exp > 0 && exp < now_ms())
    {
        return false;
    }
    {
        let r = live.claude_refresh.lock().unwrap();
        if r.dead_refresh_token.as_deref() == Some(before_rt.as_str()) {
            return false;
        }
    }

    let dir = claude_config_dir();
    let real_dir = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
    let lock0 = dir.join(".oauth_refresh.lock");
    let lock1 = std::path::PathBuf::from(format!("{}.lock", real_dir.display()));

    let mut acquired = false;
    for attempt in 0..=CLAUDE_LOCK_RETRIES {
        if try_take_mkdir_lock(&lock0) {
            if try_take_mkdir_lock(&lock1) {
                acquired = true;
                break;
            }
            let _ = std::fs::remove_dir_all(&lock0);
        }
        if attempt < CLAUDE_LOCK_RETRIES {
            tokio::time::sleep(Duration::from_millis(1200)).await;
        }
    }
    if !acquired {
        return read_claude_credentials()
            .is_some_and(|c| !claude_token_expired(&c, 0));
    }

    let result = async {
        let cred_path = dir.join(".credentials.json");
        let Ok(raw_text) = std::fs::read_to_string(&cred_path) else {
            return false;
        };
        let Ok(mut raw) = serde_json::from_str::<Value>(&raw_text) else {
            return false;
        };
        let Some(cur) = read_claude_credentials() else {
            return false;
        };
        let Some(cur_rt) = cur.refresh_token.clone() else {
            return false;
        };
        if cur.access_token != before.access_token
            || !claude_token_expired(&cur, CLAUDE_TOKEN_EXPIRY_MARGIN_MS)
        {
            return !claude_token_expired(&cur, 0);
        }
        let scopes = if cur.scopes.is_empty() {
            vec![
                "user:inference".to_string(),
                "user:profile".to_string(),
                "user:sessions:claude_code".to_string(),
            ]
        } else {
            cur.scopes.clone()
        };
        let Ok(res) = fetch_json_with_timeout(
            &live.http,
            live.http
                .post(CLAUDE_OAUTH_TOKEN_URL)
                .header("Content-Type", "application/json")
                .header("Accept", "application/json")
                .header("User-Agent", "claude-code")
                .json(&json!({
                    "grant_type": "refresh_token",
                    "refresh_token": cur_rt,
                    "client_id": CLAUDE_OAUTH_CLIENT_ID,
                    "scope": scopes.join(" "),
                })),
            30_000,
        )
        .await
        else {
            return false;
        };

        let Some(j) = res.json else {
            return false;
        };
        if !res.ok || j.get("access_token").and_then(|v| v.as_str()).is_none() {
            if res.status == 400 || res.status == 401 {
                live.claude_refresh.lock().unwrap().dead_refresh_token = Some(cur_rt);
            }
            return false;
        }
        let now = now_ms();
        let mut next_oauth = raw
            .get("claudeAiOauth")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        next_oauth.insert("accessToken".to_string(), j["access_token"].clone());
        if let Some(rt) = j.get("refresh_token").filter(|v| v.is_string()) {
            next_oauth.insert("refreshToken".to_string(), rt.clone());
        }
        let exp_in = j.get("expires_in").and_then(|v| v.as_i64()).unwrap_or(0);
        next_oauth.insert("expiresAt".to_string(), json!(now + exp_in * 1000));
        if let Some(rt_exp) = j.get("refresh_token_expires_in").and_then(|v| v.as_i64()) {
            if rt_exp > 0 {
                next_oauth.insert("refreshTokenExpiresAt".to_string(), json!(now + rt_exp * 1000));
            }
        }
        if let Some(sc) = j.get("scope").and_then(|v| v.as_str()) {
            let arr: Vec<Value> = sc
                .split_whitespace()
                .map(|s| Value::String(s.to_string()))
                .collect();
            if !arr.is_empty() {
                next_oauth.insert("scopes".to_string(), Value::Array(arr));
            }
        }
        if let Some(obj) = raw.as_object_mut() {
            obj.insert("claudeAiOauth".to_string(), Value::Object(next_oauth));
        }
        let text = serde_json::to_string(&raw).unwrap_or_default();
        let tmp = dir.join(format!(".credentials.json.cc-pet-{}.tmp", std::process::id()));
        if std::fs::write(&tmp, &text).is_ok() && std::fs::rename(&tmp, &cred_path).is_ok() {
            return true;
        }
        let _ = std::fs::remove_file(&tmp);
        std::fs::write(&cred_path, &text).is_ok()
    }
    .await;

    let _ = std::fs::remove_dir_all(&lock1);
    let _ = std::fs::remove_dir_all(&lock0);
    result
}

async fn refresh_claude_login(live: &LiveState) -> bool {
    let _guard = live.claude_refresh_lock.lock().await;
    let now = now_ms();
    {
        let mut r = live.claude_refresh.lock().unwrap();
        if now - r.last_attempt_at < CLAUDE_REFRESH_MIN_INTERVAL_MS {
            return false;
        }
        r.last_attempt_at = now;
    }
    refresh_claude_token_locked(live).await
}

struct ClaudeFetchErr {
    message: String,
    awaiting_refresh: bool,
    rate_limited: bool,
    retry_after_ms: i64,
}

async fn fetch_claude_oauth_quota_uncached(live: &LiveState) -> Result<Value, ClaudeFetchErr> {
    let cred = read_claude_credentials();
    let Some(cred) = cred else {
        return Err(ClaudeFetchErr {
            message: "未找到 Claude 订阅登录信息（请先运行 claude 并用 Pro/Max 账号登录）".to_string(),
            awaiting_refresh: false,
            rate_limited: false,
            retry_after_ms: 0,
        });
    };
    let Some(access_token) = cred.access_token.as_deref() else {
        return Err(ClaudeFetchErr {
            message: "未找到 Claude 订阅登录信息（请先运行 claude 并用 Pro/Max 账号登录）".to_string(),
            awaiting_refresh: false,
            rate_limited: false,
            retry_after_ms: 0,
        });
    };
    if cred.expires_at.is_some_and(|exp| exp > 0 && exp < now_ms()) {
        return Err(ClaudeFetchErr {
            message: "等待 Claude 下次运行后更新额度".to_string(),
            awaiting_refresh: true,
            rate_limited: false,
            retry_after_ms: 0,
        });
    }

    let res = fetch_json_with_timeout(
        &live.http,
        live.http
            .get("https://api.anthropic.com/api/oauth/usage")
            .header("Authorization", format!("Bearer {access_token}"))
            .header("Accept", "application/json")
            .header("anthropic-beta", "oauth-2025-04-20")
            .header("User-Agent", "claude-code"),
        10_000,
    )
    .await
    .map_err(|e| ClaudeFetchErr {
        message: e,
        awaiting_refresh: false,
        rate_limited: false,
        retry_after_ms: 0,
    })?;

    if !res.ok || res.json.is_none() {
        if res.status == 401 {
            return Err(ClaudeFetchErr {
                message: "等待 Claude 下次运行后更新额度".to_string(),
                awaiting_refresh: true,
                rate_limited: false,
                retry_after_ms: 0,
            });
        }
        let err_type = res
            .json
            .as_ref()
            .and_then(|j| j.get("error"))
            .and_then(|e| e.get("type"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if res.status == 429 || err_type == "rate_limit_error" {
            let msg = res
                .json
                .as_ref()
                .and_then(|j| j.get("error"))
                .and_then(|e| e.get("message"))
                .and_then(|v| v.as_str())
                .unwrap_or("Claude 用量接口限流")
                .to_string();
            let ra = res
                .retry_after
                .as_deref()
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            return Err(ClaudeFetchErr {
                message: msg,
                awaiting_refresh: false,
                rate_limited: true,
                retry_after_ms: ra * 1000,
            });
        }
        let msg = res
            .json
            .as_ref()
            .and_then(|j| j.get("error"))
            .and_then(|e| e.get("message"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("Claude 用量接口 HTTP {}", res.status));
        return Err(ClaudeFetchErr {
            message: msg,
            awaiting_refresh: false,
            rate_limited: false,
            retry_after_ms: 0,
        });
    }

    let j = res.json.unwrap();
    let defs = [
        ("five_hour", "5h额度", 5 * 3600 * 1000i64),
        ("seven_day", "周额度", 7 * 86400 * 1000i64),
        ("seven_day_opus", "周Opus", 7 * 86400 * 1000i64),
        ("seven_day_sonnet", "周Sonnet", 7 * 86400 * 1000i64),
    ];
    let mut windows = Vec::new();
    for (field, label, win_ms) in defs {
        let Some(w) = j.get(field) else { continue };
        let Some(util) = w.get("utilization").and_then(|v| v.as_f64()) else {
            continue;
        };
        let resets_at = w
            .get("resets_at")
            .and_then(|v| v.as_str())
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.timestamp_millis());
        windows.push(json!({
            "label": label,
            "usedPercent": js_round(util * 10.0) / 10.0,
            "resetsAt": resets_at,
            "windowMs": win_ms,
        }));
    }
    let plan = cred.subscription_type;
    let head = match &plan {
        Some(p) => format!("Claude {p}"),
        None => "Claude".to_string(),
    };
    let tail = if windows.is_empty() {
        "已连接".to_string()
    } else {
        windows
            .iter()
            .map(|w| {
                format!(
                    "{} {}%",
                    w["label"].as_str().unwrap_or(""),
                    w["usedPercent"].as_f64().unwrap_or(0.0)
                )
            })
            .collect::<Vec<_>>()
            .join(" · ")
    };
    Ok(json!({
        "kind": "claude_oauth",
        "source": "api",
        "planLevel": plan,
        "usedPercent": windows.first().and_then(|w| w.get("usedPercent")).and_then(|v| v.as_f64()),
        "windows": windows,
        "summaryText": format!("{head} · {tail}"),
    }))
}

pub async fn fetch_claude_oauth_quota(live: &LiveState) -> Result<Value, String> {
    let _guard = live.claude_fetch_lock.lock().await;
    let now = now_ms();
    {
        let s = live.claude_quota.lock().unwrap();
        if let Some(ref last_ok) = s.last_ok {
            if now - s.last_ok_at < CLAUDE_QUOTA_TTL_MS {
                return Ok(last_ok.clone());
            }
        }
        if now < s.blocked_until {
            let reason = s.last_error.as_deref().unwrap_or("Claude 用量接口限流").to_string();
            let secs = ((s.blocked_until - now) as f64 / 1000.0).ceil() as i64;
            drop(s);
            if let Some(stale) = stale_claude_quota(live, &reason) {
                return Ok(stale);
            }
            return Err(format!("{reason}，{secs} 秒后重试"));
        }
    }

    let mut res = fetch_claude_oauth_quota_uncached(live).await;
    if let Err(ref err) = res {
        if err.awaiting_refresh && refresh_claude_login(live).await {
            res = fetch_claude_oauth_quota_uncached(live).await;
        }
    }

    match res {
        Ok(usage) => {
            let ts = now_ms();
            {
                let mut s = live.claude_quota.lock().unwrap();
                s.last_ok = Some(usage.clone());
                s.last_ok_at = ts;
                s.backoff_ms = 0;
                s.blocked_until = 0;
                s.last_error = None;
            }
            save_claude_quota_cache(&usage, ts);
            Ok(usage)
        }
        Err(err) => {
            if err.rate_limited {
                let mut s = live.claude_quota.lock().unwrap();
                s.backoff_ms = CLAUDE_QUOTA_BACKOFF_MAX_MS.min(if s.backoff_ms > 0 {
                    s.backoff_ms * 2
                } else {
                    CLAUDE_QUOTA_BACKOFF_MIN_MS
                });
                let retry_ms = err.retry_after_ms.clamp(0, CLAUDE_QUOTA_BACKOFF_MAX_MS);
                s.blocked_until = now_ms() + s.backoff_ms.max(retry_ms);
                s.last_error = Some("用量接口限流".to_string());
            }
            if let Some(stale) = stale_claude_quota(live, &err.message) {
                return Ok(stale);
            }
            Err(err.message)
        }
    }
}

fn quote_win32_arg(arg: &str) -> String {
    if arg.is_empty() {
        return "\"\"".to_string();
    }
    if !arg.bytes().any(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'"')) {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            out.push(ch);
            backslashes = 0;
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn build_win32_env_block(
    envs: Option<&[(String, String)]>,
    removed_envs: &[&str],
) -> Vec<u16> {
    use std::collections::BTreeMap;
    use std::ffi::OsString;

    let mut map: BTreeMap<String, (OsString, OsString)> = BTreeMap::new();
    for (k, v) in std::env::vars_os() {
        let upper = k.to_string_lossy().to_ascii_uppercase();
        map.insert(upper, (k, v));
    }
    for k in removed_envs {
        map.remove(&k.to_ascii_uppercase());
    }
    if let Some(pairs) = envs {
        for (k, v) in pairs {
            map.insert(
                k.to_ascii_uppercase(),
                (OsString::from(k), OsString::from(v)),
            );
        }
    }

    let mut block = Vec::new();
    for (_, (k, v)) in map {
        let k_str = k.to_string_lossy();
        let v_str = v.to_string_lossy();
        block.extend(k_str.encode_utf16());
        block.push(b'=' as u16);
        block.extend(v_str.encode_utf16());
        block.push(0);
    }
    block.push(0);
    block
}

fn run_hidden_command_blocking(
    cmd: &str,
    args: &[String],
    timeout_ms: u64,
    envs: Option<&[(String, String)]>,
    removed_envs: &[String],
    cwd: Option<&Path>,
) -> Result<String, (Option<i32>, String)> {
    use std::io::Read;
    use std::os::windows::io::FromRawHandle;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{
        CloseHandle, SetHandleInformation, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, HANDLE,
        HANDLE_FLAG_INHERIT, WAIT_TIMEOUT,
    };
    use windows::Win32::Security::SECURITY_ATTRIBUTES;
    use windows::Win32::System::Pipes::CreatePipe;
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, CreateDesktopW, DESKTOP_CONTROL_FLAGS,
    };
    use windows::Win32::System::Threading::{
        CreateProcessW, GetExitCodeProcess, TerminateProcess, WaitForSingleObject,
        CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION,
        STARTF_USESHOWWINDOW, STARTF_USESTDHANDLES, STARTUPINFOW,
    };

    let command_line_str = std::iter::once(quote_win32_arg(cmd))
        .chain(args.iter().map(|a| quote_win32_arg(a)))
        .collect::<Vec<_>>()
        .join(" ");
    let mut cmd_wide = to_wide_null(&command_line_str);

    let removed_refs: Vec<&str> = removed_envs.iter().map(|s| s.as_str()).collect();
    let use_custom_env = envs.is_some_and(|e| !e.is_empty()) || !removed_refs.is_empty();
    let env_block = if use_custom_env {
        Some(build_win32_env_block(envs, &removed_refs))
    } else {
        None
    };

    let cwd_wide = cwd.map(|p| to_wide_null(&p.to_string_lossy()));

    unsafe {
        let desk_name = to_wide_null("CcPetHidden");
        let h_desk = CreateDesktopW(
            PCWSTR(desk_name.as_ptr()),
            PCWSTR::null(),
            None,
            DESKTOP_CONTROL_FLAGS(0),
            0x0000_01FF,
            None,
        )
        .ok();

        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: true.into(),
        };

        let mut in_read = HANDLE::default();
        let mut in_write = HANDLE::default();
        if CreatePipe(&mut in_read, &mut in_write, Some(&sa), 0).is_err() {
            if let Some(d) = h_desk {
                let _ = CloseDesktop(d);
            }
            return Err((None, "CreatePipe stdin failed".to_string()));
        }

        let mut out_read = HANDLE::default();
        let mut out_write = HANDLE::default();
        if CreatePipe(&mut out_read, &mut out_write, Some(&sa), 0).is_err() {
            let _ = CloseHandle(in_read);
            let _ = CloseHandle(in_write);
            if let Some(d) = h_desk {
                let _ = CloseDesktop(d);
            }
            return Err((None, "CreatePipe stdout failed".to_string()));
        }

        let mut err_read = HANDLE::default();
        let mut err_write = HANDLE::default();
        if CreatePipe(&mut err_read, &mut err_write, Some(&sa), 0).is_err() {
            let _ = CloseHandle(in_read);
            let _ = CloseHandle(in_write);
            let _ = CloseHandle(out_read);
            let _ = CloseHandle(out_write);
            if let Some(d) = h_desk {
                let _ = CloseDesktop(d);
            }
            return Err((None, "CreatePipe stderr failed".to_string()));
        }

        let _ = SetHandleInformation(in_write, HANDLE_FLAG_INHERIT.0, Default::default());
        let _ = SetHandleInformation(out_read, HANDLE_FLAG_INHERIT.0, Default::default());
        let _ = SetHandleInformation(err_read, HANDLE_FLAG_INHERIT.0, Default::default());
        let _ = CloseHandle(in_write);

        let desktop_path = to_wide_null(r"WinSta0\CcPetHidden");
        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            lpDesktop: if h_desk.is_some() {
                PWSTR(desktop_path.as_ptr() as *mut u16)
            } else {
                PWSTR::null()
            },
            dwFlags: STARTF_USESHOWWINDOW | STARTF_USESTDHANDLES,
            wShowWindow: 0,
            hStdInput: in_read,
            hStdOutput: out_write,
            hStdError: err_write,
            ..Default::default()
        };

        let mut flags = CREATE_NO_WINDOW;
        let env_ptr = match env_block.as_ref() {
            Some(b) => {
                flags |= CREATE_UNICODE_ENVIRONMENT;
                Some(b.as_ptr() as *const std::ffi::c_void)
            }
            None => None,
        };

        let mut pi = PROCESS_INFORMATION::default();
        let created = CreateProcessW(
            PCWSTR::null(),
            Some(PWSTR(cmd_wide.as_mut_ptr())),
            None,
            None,
            true,
            flags,
            env_ptr,
            cwd_wide
                .as_ref()
                .map(|w| PCWSTR(w.as_ptr()))
                .unwrap_or(PCWSTR::null()),
            &si,
            &mut pi,
        );

        let _ = CloseHandle(in_read);
        let _ = CloseHandle(out_write);
        let _ = CloseHandle(err_write);

        if let Err(err) = created {
            let _ = CloseHandle(out_read);
            let _ = CloseHandle(err_read);
            if let Some(d) = h_desk {
                let _ = CloseDesktop(d);
            }
            let code = err.code().0 as u32;
            if code == 0x8007_0000 | ERROR_FILE_NOT_FOUND.0
                || code == 0x8007_0000 | ERROR_PATH_NOT_FOUND.0
            {
                return Err((None, "ENOENT".to_string()));
            }
            return Err((None, err.to_string()));
        }

        let out_raw = out_read.0 as usize;
        let err_raw = err_read.0 as usize;
        let out_thread = std::thread::spawn(move || {
            let mut file = std::fs::File::from_raw_handle(out_raw as *mut std::ffi::c_void);
            let mut buf = Vec::new();
            let _ = file.read_to_end(&mut buf);
            buf
        });
        let err_thread = std::thread::spawn(move || {
            let mut file = std::fs::File::from_raw_handle(err_raw as *mut std::ffi::c_void);
            let mut buf = Vec::new();
            let _ = file.read_to_end(&mut buf);
            buf
        });

        let wait_ms = u32::try_from(timeout_ms).unwrap_or(u32::MAX - 1);
        let wait_res = WaitForSingleObject(pi.hProcess, wait_ms);
        let mut timed_out = false;
        let mut exit_code: u32 = 1;

        if wait_res == WAIT_TIMEOUT {
            timed_out = true;
            let mut tk = std::process::Command::new("taskkill");
            tk.args(["/PID", &pi.dwProcessId.to_string(), "/T", "/F"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            std::os::windows::process::CommandExt::creation_flags(&mut tk, CREATE_NO_WINDOW.0);
            let _ = tk.status();
            let _ = TerminateProcess(pi.hProcess, 1);
        } else {
            let _ = GetExitCodeProcess(pi.hProcess, &mut exit_code);
        }

        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);

        let stdout_bytes = out_thread.join().unwrap_or_default();
        let stderr_bytes = err_thread.join().unwrap_or_default();

        if let Some(d) = h_desk {
            let _ = CloseDesktop(d);
        }

        if timed_out {
            return Err((Some(-2), "Timeout".to_string()));
        }

        let stdout = String::from_utf8_lossy(&stdout_bytes).to_string();
        let stderr = String::from_utf8_lossy(&stderr_bytes).to_string();
        if exit_code == 0 {
            Ok(stdout)
        } else {
            let code_i32 = exit_code as i32;
            let msg = if !stderr.trim().is_empty() {
                stderr.trim().to_string()
            } else if !stdout.trim().is_empty() {
                stdout.trim().to_string()
            } else {
                format!("Exit code {code_i32}")
            };
            Err((Some(code_i32), msg))
        }
    }
}

pub async fn run_hidden_command(
    cmd: &str,
    args: &[&str],
    timeout_ms: u64,
    envs: Option<&[(String, String)]>,
    removed_envs: &[&str],
    cwd: Option<&Path>,
) -> Result<String, (Option<i32>, String)> {
    let cmd_owned = cmd.to_string();
    let args_owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let envs_owned: Option<Vec<(String, String)>> = envs.map(|s| s.to_vec());
    let rem_owned: Vec<String> = removed_envs.iter().map(|s| s.to_string()).collect();
    let cwd_owned = cwd.map(|p| p.to_path_buf());

    tokio::task::spawn_blocking(move || {
        run_hidden_command_blocking(
            &cmd_owned,
            &args_owned,
            timeout_ms,
            envs_owned.as_deref(),
            &rem_owned,
            cwd_owned.as_deref(),
        )
    })
    .await
    .map_err(|e| (None, e.to_string()))?
}

pub async fn sync_agy_quota_via_cli(live: &LiveState) -> Result<Value, String> {
    let _guard = live.agy_cli_lock.lock().await;
    let candidates = get_agy_executable_candidates();
    let mut last_err = None;
    let mut stdout_opt = None;
    let env = cc_pet_sources::providers::agy_environment()?;
    let remove: &[&str] = if env.is_empty() { &[] } else { &["GOOGLE_GEMINI_BASE_URL"] };

    for cmd in candidates {
        match run_hidden_command(&cmd, &["-p", "/usage"], 30_000, Some(&env), remove, None).await {
            Ok(out) => {
                stdout_opt = Some(out);
                break;
            }
            Err((_, msg)) if msg == "ENOENT" => {
                last_err = Some("未找到 agy CLI，请确认已安装 Antigravity CLI 并加入 PATH".to_string());
                continue;
            }
            Err((Some(-2), _)) => {
                return Err("执行 agy -p /usage 超时".to_string());
            }
            Err((code, msg)) => {
                let detail = msg.lines().next().unwrap_or("").trim();
                return Err(if detail.is_empty() {
                    format!("agy -p /usage 执行失败 ({})", code.unwrap_or(-1))
                } else {
                    format!("agy -p /usage 执行失败: {detail}")
                });
            }
        }
    }

    let stdout = match stdout_opt {
        Some(s) => s,
        None => {
            return Err(last_err.unwrap_or_else(|| {
                "未找到 agy CLI，请确认已安装 Antigravity CLI 并加入 PATH".to_string()
            }));
        }
    };

    let Some(parsed) = parse_agy_usage_output(&stdout, now_ms()) else {
        let preview = stdout.trim().lines().next().unwrap_or("").trim();
        return Err(if preview.is_empty() {
            "agy -p /usage 未返回有效额度数据（请确认已登录）".to_string()
        } else {
            format!("agy -p /usage 未返回有效额度数据: {preview}")
        });
    };

    let dir = home_dir().join(".gemini").join("antigravity-cli");
    let _ = std::fs::create_dir_all(&dir);
    let target = dir.join("cc-pet-quota.json");
    let existing: Value = std::fs::read_to_string(&target)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(json!({}));
    let mut payload = existing
        .get("payload")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_else(|| {
            let mut m = serde_json::Map::new();
            m.insert("product".to_string(), json!("antigravity"));
            m
        });
    payload.insert("source".to_string(), json!("agy_cli"));
    payload.insert("quota".to_string(), serde_json::to_value(&parsed).unwrap());
    let next_doc = json!({
        "updatedAt": now_ms(),
        "payload": payload,
    });
    let _ = std::fs::write(
        &target,
        serde_json::to_string_pretty(&next_doc).unwrap_or_default(),
    );

    let usage = read_agy_statusline_quota()
        .ok_or_else(|| "写入或读取 Antigravity 额度缓存失败".to_string())?;
    Ok(serde_json::to_value(usage).unwrap())
}

pub async fn fetch_live_usage_for_provider(
    live: &Arc<LiveState>,
    sources: &Arc<SourcesState>,
    provider_id: &str,
    app_type: &str,
    db_path_override: Option<&Path>,
) -> Value {
    if app_type == "agy" {
        return match sync_agy_quota_via_cli(live).await {
            Ok(usage) => json!({
                "ok": true, "providerId": provider_id, "appType": app_type,
                "fetchedAt": now_ms(), "usage": usage,
            }),
            Err(e) => json!({
                "ok": false, "providerId": provider_id, "appType": app_type, "error": e,
            }),
        };
    }

    let db_path = db_path_override
        .map(|p| p.to_path_buf())
        .unwrap_or_else(provider_db_path);

    if !db_path.exists() {
        if app_type == "codex" {
            return match fetch_codex_oauth_quota(live, sources).await {
                Ok(usage) => json!({
                    "ok": true, "providerId": provider_id, "appType": app_type,
                    "fetchedAt": now_ms(), "usage": usage,
                }),
                Err(e) => json!({
                    "ok": false, "providerId": provider_id, "appType": app_type, "error": e,
                }),
            };
        }
        if app_type == "claude" || app_type == "claude-desktop" {
            return match fetch_claude_oauth_quota(live).await {
                Ok(usage) => json!({
                    "ok": true, "providerId": provider_id, "appType": app_type,
                    "fetchedAt": now_ms(), "usage": usage,
                }),
                Err(e) => json!({
                    "ok": false, "providerId": provider_id, "appType": app_type, "error": e,
                }),
            };
        }
        return json!({ "ok": false, "error": "Database not found" });
    }

    let row_opt = (|| -> anyhow::Result<Option<(String, String, String, Option<String>, Option<String>)>> {
        let conn = open_read_only_db(&db_path)?;
        let mut stmt = conn.prepare(
            "SELECT id, app_type, name, category, settings_config FROM providers WHERE id = ?1 AND app_type = ?2",
        )?;
        let mut rows = stmt.query_map(rusqlite::params![provider_id, app_type], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })?;
        Ok(rows.next().transpose()?)
    })();

    let row = match row_opt {
        Ok(Some(r)) => r,
        Ok(None) => {
            if app_type == "codex" {
                return match fetch_codex_oauth_quota(live, sources).await {
                    Ok(usage) => json!({
                        "ok": true, "providerId": provider_id, "appType": app_type,
                        "fetchedAt": now_ms(), "usage": usage,
                    }),
                    Err(e) => json!({
                        "ok": false, "providerId": provider_id, "appType": app_type, "error": e,
                    }),
                };
            }
            if app_type == "claude" || app_type == "claude-desktop" {
                return match fetch_claude_oauth_quota(live).await {
                    Ok(usage) => json!({
                        "ok": true, "providerId": provider_id, "appType": app_type,
                        "fetchedAt": now_ms(), "usage": usage,
                    }),
                    Err(e) => json!({
                        "ok": false, "providerId": provider_id, "appType": app_type, "error": e,
                    }),
                };
            }
            return json!({ "ok": false, "error": "Provider not found" });
        }
        Err(e) => {
            return json!({
                "ok": false, "providerId": provider_id, "appType": app_type,
                "error": e.to_string(),
            });
        }
    };

    let kind = detect_live_quota_kind(&row.0, &row.1, &row.2, row.3.as_deref(), row.4.as_deref());
    match kind.as_deref() {
        Some("claude_oauth") => match fetch_claude_oauth_quota(live).await {
            Ok(usage) => json!({ "ok": true, "providerId": provider_id, "appType": app_type, "fetchedAt": now_ms(), "usage": usage }),
            Err(e) => json!({ "ok": false, "providerId": provider_id, "appType": app_type, "error": e }),
        },
        Some("zhipu") => {
            let (base_url, api_key) = extract_provider_api_info(row.4.as_deref());
            match fetch_zhipu_quota(&live.http, &api_key, &base_url).await {
                Ok(usage) => json!({ "ok": true, "providerId": provider_id, "appType": app_type, "fetchedAt": now_ms(), "usage": usage }),
                Err(e) => json!({ "ok": false, "providerId": provider_id, "appType": app_type, "error": e }),
            }
        }
        Some("codex_oauth") => match fetch_codex_oauth_quota(live, sources).await {
            Ok(usage) => json!({ "ok": true, "providerId": provider_id, "appType": app_type, "fetchedAt": now_ms(), "usage": usage }),
            Err(e) => json!({ "ok": false, "providerId": provider_id, "appType": app_type, "error": e }),
        },
        Some("gemini_oauth") => match sync_agy_quota_via_cli(live).await {
            Ok(usage) => json!({ "ok": true, "providerId": provider_id, "appType": app_type, "fetchedAt": now_ms(), "usage": usage }),
            Err(e) => json!({ "ok": false, "providerId": provider_id, "appType": app_type, "error": e }),
        },
        _ => json!({ "ok": false, "error": "该供应商非订阅套餐，不支持额度查询" }),
    }
}
