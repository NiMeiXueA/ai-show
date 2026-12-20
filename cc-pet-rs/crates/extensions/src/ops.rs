//! Write operations (`set_state`) and Explorer `reveal` for skills and MCP servers.
use crate::library;
use crate::mcp::{
    edit_codex_toml_mcp, edit_json_mcp, normalize, read_file, server_to_client_json,
    server_to_library_json, CodexMcpEdit, JsonMcpEdit, Server,
};
use crate::skills::{dir_hash, read_meta};
use crate::targets::{self, validate_skill_name, Client, McpFile, McpFormat, Paths};
use crate::txn::{
    append_audit, copy_dir_all, create_junction_or_copy, move_dir, recycle_path,
    remove_reparse_point, FileChange,
};
use crate::{display_path, list_with};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const SKILL_FILE: &str = "SKILL.md";

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SetStateRequest {
    /// "skill" | "mcp"
    pub kind: String,
    pub key: String,
    /// "claude" | "codex" | "agy"
    pub client: String,
    /// "enable" | "disable" | "remove" | "adopt" | "use-library" | "save-to-library"
    pub action: String,
    pub source_client: Option<String>,
    #[serde(default)]
    pub confirmed: bool,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RevealRequest {
    pub kind: String,
    pub key: String,
    pub client: Option<String>,
}

enum Outcome {
    Done(Vec<String>),
    NeedsConfirm(String),
    Err(String),
}

impl Outcome {
    fn into_json(self) -> Value {
        match self {
            Outcome::Done(files) => json!({ "ok": true, "changedFiles": files }),
            Outcome::NeedsConfirm(msg) => json!({
                "ok": false,
                "needsConfirm": true,
                "confirmMessage": msg,
            }),
            Outcome::Err(e) => json!({ "ok": false, "error": e }),
        }
    }
}

pub fn set_state(req: &SetStateRequest) -> Value {
    set_state_with(&Paths::detect(), req)
}

pub fn set_state_with(paths: &Paths, req: &SetStateRequest) -> Value {
    let outcome = match req.kind.as_str() {
        "skill" | "skills" => handle_skill(paths, req),
        "mcp" => handle_mcp(paths, req),
        other => Outcome::Err(format!("不支持的扩展类型：{other}")),
    };
    if !req.dry_run {
        match &outcome {
            Outcome::Done(_) => append_audit(paths, &req.kind, &req.key, &req.client, &req.action, true, "ok"),
            Outcome::Err(e) => append_audit(paths, &req.kind, &req.key, &req.client, &req.action, false, e),
            Outcome::NeedsConfirm(_) => {}
        }
    }
    outcome.into_json()
}

pub fn reveal(req: &RevealRequest) -> Value {
    reveal_with(&Paths::detect(), req)
}

pub fn reveal_with(paths: &Paths, req: &RevealRequest) -> Value {
    let list = list_with(paths);
    let bucket = match req.kind.as_str() {
        "skill" | "skills" => "skills",
        "mcp" => "mcp",
        other => return json!({ "ok": false, "error": format!("不支持的类型：{other}") }),
    };
    let Some(row) = list[bucket]
        .as_array()
        .and_then(|arr| arr.iter().find(|r| r["key"].as_str() == Some(req.key.as_str())))
    else {
        return json!({ "ok": false, "error": "找不到该条目" });
    };

    let target_path = req
        .client
        .as_deref()
        .and_then(|c| row["states"][c]["path"].as_str())
        .or_else(|| row["libraryPath"].as_str())
        .or_else(|| {
            row["states"]
                .as_object()
                .and_then(|m| m.values().find_map(|s| s["path"].as_str()))
        });

    let Some(p) = target_path else {
        return json!({ "ok": false, "error": "该条目在本地没有可打开的路径" });
    };
    let path = Path::new(p);
    if !path.exists() && fs::symlink_metadata(path).is_err() {
        return json!({ "ok": false, "error": format!("路径不存在：{p}") });
    }
    #[cfg(windows)]
    {
        let clean = p.replace('/', "\\");
        let arg = format!("/select,{clean}");
        if let Err(e) = std::process::Command::new("explorer.exe").arg(arg).spawn() {
            return json!({ "ok": false, "error": format!("无法打开资源管理器，{e}") });
        }
    }
    json!({ "ok": true, "path": p })
}

// ============================================================================
// Skills
// ============================================================================

struct ClientSkillEntry {
    path: PathBuf,
    is_link: bool,
    has_skill_file: bool,
}

fn find_skill_in_client(client: &Client, key: &str) -> Option<ClientSkillEntry> {
    for dir in &client.skill_dirs {
        let candidate = dir.join(key);
        if let Ok(meta) = fs::symlink_metadata(&candidate) {
            let is_link = meta.file_type().is_symlink();
            if meta.is_dir() || is_link {
                let has_skill_file = candidate.join(SKILL_FILE).is_file();
                return Some(ClientSkillEntry { path: candidate, is_link, has_skill_file });
            }
        }
    }
    None
}

fn is_link_to_library(entry: &ClientSkillEntry, lib_dir: Option<&Path>) -> bool {
    if !entry.is_link {
        return false;
    }
    let Some(ld) = lib_dir else { return false };
    library::is_same_canonical(&entry.path, ld)
}

fn assert_inside_skill_roots(client: &Client, target: &Path) -> Result<(), String> {
    let Some(parent) = target.parent() else {
        return Err("无效的 Skill 目标路径".into());
    };
    if client.skill_dirs.iter().any(|root| root == parent) {
        return Ok(());
    }
    Err(format!("目标路径不在 {} 的 skills 目录内", client.name))
}

fn handle_skill(paths: &Paths, req: &SetStateRequest) -> Outcome {
    if req.key.starts_with("plugin:") || req.key.starts_with("builtin:") {
        return Outcome::Err("插件或内置 Skill 为只读，无法切换状态".into());
    }
    if let Err(e) = validate_skill_name(&req.key) {
        return Outcome::Err(e);
    }
    let clients = targets::clients(paths);
    let Some(target_client) = clients.iter().find(|c| c.id == req.client) else {
        return Outcome::Err(format!("不支持的客户端：{}", req.client));
    };
    let ids: Vec<&str> = clients.iter().map(|c| c.id).collect();
    let lib = library::load(paths, &ids);
    let lib_skill = lib.skills.iter().find(|s| s.directory == req.key);
    let lib_skills_dir = lib
        .skills_dir
        .clone()
        .unwrap_or_else(|| library::writable_skills_dir(paths));
    let lib_dir = lib_skills_dir.join(&req.key);
    let lib_dir_ok = lib_dir.join(SKILL_FILE).is_file();

    let client_entry = find_skill_in_client(target_client, &req.key);

    match req.action.as_str() {
        "disable" => Outcome::Err("Skill 不支持配置里停用，请选择未安装".into()),

        "enable" => {
            if lib_skill.is_some() && lib_dir_ok {
                return enable_library_skill(paths, target_client, &req.key, &lib_dir, client_entry.as_ref(), req);
            }
            // Unmanaged skill (or library record missing files): auto-adopt from an existing client then install.
            let existing: Vec<(&Client, ClientSkillEntry)> = clients
                .iter()
                .filter_map(|c| {
                    find_skill_in_client(c, &req.key)
                        .filter(|e| e.has_skill_file)
                        .map(|e| (c, e))
                })
                .collect();
            if existing.is_empty() {
                return Outcome::Err("找不到可用的 Skill 源文件（缺少 SKILL.md）".into());
            }
            let src = match pick_skill_source(&existing, req.source_client.as_deref()) {
                Ok(s) => s,
                Err(e) => return Outcome::Err(e),
            };
            adopt_and_enable_skill(paths, &clients, src.0, &src.1, Some(target_client), &req.key, &lib_dir, req)
        }

        "adopt" => {
            let Some(entry) = client_entry.as_ref() else {
                return Outcome::Err(format!("{} 里找不到该 Skill", target_client.name));
            };
            if !entry.has_skill_file {
                return Outcome::Err("该文件夹里没有 SKILL.md，无法收编".into());
            }
            adopt_and_enable_skill(paths, &clients, target_client, entry, None, &req.key, &lib_dir, req)
        }

        "remove" => {
            let Some(entry) = client_entry.as_ref() else {
                // Already absent on disk; clear stale library flag if needed.
                if lib_skill.is_some() {
                    if req.dry_run {
                        return Outcome::Done(vec![display_path(&library::active_db_path(paths))]);
                    }
                    if let Err(e) = library::set_skill_enabled(paths, &req.key, target_client.id, false) {
                        return Outcome::Err(e);
                    }
                    return Outcome::Done(vec![display_path(&library::active_db_path(paths))]);
                }
                return Outcome::Done(Vec::new());
            };
            if let Err(e) = assert_inside_skill_roots(target_client, &entry.path) {
                return Outcome::Err(e);
            }
            let linked_to_lib = is_link_to_library(entry, lib_dir_ok.then_some(lib_dir.as_path()));
            if !linked_to_lib && !req.confirmed {
                let msg = if entry.is_link {
                    format!("{} 里的 {} 指向库外目录，确定移除这个链接吗？", target_client.name, req.key)
                } else {
                    format!(
                        "{} 里的 {} 是独立文件夹（未链接到库），卸载后会移入系统回收站，确定继续吗？",
                        target_client.name, req.key
                    )
                };
                return Outcome::NeedsConfirm(msg);
            }
            let mut changed = vec![display_path(&entry.path)];
            if lib_skill.is_some() {
                changed.push(display_path(&library::active_db_path(paths)));
            }
            if req.dry_run {
                return Outcome::Done(changed);
            }
            let rm_res = if entry.is_link {
                remove_reparse_point(&entry.path)
            } else {
                recycle_path(paths, &entry.path)
            };
            if let Err(e) = rm_res {
                return Outcome::Err(e);
            }
            if lib_skill.is_some() {
                if let Err(e) = library::set_skill_enabled(paths, &req.key, target_client.id, false) {
                    return Outcome::Err(e);
                }
            }
            Outcome::Done(changed)
        }

        "use-library" => {
            if !lib_dir_ok {
                return Outcome::Err("库里找不到有效的 Skill 文件夹（缺少 SKILL.md）".into());
            }
            enable_library_skill(paths, target_client, &req.key, &lib_dir, client_entry.as_ref(), req)
        }

        "save-to-library" => {
            let Some(entry) = client_entry.as_ref() else {
                return Outcome::Err(format!("{} 里找不到该 Skill", target_client.name));
            };
            if !entry.has_skill_file {
                return Outcome::Err("该客户端的文件夹缺少 SKILL.md，无法存回库".into());
            }
            if lib_dir.exists() && !req.confirmed {
                return Outcome::NeedsConfirm(format!(
                    "将用 {} 的版本覆盖库里的 {}，原库目录会移入系统回收站，确定继续吗？",
                    target_client.name, req.key
                ));
            }
            let changed = vec![
                display_path(&lib_dir),
                display_path(&entry.path),
                display_path(&library::active_db_path(paths)),
            ];
            if req.dry_run {
                return Outcome::Done(changed);
            }
            // Copy to a staging dir in library first so we never lose data if copy fails.
            let stage = lib_skills_dir.join(format!(".{}.staging", req.key));
            let _ = fs::remove_dir_all(&stage);
            if let Err(e) = copy_dir_all(&entry.path, &stage) {
                let _ = fs::remove_dir_all(&stage);
                return Outcome::Err(e);
            }
            if lib_dir.exists() {
                if let Err(e) = recycle_path(paths, &lib_dir) {
                    let _ = fs::remove_dir_all(&stage);
                    return Outcome::Err(e);
                }
            }
            if let Err(e) = move_dir(&stage, &lib_dir) {
                return Outcome::Err(e);
            }
            // Replace client folder with junction into the library if it wasn't already linked there.
            if !is_link_to_library(entry, Some(&lib_dir)) {
                let rm = if entry.is_link {
                    remove_reparse_point(&entry.path)
                } else {
                    recycle_path(paths, &entry.path)
                };
                if let Err(e) = rm {
                    return Outcome::Err(e);
                }
                if let Err(e) = create_junction_or_copy(&entry.path, &lib_dir) {
                    return Outcome::Err(e);
                }
            }
            let meta = read_meta(&lib_dir);
            let name = meta.name.unwrap_or_else(|| req.key.clone());
            let mut enabled = lib_skill.map(|s| s.enabled.clone()).unwrap_or_default();
            enabled.insert(target_client.id.to_string(), true);
            if let Err(e) = library::upsert_skill(paths, &req.key, &name, meta.description.as_deref(), &enabled) {
                return Outcome::Err(e);
            }
            Outcome::Done(changed)
        }

        other => Outcome::Err(format!("不支持的操作：{other}")),
    }
}

fn enable_library_skill(
    paths: &Paths,
    target_client: &Client,
    key: &str,
    lib_dir: &Path,
    client_entry: Option<&ClientSkillEntry>,
    req: &SetStateRequest,
) -> Outcome {
    let target_path = client_entry
        .map(|e| e.path.clone())
        .unwrap_or_else(|| target_client.primary_skill_dir().join(key));
    if let Err(e) = assert_inside_skill_roots(target_client, &target_path) {
        return Outcome::Err(e);
    }

    let already_linked = client_entry.is_some_and(|e| is_link_to_library(e, Some(lib_dir)));
    if client_entry.is_some() && !already_linked && !req.confirmed {
        return Outcome::NeedsConfirm(format!(
            "{} 里已有独立文件夹 {}，将移入系统回收站并替换为库链接，确定继续吗？",
            target_client.name, key
        ));
    }

    let changed = vec![
        display_path(&target_path),
        display_path(&library::active_db_path(paths)),
    ];
    if req.dry_run {
        return Outcome::Done(changed);
    }

    let mut created_new_link = false;
    if !already_linked {
        if let Some(entry) = client_entry {
            let rm = if entry.is_link {
                remove_reparse_point(&entry.path)
            } else {
                recycle_path(paths, &entry.path)
            };
            if let Err(e) = rm {
                return Outcome::Err(e);
            }
        }
        if let Err(e) = create_junction_or_copy(&target_path, lib_dir) {
            return Outcome::Err(e);
        }
        created_new_link = true;
    }

    if let Err(e) = library::set_skill_enabled(paths, key, target_client.id, true) {
        if created_new_link {
            let _ = remove_reparse_point(&target_path);
        }
        return Outcome::Err(e);
    }
    Outcome::Done(changed)
}

fn pick_skill_source<'a>(
    existing: &'a [(&'a Client, ClientSkillEntry)],
    requested: Option<&str>,
) -> Result<&'a (&'a Client, ClientSkillEntry), String> {
    if let Some(req_id) = requested {
        return existing
            .iter()
            .find(|(c, _)| c.id == req_id)
            .ok_or_else(|| format!("指定的来源客户端 {req_id} 里找不到该 Skill"));
    }
    if existing.len() == 1 {
        return Ok(&existing[0]);
    }
    let first_hash = dir_hash(&existing[0].1.path);
    let all_same = existing[1..].iter().all(|(_, e)| dir_hash(&e.path) == first_hash);
    if all_same {
        Ok(&existing[0])
    } else {
        Err("多个客户端存在不同版本的同名 Skill，请指定要收编的来源客户端".into())
    }
}

