//! Library storage: uses CC Switch (`~/.cc-switch/cc-switch.db`) when installed,
//! or falls back to CC Pet's own library (`%APPDATA%\cc-pet\library\extensions.db`).
use crate::targets::Paths;
use rusqlite::{params_from_iter, Connection, OpenFlags, types::Value as SqlValue};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LibraryKind {
    CcSwitch,
    CcPet,
    #[default]
    None,
}

impl LibraryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LibraryKind::CcSwitch => "cc-switch",
            LibraryKind::CcPet => "cc-pet",
            LibraryKind::None => "none",
        }
    }

    pub fn source_label(self) -> &'static str {
        match self {
            LibraryKind::CcSwitch => "CC Switch 库",
            LibraryKind::CcPet => "CC Pet 库",
            LibraryKind::None => "未纳管",
        }
    }
}

pub struct LibSkill {
    pub id: String,
    pub name: String,
    pub directory: String,
    pub description: Option<String>,
    pub enabled: BTreeMap<String, bool>,
}

pub struct LibMcp {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub config: Value,
    pub enabled: BTreeMap<String, bool>,
}

#[derive(Default)]
pub struct Library {
    pub kind: LibraryKind,
    pub present: bool,
    pub db_path: PathBuf,
    pub skills_dir: Option<PathBuf>,
    pub skills: Vec<LibSkill>,
    pub mcp: Vec<LibMcp>,
    pub error: Option<String>,
}

pub fn load(p: &Paths, client_ids: &[&str]) -> Library {
    let cc_switch_db = p.cc_switch_dir.join("cc-switch.db");
    let cc_pet_db = p.cc_pet_library_dir().join("extensions.db");

    let (kind, db_path, s_dir) = if cc_switch_db.is_file() {
        (LibraryKind::CcSwitch, cc_switch_db, cc_switch_skills_dir(p))
    } else if cc_pet_db.is_file() {
        (LibraryKind::CcPet, cc_pet_db, p.cc_pet_library_dir().join("skills"))
    } else {
        return Library { db_path: cc_switch_db, ..Default::default() };
    };

    let mut lib = Library {
        kind,
        present: true,
        db_path: db_path.clone(),
        skills_dir: Some(s_dir),
        ..Default::default()
    };
    let conn = match cc_pet_sources::open_read_only_db(&db_path) {
        Ok(c) => c,
        Err(e) => {
            lib.error = Some(format!("打开{}失败，{e}", kind.source_label()));
            return lib;
        }
    };
    match read_skills(&conn, client_ids) {
        Ok(v) => lib.skills = v,
        Err(e) => lib.error = Some(format!("读取{}的 skills 表失败，{e}", kind.source_label())),
    }
    match read_mcp(&conn, client_ids) {
        Ok(v) => lib.mcp = v,
        Err(e) => lib.error = Some(format!("读取{}的 mcp_servers 表失败，{e}", kind.source_label())),
    }
    lib
}

/// Open the active library DB for writing (creating CC Pet's own library if CC Switch isn't installed).
/// Returns `(conn, kind, db_path, skills_dir)`.
pub fn open_writable(p: &Paths) -> Result<(Connection, LibraryKind, PathBuf, PathBuf), String> {
    let cc_switch_db = p.cc_switch_dir.join("cc-switch.db");
    if cc_switch_db.is_file() {
        let conn = Connection::open_with_flags(
            &cc_switch_db,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| format!("打开 CC Switch 库失败，{e}"))?;
        let _ = conn.busy_timeout(Duration::from_millis(3000));
        let s_dir = cc_switch_skills_dir(p);
        fs::create_dir_all(&s_dir).map_err(|e| format!("创建库目录 {} 失败，{e}", s_dir.display()))?;
        return Ok((conn, LibraryKind::CcSwitch, cc_switch_db, s_dir));
    }

    let lib_dir = p.cc_pet_library_dir();
    let s_dir = lib_dir.join("skills");
    fs::create_dir_all(&s_dir).map_err(|e| format!("创建 CC Pet 库目录失败，{e}"))?;
    let db_path = lib_dir.join("extensions.db");
    let conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("打开 CC Pet 库失败，{e}"))?;
    let _ = conn.busy_timeout(Duration::from_millis(3000));
    init_cc_pet_schema(&conn)?;
    Ok((conn, LibraryKind::CcPet, db_path, s_dir))
}

