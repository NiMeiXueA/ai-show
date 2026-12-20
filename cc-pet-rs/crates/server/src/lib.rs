use axum::{
    body::Bytes,
    extract::{Query, Request, State},
    http::{header, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::{get, post},
    Json, Router,
};
use base64::Engine;
use cc_pet_cleaner::{CleanerManager, DeleteSelection};
use cc_pet_core::{compute_window_pace, format_reset_brief, js_round, WindowInput};
use cc_pet_live::{
    check_all_logins, fetch_live_usage_for_provider, sync_agy_quota_via_cli, LiveState,
    PreheatManager,
};
use cc_pet_sources::{
    add_provider, codex_home_dir, read_dashboard_data, switch_provider,
    user_data_dir, AddProviderInput, SourcesState,
};
use futures_util::stream::Stream;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use tokio_stream::StreamExt;

pub mod approval;
pub mod pet_state;

pub const PANEL_WIDTH: i32 = 880;
pub const PANEL_HEIGHT: i32 = 580;
const LIVE_CACHE_OK_TTL_MS: i64 = 2 * 60 * 1000;
const LIVE_CACHE_FAIL_TTL_MS: i64 = 5 * 60 * 1000;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(rename = "workHeight", default)]
    pub work_height: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct CachedLiveEntry {
    pub ts: i64,
    pub live: Value,
}

#[derive(Debug, Clone)]
pub struct CachedLoginCheck {
    pub checked_at: i64,
    pub deep: bool,
    pub result: Value,
}

pub trait PlatformHooks: Send + Sync {
    fn send_host_cmd(&self, cmd: Value);
    fn start_wpf_pet(&self);
    fn ensure_wpf_pet_running(&self);
    fn get_open_at_login(&self) -> bool;
    fn set_open_at_login(&self, enabled: bool) -> Result<(), String>;
    fn pick_pet_image_native(&self) -> Value;
    fn quit_app(&self);
    fn get_active_sessions(&self) -> Vec<Value>;
    fn get_live_conversations(&self) -> Vec<Value>;
}

pub struct ServerState {
    pub port: u16,
    pub repo_root: PathBuf,
    pub sources: Arc<SourcesState>,
    pub live: Arc<LiveState>,
    pub preheat: Arc<PreheatManager>,
    pub cleaner: Arc<CleanerManager>,
    pub hooks: Arc<dyn PlatformHooks>,
    pub sse_tx: broadcast::Sender<(String, String)>,
    pub shutdown_tx: tokio::sync::watch::Sender<bool>,
    pub current_range: Mutex<String>,
    pub cached_pet_live_quota: Mutex<HashMap<String, CachedLiveEntry>>,
    pub in_flight_pet_live: Mutex<HashSet<String>>,
    pub last_pet_rect: Mutex<Option<Rect>>,
    pub monitors: Mutex<Vec<Rect>>,
    pub panel_visible: Mutex<bool>,
    pub pet_config_version: Mutex<i64>,
    pub pet_hidden: Mutex<bool>,
    pub active_toggle_hotkey: Mutex<String>,
    pub toggle_hotkey_registered: Mutex<bool>,
    pub last_foreground_harness: Mutex<Option<String>>,
    pub manual_selected_app: Mutex<Option<String>>,
    pub last_login_check: Mutex<Option<CachedLoginCheck>>,
    pub quick_login_lock: tokio::sync::Mutex<()>,
    pub deep_login_lock: tokio::sync::Mutex<()>,
    pub pet_runtime: Mutex<pet_state::PetRuntimeState>,
    pub pet_behavior: Mutex<pet_state::PetBehaviorConfig>,
    pub approval: Arc<approval::ApprovalManager>,
}

impl ServerState {
    pub fn emit_sse(&self, event: &str, payload: Value) {
        let data = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
        let _ = self.sse_tx.send((event.to_string(), data));
    }

    pub fn get_display_work_area(&self, pet_rect: Option<Rect>) -> Rect {
        let monitors = self.monitors.lock().unwrap();
        if !monitors.is_empty() {
            let mut m = monitors[0];
            if let Some(pr) = pet_rect {
                let cx = pr.x + pr.width / 2.0;
                let cy = pr.y + pr.height / 2.0;
                if let Some(hit) = monitors.iter().find(|item| {
                    cx >= item.x
                        && cx <= item.x + item.width
                        && cy >= item.y
                        && cy <= item.y + item.height
                }) {
                    m = *hit;
                }
            }
            let wh = m
                .work_height
                .filter(|&h| h.is_finite() && h > 0.0)
                .unwrap_or_else(|| (m.height - 48.0).max(200.0));
            return Rect {
                x: m.x,
                y: m.y,
                width: m.width,
                height: wh,
                work_height: Some(wh),
            };
        }
        Rect {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1032.0,
            work_height: Some(1032.0),
        }
    }

    pub fn compute_panel_position(&self, pet_rect: Option<Rect>) -> (i32, i32) {
        let rect = pet_rect.or_else(|| *self.last_pet_rect.lock().unwrap());
        let wa = self.get_display_work_area(rect);
        let eff_w = (PANEL_WIDTH as f64).min((wa.width - 16.0).max(1.0));
        let eff_h = (PANEL_HEIGHT as f64).min((wa.height - 16.0).max(1.0));
        let min_x = wa.x + 8.0;
        let max_x = (wa.x + wa.width - eff_w - 8.0).max(min_x);
        let min_y = wa.y + 8.0;
        let max_y = (wa.y + wa.height - eff_h - 8.0).max(min_y);

        let Some(pr) = rect else {
            return (
                js_round((wa.x + wa.width - eff_w - 28.0).clamp(min_x, max_x)) as i32,
                js_round((wa.y + wa.height - eff_h - 28.0).clamp(min_y, max_y)) as i32,
            );
        };
        let mut target_x = pr.x - eff_w - 10.0;
        if target_x < min_x {
            target_x = pr.x + pr.width + 10.0;
        }
        target_x = target_x.clamp(min_x, max_x);
        let mut target_y = pr.y + pr.height - eff_h;
        target_y = target_y.clamp(min_y, max_y);
        (js_round(target_x) as i32, js_round(target_y) as i32)
    }

    pub fn show_panel(&self, pet_rect: Option<Rect>) {
        let (x, y) = self.compute_panel_position(pet_rect);
        *self.panel_visible.lock().unwrap() = true;
        self.hooks.send_host_cmd(json!({ "cmd": "show", "x": x, "y": y }));
        self.emit_sse("panel-shown", json!({}));
    }

    pub fn hide_panel(&self) {
        *self.panel_visible.lock().unwrap() = false;
        self.hooks.send_host_cmd(json!({ "cmd": "hide" }));
    }

    pub fn toggle_panel(&self, pet_rect: Option<Rect>) {
        let vis = *self.panel_visible.lock().unwrap();
        if vis {
            self.hide_panel();
        } else {
            self.show_panel(pet_rect);
        }
    }

    pub fn position_panel_near_pet(&self, pet_rect: Option<Rect>) {
        let (x, y) = self.compute_panel_position(pet_rect);
        self.hooks.send_host_cmd(json!({ "cmd": "move", "x": x, "y": y }));
    }

    pub fn refresh_tray_state(&self) {
        let hidden = *self.pet_hidden.lock().unwrap();
        let hotkey = self.active_toggle_hotkey.lock().unwrap().clone();
        let open_at_login = self.hooks.get_open_at_login();
        self.hooks.send_host_cmd(json!({
            "cmd": "tray-state",
            "petHidden": hidden,
            "hotkey": hotkey,
            "openAtLogin": open_at_login,
        }));
    }

    pub fn set_pet_hidden(&self, hidden: bool) {
        *self.pet_hidden.lock().unwrap() = hidden;
        if hidden {
            if *self.panel_visible.lock().unwrap() {
                self.hide_panel();
            }
        } else {
            self.hooks.ensure_wpf_pet_running();
        }
        self.refresh_tray_state();
    }

    pub fn broadcast_dashboard_data(&self, range_override: Option<&str>) -> Value {
        let range = {
            let mut r = self.current_range.lock().unwrap();
            if let Some(nr) = range_override.filter(|s| !s.is_empty()) {
                *r = nr.to_string();
            }
            r.clone()
        };
        let payload = match read_dashboard_data(&self.sources, None, &range, None) {
            Ok(d) => serde_json::to_value(d).unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
            Err(e) => json!({ "ok": false, "error": format!("读取用量数据失败: {e}") }),
        };
        self.emit_sse("dashboard-updated", payload.clone());
        payload
    }

    pub fn clear_agy_quota_cache(&self) {
        let mut cache = self.cached_pet_live_quota.lock().unwrap();
        cache.retain(|k, _| !k.starts_with("agy::") && k != "gemini::gemini-official");
    }
}

