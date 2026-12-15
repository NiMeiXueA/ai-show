use crate::safety::{
    append_audit_log, is_blacklisted_path, is_cloud_placeholder, is_reparse_point, is_within_roots, normalize_lexical,
    verify_unchanged,
};
use crate::types::{
    DeleteJobResult, DeleteMode, DeleteSelection, ScanResult, ScannedGroup, ScannedItem,
    SkippedEntry,
};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use windows::core::PCWSTR;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    FileOperation, IFileOperation, IShellItem, SHCreateItemFromParsingName, SHEmptyRecycleBinW,
    FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND,
};

pub type DeleteProgressCb = Arc<dyn Fn(usize, usize, u64) + Send + Sync>;

pub struct ValidatedItem<'a> {
    group_id: &'a str,
    mode: DeleteMode,
    item: &'a ScannedItem,
}

fn recycle_batch_sta(paths: Vec<PathBuf>) -> Vec<Result<(), String>> {
    let handle = std::thread::spawn(move || {
        let mut results = Vec::with_capacity(paths.len());
        unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let should_uninit = hr.is_ok();

            let op_res: Result<IFileOperation, _> = CoCreateInstance(&FileOperation, None, CLSCTX_ALL);
            let Ok(op) = op_res else {
                if should_uninit {
                    CoUninitialize();
                }
                return vec![Err("无法初始化回收站接口".to_string()); paths.len()];
            };

            let flags = FOFX_RECYCLEONDELETE
                | FOF_ALLOWUNDO
                | FOF_NOCONFIRMATION
                | FOF_SILENT
                | FOF_NOERRORUI;
            let _ = op.SetOperationFlags(flags);

            let mut queued = Vec::new();
            for p in &paths {
                let wide: Vec<u16> = p.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
                let item_res: Result<IShellItem, _> =
                    SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None);
                match item_res {
                    Ok(si) => {
                        if op.DeleteItem(&si, None).is_ok() {
                            queued.push(true);
                        } else {
                            queued.push(false);
                        }
                    }
                    Err(_) => queued.push(false),
                }
            }

            let exec_ok = op.PerformOperations().is_ok();
            let aborted = op.GetAnyOperationsAborted().map(|b| b.as_bool()).unwrap_or(false);

            for q in queued {
                if !q {
                    results.push(Err("无法定位文件".to_string()));
                } else if !exec_ok || aborted {
                    results.push(Err("移入回收站失败或被占用".to_string()));
                } else {
                    results.push(Ok(()));
                }
            }

            if should_uninit {
                CoUninitialize();
            }
        }
        results
    });

    handle
        .join()
        .unwrap_or_else(|_| vec![Err("回收站线程异常".to_string())])
}

fn remove_empty_parents(dirs: BTreeSet<PathBuf>, roots: &[PathBuf]) {
    let root_norms: HashSet<PathBuf> = roots.iter().map(|r| normalize_lexical(r)).collect();
    // Sort deepest path first
    let mut sorted: Vec<PathBuf> = dirs.into_iter().collect();
    sorted.sort_by(|a, b| b.components().count().cmp(&a.components().count()));

    for d in sorted {
        let mut cur = d;
        while !root_norms.contains(&normalize_lexical(&cur)) {
            if std::fs::remove_dir(&cur).is_err() {
                break;
            }
            let Some(parent) = cur.parent() else {
                break;
            };
            cur = parent.to_path_buf();
        }
    }
}

fn matches_duplicate(item: &ScannedItem, cancel: &CancellationToken) -> bool {
    let p = Path::new(&item.path);
    let Some(expected_hash) = item.content_hash else {
        return false;
    };
    is_within_roots(p, &item.root_paths, false)
        && std::fs::symlink_metadata(p)
            .is_ok_and(|m| m.is_file() && !is_reparse_point(&m) && !is_cloud_placeholder(&m))
        && item.file_id.is_none_or(|id| crate::scanner::file_volume_index(p) == Some(id))
        && crate::scanner::hash_full_blake3(p, item.size, cancel) == Some(expected_hash)
}

