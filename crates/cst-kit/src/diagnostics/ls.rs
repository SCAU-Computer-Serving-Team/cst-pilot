use super::scan::{ScanSnapshot, SensitivePathFilter, format_bytes, hardlink_rank_key};
use super::storage_tools::is_cold_mft_worthy_dir;
use super::volume_index::{VolumeIdentity, VolumeIndex, display_path, drive_key, is_volume_root};
use super::walk::{
    DirectChild, DirectChildKind, DirectFileSeed, WalkBudget, WalkLimits, linked,
    list_direct_children, measure_ls_subdirs_with_filter, should_dedup_hardlinks,
};
use super::win_native::{Control, rounded};
use crate::storage::cache::StorageSnapshotCache;
use crate::storage::ls::{LsChildQuery, lookup_ls_children};
use crate::storage::mft_snapshot::VolumeSnapshot;
use crate::storage::volume::{query_dir_file_id, query_volume_identity};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LsInput {
    pub path: String,
    #[schemars(range(min = 1, max = 50))]
    pub top: Option<usize>,
}

struct Item {
    name: String,
    kind: &'static str,
    bytes: Option<u64>,
}

pub fn run(
    index: &VolumeIndex,
    target: &Path,
    top: usize,
    control: &Control,
    limits: WalkLimits,
) -> Result<Value, String> {
    run_with_filter(
        index,
        target,
        top,
        control,
        limits,
        &SensitivePathFilter::default(),
    )
}

pub fn run_with_filter(
    index: &VolumeIndex,
    target: &Path,
    top: usize,
    control: &Control,
    limits: WalkLimits,
    filter: &SensitivePathFilter,
) -> Result<Value, String> {
    let meta =
        fs::symlink_metadata(target).map_err(|err| super::walk::map_dir_metadata_err(&err))?;
    if linked(&meta) || !meta.is_dir() {
        return Err("目标必须是目录且不能是链接或重解析点。".into());
    }
    let mut budget = WalkBudget::new(limits);

    let mut mft_degraded_from: Option<String> = None;
    let mut unified_snapshot: Option<Arc<VolumeSnapshot>> = None;
    let mut legacy_snapshot: Option<Arc<ScanSnapshot>> = None;

    let unified_eligible_drive = if index.uses_unified_mft()
        && cst_os::is_elevated().unwrap_or(false)
        && index
            .filesystem(target)
            .is_some_and(|fs| fs.eq_ignore_ascii_case("NTFS"))
    {
        drive_key(target)
    } else {
        None
    };

    // Enumerate direct children FIRST so subsequent snapshot lookup / freshness check is
    // strictly >= the live directory listing.
    let page = list_direct_children(target, &mut budget, control)?;

    if let Some(drive) = unified_eligible_drive.as_deref() {
        let cache = StorageSnapshotCache::global();
        let deadline = Instant::now() + Duration::from_secs(90).min(control.remaining());
        match cache.get_hot_for_storage(drive, &control.cancel, deadline) {
            Ok(Some(hot)) => unified_snapshot = Some(hot),
            Ok(None) if is_cold_mft_worthy_dir(target) => {
                match cache.get_or_build_for_storage(drive, filter, &control.cancel, deadline) {
                    Ok(built) => unified_snapshot = Some(built),
                    Err(reason) => {
                        control.check()?;
                        mft_degraded_from = Some(reason.to_degraded_from());
                    }
                }
            }
            Ok(None) => {}
            Err(reason) => {
                control.check()?;
                mft_degraded_from = Some(reason.to_degraded_from());
            }
        }
    } else if index.allows_mft() {
        // Offline injected-mock `VolumeIndex` path.
        legacy_snapshot = if let Some(cached) = index.cached(target) {
            Some(cached)
        } else if is_volume_root(target) {
            let scan_control = Control::new(
                control.cancel.child_token(),
                Duration::from_secs(180).min(control.remaining()),
            );
            match index.scan(target, false, &scan_control) {
                Ok(snap) => snap,
                Err(err) => {
                    control.check()?;
                    mft_degraded_from = Some(format!("native-mft: {err}"));
                    None
                }
            }
        } else {
            None
        };
    }

    measure(
        index,
        target,
        top,
        control,
        &mut budget,
        legacy_snapshot.as_deref(),
        unified_snapshot.as_deref(),
        mft_degraded_from,
        page.entries,
        page.truncated,
        filter,
    )
}

