//! Safe filesystem primitives: transactional config edits with concurrency detection & backups,
//! directory junctions, Recycle Bin moves, and audit logging.
use crate::targets::Paths;
use cc_pet_core::save_bytes_atomic;
use chrono::Local;
use serde_json::json;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

const MAX_BACKUP_SNAPSHOTS: usize = 20;

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::symlink_metadata(path) {
        Ok(m) if !m.is_file() => Err(format!("配置路径不是普通文件 {}", path.display())),
        Ok(_) => fs::read(path).map(Some).map_err(|e| format!("读取 {} 失败，{e}", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("无法检查 {}，{e}", path.display())),
    }
}

/// Prepared atomic edit to a single text config file.
/// Checks that the file did not change on disk between `prepare` and `write`.
pub struct FileChange {
    pub path: PathBuf,
    original: Option<Vec<u8>>,
    updated: Vec<u8>,
}

impl FileChange {
    pub fn prepare(path: &Path, update: impl FnOnce(&str) -> Result<String, String>) -> Result<Self, String> {
        let original = read_optional(path)?;
        let text = std::str::from_utf8(original.as_deref().unwrap_or_default())
            .map_err(|_| format!("{} 不是 UTF-8 文件，已保留原配置", path.display()))?;
        let updated = update(text.trim_start_matches('\u{feff}'))?.into_bytes();
        Ok(Self { path: path.to_path_buf(), original, updated })
    }

    pub fn is_noop(&self) -> bool {
        self.original.as_deref() == Some(self.updated.as_slice())
    }

    pub fn write(&self, backup_root: &Path) -> Result<(), String> {
        if read_optional(&self.path)? != self.original {
            return Err("客户端配置刚刚被其他程序修改，请重试".into());
        }
        if let Some(orig) = &self.original {
            backup_file(backup_root, &self.path, orig)?;
        }
        save_bytes_atomic(&self.path, &self.updated)
            .map_err(|e| format!("写入 {} 失败，{e}", self.path.display()))
    }

    pub fn undo(&self) -> Result<(), String> {
        if read_optional(&self.path)?.as_ref() != Some(&self.updated) {
            return Err("客户端配置已被其他程序修改".into());
        }
        match &self.original {
            Some(data) => save_bytes_atomic(&self.path, data),
            None => fs::remove_file(&self.path),
        }
        .map_err(|e| e.to_string())
    }
}

fn backup_file(backup_root: &Path, target: &Path, bytes: &[u8]) -> Result<(), String> {
    let stamp = Local::now().format("%Y%m%d-%H%M%S-%3f").to_string();
    let dir = backup_root.join(&stamp);
    fs::create_dir_all(&dir).map_err(|e| format!("创建备份目录失败，{e}"))?;
    let name = target
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config".to_string());
    fs::write(dir.join(name), bytes).map_err(|e| format!("写入备份失败，{e}"))?;
    prune_backups(backup_root);
    Ok(())
}

fn prune_backups(backup_root: &Path) {
    let Ok(rd) = fs::read_dir(backup_root) else { return };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    if entries.len() <= MAX_BACKUP_SNAPSHOTS {
        return;
    }
    entries.sort();
    let drop_count = entries.len().saturating_sub(MAX_BACKUP_SNAPSHOTS);
    for old in entries.into_iter().take(drop_count) {
        let _ = fs::remove_dir_all(old);
    }
}

/// Move a directory or file to the OS Recycle Bin (or `paths.test_trash_dir` in tests).
pub fn recycle_path(paths: &Paths, path: &Path) -> Result<(), String> {
    if !path.exists() && fs::symlink_metadata(path).is_err() {
        return Ok(());
    }
    if let Some(trash) = &paths.test_trash_dir {
        fs::create_dir_all(trash).map_err(|e| format!("创建测试回收站失败，{e}"))?;
        let base = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "item".to_string());
        let stamp = Local::now().format("%Y%m%d-%H%M%S-%3f").to_string();
        let dst = trash.join(format!("{stamp}-{base}"));
        return move_dir(path, &dst);
    }
    #[cfg(windows)]
    {
        recycle_windows(path)
    }
    #[cfg(not(windows))]
    {
        fs::remove_dir_all(path).map_err(|e| format!("删除 {} 失败，{e}", path.display()))
    }
}

