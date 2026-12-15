use crate::{client_config, provider_db_path};
use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static ID_SEQ: AtomicU64 = AtomicU64::new(1);

const ALLOWED_APP_TYPES: &[&str] = &["claude", "codex", "gemini", "opencode", "agy"];

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddProviderInput {
    pub app_type: String,
    pub name: String,
    pub website_url: Option<String>,
    pub category: Option<String>,
    pub api_key: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub haiku_model: Option<String>,
    pub sonnet_model: Option<String>,
    pub opus_model: Option<String>,
    pub notes: Option<String>,
    pub set_as_current: Option<bool>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddProviderResult {
    pub ok: bool,
    pub id: String,
    pub app_type: String,
    pub name: String,
    pub is_current: bool,
    pub backup_dir: Option<String>,
}

fn clean_opt(v: Option<&str>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn make_provider_id(name: &str) -> String {
    let slug: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    let prefix = if slug.is_empty() {
        "provider".to_string()
    } else {
        slug.chars().take(24).collect()
    };
    let ms = chrono::Utc::now().timestamp_millis();
    let seq = ID_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{ms}-{seq}")
}

fn ensure_providers_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS providers (
            id TEXT,
            app_type TEXT,
            name TEXT,
            website_url TEXT,
            category TEXT,
            created_at INTEGER,
            sort_index INTEGER,
            notes TEXT,
            icon TEXT,
            icon_color TEXT,
            meta TEXT,
            is_current INTEGER,
            in_failover_queue INTEGER,
            cost_multiplier REAL,
            limit_daily_usd REAL,
            limit_monthly_usd REAL,
            provider_type TEXT,
            settings_config TEXT,
            PRIMARY KEY (id, app_type)
        );
        CREATE TABLE IF NOT EXISTS provider_health (
            provider_id TEXT,
            app_type TEXT,
            is_healthy INTEGER,
            consecutive_failures INTEGER,
            last_success_at INTEGER,
            last_failure_at INTEGER,
            last_error TEXT
        );",
    )
}

fn open_rw_db(path: &Path) -> Result<Connection, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建数据库目录失败: {e}"))?;
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )
    .map_err(|e| format!("打开 providers.db 失败: {e}"))?;
    let _ = conn.busy_timeout(std::time::Duration::from_secs(3));
    ensure_providers_schema(&conn).map_err(|e| format!("初始化 providers 表失败: {e}"))?;
    Ok(conn)
}

fn build_settings_and_meta(input: &AddProviderInput) -> (String, String) {
    let api_key = clean_opt(input.api_key.as_deref());
    let base_url = clean_opt(input.base_url.as_deref());
    let model = clean_opt(input.model.as_deref());
    let haiku = clean_opt(input.haiku_model.as_deref());
    let sonnet = clean_opt(input.sonnet_model.as_deref());
    let opus = clean_opt(input.opus_model.as_deref());
    let category = clean_opt(input.category.as_deref()).unwrap_or_else(|| "custom".to_string());

    let (settings, meta) = match input.app_type.as_str() {
        "claude" | "opencode" => {
            let mut env = Map::new();
            if let Some(u) = base_url {
                env.insert("ANTHROPIC_BASE_URL".to_string(), Value::String(u));
            }
            if let Some(k) = api_key {
                env.insert("ANTHROPIC_AUTH_TOKEN".to_string(), Value::String(k));
            }
            if input.app_type == "claude" {
                if let Some(m) = model.clone() {
                    env.insert("ANTHROPIC_MODEL".to_string(), Value::String(m));
                }
                if let Some(h) = haiku {
                    env.insert("ANTHROPIC_DEFAULT_HAIKU_MODEL".to_string(), Value::String(h));
                }
                if let Some(s) = sonnet {
                    env.insert("ANTHROPIC_DEFAULT_SONNET_MODEL".to_string(), Value::String(s));
                }
                if let Some(o) = opus {
                    env.insert("ANTHROPIC_DEFAULT_OPUS_MODEL".to_string(), Value::String(o));
                }
            }
            let mut m = Map::new();
            m.insert("endpointAutoSelect".to_string(), Value::Bool(true));
            if category != "official" {
                m.insert("apiFormat".to_string(), Value::String("anthropic".to_string()));
            }
            let mut settings = json!({ "env": env });
            if input.app_type == "opencode" {
                if let Some(model) = model {
                    settings["model"] = Value::String(model);
                }
            }
            (settings, Value::Object(m))
        }
        "codex" => {
            let mut auth = Map::new();
            if let Some(k) = api_key {
                auth.insert("OPENAI_API_KEY".to_string(), Value::String(k));
            }
            (
                json!({ "auth": auth, "model": model, "baseUrl": base_url }),
                json!({ "endpointAutoSelect": true }),
            )
        }
        "gemini" | "agy" => {
            let mut env = Map::new();
            if let Some(k) = api_key {
                env.insert("GEMINI_API_KEY".to_string(), Value::String(k));
            }
            if let Some(u) = base_url {
                env.insert("GOOGLE_GEMINI_BASE_URL".to_string(), Value::String(u));
            }
            if let Some(m) = model {
                env.insert("GEMINI_MODEL".to_string(), Value::String(m));
            }
            (json!({ "env": env, "config": {} }), json!({}))
        }
        _ => (json!({ "env": {} }), json!({})),
    };

    (settings.to_string(), meta.to_string())
}

