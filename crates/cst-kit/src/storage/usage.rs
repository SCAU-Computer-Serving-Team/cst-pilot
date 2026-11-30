//! Thin lock-free `disk(usage)` query adapter over immutable `VolumeSnapshot`.

use super::mft_snapshot::{
    DIR_FLAG_PRUNED, DIR_FLAG_REACHABLE, FILE_FLAG_HAS_EXTRA_LINKS, LINK_FLAG_DROPPED_ALIAS,
    SnapshotPayload, VolumeSnapshot,
};
use super::volume::{DirAclCheck, verify_dir_acl_and_identity};
use crate::diagnostics::scan::{
    Ranked, STALE_AGE_SECS, STALE_MIN_BYTES, SensitivePathFilter, TopN, ext_key,
    format_modified_utc, gib, hardlink_rank_key, pct,
};
use crate::diagnostics::volume_index::{VolumeIdentity, display_path};
use crate::diagnostics::win_native::Control;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_EXTENSION_KEYS: usize = 65_536;

fn volume_rel_backslash(drive_upper: &str, path: &Path) -> Option<String> {
    let disp = display_path(path).replace('/', "\\");
    let trimmed = disp.trim_end_matches('\\');
    let prefix = trimmed.get(..2)?;
    if !prefix.eq_ignore_ascii_case(drive_upper) {
        return None;
    }
    let rest = trimmed.get(2..)?.trim_start_matches('\\');
    Some(rest.to_owned())
}