pub fn find_repo_root() -> PathBuf {
    if let Some(p) = std::env::var_os("CC_PET_ROOT").filter(|s| !s.is_empty()) {
        return PathBuf::from(p);
    }
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("src").join("renderer").join("panel.html").exists() {
            return cwd;
        }
    }
    if let Ok(mut exe) = std::env::current_exe() {
        for _ in 0..5 {
            if let Some(p) = exe.parent() {
                if p.join("src").join("renderer").join("panel.html").exists() {
                    return p.to_path_buf();
                }
                exe = p.to_path_buf();
            }
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn format_ms_short(ms: Option<i64>) -> String {
    let Some(v) = ms else {
        return "--".to_string();
    };
    if v >= 1000 {
        format!("{:.1}s", v as f64 / 1000.0)
    } else {
        format!("{v}ms")
    }
}

/// "4分12秒" / "1小时3分" / "12秒".
fn format_duration_cn(ms: i64) -> String {
    let secs = (ms.max(0)) / 1000;
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if h > 0 {
        format!("{h}小时{m}分")
    } else if m > 0 {
        format!("{m}分{s:02}秒")
    } else {
        format!("{s}秒")
    }
}

/// Timer text for a live conversation card: how long it has been thinking or waiting for the
/// person. Empty when the conversation is neither, or its phase start is unknown. An approximate
/// start (older than the log tail read) is shown as a lower bound in whole minutes.
fn format_phase_elapsed(conv: &Value, now: i64) -> String {
    let since = conv.get("phaseSince").and_then(|v| v.as_i64()).unwrap_or(0);
    if since <= 0 || since > now {
        return String::new();
    }
    let waiting = conv.get("isWaitingAnswer").and_then(|v| v.as_bool()).unwrap_or(false);
    let thinking = conv.get("isThinking").and_then(|v| v.as_bool()).unwrap_or(false);
    let verb = if waiting {
        "已等"
    } else if thinking {
        "已运行"
    } else {
        return String::new();
    };
    let ms = now - since;
    if conv.get("phaseSinceApprox").and_then(|v| v.as_bool()).unwrap_or(false) {
        let mins = ms / 60_000;
        if mins < 1 {
            return String::new();
        }
        let span = if mins >= 60 {
            format!("{}小时{}分", mins / 60, mins % 60)
        } else {
            format!("{mins}分钟")
        };
        return format!("{verb}超过 {span}");
    }
    format!("{verb} {}", format_duration_cn(ms))
}

/// Hover text for the quota card: today's totals across every tool CC Switch logged.
fn format_today_tooltip(s: &cc_pet_sources::DashboardSummary) -> String {
    if s.total_requests <= 0 {
        return "今日用量（全部工具）\n今天还没有请求".to_string();
    }
    let mut lines = vec![
        "今日用量（全部工具）".to_string(),
        format!("请求 {} 次 · {} tokens", s.total_requests, format_tokens_short(s.total_tokens)),
        format!("花费 ${:.2}", s.total_cost_usd),
    ];
    if s.avg_ttft_ms.is_some() {
        let mut ttft = format!("平均首字 {}", format_ms_short(s.avg_ttft_ms));
        if s.p95_ttft_ms.is_some() {
            ttft.push_str(&format!(" · P95 {}", format_ms_short(s.p95_ttft_ms)));
        }
        lines.push(ttft);
    }
    lines.join("\n")
}

fn format_tokens_short(n: i64) -> String {
    if n >= 1_000_000 {
        let m = if n == 1_048_576 { 1.0 } else { n as f64 / 1e6 };
        let rounded = js_round(m * 10.0) / 10.0;
        if (rounded - rounded.trunc()).abs() < 1e-9 {
            format!("{}M", rounded as i64)
        } else {
            format!("{rounded:.1}M")
        }
    } else if n >= 1_000 {
        format!("{}K", js_round(n as f64 / 1e3) as i64)
    } else {
        n.to_string()
    }
}

fn resolve_active_harness(lq_app: Option<&str>, conversations: &[Value], sessions: &[Value]) -> String {
    if let Some(c0) = conversations.first() {
        let thinking = c0.get("isThinking").and_then(|v| v.as_bool()).unwrap_or(false);
        let waiting = c0.get("isWaitingAnswer").and_then(|v| v.as_bool()).unwrap_or(false);
        if thinking || waiting {
            if let Some(id) = c0.get("appId").and_then(|v| v.as_str()) {
                return id.to_string();
            }
        }
    }
    if let Some(a) = lq_app.filter(|s| !s.is_empty()) {
        return a.to_string();
    }
    if let Some(id) = conversations
        .first()
        .and_then(|c| c.get("appId"))
        .and_then(|v| v.as_str())
    {
        return id.to_string();
    }
    if let Some(s) = sessions
        .iter()
        .find(|s| s.get("running").and_then(|v| v.as_bool()).unwrap_or(false))
    {
        if let Some(id) = s.get("id").and_then(|v| v.as_str()) {
            return id.to_string();
        }
    }
    "default".to_string()
}

fn is_live_cache_fresh(entry: Option<&CachedLiveEntry>) -> bool {
    let Some(e) = entry else {
        return false;
    };
    let ok = e.live.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    let ttl = if ok { LIVE_CACHE_OK_TTL_MS } else { LIVE_CACHE_FAIL_TTL_MS };
    now_ms() - e.ts < ttl
}

fn refresh_pet_live_quota_bg(state: Arc<ServerState>, provider_id: String, app_type: String) {
    let key = format!("{app_type}::{provider_id}");
    {
        let mut inf = state.in_flight_pet_live.lock().unwrap();
        if !inf.insert(key.clone()) {
            return;
        }
    }
    tokio::spawn(async move {
        let live = fetch_live_usage_for_provider(
            &state.live,
            &state.sources,
            &provider_id,
            &app_type,
            None,
        )
        .await;
        {
            let mut cache = state.cached_pet_live_quota.lock().unwrap();
            cache.insert(
                key.clone(),
                CachedLiveEntry {
                    ts: now_ms(),
                    live,
                },
            );
        }
        state.in_flight_pet_live.lock().unwrap().remove(&key);
    });
}

fn build_window_payload(
    win: &Value,
    prefix: &str,
    fallback_win_ms: i64,
    prefer_remaining: bool,
) -> Value {
    let used_opt = win.get("usedPercent").and_then(|v| v.as_f64());
    let rem_opt = win.get("remainingPercent").and_then(|v| v.as_f64());

    let used_percent = used_opt.or_else(|| {
        rem_opt.map(|r| (js_round((100.0 - r) * 10.0) / 10.0).max(0.0))
    });
    let remaining_percent = rem_opt.or_else(|| {
        used_percent.map(|u| (js_round((100.0 - u) * 10.0) / 10.0).max(0.0))
    });

    let resets_at = win.get("resetsAt").and_then(|v| v.as_i64());
    let window_ms = win
        .get("windowMs")
        .and_then(|v| v.as_i64())
        .or(Some(fallback_win_ms));
    let n_ms = now_ms();

    let pace_info = used_percent.map(|u| {
        compute_window_pace(
            &WindowInput {
                used_percent: u,
                resets_at,
                window_ms,
            },
            n_ms,
        )
    });

    let display_text = match (used_percent, prefer_remaining, remaining_percent) {
        (None, _, _) => format!("{prefix} --"),
        (Some(_), true, Some(r)) => format!("{prefix} 剩{r}%"),
        (Some(u), _, _) => format!("{prefix} {u}%"),
    };

    json!({
        "label": prefix,
        "displayText": display_text,
        "usedPercent": used_percent,
        "remainingPercent": remaining_percent,
        "resetsAt": resets_at,
        "resetText": format_reset_brief(resets_at, used_percent.unwrap_or(0.0), n_ms),
        "windowMs": window_ms,
        "timePercent": pace_info.as_ref().and_then(|p| p.time_percent),
        "pace": pace_info.as_ref().map(|p| p.status.clone()),
        "paceLabel": pace_info.as_ref().map(|p| p.label.clone()).unwrap_or_default(),
    })
}

fn build_pet_summary_payload(
    state: &Arc<ServerState>,
    fg_app: Option<&str>,
    idle_sec: Option<u64>,
    qns: Option<&str>,
    focus_assist: bool,
) -> Value {
    if let Some(fg) = fg_app {
        if matches!(fg, "agy" | "codex" | "claude" | "claude-desktop") {
            *state.last_foreground_harness.lock().unwrap() = Some(fg.to_string());
            *state.manual_selected_app.lock().unwrap() = None;
        }
    }
    let preferred_app = state
        .manual_selected_app
        .lock()
        .unwrap()
        .clone()
        .or_else(|| state.last_foreground_harness.lock().unwrap().clone());

    let sessions = state.hooks.get_active_sessions();
    let mut conversations = state.hooks.get_live_conversations();
    if let Some(ref pref) = preferred_app {
        if conversations.len() > 1 {
            let idx = conversations.iter().position(|c| {
                let aid = c.get("appId").and_then(|v| v.as_str()).unwrap_or("");
                aid == pref
                    || (pref == "claude-desktop" && aid == "claude")
                    || (pref == "claude" && aid == "claude-desktop")
            });
            let c0_waiting = conversations
                .first()
                .and_then(|c| c.get("isWaitingAnswer"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if let Some(i) = idx {
                if i > 0 && !c0_waiting {
                    let target = conversations.remove(i);
                    conversations.insert(0, target);
                }
            }
        }
    }

    let formatted_convs: Vec<Value> = conversations
        .into_iter()
        .map(|mut c| {
            let used = c.get("contextTokens").and_then(|v| v.as_i64()).unwrap_or(0);
            let max = c.get("maxContextTokens").and_then(|v| v.as_i64()).unwrap_or(0);
            let ctx_text = if used > 0 {
                if max > 0 {
                    format!("{}/{}", format_tokens_short(used), format_tokens_short(max))
                } else {
                    format_tokens_short(used)
                }
            } else {
                String::new()
            };
            let elapsed_text = format_phase_elapsed(&c, now_ms());
            if let Some(obj) = c.as_object_mut() {
                obj.insert("contextText".to_string(), Value::String(ctx_text));
                obj.insert("elapsedText".to_string(), Value::String(elapsed_text));
            }
            c
        })
        .collect();

    let is_harness_thinking = formatted_convs
        .first()
        .and_then(|c| c.get("isThinking"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let pet_cfg_ver = *state.pet_config_version.lock().unwrap();
    let notice = serde_json::to_value(state.preheat.get_active_notice()).unwrap_or(Value::Null);
    let cleanup_hint = state.cleaner.get_cleanup_hint().unwrap_or(Value::Null);
    let login_failed = state
        .last_login_check
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|c| c.result.get("ok").and_then(|v| v.as_bool()) == Some(false));
    let behavior = state.pet_behavior.lock().unwrap().clone();

    let data = read_dashboard_data(&state.sources, None, "today", preferred_app.as_deref()).ok();
    let Some(data) = data else {
        let extras = state.pet_runtime.lock().unwrap().evaluate_summary(
            &formatted_convs,
            false,
            login_failed,
            false,
            None,
            None,
            idle_sec,
            qns,
            focus_assist,
            notice,
            cleanup_hint,
            &behavior,
        );
        return json!({
            "ok": false,
            "appType": Value::Null,
            "activeHarness": resolve_active_harness(None, &formatted_convs, &sessions),
            "isHarnessThinking": is_harness_thinking,
            "petConfigVersion": pet_cfg_ver,
            "appLabel": "未连接",
            "primaryText": "--",
            "secondaryText": "未找到 DB",
            "latencyText": "--",
            "percent": Value::Null,
            "sessions": sessions,
            "conversations": formatted_convs,
            "notice": extras.notice,
            "cleanupHint": extras.cleanup_hint,
            "petState": extras.pet_state,
            "petMood": extras.pet_mood,
            "petStateSince": extras.pet_state_since,
            "doneEvent": extras.done_event,
            "dnd": extras.dnd,
            "digest": extras.digest,
            "growth": extras.growth,
            "petBehavior": behavior,
        });
    };

    let today_text = format_today_tooltip(&data.summary);
    let Some(lq) = data.latest_app_quota else {
        let extras = state.pet_runtime.lock().unwrap().evaluate_summary(
            &formatted_convs,
            true,
            login_failed,
            false,
            None,
            None,
            idle_sec,
            qns,
            focus_assist,
            notice,
            cleanup_hint,
            &behavior,
        );
        return json!({
            "ok": true,
            "appType": Value::Null,
            "activeHarness": resolve_active_harness(None, &formatted_convs, &sessions),
            "isHarnessThinking": is_harness_thinking,
            "petConfigVersion": pet_cfg_ver,
            "appLabel": "CC Switch",
            "primaryText": format!("{} 次", data.summary.total_requests),
            "secondaryText": format!("{} 订阅", data.summary.subscription_count),
            "latencyText": format!("首字 {}", format_ms_short(data.summary.avg_ttft_ms)),
            "todayText": today_text,
            "percent": Value::Null,
            "sessions": sessions,
            "conversations": formatted_convs,
            "notice": extras.notice,
            "cleanupHint": extras.cleanup_hint,
            "petState": extras.pet_state,
            "petMood": extras.pet_mood,
            "petStateSince": extras.pet_state_since,
            "doneEvent": extras.done_event,
            "dnd": extras.dnd,
            "digest": extras.digest,
            "growth": extras.growth,
            "petBehavior": behavior,
        });
    };

    let mut quota_5h = json!({
        "label": "5h",
        "displayText": "5h 等待更新",
        "usedPercent": Value::Null,
        "remainingPercent": Value::Null,
        "resetsAt": Value::Null,
        "resetText": "",
        "windowMs": 5 * 3600 * 1000,
        "timePercent": Value::Null,
        "pace": Value::Null,
        "paceLabel": "",
    });
    let mut quota_weekly = json!({
        "label": "周",
        "displayText": "周 等待更新",
        "usedPercent": Value::Null,
        "remainingPercent": Value::Null,
        "resetsAt": Value::Null,
        "resetText": "",
        "windowMs": 7 * 86400 * 1000,
        "timePercent": Value::Null,
        "pace": Value::Null,
        "paceLabel": "",
    });
    let mut primary_text = quota_5h["displayText"].as_str().unwrap().to_string();
    let mut secondary_text = quota_weekly["displayText"].as_str().unwrap().to_string();
    let mut percent: Option<f64> = None;
    // false when the live quota has only a weekly/cycle window (e.g. Codex without a 5h limit):
    // the pet then hides the 5h row and shrinks.
    let mut has_5h = true;

    if lq.app_type == "codex"
        && lq
            .codex_rate_limits
            .as_ref()
            .is_some_and(|c| c.primary.is_some() || c.secondary.is_some())
    {
        let crl = lq.codex_rate_limits.as_ref().unwrap();
        let mut wins = Vec::new();
        if let Some(p) = &crl.primary {
            wins.push(serde_json::to_value(p).unwrap());
        }
        if let Some(s) = &crl.secondary {
            wins.push(serde_json::to_value(s).unwrap());
        }
        let w5h = wins
            .iter()
            .find(|w| {
                w.get("windowMs").and_then(|v| v.as_i64()).is_some_and(|ms| ms <= 12 * 3600 * 1000)
                    || w.get("label").and_then(|v| v.as_str()).is_some_and(|l| l.contains("5h") || l.contains("5小时"))
            });
        // No `.or_else(first)`: Codex plans without a 5h limit only report the weekly window,
        // which must not be shown as "5h".
        let w_cycle = wins
            .iter()
            .find(|w| {
                Some(*w) != w5h
                    && (w.get("windowMs").and_then(|v| v.as_i64()).is_some_and(|ms| ms >= 3 * 86400 * 1000)
                        || w.get("label").and_then(|v| v.as_str()).is_some_and(|l| {
                            let ll = l.to_ascii_lowercase();
                            l.contains("周") || ll.contains("7d") || ll.contains("weekly")
                        }))
            })
            .or_else(|| wins.iter().find(|w| Some(*w) != w5h));

        if let Some(w) = w5h {
            quota_5h = build_window_payload(w, "5h", 5 * 3600 * 1000, false);
        }
        if let Some(w) = w_cycle {
            quota_weekly = build_window_payload(w, "周", 7 * 86400 * 1000, false);
        }
        has_5h = w5h.is_some();
        primary_text = quota_5h["displayText"].as_str().unwrap().to_string();
        secondary_text = quota_weekly["displayText"].as_str().unwrap().to_string();
        percent = if has_5h { quota_5h["usedPercent"].as_f64() } else { quota_weekly["usedPercent"].as_f64() };
    } else if lq.app_type == "agy" && lq.agy_quota.is_some() {
        let aq = lq.agy_quota.as_ref().unwrap();
        has_5h = aq.five_hour.is_some();
        if let Some(ref q5) = aq.five_hour {
            quota_5h = build_window_payload(&serde_json::to_value(q5).unwrap(), "5h", 5 * 3600 * 1000, true);
        }
        if let Some(ref qw) = aq.weekly {
            quota_weekly = build_window_payload(&serde_json::to_value(qw).unwrap(), "周", 7 * 86400 * 1000, true);
        }
        primary_text = quota_5h["displayText"].as_str().unwrap().to_string();
        secondary_text = quota_weekly["displayText"].as_str().unwrap().to_string();
        percent = quota_5h["usedPercent"].as_f64().or(aq.used_percent);
    } else if lq.active_provider_supports_live {
        if let Some(ref pid) = lq.active_provider_id {
            let target_app = lq.active_provider_app_type.clone();
            let cache_key = format!("{target_app}::{pid}");
            let entry_opt = state
                .cached_pet_live_quota
                .lock()
                .unwrap()
                .get(&cache_key)
                .cloned();
            if !is_live_cache_fresh(entry_opt.as_ref()) {
                refresh_pet_live_quota_bg(Arc::clone(state), pid.clone(), target_app);
            }
            if let Some(entry) = entry_opt {
                let live = &entry.live;
                let ok = live.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                let usage = live.get("usage");
                let kind = usage.and_then(|u| u.get("kind")).and_then(|v| v.as_str()).unwrap_or("");
                if ok && (kind == "gemini_oauth" || kind == "agy_statusline")
                    && usage.and_then(|u| u.get("remainingPercent")).is_some_and(|v| !v.is_null())
                {
                    has_5h = usage.and_then(|u| u.get("fiveHour")).is_some_and(|w| !w.is_null());
                    if let Some(q5) = usage.and_then(|u| u.get("fiveHour")).filter(|v| !v.is_null()) {
                        quota_5h = build_window_payload(q5, "5h", 5 * 3600 * 1000, true);
                    }
                    if let Some(qw) = usage.and_then(|u| u.get("weekly")).filter(|v| !v.is_null()) {
                        quota_weekly = build_window_payload(qw, "周", 7 * 86400 * 1000, true);
                    }
                    primary_text = quota_5h["displayText"].as_str().unwrap().to_string();
                    secondary_text = quota_weekly["displayText"].as_str().unwrap().to_string();
                    percent = quota_5h["usedPercent"]
                        .as_f64()
                        .or_else(|| usage.and_then(|u| u.get("usedPercent")).and_then(|v| v.as_f64()));
                } else if ok && usage.and_then(|u| u.get("windows")).and_then(|w| w.as_array()).is_some_and(|a| !a.is_empty()) {
                    let wins = usage.unwrap()["windows"].as_array().unwrap();
                    let w5h = wins
                        .iter()
                        .find(|w| {
                            w.get("label").and_then(|v| v.as_str()).is_some_and(|l| l.contains("5小时") || l.contains("5h"))
                                || w.get("windowMs").and_then(|v| v.as_i64()).is_some_and(|ms| ms <= 12 * 3600 * 1000)
                        });
                    let w_cycle = wins.iter().find(|w| {
                        Some(*w) != w5h
                            && (w.get("label").and_then(|v| v.as_str()).is_some_and(|l| {
                                let ll = l.to_ascii_lowercase();
                                l.contains("周") || l.contains("周期") || ll.contains("7d") || ll.contains("weekly")
                            }) || w.get("windowMs").and_then(|v| v.as_i64()).is_some_and(|ms| ms >= 3 * 86400 * 1000))
                    })
                    .or_else(|| if w5h.is_none() { wins.first() } else { None });
                    has_5h = w5h.is_some();
                    let live_window = |win: &Value, label: &str, length: i64| {
                        let mut payload = build_window_payload(win, label, length, false);
                        if kind == "claude_oauth" {
                            if usage.is_some_and(|u| u["stale"] == true) {
                                payload["stale"] = json!(true);
                                payload["resetText"] = json!(format!("缓存 {}", payload["resetText"].as_str().unwrap_or("")));
                            }
                        }
                        payload
                    };
                    if let Some(w) = w5h {
                        quota_5h = live_window(w, "5h", 5 * 3600 * 1000);
                    }
                    if let Some(w) = w_cycle {
                        quota_weekly = live_window(w, "周", 7 * 86400 * 1000);
                    }
                    primary_text = quota_5h["displayText"].as_str().unwrap().to_string();
                    secondary_text = quota_weekly["displayText"].as_str().unwrap().to_string();
                    let primary = if has_5h { &quota_5h } else { &quota_weekly };
                    percent = primary["usedPercent"].as_f64();
                    if percent.is_none() && primary["stale"] != true {
                        percent = usage.and_then(|u| u["usedPercent"].as_f64());
                    }
                } else if !ok {
                    let raw_reason = live.get("error").and_then(|v| v.as_str()).unwrap_or("未知错误");
                    let reason: String = raw_reason.split_whitespace().collect::<Vec<_>>().join(" ");
                    let short = if reason.chars().count() > 22 {
                        let s: String = reason.chars().take(21).collect();
                        format!("{s}…")
                    } else {
                        reason
                    };
                    if let Some(obj) = quota_5h.as_object_mut() {
                        obj.insert("displayText".to_string(), Value::String("5h 额度获取失败".to_string()));
                        obj.insert("resetText".to_string(), Value::String(short));
                    }
                    primary_text = "5h 额度获取失败".to_string();
                }
            }
        }
    }

    let latency_text = if lq.latest_ttft_ms.is_some() {
        format!("首字 {}", format_ms_short(lq.latest_ttft_ms))
    } else {
        format!("{}次", lq.req5h)
    };

    let active_harness = resolve_active_harness(Some(&lq.app_type), &formatted_convs, &sessions);
    let pace_str = if has_5h {
        quota_5h.get("pace").and_then(|v| v.as_str())
    } else {
        quota_weekly.get("pace").and_then(|v| v.as_str())
    };
    let live_quota_failed = primary_text.contains("获取失败");
    let extras = state.pet_runtime.lock().unwrap().evaluate_summary(
        &formatted_convs,
        true,
        login_failed,
        live_quota_failed,
        pace_str,
        percent,
        idle_sec,
        qns,
        focus_assist,
        notice,
        cleanup_hint,
        &behavior,
    );
    let pending_approvals = state.approval.list();
    let effective_pet_state = if !pending_approvals.is_empty() && extras.pet_state != "sleeping" {
        "waiting".to_string()
    } else {
        extras.pet_state
    };
    json!({
        "ok": true,
        "appType": lq.app_type,
        "activeHarness": active_harness,
        "isHarnessThinking": is_harness_thinking,
        "petConfigVersion": pet_cfg_ver,
        "appLabel": lq.app_label,
        "primaryText": primary_text,
        "secondaryText": secondary_text,
        "quota5h": quota_5h,
        "quotaWeekly": quota_weekly,
        "has5h": has_5h,
        "latencyText": latency_text,
        "todayText": today_text,
        "percent": percent,
        "sessions": sessions,
        "conversations": formatted_convs,
        "pendingApprovals": pending_approvals,
        "pendingApprovalCount": pending_approvals.len(),
        "notice": extras.notice,
        "cleanupHint": extras.cleanup_hint,
        "petState": effective_pet_state,
        "petMood": extras.pet_mood,
        "petStateSince": extras.pet_state_since,
        "doneEvent": extras.done_event,
        "dnd": extras.dnd,
        "digest": extras.digest,
        "growth": extras.growth,
        "petBehavior": behavior,
    })
}

pub fn load_pet_config() -> Value {
    let p = user_data_dir().join("pet-config.json");
    if let Ok(raw) = std::fs::read_to_string(&p) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            return v;
        }
    }
    json!({ "mode": "default", "name": "默认 Clawd", "framePaths": [], "fps": 7 })
}

fn save_pet_config(cfg: &Value) -> Result<(), String> {
    cc_pet_core::save_json_atomic(&user_data_dir().join("pet-config.json"), cfg)
        .map_err(|e| format!("保存宠物配置失败: {e}"))
}

fn save_custom_pet(body: &Value) -> Result<Value, String> {
    use std::fs;
    let root = user_data_dir();
    let dir = root.join("custom-pet");
    fs::create_dir_all(&dir).map_err(|e| format!("创建帧目录失败: {e}"))?;
    if !cc_pet_cleaner::safety::is_plain_directory(&dir) {
        return Err("宠物帧目录不可用，请检查目录联接和访问权限".to_string());
    }
    let staging = root.join(format!("custom-pet-staging-{}-{}", std::process::id(), now_ms()));
    fs::create_dir(&staging).map_err(|e| format!("创建临时帧目录失败: {e}"))?;

    // Keep the public frame_N.png paths stable. Back up only files managed by this app.
    // `keepIdle` / `keepStates` carry the frames already on disk over to the new config, so
    // changing one slot (the idle image, or one state) does not wipe the others. The panel cannot
    // read these files back itself, so the merge has to happen here.
    let keep_idle = body.get("keepIdle").and_then(|v| v.as_bool()).unwrap_or(false);
    let keep_states = body.get("keepStates").and_then(|v| v.as_bool()).unwrap_or(false);
    let current = if keep_idle || keep_states { load_pet_config() } else { Value::Null };
    let current_is_custom = current.get("mode").and_then(|v| v.as_str()) == Some("custom");

    let mut backups = Vec::new();
    let mut installed = Vec::new();
    let result = (|| -> Result<Value, String> {
        let mut paths = Vec::new();
        for (idx, item) in body["frames"].as_array().into_iter().flatten().enumerate() {
            let Some(data) = item.as_str().and_then(|s| s.strip_prefix("data:image/")) else { continue };
            let Some((_, b64)) = data.split_once(";base64,") else { continue };
            let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) else { continue };
            let name = format!("frame_{idx}.png");
            fs::write(staging.join(&name), bytes).map_err(|e| format!("写入帧文件失败: {e}"))?;
            paths.push(dir.join(name));
        }
        let kept_idle = keep_idle && paths.is_empty() && current_is_custom;
        if kept_idle {
            for (idx, fp) in current["framePaths"].as_array().into_iter().flatten().filter_map(|v| v.as_str()).enumerate() {
                let Ok(bytes) = fs::read(fp) else { continue };
                let name = format!("frame_{idx}.png");
                fs::write(staging.join(&name), bytes).map_err(|e| format!("保留原有帧失败: {e}"))?;
                paths.push(dir.join(name));
            }
        }
        let mut all_new_paths = paths.clone();
        let mut states_map = serde_json::Map::new();
        if let Some(states_obj) = body.get("states").and_then(|v| v.as_object()) {
            for (st_name, st_val) in states_obj {
                let safe_state: String = st_name
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                    .collect();
                if safe_state.is_empty() {
                    continue;
                }
                let mut st_paths = Vec::new();
                for (idx, item) in st_val["frames"].as_array().into_iter().flatten().enumerate() {
                    let Some(data) = item.as_str().and_then(|s| s.strip_prefix("data:image/")) else { continue };
                    let Some((_, b64)) = data.split_once(";base64,") else { continue };
                    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) else { continue };
                    let name = format!("state_{safe_state}_{idx}.png");
                    fs::write(staging.join(&name), bytes).map_err(|e| format!("写入状态帧失败: {e}"))?;
                    let full = dir.join(name);
                    st_paths.push(full.clone());
                    all_new_paths.push(full);
                }
                if !st_paths.is_empty() {
                    let mut st_obj = json!({ "framePaths": st_paths });
                    if let Some(fps) = st_val.get("fps").and_then(|v| v.as_f64()).filter(|&n| n > 0.0) {
                        st_obj["fps"] = json!(fps);
                    }
                    states_map.insert(safe_state, st_obj);
                }
            }
        }
        if keep_states && current_is_custom {
            let named = body.get("states").and_then(|v| v.as_object());
            for (st_name, st_val) in current.get("states").and_then(|v| v.as_object()).into_iter().flatten() {
                // A state named in this request was replaced (or cleared with an empty list).
                if named.is_some_and(|m| m.contains_key(st_name)) || states_map.contains_key(st_name) {
                    continue;
                }
                let safe_state: String = st_name
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                    .collect();
                if safe_state.is_empty() {
                    continue;
                }
                let mut st_paths = Vec::new();
                for (idx, fp) in st_val["framePaths"].as_array().into_iter().flatten().filter_map(|v| v.as_str()).enumerate() {
                    let Ok(bytes) = fs::read(fp) else { continue };
                    let name = format!("state_{safe_state}_{idx}.png");
                    fs::write(staging.join(&name), bytes).map_err(|e| format!("保留状态帧失败: {e}"))?;
                    let full = dir.join(name);
                    st_paths.push(full.clone());
                    all_new_paths.push(full);
                }
                if !st_paths.is_empty() {
                    let mut st_obj = json!({ "framePaths": st_paths });
                    if let Some(fps) = st_val.get("fps").and_then(|v| v.as_f64()).filter(|&n| n > 0.0) {
                        st_obj["fps"] = json!(fps);
                    }
                    states_map.insert(safe_state, st_obj);
                }
            }
        }
        let has_any = !paths.is_empty() || !states_map.is_empty();
        let body_fps = body["fps"].as_f64().filter(|&n| n > 0.0);
        let kept_fps = if kept_idle { current["fps"].as_f64().filter(|&n| n > 0.0) } else { None };
        let body_name = body["name"].as_str().filter(|s| !s.is_empty());
        let kept_name = if kept_idle { current["name"].as_str().filter(|s| !s.is_empty()) } else { None };
        let mut cfg = json!({
            "mode": if has_any { "custom" } else { "default" },
            "name": body_name.or(kept_name).unwrap_or("自定义宠物"),
            "framePaths": paths,
            "fps": kept_fps.or(body_fps).unwrap_or(7.0),
        });
        if !states_map.is_empty() {
            cfg["states"] = Value::Object(states_map);
        }
        for entry in fs::read_dir(&dir).map_err(|e| format!("读取旧帧失败: {e}"))? {
            let entry = entry.map_err(|e| format!("读取旧帧失败: {e}"))?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let managed_idle = name.strip_prefix("frame_").and_then(|n| n.strip_suffix(".png"))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
            let managed_state = name.starts_with("state_") && name.ends_with(".png");
            if (!managed_idle && !managed_state) || !entry.file_type().map_err(|e| e.to_string())?.is_file() {
                continue;
            }
            let backup = staging.join(format!("old-{name}"));
            fs::rename(entry.path(), &backup).map_err(|e| format!("备份旧帧失败: {e}"))?;
            backups.push((backup, entry.path()));
        }
        for dst in all_new_paths {
            let src = staging.join(dst.file_name().unwrap());
            fs::rename(src, &dst).map_err(|e| format!("安装新帧失败: {e}"))?;
            installed.push(dst);
        }
        save_pet_config(&cfg)?;
        Ok(cfg)
    })();
    if let Err(err) = &result {
        let mut restored = true;
        for dst in installed {
            if fs::remove_file(dst).is_err() { restored = false; }
        }
        for (backup, dst) in backups {
            if fs::rename(backup, dst).is_err() { restored = false; }
        }
        if !restored {
            return Err(format!("{err}，旧帧未能全部恢复，备份位于 {}", staging.display()));
        }
    }
    let _ = fs::remove_dir_all(staging);
    result
}

fn settings_error(error: String) -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": error }))).into_response()
}