fn add_provider_in_db(db_path: &Path, client_path: &Path, input: AddProviderInput) -> Result<AddProviderResult, String> {
    let app_type = input.app_type.trim().to_lowercase();
    if !ALLOWED_APP_TYPES.contains(&app_type.as_str()) {
        return Err(format!("不支持的应用类型: {}", input.app_type));
    }
    let name = input.name.trim().to_string();
    if name.is_empty() {
        return Err("供应商名称不能为空".to_string());
    }

    if let Some(url) = clean_opt(input.base_url.as_deref()) {
        let parsed = url::Url::parse(&url).map_err(|_| "请输入有效的 HTTP 或 HTTPS 接口地址")?;
        if !matches!(parsed.scheme(), "https" | "http") || parsed.host().is_none()
            || !parsed.username().is_empty() || parsed.password().is_some()
        {
            return Err("请使用 HTTP 或 HTTPS 地址，密钥应单独填写".into());
        }
    }
    if input.api_key.as_deref().is_some_and(|s| s.contains(['\r', '\n', '\0'])) {
        return Err("密钥中不能包含换行符或空字符".into());
    }
    if matches!(app_type.as_str(), "gemini" | "agy")
        && clean_opt(input.base_url.as_deref()).is_some() && clean_opt(input.api_key.as_deref()).is_none()
    {
        return Err("自定义 Gemini 接口需要填写 API Key".into());
    }
    let normalized = AddProviderInput {
        app_type: app_type.clone(),
        name: name.clone(),
        ..input
    };
    let (settings_config, meta) = build_settings_and_meta(&normalized);
    let id = make_provider_id(&name);
    let now_sec = chrono::Utc::now().timestamp();
    let set_as_current = normalized.set_as_current.unwrap_or(false);
    let category = clean_opt(normalized.category.as_deref()).unwrap_or_else(|| "custom".to_string());
    let website_url = clean_opt(normalized.website_url.as_deref());
    let notes = clean_opt(normalized.notes.as_deref());

    let mut conn = open_rw_db(db_path)?;
    let tx = conn
        .transaction()
        .map_err(|e| format!("开启事务失败: {e}"))?;

    let max_sort: i64 = tx
        .query_row(
            "SELECT COALESCE(MAX(sort_index), -1) FROM providers WHERE app_type = ?1",
            params![app_type],
            |r| r.get(0),
        )
        .unwrap_or(-1);

    if set_as_current {
        tx.execute(
            "UPDATE providers SET is_current = 0 WHERE app_type = ?1",
            params![app_type],
        )
        .map_err(|e| format!("更新当前供应商状态失败: {e}"))?;
    }

    tx.execute(
        "INSERT INTO providers (
            id, app_type, name, website_url, category, created_at,
            sort_index, notes, meta, is_current, settings_config
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            id,
            app_type,
            name,
            website_url,
            category,
            now_sec,
            max_sort + 1,
            notes,
            meta,
            if set_as_current { 1 } else { 0 },
            settings_config,
        ],
    )
    .map_err(|e| format!("写入供应商失败: {e}"))?;

    let commit = || tx.commit().map_err(|e| format!("提交事务失败: {e}"));
    let backup_dir = if set_as_current {
        Some(client_config::apply(db_path.parent().unwrap(), client_path,
            &app_type, &name, &settings_config, commit)?)
    } else {
        commit()?;
        None
    };
    Ok(AddProviderResult {
        ok: true, id, app_type, name, is_current: set_as_current, backup_dir,
    })
}