pub fn resolve_selections<'a>(
    scan: &'a ScanResult,
    selections: &[DeleteSelection],
) -> Result<Vec<ValidatedItem<'a>>, String> {
    let mut group_order: Vec<&'a ScannedGroup> = Vec::new();
    let mut by_group: HashMap<&str, (bool, HashSet<String>)> = HashMap::new();

    for sel in selections {
        let Some(group) = scan.groups.iter().find(|g| g.id == sel.group_id) else {
            return Err(format!("无效的分组 id: {}", sel.group_id));
        };
        if group.requires_admin {
            return Err(format!("分组 {} 需要管理员权限，已跳过", group.title));
        }
        let entry = by_group.entry(group.id.as_str()).or_insert_with(|| {
            group_order.push(group);
            (false, HashSet::new())
        });
        if sel.all {
            entry.0 = true;
        } else {
            for iid in &sel.item_ids {
                if !group.items.iter().any(|i| &i.id == iid) {
                    return Err(format!("无效的条目 id: {iid}"));
                }
                entry.1.insert(iid.clone());
            }
        }
    }

    let mut selected_items: Vec<ValidatedItem<'a>> = Vec::new();
    let mut seen_ids = HashSet::new();

    for group in group_order {
        let (all, ref id_set) = by_group[group.id.as_str()];
        let chosen: Vec<&ScannedItem> = if all {
            group.items.iter().collect()
        } else {
            group
                .items
                .iter()
                .filter(|i| id_set.contains(&i.id))
                .collect()
        };

        // Invariant #5: each duplicate group must keep at least 1 item (checked after unioning selections)
        if scan.kind == "duplicates" && chosen.len() >= group.items.len() && !group.items.is_empty()
        {
            return Err("每个重复组至少保留 1 个文件".to_string());
        }

        for item in chosen {
            if seen_ids.insert(item.id.clone()) {
                selected_items.push(ValidatedItem {
                    group_id: &group.id,
                    mode: group.delete_mode,
                    item,
                });
            }
        }
    }

    Ok(selected_items)
}