#[allow(clippy::too_many_arguments)]
fn adopt_and_enable_skill(
    paths: &Paths,
    clients: &[Client],
    src_client: &Client,
    src_entry: &ClientSkillEntry,
    install_to: Option<&Client>,
    key: &str,
    lib_dir: &Path,
    req: &SetStateRequest,
) -> Outcome {
    if let Err(e) = assert_inside_skill_roots(src_client, &src_entry.path) {
        return Outcome::Err(e);
    }
    let mut changed = vec![
        display_path(lib_dir),
        display_path(&src_entry.path),
        display_path(&library::active_db_path(paths)),
    ];
    let dst_path = install_to
        .filter(|c| c.id != src_client.id)
        .map(|c| c.primary_skill_dir().join(key));
    if let (Some(c), Some(p)) = (install_to, dst_path.as_ref()) {
        if let Err(e) = assert_inside_skill_roots(c, p) {
            return Outcome::Err(e);
        }
        changed.push(display_path(p));
    }
    if req.dry_run {
        return Outcome::Done(changed);
    }

    // Move or copy source into library, then replace source with junction.
    if !lib_dir.exists() {
        if src_entry.is_link {
            if let Err(e) = copy_dir_all(&src_entry.path, lib_dir) {
                return Outcome::Err(e);
            }
            if let Err(e) = remove_reparse_point(&src_entry.path) {
                return Outcome::Err(e);
            }
        } else {
            if let Err(e) = move_dir(&src_entry.path, lib_dir) {
                return Outcome::Err(e);
            }
        }
        if let Err(e) = create_junction_or_copy(&src_entry.path, lib_dir) {
            // Best-effort rollback: move folder back to source.
            if !src_entry.is_link {
                let _ = move_dir(lib_dir, &src_entry.path);
            }
            return Outcome::Err(e);
        }
    }

    let mut created_dst = false;
    if let Some(p) = dst_path.as_ref() {
        if fs::symlink_metadata(p).is_err() {
            if let Err(e) = create_junction_or_copy(p, lib_dir) {
                return Outcome::Err(e);
            }
            created_dst = true;
        }
    }

    let meta = read_meta(lib_dir);
    let name = meta.name.unwrap_or_else(|| key.to_string());
    let lib_hash = dir_hash(lib_dir);
    let mut enabled = BTreeMap::new();
    for c in clients {
        let on = c.id == src_client.id
            || install_to.is_some_and(|t| t.id == c.id)
            || find_skill_in_client(c, key).is_some_and(|e| e.has_skill_file && dir_hash(&e.path) == lib_hash);
        enabled.insert(c.id.to_string(), on);
    }

    if let Err(e) = library::upsert_skill(paths, key, &name, meta.description.as_deref(), &enabled) {
        if created_dst {
            if let Some(p) = dst_path.as_ref() {
                let _ = remove_reparse_point(p);
            }
        }
        return Outcome::Err(e);
    }
    Outcome::Done(changed)
}

