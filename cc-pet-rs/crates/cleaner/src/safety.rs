use std::fs::Metadata;
use std::io::Write;
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x0000_0004;
const FILE_ATTRIBUTE_HIDDEN: u32 = 0x0000_0002;

pub fn is_reparse_point(meta: &Metadata) -> bool {
    (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

/// Checking just the final directory misses junctions in cache paths supplied by the OS.
pub fn is_plain_directory(path: &Path) -> bool {
    let Ok(full) = std::path::absolute(path) else {
        return false;
    };
    full.ancestors().all(|part| {
        std::fs::symlink_metadata(part)
            .is_ok_and(|m| m.is_dir() && !is_reparse_point(&m) && !is_cloud_placeholder(&m))
    })
}

pub fn is_cloud_placeholder(meta: &Metadata) -> bool {
    let attrs = meta.file_attributes();
    (attrs & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)) != 0
}

pub fn is_hidden_system(meta: &Metadata) -> bool {
    let attrs = meta.file_attributes();
    (attrs & FILE_ATTRIBUTE_SYSTEM) != 0 && (attrs & FILE_ATTRIBUTE_HIDDEN) != 0
}

pub fn mtime_ms(meta: &Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn ctime_ms(meta: &Metadata) -> Option<i64> {
    meta.created()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
}

pub fn normalize_lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Prefix(pre) => out.push(pre.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(s) => out.push(s),
        }
    }
    out
}

fn path_key(p: &Path) -> String {
    let s = p.to_string_lossy().to_ascii_lowercase();
    let trimmed = s.strip_prefix(r"\\?\").unwrap_or(&s);
    trimmed.trim_end_matches(['\\', '/']).to_string()
}

/// System blacklist check (Invariant #4):
/// Always refuse:
/// - Drive roots (`C:\`, etc.)
/// - `%USERPROFILE%` root
/// - `%SystemRoot%` (except `%SystemRoot%\Temp`)
/// - `Program Files*`
/// - `ProgramData` (except `WER` or rule roots explicitly inside it)
/// - Any rule root itself (only delete contents, never the root itself)
pub fn is_blacklisted_path(target: &Path, rule_roots: &[PathBuf]) -> bool {
    let norm = normalize_lexical(target);
    let key = path_key(&norm);
    if key.is_empty() || key.ends_with(':') {
        return true;
    }

    // Never delete a rule root itself
    for root in rule_roots {
        let r_norm = normalize_lexical(root);
        if path_key(&r_norm) == key {
            return true;
        }
        if let Ok(rc) = std::fs::canonicalize(root) {
            if path_key(&rc) == key {
                return true;
            }
        }
    }

    if let Some(up) = std::env::var_os("USERPROFILE").filter(|s| !s.is_empty()) {
        if path_key(&normalize_lexical(Path::new(&up))) == key {
            return true;
        }
    }

    if let Some(sr) = std::env::var_os("SystemRoot").filter(|s| !s.is_empty()) {
        let sr_key = path_key(&normalize_lexical(Path::new(&sr)));
        let sr_temp = format!("{sr_key}\\temp");
        if key == sr_key || (key.starts_with(&format!("{sr_key}\\")) && key != sr_temp && !key.starts_with(&format!("{sr_temp}\\"))) {
            return true;
        }
    }

    for env_key in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
        if let Some(pf) = std::env::var_os(env_key).filter(|s| !s.is_empty()) {
            let pf_key = path_key(&normalize_lexical(Path::new(&pf)));
            if key == pf_key || key.starts_with(&format!("{pf_key}\\")) {
                return true;
            }
        }
    }

    if let Some(pd) = std::env::var_os("ProgramData").filter(|s| !s.is_empty()) {
        let pd_key = path_key(&normalize_lexical(Path::new(&pd)));
        let wer_key = format!("{pd_key}\\microsoft\\windows\\wer");
        if key == pd_key || (key.starts_with(&format!("{pd_key}\\")) && !key.starts_with(&wer_key)) {
            return true;
        }
    }

    false
}

/// Check that `target` is strictly inside one of `allowed_roots` (Invariant #2).
/// If `is_reparse_point` is true, we do NOT canonicalize the target (we'd resolve the link target!),
/// instead we canonicalize its parent directory and check that parent is inside `allowed_roots`.
pub fn is_within_roots(target: &Path, allowed_roots: &[PathBuf], target_is_reparse: bool) -> bool {
    if allowed_roots.is_empty() || !target.parent().is_some_and(is_plain_directory) {
        return false;
    }
    let resolved_target = if target_is_reparse {
        let Some(parent) = target.parent() else {
            return false;
        };
        let Ok(canon_parent) = std::fs::canonicalize(parent) else {
            return false;
        };
        let Some(name) = target.file_name() else {
            return false;
        };
        canon_parent.join(name)
    } else {
        let Ok(canon) = std::fs::canonicalize(target) else {
            return false;
        };
        canon
    };

    let t_key = path_key(&resolved_target);
    for root in allowed_roots {
        let Ok(r_canon) = std::fs::canonicalize(root) else { continue };
        let r_key = path_key(&r_canon);
        if t_key.starts_with(&format!("{r_key}\\")) {
            return true;
        }
    }
    false
}

/// Re-stat before delete (Invariant #3)
pub fn verify_unchanged(path: &Path, expected_size: u64, expected_mtime_ms: i64, expected_reparse: bool) -> Result<Metadata, &'static str> {
    let meta = std::fs::symlink_metadata(path).map_err(|_| "文件已不存在")?;
    if is_cloud_placeholder(&meta) {
        return Err("云盘占位文件，已跳过");
    }
    if expected_reparse != is_reparse_point(&meta) {
        return Err("文件已变化");
    }
    if !expected_reparse {
        if !meta.is_file() {
            return Err("文件类型已变化");
        }
        if meta.len() != expected_size || mtime_ms(&meta) != expected_mtime_ms {
            return Err("文件已变化");
        }
    }
    Ok(meta)
}

pub fn append_audit_log(
    log_path: &Path,
    rule_id: &str,
    path: &str,
    size: u64,
    mode: &str,
    result: &str,
) {
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
    {
        let line = serde_json::json!({
            "timestamp": chrono::Utc::now().to_rfc3339(),
            "rule": rule_id,
            "path": path,
            "size": size,
            "mode": mode,
            "result": result,
        });
        let _ = writeln!(f, "{}", line);
    }
}
