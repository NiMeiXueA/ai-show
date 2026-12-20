//! Where each client keeps its user-level skills and MCP servers.
//! Every path the crate touches comes from this table.
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Paths {
    pub home: PathBuf,
    pub claude_dir: PathBuf,
    pub claude_json: PathBuf,
    pub codex_home: PathBuf,
    pub cc_switch_dir: PathBuf,
    pub user_data_dir: PathBuf,
    /// When set (tests), "recycle" moves directories here instead of the OS Recycle Bin.
    pub test_trash_dir: Option<PathBuf>,
}

impl Paths {
    pub fn detect() -> Self {
        let home = cc_pet_sources::home_dir();
        let claude_dir = cc_pet_sources::claude_config_dir();
        // Claude Code keeps .claude.json next to the config dir only when CLAUDE_CONFIG_DIR is set.
        let custom_claude = std::env::var_os("CLAUDE_CONFIG_DIR").is_some_and(|s| !s.is_empty());
        let claude_json = if custom_claude { claude_dir.join(".claude.json") } else { home.join(".claude.json") };
        let test_trash_dir = std::env::var_os("CC_PET_EXT_TRASH_DIR")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        Self {
            claude_json,
            claude_dir,
            codex_home: cc_pet_sources::codex_home_dir(),
            cc_switch_dir: home.join(".cc-switch"),
            user_data_dir: cc_pet_sources::user_data_dir(),
            test_trash_dir,
            home,
        }
    }

    /// Everything under one fake home directory, for tests.
    pub fn under_home(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            claude_dir: home.join(".claude"),
            claude_json: home.join(".claude.json"),
            codex_home: home.join(".codex"),
            cc_switch_dir: home.join(".cc-switch"),
            user_data_dir: home.join("AppData").join("Roaming").join("cc-pet"),
            test_trash_dir: Some(home.join(".trash")),
        }
    }

    pub fn cc_pet_library_dir(&self) -> PathBuf {
        self.user_data_dir.join("library")
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.user_data_dir.join("backups").join("extensions")
    }

    pub fn audit_log_path(&self) -> PathBuf {
        self.user_data_dir.join("extensions-log.jsonl")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpFormat {
    /// `mcpServers` map in a JSON file (Claude, Antigravity).
    McpServersJson,
    /// `[mcp_servers.<name>]` tables in Codex config.toml.
    CodexToml,
}

#[derive(Clone, Debug)]
pub struct McpFile {
    pub path: PathBuf,
    pub format: McpFormat,
}

#[derive(Clone, Debug)]
pub struct Client {
    pub id: &'static str,
    pub name: &'static str,
    /// The client counts as installed when any of these exist.
    pub markers: Vec<PathBuf>,
    pub skill_dirs: Vec<PathBuf>,
    pub mcp_files: Vec<McpFile>,
    pub prompt_files: Vec<PathBuf>,
    /// Whether this client natively supports disabling an MCP server in-place (`enabled = false` / `disabled: true`).
    pub supports_disable: bool,
}

impl Client {
    pub fn installed(&self) -> bool {
        self.markers.iter().any(|p| p.exists())
    }

    /// Default skill directory when installing to this client.
    /// Antigravity prefers `~/.gemini/antigravity/skills`, falling back to `antigravity-cli`
    /// only when the IDE dir does not exist and the CLI dir does.
    pub fn primary_skill_dir(&self) -> PathBuf {
        if self.id == "agy" && self.markers.len() >= 2 && self.skill_dirs.len() >= 2 {
            if !self.markers[0].exists() && self.markers[1].exists() {
                return self.skill_dirs[1].clone();
            }
        }
        self.skill_dirs[0].clone()
    }

    /// Default MCP config file when installing to this client.
    pub fn primary_mcp_file(&self) -> McpFile {
        if self.id == "agy" && self.markers.len() >= 2 && self.mcp_files.len() >= 2 {
            if !self.markers[0].exists() && self.markers[1].exists() {
                return self.mcp_files[1].clone();
            }
        }
        self.mcp_files[0].clone()
    }

    /// Default user-level prompt/instructions file (CLAUDE.md / AGENTS.md).
    pub fn primary_prompt_file(&self) -> PathBuf {
        if self.id == "agy" && self.markers.len() >= 2 && self.prompt_files.len() >= 2 {
            if !self.markers[0].exists() && self.markers[1].exists() {
                return self.prompt_files[1].clone();
            }
        }
        self.prompt_files[0].clone()
    }
}

pub fn clients(p: &Paths) -> Vec<Client> {
    let gemini = p.home.join(".gemini");
    let agy_ide = gemini.join("antigravity");
    let agy_cli = gemini.join("antigravity-cli");
    vec![
        Client {
            id: "claude",
            name: "Claude Code",
            markers: vec![p.claude_dir.clone(), p.claude_json.clone()],
            skill_dirs: vec![p.claude_dir.join("skills")],
            mcp_files: vec![McpFile { path: p.claude_json.clone(), format: McpFormat::McpServersJson }],
            prompt_files: vec![p.claude_dir.join("CLAUDE.md")],
            supports_disable: false,
        },
        Client {
            id: "codex",
            name: "Codex",
            markers: vec![p.codex_home.clone()],
            // CC Switch installs Codex skills into the shared ~/.agents/skills.
            skill_dirs: vec![p.home.join(".agents").join("skills"), p.codex_home.join("skills")],
            mcp_files: vec![McpFile { path: p.codex_home.join("config.toml"), format: McpFormat::CodexToml }],
            prompt_files: vec![p.codex_home.join("AGENTS.md")],
            supports_disable: true,
        },
        Client {
            id: "agy",
            name: "Antigravity",
            markers: vec![agy_ide.clone(), agy_cli.clone()],
            skill_dirs: vec![agy_ide.join("skills"), agy_cli.join("skills")],
            mcp_files: vec![
                McpFile { path: agy_ide.join("mcp_config.json"), format: McpFormat::McpServersJson },
                McpFile { path: agy_cli.join("mcp_config.json"), format: McpFormat::McpServersJson },
            ],
            prompt_files: vec![agy_ide.join("AGENTS.md"), agy_cli.join("AGENTS.md")],
            supports_disable: true,
        },
    ]
}

/// Only allow safe single-segment skill folder names `[A-Za-z0-9._-]`, never `.` / `..` or hidden.
pub fn validate_skill_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.starts_with('.') || name == "." || name == ".." {
        return Err(format!("无效的 Skill 名称：{name}"));
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')) {
        return Err(format!("Skill 名称包含非法字符：{name}"));
    }
    Ok(())
}
