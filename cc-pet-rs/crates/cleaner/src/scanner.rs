use crate::rules::{build_rules, query_recycle_bin, RuleDef, RuleMatcher};
use crate::safety::{
    ctime_ms, is_blacklisted_path, is_cloud_placeholder, is_hidden_system, is_reparse_point,
    is_plain_directory, mtime_ms,
};
use crate::types::{DeleteMode, RiskLevel, ScanResult, ScannedGroup, ScannedItem};
use rayon::prelude::*;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio_util::sync::CancellationToken;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Ioctl::{
    PropertyStandardQuery, StorageDeviceSeekPenaltyProperty, DEVICE_SEEK_PENALTY_DESCRIPTOR,
    IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_PROPERTY_QUERY,
};
use windows::Win32::System::IO::DeviceIoControl;

pub type ProgressCb = Arc<dyn Fn(&str, usize, u64) + Send + Sync>;

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn new_scan_id() -> String {
    format!("scan-{}", now_ms())
}

fn matches_rule(name_lower: &str, mtime_ms_val: i64, now_ms_val: i64, matcher: &RuleMatcher) -> bool {
    match matcher {
        RuleMatcher::AllFiles => true,
        RuleMatcher::OlderThanHours(h) => now_ms_val - mtime_ms_val >= h * 3600 * 1000,
        RuleMatcher::FileNameGlob { prefix, suffix } => {
            (name_lower.starts_with(prefix) || name_lower.starts_with("iconcache_"))
                && name_lower.ends_with(suffix)
        }
        RuleMatcher::CondaArchivesOnly => {
            name_lower.ends_with(".tar.bz2") || name_lower.ends_with(".conda")
        }
        RuleMatcher::InstallersOlderThanDays(days) => {
            let age_ok = now_ms_val - mtime_ms_val >= days * 86400 * 1000;
            let ext_ok = [".exe", ".msi", ".zip", ".7z", ".rar", ".iso"]
                .iter()
                .any(|ext| name_lower.ends_with(ext));
            age_ok && ext_ok
        }
        RuleMatcher::RecycleBin => false,
    }
}

fn walk_rule_dir(
    root: &Path,
    rule: &RuleDef,
    now_ms_val: i64,
    cancel: &CancellationToken,
    checked_count: &AtomicUsize,
    found_bytes: &AtomicU64,
    progress_cb: &ProgressCb,
    last_emit: &Mutex<i64>,
    out: &mut Vec<ScannedItem>,
) -> Result<(), &'static str> {
    if !root.exists() || !is_plain_directory(root) {
        return Ok(());
    }
    if std::fs::read_dir(root).is_err() {
        return Err("admin");
    }

    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let roots_slice = &rule.roots;

    while let Some((dir, depth)) = stack.pop() {
        if cancel.is_cancelled() {
            return Err("cancelled");
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for ent in entries.flatten() {
            if cancel.is_cancelled() {
                return Err("cancelled");
            }
            let path = ent.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if is_cloud_placeholder(&meta) {
                continue;
            }
            let reparse = is_reparse_point(&meta);
            if reparse {
                // Never follow symlinks or junctions during traversal
                continue;
            }
            if is_blacklisted_path(&path, roots_slice) {
                continue;
            }

            if meta.is_dir() {
                if !rule.top_level_only && depth < 32 {
                    stack.push((path, depth + 1));
                }
                continue;
            }

            let count = checked_count.fetch_add(1, Ordering::Relaxed) + 1;
            let name_lower = ent.file_name().to_string_lossy().to_ascii_lowercase();
            let mt = mtime_ms(&meta);
            if !matches_rule(&name_lower, mt, now_ms_val, &rule.matcher) {
                continue;
            }

            let size = meta.len();
            let total_b = found_bytes.fetch_add(size, Ordering::Relaxed) + size;

            if count.is_multiple_of(200) {
                let n = now_ms();
                if let Ok(mut le) = last_emit.try_lock() {
                    if n - *le >= 100 {
                        *le = n;
                        progress_cb("rules", count, total_b);
                    }
                }
            }

            let item_id = format!("{}:{}", rule.id, out.len());
            out.push(ScannedItem {
                id: item_id,
                path: path.to_string_lossy().to_string(),
                size,
                mtime_ms: mt,
                ctime_ms: ctime_ms(&meta),
                keep_recommended: None,
                root_paths: rule.roots.clone(),
                is_reparse_point: false,
                is_dir: false,
                is_recycle_bin: false,
                content_hash: None,
                file_id: None,
            });
        }
    }

    Ok(())
}

