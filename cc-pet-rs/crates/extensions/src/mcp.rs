//! Read MCP servers from every client config, normalise them, and compare with the library.
//! Values of `env` and `headers` never leave this module: only their key names do.
use crate::library::Library;
use crate::targets::{Client, McpFile, McpFormat, Paths};
use crate::{display_path, plugins, State};
use jsonc_parser::common::Ranged;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    /// stdio | http | sse | unknown
    pub kind: &'static str,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub env: BTreeMap<String, String>,
    pub headers: BTreeMap<String, String>,
    pub disabled: bool,
}

impl Server {
    /// Two configs count as the same server when they would launch / reach the same thing.
    /// http vs sse is not compared: clients spell the same remote server differently.
    pub fn fingerprint(&self) -> String {
        let remote = matches!(self.kind, "http" | "sse");
        let canon = json!([remote, self.command, self.args, self.url, self.env, self.headers]);
        blake3::hash(canon.to_string().as_bytes()).to_hex()[..16].to_string()
    }

    /// Safe to show: secrets in args are masked, URL credentials and query values removed.
    pub fn public(&self) -> Value {
        json!({
            "kind": self.kind,
            "command": self.command,
            "args": redact_args(&self.args),
            "url": self.url.as_deref().map(sanitize_url),
            "envKeys": self.env.keys().collect::<Vec<_>>(),
            "headerKeys": self.headers.keys().collect::<Vec<_>>(),
        })
    }
}

fn str_map(v: Option<&Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(obj) = v.and_then(|v| v.as_object()) {
        for (k, v) in obj {
            let s = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            out.insert(k.clone(), s);
        }
    }
    out
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(|v| v.as_array())
        .map(|a| a.iter().map(|x| x.as_str().map(str::to_owned).unwrap_or_else(|| x.to_string())).collect())
        .unwrap_or_default()
}

/// Accepts every client's spelling: Claude / Antigravity / Codex / CC Switch (plus the
/// `type: local|remote` + command-array form some tools export).
pub fn normalize(v: &Value, format: McpFormat) -> Server {
    let get = |k: &str| v.get(k);
    let ty = get("type").and_then(|t| t.as_str()).unwrap_or("").to_ascii_lowercase();
    let (command, mut args) = match get("command") {
        Some(Value::Array(parts)) => {
            let parts: Vec<String> = parts.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect();
            (parts.first().cloned(), parts.get(1..).map(<[String]>::to_vec).unwrap_or_default())
        }
        Some(Value::String(s)) => (Some(s.clone()), Vec::new()),
        _ => (None, Vec::new()),
    };
    args.extend(strings(get("args")));
    let http_url = get("httpUrl").and_then(|u| u.as_str());
    let url = http_url
        .or_else(|| get("url").and_then(|u| u.as_str()))
        .or_else(|| get("serverUrl").and_then(|u| u.as_str()))
        .map(str::to_owned);
    let kind = match ty.as_str() {
        "stdio" | "local" => "stdio",
        "http" | "streamable-http" | "streamablehttp" | "remote" => "http",
        "sse" => "sse",
        _ if command.is_some() => "stdio",
        _ if http_url.is_some() => "http",
        // Antigravity (Gemini-style) configs use `url` for SSE and `httpUrl` for streamable HTTP.
        _ if url.is_some() && format == McpFormat::McpServersJson && get("serverUrl").is_none() => "sse",
        _ if url.is_some() => "http",
        _ => "unknown",
    };
    let env = if get("environment").is_some() { str_map(get("environment")) } else { str_map(get("env")) };
    let headers = if get("http_headers").is_some() { str_map(get("http_headers")) } else { str_map(get("headers")) };
    let disabled = get("enabled").and_then(|e| e.as_bool()) == Some(false)
        || get("disabled").and_then(|e| e.as_bool()) == Some(true);
    Server { kind, command, args, url, env, headers, disabled }
}