#[cfg(windows)]
fn recycle_windows(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        FileOperation, IFileOperation, IShellItem, SHCreateItemFromParsingName,
        FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    };

    let target = path.to_path_buf();
    let handle = std::thread::spawn(move || unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let should_uninit = hr.is_ok();
        let res = (|| -> Result<(), String> {
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)
                .map_err(|_| "无法初始化回收站接口".to_string())?;
            let flags = FOFX_RECYCLEONDELETE
                | FOF_ALLOWUNDO
                | FOF_NOCONFIRMATION
                | FOF_SILENT
                | FOF_NOERRORUI;
            let _ = op.SetOperationFlags(flags);
            // Strip \\?\ prefix because SHCreateItemFromParsingName rejects extended-length paths.
            let clean = target.to_string_lossy();
            let clean = clean.strip_prefix(r"\\?\").unwrap_or(&clean);
            let wide: Vec<u16> = std::ffi::OsStr::new(clean)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let si: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)
                .map_err(|_| format!("无法定位待移入回收站的路径 {}", target.display()))?;
            op.DeleteItem(&si, None)
                .map_err(|_| "排队移入回收站失败".to_string())?;
            op.PerformOperations()
                .map_err(|_| "移入回收站失败或文件被占用".to_string())?;
            let aborted = op.GetAnyOperationsAborted().map(|b| b.as_bool()).unwrap_or(false);
            if aborted {
                return Err("移入回收站操作被中止".to_string());
            }
            Ok(())
        })();
        if should_uninit {
            CoUninitialize();
        }
        res
    });
    handle
        .join()
        .unwrap_or_else(|_| Err("回收站线程异常".to_string()))
}

/// Create a directory junction from `link` -> `target`. Falls back to copying if junction fails
/// (e.g. across a network share). Returns `"link"` or `"folder"`.
pub fn create_junction_or_copy(link: &Path, target: &Path) -> Result<&'static str, String> {
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录 {} 失败，{e}", parent.display()))?;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let link_str = link.to_string_lossy().replace('/', "\\");
        let link_str = link_str.strip_prefix(r"\\?\").unwrap_or(&link_str);
        let target_str = target.to_string_lossy().replace('/', "\\");
        let target_str = target_str.strip_prefix(r"\\?\").unwrap_or(&target_str);
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J", link_str, target_str])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if ok {
            return Ok("link");
        }
    }
    #[cfg(unix)]
    {
        if std::os::unix::fs::symlink(target, link).is_ok() {
            return Ok("link");
        }
    }
    copy_dir_all(target, link)?;
    Ok("folder")
}

/// Remove a directory junction or symlink WITHOUT following it or deleting target contents.
/// Refuses to remove a real directory.
pub fn remove_reparse_point(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|e| format!("无法检查 {}，{e}", path.display()))?;
    if !meta.file_type().is_symlink() {
        return Err(format!("{} 是真实目录而非链接，拒绝直接删除", path.display()));
    }
    fs::remove_dir(path)
        .or_else(|_| fs::remove_file(path))
        .map_err(|e| format!("移除链接 {} 失败，{e}", path.display()))
}

pub fn copy_dir_all(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("创建目录 {} 失败，{e}", dst.display()))?;
    let rd = fs::read_dir(src).map_err(|e| format!("读取目录 {} 失败，{e}", src.display()))?;
    for entry in rd.flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&from)
            .map_err(|e| format!("读取 {} 元数据失败，{e}", from.display()))?;
        if meta.file_type().is_symlink() {
            // Copy target content if it's a directory, or skip broken links safely.
            if from.is_dir() {
                copy_dir_all(&from, &to)?;
            } else if from.is_file() {
                fs::copy(&from, &to).map_err(|e| format!("复制 {} 失败，{e}", from.display()))?;
            }
        } else if meta.is_dir() {
            copy_dir_all(&from, &to)?;
        } else {
            fs::copy(&from, &to).map_err(|e| format!("复制 {} 失败，{e}", from.display()))?;
        }
    }
    Ok(())
}

/// Move a directory (or file), falling back to copy + remove across volumes.
pub fn move_dir(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录 {} 失败，{e}", parent.display()))?;
    }
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    if src.is_dir() {
        copy_dir_all(src, dst)?;
        fs::remove_dir_all(src).map_err(|e| format!("清理源目录 {} 失败，{e}", src.display()))?;
    } else {
        fs::copy(src, dst).map_err(|e| format!("复制 {} 失败，{e}", src.display()))?;
        fs::remove_file(src).map_err(|e| format!("删除源文件 {} 失败，{e}", src.display()))?;
    }
    Ok(())
}

/// Append a secret-free audit record to `%APPDATA%\cc-pet\extensions-log.jsonl`.
pub fn append_audit(
    paths: &Paths,
    kind: &str,
    key: &str,
    client: &str,
    action: &str,
    ok: bool,
    detail: &str,
) {
    let log_path = paths.audit_log_path();
    if let Some(parent) = log_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let line = json!({
        "ts": Local::now().to_rfc3339(),
        "kind": kind,
        "key": key,
        "client": client,
        "action": action,
        "ok": ok,
        "detail": detail,
    })
    .to_string();
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&log_path) {
        let _ = writeln!(f, "{line}");
    }
}
