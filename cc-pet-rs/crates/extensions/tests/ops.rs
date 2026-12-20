//! End-to-end tests for extension state switching, auto-adopt, drift resolution, and safety invariants.
use cc_pet_extensions::{list_with, set_state_with, Paths, SetStateRequest};
use serde_json::Value;
use std::fs;
use std::path::PathBuf;

struct Home(PathBuf);

impl Home {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ccpet-ext-ops-{tag}-{}", std::process::id()));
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
        self.write(
            &format!("{rel}/SKILL.md"),
            &format!("---\nname: {name}\ndescription: about {name}\n---\n{body}"),
        );
    }
    fn paths(&self) -> Paths {
        Paths::under_home(&self.0)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn req(kind: &str, key: &str, client: &str, action: &str) -> SetStateRequest {
    SetStateRequest {
        kind: kind.into(),
        key: key.into(),
        client: client.into(),
        action: action.into(),
        source_client: None,
        confirmed: false,
        dry_run: false,
    }
}

fn state<'a>(v: &'a Value, kind: &str, key: &str, client: &str) -> &'a Value {
    v[kind]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["key"] == key)
        .unwrap_or_else(|| panic!("no {kind} row {key}"))["states"][client]
        .to_owned()
        .pipe_ref();
    &v[kind]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["key"] == key)
        .unwrap()["states"][client]
}

trait PipeRef {
    fn pipe_ref(&self) {}
}
impl PipeRef for Value {}

#[test]
fn skill_auto_adopt_and_cross_client_install_without_cc_switch() {
    let h = Home::new("skill-adopt");
    h.skill(".claude/skills/my-skill", "my-skill", "hello v1");
    fs::create_dir_all(h.p(".codex")).unwrap();

    let paths = h.paths();
    // Dry-run must not create library or codex skill.
    let mut dry = req("skill", "my-skill", "codex", "enable");
    dry.dry_run = true;
    let r = set_state_with(&paths, &dry);
    assert_eq!(r["ok"], true);
    assert!(!h.p(".agents/skills/my-skill").exists());
    assert!(!paths.cc_pet_library_dir().join("extensions.db").exists());

    // Real install: auto-adopts into CC Pet library and installs to Codex (~/.agents/skills).
    let r = set_state_with(&paths, &req("skill", "my-skill", "codex", "enable"));
    assert_eq!(r["ok"], true, "unexpected error: {r}");
    assert!(h.p(".agents/skills/my-skill/SKILL.md").is_file());
    assert!(paths.cc_pet_library_dir().join("skills/my-skill/SKILL.md").is_file());

    let listed = list_with(&paths);
    assert_eq!(listed["library"]["kind"], "cc-pet");
    assert_eq!(state(&listed, "skills", "my-skill", "claude")["state"], "enabled");
    assert_eq!(state(&listed, "skills", "my-skill", "codex")["state"], "enabled");
}

#[test]
fn skill_remove_real_folder_needs_confirm_then_recycles() {
    let h = Home::new("skill-rm");
    h.skill(".claude/skills/solo", "solo", "important");
    let paths = h.paths();

    let r1 = set_state_with(&paths, &req("skill", "solo", "claude", "remove"));
    assert_eq!(r1["ok"], false);
    assert_eq!(r1["needsConfirm"], true);
    assert!(h.p(".claude/skills/solo/SKILL.md").is_file(), "must not delete before confirm");

    let mut confirmed = req("skill", "solo", "claude", "remove");
    confirmed.confirmed = true;
    let r2 = set_state_with(&paths, &confirmed);
    assert_eq!(r2["ok"], true, "unexpected error: {r2}");
    assert!(!h.p(".claude/skills/solo").exists());
    // Moved into test trash dir, not permanently lost.
    let trashed: Vec<_> = fs::read_dir(h.p(".trash")).unwrap().flatten().collect();
    assert_eq!(trashed.len(), 1);
}

#[test]
fn skill_rejects_bad_names_and_readonly() {
    let h = Home::new("skill-bad");
    let paths = h.paths();
    for bad in ["../escape", "a/b", ".hidden", "plugin:demo:s", "builtin:codex:x"] {
        let r = set_state_with(&paths, &req("skill", bad, "claude", "enable"));
        assert_eq!(r["ok"], false, "{bad} must be rejected");
    }
    let r = set_state_with(&paths, &req("skill", "ok-name", "claude", "disable"));
    assert_eq!(r["ok"], false, "skills do not support disable");
}

