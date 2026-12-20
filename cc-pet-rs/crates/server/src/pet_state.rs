use std::collections::{HashMap, HashSet};

use chrono::{Datelike, Local, NaiveTime, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use cc_pet_core::save_json_atomic;
use cc_pet_sources::user_data_dir;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

const DEBOUNCE_MS: i64 = 3_000;
const DONE_DURATION_MS: i64 = 8_000;
const DONE_GROWTH_DEDUP_MS: i64 = 60_000;
const PET_COOLDOWN_MS: i64 = 10_000;
const FULLSCREEN_DIGEST_DELAY_MS: i64 = 5_000;
const MAX_DAYS_SEEN: usize = 400;
const MILESTONES: [i64; 4] = [7, 30, 100, 365];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DndBehaviorConfig {
    #[serde(default = "default_true")]
    pub fullscreen: bool,
    #[serde(default = "default_true")]
    pub focus_assist: bool,
    #[serde(default)]
    pub schedule: Option<DndSchedule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DndSchedule {
    pub start: String,
    pub end: String,
}

impl Default for DndBehaviorConfig {
    fn default() -> Self {
        Self {
            fullscreen: true,
            focus_assist: true,
            schedule: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_sound_pack")]
    pub pack: String,
    #[serde(default = "default_sound_volume")]
    pub volume: u8,
    #[serde(default = "default_true")]
    pub on_waiting: bool,
    #[serde(default = "default_true")]
    pub on_done: bool,
    #[serde(default = "default_true")]
    pub on_pet: bool,
    #[serde(default = "default_true")]
    pub on_error: bool,
}

fn default_sound_pack() -> String {
    "retro".to_string()
}

fn default_sound_volume() -> u8 {
    70
}

impl Default for SoundConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            pack: default_sound_pack(),
            volume: default_sound_volume(),
            on_waiting: true,
            on_done: true,
            on_pet: true,
            on_error: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PetBehaviorConfig {
    #[serde(default = "default_true")]
    pub snap_edges: bool,
    #[serde(default)]
    pub auto_hide: bool,
    #[serde(default)]
    pub double_click_pet: bool,
    /// Pass-through mode: while the cursor is over the pet it turns faint and clicks go to the
    /// window underneath; holding Ctrl makes it clickable again.
    #[serde(default)]
    pub click_through: bool,
    #[serde(default = "default_sleep_after_min")]
    pub sleep_after_min: u64,
    #[serde(default)]
    pub dnd: DndBehaviorConfig,
    #[serde(default)]
    pub sound: SoundConfig,
}

fn default_true() -> bool {
    true
}

fn default_sleep_after_min() -> u64 {
    10
}

impl Default for PetBehaviorConfig {
    fn default() -> Self {
        Self {
            snap_edges: true,
            auto_hide: false,
            double_click_pet: false,
            click_through: false,
            sleep_after_min: 10,
            dnd: DndBehaviorConfig::default(),
            sound: SoundConfig::default(),
        }
    }
}

pub fn load_pet_behavior() -> PetBehaviorConfig {
    let p = user_data_dir().join("pet-behavior.json");
    if let Ok(raw) = std::fs::read_to_string(&p) {
        if let Ok(cfg) = serde_json::from_str::<PetBehaviorConfig>(&raw) {
            return cfg;
        }
    }
    PetBehaviorConfig::default()
}

pub fn save_pet_behavior(cfg: &PetBehaviorConfig) -> Result<(), String> {
    save_json_atomic(&user_data_dir().join("pet-behavior.json"), cfg)
        .map_err(|e| format!("保存行为设置失败: {e}"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PetGrowthData {
    pub version: i64,
    pub first_seen: String,
    pub days_seen: Vec<String>,
    pub days_total: i64,
    pub tasks_done: i64,
    pub pets: i64,
    pub waiting_jumps: i64,
    pub last_milestone_shown: i64,
}

impl PetGrowthData {
    fn new(today: &str) -> Self {
        Self {
            version: 1,
            first_seen: today.to_string(),
            days_seen: vec![today.to_string()],
            days_total: 1,
            tasks_done: 0,
            pets: 0,
            waiting_jumps: 0,
            last_milestone_shown: 0,
        }
    }
}

fn today_local_str() -> String {
    let now = Local::now();
    format!("{:04}-{:02}-{:02}", now.year(), now.month(), now.day())
}

pub fn load_pet_growth() -> PetGrowthData {
    let today = today_local_str();
    let p = user_data_dir().join("pet-growth.json");
    if let Ok(raw) = std::fs::read_to_string(&p) {
        if let Ok(mut g) = serde_json::from_str::<PetGrowthData>(&raw) {
            if g.version <= 0 {
                g.version = 1;
            }
            if g.first_seen.is_empty() {
                g.first_seen = today.clone();
            }
            if !g.days_seen.iter().any(|d| d == &today) {
                g.days_seen.push(today);
                g.days_total += 1;
                if g.days_seen.len() > MAX_DAYS_SEEN {
                    let drop_n = g.days_seen.len() - MAX_DAYS_SEEN;
                    g.days_seen.drain(0..drop_n);
                }
                let _ = save_pet_growth(&g);
            }
            return g;
        }
    }
    let g = PetGrowthData::new(&today);
    let _ = save_pet_growth(&g);
    g
}

fn save_pet_growth(g: &PetGrowthData) -> Result<(), String> {
    save_json_atomic(&user_data_dir().join("pet-growth.json"), g)
        .map_err(|e| format!("保存成长数据失败: {e}"))
}

#[derive(Debug, Clone)]
struct ConvTrack {
    is_thinking: bool,
    thinking_started_at: i64,
    last_done_counted_at: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DoneEvent {
    pub id: String,
    pub app_id: String,
    pub app_label: String,
    pub entrypoint: String,
    pub title: String,
    /// One-line digest of the AI's last reply in this turn ("" when unknown).
    pub summary: String,
    pub duration_ms: i64,
}

fn default_app_label(app_id: &str) -> &str {
    match app_id {
        "agy" => "Antigravity",
        "codex" => "Codex",
        "claude" => "Claude",
        "claude-desktop" => "Claude Desktop",
        other => other,
    }
}

#[derive(Debug, Clone, Default)]
struct DndQueue {
    done_count: usize,
    notice_ids: HashSet<String>,
    notice_latest: Option<String>,
    cleanup_latest: Option<String>,
    milestone_day: Option<i64>,
}

impl DndQueue {
    fn total_count(&self) -> usize {
        self.done_count
            + usize::from(self.notice_latest.is_some())
            + usize::from(self.cleanup_latest.is_some())
            + usize::from(self.milestone_day.is_some())
    }

    fn is_empty(&self) -> bool {
        self.total_count() == 0
    }

    fn clear(&mut self) {
        self.done_count = 0;
        self.notice_ids.clear();
        self.notice_latest = None;
        self.cleanup_latest = None;
        self.milestone_day = None;
    }

    fn build_digest_text(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        if self.done_count > 0 {
            parts.push(format!("{} 个任务完成", self.done_count));
        }
        if self.notice_latest.is_some() {
            parts.push("1 次额度预热".to_string());
        }
        if self.cleanup_latest.is_some() {
            parts.push("1 条磁盘清理建议".to_string());
        }
        if let Some(day) = self.milestone_day {
            parts.push(format!("陪伴第 {day} 天纪念"));
        }
        Some(format!("刚才有 {}", parts.join("、")))
    }
}

pub struct PetRuntimeState {
    pub current_state: String,
    pub state_since: i64,
    pub candidate_state: Option<String>,
    pub candidate_since: i64,
    pub done_until: i64,
    pub active_done_event: Option<DoneEvent>,
    done_seq: u64,
    conv_tracks: HashMap<String, ConvTrack>,
    consecutive_errors: u32,
    pub manual_dnd_until: Option<i64>,
    was_dnd_active: bool,
    last_dnd_reason: Option<String>,
    dnd_queue: DndQueue,
    pending_digest: Option<String>,
    digest_ready_at: i64,
    last_seen_notice_id: Option<String>,
    last_seen_cleanup_text: Option<String>,
    pub growth: Option<PetGrowthData>,
    growth_date: String,
    pets_today: i64,
    last_pet_event_at: i64,
    pending_milestone: Option<i64>,
    milestone_checked_today: bool,
    pub snap_edge: Option<String>,
    pub auto_hidden: bool,
}

impl Default for PetRuntimeState {
    fn default() -> Self {
        Self::new()
    }
}

impl PetRuntimeState {
    pub fn new() -> Self {
        Self {
            current_state: "idle".to_string(),
            state_since: now_ms(),
            candidate_state: None,
            candidate_since: 0,
            done_until: 0,
            active_done_event: None,
            done_seq: 0,
            conv_tracks: HashMap::new(),
            consecutive_errors: 0,
            manual_dnd_until: None,
            was_dnd_active: false,
            last_dnd_reason: None,
            dnd_queue: DndQueue::default(),
            pending_digest: None,
            digest_ready_at: 0,
            last_seen_notice_id: None,
            last_seen_cleanup_text: None,
            growth: None,
            growth_date: String::new(),
            pets_today: 0,
            last_pet_event_at: 0,
            pending_milestone: None,
            milestone_checked_today: false,
            snap_edge: None,
            auto_hidden: false,
        }
    }

    fn ensure_growth(&mut self) -> &mut PetGrowthData {
        let today = today_local_str();
        if self.growth.is_none() || self.growth_date != today {
            if self.growth_date != today {
                self.pets_today = 0;
                self.milestone_checked_today = false;
                self.growth_date = today;
            }
            self.growth = Some(load_pet_growth());
        }
        self.growth.as_mut().unwrap()
    }

    pub fn set_manual_dnd(&mut self, mode: &str) -> Value {
        let now = now_ms();
        match mode {
            "30m" => {
                self.manual_dnd_until = Some(now + 30 * 60 * 1000);
            }
            "60m" | "1h" => {
                self.manual_dnd_until = Some(now + 60 * 60 * 1000);
            }
            "morning" => {
                let local_now = Local::now();
                let mut target_date = local_now.date_naive();
                let nine_am = NaiveTime::from_hms_opt(9, 0, 0).unwrap();
                if local_now.time() >= nine_am {
                    target_date = target_date.succ_opt().unwrap_or(target_date);
                }
                let dt = target_date.and_time(nine_am);
                let ms = Local
                    .from_local_datetime(&dt)
                    .single()
                    .map(|d| d.timestamp_millis())
                    .unwrap_or(now + 12 * 3600 * 1000);
                self.manual_dnd_until = Some(ms);
            }
            "off" | "none" | "cancel" => {
                self.manual_dnd_until = None;
            }
            _ => {}
        }
        json!({
            "ok": true,
            "until": self.manual_dnd_until,
        })
    }

    pub fn record_pet_event(&mut self, kind: &str) -> Value {
        let now = now_ms();
        match kind {
            "petted" => {
                if self.last_pet_event_at > 0 && now - self.last_pet_event_at < PET_COOLDOWN_MS {
                    let g = self.ensure_growth().clone();
                    return json!({
                        "ok": true,
                        "counted": false,
                        "petsToday": self.pets_today,
                        "pets": g.pets,
                    });
                }
                self.last_pet_event_at = now;
                self.pets_today += 1;
                let g = self.ensure_growth();
                g.pets += 1;
                let g_clone = g.clone();
                let _ = save_pet_growth(&g_clone);
                json!({
                    "ok": true,
                    "counted": true,
                    "petsToday": self.pets_today,
                    "pets": g_clone.pets,
                })
            }
            "waitingJump" => {
                let g = self.ensure_growth();
                g.waiting_jumps += 1;
                let g_clone = g.clone();
                let _ = save_pet_growth(&g_clone);
                json!({
                    "ok": true,
                    "waitingJumps": g_clone.waiting_jumps,
                })
            }
            "digestShown" => {
                self.pending_digest = None;
                self.digest_ready_at = 0;
                self.dnd_queue.clear();
                json!({ "ok": true })
            }
            _ => json!({ "ok": false, "error": "unknown kind" }),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_summary(
        &mut self,
        conversations: &[Value],
        db_ok: bool,
        login_failed: bool,
        live_quota_failed: bool,
        pace: Option<&str>,
        used_percent: Option<f64>,
        idle_sec: Option<u64>,
        qns: Option<&str>,
        focus_assist: bool,
        notice: Value,
        cleanup_hint: Value,
        behavior: &PetBehaviorConfig,
    ) -> PetSummaryExtras {
        let now = now_ms();

        // 1. Track conversation transitions for doneEvent
        let mut newly_done: Option<DoneEvent> = None;
        let mut done_conv_key: Option<String> = None;
        for c in conversations {
            let app_id = c.get("appId").and_then(|v| v.as_str()).unwrap_or("app");
            let cid = c.get("id").and_then(|v| v.as_str()).unwrap_or("0");
            let key = format!("{app_id}:{cid}");
            let is_thinking = c.get("isThinking").and_then(|v| v.as_bool()).unwrap_or(false);
            let is_waiting = c
                .get("isWaitingAnswer")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let app_label = c
                .get("appLabel")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| default_app_label(app_id))
                .to_string();
            let entrypoint = c
                .get("entrypoint")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let title = c
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("任务")
                .to_string();
            let summary = c
                .get("lastReply")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();

            let entry = self.conv_tracks.entry(key.clone()).or_insert(ConvTrack {
                is_thinking: false,
                thinking_started_at: 0,
                last_done_counted_at: 0,
            });
            if is_thinking && !entry.is_thinking {
                entry.is_thinking = true;
                entry.thinking_started_at = now;
            } else if !is_thinking && entry.is_thinking {
                entry.is_thinking = false;
                if !is_waiting {
                    self.done_seq += 1;
                    let duration_ms = if entry.thinking_started_at > 0 {
                        (now - entry.thinking_started_at).max(0)
                    } else {
                        0
                    };
                    newly_done = Some(DoneEvent {
                        id: format!("{key}:{}", self.done_seq),
                        app_id: app_id.to_string(),
                        app_label,
                        entrypoint,
                        title,
                        summary,
                        duration_ms,
                    });
                    done_conv_key = Some(key);
                }
            }
        }

        if let Some(ev) = newly_done {
            self.active_done_event = Some(ev);
            self.done_until = now + DONE_DURATION_MS;
            if let Some(ref key) = done_conv_key {
                let should_count = self
                    .conv_tracks
                    .get(key)
                    .is_some_and(|t| now - t.last_done_counted_at >= DONE_GROWTH_DEDUP_MS);
                if should_count {
                    if let Some(t) = self.conv_tracks.get_mut(key) {
                        t.last_done_counted_at = now;
                    }
                    let g = self.ensure_growth();
                    g.tasks_done += 1;
                    let g_clone = g.clone();
                    let _ = save_pet_growth(&g_clone);
                }
            }
            self.dnd_queue.done_count += 1;
        } else if self.done_until > 0 && now >= self.done_until {
            self.done_until = 0;
            self.active_done_event = None;
        }

        // 2. Track consecutive request errors
        if !db_ok || live_quota_failed {
            self.consecutive_errors = self.consecutive_errors.saturating_add(1);
        } else {
            self.consecutive_errors = 0;
        }

        // 3. Determine raw candidate state by priority
        let any_waiting = conversations
            .iter()
            .any(|c| c.get("isWaitingAnswer").and_then(|v| v.as_bool()).unwrap_or(false));
        let any_thinking = conversations
            .iter()
            .any(|c| c.get("isThinking").and_then(|v| v.as_bool()).unwrap_or(false));
        let is_error = !db_ok || login_failed || self.consecutive_errors >= 3;
        let is_done = self.active_done_event.is_some() && now < self.done_until;
        let is_hungry =
            pace == Some("danger") || used_percent.is_some_and(|p| p >= 90.0);
        let sleep_threshold_sec = behavior.sleep_after_min.max(1) * 60;
        let is_sleeping = idle_sec.is_some_and(|s| s >= sleep_threshold_sec);

        let target_state = if any_waiting {
            "waiting"
        } else if is_error {
            "error"
        } else if is_done {
            "done"
        } else if any_thinking {
            "working"
        } else if is_hungry {
            "hungry"
        } else if is_sleeping {
            "sleeping"
        } else {
            "idle"
        };

        // 4. Apply debounce rules
        let immediate = matches!(target_state, "waiting" | "error" | "done")
            || (self.current_state == "sleeping" && !is_sleeping);
        if target_state == self.current_state {
            self.candidate_state = None;
            self.candidate_since = 0;
        } else if immediate {
            self.current_state = target_state.to_string();
            self.state_since = now;
            self.candidate_state = None;
            self.candidate_since = 0;
        } else if self.candidate_state.as_deref() == Some(target_state) {
            if now - self.candidate_since >= DEBOUNCE_MS {
                self.current_state = target_state.to_string();
                self.state_since = now;
                self.candidate_state = None;
                self.candidate_since = 0;
            }
        } else {
            self.candidate_state = Some(target_state.to_string());
            self.candidate_since = now;
        }

        // 5. Mood (worried if fast/danger pace or >= 70%)
        let pet_mood = if matches!(pace, Some("fast" | "danger"))
            || used_percent.is_some_and(|p| p >= 70.0)
        {
            Some("worried".to_string())
        } else {
            None
        };

        // 6. Growth & Milestone check
        let growth_snapshot = self.ensure_growth().clone();
        if !self.milestone_checked_today {
            self.milestone_checked_today = true;
            if let Some(&m) = MILESTONES
                .iter()
                .rev()
                .find(|&&m| growth_snapshot.days_total >= m && growth_snapshot.last_milestone_shown < m)
            {
                self.pending_milestone = Some(m);
                let g = self.ensure_growth();
                g.last_milestone_shown = m;
                let g_clone = g.clone();
                let _ = save_pet_growth(&g_clone);
            }
        }

        // 7. DND evaluation
        let (dnd_active, dnd_until, dnd_reason) =
            self.evaluate_dnd(now, qns, focus_assist, behavior);

        let mut out_notice = notice;
        let mut out_cleanup = cleanup_hint;
        let mut out_milestone = self.pending_milestone.take();

        if dnd_active {
            if let Some(nid) = out_notice.get("id").and_then(|v| v.as_str()) {
                if self.last_seen_notice_id.as_deref() != Some(nid) {
                    self.last_seen_notice_id = Some(nid.to_string());
                    self.dnd_queue.notice_ids.insert(nid.to_string());
                    if let Some(txt) = out_notice.get("text").and_then(|v| v.as_str()) {
                        self.dnd_queue.notice_latest = Some(txt.to_string());
                    }
                }
            }
            if let Some(ctxt) = out_cleanup.get("text").and_then(|v| v.as_str()) {
                if self.last_seen_cleanup_text.as_deref() != Some(ctxt) {
                    self.last_seen_cleanup_text = Some(ctxt.to_string());
                    self.dnd_queue.cleanup_latest = Some(ctxt.to_string());
                }
            }
            if let Some(m) = out_milestone.take() {
                self.dnd_queue.milestone_day = Some(m);
            }
            out_notice = Value::Null;
            out_cleanup = Value::Null;
            self.was_dnd_active = true;
            self.last_dnd_reason = dnd_reason.clone();
        } else {
            if self.was_dnd_active {
                self.was_dnd_active = false;
                if let Some(digest_txt) = self.dnd_queue.build_digest_text() {
                    self.pending_digest = Some(digest_txt);
                    self.digest_ready_at = if self.last_dnd_reason.as_deref() == Some("fullscreen") {
                        now + FULLSCREEN_DIGEST_DELAY_MS
                    } else {
                        now
                    };
                }
                self.last_dnd_reason = None;
            }
            // Clear done_count when not in DND so non-DND completions don't accumulate for a future DND exit
            if self.pending_digest.is_none() {
                self.dnd_queue.clear();
            }
        }

        let digest_out = if !dnd_active
            && self.pending_digest.is_some()
            && now >= self.digest_ready_at
        {
            self.pending_digest.clone()
        } else {
            None
        };

        let done_event_val = if self.active_done_event.is_some() && now < self.done_until {
            self.active_done_event
                .as_ref()
                .map(|ev| serde_json::to_value(ev).unwrap_or(Value::Null))
                .unwrap_or(Value::Null)
        } else {
            Value::Null
        };

        PetSummaryExtras {
            pet_state: self.current_state.clone(),
            pet_mood,
            pet_state_since: self.state_since,
            done_event: done_event_val,
            dnd: json!({
                "active": dnd_active,
                "until": dnd_until,
                "reason": dnd_reason,
                "queued": if dnd_active { self.dnd_queue.total_count() } else { 0 },
            }),
            digest: digest_out.map(Value::String).unwrap_or(Value::Null),
            growth: json!({
                "daysTotal": growth_snapshot.days_total,
                "petsToday": self.pets_today,
                "tasksDone": growth_snapshot.tasks_done,
                "pets": growth_snapshot.pets,
                "waitingJumps": growth_snapshot.waiting_jumps,
                "milestone": out_milestone,
            }),
            notice: out_notice,
            cleanup_hint: out_cleanup,
        }
    }

    fn evaluate_dnd(
        &mut self,
        now: i64,
        qns: Option<&str>,
        focus_assist: bool,
        behavior: &PetBehaviorConfig,
    ) -> (bool, Option<i64>, Option<String>) {
        if let Some(until) = self.manual_dnd_until {
            if now < until {
                return (true, Some(until), Some("manual".to_string()));
            }
            self.manual_dnd_until = None;
        }
        if behavior.dnd.fullscreen && is_qns_fullscreen(qns) {
            return (true, None, Some("fullscreen".to_string()));
        }
        if behavior.dnd.focus_assist && (focus_assist || is_qns_focus_assist(qns)) {
            return (true, None, Some("focusAssist".to_string()));
        }
        if let Some(ref sched) = behavior.dnd.schedule {
            if is_in_schedule(sched) {
                return (true, None, Some("schedule".to_string()));
            }
        }
        (false, None, None)
    }
}

pub struct PetSummaryExtras {
    pub pet_state: String,
    pub pet_mood: Option<String>,
    pub pet_state_since: i64,
    pub done_event: Value,
    pub dnd: Value,
    pub digest: Value,
    pub growth: Value,
    pub notice: Value,
    pub cleanup_hint: Value,
}

/// `qns` is SHQueryUserNotificationState. Only D3D fullscreen (3) and presentation mode (4)
/// count: QUNS_BUSY (2) is reported on some machines for hours with nothing fullscreen, which
/// held every bubble back. The pet does the same, plus its own geometry check (cc-pet.ps1).
fn is_qns_fullscreen(qns: Option<&str>) -> bool {
    let Some(s) = qns else { return false };
    let lower = s.trim().to_ascii_lowercase();
    matches!(lower.as_str(), "3" | "4" | "d3d" | "fullscreen" | "presentation")
}

fn is_qns_focus_assist(qns: Option<&str>) -> bool {
    let Some(s) = qns else { return false };
    let lower = s.trim().to_ascii_lowercase();
    matches!(lower.as_str(), "6" | "quiet_time" | "focus_assist" | "dnd")
}

fn is_in_schedule(sched: &DndSchedule) -> bool {
    let Ok(start) = NaiveTime::parse_from_str(sched.start.trim(), "%H:%M") else {
        return false;
    };
    let Ok(end) = NaiveTime::parse_from_str(sched.end.trim(), "%H:%M") else {
        return false;
    };
    let now = Local::now().time();
    if start <= end {
        now >= start && now < end
    } else {
        now >= start || now < end
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn done_event_carries_ai_identity() {
        let mut rt = PetRuntimeState::new();
        let behavior = PetBehaviorConfig::default();

        let thinking = vec![json!({
            "id": "conv-1",
            "appId": "codex",
            "appLabel": "Codex",
            "entrypoint": "cli",
            "title": "修复登录",
            "isThinking": true,
            "isWaitingAnswer": false
        })];
        let _ = rt.evaluate_summary(&thinking, true, false, false, None, None, None, None, false, Value::Null, Value::Null, &behavior);

        let finished = vec![json!({
            "id": "conv-1",
            "appId": "codex",
            "appLabel": "Codex",
            "entrypoint": "cli",
            "title": "修复登录",
            "lastReply": "登录失败的原因是 token 过期，已加自动刷新。",
            "isThinking": false,
            "isWaitingAnswer": false
        })];
        let out = rt.evaluate_summary(&finished, true, false, false, None, None, None, None, false, Value::Null, Value::Null, &behavior);

        assert_eq!(out.pet_state, "done");
        assert_eq!(out.done_event.get("appId").and_then(|v| v.as_str()), Some("codex"));
        assert_eq!(out.done_event.get("appLabel").and_then(|v| v.as_str()), Some("Codex"));
        assert_eq!(out.done_event.get("entrypoint").and_then(|v| v.as_str()), Some("cli"));
        assert_eq!(out.done_event.get("title").and_then(|v| v.as_str()), Some("修复登录"));
        assert_eq!(
            out.done_event.get("summary").and_then(|v| v.as_str()),
            Some("登录失败的原因是 token 过期，已加自动刷新。")
        );
    }

    #[test]
    fn busy_notification_state_is_not_fullscreen_dnd() {
        let mut rt = PetRuntimeState::new();
        let behavior = PetBehaviorConfig::default();
        let now = 1_800_000_000_000;

        for busy in ["2", "busy"] {
            let (active, _, reason) = rt.evaluate_dnd(now, Some(busy), false, &behavior);
            assert!(!active, "qns={busy} must not turn on do-not-disturb (reason {reason:?})");
        }
        for full in ["3", "4"] {
            let (active, _, reason) = rt.evaluate_dnd(now, Some(full), false, &behavior);
            assert!(active, "qns={full} is fullscreen");
            assert_eq!(reason.as_deref(), Some("fullscreen"));
        }
    }
}
