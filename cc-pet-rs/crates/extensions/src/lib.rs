//! Global skill and MCP management.
//! See docs/design-skill-mcp.md.
pub mod library;
pub mod mcp;
pub mod ops;
mod plugins;
pub mod prompts;
pub mod skills;
pub mod targets;
pub mod txn;

use serde_json::{json, Value};
use std::path::Path;
pub use ops::{reveal, reveal_with, set_state, set_state_with, RevealRequest, SetStateRequest};
pub use targets::Paths;

/// One cell of the item × client matrix.
pub(crate) struct State {
    /// enabled | disabled | drifted | off | readonly
    state: &'static str,
    path: Option<String>,
    /// skills only: link (junction into the library) | external-link | folder
    via: Option<&'static str>,
    reason: Option<&'static str>,
    /// readonly only: whether the owning plugin is turned on
    active: Option<bool>,
}

impl State {
    fn new(state: &'static str) -> Self {
        Self { state, path: None, via: None, reason: None, active: None }
    }
    pub(crate) fn disabled() -> Self {
        Self::new("disabled")
    }
    pub(crate) fn enabled(path: Option<String>, via: Option<&'static str>) -> Self {
        Self { path, via, ..Self::new("enabled") }
    }
    pub(crate) fn drifted(path: Option<String>, via: Option<&'static str>, reason: &'static str) -> Self {
        Self { path, via, reason: Some(reason), ..Self::new("drifted") }
    }
    /// Present in the client config but switched off there (`enabled = false` / `disabled: true`).
    pub(crate) fn off_in_config(path: Option<String>) -> Self {
        Self { path, reason: Some("配置里写着停用"), ..Self::new("off") }
    }
    pub(crate) fn readonly(path: Option<String>, active: bool) -> Self {
        Self { path, active: Some(active), ..Self::new("readonly") }
    }
    pub(crate) fn to_json(&self) -> Value {
        json!({ "state": self.state, "path": self.path, "via": self.via, "reason": self.reason, "active": self.active })
    }
}

pub(crate) fn display_path(p: &Path) -> String {
    let s = p.to_string_lossy();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
}

pub fn list() -> Value {
    list_with(&Paths::detect())
}

pub fn list_with(paths: &Paths) -> Value {
    let clients = targets::clients(paths);
    let ids: Vec<&str> = clients.iter().map(|c| c.id).collect();
    let lib = library::load(paths, &ids);
    let skill_rows = skills::list(paths, &clients, &lib);
    let mcp_scan = mcp::list(paths, &clients, &lib);

    let client_json: Vec<Value> = clients
        .iter()
        .map(|c| {
            let errors: Vec<Value> = mcp_scan
                .errors
                .get(c.id)
                .map(|v| v.iter().map(|(file, err)| json!({ "file": file, "error": err })).collect())
                .unwrap_or_default();
            json!({
                "id": c.id,
                "name": c.name,
                "installed": c.installed(),
                "supportsDisable": c.supports_disable,
                "skillDirs": c.skill_dirs.iter().map(|d| display_path(d)).collect::<Vec<_>>(),
                "mcpFiles": c.mcp_files.iter().map(|f| display_path(&f.path)).collect::<Vec<_>>(),
                "errors": errors,
            })
        })
        .collect();

    json!({
        "ok": true,
        "library": {
            "kind": lib.kind.as_str(),
            "dbPath": lib.present.then(|| display_path(&lib.db_path)),
            "skillsDir": lib.skills_dir.as_deref().map(display_path),
            "error": lib.error,
        },
        "clients": client_json,
        "skills": skill_rows,
        "mcp": mcp_scan.rows,
        "claudeProjectMcpCount": mcp_scan.claude_project_servers,
    })
}
