//! End-to-end checks of the read-only list against a fake home directory.
use cc_pet_extensions::{list_with, Paths};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const SECRETS: [&str; 4] = ["SEKRET-ENV-111", "SEKRET-HDR-222", "SEKRET-ARG-333", "SEKRET-LIB-444"];

struct Home(PathBuf);

impl Home {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ccpet-ext-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Home(dir)
    }
    fn p(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }
    fn write(&self, rel: &str, text: &str) {
        let path = self.p(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    fn skill(&self, rel: &str, name: &str, body: &str) {
        self.write(&format!("{rel}/SKILL.md"), &format!("---\nname: {name}\ndescription: about {name}\n---\n{body}"));
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn junction(link: &Path, target: &Path) {
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    let ok = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        // mklink rejects forward slashes.
        .arg(link.to_string_lossy().replace('/', "\\"))
        .arg(target.to_string_lossy().replace('/', "\\"))
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "mklink /J failed");
}

fn library_db(home: &Home) {
    let db = home.p(".cc-switch/cc-switch.db");
    fs::create_dir_all(db.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(db).unwrap();
    // No enabled_agy column: older CC Switch versions must still work.
    conn.execute_batch(&format!(
        r#"
        CREATE TABLE skills (id TEXT PRIMARY KEY, name TEXT NOT NULL, description TEXT, directory TEXT NOT NULL,
            enabled_claude BOOLEAN NOT NULL DEFAULT 0, enabled_codex BOOLEAN NOT NULL DEFAULT 0,
            enabled_gemini BOOLEAN NOT NULL DEFAULT 0, enabled_opencode BOOLEAN NOT NULL DEFAULT 0);
        CREATE TABLE mcp_servers (id TEXT PRIMARY KEY, name TEXT NOT NULL, server_config TEXT NOT NULL, description TEXT,
            enabled_claude BOOLEAN NOT NULL DEFAULT 0, enabled_codex BOOLEAN NOT NULL DEFAULT 0,
            enabled_gemini BOOLEAN NOT NULL DEFAULT 0, enabled_opencode BOOLEAN NOT NULL DEFAULT 0);
        INSERT INTO skills VALUES ('local:linked','linked',NULL,'linked',1,0,0,0);
        INSERT INTO skills VALUES ('local:copied','copied',NULL,'copied',1,1,0,0);
        INSERT INTO skills VALUES ('local:missing','missing',NULL,'missing',0,1,0,0);
        INSERT INTO skills VALUES ('local:gone','gone',NULL,'gone',1,0,0,0);
        INSERT INTO skills VALUES ('local:collection','collection',NULL,'collection',1,0,0,0);
        INSERT INTO mcp_servers VALUES ('fs','fs','{{"type":"stdio","command":"npx","args":["-y","fs"],"env":{{"TOKEN":"SEKRET-LIB-444"}}}}',NULL,1,1,0,0);
        INSERT INTO mcp_servers VALUES ('ghost','ghost','{{"command":"ghost"}}',NULL,0,1,0,0);
        "#
    ))
    .unwrap();
}

fn row<'a>(v: &'a Value, kind: &str, key: &str) -> &'a Value {
    v[kind].as_array().unwrap().iter().find(|r| r["key"] == key).unwrap_or_else(|| panic!("no {kind} row {key}"))
}

fn state<'a>(v: &'a Value, kind: &str, key: &str, client: &str) -> &'a Value {
    &row(v, kind, key)["states"][client]
}