pub fn scan_rules(cancel: &CancellationToken, progress_cb: ProgressCb) -> Result<ScanResult, String> {
    let rules = build_rules();
    let now = now_ms();
    let checked_count = Arc::new(AtomicUsize::new(0));
    let found_bytes = Arc::new(AtomicU64::new(0));
    let last_emit = Arc::new(Mutex::new(0i64));

    let mut groups: Vec<ScannedGroup> = rules
        .par_iter()
        .map(|rule| {
            if cancel.is_cancelled() {
                return None;
            }
            if matches!(rule.matcher, RuleMatcher::RecycleBin) {
                let (rb_size, rb_count) = query_recycle_bin();
                let item = ScannedItem {
                    id: format!("{}:0", rule.id),
                    path: "回收站".to_string(),
                    size: rb_size,
                    mtime_ms: now,
                    ctime_ms: None,
                    keep_recommended: None,
                    root_paths: Vec::new(),
                    is_reparse_point: false,
                    is_dir: false,
                    is_recycle_bin: true,
                    content_hash: None,
                    file_id: None,
                };
                return Some(ScannedGroup {
                    id: rule.id.to_string(),
                    title: rule.title.to_string(),
                    description: rule.description.to_string(),
                    category: rule.category.to_string(),
                    delete_mode: rule.delete_mode,
                    risk: rule.risk,
                    default_checked: rule.default_checked,
                    requires_admin: false,
                    available: true,
                    total_bytes: rb_size,
                    total_count: rb_count,
                    skipped_locked: 0,
                    warning: None,
                    project_path: None,
                    last_activity_ms: None,
                    recommended: None,
                    artifact_types: None,
                    reclaimable_bytes: None,
                    items: if rb_size > 0 || rb_count > 0 { vec![item] } else { Vec::new() },
                });
            }

            let mut items = Vec::new();
            let mut admin_blocked = false;
            let mut any_exists = false;
            for root in &rule.roots {
                if root.exists() {
                    any_exists = true;
                }
                match walk_rule_dir(
                    root,
                    rule,
                    now,
                    cancel,
                    &checked_count,
                    &found_bytes,
                    &progress_cb,
                    &last_emit,
                    &mut items,
                ) {
                    Ok(()) => {}
                    Err("admin") => {
                        if rule.check_admin {
                            admin_blocked = true;
                        }
                    }
                    Err(_) => return None,
                }
            }

            items.sort_by(|a, b| b.size.cmp(&a.size));
            let total_bytes: u64 = items.iter().map(|i| i.size).sum();
            let total_count = items.len();
            let requires_admin = admin_blocked && total_count == 0;

            Some(ScannedGroup {
                id: rule.id.to_string(),
                title: rule.title.to_string(),
                description: rule.description.to_string(),
                category: rule.category.to_string(),
                delete_mode: rule.delete_mode,
                risk: rule.risk,
                default_checked: rule.default_checked && !requires_admin,
                requires_admin,
                available: any_exists && !requires_admin,
                total_bytes,
                total_count,
                skipped_locked: 0,
                warning: if requires_admin {
                    Some("需管理员，已跳过".to_string())
                } else {
                    None
                },
                project_path: None,
                last_activity_ms: None,
                recommended: None,
                artifact_types: None,
                reclaimable_bytes: None,
                items,
            })
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| "扫描已取消".to_string())?;

    let total_bytes: u64 = groups.iter().map(|g| g.total_bytes).sum();
    let total_count: usize = groups.iter().map(|g| g.total_count).sum();
    groups.retain(|g| g.total_bytes > 0 || g.total_count > 0 || g.requires_admin);

    Ok(ScanResult {
        scan_id: new_scan_id(),
        kind: "rules".to_string(),
        scanned_at: now,
        total_bytes,
        total_count,
        groups,
    })
}

fn dir_size_and_files(
    dir: &Path,
    root_for_item: &Path,
    group_id: &str,
    cancel: &CancellationToken,
    checked_count: &AtomicUsize,
) -> (u64, Vec<ScannedItem>) {
    let mut total = 0u64;
    let mut items = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        if cancel.is_cancelled() {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&cur) else {
            continue;
        };
        for ent in entries.flatten() {
            let p = ent.path();
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if is_cloud_placeholder(&meta) || is_reparse_point(&meta) {
                continue;
            }
            if meta.is_dir() {
                stack.push(p);
            } else {
                checked_count.fetch_add(1, Ordering::Relaxed);
                let sz = meta.len();
                total += sz;
                items.push(ScannedItem {
                    id: format!("{group_id}:{}", items.len()),
                    path: p.to_string_lossy().to_string(),
                    size: sz,
                    mtime_ms: mtime_ms(&meta),
                    ctime_ms: ctime_ms(&meta),
                    keep_recommended: None,
                    root_paths: vec![root_for_item.to_path_buf()],
                    is_reparse_point: false,
                    is_dir: false,
                    is_recycle_bin: false,
                    content_hash: None,
                    file_id: None,
                });
            }
        }
    }
    (total, items)
}