pub fn redact_args(args: &[String]) -> Vec<String> {
    const MASK: &str = "••••";
    let secret_word = |s: &str| {
        let l = s.to_ascii_lowercase();
        ["key", "token", "secret", "password", "passwd", "auth", "bearer", "credential"].iter().any(|w| l.contains(w))
    };
    let looks_secret = |s: &str| {
        let prefixes = ["sk-", "sk_", "ghp_", "gho_", "github_pat_", "xoxb-", "xoxp-", "glpat-", "AKIA", "AIza", "Bearer "];
        prefixes.iter().any(|p| s.starts_with(p))
            || (s.len() >= 32 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '=' | '+')))
    };
    let mut out = Vec::with_capacity(args.len());
    let mut mask_next = false;
    for a in args {
        if mask_next {
            out.push(MASK.to_string());
            mask_next = false;
            continue;
        }
        if let Some((k, _)) = a.split_once('=').filter(|(k, _)| k.starts_with('-') || secret_word(k)) {
            if secret_word(k) {
                out.push(format!("{k}={MASK}"));
                continue;
            }
        }
        if a.starts_with('-') && !a.contains('=') && secret_word(a) {
            out.push(a.clone());
            mask_next = true;
            continue;
        }
        if looks_secret(a) {
            out.push(MASK.to_string());
            continue;
        }
        out.push(a.clone());
    }
    out
}

pub fn sanitize_url(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(mut u) => {
            let had_query = u.query().is_some_and(|q| !q.is_empty());
            let _ = u.set_username("");
            let _ = u.set_password(None);
            u.set_query(None);
            u.set_fragment(None);
            let mut s = u.to_string();
            if had_query {
                s.push_str("?…");
            }
            s
        }
        Err(_) => "（无法解析的地址）".to_string(),
    }
}

// ---------- reading client files ----------

fn toml_to_json(item: &toml_edit::Item) -> Value {
    use toml_edit::{Item, Value as TV};
    fn val(v: &TV) -> Value {
        match v {
            TV::String(s) => Value::String(s.value().clone()),
            TV::Integer(i) => json!(*i.value()),
            TV::Float(f) => json!(*f.value()),
            TV::Boolean(b) => Value::Bool(*b.value()),
            TV::Datetime(d) => Value::String(d.value().to_string()),
            TV::Array(a) => Value::Array(a.iter().map(val).collect()),
            TV::InlineTable(t) => Value::Object(t.iter().map(|(k, v)| (k.to_string(), val(v))).collect()),
        }
    }
    match item {
        Item::None => Value::Null,
        Item::Value(v) => val(v),
        Item::Table(t) => Value::Object(t.iter().map(|(k, v)| (k.to_string(), toml_to_json(v))).collect::<Map<_, _>>()),
        Item::ArrayOfTables(a) => Value::Array(a.iter().map(|t| toml_to_json(&toml_edit::Item::Table(t.clone()))).collect()),
    }
}

/// `Ok(None)` when the file does not exist.
pub fn read_file(file: &McpFile) -> Result<Option<Vec<(String, Value)>>, String> {
    let bytes = match std::fs::read(&file.path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("读取失败，{e}")),
    };
    let text = String::from_utf8(bytes).map_err(|_| "不是 UTF-8 文件".to_string())?;
    let text = text.trim_start_matches('\u{feff}');
    let map: Value = match file.format {
        McpFormat::CodexToml => {
            let doc: toml_edit::DocumentMut = text.parse().map_err(|_| "TOML 格式有误".to_string())?;
            doc.get("mcp_servers").map(toml_to_json).unwrap_or(Value::Null)
        }
        McpFormat::McpServersJson => {
            let root = jsonc_parser::parse_to_serde_value(text, &Default::default())
                .map_err(|_| "JSON 格式有误".to_string())?
                .unwrap_or(Value::Null);
            root.get("mcpServers").cloned().unwrap_or(Value::Null)
        }
    };
    Ok(Some(
        map.as_object()
            .map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default(),
    ))
}

struct Seen {
    server: Server,
    path: String,
}

pub struct McpScan {
    pub rows: Vec<Value>,
    /// client id -> [(file, error)]
    pub errors: BTreeMap<&'static str, Vec<(String, String)>>,
    pub claude_project_servers: usize,
}