// ============================================================================
// MCP
// ============================================================================

struct ClientMcpEntry {
    file: McpFile,
    server: Server,
}

fn find_mcp_in_client(client: &Client, key: &str) -> Result<Option<ClientMcpEntry>, String> {
    for file in &client.mcp_files {
        if let Some(entries) = read_file(file)? {
            if let Some((_, val)) = entries.into_iter().find(|(k, _)| k == key) {
                let server = normalize(&val, file.format);
                return Ok(Some(ClientMcpEntry { file: file.clone(), server }));
            }
        }
    }
    Ok(None)
}

fn prepare_mcp_upsert(file: &McpFile, client_id: &str, key: &str, server: &Server, disabled: bool) -> Result<FileChange, String> {
    FileChange::prepare(&file.path, |raw| match file.format {
        McpFormat::McpServersJson => {
            let val = server_to_client_json(server, client_id, disabled);
            edit_json_mcp(raw, key, JsonMcpEdit::Upsert(&val))
        }
        McpFormat::CodexToml => edit_codex_toml_mcp(raw, key, CodexMcpEdit::Upsert(server, disabled)),
    })
}

fn prepare_mcp_set_disabled(file: &McpFile, key: &str, disabled: bool) -> Result<FileChange, String> {
    FileChange::prepare(&file.path, |raw| match file.format {
        McpFormat::McpServersJson => edit_json_mcp(raw, key, JsonMcpEdit::SetDisabled(disabled)),
        McpFormat::CodexToml => edit_codex_toml_mcp(raw, key, CodexMcpEdit::SetDisabled(disabled)),
    })
}