fn list_codex_pets() -> Vec<Value> {
    let pets_dir = codex_home_dir().join("pets");
    let Ok(entries) = std::fs::read_dir(&pets_dir) else {
        return Vec::new();
    };
    let mut results = Vec::new();
    for ent in entries.flatten() {
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        let dir_name = ent.file_name().to_string_lossy().to_string();
        let pet_json = ent.path().join("pet.json");
        let Ok(raw) = std::fs::read_to_string(&pet_json) else {
            continue;
        };
        let Ok(meta) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let sprite_rel = meta
            .get("spritesheetPath")
            .and_then(|v| v.as_str())
            .unwrap_or("spritesheet.webp");
        let sprite_path = ent.path().join(sprite_rel);
        let contact_path = ent.path().join("contact-sheet.png");
        results.push(json!({
            "id": meta.get("id").and_then(|v| v.as_str()).unwrap_or(&dir_name),
            "displayName": meta.get("displayName").and_then(|v| v.as_str()).unwrap_or(&dir_name),
            "description": meta.get("description").and_then(|v| v.as_str()).unwrap_or(""),
            "spritesheetPath": if sprite_path.exists() { Some(sprite_path.to_string_lossy().to_string()) } else { None },
            "contactSheetPath": if contact_path.exists() { Some(contact_path.to_string_lossy().to_string()) } else { None },
        }));
    }
    results
}