fn switch_provider_in_db(db_path: &Path, client_path: &Path, id: &str, app_type: &str) -> Result<String, String> {
    let id = id.trim();
    if id.is_empty() || !ALLOWED_APP_TYPES.contains(&app_type) {
        return Err("请选择有效的应用和厂商".to_string());
    }
    let mut conn = open_rw_db(db_path)?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| format!("开启事务失败: {e}"))?;
    let (name, settings): (String, String) = tx.query_row(
        "SELECT name, settings_config FROM providers WHERE id = ?1 AND app_type = ?2",
        params![id, app_type], |row| Ok((row.get(0)?, row.get(1)?)),
    ).map_err(|_| "未找到指定厂商，请重新选择")?;

    tx.execute(
        "UPDATE providers SET is_current = 0 WHERE app_type = ?1",
        params![app_type],
    )
    .map_err(|e| format!("重置当前供应商失败: {e}"))?;

    tx.execute(
        "UPDATE providers SET is_current = 1 WHERE id = ?1 AND app_type = ?2",
        params![id, app_type],
    )
    .map_err(|e| format!("切换当前供应商失败: {e}"))?;

    client_config::apply(db_path.parent().unwrap(), client_path, app_type, &name, &settings, || {
        tx.commit().map_err(|e| format!("提交事务失败: {e}"))
    })
}

pub fn delete_provider_in_db(db_path: &Path, id: &str, app_type: &str) -> Result<(), String> {
    let id = id.trim();
    let app_type = app_type.trim();
    if id.is_empty() || app_type.is_empty() {
        return Err("缺少供应商 ID 或应用类型".to_string());
    }
    let mut conn = open_rw_db(db_path)?;
    let tx = conn
        .transaction()
        .map_err(|e| format!("开启事务失败: {e}"))?;

    let affected = tx
        .execute(
            "DELETE FROM providers WHERE id = ?1 AND app_type = ?2",
            params![id, app_type],
        )
        .map_err(|e| format!("删除供应商失败: {e}"))?;
    if affected == 0 {
        return Err("未找到指定供应商".to_string());
    }
    let _ = tx.execute(
        "DELETE FROM provider_health WHERE provider_id = ?1 AND app_type = ?2",
        params![id, app_type],
    );

    tx.commit().map_err(|e| format!("提交事务失败: {e}"))?;
    Ok(())
}

pub fn add_provider(input: AddProviderInput) -> Result<AddProviderResult, String> {
    let path = client_config::config_path(&input.app_type.trim().to_lowercase())?;
    add_provider_in_db(&provider_db_path(), &path, input)
}

pub fn switch_provider(id: &str, app_type: &str) -> Result<String, String> {
    let path = client_config::config_path(app_type)?;
    switch_provider_in_db(&provider_db_path(), &path, id, app_type)
}

pub fn delete_provider(id: &str, app_type: &str) -> Result<(), String> {
    delete_provider_in_db(&provider_db_path(), id, app_type)
}

pub fn list_providers() -> Result<Value, String> {
    let path = provider_db_path();
    let mut configs = Map::new();
    for &app in ALLOWED_APP_TYPES {
        configs.insert(app.to_string(), json!(client_config::config_path(app)?));
    }
    let mut profiles = Vec::new();
    if path.exists() {
        let db = crate::open_read_only_db(&path).map_err(|e| format!("打开厂商库失败，{e}"))?;
        let mut stmt = db.prepare(
            "SELECT id, app_type, name, is_current, settings_config FROM providers
             ORDER BY app_type, is_current DESC, sort_index, name",
        ).map_err(|e| format!("读取厂商失败，{e}"))?;
        let rows = stmt.query_map([], |row| {
            let raw: String = row.get(4)?;
            let cfg = crate::safe_parse_json(Some(&raw));
            let (base_url, key) = crate::extract_provider_api_info(Some(&raw));
            // Never return settings_config, URL query strings, headers or credentials.
            let host = url::Url::parse(&base_url).ok()
                .and_then(|url| url.host_str().map(str::to_owned));
            let model = cfg["model"].as_str()
                .or_else(|| cfg["env"]["ANTHROPIC_MODEL"].as_str())
                .or_else(|| cfg["env"]["GEMINI_MODEL"].as_str());
            Ok(json!({
                "id": row.get::<_, String>(0)?, "appType": row.get::<_, String>(1)?,
                "name": row.get::<_, String>(2)?, "isCurrent": row.get::<_, bool>(3)?,
                "host": host, "model": model, "hasKey": !key.is_empty(),
            }))
        }).map_err(|e| e.to_string())?;
        for row in rows {
            profiles.push(row.map_err(|e| e.to_string())?);
        }
    }
    Ok(json!({ "ok": true, "providers": profiles, "configPaths": configs }))
}

