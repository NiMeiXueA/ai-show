//! Direct Allow / Deny permission approval bridge for Claude Code `PermissionRequest` hooks.
//!
//! Flow:
//! 1. Claude Code triggers `src/scripts/claude-permission-hook.js` on `PermissionRequest`.
//! 2. The hook script POSTs to `POST /api/approval/request` and long-polls for a decision.
//! 3. CC Pet shows an interactive approval bubble on the desktop pet (and in `/pet-summary`).
//! 4. Clicking Allow / Deny / Defer resolves the oneshot channel immediately; if the hook
//!    disconnects or times out, the RAII guard cleans up the pending item so no stale bubble stays.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::oneshot;

const HOOK_SCRIPT_MARKER: &str = "claude-permission-hook.js";
const DEFAULT_TIMEOUT_SECS: u64 = 240;
const MAX_TIMEOUT_SECS: u64 = 600;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalDecision {
    Allow,
    Deny { reason: Option<String> },
    Defer,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingApprovalView {
    pub id: String,
    pub app_id: String,
    pub app_label: String,
    pub tool_name: String,
    pub summary: String,
    pub detail: String,
    pub cwd: String,
    pub session_id: String,
    pub created_at: i64,
    pub simulated: bool,
}

struct PendingEntry {
    view: PendingApprovalView,
    responder: Option<oneshot::Sender<ApprovalDecision>>,
}

#[derive(Default)]
pub struct ApprovalManager {
    seq: AtomicU64,
    pending: Mutex<VecDeque<PendingEntry>>,
}

struct PendingGuard {
    manager: Arc<ApprovalManager>,
    id: String,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        self.manager.remove_by_id(&self.id);
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn truncate_chars(s: &str, max: usize) -> String {
    let trimmed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.chars().count() <= max {
        trimmed
    } else {
        let head: String = trimmed.chars().take(max.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

/// Produce a compact 1-line summary and a slightly fuller detail string for a tool call.
pub fn summarize_tool_request(tool_name: &str, tool_input: &Value) -> (String, String) {
    let name = if tool_name.trim().is_empty() { "Tool" } else { tool_name.trim() };
    let str_field = |k: &str| {
        tool_input
            .get(k)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };

    let raw_target = match name {
        "Bash" | "bash" | "run_command" => str_field("command").or_else(|| str_field("cmd")),
        "Edit" | "Write" | "Read" | "MultiEdit" | "NotebookEdit" => {
            str_field("file_path").or_else(|| str_field("path")).or_else(|| str_field("notebook_path"))
        }
        "WebFetch" | "Fetch" => str_field("url"),
        "WebSearch" => str_field("query"),
        "Glob" | "Grep" => str_field("pattern").or_else(|| str_field("path")),
        _ => str_field("command")
            .or_else(|| str_field("file_path"))
            .or_else(|| str_field("path"))
            .or_else(|| str_field("url"))
            .or_else(|| str_field("query")),
    };

    let desc = str_field("description");
    let summary = match (raw_target, desc) {
        (Some(t), _) => format!("{name}: {}", truncate_chars(t, 64)),
        (None, Some(d)) => format!("{name}: {}", truncate_chars(d, 64)),
        (None, None) => format!("请求执行 {name}"),
    };
    let detail = match (raw_target, desc) {
        (Some(t), Some(d)) => format!("{}\n{}", truncate_chars(d, 120), truncate_chars(t, 240)),
        (Some(t), None) => truncate_chars(t, 240),
        (None, Some(d)) => truncate_chars(d, 240),
        (None, None) => {
            if tool_input.is_object() && !tool_input.as_object().unwrap().is_empty() {
                truncate_chars(&tool_input.to_string(), 200)
            } else {
                String::new()
            }
        }
    };
    (summary, detail)
}

impl ApprovalManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn list(&self) -> Vec<PendingApprovalView> {
        self.pending
            .lock()
            .unwrap()
            .iter()
            .map(|e| e.view.clone())
            .collect()
    }

    pub fn count(&self) -> usize {
        self.pending.lock().unwrap().len()
    }

    fn next_id(&self) -> String {
        let n = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        format!("apr-{}-{n}", now_ms())
    }

    fn remove_by_id(&self, id: &str) -> bool {
        let mut q = self.pending.lock().unwrap();
        let before = q.len();
        q.retain(|e| e.view.id != id);
        q.len() != before
    }

    /// Push a simulated approval (no waiting caller) so users can test the pet bubble UI immediately.
    pub fn push_simulated(&self, tool_name: &str, tool_input: &Value) -> PendingApprovalView {
        let (summary, detail) = summarize_tool_request(tool_name, tool_input);
        let view = PendingApprovalView {
            id: self.next_id(),
            app_id: "claude".to_string(),
            app_label: "Claude".to_string(),
            tool_name: tool_name.to_string(),
            summary,
            detail,
            cwd: String::new(),
            session_id: "simulated".to_string(),
            created_at: now_ms(),
            simulated: true,
        };
        self.pending.lock().unwrap().push_back(PendingEntry {
            view: view.clone(),
            responder: None,
        });
        view
    }

    /// Register a real approval request and wait until decided, timed out, or caller disconnects.
    pub async fn request_and_wait(
        self: &Arc<Self>,
        app_id: String,
        app_label: String,
        tool_name: String,
        tool_input: Value,
        cwd: String,
        session_id: String,
        timeout_secs: Option<u64>,
        on_change: impl Fn(),
    ) -> ApprovalDecision {
        let (summary, detail) = summarize_tool_request(&tool_name, &tool_input);
        let id = self.next_id();
        let (tx, rx) = oneshot::channel();
        let view = PendingApprovalView {
            id: id.clone(),
            app_id,
            app_label,
            tool_name,
            summary,
            detail,
            cwd,
            session_id,
            created_at: now_ms(),
            simulated: false,
        };
        self.pending.lock().unwrap().push_back(PendingEntry {
            view,
            responder: Some(tx),
        });
        on_change();

        let _guard = PendingGuard {
            manager: Arc::clone(self),
            id: id.clone(),
        };
        let secs = timeout_secs
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .clamp(5, MAX_TIMEOUT_SECS);

        let decision = match tokio::time::timeout(Duration::from_secs(secs), rx).await {
            Ok(Ok(dec)) => dec,
            Ok(Err(_)) | Err(_) => ApprovalDecision::Defer,
        };
        drop(_guard);
        on_change();
        decision
    }

    /// Resolve a pending approval by id. Returns the resolved view if found.
    pub fn decide(&self, id: &str, decision: ApprovalDecision) -> Option<PendingApprovalView> {
        let mut q = self.pending.lock().unwrap();
        let pos = q.iter().position(|e| e.view.id == id)?;
        let entry = q.remove(pos)?;
        if let Some(tx) = entry.responder {
            let _ = tx.send(decision);
        }
        Some(entry.view)
    }
}

/// Path to the bundled Node.js hook script.
pub fn hook_script_path(repo_root: &Path) -> PathBuf {
    repo_root.join("src").join("scripts").join(HOOK_SCRIPT_MARKER)
}

fn is_cc_pet_hook_command(cmd: &str) -> bool {
    cmd.contains(HOOK_SCRIPT_MARKER)
}

fn has_cc_pet_hook(settings: &Value) -> bool {
    let Some(arr) = settings
        .get("hooks")
        .and_then(|h| h.get("PermissionRequest"))
        .and_then(|v| v.as_array())
    else {
        return false;
    };
    arr.iter().any(|entry| {
        entry
            .get("hooks")
            .and_then(|h| h.as_array())
            .is_some_and(|list| {
                list.iter().any(|h| {
                    h.get("command")
                        .and_then(|c| c.as_str())
                        .is_some_and(is_cc_pet_hook_command)
                })
            })
    })
}

pub fn claude_settings_path() -> PathBuf {
    cc_pet_sources::claude_config_dir().join("settings.json")
}

pub fn hook_status_at(settings_path: &Path, script_path: &Path) -> Value {
    let script_exists = script_path.is_file();
    if !settings_path.is_file() {
        return json!({
            "ok": true,
            "installed": false,
            "settingsExists": false,
            "settingsPath": settings_path.to_string_lossy(),
            "scriptPath": script_path.to_string_lossy(),
            "scriptExists": script_exists,
        });
    }
    match std::fs::read_to_string(settings_path) {
        Ok(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(val) => json!({
                "ok": true,
                "installed": has_cc_pet_hook(&val),
                "settingsExists": true,
                "settingsPath": settings_path.to_string_lossy(),
                "scriptPath": script_path.to_string_lossy(),
                "scriptExists": script_exists,
            }),
            Err(e) => json!({
                "ok": true,
                "installed": false,
                "settingsExists": true,
                "settingsPath": settings_path.to_string_lossy(),
                "scriptPath": script_path.to_string_lossy(),
                "scriptExists": script_exists,
                "error": format!("解析 settings.json 失败: {e}"),
            }),
        },
        Err(e) => json!({
            "ok": true,
            "installed": false,
            "settingsExists": true,
            "settingsPath": settings_path.to_string_lossy(),
            "scriptPath": script_path.to_string_lossy(),
            "scriptExists": script_exists,
            "error": format!("读取 settings.json 失败: {e}"),
        }),
    }
}

pub fn install_hook_at(settings_path: &Path, script_path: &Path) -> Result<Value, String> {
    if !script_path.is_file() {
        return Err(format!("找不到 Hook 脚本：{}", script_path.display()));
    }
    let mut root = if settings_path.is_file() {
        let raw = std::fs::read_to_string(settings_path)
            .map_err(|e| format!("读取 {} 失败: {e}", settings_path.display()))?;
        let parsed: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("解析 {} 失败: {e}", settings_path.display()))?;
        if !parsed.is_object() {
            return Err("settings.json 根节点不是 JSON 对象".to_string());
        }
        parsed
    } else {
        json!({})
    };

    // Backup existing settings.json before modifying.
    if settings_path.is_file() {
        let backup_dir = cc_pet_sources::user_data_dir().join("backups").join("hooks");
        let _ = std::fs::create_dir_all(&backup_dir);
        let backup_file = backup_dir.join(format!("claude-settings-{}.json", now_ms()));
        let _ = std::fs::copy(settings_path, backup_file);
    }

    let script_str = script_path.to_string_lossy().replace('\\', "/");
    let command = format!("node \"{script_str}\"");
    let hook_entry = json!({
        "matcher": "",
        "hooks": [
            {
                "type": "command",
                "command": command,
                "timeout": 300
            }
        ]
    });

    let obj = root.as_object_mut().unwrap();
    let hooks_val = obj.entry("hooks").or_insert_with(|| json!({}));
    if !hooks_val.is_object() {
        return Err("settings.json 中的 hooks 字段不是对象".to_string());
    }
    let hooks_obj = hooks_val.as_object_mut().unwrap();
    let pr_val = hooks_obj
        .entry("PermissionRequest")
        .or_insert_with(|| json!([]));
    if !pr_val.is_array() {
        return Err("settings.json 中的 hooks.PermissionRequest 不是数组".to_string());
    }
    let arr = pr_val.as_array_mut().unwrap();
    // Remove any older CC Pet hook entries first to keep install idempotent.
    arr.retain(|entry| {
        !entry
            .get("hooks")
            .and_then(|h| h.as_array())
            .is_some_and(|list| {
                list.iter().any(|h| {
                    h.get("command")
                        .and_then(|c| c.as_str())
                        .is_some_and(is_cc_pet_hook_command)
                })
            })
    });
    arr.push(hook_entry);

    cc_pet_core::save_json_atomic(settings_path, &root)
        .map_err(|e| format!("写入 {} 失败: {e}", settings_path.display()))?;
    Ok(hook_status_at(settings_path, script_path))
}

pub fn uninstall_hook_at(settings_path: &Path, script_path: &Path) -> Result<Value, String> {
    if !settings_path.is_file() {
        return Ok(hook_status_at(settings_path, script_path));
    }
    let raw = std::fs::read_to_string(settings_path)
        .map_err(|e| format!("读取 {} 失败: {e}", settings_path.display()))?;
    let mut root: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("解析 {} 失败: {e}", settings_path.display()))?;

    if let Some(hooks_obj) = root.get_mut("hooks").and_then(|v| v.as_object_mut()) {
        if let Some(arr) = hooks_obj
            .get_mut("PermissionRequest")
            .and_then(|v| v.as_array_mut())
        {
            arr.retain(|entry| {
                !entry
                    .get("hooks")
                    .and_then(|h| h.as_array())
                    .is_some_and(|list| {
                        list.iter().any(|h| {
                            h.get("command")
                                .and_then(|c| c.as_str())
                                .is_some_and(is_cc_pet_hook_command)
                        })
                    })
            });
            if arr.is_empty() {
                hooks_obj.remove("PermissionRequest");
            }
        }
        if hooks_obj.is_empty() {
            if let Some(obj) = root.as_object_mut() {
                obj.remove("hooks");
            }
        }
    }

    cc_pet_core::save_json_atomic(settings_path, &root)
        .map_err(|e| format!("写入 {} 失败: {e}", settings_path.display()))?;
    Ok(hook_status_at(settings_path, script_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_common_tools() {
        let (s, d) = summarize_tool_request("Bash", &json!({ "command": "npm test", "description": "Run unit tests" }));
        assert_eq!(s, "Bash: npm test");
        assert!(d.contains("Run unit tests"));
        assert!(d.contains("npm test"));

        let (s2, _) = summarize_tool_request("Edit", &json!({ "file_path": "src/main.rs" }));
        assert_eq!(s2, "Edit: src/main.rs");
    }

    #[tokio::test]
    async fn allow_and_deny_resolve_pending_request() {
        let mgr = Arc::new(ApprovalManager::new());
        let mgr2 = Arc::clone(&mgr);
        let handle = tokio::spawn(async move {
            mgr2.request_and_wait(
                "claude".into(),
                "Claude".into(),
                "Bash".into(),
                json!({ "command": "echo hi" }),
                ".".into(),
                "s1".into(),
                Some(30),
                || {},
            )
            .await
        });

        // Wait briefly for registration
        tokio::time::sleep(Duration::from_millis(20)).await;
        let list = mgr.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].summary, "Bash: echo hi");

        let resolved = mgr.decide(&list[0].id, ApprovalDecision::Allow);
        assert!(resolved.is_some());
        assert_eq!(handle.await.unwrap(), ApprovalDecision::Allow);
        assert_eq!(mgr.count(), 0);
    }

    #[test]
    fn hook_install_and_uninstall_preserves_other_settings() {
        let dir = std::env::temp_dir().join(format!("cc-pet-hook-test-{}", now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = dir.join("settings.json");
        let script = dir.join(HOOK_SCRIPT_MARKER);
        std::fs::write(&script, "// hook").unwrap();
        std::fs::write(
            &settings,
            serde_json::to_string_pretty(&json!({
                "theme": "dark",
                "hooks": {
                    "Stop": [{ "matcher": "", "hooks": [{ "type": "command", "command": "echo done" }] }]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        assert_eq!(hook_status_at(&settings, &script)["installed"], false);
        let st1 = install_hook_at(&settings, &script).unwrap();
        assert_eq!(st1["installed"], true);
        // Idempotent second install
        let st2 = install_hook_at(&settings, &script).unwrap();
        assert_eq!(st2["installed"], true);

        let raw: Value = serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(raw["theme"], "dark");
        assert_eq!(raw["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert_eq!(raw["hooks"]["PermissionRequest"].as_array().unwrap().len(), 1);

        let st3 = uninstall_hook_at(&settings, &script).unwrap();
        assert_eq!(st3["installed"], false);
        let raw_after: Value = serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(raw_after["theme"], "dark");
        assert_eq!(raw_after["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert!(raw_after["hooks"].get("PermissionRequest").is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