/// Resolve the skills directory that will be used on write (even if CC Pet DB hasn't been created yet).
pub fn writable_skills_dir(p: &Paths) -> PathBuf {
    let cc_switch_db = p.cc_switch_dir.join("cc-switch.db");
    if cc_switch_db.is_file() {
        cc_switch_skills_dir(p)
    } else {
        p.cc_pet_library_dir().join("skills")
    }
}

fn init_cc_pet_schema(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS skills (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT,
            directory TEXT NOT NULL,
            enabled_claude BOOLEAN NOT NULL DEFAULT 0,
            enabled_codex BOOLEAN NOT NULL DEFAULT 0,
            enabled_agy BOOLEAN NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS mcp_servers (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            server_config TEXT NOT NULL,
            description TEXT,
            enabled_claude BOOLEAN NOT NULL DEFAULT 0,
            enabled_codex BOOLEAN NOT NULL DEFAULT 0,
            enabled_agy BOOLEAN NOT NULL DEFAULT 0
        );
        "#,
    )
    .map_err(|e| format!("初始化 CC Pet 库结构失败，{e}"))
}

/// CC Switch stores skills in its own folder unless the user moved them to the shared one.
fn cc_switch_skills_dir(p: &Paths) -> PathBuf {
    let location = fs::read(p.cc_switch_dir.join("settings.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.get("skillStorageLocation").and_then(|s| s.as_str()).map(str::to_owned));
    match location.as_deref() {
        None | Some("cc_switch") => p.cc_switch_dir.join("skills"),
        Some(_) => p.home.join(".agents").join("skills"),
    }
}

struct ColInfo {
    name: String,
    col_type: String,
    not_null: bool,
    has_default: bool,
}

fn table_info(conn: &Connection, table: &str) -> rusqlite::Result<Vec<ColInfo>> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info(\"{table}\")"))?;
    let rows = stmt.query_map([], |r| {
        Ok(ColInfo {
            name: r.get::<_, String>(1)?,
            col_type: r.get::<_, String>(2).unwrap_or_default(),
            not_null: r.get::<_, i64>(3).unwrap_or(0) != 0,
            has_default: r.get::<_, Option<String>>(4)?.is_some(),
        })
    })?;
    rows.collect()
}

fn columns(conn: &Connection, table: &str) -> rusqlite::Result<HashSet<String>> {
    Ok(table_info(conn, table)?.into_iter().map(|c| c.name).collect())
}

/// Older CC Switch versions lack some `enabled_<client>` columns; only select those that exist.
fn enabled_columns<'a>(cols: &HashSet<String>, client_ids: &[&'a str]) -> Vec<&'a str> {
    client_ids.iter().copied().filter(|c| cols.contains(&format!("enabled_{c}"))).collect()
}

fn read_skills(conn: &Connection, client_ids: &[&str]) -> rusqlite::Result<Vec<LibSkill>> {
    let cols = columns(conn, "skills")?;
    if cols.is_empty() {
        return Ok(Vec::new());
    }
    let flags = enabled_columns(&cols, client_ids);
    let flag_sql: String = flags.iter().map(|c| format!(", enabled_{c}")).collect();
    let sql = format!("SELECT id, name, directory, description{flag_sql} FROM skills");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| {
        let mut enabled = BTreeMap::new();
        for (i, c) in flags.iter().enumerate() {
            enabled.insert(c.to_string(), r.get::<_, Option<bool>>(4 + i)?.unwrap_or(false));
        }
        Ok(LibSkill {
            id: r.get(0)?,
            name: r.get(1)?,
            directory: r.get(2)?,
            description: r.get(3)?,
            enabled,
        })
    })?;
    rows.collect()
}

fn read_mcp(conn: &Connection, client_ids: &[&str]) -> rusqlite::Result<Vec<LibMcp>> {
    let cols = columns(conn, "mcp_servers")?;
    if cols.is_empty() {
        return Ok(Vec::new());
    }
    let flags = enabled_columns(&cols, client_ids);
    let flag_sql: String = flags.iter().map(|c| format!(", enabled_{c}")).collect();
    let sql = format!("SELECT id, name, description, server_config{flag_sql} FROM mcp_servers");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| {
        let mut enabled = BTreeMap::new();
        for (i, c) in flags.iter().enumerate() {
            enabled.insert(c.to_string(), r.get::<_, Option<bool>>(4 + i)?.unwrap_or(false));
        }
        let raw: Option<String> = r.get(3)?;
        Ok(LibMcp {
            id: r.get(0)?,
            name: r.get(1)?,
            description: r.get(2)?,
            config: raw.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null),
            enabled,
        })
    })?;
    rows.collect()
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn fallback_not_null(col: &ColInfo) -> SqlValue {
    let ty = col.col_type.to_ascii_uppercase();
    if ty.contains("INT") || ty.contains("BOOL") {
        if col.name.contains("at") || col.name.contains("time") {
            SqlValue::Integer(now_unix_secs())
        } else {
            SqlValue::Integer(0)
        }
    } else if ty.contains("REAL") || ty.contains("FLOA") || ty.contains("DOUB") {
        SqlValue::Real(0.0)
    } else {
        SqlValue::Text(String::new())
    }
}