fn normalize_path_lexical(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Prefix(pre) => out.push(pre.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(s) => out.push(s),
        }
    }
    out
}

pub fn file_to_data_url(file_path: &Path) -> Option<String> {
    let bytes = std::fs::read(file_path).ok()?;
    let ext = file_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png")
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "svg" => "image/svg+xml",
        other => {
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            return Some(format!("data:image/{other};base64,{b64}"));
        }
    };
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Some(format!("data:{mime};base64,{b64}"))
}

async fn trust_filter(
    State(state): State<Arc<ServerState>>,
    req: Request,
    next: Next,
) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let expected1 = format!("127.0.0.1:{}", state.port);
    let expected2 = format!("localhost:{}", state.port);
    if host != expected1 && host != expected2 {
        return StatusCode::FORBIDDEN.into_response();
    }

    if let Some(site) = req
        .headers()
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
    {
        if site != "same-origin" && site != "none" {
            return StatusCode::FORBIDDEN.into_response();
        }
    }

    let path = req.uri().path();
    if path.starts_with("/api/") && req.method() == axum::http::Method::POST {
        let ct = req
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !ct.starts_with("application/json") {
            return StatusCode::FORBIDDEN.into_response();
        }
    }

    next.run(req).await
}

async fn serve_panel_html(State(state): State<Arc<ServerState>>) -> Response {
    let html_path = state.repo_root.join("src").join("renderer").join("panel.html");
    match tokio::fs::read(&html_path).await {
        Ok(bytes) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn serve_asset(
    State(state): State<Arc<ServerState>>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Response {
    let clean = Path::new(&name).file_name().and_then(|n| n.to_str());
    let Some(file_name) = clean else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let asset_path = state.repo_root.join("src").join("assets").join(file_name);
    let Ok(bytes) = tokio::fs::read(&asset_path).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let ext = asset_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "ico" => "image/x-icon",
        _ => "application/octet-stream",
    };
    (StatusCode::OK, [(header::CONTENT_TYPE, mime)], bytes).into_response()
}

async fn sse_events(
    State(state): State<Arc<ServerState>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = state.sse_tx.subscribe();
    let shutdown_rx = state.shutdown_tx.subscribe();
    let init = tokio_stream::once(Ok(Event::default().comment("")));
    let stream = futures_util::stream::unfold((rx, shutdown_rx), |(mut rx, mut shutdown_rx)| async move {
        if *shutdown_rx.borrow() {
            return None;
        }
        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        return None;
                    }
                }
                res = rx.recv() => {
                    match res {
                        Ok((name, data)) => {
                            return Some((Ok(Event::default().event(name).data(data)), (rx, shutdown_rx)));
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => return None,
                    }
                }
            }
        }
    });
    Sse::new(init.chain(stream)).keep_alive(KeepAlive::default())
}