#[allow(clippy::too_many_arguments)]
fn measure(
    index: &VolumeIndex,
    target: &Path,
    top: usize,
    control: &Control,
    budget: &mut WalkBudget,
    legacy_snapshot: Option<&ScanSnapshot>,
    unified_snapshot: Option<&VolumeSnapshot>,
    mft_degraded_from: Option<String>,
    entries: impl IntoIterator<Item = Result<DirectChild, ()>>,
    children_truncated: bool,
    filter: &SensitivePathFilter,
) -> Result<Value, String> {
    let mut direct_children: Vec<DirectChild> = Vec::new();
    for entry in entries {
        let Ok(child) = entry else {
            budget.incomplete = true;
            continue;
        };
        direct_children.push(child);
    }

    // Deduplicate same-directory NTFS hardlinks deterministically so direct-file totals and
    // `direct_file_seeds` never double-count.
    let dedup_direct = should_dedup_hardlinks(target);
    let mut attributed_file_bytes: Vec<Option<u64>> =
        direct_children.iter().map(|c| c.bytes).collect();
    if dedup_direct {
        let mut winners: HashMap<u64, usize> = HashMap::new();
        for (idx, child) in direct_children.iter().enumerate() {
            if child.kind != DirectChildKind::File {
                continue;
            }
            let Some(file_id) = child.file_id.filter(|&id| id != 0) else {
                continue;
            };
            if child.bytes.is_none() {
                continue;
            }
            match winners.entry(file_id) {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(idx);
                }
                std::collections::hash_map::Entry::Occupied(mut occ) => {
                    let prev_idx = *occ.get();
                    if hardlink_rank_key("", &child.name)
                        < hardlink_rank_key("", &direct_children[prev_idx].name)
                    {
                        attributed_file_bytes[prev_idx] = Some(0);
                        *occ.get_mut() = idx;
                    } else {
                        attributed_file_bytes[idx] = Some(0);
                    }
                }
            }
        }
    }

    let target_file_id = if unified_snapshot.is_some() {
        query_dir_file_id(target)
    } else {
        None
    };
    let direct_file_ids: HashSet<u64> = if dedup_direct {
        direct_children
            .iter()
            .filter(|c| c.kind == DirectChildKind::File)
            .filter_map(|c| c.file_id.filter(|&id| id != 0))
            .collect()
    } else {
        HashSet::new()
    };
    let ls_queries: Vec<LsChildQuery<'_>> = direct_children
        .iter()
        .map(|c| LsChildQuery {
            path: c.path.as_path(),
            file_id: c.file_id,
            is_dir: c.kind == DirectChildKind::Dir,
            is_unknown: c.kind == DirectChildKind::Unknown,
        })
        .collect();

    let mut all_dirs_cached = false;
    let mut unified_identity: Option<VolumeIdentity> = None;
    let mut cached_unified_entries: Vec<Option<(&'static str, u64)>> =
        vec![None; direct_children.len()];
    let mut cached_dir_sizes: Vec<Option<u64>> = vec![None; direct_children.len()];

    if let Some(snap) = unified_snapshot {
        if let Some((identity, resolved, index_incomplete)) =
            lookup_ls_children(snap, target_file_id, target, &direct_file_ids, &ls_queries)
        {
            all_dirs_cached = true;
            unified_identity = Some(identity);
            cached_unified_entries = resolved;
            if index_incomplete {
                budget.incomplete = true;
            }
        }
    } else if let Some(snap) = legacy_snapshot {
        all_dirs_cached = true;
        for (idx, child) in direct_children.iter().enumerate() {
            if child.kind == DirectChildKind::Dir {
                if let Some(bytes) = snap.lookup_dir(child.file_id, &child.path) {
                    cached_dir_sizes[idx] = Some(bytes);
                } else {
                    all_dirs_cached = false;
                }
            }
        }
    }

    let mut used_cache = false;
    let mut walked = false;
    let mut walked_dir_sizes: Vec<Option<u64>> = vec![None; direct_children.len()];

    if !all_dirs_cached {
        let mut direct_file_seeds = Vec::new();
        let mut subdir_indices = Vec::new();
        let mut subdir_paths: Vec<PathBuf> = Vec::new();
        for (idx, child) in direct_children.iter().enumerate() {
            match child.kind {
                DirectChildKind::File => {
                    if let Some(bytes) = attributed_file_bytes[idx] {
                        direct_file_seeds.push(DirectFileSeed {
                            file_id: child.file_id.unwrap_or(0),
                            bytes,
                            name: child.name.clone(),
                        });
                    }
                }
                DirectChildKind::Dir => {
                    subdir_indices.push(idx);
                    subdir_paths.push(child.path.clone());
                }
                DirectChildKind::ReparseOrCloud | DirectChildKind::Unknown => {}
            }
        }
        if !subdir_paths.is_empty() {
            let measured = measure_ls_subdirs_with_filter(
                target,
                &direct_file_seeds,
                &subdir_paths,
                budget,
                control,
                filter,
            )?;
            walked = true;
            for (slot, idx) in subdir_indices.into_iter().enumerate() {
                walked_dir_sizes[idx] = measured.get(slot).copied().flatten();
                if walked_dir_sizes[idx].is_none() {
                    budget.incomplete = true;
                }
            }
        }
    }

    let mut items = Vec::with_capacity(direct_children.len());
    let mut total = 0u64;
    let mut hidden_sensitive = false;
    for (idx, child) in direct_children.into_iter().enumerate() {
        let (kind, bytes) = match child.kind {
            DirectChildKind::ReparseOrCloud => {
                budget.incomplete = true;
                ("unknown", None)
            }
            DirectChildKind::Dir => {
                if all_dirs_cached {
                    used_cache = true;
                    if unified_identity.is_some() {
                        let bytes = cached_unified_entries[idx].map(|(_, b)| b);
                        if bytes.is_none() {
                            budget.incomplete = true;
                        }
                        ("dir", bytes)
                    } else {
                        ("dir", cached_dir_sizes[idx])
                    }
                } else {
                    ("dir", walked_dir_sizes[idx])
                }
            }
            DirectChildKind::File => ("file", attributed_file_bytes[idx]),
            DirectChildKind::Unknown => {
                if all_dirs_cached
                    && unified_identity.is_some()
                    && let Some((kind, size)) = cached_unified_entries[idx]
                {
                    used_cache = true;
                    (kind, Some(size))
                } else if all_dirs_cached && let Some(snap) = legacy_snapshot {
                    let cached_dir = snap.lookup_dir(child.file_id, &child.path);
                    let cached_file = snap.lookup_file(&child.path);
                    match (cached_dir, cached_file) {
                        (Some(size), _) => {
                            used_cache = true;
                            ("dir", Some(size))
                        }
                        (_, Some(size)) => {
                            used_cache = true;
                            ("file", Some(size))
                        }
                        _ => {
                            budget.incomplete = true;
                            ("unknown", None)
                        }
                    }
                } else {
                    budget.incomplete = true;
                    ("unknown", None)
                }
            }
        };
        if let Some(size) = bytes {
            total = total.saturating_add(size);
        }
        if filter.is_sensitive_entry_path(target, &child.name) {
            hidden_sensitive = true;
            continue;
        }
        items.push(Item {
            name: child.name,
            kind,
            bytes,
        });
    }

    if used_cache {
        if let Some(expected) = unified_identity.as_ref() {
            let current = drive_key(target).and_then(|d| query_volume_identity(&d).ok());
            if current.as_ref() != Some(expected) {
                return Err("目录读取期间卷身份变化，请重试。".into());
            }
        } else if legacy_snapshot.is_some_and(|snapshot| !index.is_current(snapshot, target)) {
            return Err("目录读取期间卷身份变化，请重试。".into());
        }
    }
    items.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    let mut result = json!({
        "path": display_path(target),
        "totalChildren": items.len(),
        "totalSize": format_bytes(total),
        "method": if used_cache && !walked { "native-index" } else { "walk" },
        "entries": items
            .iter()
            .take(top)
            .map(|i| json!({
                "name": i.name,
                "type": i.kind,
                "bytes": i.bytes,
                "size": i.bytes.map(format_bytes),
                "pct": if budget.incomplete || total == 0 {
                    None
                } else {
                    i.bytes.map(|v| rounded(v as f64 / total as f64 * 100.0, 1))
                }
            }))
            .collect::<Vec<_>>()
    });
    if items.len() > top {
        let omitted = &items[top..];
        result["omitted"] = json!({
            "count": omitted.len(),
            "unknownCount": omitted.iter().filter(|i| i.bytes.is_none()).count(),
            "size": format_bytes(
                omitted
                    .iter()
                    .filter_map(|i| i.bytes)
                    .fold(0u64, u64::saturating_add)
            ),
            "note": "已按已知大小截断，未知大小不参与排序"
        });
    }
    let reason = if budget.exhausted {
        "超时、上限、链接或访问限制"
    } else {
        "链接、云占位或访问限制"
    };
    let notice = match (budget.incomplete, hidden_sensitive) {
        (true, true) => Some(format!(
            "部分子项因{reason}未统计完整，大小为下界，全部占比未计算。已隐去工具包敏感路径名，其已知大小仍计入 totalSize。"
        )),
        (true, false) => Some(format!(
            "部分子项因{reason}未统计完整，大小为下界，全部占比未计算。"
        )),
        (false, true) => Some("已隐去工具包敏感路径名，其体积仍计入 totalSize。".into()),
        (false, false) => None,
    };
    if let Some(text) = notice {
        result["notice"] = json!(text);
    }
    if let Some(from) = mft_degraded_from {
        result["degradedFrom"] = json!(from);
        result["degraded"] = json!(true);
    } else if budget.incomplete {
        result["degraded"] = json!(true);
    }
    if children_truncated {
        result["childrenTruncated"] = json!(true);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ls_keeps_readable_siblings_after_directory_entry_error() {
        let dir = std::env::temp_dir().join(format!("cst-ls-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("readable"), b"test").unwrap();
        let control = Control::new(Default::default(), std::time::Duration::from_secs(3));
        let mut budget = WalkBudget::new(WalkLimits::default());
        let page = list_direct_children(&dir, &mut budget, &control).unwrap();
        let entries = std::iter::once(Err(())).chain(page.entries);
        let index = VolumeIndex::new(std::sync::Arc::new(
            super::super::volume::NativeScanSource::new(),
        ));
        let filter = SensitivePathFilter::default();
        let result = measure(
            &index,
            &dir,
            10,
            &control,
            &mut budget,
            None,
            None,
            None,
            entries,
            page.truncated,
            &filter,
        );
        fs::remove_dir_all(&dir).unwrap();
        let result = result.unwrap();
        assert_eq!(result["totalChildren"], 1);
        assert_eq!(result["entries"][0]["bytes"], 4);
        assert!(result["entries"][0]["pct"].is_null());
        assert!(result["notice"].is_string());
    }

    #[test]
    fn ls_returns_zero_children_on_empty_dir_and_distinguishes_not_found() {
        let dir = std::env::temp_dir().join(format!("cst-ls-empty-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let control = Control::new(Default::default(), std::time::Duration::from_secs(3));
        let index = VolumeIndex::new(std::sync::Arc::new(
            super::super::volume::NativeScanSource::new(),
        ));
        let result = run(&index, &dir, 20, &control, WalkLimits::default()).unwrap();
        fs::remove_dir_all(&dir).unwrap();

        assert_eq!(result["totalChildren"], 0);
        assert_eq!(result["entries"], json!([]));
        assert_eq!(result["totalSize"], "0 B");
        assert!(result.get("degraded").is_none());

        let missing = std::env::temp_dir().join(format!("cst-ls-missing-{}", uuid::Uuid::new_v4()));
        let err = run(&index, &missing, 20, &control, WalkLimits::default()).unwrap_err();
        assert_eq!(err, "目标目录不存在。");
    }
}
