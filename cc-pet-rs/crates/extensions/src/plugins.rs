//! Claude Code plugins: they ship their own skills and MCP servers, which we only display.
use crate::targets::Paths;
use serde_json::Value;
use std::path::PathBuf;

pub struct Plugin {
    /// `name@marketplace`
    pub id: String,
    pub path: PathBuf,
    pub enabled: bool,
}

impl Plugin {
    pub fn short_name(&self) -> &str {
        self.id.split('@').next().unwrap_or(&self.id)
    }
}

fn read_json(path: &std::path::Path) -> Option<Value> {
    let bytes = std::fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

pub fn installed(p: &Paths) -> Vec<Plugin> {
    let Some(index) = read_json(&p.claude_dir.join("plugins").join("installed_plugins.json")) else {
        return Vec::new();
    };
    let enabled = read_json(&p.claude_dir.join("settings.json"))
        .and_then(|s| s.get("enabledPlugins").cloned())
        .unwrap_or(Value::Null);
    let Some(map) = index.get("plugins").and_then(|v| v.as_object()) else { return Vec::new() };
    let mut out = Vec::new();
    for (id, installs) in map {
        // Several installs can exist (different scopes); the user-scope one is what applies globally.
        let list = installs.as_array().cloned().unwrap_or_default();
        let pick = list
            .iter()
            .find(|i| i.get("scope").and_then(|s| s.as_str()) == Some("user"))
            .or_else(|| list.first());
        let Some(path) = pick.and_then(|i| i.get("installPath")).and_then(|v| v.as_str()) else { continue };
        out.push(Plugin {
            id: id.clone(),
            path: PathBuf::from(path.trim()),
            enabled: enabled.get(id).and_then(|v| v.as_bool()).unwrap_or(false),
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// MCP servers a plugin declares in `.mcp.json` or inline in its plugin.json.
pub fn mcp_servers(plugin: &Plugin) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    if let Some(v) = read_json(&plugin.path.join(".mcp.json")) {
        let map = v.get("mcpServers").cloned().unwrap_or(v);
        if let Some(obj) = map.as_object() {
            out.extend(obj.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
    }
    if let Some(obj) = read_json(&plugin.path.join(".claude-plugin").join("plugin.json"))
        .and_then(|m| m.get("mcpServers").cloned())
        .and_then(|v| v.as_object().cloned())
    {
        for (k, v) in obj {
            if !out.iter().any(|(n, _)| *n == k) {
                out.push((k, v));
            }
        }
    }
    out
}