fn parse_rect_query(q: &HashMap<String, String>) -> Option<Rect> {
    let x: f64 = q.get("x")?.parse().ok()?;
    let y: f64 = q.get("y")?.parse().ok()?;
    let w: f64 = q.get("w")?.parse().ok()?;
    let h: f64 = q.get("h")?.parse().ok()?;
    if x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 {
        Some(Rect {
            x,
            y,
            width: w,
            height: h,
            work_height: None,
        })
    } else {
        None
    }
}

async fn get_pet_summary(
    State(state): State<Arc<ServerState>>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let fg = q.get("fg").map(|s| s.as_str());
    let idle_sec = q.get("idleSec").and_then(|s| s.parse::<u64>().ok());
    let qns = q.get("qns").map(|s| s.as_str());
    let focus_assist = q
        .get("focusAssist")
        .is_some_and(|s| matches!(s.as_str(), "1" | "true" | "True"));
    Json(build_pet_summary_payload(&state, fg, idle_sec, qns, focus_assist))
}

async fn get_pet_event(
    State(state): State<Arc<ServerState>>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let kind = q.get("kind").map(|s| s.as_str()).unwrap_or("");
    Json(state.pet_runtime.lock().unwrap().record_pet_event(kind))
}

async fn get_approval_decide(
    State(state): State<Arc<ServerState>>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let id = q.get("id").map(|s| s.as_str()).unwrap_or("");
    let decision_str = q.get("decision").map(|s| s.as_str()).unwrap_or("defer");
    let reason = q.get("reason").cloned();
    let decision = match decision_str {
        "allow" => approval::ApprovalDecision::Allow,
        "deny" => approval::ApprovalDecision::Deny { reason },
        _ => approval::ApprovalDecision::Defer,
    };
    let resolved = state.approval.decide(id, decision);
    if resolved.is_some() {
        let _ = state.pet_runtime.lock().unwrap().record_pet_event("waitingJump");
        state.emit_sse(
            "approval-updated",
            json!({ "pendingApprovals": state.approval.list() }),
        );
    }
    Json(json!({ "ok": resolved.is_some(), "resolved": resolved }))
}

async fn get_dnd(
    State(state): State<Arc<ServerState>>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let mode = q.get("mode").map(|s| s.as_str()).unwrap_or("off");
    Json(state.pet_runtime.lock().unwrap().set_manual_dnd(mode))
}

/// Right-click menu toggle for pass-through mode; saved like the panel's behaviour settings.
async fn get_set_click_through(
    State(state): State<Arc<ServerState>>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let on = matches!(q.get("on").map(|s| s.as_str()), Some("1" | "true"));
    let cfg = {
        let mut cur = state.pet_behavior.lock().unwrap();
        cur.click_through = on;
        cur.clone()
    };
    if let Err(err) = pet_state::save_pet_behavior(&cfg) {
        return Json(json!({ "ok": false, "error": err }));
    }
    state.emit_sse("pet-behavior-updated", json!(cfg));
    Json(json!({ "ok": true, "petBehavior": cfg }))
}

async fn get_toggle_panel(
    State(state): State<Arc<ServerState>>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    if let Some(r) = parse_rect_query(&q) {
        *state.last_pet_rect.lock().unwrap() = Some(r);
    }
    let rect = *state.last_pet_rect.lock().unwrap();
    state.toggle_panel(rect);
    Json(json!({ "ok": true }))
}

