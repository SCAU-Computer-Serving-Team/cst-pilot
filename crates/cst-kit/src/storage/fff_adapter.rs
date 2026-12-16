//! Thin lock-free `fffind` query adapter over immutable `FullFileSnapshot` + read-only USN overlay.

use super::cache::AcquiredSnapshot;
use super::freshness::UsnOverlayCandidate;
use super::mft_snapshot::{
    DIR_FLAG_IN_GIT, DIR_FLAG_LOSSY_NAME, DIR_FLAG_REACHABLE, DIR_FLAG_REPARSE,
    FILE_FLAG_CLOUD_HYDRATED, FILE_FLAG_CLOUD_RECALL, FILE_FLAG_LOSSY_NAME, FILE_FLAG_REPARSE,
    FullFileSnapshot, LINK_FLAG_DROPPED_ALIAS, LINK_FLAG_LOSSY_NAME,
};
use crate::tools::fff::walk_engine::WalkQuerySpec;
use crate::tools::fff::{
    FffindKind, FindCandidate, cmp_find_candidate, ext_matches, format_local_rfc3339,
    normalize_path, path_within_modified_window, size_within_bounds,
};
use crate::tools::path_guard::{PathGuardSession, SearchGuardError, VerifiedSearchEntry};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MftQueryErr {
    Cancelled,
    DirOnlyFallback,
}

