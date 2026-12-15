//! Apply a saved vendor without importing a profile or replacing the client's login.
use crate::{claude_config_dir, codex_home_dir, extract_provider_api_info, home_dir};
use cc_pet_core::save_bytes_atomic;
use serde_json::{json, Map, Value};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use toml_edit::{value, DocumentMut, Item, Table};

pub(crate) fn config_path(app: &str) -> Result<PathBuf, String> {
    let home = home_dir();
    let path = match app {
        "claude" => claude_config_dir().join("settings.json"),
        "codex" => codex_home_dir().join("config.toml"),
        "gemini" => home.join(".gemini/settings.json"),
        "agy" => home.join(".gemini/antigravity-cli/settings.json"),
        "opencode" => {
            let dir = home.join(".config/opencode");
            if dir.join("opencode.jsonc").exists() {
                dir.join("opencode.jsonc")
            } else {
                dir.join("opencode.json")
            }
        }
        _ => return Err("不支持该客户端".into()),
    };
    Ok(path)
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::symlink_metadata(path) {
        Ok(m) if !m.is_file() => Err(format!("配置路径不是普通文件 {}", path.display())),
        Ok(_) => fs::read(path).map(Some).map_err(|e| format!("读取 {} 失败，{e}", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("无法检查 {}，{e}", path.display())),
    }
}

struct Change {
    path: PathBuf,
    original: Option<Vec<u8>>,
    updated: Vec<u8>,
}

impl Change {
    fn prepare(path: &Path, update: impl FnOnce(&str) -> Result<String, String>) -> Result<Self, String> {
        let original = read_optional(path)?;
        let text = std::str::from_utf8(original.as_deref().unwrap_or_default())
            .map_err(|_| format!("{} 不是 UTF-8 文件，已保留原配置", path.display()))?;
        let updated = update(text.trim_start_matches('\u{feff}'))?.into_bytes();
        Ok(Self { path: path.to_path_buf(), original, updated })
    }

    fn write(&self) -> Result<(), String> {
        if read_optional(&self.path)? != self.original {
            return Err("客户端配置刚刚被其他程序修改，请重试".into());
        }
        save_bytes_atomic(&self.path, &self.updated)
            .map_err(|e| format!("写入 {} 失败，{e}", self.path.display()))
    }

    fn undo(&self) -> Result<(), String> {
        if read_optional(&self.path)?.as_ref() != Some(&self.updated) {
            return Err("客户端配置已被其他程序修改".into());
        }
        match &self.original {
            Some(data) => save_bytes_atomic(&self.path, data),
            None => fs::remove_file(&self.path),
        }.map_err(|e| e.to_string())
    }
}

// Both the active flag and the client config are published by one switch operation.
// Never put file contents, URLs or credentials in the response or the manifest.
pub(crate) fn apply(
    backup_root: &Path,
    config: &Path,
    app: &str,
    name: &str,
    raw: &str,
    commit: impl FnOnce() -> Result<(), String>,
) -> Result<String, String> {
    let settings: Value = serde_json::from_str(raw).map_err(|_| "厂商配置已损坏，请重新添加")?;
    let (url, key) = extract_provider_api_info(Some(raw));
    let model = settings["model"].as_str().or_else(|| settings["env"]["GEMINI_MODEL"].as_str()).unwrap_or("");
    let mut changes = Vec::new();
    if app == "gemini" {
        let env_file = config.with_file_name(".env");
        if env_file.exists() || !key.is_empty() || !url.is_empty() {
            changes.push(Change::prepare(&env_file, |old| gemini_env(old, &url, &key))?);
        }
    }
    changes.push(Change::prepare(config, |old| {
        if app == "codex" {
            return codex_config(old, name, model, &url, &key);
        }
        let mut doc = jsonc_parser::parse_to_serde_value(old, &Default::default())
            .map_err(|_| format!("{} 的 JSON 格式有误，已保留原文件", config.display()))?
            .unwrap_or_else(|| json!({}));
        if !doc.is_object() {
            return Err("客户端配置应为 JSON 对象".into());
        }
        match app {
            "claude" => {
                let env = object(&mut doc, "env")?;
                for field in [
                    "ANTHROPIC_BASE_URL", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY",
                    "ANTHROPIC_MODEL", "ANTHROPIC_DEFAULT_HAIKU_MODEL", "ANTHROPIC_DEFAULT_SONNET_MODEL",
                    "ANTHROPIC_DEFAULT_OPUS_MODEL", "ANTHROPIC_SMALL_FAST_MODEL",
                ] {
                    env.remove(field);
                    if let Some(v) = settings["env"][field].as_str() {
                        env.insert(field.into(), json!(v));
                    }
                }
                // A pinned model takes precedence over the provider's environment defaults.
                doc.as_object_mut().unwrap().remove("model");
            }
            "gemini" => {
                object(&mut doc, "security")?;
                let auth = object(&mut doc["security"], "auth")?;
                auth.insert("selectedType".into(), json!(if key.is_empty() { "oauth-personal" } else { "gemini-api-key" }));
                set_text(object(&mut doc, "model")?, "name", model);
            }
            "agy" => {
                let root = doc.as_object_mut().unwrap();
                set_text(root, "modelProvider", if key.is_empty() { "" } else { "gemini" });
                set_text(root, "model", model);
            }
            "opencode" => {
                if url.is_empty() || model.is_empty() {
                    return Err("OpenCode 需要填写接口地址和默认模型".into());
                }
                let legacy = doc.get("provider").is_some() && doc.get("providers").is_none();
                let providers = object(&mut doc, if legacy { "provider" } else { "providers" })?;
                let mut opts = json!({ "baseURL": url });
                if !key.is_empty() { opts["apiKey"] = json!(key); }
                let provider = if legacy {
                    json!({ "name": name, "npm": "@ai-sdk/openai-compatible", "options": opts,
                        "models": { (model): { "name": model } } })
                } else {
                    json!({ "name": name, "package": "@opencode/ai/providers/openai-compatible",
                        "settings": opts, "models": { (model): { "name": model } } })
                };
                providers.insert("cc_pet".into(), provider);
                doc["model"] = json!(format!("cc_pet/{model}"));
            }
            _ => return Err("不支持该客户端".into()),
        }
        serde_json::to_string_pretty(&doc).map_err(|_| "无法生成客户端配置".into())
    })?);

    let parent = backup_root.join("provider-backups").join(app);
    let dir = parent.join(chrono::Utc::now().format("%Y%m%dT%H%M%S%.9fZ").to_string());
    let backup = || -> std::io::Result<()> {
        fs::create_dir_all(&parent)?;
        fs::create_dir(&dir)?;
        let mut files = Vec::new();
        for change in &changes {
            let filename = change.path.file_name().unwrap();
            if let Some(data) = &change.original {
                fs::write(dir.join(filename), data)?;
            }
            files.push(json!({ "path": change.path, "existed": change.original.is_some() }));
        }
        cc_pet_core::save_json_atomic(&dir.join("manifest.json"), &json!({ "appType": app, "files": files }))
    };
    backup().map_err(|e| format!("自动备份失败，未切换厂商。{e}"))?;

    let mut written = 0;
    let result = changes.iter().try_for_each(|change| {
        change.write()?;
        written += 1;
        Ok::<_, String>(())
    }).and_then(|_| commit());
    if let Err(err) = result {
        let mut failed = false;
        for change in changes[..written].iter().rev() {
            if change.undo().is_err() { failed = true; }
        }
        if failed {
            return Err(format!("{err}。部分文件无法自动恢复，备份位于 {}", dir.display()));
        }
        return Err(err);
    }
    Ok(dir.to_string_lossy().into_owned())
}

fn object<'a>(doc: &'a mut Value, field: &str) -> Result<&'a mut Map<String, Value>, String> {
    if doc.get(field).is_none() { doc[field] = json!({}); }
    doc[field].as_object_mut().ok_or_else(|| format!("配置中的 {field} 应为对象，请先检查客户端配置"))
}