#[test]
fn library_skills_and_mcp_against_clients() {
    let h = Home::new("lib");
    library_db(&h);
    // Library skills
    h.skill(".cc-switch/skills/linked", "linked", "v1");
    h.skill(".cc-switch/skills/copied", "copied", "v1");
    h.skill(".cc-switch/skills/missing", "missing", "v1");
    h.write(".cc-switch/skills/collection/inner/SKILL.md", "---\nname: inner\n---\n");
    // Claude: one junction into the library, one identical copy, a collection folder without SKILL.md
    junction(&h.p(".claude/skills/linked"), &h.p(".cc-switch/skills/linked"));
    h.skill(".claude/skills/copied", "copied", "v1");
    fs::create_dir_all(h.p(".claude/skills/collection/inner")).unwrap();
    // Codex reads ~/.agents/skills: a modified copy
    h.skill(".agents/skills/copied", "copied", "EDITED");
    // Unmanaged: same name, different content in two clients
    h.skill(".claude/skills/solo", "solo", "a");
    h.skill(".codex/skills/solo", "solo", "b");
    // A plain folder that is not a skill and not in the library gets no row
    fs::create_dir_all(h.p(".claude/skills/learned")).unwrap();
    // Codex built-in
    h.skill(".codex/skills/.system/builtin-x", "builtin-x", "");

    // MCP in clients
    h.write(
        ".claude.json",
        r#"{"numStartups":3,"mcpServers":{"fs":{"type":"stdio","command":"npx","args":["-y","fs"],"env":{"TOKEN":"SEKRET-LIB-444"}},
            "web":{"type":"http","url":"https://u:pw@mcp.example/x?key=SEKRET-ARG-333","headers":{"Authorization":"SEKRET-HDR-222"}}},
            "projects":{"D:/a":{"mcpServers":{"p1":{"command":"x"},"p2":{"command":"y"}}}}}"#,
    );
    h.write(
        ".codex/config.toml",
        "# keep\n[mcp_servers.fs]\ncommand = \"npx\"\nargs = [\"-y\", \"fs\", \"--api-key\", \"SEKRET-ARG-333\"]\n[mcp_servers.fs.env]\nTOKEN = \"SEKRET-ENV-111\"\n[mcp_servers.off]\ncommand = \"x\"\nenabled = false\n",
    );
    h.write(
        ".gemini/antigravity/mcp_config.json",
        r#"{"mcpServers":{"web":{"serverUrl":"https://u:pw@mcp.example/x?key=SEKRET-ARG-333","headers":{"Authorization":"SEKRET-HDR-222"}},"weird":{"foo":1}}}"#,
    );
    // Gemini CLI and OpenCode are not managed: their configs must be ignored.
    h.write(".gemini/settings.json", r#"{"mcpServers":{"gemini-only":{"command":"g"}}}"#);
    h.write(".config/opencode/opencode.json", r#"{"mcp":{"opencode-only":{"type":"local","command":["o"]}}}"#);

    let v = list_with(&Paths::under_home(&h.0));
    let text = v.to_string();
    for s in SECRETS {
        assert!(!text.contains(s), "secret {s} leaked");
    }
    assert_eq!(v["library"]["kind"], "cc-switch");

    // Skills
    let linked = state(&v, "skills", "linked", "claude");
    assert_eq!((linked["state"].as_str(), linked["via"].as_str()), (Some("enabled"), Some("link")));
    assert_eq!(state(&v, "skills", "copied", "claude")["state"], "enabled");
    assert_eq!(state(&v, "skills", "copied", "claude")["via"], "folder");
    assert_eq!(state(&v, "skills", "copied", "codex")["state"], "drifted");
    assert_eq!(state(&v, "skills", "missing", "codex")["state"], "drifted");
    assert_eq!(state(&v, "skills", "missing", "claude")["state"], "disabled");
    assert!(row(&v, "skills", "gone", )["issues"][0].as_str().unwrap().contains("找不到"));
    assert!(row(&v, "skills", "collection")["issues"][0].as_str().unwrap().contains("SKILL.md"));
    assert_eq!(state(&v, "skills", "collection", "claude")["state"], "drifted");
    assert_eq!(row(&v, "skills", "solo")["source"], "unmanaged");
    assert_eq!(state(&v, "skills", "solo", "claude")["state"], "drifted");
    assert_eq!(state(&v, "skills", "solo", "codex")["state"], "drifted");
    assert!(v["skills"].as_array().unwrap().iter().all(|r| r["key"] != "learned"));
    assert_eq!(row(&v, "skills", "builtin:codex:builtin-x")["source"], "builtin");

    // MCP
    assert_eq!(state(&v, "mcp", "fs", "claude")["state"], "enabled");
    assert_eq!(state(&v, "mcp", "fs", "codex")["state"], "drifted", "codex has extra args and a different env value");
    assert_eq!(state(&v, "mcp", "ghost", "codex")["state"], "drifted");
    assert_eq!(state(&v, "mcp", "off", "codex")["state"], "off");
    assert_eq!(state(&v, "mcp", "web", "claude")["state"], "enabled");
    assert_eq!(state(&v, "mcp", "web", "agy")["state"], "enabled", "same remote server spelled differently");
    let ids: Vec<&str> = v["clients"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["claude", "codex", "agy"]);
    assert!(v["mcp"].as_array().unwrap().iter().all(|r| r["key"] != "gemini-only" && r["key"] != "opencode-only"));
    assert_eq!(row(&v, "mcp", "web")["server"]["url"], "https://mcp.example/x?…");
    assert_eq!(row(&v, "mcp", "web")["server"]["headerKeys"][0], "Authorization");
    assert!(!row(&v, "mcp", "weird")["issues"].as_array().unwrap().is_empty());
    assert_eq!(v["claudeProjectMcpCount"], 2);
    // Columns missing from an old CC Switch database read as "not enabled", not as an error.
    assert!(v["library"]["error"].is_null());
}

#[test]
fn without_cc_switch_everything_is_unmanaged() {
    let h = Home::new("nolib");
    h.skill(".claude/skills/a", "a", "");
    h.write(".claude.json", r#"{"mcpServers":{"m":{"command":"x"}}}"#);
    let v = list_with(&Paths::under_home(&h.0));
    assert_eq!(v["library"]["kind"], "none");
    assert_eq!(row(&v, "skills", "a")["source"], "unmanaged");
    assert_eq!(state(&v, "skills", "a", "claude")["state"], "enabled");
    assert_eq!(state(&v, "mcp", "m", "claude")["state"], "enabled");
    let claude = v["clients"].as_array().unwrap().iter().find(|c| c["id"] == "claude").unwrap();
    assert_eq!(claude["installed"], true);
}

#[test]
fn plugin_items_are_readonly() {
    let h = Home::new("plugin");
    let plugin_dir = h.p("plugins-cache/demo");
    h.skill("plugins-cache/demo/skills/helper", "helper", "");
    h.write("plugins-cache/demo/.mcp.json", r#"{"mcpServers":{"pm":{"command":"pm"}}}"#);
    h.write(
        ".claude/plugins/installed_plugins.json",
        &serde_json::json!({"version":2,"plugins":{"demo@market":[{"scope":"user","installPath":plugin_dir}]}}).to_string(),
    );
    h.write(".claude/settings.json", r#"{"enabledPlugins":{"demo@market":true}}"#);
    let v = list_with(&Paths::under_home(&h.0));
    let st = state(&v, "skills", "plugin:demo@market:helper", "claude");
    assert_eq!((st["state"].as_str(), st["active"].as_bool()), (Some("readonly"), Some(true)));
    assert_eq!(state(&v, "mcp", "plugin:demo@market:pm", "claude")["state"], "readonly");
}

#[test]
fn broken_client_file_is_reported_not_fatal() {
    let h = Home::new("broken");
    h.write(".gemini/antigravity/mcp_config.json", "{ not json");
    h.write(".claude.json", r#"{"mcpServers":{"ok":{"command":"x"}}}"#);
    let v = list_with(&Paths::under_home(&h.0));
    let agy = v["clients"].as_array().unwrap().iter().find(|c| c["id"] == "agy").unwrap();
    assert_eq!(agy["errors"].as_array().unwrap().len(), 1);
    assert_eq!(state(&v, "mcp", "ok", "claude")["state"], "enabled");
}
