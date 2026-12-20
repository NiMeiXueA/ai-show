//! Scan skill folders and work out, per client, whether each skill is on and matches the library.
use crate::library::Library;
use crate::targets::{Client, Paths};
use crate::{display_path, plugins, State};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

const SKILL_FILE: &str = "SKILL.md";
const HASH_BYTE_BUDGET: u64 = 32 * 1024 * 1024;
const DESCRIPTION_MAX_CHARS: usize = 600;

#[derive(Default, Clone)]
pub struct Meta {
    pub name: Option<String>,
    pub description: Option<String>,
}

struct Found {
    path: PathBuf,
    is_link: bool,
    /// Canonical location of the folder, after following a junction or symlink.
    resolved: Option<PathBuf>,
    /// A folder without SKILL.md (e.g. a collection of skills) is not loaded by any client.
    has_skill_file: bool,
}

/// Folders directly under `dir`. Hidden folders are skipped.
fn scan_dir(dir: &Path) -> Vec<(String, Found)> {
    let Ok(rd) = fs::read_dir(dir) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        let is_link = meta.file_type().is_symlink();
        if !(meta.is_dir() || is_link) {
            continue;
        }
        let resolved = fs::canonicalize(&path).ok();
        let has_skill_file = path.join(SKILL_FILE).is_file();
        out.push((name, Found { path, is_link, resolved, has_skill_file }));
    }
    out
}

pub fn read_meta(dir: &Path) -> Meta {
    let mut text = String::new();
    let Ok(f) = fs::File::open(dir.join(SKILL_FILE)) else { return Meta::default() };
    // Front matter sits at the top; 16 KB is plenty and keeps huge files cheap.
    if f.take(16 * 1024).read_to_string(&mut text).is_err() {
        return Meta::default();
    }
    parse_front_matter(&text)
}

pub fn parse_front_matter(text: &str) -> Meta {
    let text = text.trim_start_matches('\u{feff}');
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return Meta::default();
    }
    let body: Vec<&str> = lines.take_while(|l| l.trim() != "---").collect();
    let mut meta = Meta::default();
    let mut i = 0;
    while i < body.len() {
        let line = body[i];
        i += 1;
        if line.starts_with([' ', '\t']) {
            continue;
        }
        let Some((key, raw)) = line.split_once(':') else { continue };
        let raw = raw.trim();
        let value = if matches!(raw, ">" | "|" | ">-" | "|-" | ">+" | "|+") || raw.is_empty() {
            let mut parts = Vec::new();
            while i < body.len() && (body[i].starts_with([' ', '\t']) || body[i].trim().is_empty()) {
                if !body[i].trim().is_empty() {
                    parts.push(body[i].trim());
                }
                i += 1;
            }
            parts.join(" ")
        } else {
            unquote(raw).to_string()
        };
        if value.is_empty() {
            continue;
        }
        match key.trim() {
            "name" => meta.name = Some(value),
            "description" => meta.description = Some(truncate(&value, DESCRIPTION_MAX_CHARS)),
            _ => {}
        }
    }
    meta
}

fn unquote(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() >= 2 && (b[0] == b'"' || b[0] == b'\'') && b[b.len() - 1] == b[0] {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

/// Content fingerprint of a skill folder: relative paths plus file bytes.
/// Past the byte budget only sizes count, which still catches most edits.
pub fn dir_hash(dir: &Path) -> Option<String> {
    let mut hasher = blake3::Hasher::new();
    let mut budget = HASH_BYTE_BUDGET;
    hash_into(dir, dir, &mut hasher, &mut budget).ok()?;
    Some(hasher.finalize().to_hex()[..16].to_string())
}

fn hash_into(root: &Path, dir: &Path, h: &mut blake3::Hasher, budget: &mut u64) -> std::io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name();
        if name == ".git" {
            continue;
        }
        let path = e.path();
        let meta = fs::symlink_metadata(&path)?;
        let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
        if meta.file_type().is_symlink() {
            h.update(b"L");
            h.update(rel.as_bytes());
        } else if meta.is_dir() {
            h.update(b"D");
            h.update(rel.as_bytes());
            hash_into(root, &path, h, budget)?;
        } else {
            h.update(b"F");
            h.update(rel.as_bytes());
            h.update(&meta.len().to_le_bytes());
            if meta.len() <= *budget {
                *budget -= meta.len();
                h.update(&fs::read(&path)?);
            }
        }
    }
    Ok(())
}