fn is_artifact_dir(dir: &Path, name: &str) -> Option<&'static str> {
    let parent = dir.parent()?;
    match name {
        "node_modules" if parent.join("package.json").is_file() => Some("node_modules"),
        ".venv" | "venv" if dir.join("pyvenv.cfg").is_file() => Some(".venv"),
        "__pycache__" => {
            let has_pyc = std::fs::read_dir(dir).ok().is_some_and(|rd| {
                rd.flatten()
                    .any(|e| e.file_name().to_string_lossy().ends_with(".pyc"))
            });
            if has_pyc { Some("__pycache__") } else { None }
        }
        "target" if parent.join("Cargo.toml").is_file() => Some("target"),
        ".next" | ".nuxt" | ".turbo" if parent.join("package.json").is_file() => Some(match name {
            ".next" => ".next",
            ".nuxt" => ".nuxt",
            _ => ".turbo",
        }),
        _ => None,
    }
}

fn project_last_activity_ms(project_dir: &Path) -> i64 {
    let mut latest = 0i64;
    let Ok(entries) = std::fs::read_dir(project_dir) else {
        return 0;
    };
    for ent in entries.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        if matches!(
            name.as_str(),
            "node_modules" | ".venv" | "venv" | "__pycache__" | "target" | ".next" | ".nuxt" | ".turbo" | ".git"
        ) {
            continue;
        }
        let Ok(meta) = ent.metadata() else {
            continue;
        };
        if meta.is_file() {
            latest = latest.max(mtime_ms(&meta));
        } else if meta.is_dir() {
            if let Ok(sub) = std::fs::read_dir(ent.path()) {
                for s in sub.flatten() {
                    if let Ok(sm) = s.metadata() {
                        if sm.is_file() {
                            latest = latest.max(mtime_ms(&sm));
                        }
                    }
                }
            }
        }
    }
    latest
}