pub fn list(p: &Paths, clients: &[Client], lib: &Library) -> McpScan {
    let mut errors: BTreeMap<&'static str, Vec<(String, String)>> = BTreeMap::new();
    let mut found: BTreeMap<String, BTreeMap<&'static str, Seen>> = BTreeMap::new();
    for c in clients {
        for file in &c.mcp_files {
            match read_file(file) {
                Ok(Some(entries)) => {
                    for (name, v) in entries {
                        let server = normalize(&v, file.format);
                        found
                            .entry(name)
                            .or_default()
                            .entry(c.id)
                            .or_insert(Seen { server, path: display_path(&file.path) });
                    }
                }
                Ok(None) => {}
                Err(e) => errors.entry(c.id).or_default().push((display_path(&file.path), e)),
            }
        }
    }

    let mut keys: Vec<String> = found.keys().cloned().collect();
    for m in &lib.mcp {
        if !keys.contains(&m.id) && !keys.contains(&m.name) {
            keys.push(m.id.clone());
        }
    }
    keys.sort_by_key(|k| k.to_lowercase());

    let mut rows = Vec::new();
    for key in keys {
        let per_client = found.remove(&key).unwrap_or_default();
        let lib_entry = lib.mcp.iter().find(|m| m.id == key).or_else(|| lib.mcp.iter().find(|m| m.name == key));
        let lib_server = lib_entry.map(|m| normalize(&m.config, McpFormat::McpServersJson));
        let lib_fp = lib_server.as_ref().map(Server::fingerprint);

        let fps: Vec<String> = per_client.values().map(|s| s.server.fingerprint()).collect();
        let clients_diverge = lib_entry.is_none() && fps.windows(2).any(|w| w[0] != w[1]);

        let mut states = BTreeMap::new();
        for c in clients {
            let flag = lib_entry.and_then(|m| m.enabled.get(c.id).copied());
            let st = match per_client.get(c.id) {
                None if flag == Some(true) => State::drifted(None, None, "库里标记为已启用，但客户端配置里没有"),
                None => State::disabled(),
                Some(seen) => {
                    let path = Some(seen.path.clone());
                    if seen.server.disabled {
                        State::off_in_config(path)
                    } else if clients_diverge {
                        State::drifted(path, None, "和其他客户端里的同名配置不同")
                    } else if lib_fp.as_ref().is_some_and(|fp| *fp != seen.server.fingerprint()) {
                        State::drifted(path, None, "配置和库里的不一样")
                    } else if flag == Some(false) {
                        State::drifted(path, None, "客户端里有，但库里标记为未启用")
                    } else {
                        State::enabled(path, None)
                    }
                }
            };
            states.insert(c.id.to_string(), st.to_json());
        }
        // Prefer the library definition for display; otherwise the first client's.
        let shown = lib_server.clone().or_else(|| per_client.values().next().map(|s| s.server.clone()));
        let (source, label) = if lib_entry.is_some() { ("library", lib.kind.source_label()) } else { ("unmanaged", "未纳管") };
        let issues: Vec<&str> = if shown.as_ref().is_some_and(|s| s.kind == "unknown") {
            vec!["看不懂这条配置：既没有 command 也没有 url，客户端大概率也无法使用"]
        } else {
            Vec::new()
        };
        rows.push(json!({
            "key": key,
            "name": lib_entry.map(|m| m.name.clone()).unwrap_or_else(|| key.clone()),
            "description": lib_entry.and_then(|m| m.description.clone()).filter(|d| !d.is_empty()),
            "source": source,
            "sourceLabel": label,
            "server": shown.map(|s| s.public()),
            "states": states,
            "issues": issues,
        }));
    }

    for plugin in plugins::installed(p) {
        for (name, v) in plugins::mcp_servers(&plugin) {
            let server = normalize(&v, McpFormat::McpServersJson);
            let mut states = BTreeMap::new();
            for c in clients {
                let st = if c.id == "claude" {
                    State::readonly(Some(display_path(&plugin.path)), plugin.enabled)
                } else {
                    State::disabled()
                };
                states.insert(c.id.to_string(), st.to_json());
            }
            rows.push(json!({
                "key": format!("plugin:{}:{name}", plugin.id),
                "name": name,
                "description": null,
                "source": "plugin",
                "sourceLabel": format!("来自插件 {}", plugin.short_name()),
                "server": server.public(),
                "states": states,
                "issues": [],
            }));
        }
    }

    McpScan { rows, errors, claude_project_servers: count_claude_project_servers(&p.claude_json) }
}