pub fn execute_delete(
    scan: &ScanResult,
    selections: &[DeleteSelection],
    dry_run: bool,
    audit_log_path: &Path,
    job_id: &str,
    cancel: &CancellationToken,
    progress_cb: DeleteProgressCb,
) -> Result<DeleteJobResult, String> {
    let selected_items = resolve_selections(scan, selections)?;

    let mut keepers: HashMap<&str, Vec<&ScannedItem>> = HashMap::new();
    if scan.kind == "duplicates" {
        let selected_id_set: HashSet<&str> = selected_items.iter().map(|v| v.item.id.as_str()).collect();
        let touched_groups: HashSet<&str> = selected_items.iter().map(|v| v.group_id).collect();
        for group in &scan.groups {
            if touched_groups.contains(group.id.as_str()) {
                let retained = group.items.iter()
                    .filter(|i| !selected_id_set.contains(i.id.as_str())).collect();
                keepers.insert(&group.id, retained);
            }
        }
    }
    let keeper_ok = |gid: &str| {
        keepers.get(gid).is_some_and(|items| items.iter().any(|i| matches_duplicate(i, cancel)))
    };
    let mut checked_keepers = HashMap::new();

    let total = selected_items.len();
    let mut freed_bytes = 0u64;
    let mut deleted_count = 0usize;
    let mut skipped: Vec<SkippedEntry> = Vec::new();
    let mut empty_dir_candidates = BTreeSet::new();
    let mut all_roots = Vec::new();
    let mut recycle_queue: Vec<(usize, PathBuf, &str, u64)> = Vec::new();

    for (idx, vi) in selected_items.iter().enumerate() {
        if cancel.is_cancelled() {
            break;
        }
        let item = vi.item;

        if item.is_recycle_bin || vi.mode == DeleteMode::EmptyRecycle {
            if dry_run {
                freed_bytes += item.size;
                deleted_count += 1;
                append_audit_log(
                    audit_log_path,
                    vi.group_id,
                    &item.path,
                    item.size,
                    "dry_run",
                    "ok",
                );
            } else {
                let res = unsafe {
                    SHEmptyRecycleBinW(
                        None,
                        None,
                        SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND,
                    )
                };
                if res.is_ok() {
                    freed_bytes += item.size;
                    deleted_count += 1;
                    append_audit_log(
                        audit_log_path,
                        vi.group_id,
                        &item.path,
                        item.size,
                        "empty_recycle",
                        "ok",
                    );
                } else {
                    skipped.push(SkippedEntry {
                        path: item.path.clone(),
                        reason: "清空回收站失败".to_string(),
                    });
                    append_audit_log(
                        audit_log_path,
                        vi.group_id,
                        &item.path,
                        item.size,
                        "empty_recycle",
                        "skipped",
                    );
                }
            }
            progress_cb(idx + 1, total, freed_bytes);
            continue;
        }

        let p = PathBuf::from(&item.path);

        if dry_run && scan.kind == "duplicates"
            && !*checked_keepers.entry(vi.group_id).or_insert_with(|| keeper_ok(vi.group_id))
        {
            skipped.push(SkippedEntry {
                path: item.path.clone(),
                reason: "保留文件已变化或缺失，已跳过".to_string(),
            });
            append_audit_log(
                audit_log_path,
                vi.group_id,
                &item.path,
                item.size,
                "dup_keeper_changed",
                "skipped",
            );
            progress_cb(idx + 1, total, freed_bytes);
            continue;
        }

        // Invariant #4: system blacklist & rule root check
        if is_blacklisted_path(&p, &item.root_paths) {
            skipped.push(SkippedEntry {
                path: item.path.clone(),
                reason: "受保护的系统路径".to_string(),
            });
            append_audit_log(audit_log_path, vi.group_id, &item.path, item.size, "blocked", "skipped");
            continue;
        }

        // Invariant #2: path must remain inside allowed roots
        if !is_within_roots(&p, &item.root_paths, item.is_reparse_point) {
            skipped.push(SkippedEntry {
                path: item.path.clone(),
                reason: "路径越界，已拒绝".to_string(),
            });
            append_audit_log(audit_log_path, vi.group_id, &item.path, item.size, "out_of_root", "skipped");
            continue;
        }

        // Invariant #3: re-stat before delete
        if let Err(reason) = verify_unchanged(&p, item.size, item.mtime_ms, item.is_reparse_point) {
            skipped.push(SkippedEntry {
                path: item.path.clone(),
                reason: reason.to_string(),
            });
            append_audit_log(audit_log_path, vi.group_id, &item.path, item.size, "verify", reason);
            continue;
        }

        if dry_run && scan.kind == "duplicates" && !matches_duplicate(item, cancel) {
            skipped.push(SkippedEntry {
                path: item.path.clone(),
                reason: "待清理文件内容已变化，已跳过".to_string(),
            });
            append_audit_log(audit_log_path, vi.group_id, &item.path, item.size, "verify", "changed");
            continue;
        }
        if dry_run {
            freed_bytes += item.size;
            deleted_count += 1;
            append_audit_log(audit_log_path, vi.group_id, &item.path, item.size, "dry_run", "ok");
            progress_cb(idx + 1, total, freed_bytes);
            continue;
        }

        match vi.mode {
            DeleteMode::Permanent => {
                let rm_res = if item.is_reparse_point && item.is_dir {
                    std::fs::remove_dir(&p)
                } else {
                    std::fs::remove_file(&p)
                };
                match rm_res {
                    Ok(()) => {
                        freed_bytes += item.size;
                        deleted_count += 1;
                        if let Some(parent) = p.parent() {
                            empty_dir_candidates.insert(parent.to_path_buf());
                        }
                        all_roots.extend(item.root_paths.iter().cloned());
                        append_audit_log(
                            audit_log_path,
                            vi.group_id,
                            &item.path,
                            item.size,
                            "permanent",
                            "ok",
                        );
                    }
                    Err(e) => {
                        let reason = if e.kind() == std::io::ErrorKind::PermissionDenied {
                            "权限不足或文件被占用"
                        } else {
                            "文件被占用"
                        };
                        skipped.push(SkippedEntry {
                            path: item.path.clone(),
                            reason: reason.to_string(),
                        });
                        append_audit_log(
                            audit_log_path,
                            vi.group_id,
                            &item.path,
                            item.size,
                            "permanent",
                            reason,
                        );
                    }
                }
                if (idx + 1).is_multiple_of(50) || idx + 1 == total {
                    progress_cb(idx + 1, total, freed_bytes);
                }
            }
            DeleteMode::Recycle => {
                recycle_queue.push((idx, p, vi.group_id, item.size));
            }
            DeleteMode::EmptyRecycle => {}
        }
    }

    if !dry_run && !empty_dir_candidates.is_empty() {
        remove_empty_parents(empty_dir_candidates, &all_roots);
    }

    if !dry_run && !recycle_queue.is_empty() {
        for chunk in recycle_queue.chunks(500) {
            if cancel.is_cancelled() {
                break;
            }
            // A previous shell batch may have taken a long time. Recheck before handing
            // these paths to IFileOperation, which can also recycle entire directories.
            let mut verified = Vec::new();
            for entry @ (idx, p, gid, sz) in chunk {
                let item = selected_items[*idx].item;
                if !is_within_roots(p, &item.root_paths, false)
                    || verify_unchanged(p, item.size, item.mtime_ms, false).is_err()
                    || (scan.kind == "duplicates" && !matches_duplicate(item, cancel))
                {
                    skipped.push(SkippedEntry {
                        path: item.path.clone(),
                        reason: "待清理文件已变化，已跳过".to_string(),
                    });
                    append_audit_log(audit_log_path, gid, &item.path, *sz, "verify", "changed");
                    continue;
                }
                verified.push(entry);
            }
            // Revalidate a keeper once per group per batch, after hashing the selected files.
            if scan.kind == "duplicates" {
                checked_keepers.clear();
                verified.retain(|(_, p, gid, size)| {
                    if *checked_keepers.entry(*gid).or_insert_with(|| keeper_ok(gid)) {
                        return true;
                    }
                    let path = p.to_string_lossy().into_owned();
                    append_audit_log(audit_log_path, gid, &path, *size, "dup_keeper_changed", "skipped");
                    skipped.push(SkippedEntry { path, reason: "保留文件已变化或缺失，已跳过".to_string() });
                    false
                });
            }
            if verified.is_empty() || cancel.is_cancelled() {
                continue;
            }
            let paths = verified.iter().map(|(_, p, _, _)| p.clone()).collect();
            let res_list = recycle_batch_sta(paths);
            for ((_, p, gid, sz), res) in verified.into_iter().zip(res_list) {
                let p_str = p.to_string_lossy().to_string();
                match res {
                    Ok(()) => {
                        freed_bytes += *sz;
                        deleted_count += 1;
                        append_audit_log(audit_log_path, gid, &p_str, *sz, "recycle", "ok");
                    }
                    Err(reason) => {
                        skipped.push(SkippedEntry {
                            path: p_str.clone(),
                            reason: reason.clone(),
                        });
                        append_audit_log(audit_log_path, gid, &p_str, *sz, "recycle", &reason);
                    }
                }
            }
            progress_cb(total, total, freed_bytes);
        }
    }

    Ok(DeleteJobResult {
        ok: true,
        job_id: job_id.to_string(),
        dry_run,
        freed_bytes,
        deleted_count,
        skipped_count: skipped.len(),
        skipped,
    })
}