/// Update `enabled_<client>` for an existing skill row in the active library.
pub fn set_skill_enabled(p: &Paths, directory: &str, client_id: &str, enabled: bool) -> Result<Option<PathBuf>, String> {
    let (conn, _, db_path, _) = open_writable(p)?;
    let cols = columns(&conn, "skills").map_err(|e| format!("读取 skills 表结构失败，{e}"))?;
    let flag_col = format!("enabled_{client_id}");
    if !cols.contains(&flag_col) {
        return Ok(None);
    }
    let sql = format!("UPDATE skills SET \"{flag_col}\" = ?1 WHERE directory = ?2");
    conn.execute(&sql, rusqlite::params![enabled, directory])
        .map_err(|e| format!("更新库中 Skill 状态失败，{e}"))?;
    Ok(Some(db_path))
}

/// Insert or update a skill row in the active library.
pub fn upsert_skill(
    p: &Paths,
    directory: &str,
    name: &str,
    description: Option<&str>,
    enabled: &BTreeMap<String, bool>,
) -> Result<PathBuf, String> {
    let (conn, _, db_path, _) = open_writable(p)?;
    let info = table_info(&conn, "skills").map_err(|e| format!("读取 skills 表结构失败，{e}"))?;
    let col_names: HashSet<String> = info.iter().map(|c| c.name.clone()).collect();

    let existing_id: Option<String> = conn
        .query_row("SELECT id FROM skills WHERE directory = ?1 LIMIT 1", [directory], |r| r.get(0))
        .ok();

    if let Some(id) = existing_id {
        let mut sets = vec!["name = ?1".to_string(), "description = ?2".to_string()];
        let mut vals: Vec<SqlValue> = vec![
            SqlValue::Text(name.to_string()),
            description.map(|s| SqlValue::Text(s.to_string())).unwrap_or(SqlValue::Null),
        ];
        for (client_id, &flag) in enabled {
            let col = format!("enabled_{client_id}");
            if col_names.contains(&col) {
                vals.push(SqlValue::Integer(if flag { 1 } else { 0 }));
                sets.push(format!("\"{col}\" = ?{}", vals.len()));
            }
        }
        vals.push(SqlValue::Text(id));
        let sql = format!("UPDATE skills SET {} WHERE id = ?{}", sets.join(", "), vals.len());
        conn.execute(&sql, params_from_iter(vals))
            .map_err(|e| format!("更新库中 Skill 记录失败，{e}"))?;
    } else {
        let mut cols = Vec::new();
        let mut vals: Vec<SqlValue> = Vec::new();
        let mut inserted = HashSet::new();
        let mut push = |c: &str, v: SqlValue| {
            if col_names.contains(c) && inserted.insert(c.to_string()) {
                cols.push(format!("\"{c}\""));
                vals.push(v);
            }
        };
        push("id", SqlValue::Text(format!("local:{directory}")));
        push("name", SqlValue::Text(name.to_string()));
        push("directory", SqlValue::Text(directory.to_string()));
        push(
            "description",
            description.map(|s| SqlValue::Text(s.to_string())).unwrap_or(SqlValue::Null),
        );
        for (client_id, &flag) in enabled {
            let col = format!("enabled_{client_id}");
            push(&col, SqlValue::Integer(if flag { 1 } else { 0 }));
        }
        for ci in &info {
            if ci.not_null && !ci.has_default {
                push(&ci.name, fallback_not_null(ci));
            }
        }
        let placeholders: Vec<String> = (1..=vals.len()).map(|i| format!("?{i}")).collect();
        let sql = format!("INSERT INTO skills ({}) VALUES ({})", cols.join(", "), placeholders.join(", "));
        conn.execute(&sql, params_from_iter(vals))
            .map_err(|e| format!("写入库中 Skill 记录失败，{e}"))?;
    }
    Ok(db_path)
}