/// Computes `disk(usage)` JSON from an immutable `VolumeSnapshot` for either the whole volume or
/// any ordinary subdirectory. Returns `Ok(None)` when the target cannot be served from this
/// snapshot (e.g., subdirectory on a `DirSummarySnapshot` or ACL mismatch on target).
pub fn query_usage(
    snapshot: &VolumeSnapshot,
    target_file_id: Option<u64>,
    target: &Path,
    top: usize,
    filter: &SensitivePathFilter,
    control: &Control,
) -> Result<Option<(VolumeIdentity, Value)>, String> {
    control.check()?;
    let Some(target_rel) = volume_rel_backslash(&snapshot.drive_upper, target) else {
        return Ok(None);
    };
    let drive = &snapshot.drive_upper;
    let serial = snapshot.identity.serial;

    match &snapshot.payload {
        SnapshotPayload::DirSummary(summary) => {
            if !target_rel.is_empty() {
                // `DirSummarySnapshot` does not retain per-file tables for arbitrary subtrees.
                return Ok(None);
            }
            let root_dir = &summary.dirs[summary.root_dir_id as usize];
            if verify_dir_acl_and_identity(target, serial, root_dir.file_ref)
                != DirAclCheck::Allowed
            {
                return Ok(None);
            }
            let val = format_usage_json(
                target,
                summary.total_bytes,
                summary.dirs.len() + summary.file_count,
                summary.file_count,
                &summary.top_dirs,
                &summary.top_files,
                &summary.stale,
                &summary.extensions,
                summary.ext_overflow,
                top,
                &snapshot.identity.filesystem,
            );
            Ok(Some((snapshot.identity.clone(), val)))
        }
        SnapshotPayload::Full(full) => {
            let Some(target_did) = full.locate_dir(target_file_id, &target_rel) else {
                return Ok(None);
            };
            let Some(target_dir) = full.dirs.get(target_did as usize) else {
                return Ok(None);
            };
            if (target_dir.flags & DIR_FLAG_REACHABLE) == 0
                || (target_dir.flags & DIR_FLAG_PRUNED) != 0
            {
                return Ok(None);
            }
            if verify_dir_acl_and_identity(target, serial, target_dir.file_ref)
                != DirAclCheck::Allowed
            {
                return Ok(None);
            }

            let is_whole_volume = target_did == full.root_dir_id;
            let n_dirs = full.dirs.len();
            let mut in_scope = vec![false; n_dirs];
            let mut scope_dirs: Vec<u32> = Vec::new();
            for (did, slot) in in_scope.iter_mut().enumerate().take(n_dirs) {
                let d = full.dirs[did];
                if (d.flags & DIR_FLAG_REACHABLE) == 0 || (d.flags & DIR_FLAG_PRUNED) != 0 {
                    continue;
                }
                if is_whole_volume || full.is_descendant_or_self(did as u32, target_did) {
                    *slot = true;
                    scope_dirs.push(did as u32);
                }
            }

            // Build top-dirs ranking from pre-aggregated `subtree_bytes` (for whole volume, exact;
            // for subtrees, accumulate scoped file bytes below if cross-boundary hardlinks exist).
            let mut scoped_dir_bytes: Vec<u64> = if is_whole_volume {
                Vec::new()
            } else {
                vec![0u64; n_dirs]
            };

            let mut extensions: HashMap<String, (u64, u64)> = HashMap::with_capacity(512);
            let mut ext_overflow = false;
            let mut top_files_heap = TopN::new(top.max(20));
            let mut stale_heap = TopN::new(top.max(20));
            let now_u32 = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as u32;
            let stale_cutoff = now_u32.saturating_sub(STALE_AGE_SECS as u32);
            let mut file_count = 0usize;
            let mut total_bytes = 0u64;

            // Index extra links only for multi-hardlink files that touch this scope.
            let mut extra_by_file: HashMap<u32, Vec<usize>> = HashMap::new();
            for (eidx, lk) in full.extra_links.iter().enumerate() {
                if (lk.flags & LINK_FLAG_DROPPED_ALIAS) != 0 {
                    continue;
                }
                if (lk.parent_dir as usize) < n_dirs && in_scope[lk.parent_dir as usize] {
                    extra_by_file.entry(lk.file_idx).or_default().push(eidx);
                }
            }

            for fi in 0..full.files.len() {
                if fi & 0x3FFF == 0 {
                    control.check()?;
                }
                let f = full.files[fi];
                let bytes = full.file_storage_bytes(fi);

                let (win_dir, win_name_off, win_name_len) =
                    if (f.flags & FILE_FLAG_HAS_EXTRA_LINKS) == 0 {
                        let pdir = f.parent_dir as usize;
                        if pdir >= n_dirs || !in_scope[pdir] {
                            continue;
                        }
                        (f.parent_dir, f.name_off, f.name_len)
                    } else {
                        // Pick deterministic lexicographically smallest link inside this query scope.
                        let mut best: Option<(u32, u32, u16, String, String)> = None;
                        let mut consider = |pdir: u32, off: u32, len: u16| {
                            if (pdir as usize) >= n_dirs || !in_scope[pdir as usize] {
                                return;
                            }
                            let Some(rel) = full.dir_rel_path(pdir as usize, '\\') else {
                                return;
                            };
                            let name = full.slice_name(off, len);
                            let replace = match &best {
                                None => true,
                                Some((_, _, _, best_rel, best_name)) => {
                                    hardlink_rank_key(&rel, name)
                                        < hardlink_rank_key(best_rel, best_name)
                                }
                            };
                            if replace {
                                best = Some((pdir, off, len, rel, name.to_owned()));
                            }
                        };
                        if f.parent_dir != u32::MAX && f.name_len > 0 {
                            consider(f.parent_dir, f.name_off, f.name_len);
                        }
                        if let Some(list) = extra_by_file.get(&(fi as u32)) {
                            for &eidx in list {
                                let lk = full.extra_links[eidx];
                                consider(lk.parent_dir, lk.name_off, lk.name_len);
                            }
                        }
                        let Some((pdir, off, len, _, _)) = best else {
                            continue;
                        };
                        (pdir, off, len)
                    };

                file_count += 1;
                total_bytes = total_bytes.saturating_add(bytes);
                if !is_whole_volume {
                    scoped_dir_bytes[win_dir as usize] =
                        scoped_dir_bytes[win_dir as usize].saturating_add(bytes);
                }

                let name = full.slice_name(win_name_off, win_name_len);
                let ext = ext_key(name);
                if extensions.contains_key(&ext) || extensions.len() < MAX_EXTENSION_KEYS {
                    let agg = extensions.entry(ext).or_default();
                    agg.0 = agg.0.saturating_add(bytes);
                    agg.1 = agg.1.saturating_add(1);
                } else {
                    ext_overflow = true;
                }

                let want_top = top_files_heap.would_accept(bytes);
                let want_stale = bytes >= STALE_MIN_BYTES
                    && f.mtime_secs > 0
                    && f.mtime_secs <= stale_cutoff
                    && stale_heap.would_accept(bytes);
                if (want_top || want_stale)
                    && let Some(rel) = full.dir_rel_path(win_dir as usize, '\\')
                    && !filter.is_sensitive_mft_entry(drive, &rel, name)
                {
                    let full_path = if rel.is_empty() {
                        format!("{drive}\\{name}")
                    } else {
                        format!("{drive}\\{rel}\\{name}")
                    };
                    let modified = format_modified_utc(i64::from(f.mtime_secs));
                    if want_top {
                        top_files_heap.add(Ranked {
                            bytes,
                            path: full_path.clone(),
                            modified: modified.clone(),
                        });
                    }
                    if want_stale {
                        stale_heap.add(Ranked {
                            bytes,
                            path: full_path,
                            modified,
                        });
                    }
                }
            }

            if !is_whole_volume {
                scope_dirs.sort_unstable_by(|&a, &b| {
                    full.dirs[b as usize]
                        .depth
                        .cmp(&full.dirs[a as usize].depth)
                });
                for &did in &scope_dirs {
                    if did == target_did {
                        continue;
                    }
                    let parent = full.dirs[did as usize].parent_dir;
                    if (parent as usize) < n_dirs && in_scope[parent as usize] && parent != did {
                        scoped_dir_bytes[parent as usize] = scoped_dir_bytes[parent as usize]
                            .saturating_add(scoped_dir_bytes[did as usize]);
                    }
                }
            } else {
                total_bytes = full.dirs[full.root_dir_id as usize].subtree_bytes;
            }

            let mut top_dirs_heap = TopN::new(top.max(20));
            for &did in &scope_dirs {
                if did == target_did {
                    continue;
                }
                let bytes = if is_whole_volume {
                    full.dirs[did as usize].subtree_bytes
                } else {
                    scoped_dir_bytes[did as usize]
                };
                if top_dirs_heap.would_accept(bytes)
                    && let Some(rel) = full.dir_rel_path(did as usize, '\\')
                    && !rel.is_empty()
                    && !filter.is_sensitive_mft_dir(drive, &rel)
                {
                    top_dirs_heap.add(Ranked {
                        bytes,
                        path: format!("{drive}\\{rel}"),
                        modified: None,
                    });
                }
            }

            let top_dirs = top_dirs_heap.sorted();
            let top_files = top_files_heap.sorted();
            let stale = stale_heap.sorted();
            let val = format_usage_json(
                target,
                total_bytes,
                scope_dirs.len() + file_count,
                file_count,
                &top_dirs,
                &top_files,
                &stale,
                &extensions,
                ext_overflow,
                top,
                &snapshot.identity.filesystem,
            );
            Ok(Some((snapshot.identity.clone(), val)))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn format_usage_json(
    root: &Path,
    total_bytes: u64,
    rows: usize,
    file_count: usize,
    top_dirs: &[Ranked],
    top_files: &[Ranked],
    stale: &[Ranked],
    extensions: &HashMap<String, (u64, u64)>,
    ext_overflow: bool,
    top: usize,
    filesystem: &str,
) -> Value {
    let top_dirs_json = top_dirs
        .iter()
        .take(top)
        .map(|r| json!({"path": r.path, "sizeGB": gib(r.bytes), "pct": pct(r.bytes, total_bytes)}))
        .collect::<Vec<_>>();
    let top_files_json = top_files
        .iter()
        .take(top)
        .map(|r| {
            json!({
                "path": r.path,
                "sizeGB": gib(r.bytes),
                "modified": r.modified
            })
        })
        .collect::<Vec<_>>();
    let mut ext_vec: Vec<_> = extensions.iter().collect();
    ext_vec.sort_by(|a, b| b.1.0.cmp(&a.1.0).then_with(|| a.0.cmp(b.0)));
    let ext_note = if ext_overflow {
        "扩展名种类超过 65,536 上限，extAgg 可能为下界。"
    } else {
        ""
    };
    json!({
        "method": "native-mft",
        "root": display_path(root),
        "totalGB": gib(total_bytes),
        "topDirs": top_dirs_json,
        "topFiles": top_files_json,
        "extAgg": ext_vec
            .into_iter()
            .take(top.min(40))
            .map(|(ext, (bytes, files))| json!({"ext": ext, "files": files, "sizeGB": gib(*bytes)}))
            .collect::<Vec<_>>(),
        "staleFiles": stale
            .iter()
            .take(top)
            .map(|r| json!({"path": r.path, "sizeGB": gib(r.bytes), "modified": r.modified}))
            .collect::<Vec<_>>(),
        "stats": {
            "filesScanned": file_count,
        },
        "notice": format!(
            "纯 Rust 原生索引统计 {} 条记录，其中文件 {} 个。文件系统：{}。{ext_note}目录排行包含不同深度，父子目录不可相加；陈旧文件为至少 50 MiB 且一年未修改。",
            rows,
            file_count,
            filesystem
        )
    })
}