/// Canonical JSON representation stored in the library DB (`server_config`).
pub fn server_to_library_json(s: &Server) -> Value {
    let mut obj = Map::new();
    match s.kind {
        "stdio" => {
            obj.insert("type".into(), Value::String("stdio".into()));
            if let Some(cmd) = &s.command {
                obj.insert("command".into(), Value::String(cmd.clone()));
            }
            if !s.args.is_empty() {
                obj.insert("args".into(), Value::Array(s.args.iter().cloned().map(Value::String).collect()));
            }
            if !s.env.is_empty() {
                obj.insert(
                    "env".into(),
                    Value::Object(s.env.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect()),
                );
            }
        }
        "http" | "sse" => {
            obj.insert("type".into(), Value::String(s.kind.into()));
            if let Some(u) = &s.url {
                obj.insert("url".into(), Value::String(u.clone()));
            }
            if !s.headers.is_empty() {
                obj.insert(
                    "headers".into(),
                    Value::Object(s.headers.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect()),
                );
            }
        }
        _ => {
            if let Some(cmd) = &s.command {
                obj.insert("command".into(), Value::String(cmd.clone()));
            }
            if let Some(u) = &s.url {
                obj.insert("url".into(), Value::String(u.clone()));
            }
        }
    }
    Value::Object(obj)
}

/// Format a `Server` for a JSON `mcpServers` file (Claude Code or Antigravity).
pub fn server_to_client_json(s: &Server, client_id: &str, disabled: bool) -> Value {
    let mut obj = Map::new();
    match s.kind {
        "stdio" => {
            if client_id == "claude" {
                obj.insert("type".into(), Value::String("stdio".into()));
            }
            if let Some(cmd) = &s.command {
                obj.insert("command".into(), Value::String(cmd.clone()));
            }
            if !s.args.is_empty() {
                obj.insert("args".into(), Value::Array(s.args.iter().cloned().map(Value::String).collect()));
            }
            if !s.env.is_empty() {
                obj.insert(
                    "env".into(),
                    Value::Object(s.env.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect()),
                );
            }
        }
        "http" | "sse" => {
            if client_id == "agy" {
                if let Some(u) = &s.url {
                    if s.kind == "http" {
                        obj.insert("httpUrl".into(), Value::String(u.clone()));
                    } else {
                        obj.insert("url".into(), Value::String(u.clone()));
                    }
                }
            } else {
                obj.insert("type".into(), Value::String(s.kind.into()));
                if let Some(u) = &s.url {
                    obj.insert("url".into(), Value::String(u.clone()));
                }
            }
            if !s.headers.is_empty() {
                obj.insert(
                    "headers".into(),
                    Value::Object(s.headers.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect()),
                );
            }
        }
        _ => {
            if let Some(cmd) = &s.command {
                obj.insert("command".into(), Value::String(cmd.clone()));
            }
            if let Some(u) = &s.url {
                obj.insert("url".into(), Value::String(u.clone()));
            }
        }
    }
    if disabled && client_id == "agy" {
        obj.insert("disabled".into(), Value::Bool(true));
    }
    Value::Object(obj)
}