/// The Antigravity CLI only accepts Gemini keys through its process environment.
/// Do not change shared Windows environment variables or the Gemini CLI's .env.
pub fn agy_environment() -> Result<Vec<(String, String)>, String> {
    let path = provider_db_path();
    if !path.exists() { return Ok(Vec::new()); }
    let db = crate::open_read_only_db(&path).map_err(|e| e.to_string())?;
    let raw = db.query_row(
        "SELECT settings_config FROM providers WHERE app_type='agy' AND is_current=1 LIMIT 1",
        [], |r| r.get::<_, String>(0),
    );
    let settings = match raw {
        Ok(raw) => crate::safe_parse_json(Some(&raw)),
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    Ok(["GEMINI_API_KEY", "GOOGLE_GEMINI_BASE_URL"].into_iter().filter_map(|key| {
        settings["env"][key].as_str().map(|v| (key.to_string(), v.to_string()))
    }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_read_only_db;

    #[test]
    fn provider_crud_lifecycle() {
        let dir = std::env::temp_dir().join(format!("cc-pet-prov-test-{}", chrono::Utc::now().timestamp_millis()));
        let db_path = dir.join("providers.db");

        let res1 = add_provider_in_db(
            &db_path,
            &dir.join("settings.json"),
            AddProviderInput {
                app_type: "claude".to_string(),
                name: "DeepSeek".to_string(),
                website_url: Some("https://platform.deepseek.com".to_string()),
                category: Some("cn_official".to_string()),
                api_key: Some("sk-ds-test".to_string()),
                base_url: Some("https://api.deepseek.com/anthropic".to_string()),
                model: Some("deepseek-chat".to_string()),
                haiku_model: None,
                sonnet_model: None,
                opus_model: None,
                notes: Some("test note".to_string()),
                set_as_current: Some(true),
            },
        )
        .expect("add provider 1");
        assert!(res1.is_current);

        let res2 = add_provider_in_db(
            &db_path,
            &dir.join("settings.json"),
            AddProviderInput {
                app_type: "claude".to_string(),
                name: "Zhipu GLM".to_string(),
                website_url: None,
                category: Some("cn_official".to_string()),
                api_key: Some("sk-glm-test".to_string()),
                base_url: Some("https://open.bigmodel.cn/api/anthropic".to_string()),
                model: Some("glm-4.7".to_string()),
                haiku_model: None,
                sonnet_model: None,
                opus_model: None,
                notes: None,
                set_as_current: Some(true),
            },
        )
        .expect("add provider 2");

        let conn = open_read_only_db(&db_path).expect("open ro");
        let cur1: i64 = conn
            .query_row("SELECT is_current FROM providers WHERE id = ?1", params![res1.id], |r| r.get(0))
            .unwrap();
        let cur2: i64 = conn
            .query_row("SELECT is_current FROM providers WHERE id = ?1", params![res2.id], |r| r.get(0))
            .unwrap();
        assert_eq!(cur1, 0);
        assert_eq!(cur2, 1);
        drop(conn);

        switch_provider_in_db(&db_path, &dir.join("settings.json"), &res1.id, "claude").expect("switch");
        let conn = open_read_only_db(&db_path).expect("open ro");
        let cur1_after: i64 = conn
            .query_row("SELECT is_current FROM providers WHERE id = ?1", params![res1.id], |r| r.get(0))
            .unwrap();
        assert_eq!(cur1_after, 1);
        drop(conn);

        delete_provider_in_db(&db_path, &res2.id, "claude").expect("delete");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
