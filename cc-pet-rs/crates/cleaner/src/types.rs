use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DeleteMode {
    Permanent,
    Recycle,
    EmptyRecycle,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    Safe,
    Confirm,
    UserFiles,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleDescriptor {
    pub id: String,
    pub category: String,
    pub title: String,
    pub description: String,
    pub delete_mode: DeleteMode,
    pub risk: RiskLevel,
    pub default_checked: bool,
    pub requires_admin: bool,
    pub available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScannedItem {
    pub id: String,
    pub path: String,
    pub size: u64,
    pub mtime_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ctime_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep_recommended: Option<bool>,
    #[serde(skip)]
    pub root_paths: Vec<PathBuf>,
    #[serde(skip)]
    pub is_reparse_point: bool,
    #[serde(skip)]
    pub is_dir: bool,
    #[serde(skip)]
    pub is_recycle_bin: bool,
    #[serde(skip)]
    pub content_hash: Option<[u8; 32]>,
    #[serde(skip)]
    pub file_id: Option<(u32, u32, u32)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScannedGroup {
    pub id: String,
    pub title: String,
    pub description: String,
    pub category: String,
    pub delete_mode: DeleteMode,
    pub risk: RiskLevel,
    pub default_checked: bool,
    pub requires_admin: bool,
    pub available: bool,
    pub total_bytes: u64,
    pub total_count: usize,
    pub skipped_locked: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_activity_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact_types: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reclaimable_bytes: Option<u64>,
    #[serde(skip)]
    pub items: Vec<ScannedItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanResult {
    pub scan_id: String,
    pub kind: String,
    pub scanned_at: i64,
    pub total_bytes: u64,
    pub total_count: usize,
    pub groups: Vec<ScannedGroup>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteSelection {
    pub group_id: String,
    #[serde(default)]
    pub all: bool,
    #[serde(default)]
    pub item_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedEntry {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteJobResult {
    pub ok: bool,
    pub job_id: String,
    pub dry_run: bool,
    pub freed_bytes: u64,
    pub deleted_count: usize,
    pub skipped_count: usize,
    pub skipped: Vec<SkippedEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupSettings {
    #[serde(default)]
    pub project_roots: Vec<String>,
    #[serde(default)]
    pub duplicate_roots: Vec<String>,
    #[serde(default = "default_min_dup_size")]
    pub min_duplicate_size: u64,
    #[serde(default = "default_patrol_enabled")]
    pub patrol_enabled: bool,
    #[serde(default = "default_patrol_threshold")]
    pub patrol_threshold_bytes: u64,
    #[serde(default)]
    pub snooze_until: i64,
}

fn default_min_dup_size() -> u64 {
    1024 * 1024
}
fn default_patrol_enabled() -> bool {
    true
}
fn default_patrol_threshold() -> u64 {
    5 * 1024 * 1024 * 1024
}

impl Default for CleanupSettings {
    fn default() -> Self {
        Self {
            project_roots: Vec::new(),
            duplicate_roots: Vec::new(),
            min_duplicate_size: default_min_dup_size(),
            patrol_enabled: default_patrol_enabled(),
            patrol_threshold_bytes: default_patrol_threshold(),
            snooze_until: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupHistoryEntry {
    pub timestamp: i64,
    pub dry_run: bool,
    pub freed_bytes: u64,
    pub deleted_count: usize,
    pub skipped_count: usize,
}