async fn get_open_pet_settings(
    State(state): State<Arc<ServerState>>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    if let Some(r) = parse_rect_query(&q) {
        *state.last_pet_rect.lock().unwrap() = Some(r);
    }
    let rect = *state.last_pet_rect.lock().unwrap();
    state.show_panel(rect);
    state.emit_sse("open-pet-settings", json!({}));
    Json(json!({ "ok": true }))
}

async fn get_open_cleanup(
    State(state): State<Arc<ServerState>>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    if let Some(r) = parse_rect_query(&q) {
        *state.last_pet_rect.lock().unwrap() = Some(r);
    }
    let rect = *state.last_pet_rect.lock().unwrap();
    state.show_panel(rect);
    state.emit_sse("open-cleanup", json!({}));
    Json(json!({ "ok": true }))
}

async fn get_open_error(
    State(state): State<Arc<ServerState>>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    if let Some(r) = parse_rect_query(&q) {
        *state.last_pet_rect.lock().unwrap() = Some(r);
    }
    let rect = *state.last_pet_rect.lock().unwrap();
    state.show_panel(rect);
    state.emit_sse("open-error", json!({}));
    Json(json!({ "ok": true }))
}

async fn get_restart_pet(State(state): State<Arc<ServerState>>) -> Json<Value> {
    let s = Arc::clone(&state);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        s.hooks.start_wpf_pet();
    });
    Json(json!({ "ok": true }))
}

async fn get_pet_visibility(State(state): State<Arc<ServerState>>) -> Json<Value> {
    Json(json!({
        "hidden": *state.pet_hidden.lock().unwrap(),
        "hotkey": state.active_toggle_hotkey.lock().unwrap().clone(),
        "hotkeyRegistered": *state.toggle_hotkey_registered.lock().unwrap(),
    }))
}

async fn get_hide_pet(State(state): State<Arc<ServerState>>) -> Json<Value> {
    state.set_pet_hidden(true);
    Json(json!({ "ok": true }))
}

async fn get_show_pet(State(state): State<Arc<ServerState>>) -> Json<Value> {
    state.set_pet_hidden(false);
    Json(json!({ "ok": true }))
}

pub async fn refresh_all_data_with_agy_cli(state: &Arc<ServerState>) -> Value {
    state.cached_pet_live_quota.lock().unwrap().clear();
    let data = state.broadcast_dashboard_data(None);
    let provider_id = data
        .get("subscriptions")
        .and_then(|s| s.as_array())
        .and_then(|arr| {
            arr.iter().find(|s| {
                s.get("appType").and_then(|v| v.as_str()) == Some("agy")
                    && s.get("hasUsageScript").and_then(|v| v.as_bool()) == Some(true)
            })
        })
        .and_then(|s| s.get("id").and_then(|v| v.as_str()))
        .unwrap_or("agy-official")
        .to_string();

    let res = match sync_agy_quota_via_cli(&state.live).await {
        Ok(usage) => {
            let r = json!({
                "ok": true,
                "providerId": provider_id,
                "appType": "agy",
                "fetchedAt": now_ms(),
                "usage": usage,
            });
            state.cached_pet_live_quota.lock().unwrap().insert(
                format!("agy::{provider_id}"),
                CachedLiveEntry {
                    ts: now_ms(),
                    live: r.clone(),
                },
            );
            state.broadcast_dashboard_data(None);
            r
        }
        Err(e) => json!({
            "ok": false,
            "providerId": provider_id,
            "appType": "agy",
            "error": e,
        }),
    };
    state.emit_sse("agy-quota-synced", res.clone());
    res
}

/// Interval of the periodic background `agy -p /usage` sync.
pub const AGY_QUOTA_SYNC_INTERVAL_MS: i64 = 5 * 60 * 1000;

/// Periodic background sync of Antigravity quota. Skips when the cache file was
/// updated recently (e.g. the agy statusline is actively writing it), so we don't
/// spawn a redundant CLI process. Silent: no `agy-quota-synced` event, old value
/// is kept on failure.
pub async fn sync_agy_quota_if_stale(state: &Arc<ServerState>) {
    let quota_file = cc_pet_sources::home_dir()
        .join(".gemini")
        .join("antigravity-cli")
        .join("cc-pet-quota.json");
    let updated_at = std::fs::read_to_string(&quota_file)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("updatedAt").and_then(|t| t.as_i64()));
    if updated_at.is_some_and(|t| now_ms() - t < AGY_QUOTA_SYNC_INTERVAL_MS) {
        return;
    }
    if sync_agy_quota_via_cli(&state.live).await.is_ok() {
        state.clear_agy_quota_cache();
        state.broadcast_dashboard_data(None);
    }
}

async fn get_refresh_data(State(state): State<Arc<ServerState>>) -> Json<Value> {
    let s = Arc::clone(&state);
    tokio::spawn(async move {
        let _ = refresh_all_data_with_agy_cli(&s).await;
    });
    Json(json!({ "ok": true }))
}

async fn get_quit_app(State(state): State<Arc<ServerState>>) -> Json<Value> {
    let s = Arc::clone(&state);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        s.hooks.quit_app();
    });
    Json(json!({ "ok": true }))
}

async fn get_pet_moved(
    State(state): State<Arc<ServerState>>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let is_visible = *state.panel_visible.lock().unwrap();
    let is_roam = q
        .get("roam")
        .is_some_and(|v| matches!(v.as_str(), "1" | "true" | "True"));
    if let Some(r) = parse_rect_query(&q) {
        *state.last_pet_rect.lock().unwrap() = Some(r);
        if is_visible && !is_roam {
            state.position_panel_near_pet(Some(r));
        }
    }
    if let Some(edge) = q.get("snapEdge") {
        let mut rt = state.pet_runtime.lock().unwrap();
        rt.snap_edge = if edge.is_empty() || edge == "none" {
            None
        } else {
            Some(edge.clone())
        };
    }
    if let Some(ah) = q.get("autoHidden") {
        state.pet_runtime.lock().unwrap().auto_hidden = matches!(ah.as_str(), "1" | "true" | "True");
    }
    Json(json!({ "ok": true, "panelVisible": is_visible }))
}

