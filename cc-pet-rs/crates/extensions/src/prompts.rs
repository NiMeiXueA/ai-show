//! Centralized management for user-level global prompt / rules files
//! (Claude Code `CLAUDE.md`, Codex `AGENTS.md`, Antigravity `AGENTS.md`) and reusable presets.
use crate::display_path;
use crate::targets::{self, Paths};
use crate::txn::FileChange;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptPreset {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub content: String,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromptStore {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    presets: Vec<PromptPreset>,
}

fn default_version() -> u32 {
    1
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveClientPromptRequest {
    pub client_id: String,
    pub content: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavePresetRequest {
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub content: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletePresetRequest {
    pub id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyPresetRequest {
    pub preset_id: String,
    pub client_ids: Vec<String>,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn store_path(p: &Paths) -> PathBuf {
    p.cc_pet_library_dir().join("prompts.json")
}

fn load_store(p: &Paths) -> PromptStore {
    let path = store_path(p);
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(store) = serde_json::from_str::<PromptStore>(&raw) {
            return store;
        }
    }
    PromptStore {
        version: 1,
        presets: Vec::new(),
    }
}

fn save_store(p: &Paths, store: &PromptStore) -> Result<(), String> {
    let path = store_path(p);
    cc_pet_core::save_json_atomic(&path, store)
        .map_err(|e| format!("保存提示词预设库失败，{e}"))
}

fn normalize_text(s: &str) -> String {
    s.replace("\r\n", "\n").trim().to_string()
}

pub fn list() -> Value {
    list_with(&Paths::detect())
}

pub fn list_with(paths: &Paths) -> Value {
    let clients = targets::clients(paths);
    let store = load_store(paths);

    let client_rows: Vec<Value> = clients
        .iter()
        .map(|c| {
            let file_path = c.primary_prompt_file();
            let file_name = file_path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "AGENTS.md".to_string());
            let exists = file_path.is_file();
            let mut content = String::new();
            let mut error: Option<String> = None;
            if exists {
                match fs::read_to_string(&file_path) {
                    Ok(raw) => content = raw.trim_start_matches('\u{feff}').to_string(),
                    Err(e) => error = Some(format!("读取失败：{e}")),
                }
            }
            let norm = normalize_text(&content);
            let matched = if !norm.is_empty() {
                store
                    .presets
                    .iter()
                    .find(|pr| normalize_text(&pr.content) == norm)
            } else {
                None
            };
            let line_count = if content.is_empty() {
                0
            } else {
                content.lines().count()
            };
            let char_count = content.chars().count();
            json!({
                "clientId": c.id,
                "clientName": c.name,
                "installed": c.installed(),
                "fileName": file_name,
                "path": display_path(&file_path),
                "exists": exists,
                "content": content,
                "lineCount": line_count,
                "charCount": char_count,
                "matchedPresetId": matched.map(|m| m.id.as_str()),
                "matchedPresetName": matched.map(|m| m.name.as_str()),
                "error": error,
            })
        })
        .collect();

    json!({
        "ok": true,
        "storePath": display_path(&store_path(paths)),
        "clients": client_rows,
        "presets": store.presets,
    })
}

pub fn save_client_prompt(req: &SaveClientPromptRequest) -> Result<Value, String> {
    save_client_prompt_with(&Paths::detect(), req)
}

pub fn save_client_prompt_with(paths: &Paths, req: &SaveClientPromptRequest) -> Result<Value, String> {
    let clients = targets::clients(paths);
    let client = clients
        .iter()
        .find(|c| c.id == req.client_id)
        .ok_or_else(|| format!("未知客户端：{}", req.client_id))?;

    let target_file = client.primary_prompt_file();
    let new_content = req.content.clone();
    let change = FileChange::prepare(&target_file, move |_| Ok(new_content))?;
    if !change.is_noop() {
        change.write(&paths.backups_dir())?;
    }
    Ok(list_with(paths))
}

pub fn save_preset(req: &SavePresetRequest) -> Result<Value, String> {
    save_preset_with(&Paths::detect(), req)
}

pub fn save_preset_with(paths: &Paths, req: &SavePresetRequest) -> Result<Value, String> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err("预设名称不能为空".to_string());
    }
    let mut store = load_store(paths);
    let now = now_ms();
    let id = req
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("preset-{now}"));

    if let Some(existing) = store.presets.iter_mut().find(|p| p.id == id) {
        existing.name = name.to_string();
        existing.description = req.description.trim().to_string();
        existing.content = req.content.clone();
        existing.updated_at = now;
    } else {
        store.presets.push(PromptPreset {
            id: id.clone(),
            name: name.to_string(),
            description: req.description.trim().to_string(),
            content: req.content.clone(),
            updated_at: now,
        });
    }
    save_store(paths, &store)?;
    let mut out = list_with(paths);
    if let Some(obj) = out.as_object_mut() {
        obj.insert("savedId".to_string(), json!(id));
    }
    Ok(out)
}

pub fn delete_preset(req: &DeletePresetRequest) -> Result<Value, String> {
    delete_preset_with(&Paths::detect(), req)
}

pub fn delete_preset_with(paths: &Paths, req: &DeletePresetRequest) -> Result<Value, String> {
    let mut store = load_store(paths);
    let before = store.presets.len();
    store.presets.retain(|p| p.id != req.id);
    if store.presets.len() == before {
        return Err("找不到要删除的预设".to_string());
    }
    save_store(paths, &store)?;
    Ok(list_with(paths))
}

pub fn apply_preset(req: &ApplyPresetRequest) -> Result<Value, String> {
    apply_preset_with(&Paths::detect(), req)
}

pub fn apply_preset_with(paths: &Paths, req: &ApplyPresetRequest) -> Result<Value, String> {
    if req.client_ids.is_empty() {
        return Err("请至少选择一个目标客户端".to_string());
    }
    let store = load_store(paths);
    let preset = store
        .presets
        .iter()
        .find(|p| p.id == req.preset_id)
        .ok_or_else(|| "找不到指定的提示词预设".to_string())?;

    let clients = targets::clients(paths);
    let mut applied = Vec::new();
    for cid in &req.client_ids {
        let client = clients
            .iter()
            .find(|c| c.id == cid.as_str())
            .ok_or_else(|| format!("未知客户端：{cid}"))?;
        let target_file = client.primary_prompt_file();
        let content = preset.content.clone();
        let change = FileChange::prepare(&target_file, move |_| Ok(content))?;
        if !change.is_noop() {
            change.write(&paths.backups_dir())?;
        }
        applied.push(cid.clone());
    }
    let mut out = list_with(paths);
    if let Some(obj) = out.as_object_mut() {
        obj.insert("appliedClients".to_string(), json!(applied));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_crud_and_apply_lifecycle() {
        let dir = std::env::temp_dir().join(format!("cc-pet-prompts-test-{}", now_ms()));
        let paths = Paths::under_home(&dir);
        fs::create_dir_all(&paths.claude_dir).unwrap();
        fs::create_dir_all(&paths.codex_home).unwrap();

        // Initial list: no files yet, 0 presets
        let init = list_with(&paths);
        assert_eq!(init["ok"], true);
        assert_eq!(init["presets"].as_array().unwrap().len(), 0);
        assert_eq!(init["clients"].as_array().unwrap().len(), 3);

        // Save direct client prompt
        let after_client = save_client_prompt_with(
            &paths,
            &SaveClientPromptRequest {
                client_id: "claude".into(),
                content: "# Global Rules\nAlways write tests.".into(),
            },
        )
        .unwrap();
        let claude = after_client["clients"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["clientId"] == "claude")
            .unwrap();
        assert_eq!(claude["exists"], true);
        assert_eq!(claude["lineCount"], 2);

        // Create a preset
        let saved = save_preset_with(
            &paths,
            &SavePresetRequest {
                id: None,
                name: "简洁中文风格".into(),
                description: "回答简洁直接".into(),
                content: "# 语言\n使用简洁中文回答。".into(),
            },
        )
        .unwrap();
        let preset_id = saved["savedId"].as_str().unwrap().to_string();
        assert_eq!(saved["presets"].as_array().unwrap().len(), 1);

        // Apply preset to claude & codex (also verifies overwrite backup works)
        let applied = apply_preset_with(
            &paths,
            &ApplyPresetRequest {
                preset_id: preset_id.clone(),
                client_ids: vec!["claude".into(), "codex".into()],
            },
        )
        .unwrap();
        for cid in ["claude", "codex"] {
            let row = applied["clients"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["clientId"] == cid)
                .unwrap();
            assert_eq!(row["exists"], true);
            assert_eq!(row["matchedPresetId"], preset_id);
            assert_eq!(row["matchedPresetName"], "简洁中文风格");
        }

        // Delete preset
        let deleted = delete_preset_with(&paths, &DeletePresetRequest { id: preset_id }).unwrap();
        assert_eq!(deleted["presets"].as_array().unwrap().len(), 0);

        let _ = fs::remove_dir_all(&dir);
    }
}