/// Edit a JSON `mcpServers` document while preserving all other top-level keys and their order.
/// Uses `jsonc_parser` AST byte ranges to splice only the `mcpServers` value when possible.
pub fn edit_json_mcp(
    raw: &str,
    key: &str,
    op: JsonMcpEdit<'_>,
) -> Result<String, String> {
    if raw.trim().is_empty() {
        let mut servers = Map::new();
        match op {
            JsonMcpEdit::Upsert(val) => {
                servers.insert(key.to_string(), val.clone());
            }
            JsonMcpEdit::SetDisabled(_) => return Err("配置里找不到 mcpServers".to_string()),
            JsonMcpEdit::Remove => return Ok("{}".to_string()),
        }
        return serde_json::to_string_pretty(&json!({ "mcpServers": servers }))
            .map_err(|e| format!("序列化 JSON 失败，{e}"));
    }

    let doc_val = jsonc_parser::parse_to_serde_value(raw, &Default::default())
        .map_err(|_| "JSON 格式有误，已保留原文件".to_string())?
        .unwrap_or_else(|| json!({}));
    if !doc_val.is_object() {
        return Err("客户端配置应为 JSON 对象".to_string());
    }

    let mut servers = match doc_val.get("mcpServers") {
        Some(Value::Object(m)) => m.clone(),
        Some(_) => return Err("mcpServers 字段不是对象".to_string()),
        None => Map::new(),
    };

    match op {
        JsonMcpEdit::Upsert(val) => {
            servers.insert(key.to_string(), val.clone());
        }
        JsonMcpEdit::SetDisabled(flag) => {
            let entry = servers
                .get_mut(key)
                .and_then(|v| v.as_object_mut())
                .ok_or_else(|| format!("配置里找不到 MCP：{key}"))?;
            if flag {
                entry.insert("disabled".into(), Value::Bool(true));
            } else {
                entry.remove("disabled");
            }
        }
        JsonMcpEdit::Remove => {
            servers.remove(key);
        }
    }

    // Splice only the `mcpServers` object into the original text using AST byte ranges
    // so unrelated keys (e.g. `~/.claude.json`'s sessions/projects) keep their exact order & formatting.
    if let Ok(ast) = jsonc_parser::parse_to_ast(raw, &Default::default(), &Default::default()) {
        if let Some(jsonc_parser::ast::Value::Object(root_obj)) = ast.value {
            let pretty_servers = serde_json::to_string_pretty(&Value::Object(servers.clone()))
                .map_err(|e| format!("序列化 JSON 失败，{e}"))?;
            if let Some(prop) = root_obj.properties.iter().find(|p| p.name.as_str() == "mcpServers") {
                let start = prop.value.range().start;
                let end = prop.value.range().end;
                let indent = line_indent_at(raw, prop.range.start);
                let indented = indent_block(&pretty_servers, &indent);
                let mut out = String::with_capacity(raw.len() + indented.len());
                out.push_str(&raw[..start]);
                out.push_str(&indented);
                out.push_str(&raw[end..]);
                return Ok(out);
            } else {
                // Insert `"mcpServers": { ... }` right before the closing `}` of the root object.
                let close_brace = root_obj.range.end.saturating_sub(1);
                let has_props = !root_obj.properties.is_empty();
                let is_multiline = raw.contains('\n');
                let indented = if is_multiline {
                    indent_block(&pretty_servers, "  ")
                } else {
                    serde_json::to_string(&Value::Object(servers.clone()))
                        .map_err(|e| format!("序列化 JSON 失败，{e}"))?
                };
                let mut out = String::with_capacity(raw.len() + indented.len() + 32);
                let prefix = raw[..close_brace].trim_end();
                out.push_str(prefix);
                if has_props {
                    out.push(',');
                }
                if is_multiline {
                    out.push_str("\n  \"mcpServers\": ");
                    out.push_str(&indented);
                    out.push('\n');
                } else {
                    out.push_str("\"mcpServers\":");
                    out.push_str(&indented);
                }
                out.push_str(&raw[close_brace..]);
                return Ok(out);
            }
        }
    }

    let mut fallback = doc_val;
    fallback.as_object_mut().unwrap().insert("mcpServers".to_string(), Value::Object(servers));
    serde_json::to_string_pretty(&fallback).map_err(|e| format!("序列化 JSON 失败，{e}"))
}

fn line_indent_at(text: &str, pos: usize) -> String {
    let before = &text[..pos.min(text.len())];
    let line_start = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
    before[line_start..].chars().take_while(|c| *c == ' ' || *c == '\t').collect()
}

fn indent_block(s: &str, indent: &str) -> String {
    if indent.is_empty() {
        return s.to_string();
    }
    let mut lines = s.lines();
    let Some(first) = lines.next() else { return String::new() };
    let mut out = String::from(first);
    for l in lines {
        out.push('\n');
        out.push_str(indent);
        out.push_str(l);
    }
    out
}