/// Update `enabled_<client>` for an existing MCP row in the active library.
pub fn set_mcp_enabled(p: &Paths, key: &str, client_id: &str, enabled: bool) -> Result<Option<PathBuf>, String> {
    let (conn, _, db_path, _) = open_writable(p)?;
    let cols = columns(&conn, "mcp_servers").map_err(|e| format!("读取 mcp_servers 表结构失败，{e}"))?;
    let flag_col = format!("enabled_{client_id}");
    if !cols.contains(&flag_col) {
        return Ok(None);
    }
    let sql = format!("UPDATE mcp_servers SET \"{flag_col}\" = ?1 WHERE id = ?2 OR name = ?2");
    conn.execute(&sql, rusqlite::params![enabled, key])
        .map_err(|e| format!("更新库中 MCP 状态失败，{e}"))?;
    Ok(Some(db_path))
}

/// Insert or update an MCP row in the active library.
pub fn upsert_mcp(
    p: &Paths,
    key: &str,
    name: &str,
    description: Option<&str>,
    server_config: &Value,
    enabled: &BTreeMap<String, bool>,
) -> Result<PathBuf, String> {
    let (conn, _, db_path, _) = open_writable(p)?;
    let info = table_info(&conn, "mcp_servers").map_err(|e| format!("读取 mcp_servers 表结构失败，{e}"))?;
    let col_names: HashSet<String> = info.iter().map(|c| c.name.clone()).collect();
    let cfg_json = serde_json::to_string(server_config).map_err(|e| format!("序列化 MCP 配置失败，{e}"))?;

    let existing_id: Option<String> = conn
        .query_row(
            "SELECT id FROM mcp_servers WHERE id = ?1 OR name = ?1 LIMIT 1",
            [key],
            |r| r.get(0),
        )
        .ok();

    if let Some(id) = existing_id {
        let mut sets = vec!["server_config = ?1".to_string()];
        let mut vals: Vec<SqlValue> = vec![SqlValue::Text(cfg_json)];
        if let Some(desc) = description {
            vals.push(SqlValue::Text(desc.to_string()));
            sets.push(format!("description = ?{}", vals.len()));
        }
        for (client_id, &flag) in enabled {
            let col = format!("enabled_{client_id}");
            if col_names.contains(&col) {
                vals.push(SqlValue::Integer(if flag { 1 } else { 0 }));
                sets.push(format!("\"{col}\" = ?{}", vals.len()));
            }
        }
        vals.push(SqlValue::Text(id));
        let sql = format!("UPDATE mcp_servers SET {} WHERE id = ?{}", sets.join(", "), vals.len());
        conn.execute(&sql, params_from_iter(vals))
            .map_err(|e| format!("更新库中 MCP 记录失败，{e}"))?;
    } else {
        let mut cols = Vec::new();
        let mut vals: Vec<SqlValue> = Vec::new();
        let mut inserted = HashSet::new();
        let mut push = |c: &str, v: SqlValue| {
            if col_names.contains(c) && inserted.insert(c.to_string()) {
                cols.push(format!("\"{c}\""));
                vals.push(v);
            }
        };
        push("id", SqlValue::Text(key.to_string()));
        push("name", SqlValue::Text(name.to_string()));
        push("server_config", SqlValue::Text(cfg_json));
        push(
            "description",
            description.map(|s| SqlValue::Text(s.to_string())).unwrap_or(SqlValue::Null),
        );
        for (client_id, &flag) in enabled {
            let col = format!("enabled_{client_id}");
            push(&col, SqlValue::Integer(if flag { 1 } else { 0 }));
        }
        for ci in &info {
            if ci.not_null && !ci.has_default {
                push(&ci.name, fallback_not_null(ci));
            }
        }
        let placeholders: Vec<String> = (1..=vals.len()).map(|i| format!("?{i}")).collect();
        let sql = format!(
            "INSERT INTO mcp_servers ({}) VALUES ({})",
            cols.join(", "),
            placeholders.join(", ")
        );
        conn.execute(&sql, params_from_iter(vals))
            .map_err(|e| format!("写入库中 MCP 记录失败，{e}"))?;
    }
    Ok(db_path)
}

pub fn active_db_path(p: &Paths) -> PathBuf {
    let cc_switch_db = p.cc_switch_dir.join("cc-switch.db");
    if cc_switch_db.is_file() {
        cc_switch_db
    } else {
        p.cc_pet_library_dir().join("extensions.db")
    }
}

pub fn is_same_canonical(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}