struct Hashes(HashMap<PathBuf, Option<String>>);

impl Hashes {
    fn get(&mut self, dir: &Path) -> Option<String> {
        self.0.entry(dir.to_path_buf()).or_insert_with(|| dir_hash(dir)).clone()
    }
}

pub fn list(p: &Paths, clients: &[Client], lib: &Library) -> Vec<Value> {
    // key = folder name; one row per key.
    let mut found: BTreeMap<String, BTreeMap<&'static str, Found>> = BTreeMap::new();
    for c in clients {
        for dir in &c.skill_dirs {
            for (name, f) in scan_dir(dir) {
                // First folder wins when a client reads several (e.g. ~/.agents/skills before ~/.codex/skills).
                found.entry(name).or_default().entry(c.id).or_insert(f);
            }
        }
    }
    let mut hashes = Hashes(HashMap::new());
    let mut rows = Vec::new();

    // Plain folders only get a row when some client has a real skill there or the library knows the name.
    let mut keys: Vec<String> =
        found.iter().filter(|(_, m)| m.values().any(|f| f.has_skill_file)).map(|(k, _)| k.clone()).collect();
    for s in &lib.skills {
        if !keys.contains(&s.directory) {
            keys.push(s.directory.clone());
        }
    }
    keys.sort_by_key(|k| k.to_lowercase());

    for key in keys {
        let per_client = found.remove(&key).unwrap_or_default();
        let lib_skill = lib.skills.iter().find(|s| s.directory == key);
        let lib_dir = lib_skill.and_then(|_| lib.skills_dir.as_ref()).map(|d| d.join(&key));
        let lib_dir_ok = lib_dir.as_ref().is_some_and(|d| d.join(SKILL_FILE).is_file());
        let lib_dir_exists = lib_dir.as_ref().is_some_and(|d| d.is_dir());
        let lib_canon = lib_dir.as_ref().filter(|_| lib_dir_ok).and_then(|d| fs::canonicalize(d).ok());

        let meta_dir = if lib_dir_ok {
            lib_dir.clone()
        } else {
            per_client.values().find(|f| f.has_skill_file).map(|f| f.path.clone())
        };
        let meta = meta_dir.as_deref().map(read_meta).unwrap_or_default();

        let mut states = BTreeMap::new();
        let mut issues = Vec::new();
        if lib_skill.is_some() && lib_dir_exists && !lib_dir_ok {
            issues.push("库里的文件夹没有 SKILL.md（可能是 skill 合集），客户端不会加载它".to_string());
        } else if lib_skill.is_some() && !lib_dir_ok {
            issues.push(format!("{}里有这条记录，但库文件夹里找不到它", lib.kind.source_label()));
        }
        // Without a library copy, compare clients against each other.
        let unmanaged_hashes: Vec<Option<String>> = if lib_skill.is_none() && per_client.len() > 1 {
            per_client.values().filter(|f| f.has_skill_file).map(|f| hashes.get(&f.path)).collect()
        } else {
            Vec::new()
        };
        let unmanaged_diverged = unmanaged_hashes.windows(2).any(|w| w[0] != w[1]);

        for c in clients {
            let flag = lib_skill.and_then(|s| s.enabled.get(c.id).copied());
            let state = match per_client.get(c.id) {
                None => {
                    if flag == Some(true) {
                        State::drifted(None, None, "库里标记为已启用，但客户端里没有")
                    } else {
                        State::disabled()
                    }
                }
                Some(f) => {
                    let path = Some(display_path(&f.path));
                    let into_library = match (&f.resolved, &lib_canon) {
                        (Some(r), Some(l)) => r == l,
                        _ => false,
                    };
                    let via = if into_library { "link" } else if f.is_link { "external-link" } else { "folder" };
                    if !f.has_skill_file {
                        State::drifted(path, Some(via), "文件夹里没有 SKILL.md，客户端不会加载它")
                    } else if lib_skill.is_none() {
                        if unmanaged_diverged {
                            State::drifted(path, Some(via), "和其他客户端里的同名 skill 内容不同")
                        } else {
                            State::enabled(path, Some(via))
                        }
                    } else if !lib_dir_ok {
                        State::enabled(path, Some(via))
                    } else if !into_library && hashes.get(&f.path) != lib_dir.as_deref().and_then(|d| hashes.get(d)) {
                        State::drifted(path, Some(via), "内容和库里的不一样")
                    } else if flag == Some(false) {
                        State::drifted(path, Some(via), "客户端里有，但库里标记为未启用")
                    } else {
                        State::enabled(path, Some(via))
                    }
                }
            };
            states.insert(c.id.to_string(), state.to_json());
        }

        let (source, source_label) = if lib_skill.is_some() {
            ("library", lib.kind.source_label())
        } else {
            ("unmanaged", "未纳管")
        };
        let name = meta.name.clone().or_else(|| lib_skill.map(|s| s.name.clone())).unwrap_or_else(|| key.clone());
        let description = meta.description.clone().or_else(|| lib_skill.and_then(|s| s.description.clone()));
        rows.push(json!({
            "key": key,
            "name": name,
            "description": description,
            "source": source,
            "sourceLabel": source_label,
            "libraryPath": lib_dir.filter(|_| lib_dir_ok).map(|d| display_path(&d)),
            "states": states,
            "issues": issues,
        }));
    }

    // Read-only rows: Codex built-ins and Claude plugin skills.
    for c in clients.iter().filter(|c| c.id == "codex") {
        let system = p.codex_home.join("skills").join(".system");
        for (name, f) in scan_dir(&system).into_iter().filter(|(_, f)| f.has_skill_file) {
            let meta = read_meta(&f.path);
            rows.push(readonly_row(&format!("builtin:codex:{name}"), &name, meta, "builtin", "Codex 内置", c.id, &f.path, true, clients));
        }
    }
    for plugin in plugins::installed(p) {
        for (name, f) in scan_dir(&plugin.path.join("skills")).into_iter().filter(|(_, f)| f.has_skill_file) {
            let meta = read_meta(&f.path);
            let label = format!("来自插件 {}", plugin.short_name());
            let key = format!("plugin:{}:{name}", plugin.id);
            rows.push(readonly_row(&key, &name, meta, "plugin", &label, "claude", &f.path, plugin.enabled, clients));
        }
    }
    rows
}

