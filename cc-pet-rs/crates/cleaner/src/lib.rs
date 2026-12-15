pub mod deleter;
pub mod rules;
pub mod safety;
pub mod scanner;
pub mod types;

use crate::deleter::execute_delete;
use crate::rules::{appdata, describe_rules};
use crate::scanner::{scan_duplicates, scan_projects, scan_rules};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN, THREAD_MODE_BACKGROUND_END,
};

pub use types::*;

pub type CleanerEventCb = Arc<dyn Fn(&str, Value) + Send + Sync>;

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn format_gb_short(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.0} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    }
}

pub struct CleanerManager {
    data_dir: PathBuf,
    on_event: CleanerEventCb,
    active_scan_cancel: Mutex<Option<(String, CancellationToken)>>,
    active_delete: Mutex<bool>,
    last_scan: Mutex<Option<ScanResult>>,
    settings: Mutex<CleanupSettings>,
    history: Mutex<Vec<CleanupHistoryEntry>>,
    patrol_reclaimable: Mutex<Option<u64>>,
}

impl CleanerManager {
    pub fn new(on_event: CleanerEventCb) -> Self {
        let data_dir = appdata().join("cc-pet");
        let settings = std::fs::read_to_string(data_dir.join("cleanup-settings.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let history = std::fs::read_to_string(data_dir.join("cleanup-history.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        Self {
            data_dir,
            on_event,
            active_scan_cancel: Mutex::new(None),
            active_delete: Mutex::new(false),
            last_scan: Mutex::new(None),
            settings: Mutex::new(settings),
            history: Mutex::new(history),
            patrol_reclaimable: Mutex::new(None),
        }
    }

    fn settings_path(&self) -> PathBuf {
        self.data_dir.join("cleanup-settings.json")
    }

    fn history_path(&self) -> PathBuf {
        self.data_dir.join("cleanup-history.json")
    }

    fn audit_log_path(&self) -> PathBuf {
        self.data_dir.join("cleanup-log.jsonl")
    }

    pub fn get_rules(&self) -> Value {
        json!({ "rules": describe_rules() })
    }

    pub fn get_settings(&self) -> CleanupSettings {
        self.settings.lock().unwrap().clone()
    }

    pub fn set_settings(&self, patch: &Value) -> Result<CleanupSettings, String> {
        let mut current = self.settings.lock().unwrap();
        let mut s = current.clone();
        if let Some(arr) = patch.get("projectRoots").and_then(|v| v.as_array()) {
            s.project_roots = arr
                .iter()
                .filter_map(|x| x.as_str().map(|st| st.trim().to_string()))
                .filter(|st| !st.is_empty())
                .collect();
        }
        if let Some(arr) = patch.get("duplicateRoots").and_then(|v| v.as_array()) {
            s.duplicate_roots = arr
                .iter()
                .filter_map(|x| x.as_str().map(|st| st.trim().to_string()))
                .filter(|st| !st.is_empty())
                .collect();
        }
        if let Some(ms) = patch.get("minDuplicateSize").and_then(|v| v.as_u64()) {
            s.min_duplicate_size = ms.max(1024);
        }
        if let Some(pe) = patch.get("patrolEnabled").and_then(|v| v.as_bool()) {
            s.patrol_enabled = pe;
        }
        if let Some(pt) = patch.get("patrolThresholdBytes").and_then(|v| v.as_u64()) {
            s.patrol_threshold_bytes = pt;
        }
        if let Some(su) = patch.get("snoozeUntil").and_then(|v| v.as_i64()) {
            s.snooze_until = su;
        }
        cc_pet_core::save_json_atomic(&self.settings_path(), &s)
            .map_err(|e| format!("保存清理设置失败: {e}"))?;
        *current = s.clone();
        Ok(s)
    }

    pub fn snooze_patrol_24h(&self) -> Result<(), String> {
        let until = now_ms() + 24 * 3600 * 1000;
        self.set_settings(&json!({ "snoozeUntil": until })).map(|_| ())
    }

    pub fn get_cleanup_hint(&self) -> Option<Value> {
        let s = self.get_settings();
        if !s.patrol_enabled || now_ms() < s.snooze_until {
            return None;
        }
        let bytes = (*self.patrol_reclaimable.lock().unwrap())?;
        if bytes >= s.patrol_threshold_bytes {
            Some(json!({
                "reclaimableBytes": bytes,
                "text": format!("可以清理 {}", format_gb_short(bytes)),
            }))
        } else {
            None
        }
    }

    pub fn get_history(&self) -> Vec<CleanupHistoryEntry> {
        self.history.lock().unwrap().clone()
    }

    fn record_history(&self, res: &DeleteJobResult) {
        let mut h = self.history.lock().unwrap();
        h.insert(
            0,
            CleanupHistoryEntry {
                timestamp: now_ms(),
                dry_run: res.dry_run,
                freed_bytes: res.freed_bytes,
                deleted_count: res.deleted_count,
                skipped_count: res.skipped_count,
            },
        );
        h.truncate(20);
        let cloned = h.clone();
        drop(h);
        let _ = std::fs::create_dir_all(&self.data_dir);
        if let Ok(raw) = serde_json::to_string_pretty(&cloned) {
            let _ = std::fs::write(self.history_path(), raw);
        }
    }

    pub fn start_scan(
        self: &Arc<Self>,
        kind: &str,
        roots: Option<Vec<String>>,
        min_size: Option<u64>,
    ) -> Value {
        let scan_id = format!("scan-{}", now_ms());
        let cancel = CancellationToken::new();
        {
            let mut active = self.active_scan_cancel.lock().unwrap();
            if active.is_some() {
                return json!({ "ok": false, "error": "已有扫描在进行" });
            }
            *active = Some((scan_id.clone(), cancel.clone()));
        }

        let kind_s = kind.to_string();
        let mgr = Arc::clone(self);
        let sid = scan_id.clone();

        tokio::task::spawn_blocking(move || {
            let last_ev = Arc::new(Mutex::new(0i64));
            let mgr_p = Arc::clone(&mgr);
            let sid_p = sid.clone();
            let cb: scanner::ProgressCb = Arc::new(move |k, checked, bytes| {
                let n = now_ms();
                if let Ok(mut le) = last_ev.lock() {
                    if n - *le >= 100 {
                        *le = n;
                        (mgr_p.on_event)(
                            "cleanup-progress",
                            json!({
                                "scanId": sid_p,
                                "kind": k,
                                "checkedFiles": checked,
                                "foundBytes": bytes,
                            }),
                        );
                    }
                }
            });

            let settings = mgr.get_settings();
            let res = match kind_s.as_str() {
                "rules" => scan_rules(&cancel, cb),
                "projects" => {
                    let r = roots.unwrap_or(settings.project_roots);
                    scan_projects(&r, &cancel, cb)
                }
                "duplicates" => {
                    let r = roots.unwrap_or(settings.duplicate_roots);
                    let ms = min_size.unwrap_or(settings.min_duplicate_size);
                    scan_duplicates(&r, ms, &cancel, cb)
                }
                other => Err(format!("未知扫描类型: {other}")),
            };

            *mgr.active_scan_cancel.lock().unwrap() = None;

            match res {
                Ok(mut sr) => {
                    sr.scan_id = sid.clone();
                    let summary = json!({
                        "ok": true,
                        "scanId": sr.scan_id,
                        "kind": sr.kind,
                        "scannedAt": sr.scanned_at,
                        "totalBytes": sr.total_bytes,
                        "totalCount": sr.total_count,
                        "groups": sr.groups,
                    });
                    if sr.kind == "rules" {
                        let safe_bytes: u64 = sr
                            .groups
                            .iter()
                            .filter(|g| g.default_checked)
                            .map(|g| g.total_bytes)
                            .sum();
                        *mgr.patrol_reclaimable.lock().unwrap() = Some(safe_bytes);
                    }
                    *mgr.last_scan.lock().unwrap() = Some(sr);
                    (mgr.on_event)("cleanup-scan-done", summary);
                }
                Err(err) => {
                    (mgr.on_event)(
                        "cleanup-scan-done",
                        json!({
                            "ok": false,
                            "scanId": sid,
                            "kind": kind_s,
                            "error": err,
                        }),
                    );
                }
            }
        });

        json!({ "ok": true, "scanId": scan_id })
    }

    pub fn cancel_scan(&self, scan_id: Option<&str>) -> Value {
        let guard = self.active_scan_cancel.lock().unwrap();
        if let Some((ref active_id, ref token)) = *guard {
            if scan_id.is_none_or(|id| id == active_id) {
                token.cancel();
                return json!({ "ok": true });
            }
        }
        json!({ "ok": false, "error": "未找到进行中的扫描" })
    }

    pub fn get_result(
        &self,
        scan_id: Option<&str>,
        group_id: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Value {
        let guard = self.last_scan.lock().unwrap();
        let Some(ref sr) = *guard else {
            return json!({ "ok": false, "error": "暂无扫描结果" });
        };
        if let Some(sid) = scan_id {
            if sid != sr.scan_id {
                return json!({ "ok": false, "error": "扫描结果已过期" });
            }
        }
        if let Some(gid) = group_id {
            let Some(grp) = sr.groups.iter().find(|g| g.id == gid) else {
                return json!({ "ok": false, "error": "未找到分组" });
            };
            let lim = if limit == 0 { 50 } else { limit.min(500) };
            let slice: Vec<&ScannedItem> = grp.items.iter().skip(offset).take(lim).collect();
            return json!({
                "ok": true,
                "scanId": sr.scan_id,
                "groupId": gid,
                "total": grp.items.len(),
                "offset": offset,
                "limit": lim,
                "items": slice,
            });
        }

        let lim = if limit == 0 { 50 } else { limit.min(500) };
        let groups_with_top: Vec<Value> = sr
            .groups
            .iter()
            .map(|g| {
                let mut gv = serde_json::to_value(g).unwrap();
                let top_items: Vec<&ScannedItem> = g.items.iter().skip(offset).take(lim).collect();
                if let Some(obj) = gv.as_object_mut() {
                    obj.insert("items".to_string(), serde_json::to_value(&top_items).unwrap());
                }
                gv
            })
            .collect();

        json!({
            "ok": true,
            "scanId": sr.scan_id,
            "kind": sr.kind,
            "scannedAt": sr.scanned_at,
            "totalBytes": sr.total_bytes,
            "totalCount": sr.total_count,
            "groups": groups_with_top,
        })
    }

    pub fn start_delete(
        self: &Arc<Self>,
        scan_id: &str,
        selections: Vec<DeleteSelection>,
        dry_run: bool,
    ) -> Value {
        let scan_snapshot = {
            let guard = self.last_scan.lock().unwrap();
            let Some(ref sr) = *guard else {
                return json!({ "ok": false, "error": "暂无扫描结果" });
            };
            if sr.scan_id != scan_id {
                return json!({ "ok": false, "error": "扫描结果已过期，请重新扫描" });
            }
            sr.clone()
        };

        if let Err(err) = deleter::resolve_selections(&scan_snapshot, &selections) {
            return json!({ "ok": false, "error": err });
        }

        {
            let mut active = self.active_delete.lock().unwrap();
            if *active {
                return json!({ "ok": false, "error": "已有清理任务在进行" });
            }
            *active = true;
        }

        let job_id = format!("job-{}", now_ms());
        let jid = job_id.clone();
        let mgr = Arc::clone(self);
        let cancel = CancellationToken::new();

        tokio::task::spawn_blocking(move || {
            let last_ev = Arc::new(Mutex::new(0i64));
            let mgr_p = Arc::clone(&mgr);
            let jid_p = jid.clone();
            let cb: deleter::DeleteProgressCb = Arc::new(move |done, total, freed| {
                let n = now_ms();
                if let Ok(mut le) = last_ev.lock() {
                    if n - *le >= 100 || done == total {
                        *le = n;
                        (mgr_p.on_event)(
                            "cleanup-delete-progress",
                            json!({
                                "jobId": jid_p,
                                "done": done,
                                "total": total,
                                "freedBytes": freed,
                            }),
                        );
                    }
                }
            });

            let res = execute_delete(
                &scan_snapshot,
                &selections,
                dry_run,
                &mgr.audit_log_path(),
                &jid,
                &cancel,
                cb,
            );

            *mgr.active_delete.lock().unwrap() = false;

            match res {
                Ok(job_res) => {
                    if !dry_run {
                        mgr.record_history(&job_res);
                    }
                    (mgr.on_event)(
                        "cleanup-delete-done",
                        serde_json::to_value(&job_res).unwrap(),
                    );
                }
                Err(e) => {
                    (mgr.on_event)(
                        "cleanup-delete-done",
                        json!({ "ok": false, "jobId": jid, "error": e }),
                    );
                }
            }
        });

        json!({ "ok": true, "jobId": job_id })
    }

    pub fn start_patrol(self: &Arc<Self>) {
        let mgr = Arc::clone(self);
        tokio::spawn(async move {
            // First patrol 2 minutes after boot, then every 6 hours
            tokio::time::sleep(Duration::from_secs(120)).await;
            let mut interval = tokio::time::interval(Duration::from_secs(6 * 3600));
            loop {
                interval.tick().await;
                let settings = mgr.get_settings();
                if !settings.patrol_enabled || now_ms() < settings.snooze_until {
                    continue;
                }
                if mgr.active_scan_cancel.lock().unwrap().is_some() {
                    continue;
                }
                let m = Arc::clone(&mgr);
                let _ = tokio::task::spawn_blocking(move || {
                    unsafe {
                        let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
                    }
                    let cancel = CancellationToken::new();
                    let noop: scanner::ProgressCb = Arc::new(|_, _, _| {});
                    if let Ok(sr) = scan_rules(&cancel, noop) {
                        let safe_bytes: u64 = sr
                            .groups
                            .iter()
                            .filter(|g| g.default_checked)
                            .map(|g| g.total_bytes)
                            .sum();
                        *m.patrol_reclaimable.lock().unwrap() = Some(safe_bytes);
                        if safe_bytes >= settings.patrol_threshold_bytes {
                            (m.on_event)(
                                "cleanup-patrol",
                                json!({
                                    "reclaimableBytes": safe_bytes,
                                    "text": format!("可以清理 {}", format_gb_short(safe_bytes)),
                                }),
                            );
                        }
                    }
                    unsafe {
                        let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END);
                    }
                })
                .await;
            }
        });
    }
}