fn set_text(doc: &mut Map<String, Value>, field: &str, text: &str) {
    if text.is_empty() {
        doc.remove(field);
    } else {
        doc.insert(field.into(), json!(text));
    }
}

fn gemini_env(old: &str, url: &str, key: &str) -> Result<String, String> {
    let mut lines = Vec::new();
    for line in old.lines() {
        let assignment = line.trim_start().strip_prefix("export ").unwrap_or(line);
        if let Some((name, _)) = assignment.split_once('=') {
            if matches!(name.trim(), "GEMINI_API_KEY" | "GOOGLE_GEMINI_BASE_URL" | "GEMINI_MODEL") {
                continue;
            }
        }
        lines.push(line.to_string());
    }
    for (name, val) in [("GEMINI_API_KEY", key), ("GOOGLE_GEMINI_BASE_URL", url)] {
        if val.contains(['\n', '\r', '"', '\\']) {
            return Err("Gemini 的密钥或地址含有不支持的字符".into());
        }
        if !val.is_empty() { lines.push(format!("{name}=\"{val}\"")); }
    }
    let newline = if old.contains("\r\n") { "\r\n" } else { "\n" };
    Ok(lines.join(newline) + newline)
}

fn codex_config(old: &str, name: &str, model: &str, url: &str, key: &str) -> Result<String, String> {
    let mut doc = old.parse::<DocumentMut>().map_err(|_| "config.toml 格式有误，已保留原文件")?;
    if model.is_empty() {
        doc.remove("model");
    } else {
        doc["model"] = value(model);
    }
    if url.is_empty() && key.is_empty() {
        doc["model_provider"] = value("openai");
        doc.remove("openai_base_url");
        if let Some(table) = doc.get_mut("model_providers").and_then(Item::as_table_like_mut) {
            table.remove("cc_pet");
        }
    } else {
        doc["model_provider"] = value("cc_pet");
        if !doc.contains_key("model_providers") {
            doc["model_providers"] = Item::Table(Table::new());
        }
        let table = doc["model_providers"].as_table_like_mut().ok_or("model_providers 应为 TOML 表")?;
        let mut provider = Table::new();
        provider["name"] = value(name);
        provider["wire_api"] = value("responses");
        provider["base_url"] = value(if url.is_empty() { "https://api.openai.com/v1" } else { url });
        if !key.is_empty() { provider["experimental_bearer_token"] = value(key); }
        table.insert("cc_pet", Item::Table(provider));
    }
    Ok(doc.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_commit_restores_the_previous_env_and_removes_new_settings() {
        let root = std::env::temp_dir().join(format!("cc-pet-switch-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let config = root.join("settings.json");
        let env = root.join(".env");
        fs::write(&env, b"# original\r\nOTHER=1\r\n").unwrap();
        let res = apply(&root, &config, "gemini", "Fixture",
            r#"{"env":{"GEMINI_API_KEY":"test","GEMINI_MODEL":"sample"}}"#, || {
                assert!(config.exists());
                assert!(fs::read_to_string(&env).unwrap().contains("GEMINI_API_KEY"));
                Err("commit failed".into())
            });
        assert_eq!(res.unwrap_err(), "commit failed");
        assert!(!config.exists());
        assert_eq!(fs::read(&env).unwrap(), b"# original\r\nOTHER=1\r\n");
        fs::remove_dir_all(&root).unwrap();
    }
}