pub enum JsonMcpEdit<'a> {
    Upsert(&'a Value),
    SetDisabled(bool),
    Remove,
}

/// Edit Codex `config.toml` `[mcp_servers.<key>]` while preserving comments and formatting.
pub fn edit_codex_toml_mcp(
    raw: &str,
    key: &str,
    op: CodexMcpEdit<'_>,
) -> Result<String, String> {
    use toml_edit::{Array, DocumentMut, Item, Table, value as tv};
    let mut doc: DocumentMut = if raw.trim().is_empty() {
        DocumentMut::new()
    } else {
        raw.parse().map_err(|_| "Codex config.toml 格式有误，已保留原文件".to_string())?
    };
    match op {
        CodexMcpEdit::Upsert(s, disabled) => {
            if !doc.contains_key("mcp_servers") {
                let mut t = Table::new();
                t.set_implicit(true);
                doc["mcp_servers"] = Item::Table(t);
            }
            let servers = doc["mcp_servers"]
                .as_table_mut()
                .ok_or_else(|| "mcp_servers 字段不是 TOML 表".to_string())?;
            let mut tbl = Table::new();
            match s.kind {
                "stdio" => {
                    if let Some(cmd) = &s.command {
                        tbl["command"] = tv(cmd.as_str());
                    }
                    if !s.args.is_empty() {
                        let mut arr = Array::new();
                        for a in &s.args {
                            arr.push(a.as_str());
                        }
                        tbl["args"] = tv(arr);
                    }
                    if !s.env.is_empty() {
                        let mut env_tbl = Table::new();
                        for (k, v) in &s.env {
                            env_tbl[k.as_str()] = tv(v.as_str());
                        }
                        tbl["env"] = Item::Table(env_tbl);
                    }
                }
                "http" | "sse" => {
                    if let Some(u) = &s.url {
                        tbl["url"] = tv(u.as_str());
                    }
                    if !s.headers.is_empty() {
                        let mut hdr_tbl = Table::new();
                        for (k, v) in &s.headers {
                            hdr_tbl[k.as_str()] = tv(v.as_str());
                        }
                        tbl["http_headers"] = Item::Table(hdr_tbl);
                    }
                }
                _ => {
                    if let Some(cmd) = &s.command {
                        tbl["command"] = tv(cmd.as_str());
                    }
                    if let Some(u) = &s.url {
                        tbl["url"] = tv(u.as_str());
                    }
                }
            }
            if disabled {
                tbl["enabled"] = tv(false);
            }
            servers.insert(key, Item::Table(tbl));
        }
        CodexMcpEdit::SetDisabled(flag) => {
            let servers = doc
                .get_mut("mcp_servers")
                .and_then(|v| v.as_table_mut())
                .ok_or_else(|| "config.toml 里找不到 mcp_servers".to_string())?;
            let tbl = servers
                .get_mut(key)
                .and_then(|v| v.as_table_mut())
                .ok_or_else(|| format!("config.toml 里找不到 MCP：{key}"))?;
            if flag {
                tbl["enabled"] = tv(false);
            } else {
                tbl.remove("enabled");
            }
        }
        CodexMcpEdit::Remove => {
            if let Some(servers) = doc.get_mut("mcp_servers").and_then(|v| v.as_table_mut()) {
                servers.remove(key);
            }
        }
    }
    Ok(doc.to_string())
}

pub enum CodexMcpEdit<'a> {
    Upsert(&'a Server, bool),
    SetDisabled(bool),
    Remove,
}