#[test]
fn mcp_cross_client_enable_disable_remove_and_preserves_formatting() {
    let h = Home::new("mcp-ops");
    let secret = "SEKRET-OPS-9999";
    h.write(
        ".claude.json",
        &format!(
            "{{\n  \"zFirstKey\": 42,\n  \"numStartups\": 7,\n  \"mcpServers\": {{\n    \"demo\": {{\n      \"type\": \"stdio\",\n      \"command\": \"npx\",\n      \"args\": [\"-y\", \"demo\"],\n      \"env\": {{ \"TOKEN\": \"{secret}\" }}\n    }}\n  }},\n  \"aLastKey\": \"keep\"\n}}\n"
        ),
    );
    h.write(".codex/config.toml", "# keep this comment\nmodel = \"gpt-5\"\n");
    fs::create_dir_all(h.p(".gemini/antigravity")).unwrap();

    let paths = h.paths();

    // Auto-adopt from Claude and enable in Codex + Antigravity.
    let r = set_state_with(&paths, &req("mcp", "demo", "codex", "enable"));
    assert_eq!(r["ok"], true, "{r}");
    let codex_toml = fs::read_to_string(h.p(".codex/config.toml")).unwrap();
    assert!(codex_toml.contains("# keep this comment"), "comment lost: {codex_toml}");
    assert!(codex_toml.contains("[mcp_servers.demo]"));

    let r = set_state_with(&paths, &req("mcp", "demo", "agy", "enable"));
    assert_eq!(r["ok"], true, "{r}");
    assert!(h.p(".gemini/antigravity/mcp_config.json").is_file());

    // Disable in Codex & Antigravity; Claude rejects disable.
    assert_eq!(set_state_with(&paths, &req("mcp", "demo", "claude", "disable"))["ok"], false);
    assert_eq!(set_state_with(&paths, &req("mcp", "demo", "codex", "disable"))["ok"], true);
    assert_eq!(set_state_with(&paths, &req("mcp", "demo", "agy", "disable"))["ok"], true);

    let listed = list_with(&paths);
    assert_eq!(state(&listed, "mcp", "demo", "codex")["state"], "off");
    assert_eq!(state(&listed, "mcp", "demo", "agy")["state"], "off");

    // Re-enable in Codex in place.
    assert_eq!(set_state_with(&paths, &req("mcp", "demo", "codex", "enable"))["ok"], true);
    let listed = list_with(&paths);
    assert_eq!(state(&listed, "mcp", "demo", "codex")["state"], "enabled");

    // Remove from Claude: preserves zFirstKey before numStartups before aLastKey!
    let r = set_state_with(&paths, &req("mcp", "demo", "claude", "remove"));
    assert_eq!(r["ok"], true, "{r}");
    let claude_after = fs::read_to_string(h.p(".claude.json")).unwrap();
    let p1 = claude_after.find("\"zFirstKey\"").unwrap();
    let p2 = claude_after.find("\"numStartups\"").unwrap();
    let p3 = claude_after.find("\"aLastKey\"").unwrap();
    assert!(p1 < p2 && p2 < p3, "key order broken:\n{claude_after}");

    // Backup was created and audit log never leaks the secret.
    assert!(paths.backups_dir().is_dir());
    let audit = fs::read_to_string(paths.audit_log_path()).unwrap();
    assert!(!audit.contains(secret), "secret leaked into audit log");
}

#[test]
fn mcp_cc_switch_db_sync_and_drift_resolution() {
    let h = Home::new("mcp-ccswitch");
    let db = h.p(".cc-switch/cc-switch.db");
    fs::create_dir_all(db.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        r#"
        CREATE TABLE skills (id TEXT PRIMARY KEY, name TEXT NOT NULL, description TEXT, directory TEXT NOT NULL,
            enabled_claude BOOLEAN NOT NULL DEFAULT 0, enabled_codex BOOLEAN NOT NULL DEFAULT 0);
        CREATE TABLE mcp_servers (id TEXT PRIMARY KEY, name TEXT NOT NULL, server_config TEXT NOT NULL, description TEXT,
            enabled_claude BOOLEAN NOT NULL DEFAULT 0, enabled_codex BOOLEAN NOT NULL DEFAULT 0);
        INSERT INTO mcp_servers VALUES ('fs','fs','{"type":"stdio","command":"npx","args":["-y","fs-lib"]}',NULL,1,0);
        "#,
    )
    .unwrap();
    drop(conn);

    // Claude has a drifted version of `fs`.
    h.write(".claude.json", r#"{"mcpServers":{"fs":{"type":"stdio","command":"npx","args":["-y","fs-edited"]}}}"#);
    let paths = h.paths();

    let listed = list_with(&paths);
    assert_eq!(state(&listed, "mcp", "fs", "claude")["state"], "drifted");

    // use-library requires confirm first.
    let r1 = set_state_with(&paths, &req("mcp", "fs", "claude", "use-library"));
    assert_eq!(r1["needsConfirm"], true);

    let mut r_confirm = req("mcp", "fs", "claude", "use-library");
    r_confirm.confirmed = true;
    assert_eq!(set_state_with(&paths, &r_confirm)["ok"], true);

    let listed = list_with(&paths);
    assert_eq!(state(&listed, "mcp", "fs", "claude")["state"], "enabled");

    // Enable in Codex and check CC Switch DB enabled_codex updated to 1.
    assert_eq!(set_state_with(&paths, &req("mcp", "fs", "codex", "enable"))["ok"], true);
    let conn = rusqlite::Connection::open(&db).unwrap();
    let flag: i64 = conn.query_row("SELECT enabled_codex FROM mcp_servers WHERE id='fs'", [], |r| r.get(0)).unwrap();
    assert_eq!(flag, 1);
}