async fn handle_api_post(
    State(state): State<Arc<ServerState>>,
    axum::extract::Path(endpoint): axum::extract::Path<String>,
    _headers: HeaderMap,
    body_bytes: Bytes,
) -> Response {
    let body: Value = if body_bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&body_bytes).unwrap_or_else(|_| json!({}))
    };

    let pathname = format!("/api/{endpoint}");
    match pathname.as_str() {
        "/api/get-dashboard-data" => {
            let range = body.get("range").and_then(|v| v.as_str());
            Json(state.broadcast_dashboard_data(range)).into_response()
        }
        "/api/fetch-live-usage" => {
            let pid = body.get("providerId").and_then(|v| v.as_str()).unwrap_or("");
            let app_t = body.get("appType").and_then(|v| v.as_str()).unwrap_or("");
            let res = fetch_live_usage_for_provider(&state.live, &state.sources, pid, app_t, None).await;
            let ok = res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            let kind = res.get("usage").and_then(|u| u.get("kind")).and_then(|v| v.as_str());
            if ok && (app_t == "agy" || kind == Some("agy_statusline")) {
                state.clear_agy_quota_cache();
                state.cached_pet_live_quota.lock().unwrap().insert(
                    format!("{app_t}::{pid}"),
                    CachedLiveEntry {
                        ts: now_ms(),
                        live: res.clone(),
                    },
                );
                state.broadcast_dashboard_data(None);
            }
            Json(res).into_response()
        }
        "/api/set-pet-app" => {
            let app_id = body
                .get("appId")
                .and_then(|v| v.as_str())
                .filter(|&s| !s.is_empty() && s != "all")
                .map(|s| s.to_string());
            *state.manual_selected_app.lock().unwrap() = app_id.clone();
            if app_id.is_some() {
                *state.last_foreground_harness.lock().unwrap() = None;
            }
            Json(json!({ "ok": true, "appId": app_id })).into_response()
        }
        "/api/toggle-panel" => {
            state.toggle_panel(None);
            Json(json!({ "ok": true })).into_response()
        }
        "/api/hide-panel" => {
            state.hide_panel();
            Json(json!({ "ok": true })).into_response()
        }
        "/api/get-pet-config" => {
            let _guard = state.pet_config_version.lock().unwrap();
            Json(json!({ "config": load_pet_config(), "codexPets": list_codex_pets() })).into_response()
        }
        "/api/pick-pet-image" => Json(state.hooks.pick_pet_image_native()).into_response(),
        "/api/read-file-as-data-url" => {
            let pets_root = normalize_path_lexical(&codex_home_dir().join("pets"));
            let raw_fp = body.get("filePath").and_then(|v| v.as_str()).unwrap_or("");
            let req_path = PathBuf::from(raw_fp);
            let abs_req = if req_path.is_absolute() {
                normalize_path_lexical(&req_path)
            } else {
                normalize_path_lexical(&std::env::current_dir().unwrap_or_default().join(&req_path))
            };
            let ext = abs_req
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let is_image = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif");
            let mut root_prefix = pets_root.to_string_lossy().to_ascii_lowercase();
            if !root_prefix.ends_with('\\') && !root_prefix.ends_with('/') {
                root_prefix.push(std::path::MAIN_SEPARATOR);
            }
            let req_str = abs_req.to_string_lossy().to_ascii_lowercase();
            let allowed = is_image && req_str.starts_with(&root_prefix);
            if !allowed {
                return StatusCode::FORBIDDEN.into_response();
            }
            let url = file_to_data_url(&abs_req);
            Json(json!(url)).into_response()
        }
        "/api/save-custom-pet" | "/api/reset-default-pet" => {
            let mut version = state.pet_config_version.lock().unwrap();
            let result = if pathname == "/api/save-custom-pet" {
                save_custom_pet(&body)
            } else {
                let cfg = json!({
                    "mode": "default", "name": "默认 Clawd", "framePaths": [], "fps": 7,
                });
                save_pet_config(&cfg).map(|_| cfg)
            };
            let cfg = match result {
                Ok(cfg) => cfg,
                Err(err) => return settings_error(err),
            };
            *version += 1;
            drop(version);
            state.hooks.ensure_wpf_pet_running();
            Json(cfg).into_response()
        }
        "/api/restart-pet" => {
            state.hooks.start_wpf_pet();
            Json(json!({ "ok": true })).into_response()
        }
        "/api/check-login" => {
            let deep = body.get("deep").and_then(|v| v.as_bool()).unwrap_or(false);
            if !deep {
                let cached = state.last_login_check.lock().unwrap().clone();
                if let Some(c) = cached {
                    if c.deep && now_ms() - c.checked_at < 5 * 60 * 1000 {
                        return Json(c.result).into_response();
                    }
                }
            }
            let _guard = if deep {
                state.deep_login_lock.lock().await
            } else {
                state.quick_login_lock.lock().await
            };
            let res = check_all_logins(&state.live, deep).await;
            *state.last_login_check.lock().unwrap() = Some(CachedLoginCheck {
                checked_at: now_ms(),
                deep,
                result: res.clone(),
            });
            Json(res).into_response()
        }
        "/api/get-app-settings" => {
            let behavior = state.pet_behavior.lock().unwrap().clone();
            Json(json!({
                "openAtLogin": state.hooks.get_open_at_login(),
                "petBehavior": behavior,
            }))
            .into_response()
        }
        "/api/set-pet-behavior" => {
            let Ok(cfg) = serde_json::from_value::<pet_state::PetBehaviorConfig>(body) else {
                return settings_error("无效的宠物行为配置".to_string());
            };
            if let Err(err) = pet_state::save_pet_behavior(&cfg) {
                return settings_error(err);
            }
            *state.pet_behavior.lock().unwrap() = cfg.clone();
            state.emit_sse("pet-behavior-updated", json!(cfg));
            Json(json!({ "ok": true, "petBehavior": cfg })).into_response()
        }
        "/api/set-open-at-login" => {
            let enabled = body.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false);
            if let Err(err) = state.hooks.set_open_at_login(enabled) {
                return settings_error(err);
            }
            state.refresh_tray_state();
            Json(json!({ "ok": true, "openAtLogin": enabled })).into_response()
        }
        "/api/get-preheat-config" => {
            Json(state.preheat.get_full_payload(false).await).into_response()
        }
        "/api/set-preheat-config" => {
            let key = body.get("key").and_then(|v| v.as_str());
            Json(state.preheat.update_target_config(key, &body)).into_response()
        }
        "/api/preheat-now" => {
            let key = body.get("key").and_then(|v| v.as_str());
            Json(state.preheat.preheat_now(key).await).into_response()
        }
        "/api/redetect-preheat-targets" => {
            Json(state.preheat.get_full_payload(true).await).into_response()
        }
        "/api/quit-app" => {
            let s = Arc::clone(&state);
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                s.hooks.quit_app();
            });
            Json(json!({ "ok": true })).into_response()
        }
        "/api/cleanup/get-rules" => Json(state.cleaner.get_rules()).into_response(),
        "/api/cleanup/scan" => {
            let kind = body.get("kind").and_then(|v| v.as_str()).unwrap_or("rules");
            let roots: Option<Vec<String>> = body
                .get("roots")
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            let min_size = body.get("minSize").and_then(|v| v.as_u64());
            Json(state.cleaner.start_scan(kind, roots, min_size)).into_response()
        }
        "/api/cleanup/cancel" => {
            let scan_id = body.get("scanId").and_then(|v| v.as_str());
            Json(state.cleaner.cancel_scan(scan_id)).into_response()
        }
        "/api/cleanup/get-result" => {
            let scan_id = body.get("scanId").and_then(|v| v.as_str());
            let group_id = body.get("groupId").and_then(|v| v.as_str());
            let offset = body.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let limit = body.get("limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize;
            Json(state.cleaner.get_result(scan_id, group_id, offset, limit)).into_response()
        }
        "/api/cleanup/delete" => {
            let scan_id = body.get("scanId").and_then(|v| v.as_str()).unwrap_or("");
            let selections: Vec<DeleteSelection> = body
                .get("selections")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let dry_run = body.get("dryRun").and_then(|v| v.as_bool()).unwrap_or(false);
            Json(state.cleaner.start_delete(scan_id, selections, dry_run)).into_response()
        }
        "/api/cleanup/get-settings" => Json(json!(state.cleaner.get_settings())).into_response(),
        "/api/cleanup/set-settings" => {
            match state.cleaner.set_settings(&body) {
                Ok(settings) => Json(settings).into_response(),
                Err(err) => settings_error(err),
            }
        }
        "/api/cleanup/get-history" => {
            Json(json!({ "history": state.cleaner.get_history() })).into_response()
        }
        "/api/cleanup/snooze-patrol" => {
            if let Err(err) = state.cleaner.snooze_patrol_24h() {
                return settings_error(err);
            }
            Json(json!({ "ok": true })).into_response()
        }
        "/api/approval/request" => {
            let app_id = body
                .get("appId")
                .and_then(|v| v.as_str())
                .unwrap_or("claude")
                .to_string();
            let app_label = body
                .get("appLabel")
                .and_then(|v| v.as_str())
                .unwrap_or("Claude")
                .to_string();
            let tool_name = body
                .get("tool_name")
                .or_else(|| body.get("toolName"))
                .and_then(|v| v.as_str())
                .unwrap_or("Tool")
                .to_string();
            let tool_input = body
                .get("tool_input")
                .or_else(|| body.get("toolInput"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            let cwd = body
                .get("cwd")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let session_id = body
                .get("session_id")
                .or_else(|| body.get("sessionId"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let timeout_secs = body.get("timeoutSec").and_then(|v| v.as_u64());
            let state_for_cb = Arc::clone(&state);
            let decision = state
                .approval
                .request_and_wait(
                    app_id,
                    app_label,
                    tool_name,
                    tool_input,
                    cwd,
                    session_id,
                    timeout_secs,
                    move || {
                        state_for_cb.emit_sse(
                            "approval-updated",
                            json!({ "pendingApprovals": state_for_cb.approval.list() }),
                        );
                    },
                )
                .await;
            let resp = match decision {
                approval::ApprovalDecision::Allow => json!({ "ok": true, "decision": "allow" }),
                approval::ApprovalDecision::Deny { reason } => json!({
                    "ok": true,
                    "decision": "deny",
                    "reason": reason.unwrap_or_else(|| "用户在 CC Pet 桌面宠物中拒绝了该操作".to_string()),
                }),
                approval::ApprovalDecision::Defer => json!({ "ok": true, "decision": "defer" }),
            };
            Json(resp).into_response()
        }
        "/api/approval/decide" => {
            let id = body.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let decision_str = body.get("decision").and_then(|v| v.as_str()).unwrap_or("defer");
            let reason = body.get("reason").and_then(|v| v.as_str()).map(|s| s.to_string());
            let decision = match decision_str {
                "allow" => approval::ApprovalDecision::Allow,
                "deny" => approval::ApprovalDecision::Deny { reason },
                _ => approval::ApprovalDecision::Defer,
            };
            let resolved = state.approval.decide(id, decision);
            if resolved.is_some() {
                let _ = state.pet_runtime.lock().unwrap().record_pet_event("waitingJump");
                state.emit_sse(
                    "approval-updated",
                    json!({ "pendingApprovals": state.approval.list() }),
                );
            }
            Json(json!({ "ok": resolved.is_some(), "resolved": resolved })).into_response()
        }
        "/api/approval/simulate" => {
            let tool_name = body
                .get("toolName")
                .and_then(|v| v.as_str())
                .unwrap_or("Bash");
            let tool_input = body
                .get("toolInput")
                .cloned()
                .unwrap_or_else(|| json!({ "command": "npm test", "description": "模拟权限审批测试" }));
            let view = state.approval.push_simulated(tool_name, &tool_input);
            state.emit_sse(
                "approval-updated",
                json!({ "pendingApprovals": state.approval.list() }),
            );
            Json(json!({ "ok": true, "item": view })).into_response()
        }
        "/api/approval/hook-status" => {
            let settings_path = approval::claude_settings_path();
            let script_path = approval::hook_script_path(&state.repo_root);
            Json(approval::hook_status_at(&settings_path, &script_path)).into_response()
        }
        "/api/approval/install-hook" => {
            let settings_path = approval::claude_settings_path();
            let script_path = approval::hook_script_path(&state.repo_root);
            match approval::install_hook_at(&settings_path, &script_path) {
                Ok(v) => Json(v).into_response(),
                Err(err) => settings_error(err),
            }
        }
        "/api/approval/uninstall-hook" => {
            let settings_path = approval::claude_settings_path();
            let script_path = approval::hook_script_path(&state.repo_root);
            match approval::uninstall_hook_at(&settings_path, &script_path) {
                Ok(v) => Json(v).into_response(),
                Err(err) => settings_error(err),
            }
        }
        "/api/ext/list" => match tokio::task::spawn_blocking(cc_pet_extensions::list).await {
            Ok(data) => Json(data).into_response(),
            Err(_) => settings_error("读取扩展列表失败".to_string()),
        },
        "/api/ext/set-state" => {
            let req: cc_pet_extensions::SetStateRequest = match serde_json::from_value(body) {
                Ok(v) => v,
                Err(e) => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "ok": false, "error": format!("参数错误: {e}") })),
                    )
                        .into_response()
                }
            };
            match tokio::task::spawn_blocking(move || cc_pet_extensions::set_state(&req)).await {
                Ok(data) => Json(data).into_response(),
                Err(_) => settings_error("切换扩展状态失败".to_string()),
            }
        }
        "/api/ext/reveal" => {
            let req: cc_pet_extensions::RevealRequest = match serde_json::from_value(body) {
                Ok(v) => v,
                Err(e) => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "ok": false, "error": format!("参数错误: {e}") })),
                    )
                        .into_response()
                }
            };
            match tokio::task::spawn_blocking(move || cc_pet_extensions::reveal(&req)).await {
                Ok(data) => Json(data).into_response(),
                Err(_) => settings_error("打开位置失败".to_string()),
            }
        }
        "/api/ext/prompts/list" => {
            match tokio::task::spawn_blocking(cc_pet_extensions::prompts::list).await {
                Ok(data) => Json(data).into_response(),
                Err(_) => settings_error("读取提示词列表失败".to_string()),
            }
        }
        "/api/ext/prompts/save-client" => {
            let req: cc_pet_extensions::prompts::SaveClientPromptRequest =
                match serde_json::from_value(body) {
                    Ok(v) => v,
                    Err(e) => {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({ "ok": false, "error": format!("参数错误: {e}") })),
                        )
                            .into_response()
                    }
                };
            match tokio::task::spawn_blocking(move || {
                cc_pet_extensions::prompts::save_client_prompt(&req)
            })
            .await
            {
                Ok(Ok(data)) => Json(data).into_response(),
                Ok(Err(err)) => settings_error(err),
                Err(_) => settings_error("保存客户端提示词失败".to_string()),
            }
        }
        "/api/ext/prompts/save-preset" => {
            let req: cc_pet_extensions::prompts::SavePresetRequest =
                match serde_json::from_value(body) {
                    Ok(v) => v,
                    Err(e) => {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({ "ok": false, "error": format!("参数错误: {e}") })),
                        )
                            .into_response()
                    }
                };
            match tokio::task::spawn_blocking(move || {
                cc_pet_extensions::prompts::save_preset(&req)
            })
            .await
            {
                Ok(Ok(data)) => Json(data).into_response(),
                Ok(Err(err)) => settings_error(err),
                Err(_) => settings_error("保存提示词预设失败".to_string()),
            }
        }
        "/api/ext/prompts/delete-preset" => {
            let req: cc_pet_extensions::prompts::DeletePresetRequest =
                match serde_json::from_value(body) {
                    Ok(v) => v,
                    Err(e) => {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({ "ok": false, "error": format!("参数错误: {e}") })),
                        )
                            .into_response()
                    }
                };
            match tokio::task::spawn_blocking(move || {
                cc_pet_extensions::prompts::delete_preset(&req)
            })
            .await
            {
                Ok(Ok(data)) => Json(data).into_response(),
                Ok(Err(err)) => settings_error(err),
                Err(_) => settings_error("删除提示词预设失败".to_string()),
            }
        }
        "/api/ext/prompts/apply-preset" => {
            let req: cc_pet_extensions::prompts::ApplyPresetRequest =
                match serde_json::from_value(body) {
                    Ok(v) => v,
                    Err(e) => {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({ "ok": false, "error": format!("参数错误: {e}") })),
                        )
                            .into_response()
                    }
                };
            match tokio::task::spawn_blocking(move || {
                cc_pet_extensions::prompts::apply_preset(&req)
            })
            .await
            {
                Ok(Ok(data)) => Json(data).into_response(),
                Ok(Err(err)) => settings_error(err),
                Err(_) => settings_error("应用提示词预设失败".to_string()),
            }
        }
        "/api/providers/list" => match cc_pet_sources::providers::list_providers() {
            Ok(data) => Json(data).into_response(),
            Err(err) => settings_error(err),
        },
        "/api/providers/add" => {
            let input: AddProviderInput = match serde_json::from_value(body) {
                Ok(v) => v,
                Err(e) => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "ok": false, "error": format!("参数错误: {e}") })),
                    )
                        .into_response()
                }
            };
            match add_provider(input) {
                Ok(res) => {
                    *state.last_login_check.lock().unwrap() = None;
                    state.broadcast_dashboard_data(None);
                    Json(json!(res)).into_response()
                }
                Err(err) => (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": err })),
                )
                    .into_response(),
            }
        }
        "/api/providers/switch" => {
            let id = body.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let app_type = body.get("appType").and_then(|v| v.as_str()).unwrap_or("");
            match switch_provider(id, app_type) {
                Ok(backup_dir) => {
                    *state.last_login_check.lock().unwrap() = None;
                    state.cached_pet_live_quota.lock().unwrap().retain(|k, _| !k.starts_with(&format!("{app_type}::")));
                    state.broadcast_dashboard_data(None);
                    Json(json!({ "ok": true, "id": id, "appType": app_type, "backupDir": backup_dir })).into_response()
                }
                Err(err) => (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": err })),
                )
                    .into_response(),
            }
        }
        "/api/providers/delete" => {
            let id = body.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let app_type = body.get("appType").and_then(|v| v.as_str()).unwrap_or("");
            match state.preheat.delete_provider(id, app_type) {
                Ok(()) => {
                    state.cached_pet_live_quota.lock().unwrap().remove(&format!("{app_type}::{id}"));
                    *state.last_login_check.lock().unwrap() = None;
                    state.broadcast_dashboard_data(None);
                    Json(json!({ "ok": true })).into_response()
                }
                Err(err) => (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": err })),
                )
                    .into_response(),
            }
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

pub fn build_router(state: Arc<ServerState>) -> Router {
    Router::new()
        .route("/", get(serve_panel_html))
        .route("/panel.html", get(serve_panel_html))
        .route("/assets/{name}", get(serve_asset))
        .route("/api/events", get(sse_events))
        .route("/api/{*endpoint}", post(handle_api_post))
        .route("/pet-summary", get(get_pet_summary))
        .route("/pet-event", get(get_pet_event))
        .route("/approval-decide", get(get_approval_decide))
        .route("/dnd", get(get_dnd))
        .route("/set-click-through", get(get_set_click_through))
        .route("/toggle-panel", get(get_toggle_panel))
        .route("/open-pet-settings", get(get_open_pet_settings))
        .route("/open-cleanup", get(get_open_cleanup))
        .route("/open-error", get(get_open_error))
        .route("/restart-pet", get(get_restart_pet))
        .route("/pet-visibility", get(get_pet_visibility))
        .route("/hide-pet", get(get_hide_pet))
        .route("/show-pet", get(get_show_pet))
        .route("/refresh-data", get(get_refresh_data))
        .route("/quit-app", get(get_quit_app))
        .route("/pet-moved", get(get_pet_moved))
        .fallback(|| async { StatusCode::NOT_FOUND })
        .method_not_allowed_fallback(|| async { StatusCode::NOT_FOUND })
        .layer(middleware::from_fn_with_state(Arc::clone(&state), trust_filter))
        .with_state(state)
}

#[cfg(test)]
mod today_tests {
    use super::*;

    fn summary(req: i64, tokens: i64, cost: f64, avg: Option<i64>, p95: Option<i64>) -> cc_pet_sources::DashboardSummary {
        cc_pet_sources::DashboardSummary {
            total_cost_usd: cost,
            total_requests: req,
            total_tokens: tokens,
            subscription_count: 1,
            active_subscription_count: 1,
            model_count: 1,
            avg_ttft_ms: avg,
            p95_ttft_ms: p95,
            ttft_samples: 0,
            avg_latency_ms: None,
        }
    }

    #[test]
    fn lists_today_totals() {
        let t = format_today_tooltip(&summary(128, 1_234_567, 3.214, Some(1400), Some(3200)));
        assert_eq!(t, "今日用量（全部工具）\n请求 128 次 · 1.2M tokens\n花费 $3.21\n平均首字 1.4s · P95 3.2s");
    }

    #[test]
    fn empty_day_and_missing_ttft() {
        assert_eq!(format_today_tooltip(&summary(0, 0, 0.0, None, None)), "今日用量（全部工具）\n今天还没有请求");
        assert_eq!(
            format_today_tooltip(&summary(3, 900, 0.004, None, None)),
            "今日用量（全部工具）\n请求 3 次 · 900 tokens\n花费 $0.00"
        );
    }
}

#[cfg(test)]
mod elapsed_tests {
    use super::*;

    #[test]
    fn formats_thinking_and_waiting() {
        let now = 10_000_000;
        let c = json!({ "isThinking": true, "phaseSince": now - 252_000 });
        assert_eq!(format_phase_elapsed(&c, now), "已运行 4分12秒");
        let c = json!({ "isWaitingAnswer": true, "phaseSince": now - 3_780_000 });
        assert_eq!(format_phase_elapsed(&c, now), "已等 1小时3分");
        let c = json!({ "isThinking": true, "phaseSince": now - 9_000 });
        assert_eq!(format_phase_elapsed(&c, now), "已运行 9秒");
    }

    #[test]
    fn approximate_start_is_a_lower_bound() {
        let now = 10_000_000;
        let c = json!({ "isThinking": true, "phaseSince": now - 750_000, "phaseSinceApprox": true });
        assert_eq!(format_phase_elapsed(&c, now), "已运行超过 12分钟");
        let c = json!({ "isThinking": true, "phaseSince": now - 30_000, "phaseSinceApprox": true });
        assert_eq!(format_phase_elapsed(&c, now), "");
    }

    #[test]
    fn idle_or_unknown_shows_nothing() {
        let now = 10_000_000;
        assert_eq!(format_phase_elapsed(&json!({ "phaseSince": now - 5_000 }), now), "");
        assert_eq!(format_phase_elapsed(&json!({ "isThinking": true, "phaseSince": 0 }), now), "");
        assert_eq!(format_phase_elapsed(&json!({ "isThinking": true, "phaseSince": now + 5_000 }), now), "");
    }
}