/// Project-scoped servers in ~/.claude.json are out of scope; we only report how many exist.
fn count_claude_project_servers(path: &Path) -> usize {
    let Ok(bytes) = std::fs::read(path) else { return 0 };
    let Ok(v) = serde_json::from_slice::<Value>(&bytes) else { return 0 };
    v.get("projects")
        .and_then(|p| p.as_object())
        .map(|projects| {
            projects
                .values()
                .filter_map(|proj| proj.get("mcpServers").and_then(|m| m.as_object()).map(|m| m.len()))
                .sum()
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_each_client_spelling() {
        let claude = normalize(&json!({"type":"stdio","command":"npx","args":["-y","pkg"],"env":{"K":"v"}}), McpFormat::McpServersJson);
        let opencode = normalize(&json!({"type":"local","command":["npx","-y","pkg"],"environment":{"K":"v"}}), McpFormat::CodexToml);
        let codex = normalize(&json!({"command":"npx","args":["-y","pkg"],"env":{"K":"v"}}), McpFormat::CodexToml);
        assert_eq!(claude.fingerprint(), opencode.fingerprint());
        assert_eq!(claude.fingerprint(), codex.fingerprint());
        assert_eq!(opencode.kind, "stdio");
    }

    #[test]
    fn remote_kinds() {
        assert_eq!(normalize(&json!({"url":"https://x/sse"}), McpFormat::McpServersJson).kind, "sse");
        assert_eq!(normalize(&json!({"httpUrl":"https://x/mcp"}), McpFormat::McpServersJson).kind, "http");
        assert_eq!(normalize(&json!({"url":"https://x/mcp"}), McpFormat::CodexToml).kind, "http");
        assert_eq!(normalize(&json!({"type":"remote","url":"https://x"}), McpFormat::CodexToml).kind, "http");
        let a = normalize(&json!({"type":"http","url":"https://x/mcp"}), McpFormat::McpServersJson);
        let b = normalize(&json!({"url":"https://x/mcp"}), McpFormat::McpServersJson);
        assert_eq!(a.fingerprint(), b.fingerprint(), "http vs sse spelling must not count as drift");
    }

    #[test]
    fn env_value_change_is_drift() {
        let a = normalize(&json!({"command":"x","env":{"K":"1"}}), McpFormat::McpServersJson);
        let b = normalize(&json!({"command":"x","env":{"K":"2"}}), McpFormat::McpServersJson);
        assert_ne!(a.fingerprint(), b.fingerprint());
    }

    #[test]
    fn disabled_flags() {
        assert!(normalize(&json!({"command":"x","enabled":false}), McpFormat::CodexToml).disabled);
        assert!(normalize(&json!({"command":"x","disabled":true}), McpFormat::McpServersJson).disabled);
    }

    #[test]
    fn public_view_hides_secrets() {
        let s = normalize(
            &json!({"command":"npx","args":["--api-key","SEKRET1","--token=SEKRET2","sk-abcdef","plain"],
                    "env":{"API_KEY":"SEKRET3"},"headers":{"Authorization":"SEKRET4"}}),
            McpFormat::McpServersJson,
        );
        let out = s.public().to_string();
        for secret in ["SEKRET1", "SEKRET2", "SEKRET3", "SEKRET4", "sk-abcdef"] {
            assert!(!out.contains(secret), "{secret} leaked: {out}");
        }
        assert!(out.contains("API_KEY") && out.contains("Authorization") && out.contains("plain"));
    }

    #[test]
    fn url_credentials_and_query_removed() {
        assert_eq!(sanitize_url("https://u:p@host.example/mcp?key=SEKRET#x"), "https://host.example/mcp?…");
        assert_eq!(sanitize_url("https://host.example/mcp"), "https://host.example/mcp");
    }

    #[test]
    fn codex_toml_is_read() {
        let dir = std::env::temp_dir().join(format!("ccpet-ext-toml-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, "model = \"x\"\n# note\n[mcp_servers.fs]\ncommand = \"npx\"\nargs = [\"-y\", \"fs\"]\nenabled = false\n[mcp_servers.fs.env]\nK = \"v\"\n").unwrap();
        let entries = read_file(&McpFile { path, format: McpFormat::CodexToml }).unwrap().unwrap();
        assert_eq!(entries.len(), 1);
        let s = normalize(&entries[0].1, McpFormat::CodexToml);
        assert_eq!(s.args, vec!["-y", "fs"]);
        assert_eq!(s.env.get("K").map(String::as_str), Some("v"));
        assert!(s.disabled);
        let _ = std::fs::remove_dir_all(dir);
    }
}
