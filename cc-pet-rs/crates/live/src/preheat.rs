use crate::quota::{fetch_live_usage_for_provider, run_hidden_command, LiveState};
use cc_pet_sources::{
    provider_db_path, detect_live_quota_kind, extract_provider_api_info,
    get_agy_executable_candidates, open_read_only_db, read_dashboard_data, safe_parse_json,
    user_data_dir, SourcesState,
};
use chrono::{Datelike, Local, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const FIVE_HOURS_MS: i64 = 5 * 3600 * 1000;
const TICK_INTERVAL_MS: u64 = 60 * 1000;
const SLEEP_WAKE_THRESHOLD_MS: i64 = 2 * 60 * 1000;
const CLI_TIMEOUT_MS: u64 = 90 * 1000;
const POST_SEND_QUOTA_DELAY_MS: u64 = 30 * 1000;
const RETRY_INTERVAL_MS: i64 = 10 * 60 * 1000;
const MAX_RETRY_ATTEMPTS: i64 = 3;
const NOTICE_TTL_MS: i64 = 8000;

// Drop the default system prompt, tools, MCP servers and skill list: ~22K tokens down to ~0.7K.
// Keep every arg quote-free: claude.cmd runs under `cmd /c`, which mangles the line once the
// script path itself is quoted and another quoted arg follows. Hence `--tools=`, not `--tools ""`.
const CLAUDE_PREHEAT_ARGS: [&str; 11] = [
    "-p",
    "hi",
    "--model",
    "haiku",
    "--setting-sources",
    "local",
    "--tools=",
    "--strict-mcp-config",
    "--disable-slash-commands",
    "--system-prompt",
    "Reply-in-one-word.",
];
// All Gemini models share one 5h quota bucket in Antigravity, so the lightest tier opens it too.
const AGY_PREHEAT_MODEL: &str = "gemini-4-neon-low";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreheatTarget {
    pub key: String,
    pub app_type: String,
    pub provider_id: String,
    pub name: String,
    pub live_quota_kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetConfig {
    pub enabled: bool,
    pub time: String,
    pub cutoff_time: String,
    pub days: Vec<u32>,
}

impl Default for TargetConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            time: "06:00".to_string(),
            cutoff_time: "10:00".to_string(),
            days: vec![1, 2, 3, 4, 5],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PreheatConfigFile {
    #[serde(default)]
    targets: HashMap<String, Value>,
    #[serde(default)]
    cached_targets: Option<Vec<PreheatTarget>>,
    #[serde(default)]
    cached_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreheatNotice {
    pub id: String,
    pub text: String,
    pub until: i64,
}

pub type StatusCallback = Arc<dyn Fn(Value) + Send + Sync>;
pub type QuotaRefreshedCallback = Arc<dyn Fn(&str) + Send + Sync>;

pub struct PreheatManager {
    live: Arc<LiveState>,
    sources: Arc<SourcesState>,
    config_path: PathBuf,
    state_path: PathBuf,
    log_path: PathBuf,
    preheat_cwd: PathBuf,
    config: Mutex<PreheatConfigFile>,
    state: Mutex<HashMap<String, Value>>,
    in_flight: Mutex<HashSet<String>>,
    current_notice: Mutex<Option<PreheatNotice>>,
    serial_lock: tokio::sync::Mutex<()>,
    on_status_change: StatusCallback,
    on_quota_refreshed: QuotaRefreshedCallback,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn local_date_str() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

fn format_hhmm_ms(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|d| d.format("%H:%M").to_string())
        .unwrap_or_else(|| "00:00".to_string())
}

pub fn parse_time_to_minutes(hhmm: &str) -> Option<i32> {
    let s = hhmm.trim();
    let (h_str, m_str) = s.split_once(':')?;
    if h_str.len() != 2 || m_str.len() != 2 {
        return None;
    }
    let h: i32 = h_str.parse().ok()?;
    let m: i32 = m_str.parse().ok()?;
    if (0..=23).contains(&h) && (0..=59).contains(&m) {
        Some(h * 60 + m)
    } else {
        None
    }
}

fn now_minutes() -> i32 {
    let now = Local::now();
    (now.format("%H").to_string().parse::<i32>().unwrap_or(0)) * 60
        + now.format("%M").to_string().parse::<i32>().unwrap_or(0)
}

fn find_five_hour_window(windows: Option<&Vec<Value>>) -> Option<Value> {
    let list = windows?;
    if let Some(w) = list
        .iter()
        .find(|w| w.get("windowMs").and_then(|v| v.as_i64()) == Some(FIVE_HOURS_MS))
    {
        return Some(w.clone());
    }
    list.iter()
        .find(|w| {
            let lbl = w
                .get("label")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            lbl.contains("5h") || lbl.contains("5 h") || lbl.contains("5小时")
        })
        .cloned()
}

fn is_deterministic_error(msg: &str) -> bool {
    let s = msg.to_ascii_lowercase();
    s.contains("enoent")
        || msg.contains("未找到")
        || s.contains("not found")
        || s.contains("not logged in")
        || msg.contains("未登录")
        || s.contains("please run /login")
        || s.contains("please login")
        || s.contains("unauthorized")
        || s.contains("401")
        || s.contains("403")
        || s.contains("invalid_api_key")
        || s.contains("invalid api key")
        || s.contains("authentication")
        || s.contains("token expired")
        || s.contains("auth")
}

fn summarize_error_short(code: Option<i32>, raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if raw == "ENOENT" || lower.contains("enoent") {
        return "CLI 未安装".to_string();
    }
    if lower.contains("not logged in")
        || lower.contains("please run /login")
        || lower.contains("unauthorized")
        || lower.contains("401")
    {
        return "未登录或认证失效".to_string();
    }
    if lower.contains("403") {
        return "认证被拒绝 (403)".to_string();
    }
    if code == Some(-2) || lower.contains("timeout") || lower.contains("timed out") {
        return "执行超时".to_string();
    }
    if lower.contains("429") || lower.contains("rate limit") {
        return "触发限流 (429)".to_string();
    }
    let first = raw.trim().lines().next().unwrap_or("未知错误").trim();
    if first.chars().count() > 48 {
        let s: String = first.chars().take(48).collect();
        format!("{s}…")
    } else {
        first.to_string()
    }
}

fn resolve_win32_exe(bin: &str) -> (String, bool) {
    let p = PathBuf::from(bin);
    if p.is_absolute() && p.exists() {
        let lower = bin.to_ascii_lowercase();
        return (
            bin.to_string(),
            lower.ends_with(".cmd") || lower.ends_with(".bat"),
        );
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for ext in [".exe", ".cmd", ".bat"] {
                let cand = dir.join(format!("{bin}{ext}"));
                if cand.is_file() {
                    return (cand.to_string_lossy().to_string(), ext != ".exe");
                }
            }
        }
    }
    (bin.to_string(), false)
}

impl PreheatManager {
    pub fn new(
        live: Arc<LiveState>,
        sources: Arc<SourcesState>,
        on_status_change: StatusCallback,
        on_quota_refreshed: QuotaRefreshedCallback,
    ) -> Self {
        let dir = user_data_dir();
        let config_path = dir.join("preheat.json");
        let state_path = dir.join("preheat-state.json");
        let log_path = dir.join("preheat.log");
        let preheat_cwd = dir.join("preheat-cwd");

        let config: PreheatConfigFile = std::fs::read_to_string(&config_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let state: HashMap<String, Value> = std::fs::read_to_string(&state_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        Self {
            live,
            sources,
            config_path,
            state_path,
            log_path,
            preheat_cwd,
            config: Mutex::new(config),
            state: Mutex::new(state),
            in_flight: Mutex::new(HashSet::new()),
            current_notice: Mutex::new(None),
            serial_lock: tokio::sync::Mutex::new(()),
            on_status_change,
            on_quota_refreshed,
        }
    }

    fn ensure_dirs(&self) {
        if let Some(p) = self.config_path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        let _ = std::fs::create_dir_all(&self.preheat_cwd);
    }

    fn append_log(&self, line: &str) {
        self.ensure_dirs();
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_path)
        {
            let stamp = chrono::Utc::now().to_rfc3339();
            let _ = writeln!(f, "{stamp} {line}");
        }
    }

    fn save_config(&self, cfg: &PreheatConfigFile) -> Result<(), String> {
        cc_pet_core::save_json_atomic(&self.config_path, cfg)
            .map_err(|e| format!("保存预热设置失败: {e}"))
    }

    pub fn delete_provider(&self, id: &str, app_type: &str) -> Result<(), String> {
        let key = format!("{}::{}", app_type.trim(), id.trim());
        let mut cfg = self.config.lock().unwrap();
        let mut next = cfg.clone();
        let mut changed = next.targets.remove(&key).is_some();
        if let Some(list) = &mut next.cached_targets {
            let old_len = list.len();
            list.retain(|t| t.key != key);
            changed |= old_len != list.len();
        }
        // Revoke the schedule before removing its database row, including on restart.
        if changed {
            self.save_config(&next)?;
        }
        if let Err(err) = cc_pet_sources::delete_provider(id, app_type) {
            if changed {
                if let Err(restore) = self.save_config(&cfg) {
                    *cfg = next;
                    return Err(format!("{err}，恢复预热配置失败: {restore}"));
                }
            }
            return Err(err);
        }
        *cfg = next;
        drop(cfg);
        if self.state.lock().unwrap().remove(&key).is_some() {
            self.save_state();
        }
        Ok(())
    }

    fn provider_exists(target: &PreheatTarget) -> bool {
        if matches!((target.app_type.as_str(), target.provider_id.as_str()),
            ("codex", "_codex_session") | ("claude", "_session" | "_claude_session") | ("agy", "_agy_session"))
        {
            return true;
        }
        open_read_only_db(&provider_db_path()).and_then(|db| {
            db.query_row(
                "SELECT 1 FROM providers WHERE id=?1 AND app_type=?2",
                [&target.provider_id, &target.app_type],
                |_| Ok(()),
            )
        }).is_ok()
    }

    fn can_run(&self, target: &PreheatTarget, manual: bool) -> bool {
        if !Self::provider_exists(target) {
            return false;
        }
        if manual {
            return true;
        }
        let cfg = self.get_target_config(&target.key);
        let minutes = now_minutes();
        cfg.enabled && cfg.days.contains(&Local::now().weekday().num_days_from_sunday())
            && parse_time_to_minutes(&cfg.time).is_some_and(|m| m <= minutes)
            && parse_time_to_minutes(&cfg.cutoff_time).is_some_and(|m| minutes < m)
    }

    fn save_state(&self) {
        self.ensure_dirs();
        let st = self.state.lock().unwrap();
        if let Ok(s) = serde_json::to_string_pretty(&*st) {
            let _ = std::fs::write(&self.state_path, s);
        }
    }

    fn get_target_config(&self, key: &str) -> TargetConfig {
        let cfg = self.config.lock().unwrap();
        let Some(raw) = cfg.targets.get(key) else {
            return TargetConfig::default();
        };
        let enabled = raw.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false);
        let time = raw
            .get("time")
            .and_then(|v| v.as_str())
            .filter(|s| parse_time_to_minutes(s).is_some())
            .unwrap_or("06:00")
            .to_string();
        let cutoff_time = raw
            .get("cutoffTime")
            .and_then(|v| v.as_str())
            .filter(|s| parse_time_to_minutes(s).is_some())
            .unwrap_or("10:00")
            .to_string();
        let days = raw
            .get("days")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_u64().map(|n| n as u32))
                    .filter(|&d| d <= 6)
                    .collect()
            })
            .unwrap_or_else(|| vec![1, 2, 3, 4, 5]);
        TargetConfig {
            enabled,
            time,
            cutoff_time,
            days,
        }
    }

    fn emit_status(&self, key: &str) {
        let st = self.state.lock().unwrap();
        let payload = json!({
            "key": key,
            "state": st.get(key).cloned().unwrap_or(Value::Null),
            "allStates": *st,
        });
        drop(st);
        (self.on_status_change)(payload);
    }

    fn set_notice(&self, text: String) {
        let mut n = self.current_notice.lock().unwrap();
        *n = Some(PreheatNotice {
            id: format!("{}-rs", now_ms()),
            text,
            until: now_ms() + NOTICE_TTL_MS,
        });
    }

    pub fn get_active_notice(&self) -> Option<PreheatNotice> {
        let mut n = self.current_notice.lock().unwrap();
        if let Some(ref cur) = *n {
            if now_ms() > cur.until {
                *n = None;
                return None;
            }
            return Some(cur.clone());
        }
        None
    }

    async fn collect_all_candidates(&self) -> Vec<PreheatTarget> {
        #[derive(Clone)]
        struct Cand {
            key: String,
            app_type: String,
            provider_id: String,
            name: String,
            kind: String,
            dedupe_sig: Option<String>,
        }

        let mut cands = Vec::new();
        let mut seen = HashSet::new();
        let db_path = provider_db_path();
        if db_path.exists() {
            if let Ok(conn) = open_read_only_db(&db_path) {
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT id, app_type, name, category, settings_config
                     FROM providers
                     ORDER BY is_current DESC, sort_index ASC, name ASC",
                ) {
                    if let Ok(rows) = stmt.query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, Option<String>>(3)?,
                            r.get::<_, Option<String>>(4)?,
                        ))
                    }) {
                        for (id, app_type, name, category, settings_config) in rows.flatten() {
                            let Some(kind) = detect_live_quota_kind(
                                &id,
                                &app_type,
                                &name,
                                category.as_deref(),
                                settings_config.as_deref(),
                            ) else {
                                continue;
                            };
                            let key = format!("{app_type}::{id}");
                            seen.insert(key.clone());
                            let dedupe_sig = if kind == "zhipu" {
                                let (bu, ak) = extract_provider_api_info(settings_config.as_deref());
                                Some(format!("zhipu::{bu}::{ak}"))
                            } else {
                                None
                            };
                            let disp_name = if app_type == "agy" && kind == "gemini_oauth" {
                                "Antigravity".to_string()
                            } else if name.is_empty() {
                                id.clone()
                            } else {
                                name
                            };
                            cands.push(Cand {
                                key,
                                app_type,
                                provider_id: id,
                                name: disp_name,
                                kind,
                                dedupe_sig,
                            });
                        }
                    }
                }
            }
        }

        if let Ok(dash) = read_dashboard_data(&self.sources, None, "today", None) {
            for sub in dash.subscriptions {
                let Some(kind) = sub.live_quota_kind else {
                    continue;
                };
                if seen.insert(sub.key.clone()) {
                    cands.push(Cand {
                        key: sub.key,
                        app_type: sub.app_type,
                        provider_id: sub.id,
                        name: sub.name,
                        kind,
                        dedupe_sig: None,
                    });
                }
            }
        }

        cands.sort_by(|a, b| {
            let a_pri = if a.app_type == "claude" { 0 } else if a.app_type == "claude-desktop" { 2 } else { 1 };
            let b_pri = if b.app_type == "claude" { 0 } else if b.app_type == "claude-desktop" { 2 } else { 1 };
            a_pri.cmp(&b_pri)
        });

        let mut deduped = Vec::new();
        let mut has_claude_oauth = false;
        let mut seen_zhipu = HashSet::new();

        for c in cands {
            if c.kind == "claude_oauth" {
                if has_claude_oauth {
                    continue;
                }
                has_claude_oauth = true;
            }
            if let Some(sig) = c.dedupe_sig {
                if !seen_zhipu.insert(sig) {
                    continue;
                }
            }
            deduped.push(PreheatTarget {
                key: c.key,
                app_type: c.app_type,
                provider_id: c.provider_id,
                name: c.name,
                live_quota_kind: c.kind,
            });
        }
        deduped
    }

    pub async fn detect_targets(&self, force: bool) -> Vec<PreheatTarget> {
        if !force {
            let cfg = self.config.lock().unwrap();
            if let Some(ref cached) = cfg.cached_targets {
                return cached.iter().filter(|t| Self::provider_exists(t)).cloned().collect();
            }
        }

        let candidates = self.collect_all_candidates().await;
        let mut detected = Vec::new();
        for c in candidates {
            let res = fetch_live_usage_for_provider(
                &self.live,
                &self.sources,
                &c.provider_id,
                &c.app_type,
                None,
            )
            .await;
            if res.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                let wins = res
                    .get("usage")
                    .and_then(|u| u.get("windows"))
                    .and_then(|w| w.as_array());
                if find_five_hour_window(wins).is_some() {
                    detected.push(c);
                }
            }
        }

        {
            let mut cfg = self.config.lock().unwrap();
            detected.retain(Self::provider_exists);
            let mut next = cfg.clone();
            next.cached_targets = Some(detected.clone());
            next.cached_at = Some(now_ms());
            if let Err(e) = self.save_config(&next) {
                self.append_log(&e);
            } else {
                *cfg = next;
            }
        }
        detected
    }

    pub async fn get_full_payload(&self, force_detect: bool) -> Value {
        let targets = self.detect_targets(force_detect).await;
        let cached_at = self.config.lock().unwrap().cached_at;
        let st_map = self.state.lock().unwrap().clone();
        let items: Vec<Value> = targets
            .into_iter()
            .map(|t| {
                let cfg = self.get_target_config(&t.key);
                let st = st_map.get(&t.key).cloned().unwrap_or(Value::Null);
                json!({
                    "key": t.key,
                    "appType": t.app_type,
                    "providerId": t.provider_id,
                    "name": t.name,
                    "liveQuotaKind": t.live_quota_kind,
                    "config": cfg,
                    "state": st,
                })
            })
            .collect();
        json!({
            "ok": true,
            "targets": items,
            "cachedAt": cached_at,
        })
    }

    pub fn update_target_config(&self, key: Option<&str>, patch: &Value) -> Value {
        let Some(key) = key.filter(|s| !s.is_empty()) else {
            return json!({ "ok": false, "error": "缺少订阅标识" });
        };
        let prev = self.get_target_config(key);
        let enabled = patch
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(prev.enabled);
        let time = patch
            .get("time")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .unwrap_or(prev.time);
        let cutoff_time = patch
            .get("cutoffTime")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .unwrap_or(prev.cutoff_time);
        let days = patch
            .get("days")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_u64().map(|n| n as u32))
                    .filter(|&d| d <= 6)
                    .collect()
            })
            .unwrap_or(prev.days);

        let Some(start_mins) = parse_time_to_minutes(&time) else {
            return json!({ "ok": false, "error": "预热时间格式无效（需 HH:mm）" });
        };
        let Some(cutoff_mins) = parse_time_to_minutes(&cutoff_time) else {
            return json!({ "ok": false, "error": "截止时间格式无效（需 HH:mm）" });
        };
        if cutoff_mins <= start_mins {
            return json!({ "ok": false, "error": "补发截止时间必须晚于预热时间" });
        }

        let next = TargetConfig {
            enabled,
            time,
            cutoff_time,
            days,
        };
        {
            let mut cfg = self.config.lock().unwrap();
            let mut updated = cfg.clone();
            updated.targets.insert(key.to_string(), serde_json::to_value(&next).unwrap());
            if let Err(error) = self.save_config(&updated) {
                return json!({ "ok": false, "error": error });
            }
            *cfg = updated;
        }

        let today = local_date_str();
        let should_clear = {
            let st = self.state.lock().unwrap();
            st.get(key).is_some_and(|v| {
                v.get("lastRunDate").and_then(|x| x.as_str()) == Some(&today)
                    && v.get("lastResult").and_then(|x| x.as_str()) == Some("missed")
                    && now_minutes() < cutoff_mins
            })
        };
        if should_clear {
            {
                let mut st = self.state.lock().unwrap();
                st.remove(key);
            }
            self.save_state();
            self.emit_status(key);
        }

        json!({ "ok": true, "key": key, "config": next })
    }

    async fn run_cli(
        &self,
        bin: &str,
        args: &[&str],
        envs: Option<&[(String, String)]>,
        rem: &[&str],
    ) -> Result<String, (Option<i32>, String)> {
        let (cmd, is_script) = resolve_win32_exe(bin);
        if is_script {
            let mut full_args = vec!["/d", "/c", cmd.as_str()];
            full_args.extend_from_slice(args);
            run_hidden_command(
                "cmd.exe",
                &full_args,
                CLI_TIMEOUT_MS,
                envs,
                rem,
                Some(&self.preheat_cwd),
            )
            .await
        } else {
            run_hidden_command(
                &cmd,
                args,
                CLI_TIMEOUT_MS,
                envs,
                rem,
                Some(&self.preheat_cwd),
            )
            .await
        }
    }

    async fn execute_cli(&self, target: &PreheatTarget) -> Result<(), (Option<i32>, String)> {
        self.ensure_dirs();

        match target.live_quota_kind.as_str() {
            "claude_oauth" => {
                let rem = [
                    "ANTHROPIC_BASE_URL",
                    "ANTHROPIC_AUTH_TOKEN",
                    "ANTHROPIC_API_KEY",
                    "ANTHROPIC_MODEL",
                    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL",
                    "ANTHROPIC_DEFAULT_OPUS_MODEL",
                    "ANTHROPIC_SMALL_FAST_MODEL",
                    "CLAUDE_CODE_USE_BEDROCK",
                    "CLAUDE_CODE_USE_VERTEX",
                    "CLAUDE_CODE_USE_FOUNDRY",
                ];
                let out = self.run_cli("claude", &CLAUDE_PREHEAT_ARGS, None, &rem).await?;
                if out.trim().is_empty() {
                    return Err((None, "Claude CLI 返回空输出".to_string()));
                }
                Ok(())
            }
            "zhipu" => {
                let mut envs = Vec::new();
                let mut model = "haiku".to_string();
                let db_path = provider_db_path();
                if let Ok(conn) = open_read_only_db(&db_path) {
                    if let Ok(sc) = conn.query_row(
                        "SELECT settings_config FROM providers WHERE id = ?1 AND app_type = ?2",
                        rusqlite::params![target.provider_id, target.app_type],
                        |r| r.get::<_, Option<String>>(0),
                    ) {
                        let parsed = safe_parse_json(sc.as_deref());
                        if let Some(obj) = parsed.get("env").and_then(|v| v.as_object()) {
                            for (k, v) in obj {
                                if let Some(sv) = v.as_str() {
                                    envs.push((k.clone(), sv.to_string()));
                                }
                            }
                            if let Some(m) = obj
                                .get("ANTHROPIC_DEFAULT_HAIKU_MODEL")
                                .or_else(|| obj.get("ANTHROPIC_SMALL_FAST_MODEL"))
                                .or_else(|| obj.get("ANTHROPIC_MODEL"))
                                .and_then(|v| v.as_str())
                            {
                                model = m.to_string();
                            }
                        }
                    }
                }
                let out = self.run_cli(
                    "claude",
                    &["-p", "hi", "--model", &model, "--setting-sources", "local"],
                    Some(&envs),
                    &[],
                )
                .await?;
                if out.trim().is_empty() {
                    return Err((None, "Claude CLI (智谱) 返回空输出".to_string()));
                }
                Ok(())
            }
            "codex_oauth" => {
                let rem = ["OPENAI_BASE_URL", "OPENAI_API_KEY", "OPENAI_ORG_ID"];
                let out = self.run_cli(
                    "codex",
                    &[
                        "exec",
                        "hi",
                        "--skip-git-repo-check",
                        "--ignore-user-config",
                        "-s",
                        "read-only",
                        "-c",
                        "model_reasoning_effort=\"low\"",
                    ],
                    None,
                    &rem,
                )
                .await?;
                if out.trim().is_empty() {
                    return Err((None, "Codex CLI 返回空输出".to_string()));
                }
                Ok(())
            }
            "gemini_oauth" => {
                let cands = get_agy_executable_candidates();
                let env = cc_pet_sources::providers::agy_environment().map_err(|e| (None, e))?;
                let remove: &[&str] = if env.is_empty() { &[] } else { &["GOOGLE_GEMINI_BASE_URL"] };
                let mut last_err = (None, "未找到 agy CLI".to_string());
                for c in cands {
                    let mut res = self
                        .run_cli(&c, &["-p", "hi", "--model", AGY_PREHEAT_MODEL], Some(&env), remove)
                        .await;
                    // Model ids rotate between agy releases; fall back to the default model.
                    if matches!(&res, Err((_, msg)) if msg.contains("invalid model selection")) {
                        self.append_log(&format!("agy rejected {AGY_PREHEAT_MODEL}, retrying with default model"));
                        res = self.run_cli(&c, &["-p", "hi"], Some(&env), remove).await;
                    }
                    match res {
                        Ok(out) => {
                            if out.trim().is_empty() {
                                return Err((None, "Antigravity CLI 返回空输出".to_string()));
                            }
                            return Ok(());
                        }
                        Err((_, msg)) if msg == "ENOENT" => {
                            last_err = (None, "ENOENT".to_string());
                            continue;
                        }
                        Err(e) => return Err(e),
                    }
                }
                Err(last_err)
            }
            other => Err((None, format!("不支持的预热类型: {other}"))),
        }
    }

    async fn run_preheat_internal(&self, target: &PreheatTarget, manual: bool) -> Value {
        let key = &target.key;
        if !self.can_run(target, manual) {
            return json!({ "ok": false, "error": "预热目标或计划已失效" });
        }
        let today = local_date_str();
        let now_hhmm = format_hhmm_ms(now_ms());
        let prev_attempts = {
            let st = self.state.lock().unwrap();
            st.get(key)
                .filter(|v| v.get("lastRunDate").and_then(|x| x.as_str()) == Some(&today))
                .and_then(|v| v.get("attempts").and_then(|x| x.as_i64()))
                .unwrap_or(0)
        };

        let usage_res = fetch_live_usage_for_provider(
            &self.live,
            &self.sources,
            &target.provider_id,
            &target.app_type,
            None,
        )
        .await;
        if usage_res.get("ok").and_then(|v| v.as_bool()) == Some(true) {
            let wins = usage_res
                .get("usage")
                .and_then(|u| u.get("windows"))
                .and_then(|w| w.as_array());
            if let Some(win5h) = find_five_hour_window(wins) {
                let resets_at = win5h.get("resetsAt").and_then(|v| v.as_i64()).unwrap_or(0);
                if resets_at > now_ms() {
                    let reset_hhmm = format_hhmm_ms(resets_at);
                    let skip_reason = format!("窗口已在计时（{reset_hhmm} 重置）");
                    let next_st = json!({
                        "lastRunDate": today,
                        "lastResult": "skipped",
                        "lastRunAt": now_ms(),
                        "resetsAt": resets_at,
                        "resetEstimated": false,
                        "lastError": Value::Null,
                        "skipReason": skip_reason,
                        "attempts": prev_attempts,
                        "nextRetryAt": Value::Null,
                        "statusText": format!("跳过：{skip_reason}"),
                    });
                    {
                        let mut st = self.state.lock().unwrap();
                        st.insert(key.clone(), next_st.clone());
                    }
                    self.save_state();
                    self.append_log(&format!("[{key}] skipped ({}): {skip_reason}", if manual { "manual" } else { "auto" }));
                    self.emit_status(key);
                    return json!({ "ok": true, "skipped": true, "reason": skip_reason, "state": next_st });
                }
            }
        }

        // The quota check can take seconds. Revalidate queued work before starting a CLI.
        if !self.can_run(target, manual) {
            return json!({ "ok": false, "error": "预热目标或计划已失效" });
        }
        let attempt_num = prev_attempts + 1;
        {
            let mut st = self.state.lock().unwrap();
            st.insert(
                key.clone(),
                json!({
                    "lastRunDate": today,
                    "lastResult": "running",
                    "lastRunAt": now_ms(),
                    "attempts": attempt_num,
                    "statusText": format!("正在预热 {}…", target.name),
                }),
            );
        }
        self.emit_status(key);

        match self.execute_cli(target).await {
            Ok(()) => {
                tokio::time::sleep(Duration::from_millis(POST_SEND_QUOTA_DELAY_MS)).await;
                let mut resets_at = now_ms() + FIVE_HOURS_MS;
                let mut reset_estimated = true;
                let after_res = fetch_live_usage_for_provider(
                    &self.live,
                    &self.sources,
                    &target.provider_id,
                    &target.app_type,
                    None,
                )
                .await;
                if after_res.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                    let wins = after_res
                        .get("usage")
                        .and_then(|u| u.get("windows"))
                        .and_then(|w| w.as_array());
                    if let Some(w5) = find_five_hour_window(wins) {
                        if let Some(ra) = w5.get("resetsAt").and_then(|v| v.as_i64()) {
                            if ra > now_ms() {
                                resets_at = ra;
                                reset_estimated = false;
                            }
                        }
                    }
                }
                let reset_hhmm = format_hhmm_ms(resets_at);
                let reset_label = if reset_estimated {
                    format!("约 {reset_hhmm} 重置")
                } else {
                    format!("{reset_hhmm} 重置")
                };
                let next_st = json!({
                    "lastRunDate": today,
                    "lastResult": "success",
                    "lastRunAt": now_ms(),
                    "resetsAt": resets_at,
                    "resetEstimated": reset_estimated,
                    "lastError": Value::Null,
                    "skipReason": Value::Null,
                    "attempts": attempt_num,
                    "nextRetryAt": Value::Null,
                    "statusText": format!("上次预热：今天 {now_hhmm} 成功，{reset_label}"),
                });
                {
                    let mut st = self.state.lock().unwrap();
                    st.insert(key.clone(), next_st.clone());
                }
                self.save_state();
                self.append_log(&format!("[{key}] success ({}): {reset_label}", if manual { "manual" } else { "auto" }));
                self.emit_status(key);
                self.set_notice(format!("☀️ 已预热 {}，{reset_label}", target.name));
                (self.on_quota_refreshed)(key);
                json!({ "ok": true, "skipped": false, "state": next_st })
            }
            Err((code, raw_err)) => {
                let short_err = summarize_error_short(code, &raw_err);
                let det = is_deterministic_error(&raw_err);
                let cfg = self.get_target_config(key);
                let cutoff_mins = parse_time_to_minutes(&cfg.cutoff_time);
                let can_retry = !manual
                    && !det
                    && attempt_num < MAX_RETRY_ATTEMPTS
                    && cutoff_mins.is_some_and(|cm| now_minutes() < cm);
                let next_retry_at = if can_retry {
                    Some(now_ms() + RETRY_INTERVAL_MS)
                } else {
                    None
                };
                let next_st = json!({
                    "lastRunDate": today,
                    "lastResult": "failed",
                    "lastRunAt": now_ms(),
                    "resetsAt": Value::Null,
                    "resetEstimated": false,
                    "lastError": short_err,
                    "skipReason": Value::Null,
                    "attempts": attempt_num,
                    "nextRetryAt": next_retry_at,
                    "statusText": format!("上次预热失败：{short_err}{}", if can_retry { "（10 分钟后重试）" } else { "" }),
                });
                {
                    let mut st = self.state.lock().unwrap();
                    st.insert(key.clone(), next_st.clone());
                }
                self.save_state();
                self.append_log(&format!("[{key}] failed ({}, attempt {attempt_num}): {short_err}", if manual { "manual" } else { "auto" }));
                self.emit_status(key);
                self.set_notice(format!("⚠️ {} 预热失败：{short_err}", target.name));
                json!({ "ok": false, "error": short_err, "state": next_st })
            }
        }
    }

    pub async fn preheat_now(&self, key: Option<&str>) -> Value {
        let Some(key) = key.filter(|s| !s.is_empty()) else {
            return json!({ "ok": false, "error": "未找到该订阅目标，请先点击「重新检测」" });
        };
        let targets = self.detect_targets(false).await;
        let Some(target) = targets.into_iter().find(|t| t.key == key) else {
            return json!({ "ok": false, "error": "未找到该订阅目标，请先点击「重新检测」" });
        };
        {
            let mut inf = self.in_flight.lock().unwrap();
            if !inf.insert(key.to_string()) {
                return json!({ "ok": false, "error": "该订阅正在预热中，请稍候" });
            }
        }
        let _guard = self.serial_lock.lock().await;
        let res = self.run_preheat_internal(&target, true).await;
        self.in_flight.lock().unwrap().remove(key);
        res
    }

    pub async fn check_schedule_tick(self: &Arc<Self>) {
        let now = Local::now();
        let today = now.format("%Y-%m-%d").to_string();
        let dow = now.weekday().num_days_from_sunday();
        let now_mins = now_minutes();
        let targets = self.detect_targets(false).await;

        for target in targets {
            let key = target.key.clone();
            if self.in_flight.lock().unwrap().contains(&key) {
                continue;
            }
            let cfg = self.get_target_config(&key);
            if !cfg.enabled || !cfg.days.contains(&dow) {
                continue;
            }
            let Some(start_mins) = parse_time_to_minutes(&cfg.time) else { continue };
            let Some(cutoff_mins) = parse_time_to_minutes(&cfg.cutoff_time) else { continue };
            if now_mins < start_mins {
                continue;
            }
            let st_opt = self.state.lock().unwrap().get(&key).cloned();
            let ran_today = st_opt
                .as_ref()
                .is_some_and(|v| v.get("lastRunDate").and_then(|x| x.as_str()) == Some(&today));
            if ran_today {
                let res = st_opt
                    .as_ref()
                    .and_then(|v| v.get("lastResult").and_then(|x| x.as_str()))
                    .unwrap_or("");
                if matches!(res, "success" | "skipped" | "missed") {
                    continue;
                }
                if res == "failed" {
                    let nra = st_opt
                        .as_ref()
                        .and_then(|v| v.get("nextRetryAt").and_then(|x| x.as_i64()))
                        .unwrap_or(0);
                    let att = st_opt
                        .as_ref()
                        .and_then(|v| v.get("attempts").and_then(|x| x.as_i64()))
                        .unwrap_or(0);
                    if nra == 0 || now_ms() < nra || att >= MAX_RETRY_ATTEMPTS {
                        continue;
                    }
                }
            }

            if now_mins >= cutoff_mins {
                let attempts = st_opt
                    .as_ref()
                    .and_then(|v| v.get("attempts").and_then(|x| x.as_i64()))
                    .unwrap_or(0);
                {
                    let mut st = self.state.lock().unwrap();
                    st.insert(
                        key.clone(),
                        json!({
                            "lastRunDate": today,
                            "lastResult": "missed",
                            "lastRunAt": now_ms(),
                            "resetsAt": Value::Null,
                            "resetEstimated": false,
                            "lastError": Value::Null,
                            "skipReason": Value::Null,
                            "attempts": attempts,
                            "nextRetryAt": Value::Null,
                            "statusText": format!("今天已错过预热窗口（已过截止时间 {}）", cfg.cutoff_time),
                        }),
                    );
                }
                self.save_state();
                self.append_log(&format!("[{key}] missed (past cutoff {})", cfg.cutoff_time));
                self.emit_status(&key);
                continue;
            }

            let mgr = Arc::clone(self);
            tokio::spawn(async move {
                {
                    let mut inf = mgr.in_flight.lock().unwrap();
                    if !inf.insert(target.key.clone()) {
                        return;
                    }
                }
                let _guard = mgr.serial_lock.lock().await;
                let _ = mgr.run_preheat_internal(&target, false).await;
                tokio::time::sleep(Duration::from_secs(2)).await;
                mgr.in_flight.lock().unwrap().remove(&target.key);
            });
        }
    }

    pub fn start(self: &Arc<Self>) {
        let mgr = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            mgr.check_schedule_tick().await;
            let mut last_tick = now_ms();
            let mut interval = tokio::time::interval(Duration::from_millis(TICK_INTERVAL_MS));
            loop {
                interval.tick().await;
                let n = now_ms();
                let elapsed = n - last_tick;
                last_tick = n;
                if elapsed > SLEEP_WAKE_THRESHOLD_MS {
                    mgr.append_log(&format!("system wake detected (gap {}s)", elapsed / 1000));
                }
                mgr.check_schedule_tick().await;
            }
        });
    }
}