#[allow(clippy::too_many_arguments)]
fn readonly_row(key: &str, dir_name: &str, meta: Meta, source: &str, label: &str, client: &str, path: &Path, enabled: bool, clients: &[Client]) -> Value {
    let mut states = BTreeMap::new();
    for c in clients {
        let st = if c.id == client {
            State::readonly(Some(display_path(path)), enabled)
        } else {
            State::disabled()
        };
        states.insert(c.id.to_string(), st.to_json());
    }
    json!({
        "key": key,
        "name": meta.name.unwrap_or_else(|| dir_name.to_string()),
        "description": meta.description,
        "source": source,
        "sourceLabel": label,
        "libraryPath": null,
        "states": states,
        "issues": [],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn front_matter_plain_and_quoted() {
        let m = parse_front_matter("---\nname: demo\ndescription: \"Does a thing: well\"\n---\nbody");
        assert_eq!(m.name.as_deref(), Some("demo"));
        assert_eq!(m.description.as_deref(), Some("Does a thing: well"));
    }

    #[test]
    fn front_matter_folded_block() {
        let m = parse_front_matter("\u{feff}---\nname: x\ndescription: >\n  line one\n  line two\nother: y\n---\n");
        assert_eq!(m.description.as_deref(), Some("line one line two"));
    }

    #[test]
    fn front_matter_missing() {
        let m = parse_front_matter("# Title\nname: nope");
        assert!(m.name.is_none());
    }

    #[test]
    fn long_description_is_truncated() {
        let long = "a".repeat(DESCRIPTION_MAX_CHARS + 100);
        let m = parse_front_matter(&format!("---\ndescription: {long}\n---"));
        assert_eq!(m.description.unwrap().chars().count(), DESCRIPTION_MAX_CHARS + 1);
    }
}