/// Queries an immutable `FullFileSnapshot` plus any read-only USN overlay candidates for `fffind`.
/// Every Top-K candidate is live-verified via `PathGuardSession::verify_search_entry` (and ancestor
/// list-permission checks on Windows) before occupying a result slot.
pub(crate) fn query_fffind(
    acquired: &AcquiredSnapshot,
    session: &PathGuardSession,
    verified_root: &VerifiedSearchEntry,
    subtree_rel: Option<&str>,
    spec: &WalkQuerySpec,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<(Vec<FindCandidate>, bool, usize, bool), MftQueryErr> {
    let Some(full) = acquired.snapshot.as_full() else {
        return Err(MftQueryErr::DirOnlyFallback);
    };
    query_full_snapshot_with_overlay(
        &acquired.snapshot.drive_upper,
        acquired.snapshot.identity.serial,
        full,
        &acquired.overlay,
        session,
        verified_root,
        subtree_rel,
        spec,
        deadline,
        cancel,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn query_full_snapshot_with_overlay(
    drive_upper: &str,
    volume_serial: u32,
    full: &FullFileSnapshot,
    overlay: &[UsnOverlayCandidate],
    session: &PathGuardSession,
    verified_root: &VerifiedSearchEntry,
    subtree_rel: Option<&str>,
    spec: &WalkQuerySpec,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<(Vec<FindCandidate>, bool, usize, bool), MftQueryErr> {
    let mut local: Vec<FindCandidate> = Vec::with_capacity(spec.limit.saturating_add(2).min(256));
    let mut truncated_by_limit = false;
    let mut skipped = 0usize;
    let mut timed_out = false;
    let mut scratch = String::with_capacity(256);
    let mut dir_list_cache: HashMap<u32, bool> = HashMap::new();

    let subtree_prefix_lower = subtree_rel
        .filter(|s| !s.is_empty())
        .map(|s| format!("{}/", s.trim_matches('/').to_ascii_lowercase()));
    let subtree_depth_base: u16 = subtree_rel
        .filter(|s| !s.is_empty())
        .map(|s| s.split('/').count() as u16)
        .unwrap_or(0);

    let cap = spec.limit.saturating_add(1);
    let sort_by = spec.sort_by;
    let d_len = full.dirs.len();

    // When searching a specific subdirectory, precompute the reachable-in-subtree directory mask
    // once so the file scan skips out-of-scope subtrees in O(1) per entry. If the target directory
    // did not exist when the snapshot was built (newly created afterward), skip the snapshot scan
    // altogether and evaluate only the read-only USN overlay.
    let (skip_snapshot_scan, dir_in_subtree): (bool, Option<Vec<bool>>) =
        if let Some(sub_rel) = subtree_rel.filter(|s| !s.is_empty()) {
            let rel_bs = sub_rel.trim_matches('/').replace('/', "\\");
            if let Some(sub_did) = full.locate_dir(None, &rel_bs) {
                let mut mask = vec![false; d_len];
                for (did, slot) in mask.iter_mut().enumerate().take(d_len) {
                    let d = full.dirs[did];
                    if (d.flags & DIR_FLAG_REACHABLE) != 0
                        && d.depth >= subtree_depth_base
                        && full.is_descendant_or_self(did as u32, sub_did)
                    {
                        *slot = true;
                    }
                }
                (false, Some(mask))
            } else {
                (true, None)
            }
        } else {
            (false, None)
        };

    let allow_dirs = !matches!(spec.kind, FffindKind::File)
        && spec.exts.is_empty()
        && spec.size_bounds.is_none();
    let allow_files = !matches!(spec.kind, FffindKind::Dir);

    // Helper closure to verify and insert a matched candidate into the Top-K sorted buffer.
    #[allow(clippy::too_many_arguments)]
    let try_commit_candidate = |is_dir: bool,
                                parent_did_opt: Option<usize>,
                                expected_file_ref: Option<u64>,
                                full_rel: &str,
                                score: i32,
                                est_size: Option<u64>,
                                est_mtime: Option<i64>,
                                defer_cutoff: bool,
                                local: &mut Vec<FindCandidate>,
                                truncated_by_limit: &mut bool,
                                skipped: &mut usize,
                                timed_out: &mut bool,
                                dir_list_cache: &mut HashMap<u32, bool>|
     -> Result<(), MftQueryErr> {
        let abs_display = format!("{drive_upper}/{full_rel}");
        let probe = FindCandidate {
            score,
            path: abs_display,
            is_dir,
            size_bytes: est_size,
            modified_secs: est_mtime,
            modified_iso: None,
        };
        if local.len() >= cap
            && !defer_cutoff
            && local
                .last()
                .is_some_and(|worst| !cmp_find_candidate(&probe, worst, sort_by).is_lt())
        {
            return Ok(());
        }

        #[cfg(windows)]
        if let Some(parent_did) = parent_did_opt
            && !verify_ancestor_list_permissions(
                drive_upper,
                full,
                session,
                verified_root,
                parent_did,
                subtree_depth_base,
                dir_list_cache,
            )
        {
            return Ok(());
        }
        #[cfg(not(windows))]
        let _ = (parent_did_opt, dir_list_cache);

        let native_path = PathBuf::from(format!("{drive_upper}\\{}", full_rel.replace('/', "\\")));
        let verified = match session.verify_search_entry(
            &native_path,
            verified_root,
            Some(volume_serial),
            expected_file_ref,
            is_dir,
        ) {
            Ok(v) => v,
            Err(
                SearchGuardError::PolicyDenied
                | SearchGuardError::ReparsePoint
                | SearchGuardError::CloudPlaceholder,
            ) => {
                if cancel.is_cancelled() {
                    return Err(MftQueryErr::Cancelled);
                }
                if Instant::now() >= deadline {
                    *timed_out = true;
                }
                return Ok(());
            }
            Err(SearchGuardError::IoOrAccess) => {
                *skipped += 1;
                if cancel.is_cancelled() {
                    return Err(MftQueryErr::Cancelled);
                }
                if Instant::now() >= deadline {
                    *timed_out = true;
                }
                return Ok(());
            }
        };
        if cancel.is_cancelled() {
            return Err(MftQueryErr::Cancelled);
        }
        if Instant::now() >= deadline {
            *timed_out = true;
            return Ok(());
        }
        if verified.is_dir != is_dir {
            return Ok(());
        }
        if !path_within_modified_window(verified.modified_secs, spec.modified_window) {
            return Ok(());
        }
        if !verified.is_dir && !size_within_bounds(verified.size_bytes, spec.size_bounds) {
            return Ok(());
        }

        let norm_path = normalize_path(verified.path().as_ref());
        // Avoid duplicates between snapshot entries and overlay entries.
        if local
            .iter()
            .any(|c| c.path.eq_ignore_ascii_case(&norm_path))
        {
            return Ok(());
        }

        let candidate = FindCandidate {
            score,
            path: norm_path,
            is_dir: verified.is_dir,
            size_bytes: verified.size_bytes,
            modified_secs: verified.modified_secs,
            modified_iso: verified.modified_secs.and_then(format_local_rfc3339),
        };
        if local.len() < cap {
            let pos = local
                .binary_search_by(|existing| cmp_find_candidate(existing, &candidate, sort_by))
                .unwrap_or_else(|i| i);
            local.insert(pos, candidate);
            if local.len() == cap {
                *truncated_by_limit = true;
            }
        } else if let Some(worst) = local.last()
            && cmp_find_candidate(&candidate, worst, sort_by).is_lt()
        {
            local.pop();
            let pos = local
                .binary_search_by(|existing| cmp_find_candidate(existing, &candidate, sort_by))
                .unwrap_or_else(|i| i);
            local.insert(pos, candidate);
        }
        Ok(())
    };

    // 1. Directory scan (when `kind` is `dir` or `any` with no file-only filters).
    if allow_dirs && !skip_snapshot_scan {
        for (did, d) in full.dirs.iter().enumerate() {
            if did & 0x1FFF == 0 {
                if cancel.is_cancelled() {
                    return Err(MftQueryErr::Cancelled);
                }
                if Instant::now() >= deadline {
                    timed_out = true;
                    break;
                }
            }
            if let Some(ref mask) = dir_in_subtree
                && !mask[did]
            {
                continue;
            }
            if did as u32 == full.root_dir_id
                || (d.flags & DIR_FLAG_REACHABLE) == 0
                || (d.flags & DIR_FLAG_REPARSE) != 0
                || (d.flags & DIR_FLAG_IN_GIT) != 0
            {
                continue;
            }
            if d.depth <= subtree_depth_base {
                continue;
            }
            if let Some(max_d) = spec.max_depth
                && usize::from(d.depth - subtree_depth_base) > max_d
            {
                continue;
            }
            let parent_did = d.parent_dir as usize;
            if parent_did >= d_len {
                continue;
            }
            if (d.flags & DIR_FLAG_LOSSY_NAME) != 0 {
                if is_lossy_in_scope(full, parent_did, subtree_prefix_lower.as_deref(), spec) {
                    skipped += 1;
                }
                continue;
            }
            let name = full.slice_name(d.name_off, d.name_len);
            if name.is_empty() || name.eq_ignore_ascii_case(".git") {
                continue;
            }
            let mtime_secs = full.dir_mtimes.get(did).copied().unwrap_or(0);
            let mtime_opt = (mtime_secs != 0).then_some(i64::from(mtime_secs));
            if !path_within_modified_window(mtime_opt, spec.modified_window) {
                continue;
            }
            if spec.query.fast_reject_filename(name) {
                continue;
            }
            let Some(full_rel) = full.dir_rel_path(did, '/') else {
                continue;
            };
            let Some(rel_for_root) =
                strip_subtree_prefix(&full_rel, subtree_prefix_lower.as_deref())
            else {
                continue;
            };
            if is_excluded(rel_for_root, name, &spec.excludes) {
                continue;
            }
            let Some(score) = spec.query.score_entry(rel_for_root, name, &mut scratch) else {
                continue;
            };
            try_commit_candidate(
                true,
                Some(parent_did),
                Some(d.file_ref),
                &full_rel,
                score,
                None,
                mtime_opt,
                false,
                &mut local,
                &mut truncated_by_limit,
                &mut skipped,
                &mut timed_out,
                &mut dir_list_cache,
            )?;
            if timed_out {
                break;
            }
        }
    }

    // 2. Sequential linear scan over `full.files` (97% single-link files) and `full.extra_links`.
    if allow_files && !skip_snapshot_scan && !timed_out {
        for (fi, f) in full.files.iter().enumerate() {
            if fi & 0x1FFF == 0 {
                if cancel.is_cancelled() {
                    return Err(MftQueryErr::Cancelled);
                }
                if Instant::now() >= deadline {
                    timed_out = true;
                    break;
                }
            }
            let parent_did = f.parent_dir as usize;
            if parent_did >= d_len {
                continue;
            }
            if let Some(ref mask) = dir_in_subtree
                && !mask[parent_did]
            {
                continue;
            }
            if (f.flags & FILE_FLAG_REPARSE) != 0 && (f.flags & FILE_FLAG_CLOUD_HYDRATED) == 0 {
                continue;
            }
            let parent_d = full.dirs[parent_did];
            if (parent_d.flags & DIR_FLAG_REACHABLE) == 0 || (parent_d.flags & DIR_FLAG_IN_GIT) != 0
            {
                continue;
            }
            let entry_depth = parent_d.depth.saturating_add(1);
            if entry_depth <= subtree_depth_base {
                continue;
            }
            if let Some(max_d) = spec.max_depth
                && usize::from(entry_depth - subtree_depth_base) > max_d
            {
                continue;
            }
            if (f.flags & FILE_FLAG_LOSSY_NAME) != 0 {
                if is_lossy_in_scope(full, parent_did, subtree_prefix_lower.as_deref(), spec) {
                    skipped += 1;
                }
                continue;
            }
            let name = full.slice_name(f.name_off, f.name_len);
            if name.is_empty() {
                continue;
            }
            if !spec.exts.is_empty() && !ext_matches(name, &spec.exts) {
                continue;
            }
            let is_cloud = (f.flags & (FILE_FLAG_CLOUD_HYDRATED | FILE_FLAG_CLOUD_RECALL)) != 0;
            let mtime_opt = (f.mtime_secs != 0).then_some(i64::from(f.mtime_secs));
            if !path_within_modified_window(mtime_opt, spec.modified_window) {
                continue;
            }
            if !is_cloud && !size_within_bounds(Some(f.size_bytes), spec.size_bounds) {
                continue;
            }
            if spec.query.fast_reject_filename(name) {
                continue;
            }
            let Some(parent_rel) = full.dir_rel_path(parent_did, '/') else {
                continue;
            };
            let full_rel = if parent_rel.is_empty() {
                name.to_owned()
            } else {
                format!("{parent_rel}/{name}")
            };
            let Some(rel_for_root) =
                strip_subtree_prefix(&full_rel, subtree_prefix_lower.as_deref())
            else {
                continue;
            };
            if is_excluded(rel_for_root, name, &spec.excludes) {
                continue;
            }
            let Some(score) = spec.query.score_entry(rel_for_root, name, &mut scratch) else {
                continue;
            };
            try_commit_candidate(
                false,
                Some(parent_did),
                None,
                &full_rel,
                score,
                Some(f.size_bytes),
                mtime_opt,
                is_cloud,
                &mut local,
                &mut truncated_by_limit,
                &mut skipped,
                &mut timed_out,
                &mut dir_list_cache,
            )?;
            if timed_out {
                break;
            }
        }

        // Extra hardlink edges (~3%).
        if !timed_out {
            for (ei, lk) in full.extra_links.iter().enumerate() {
                if ei & 0x1FFF == 0 {
                    if cancel.is_cancelled() {
                        return Err(MftQueryErr::Cancelled);
                    }
                    if Instant::now() >= deadline {
                        timed_out = true;
                        break;
                    }
                }
                if (lk.flags & LINK_FLAG_DROPPED_ALIAS) != 0 {
                    continue;
                }
                let Some(f) = full.files.get(lk.file_idx as usize) else {
                    continue;
                };
                if (f.flags & FILE_FLAG_REPARSE) != 0 && (f.flags & FILE_FLAG_CLOUD_HYDRATED) == 0 {
                    continue;
                }
                let parent_did = lk.parent_dir as usize;
                if parent_did >= d_len {
                    continue;
                }
                if let Some(ref mask) = dir_in_subtree
                    && !mask[parent_did]
                {
                    continue;
                }
                let parent_d = full.dirs[parent_did];
                if (parent_d.flags & DIR_FLAG_REACHABLE) == 0
                    || (parent_d.flags & DIR_FLAG_IN_GIT) != 0
                {
                    continue;
                }
                let entry_depth = parent_d.depth.saturating_add(1);
                if entry_depth <= subtree_depth_base {
                    continue;
                }
                if let Some(max_d) = spec.max_depth
                    && usize::from(entry_depth - subtree_depth_base) > max_d
                {
                    continue;
                }
                if (lk.flags & LINK_FLAG_LOSSY_NAME) != 0 {
                    if is_lossy_in_scope(full, parent_did, subtree_prefix_lower.as_deref(), spec) {
                        skipped += 1;
                    }
                    continue;
                }
                let name = full.slice_name(lk.name_off, lk.name_len);
                if name.is_empty() {
                    continue;
                }
                if !spec.exts.is_empty() && !ext_matches(name, &spec.exts) {
                    continue;
                }
                let is_cloud = (f.flags & (FILE_FLAG_CLOUD_HYDRATED | FILE_FLAG_CLOUD_RECALL)) != 0;
                let mtime_opt = (f.mtime_secs != 0).then_some(i64::from(f.mtime_secs));
                if !path_within_modified_window(mtime_opt, spec.modified_window) {
                    continue;
                }
                if !is_cloud && !size_within_bounds(Some(f.size_bytes), spec.size_bounds) {
                    continue;
                }
                if spec.query.fast_reject_filename(name) {
                    continue;
                }
                let Some(parent_rel) = full.dir_rel_path(parent_did, '/') else {
                    continue;
                };
                let full_rel = if parent_rel.is_empty() {
                    name.to_owned()
                } else {
                    format!("{parent_rel}/{name}")
                };
                let Some(rel_for_root) =
                    strip_subtree_prefix(&full_rel, subtree_prefix_lower.as_deref())
                else {
                    continue;
                };
                if is_excluded(rel_for_root, name, &spec.excludes) {
                    continue;
                }
                let Some(score) = spec.query.score_entry(rel_for_root, name, &mut scratch) else {
                    continue;
                };
                try_commit_candidate(
                    false,
                    Some(parent_did),
                    None,
                    &full_rel,
                    score,
                    Some(f.size_bytes),
                    mtime_opt,
                    is_cloud,
                    &mut local,
                    &mut truncated_by_limit,
                    &mut skipped,
                    &mut timed_out,
                    &mut dir_list_cache,
                )?;
                if timed_out {
                    break;
                }
            }
        }
    }

    // 3. Read-only USN Overlay candidates (newly created / renamed files & dirs since build).
    if !overlay.is_empty() && !timed_out {
        // Index any newly created directories inside the overlay itself so files created inside
        // newly created directories resolve cleanly back to `full.ref_to_dir`.
        let mut overlay_dirs: HashMap<u64, (u64, &str)> = HashMap::new();
        for ev in overlay {
            if ev.is_dir && !ev.is_reparse && ev.name_lossless && !ev.name.is_empty() {
                overlay_dirs.insert(ev.file_ref, (ev.parent_ref, ev.name.as_str()));
            }
        }

        for ev in overlay {
            if cancel.is_cancelled() {
                return Err(MftQueryErr::Cancelled);
            }
            if Instant::now() >= deadline {
                timed_out = true;
                break;
            }
            if ev.is_dir && !allow_dirs {
                continue;
            }
            if !ev.is_dir && !allow_files {
                continue;
            }
            if ev.is_dir && ev.is_reparse {
                continue;
            }
            if !ev.name_lossless || ev.name.is_empty() {
                continue;
            }
            if ev.is_dir && ev.name.eq_ignore_ascii_case(".git") {
                continue;
            }
            if !ev.is_dir && !spec.exts.is_empty() && !ext_matches(&ev.name, &spec.exts) {
                continue;
            }
            if spec.query.fast_reject_filename(&ev.name) {
                continue;
            }

            // Resolve parent chain back to `full.ref_to_dir` through any newly created overlay dirs.
            let Some((base_did, parent_rel, parent_depth)) =
                resolve_overlay_parent(full, &overlay_dirs, ev.parent_ref)
            else {
                continue;
            };
            let entry_depth = parent_depth.saturating_add(1);
            if entry_depth <= subtree_depth_base {
                continue;
            }
            if let Some(max_d) = spec.max_depth
                && usize::from(entry_depth - subtree_depth_base) > max_d
            {
                continue;
            }
            let full_rel = if parent_rel.is_empty() {
                ev.name.clone()
            } else {
                format!("{parent_rel}/{}", ev.name)
            };
            if full_rel
                .split('/')
                .any(|seg| seg.eq_ignore_ascii_case(".git"))
            {
                continue;
            }
            let Some(rel_for_root) =
                strip_subtree_prefix(&full_rel, subtree_prefix_lower.as_deref())
            else {
                continue;
            };
            if is_excluded(rel_for_root, &ev.name, &spec.excludes) {
                continue;
            }
            let Some(score) = spec.query.score_entry(rel_for_root, &ev.name, &mut scratch) else {
                continue;
            };

            try_commit_candidate(
                ev.is_dir,
                Some(base_did),
                Some(ev.file_ref),
                &full_rel,
                score,
                None,
                None,
                true, // Overlay entries lack size/mtime in USN; always let PathGuard check live metadata.
                &mut local,
                &mut truncated_by_limit,
                &mut skipped,
                &mut timed_out,
                &mut dir_list_cache,
            )?;
            if timed_out {
                break;
            }
        }
    }

    Ok((local, truncated_by_limit, skipped, timed_out))
}

fn resolve_overlay_parent(
    full: &FullFileSnapshot,
    overlay_dirs: &HashMap<u64, (u64, &str)>,
    mut parent_ref: u64,
) -> Option<(usize, String, u16)> {
    let mut tail_parts: Vec<&str> = Vec::new();
    let mut hops = 0usize;
    loop {
        if hops > 64 {
            return None;
        }
        hops += 1;
        if let Some(&did) = full.ref_to_dir.get(&parent_ref) {
            let d = full.dirs.get(did as usize)?;
            if (d.flags & DIR_FLAG_REACHABLE) == 0 || (d.flags & DIR_FLAG_IN_GIT) != 0 {
                return None;
            }
            let mut rel = full.dir_rel_path(did as usize, '/')?;
            for part in tail_parts.iter().rev() {
                if !rel.is_empty() {
                    rel.push('/');
                }
                rel.push_str(part);
            }
            let depth = d.depth.saturating_add(tail_parts.len() as u16);
            return Some((did as usize, rel, depth));
        }
        let &(next_parent, name) = overlay_dirs.get(&parent_ref)?;
        if name.eq_ignore_ascii_case(".git") {
            return None;
        }
        tail_parts.push(name);
        if next_parent == parent_ref {
            return None;
        }
        parent_ref = next_parent;
    }
}

fn strip_subtree_prefix<'a>(
    full_rel: &'a str,
    subtree_prefix_lower: Option<&str>,
) -> Option<&'a str> {
    let Some(prefix_lower) = subtree_prefix_lower else {
        return Some(full_rel);
    };
    let full_lower = full_rel.to_ascii_lowercase();
    if !full_lower.starts_with(prefix_lower) {
        return None;
    }
    Some(&full_rel[prefix_lower.len()..])
}

fn is_excluded(rel_for_root: &str, name: &str, excludes: &globset::GlobSet) -> bool {
    if excludes.is_empty() {
        return false;
    }
    excludes.is_match(rel_for_root)
        || excludes.is_match(name)
        || ancestor_dir_excluded(rel_for_root, excludes)
}

fn is_lossy_in_scope(
    full: &FullFileSnapshot,
    parent_did: usize,
    subtree_prefix_lower: Option<&str>,
    spec: &WalkQuerySpec,
) -> bool {
    if subtree_prefix_lower.is_none() && spec.excludes.is_empty() {
        return true;
    }
    let Some(parent_rel) = full.dir_rel_path(parent_did, '/') else {
        return false;
    };
    if let Some(prefix_lower) = subtree_prefix_lower {
        let check = format!("{}/", parent_rel.to_ascii_lowercase());
        if !check.starts_with(prefix_lower) {
            return false;
        }
    }
    if !spec.excludes.is_empty() && !parent_rel.is_empty() {
        let probe = format!("{parent_rel}/_");
        if ancestor_dir_excluded(&probe, &spec.excludes) {
            return false;
        }
    }
    true
}

fn ancestor_dir_excluded(rel_path: &str, excludes: &globset::GlobSet) -> bool {
    let mut pos = 0usize;
    while let Some(slash) = rel_path[pos..].find('/') {
        let end = pos + slash;
        let prefix = &rel_path[..end];
        let name = &rel_path[pos..end];
        let with_slash = format!("{prefix}/");
        if excludes.is_match(prefix)
            || excludes.is_match(&with_slash)
            || excludes.is_match(name)
            || excludes.is_match(format!("{name}/"))
        {
            return true;
        }
        pos = end + 1;
    }
    false
}

#[cfg(windows)]
fn verify_ancestor_list_permissions(
    drive_upper: &str,
    full: &FullFileSnapshot,
    session: &PathGuardSession,
    verified_root: &VerifiedSearchEntry,
    parent_did: usize,
    subtree_depth_base: u16,
    cache: &mut HashMap<u32, bool>,
) -> bool {
    let mut chain: Vec<usize> = Vec::new();
    let mut cur = parent_did;
    while let Some(d) = full.dirs.get(cur) {
        if (d.flags & DIR_FLAG_REACHABLE) == 0 || d.depth <= subtree_depth_base {
            break;
        }
        if let Some(&ok) = cache.get(&(cur as u32)) {
            if !ok {
                for &d_id in &chain {
                    cache.insert(d_id as u32, false);
                }
                return false;
            }
            break;
        }
        chain.push(cur);
        if d.parent_dir == full.root_dir_id
            || d.parent_dir == u32::MAX
            || d.parent_dir as usize == cur
        {
            break;
        }
        cur = d.parent_dir as usize;
    }
    for &did in chain.iter().rev() {
        let Some(rel) = full.dir_rel_path(did, '/') else {
            cache.insert(did as u32, false);
            return false;
        };
        let native = PathBuf::from(format!("{drive_upper}\\{}", rel.replace('/', "\\")));
        let expected_ref = full.dirs[did].file_ref;
        let ok = session
            .verify_dir_list_identity(&native, verified_root, expected_ref)
            .is_ok();
        cache.insert(did as u32, ok);
        if !ok {
            return false;
        }
    }
    true
}