pub fn scan_projects(
    roots: &[String],
    cancel: &CancellationToken,
    progress_cb: ProgressCb,
) -> Result<ScanResult, String> {
    let now = now_ms();
    let checked_count = Arc::new(AtomicUsize::new(0));
    let mut by_project: HashMap<PathBuf, (Vec<&'static str>, Vec<PathBuf>)> = HashMap::new();
    let mut seen_artifacts = HashSet::new();

    for root_str in roots {
        let root = PathBuf::from(root_str);
        if !is_plain_directory(&root) {
            continue;
        }
        let mut stack = vec![(root.clone(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            if cancel.is_cancelled() {
                return Err("扫描已取消".to_string());
            }
            if depth > 6 {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for ent in entries.flatten() {
                let p = ent.path();
                let Ok(meta) = std::fs::symlink_metadata(&p) else {
                    continue;
                };
                if is_reparse_point(&meta) || is_cloud_placeholder(&meta) || !meta.is_dir() {
                    continue;
                }
                let name = ent.file_name().to_string_lossy().to_string();
                if name == ".git" {
                    continue;
                }
                if let Some(art_type) = is_artifact_dir(&p, &name) {
                    // Parent and child scan roots can both reach this same directory.
                    let Ok(canonical) = std::fs::canonicalize(&p) else { continue };
                    if !seen_artifacts.insert(canonical.to_string_lossy().to_lowercase()) {
                        continue;
                    }
                    let proj_dir = p.parent().unwrap_or(&root).to_path_buf();
                    let entry = by_project.entry(proj_dir).or_insert_with(|| (Vec::new(), Vec::new()));
                    if !entry.0.contains(&art_type) {
                        entry.0.push(art_type);
                    }
                    entry.1.push(p);
                    // Do NOT recurse into found artifact directory
                    continue;
                }
                stack.push((p, depth + 1));
            }
        }
    }

    let proj_list: Vec<(PathBuf, Vec<&'static str>, Vec<PathBuf>)> = by_project
        .into_iter()
        .map(|(p, (types, dirs))| (p, types, dirs))
        .collect();

    let mut groups: Vec<ScannedGroup> = proj_list
        .into_par_iter()
        .enumerate()
        .map(|(idx, (proj_dir, types, dirs))| {
            let group_id = format!("project:{idx}");
            let mut all_items = Vec::new();
            let mut total_bytes = 0u64;
            for d in &dirs {
                let (sz, mut items) = dir_size_and_files(d, &proj_dir, &group_id, cancel, &checked_count);
                total_bytes += sz;
                all_items.append(&mut items);
            }
            all_items.sort_by(|a, b| b.size.cmp(&a.size));
            for (item_idx, item) in all_items.iter_mut().enumerate() {
                item.id = format!("{group_id}:{item_idx}");
            }
            let last_act = project_last_activity_ms(&proj_dir);
            let recommended = last_act > 0 && (now - last_act) >= 90 * 86400 * 1000;
            let proj_name = proj_dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("项目")
                .to_string();
            let art_list: Vec<String> = types.into_iter().map(|s| s.to_string()).collect();

            progress_cb("projects", checked_count.load(Ordering::Relaxed), total_bytes);
            ScannedGroup {
                id: group_id,
                title: proj_name,
                description: format!("{} · {}", proj_dir.display(), art_list.join(", ")),
                category: "projects".to_string(),
                delete_mode: DeleteMode::Permanent,
                risk: RiskLevel::Confirm,
                default_checked: false,
                requires_admin: false,
                available: true,
                total_bytes,
                total_count: all_items.len(),
                skipped_locked: 0,
                warning: None,
                project_path: Some(proj_dir.to_string_lossy().to_string()),
                last_activity_ms: if last_act > 0 { Some(last_act) } else { None },
                recommended: Some(recommended),
                artifact_types: Some(art_list),
                reclaimable_bytes: Some(total_bytes),
                items: all_items,
            }
        })
        .collect();

    if cancel.is_cancelled() {
        return Err("扫描已取消".to_string());
    }

    groups.retain(|g| g.total_bytes > 0);
    groups.sort_by(|a, b| b.total_bytes.cmp(&a.total_bytes));

    let total_bytes: u64 = groups.iter().map(|g| g.total_bytes).sum();
    let total_count: usize = groups.iter().map(|g| g.total_count).sum();

    Ok(ScanResult {
        scan_id: new_scan_id(),
        kind: "projects".to_string(),
        scanned_at: now,
        total_bytes,
        total_count,
        groups,
    })
}

pub(crate) fn file_volume_index(path: &Path) -> Option<(u32, u32, u32)> {
    let f = File::open(path).ok()?;
    let handle = HANDLE(f.as_raw_handle() as *mut _);
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe {
        if GetFileInformationByHandle(handle, &mut info).is_ok() {
            Some((info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow))
        } else {
            None
        }
    }
}

fn is_ssd_drive(path: &Path) -> bool {
    let Some(prefix) = path.components().next() else {
        return true;
    };
    let s = prefix.as_os_str().to_string_lossy();
    let drive = s.trim_end_matches(['\\', '/']);
    if !drive.ends_with(':') {
        return true;
    }
    let dev_path = format!(r"\\.\{drive}");
    let wide: Vec<u16> = std::ffi::OsStr::new(&dev_path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let Ok(h) = CreateFileW(
            PCWSTR(wide.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        ) else {
            return true;
        };
        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: StorageDeviceSeekPenaltyProperty,
            QueryType: PropertyStandardQuery,
            AdditionalParameters: [0],
        };
        let mut desc = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
        let mut bytes_ret = 0u32;
        let ok = DeviceIoControl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(&query as *const _ as *const _),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some(&mut desc as *mut _ as *mut _),
            std::mem::size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
            Some(&mut bytes_ret),
            None,
        )
        .is_ok();
        let _ = CloseHandle(h);
        if ok {
            !desc.IncursSeekPenalty
        } else {
            true
        }
    }
}

fn hash_head_64kb(path: &Path) -> Option<u64> {
    let mut f = File::open(path).ok()?;
    let mut buf = vec![0u8; 64 * 1024];
    let n = f.read(&mut buf).ok()?;
    Some(xxhash_rust::xxh3::xxh3_64(&buf[..n]))
}

pub(crate) fn hash_full_blake3(path: &Path, expected_size: u64, cancel: &CancellationToken) -> Option<[u8; 32]> {
    let mut f = File::open(path).ok()?;
    let meta = f.metadata().ok()?;
    if meta.len() != expected_size {
        return None;
    }
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 1024 * 1024];
    let mut total_read = 0u64;
    loop {
        if cancel.is_cancelled() {
            return None;
        }
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        total_read += n as u64;
        if total_read > expected_size {
            return None;
        }
        hasher.update(&buf[..n]);
    }
    if total_read != expected_size {
        return None;
    }
    Some(*hasher.finalize().as_bytes())
}

fn keep_score(path: &Path) -> i32 {
    let s = path.to_string_lossy().to_ascii_lowercase();
    let mut score = 0i32;
    if s.contains("\\downloads\\") || s.contains("\\temp\\") || s.contains("\\$recycle.bin\\") {
        score += 100;
    }
    static RE_COPY: OnceLock<Regex> = OnceLock::new();
    let re = RE_COPY.get_or_init(|| Regex::new(r"(?i)(\(\d+\)|副本|copy|- 复制)").unwrap());
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        if re.is_match(name) {
            score += 50;
        }
    }
    score += path.components().count() as i32;
    score
}

pub fn scan_duplicates(
    roots: &[String],
    min_size: u64,
    cancel: &CancellationToken,
    progress_cb: ProgressCb,
) -> Result<ScanResult, String> {
    let now = now_ms();
    let root_paths: Vec<PathBuf> = roots
        .iter()
        .map(PathBuf::from)
        .filter(|p| is_plain_directory(p))
        .collect();
    if root_paths.is_empty() {
        return Ok(ScanResult {
            scan_id: new_scan_id(),
            kind: "duplicates".to_string(),
            scanned_at: now,
            total_bytes: 0,
            total_count: 0,
            groups: Vec::new(),
        });
    }

    #[derive(Clone)]
    struct CandFile {
        path: PathBuf,
        file_id: Option<(u32, u32, u32)>,
        size: u64,
        mtime: i64,
        ctime: Option<i64>,
    }

    fn dup_rank(a: &CandFile, b: &CandFile) -> std::cmp::Ordering {
        keep_score(&a.path)
            .cmp(&keep_score(&b.path))
            .then_with(|| a.ctime.unwrap_or(i64::MAX).cmp(&b.ctime.unwrap_or(i64::MAX)))
            .then_with(|| {
                let a_len = a.path.file_name().map(|s| s.len()).unwrap_or(usize::MAX);
                let b_len = b.path.file_name().map(|s| s.len()).unwrap_or(usize::MAX);
                a_len.cmp(&b_len)
            })
            .then_with(|| a.path.cmp(&b.path))
    }

    let mut by_size: HashMap<u64, Vec<CandFile>> = HashMap::new();
    let mut checked = 0usize;
    let mut last_emit = 0i64;

    for root in &root_paths {
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            if cancel.is_cancelled() {
                return Err("扫描已取消".to_string());
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for ent in entries.flatten() {
                let p = ent.path();
                let Ok(meta) = std::fs::symlink_metadata(&p) else {
                    continue;
                };
                if is_reparse_point(&meta) || is_cloud_placeholder(&meta) || is_hidden_system(&meta) {
                    continue;
                }
                if is_blacklisted_path(&p, &[]) {
                    continue;
                }
                if meta.is_dir() {
                    stack.push(p);
                    continue;
                }
                checked += 1;
                if checked.is_multiple_of(300) {
                    let n = now_ms();
                    if n - last_emit >= 100 {
                        last_emit = n;
                        progress_cb("duplicates", checked, 0);
                    }
                }
                let sz = meta.len();
                if sz < min_size {
                    continue;
                }
                by_size.entry(sz).or_default().push(CandFile {
                    path: p,
                    file_id: None,
                    size: sz,
                    mtime: mtime_ms(&meta),
                    ctime: ctime_ms(&meta),
                });
            }
        }
    }

    // Drop singletons & deduplicate hard links (pick a deterministic representative per physical file)
    let mut size_groups: Vec<(u64, Vec<CandFile>)> = Vec::new();
    for (sz, files) in by_size {
        if files.len() < 2 {
            continue;
        }
        let mut by_vol_idx: HashMap<(u32, u32, u32), CandFile> = HashMap::new();
        let mut no_idx: Vec<CandFile> = Vec::new();
        for mut f in files {
            if let Some(id) = file_volume_index(&f.path) {
                f.file_id = Some(id);
                match by_vol_idx.get_mut(&id) {
                    Some(existing) => {
                        if dup_rank(&f, existing) == std::cmp::Ordering::Less {
                            *existing = f;
                        }
                    }
                    None => {
                        by_vol_idx.insert(id, f);
                    }
                }
            } else {
                no_idx.push(f);
            }
        }
        let mut deduped: Vec<CandFile> = by_vol_idx.into_values().collect();
        deduped.extend(no_idx);
        if deduped.len() >= 2 {
            size_groups.push((sz, deduped));
        }
    }

    let threads = if is_ssd_drive(&root_paths[0]) { 4 } else { 1 };
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .unwrap_or_else(|_| rayon::ThreadPoolBuilder::new().build().unwrap());

    let head_candidates: Vec<(u64, u64, CandFile)> = pool.install(|| {
        size_groups
            .into_par_iter()
            .flat_map(|(sz, files)| {
                if cancel.is_cancelled() {
                    return Vec::new();
                }
                let mut map: HashMap<u64, Vec<CandFile>> = HashMap::new();
                for f in files {
                    if let Some(h) = hash_head_64kb(&f.path) {
                        map.entry(h).or_default().push(f);
                    }
                }
                let mut out = Vec::new();
                for (h, grp) in map {
                    if grp.len() >= 2 {
                        for f in grp {
                            out.push((sz, h, f));
                        }
                    }
                }
                out
            })
            .collect()
    });

    if cancel.is_cancelled() {
        return Err("扫描已取消".to_string());
    }

    let mut by_head: HashMap<(u64, u64), Vec<CandFile>> = HashMap::new();
    for (sz, h, f) in head_candidates {
        by_head.entry((sz, h)).or_default().push(f);
    }

    let head_groups: Vec<(u64, Vec<CandFile>)> = by_head
        .into_iter()
        .filter(|(_, g)| g.len() >= 2)
        .map(|((sz, _), g)| (sz, g))
        .collect();

    let full_hashed: Vec<(u64, [u8; 32], CandFile)> = pool.install(|| {
        head_groups
            .into_par_iter()
            .flat_map(|(sz, files)| {
                if cancel.is_cancelled() {
                    return Vec::new();
                }
                files
                    .into_iter()
                    .filter_map(|f| {
                        hash_full_blake3(&f.path, sz, cancel).map(|h| (sz, h, f))
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    });

    if cancel.is_cancelled() {
        return Err("扫描已取消".to_string());
    }

    let mut by_full: HashMap<(u64, [u8; 32]), Vec<CandFile>> = HashMap::new();
    for (sz, h, f) in full_hashed {
        by_full.entry((sz, h)).or_default().push(f);
    }

    let mut groups = Vec::new();
    for (idx, ((sz, full_hash), mut files)) in by_full.into_iter().filter(|(_, g)| g.len() >= 2).enumerate() {
        files.sort_by(dup_rank);

        let group_id = format!("dup:{idx}");
        let n = files.len();
        let reclaimable = sz * (n as u64 - 1);
        let file_name = files[0]
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("重复文件")
            .to_string();

        let items: Vec<ScannedItem> = files
            .into_iter()
            .enumerate()
            .map(|(i, f)| ScannedItem {
                id: format!("{group_id}:{i}"),
                path: f.path.to_string_lossy().to_string(),
                size: f.size,
                mtime_ms: f.mtime,
                ctime_ms: f.ctime,
                keep_recommended: Some(i == 0),
                root_paths: root_paths.clone(),
                is_reparse_point: false,
                is_dir: false,
                is_recycle_bin: false,
                content_hash: Some(full_hash),
                    file_id: f.file_id,
            })
            .collect();

        groups.push(ScannedGroup {
            id: group_id,
            title: file_name,
            description: format!("{n} 份 · 可释放 {}", format_bytes_short(reclaimable)),
            category: "duplicates".to_string(),
            delete_mode: DeleteMode::Recycle,
            risk: RiskLevel::UserFiles,
            default_checked: false,
            requires_admin: false,
            available: true,
            total_bytes: sz * n as u64,
            total_count: n,
            skipped_locked: 0,
            warning: None,
            project_path: None,
            last_activity_ms: None,
            recommended: None,
            artifact_types: None,
            reclaimable_bytes: Some(reclaimable),
            items,
        });
    }

    groups.sort_by(|a, b| b.reclaimable_bytes.cmp(&a.reclaimable_bytes));
    let total_bytes: u64 = groups.iter().filter_map(|g| g.reclaimable_bytes).sum();
    let total_count: usize = groups.iter().map(|g| g.total_count.saturating_sub(1)).sum();

    Ok(ScanResult {
        scan_id: new_scan_id(),
        kind: "duplicates".to_string(),
        scanned_at: now,
        total_bytes,
        total_count,
        groups,
    })
}

fn format_bytes_short(b: u64) -> String {
    if b >= 1024 * 1024 * 1024 {
        format!("{:.1} GB", b as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if b >= 1024 * 1024 {
        format!("{:.1} MB", b as f64 / (1024.0 * 1024.0))
    } else if b >= 1024 {
        format!("{:.1} KB", b as f64 / 1024.0)
    } else {
        format!("{b} B")
    }
}