fn prepare_mcp_remove(file: &McpFile, key: &str) -> Result<FileChange, String> {
    FileChange::prepare(&file.path, |raw| match file.format {
        McpFormat::McpServersJson => edit_json_mcp(raw, key, JsonMcpEdit::Remove),
        McpFormat::CodexToml => edit_codex_toml_mcp(raw, key, CodexMcpEdit::Remove),
    })
}

fn handle_mcp(paths: &Paths, req: &SetStateRequest) -> Outcome {
    if req.key.starts_with("plugin:") {
        return Outcome::Err("插件自带的 MCP 为只读，无法切换状态".into());
    }
    if req.key.trim().is_empty() {
        return Outcome::Err("MCP 名称不能为空".into());
    }
    let clients = targets::clients(paths);
    let Some(target_client) = clients.iter().find(|c| c.id == req.client) else {
        return Outcome::Err(format!("不支持的客户端：{}", req.client));
    };
    let ids: Vec<&str> = clients.iter().map(|c| c.id).collect();
    let lib = library::load(paths, &ids);
    let lib_entry = lib
        .mcp
        .iter()
        .find(|m| m.id == req.key)
        .or_else(|| lib.mcp.iter().find(|m| m.name == req.key));
    let lib_server = lib_entry.map(|m| normalize(&m.config, McpFormat::McpServersJson));

    let client_entry = match find_mcp_in_client(target_client, &req.key) {
        Ok(e) => e,
        Err(e) => return Outcome::Err(format!("读取 {} 配置失败：{e}", target_client.name)),
    };
    let target_file = client_entry
        .as_ref()
        .map(|e| e.file.clone())
        .unwrap_or_else(|| target_client.primary_mcp_file());

    let backup_root = paths.backups_dir();

    match req.action.as_str() {
        "enable" => {
            // If already present in client but turned off in config, re-enable in place.
            if let Some(entry) = client_entry.as_ref() {
                if entry.server.disabled {
                    let change = match prepare_mcp_set_disabled(&entry.file, &req.key, false) {
                        Ok(c) => c,
                        Err(e) => return Outcome::Err(e),
                    };
                    let mut changed = vec![display_path(&change.path)];
                    if lib_entry.is_some() {
                        changed.push(display_path(&library::active_db_path(paths)));
                    }
                    if req.dry_run {
                        return Outcome::Done(changed);
                    }
                    if let Err(e) = change.write(&backup_root) {
                        return Outcome::Err(e);
                    }
                    if lib_entry.is_some() {
                        if let Err(e) = library::set_mcp_enabled(paths, &req.key, target_client.id, true) {
                            let _ = change.undo();
                            return Outcome::Err(e);
                        }
                    }
                    return Outcome::Done(changed);
                }
            }

            if let Some(srv) = lib_server.as_ref() {
                let change = match prepare_mcp_upsert(&target_file, target_client.id, &req.key, srv, false) {
                    Ok(c) => c,
                    Err(e) => return Outcome::Err(e),
                };
                let changed = vec![
                    display_path(&change.path),
                    display_path(&library::active_db_path(paths)),
                ];
                if req.dry_run {
                    return Outcome::Done(changed);
                }
                if !change.is_noop() {
                    if let Err(e) = change.write(&backup_root) {
                        return Outcome::Err(e);
                    }
                }
                if let Err(e) = library::set_mcp_enabled(paths, &req.key, target_client.id, true) {
                    if !change.is_noop() {
                        let _ = change.undo();
                    }
                    return Outcome::Err(e);
                }
                return Outcome::Done(changed);
            }

            // Unmanaged MCP: auto-adopt from another client, then write into target_client.
            let mut existing = Vec::new();
            for c in &clients {
                if let Ok(Some(e)) = find_mcp_in_client(c, &req.key) {
                    existing.push((c, e));
                }
            }
            if existing.is_empty() {
                return Outcome::Err("找不到该 MCP 的配置定义".into());
            }
            let (src_client, src_entry) = match pick_mcp_source(&existing, req.source_client.as_deref()) {
                Ok(s) => s,
                Err(e) => return Outcome::Err(e),
            };
            let change = match prepare_mcp_upsert(&target_file, target_client.id, &req.key, &src_entry.server, false) {
                Ok(c) => c,
                Err(e) => return Outcome::Err(e),
            };
            let changed = vec![
                display_path(&change.path),
                display_path(&library::active_db_path(paths)),
            ];
            if req.dry_run {
                return Outcome::Done(changed);
            }
            if !change.is_noop() {
                if let Err(e) = change.write(&backup_root) {
                    return Outcome::Err(e);
                }
            }
            let mut enabled = BTreeMap::new();
            let src_fp = src_entry.server.fingerprint();
            for c in &clients {
                let on = c.id == target_client.id
                    || (c.id == src_client.id && !src_entry.server.disabled)
                    || existing.iter().any(|(ec, ee)| ec.id == c.id && !ee.server.disabled && ee.server.fingerprint() == src_fp);
                enabled.insert(c.id.to_string(), on);
            }
            let cfg_json = server_to_library_json(&src_entry.server);
            if let Err(e) = library::upsert_mcp(paths, &req.key, &req.key, None, &cfg_json, &enabled) {
                if !change.is_noop() {
                    let _ = change.undo();
                }
                return Outcome::Err(e);
            }
            Outcome::Done(changed)
        }

        "disable" => {
            if !target_client.supports_disable {
                return Outcome::Err(format!("{} 不支持配置里停用，请改为从配置移除", target_client.name));
            }
            let change = if let Some(entry) = client_entry.as_ref() {
                prepare_mcp_set_disabled(&entry.file, &req.key, true)
            } else if let Some(srv) = lib_server.as_ref() {
                prepare_mcp_upsert(&target_file, target_client.id, &req.key, srv, true)
            } else {
                return Outcome::Err(format!("{} 里找不到该 MCP", target_client.name));
            };
            let change = match change {
                Ok(c) => c,
                Err(e) => return Outcome::Err(e),
            };
            let mut changed = vec![display_path(&change.path)];
            if lib_entry.is_some() {
                changed.push(display_path(&library::active_db_path(paths)));
            }
            if req.dry_run {
                return Outcome::Done(changed);
            }
            if !change.is_noop() {
                if let Err(e) = change.write(&backup_root) {
                    return Outcome::Err(e);
                }
            }
            if lib_entry.is_some() {
                if let Err(e) = library::set_mcp_enabled(paths, &req.key, target_client.id, false) {
                    if !change.is_noop() {
                        let _ = change.undo();
                    }
                    return Outcome::Err(e);
                }
            }
            Outcome::Done(changed)
        }

        "remove" => {
            let Some(entry) = client_entry.as_ref() else {
                if lib_entry.is_some() {
                    if req.dry_run {
                        return Outcome::Done(vec![display_path(&library::active_db_path(paths))]);
                    }
                    if let Err(e) = library::set_mcp_enabled(paths, &req.key, target_client.id, false) {
                        return Outcome::Err(e);
                    }
                    return Outcome::Done(vec![display_path(&library::active_db_path(paths))]);
                }
                return Outcome::Done(Vec::new());
            };

            let is_drifted = lib_server
                .as_ref()
                .is_some_and(|ls| ls.fingerprint() != entry.server.fingerprint());
            let is_sole_unmanaged = lib_entry.is_none()
                && clients
                    .iter()
                    .filter(|c| c.id != target_client.id)
                    .all(|c| find_mcp_in_client(c, &req.key).ok().flatten().is_none());

            if (is_drifted || is_sole_unmanaged) && !req.confirmed {
                let msg = if is_sole_unmanaged {
                    format!(
                        "{} 尚未入库且只存在于 {}，移除后会从配置文件删除（原文件会自动备份），确定继续吗？",
                        req.key, target_client.name
                    )
                } else {
                    format!(
                        "{} 里的 {} 配置与库不一致，移除后会删除此端配置（原文件会自动备份），确定继续吗？",
                        target_client.name, req.key
                    )
                };
                return Outcome::NeedsConfirm(msg);
            }

            let change = match prepare_mcp_remove(&entry.file, &req.key) {
                Ok(c) => c,
                Err(e) => return Outcome::Err(e),
            };
            let mut changed = vec![display_path(&change.path)];
            if lib_entry.is_some() {
                changed.push(display_path(&library::active_db_path(paths)));
            }
            if req.dry_run {
                return Outcome::Done(changed);
            }
            if let Err(e) = change.write(&backup_root) {
                return Outcome::Err(e);
            }
            if lib_entry.is_some() {
                if let Err(e) = library::set_mcp_enabled(paths, &req.key, target_client.id, false) {
                    let _ = change.undo();
                    return Outcome::Err(e);
                }
            }
            Outcome::Done(changed)
        }

        "adopt" => {
            let Some(entry) = client_entry.as_ref() else {
                return Outcome::Err(format!("{} 里找不到该 MCP", target_client.name));
            };
            let changed = vec![display_path(&library::active_db_path(paths))];
            if req.dry_run {
                return Outcome::Done(changed);
            }
            let fp = entry.server.fingerprint();
            let mut enabled = BTreeMap::new();
            for c in &clients {
                let on = find_mcp_in_client(c, &req.key)
                    .ok()
                    .flatten()
                    .is_some_and(|e| !e.server.disabled && e.server.fingerprint() == fp);
                enabled.insert(c.id.to_string(), on);
            }
            let cfg_json = server_to_library_json(&entry.server);
            if let Err(e) = library::upsert_mcp(paths, &req.key, &req.key, None, &cfg_json, &enabled) {
                return Outcome::Err(e);
            }
            Outcome::Done(changed)
        }

        "use-library" => {
            let Some(srv) = lib_server.as_ref() else {
                return Outcome::Err("库里找不到该 MCP 的定义".into());
            };
            if client_entry.is_some() && !req.confirmed {
                return Outcome::NeedsConfirm(format!(
                    "将用库里的配置覆盖 {} 里的 {}（原配置文件会自动备份），确定继续吗？",
                    target_client.name, req.key
                ));
            }
            let change = match prepare_mcp_upsert(&target_file, target_client.id, &req.key, srv, false) {
                Ok(c) => c,
                Err(e) => return Outcome::Err(e),
            };
            let changed = vec![
                display_path(&change.path),
                display_path(&library::active_db_path(paths)),
            ];
            if req.dry_run {
                return Outcome::Done(changed);
            }
            if !change.is_noop() {
                if let Err(e) = change.write(&backup_root) {
                    return Outcome::Err(e);
                }
            }
            if let Err(e) = library::set_mcp_enabled(paths, &req.key, target_client.id, true) {
                if !change.is_noop() {
                    let _ = change.undo();
                }
                return Outcome::Err(e);
            }
            Outcome::Done(changed)
        }

        "save-to-library" => {
            let Some(entry) = client_entry.as_ref() else {
                return Outcome::Err(format!("{} 里找不到该 MCP", target_client.name));
            };
            if lib_server.is_some() && !req.confirmed {
                return Outcome::NeedsConfirm(format!(
                    "将用 {} 里的配置覆盖库里的 {}，确定继续吗？",
                    target_client.name, req.key
                ));
            }
            let changed = vec![display_path(&library::active_db_path(paths))];
            if req.dry_run {
                return Outcome::Done(changed);
            }
            let mut enabled = lib_entry.map(|m| m.enabled.clone()).unwrap_or_default();
            enabled.insert(target_client.id.to_string(), !entry.server.disabled);
            let cfg_json = server_to_library_json(&entry.server);
            let name = lib_entry.map(|m| m.name.as_str()).unwrap_or(&req.key);
            let desc = lib_entry.and_then(|m| m.description.as_deref());
            if let Err(e) = library::upsert_mcp(paths, &req.key, name, desc, &cfg_json, &enabled) {
                return Outcome::Err(e);
            }
            Outcome::Done(changed)
        }

        other => Outcome::Err(format!("不支持的操作：{other}")),
    }
}

fn pick_mcp_source<'a>(
    existing: &'a [(&'a Client, ClientMcpEntry)],
    requested: Option<&str>,
) -> Result<&'a (&'a Client, ClientMcpEntry), String> {
    if let Some(req_id) = requested {
        return existing
            .iter()
            .find(|(c, _)| c.id == req_id)
            .ok_or_else(|| format!("指定的来源客户端 {req_id} 里找不到该 MCP"));
    }
    if existing.len() == 1 {
        return Ok(&existing[0]);
    }
    let first_fp = existing[0].1.server.fingerprint();
    if existing[1..].iter().all(|(_, e)| e.server.fingerprint() == first_fp) {
        Ok(&existing[0])
    } else {
        Err("多个客户端存在不同版本的同名 MCP，请指定要收编的来源客户端".into())
    }
}
