//! Thin lock-free `ls` query adapter over immutable `VolumeSnapshot` with per-subdirectory ACL isolation.

use super::mft_snapshot::{
    DIR_FLAG_PRUNED, DIR_FLAG_REACHABLE, FlatDirNode, FullFileSnapshot, LINK_FLAG_DROPPED_ALIAS,
    MAX_DIR_PATH_DEPTH, SnapshotPayload, VolumeSnapshot,
};
use super::volume::{DirAclCheck, filter_ls_slots_by_acl, verify_dir_acl_and_identity};
use crate::diagnostics::scan::hardlink_rank_key;
use crate::diagnostics::volume_index::{VolumeIdentity, display_path};
use std::collections::{HashMap, HashSet};
use std::path::Path;

const OWNER_UNVISITED: u32 = u32::MAX;
const OWNER_TARGET_SELF: u32 = u32::MAX - 1;
const OWNER_OUTSIDE: u32 = u32::MAX - 2;

fn resolve_dir_owner(
    did: usize,
    dirs: &[FlatDirNode],
    owner: &mut [u32],
    chain: &mut Vec<usize>,
) -> u32 {
    if did >= dirs.len() {
        return OWNER_OUTSIDE;
    }
    if owner[did] != OWNER_UNVISITED {
        return owner[did];
    }
    chain.clear();
    let mut cur = did;
    let resolved = loop {
        let st = owner[cur];
        if st != OWNER_UNVISITED {
            break st;
        }
        let d = dirs[cur];
        if (d.flags & DIR_FLAG_REACHABLE) == 0
            || (d.flags & DIR_FLAG_PRUNED) != 0
            // The snapshot builder and usage ignore hardlinks whose parent path cannot be reconstructed.
            || d.depth > MAX_DIR_PATH_DEPTH
            || dirs
                .get(d.parent_dir as usize)
                .is_none_or(|parent| parent.depth >= d.depth)
        {
            break OWNER_OUTSIDE;
        }
        chain.push(cur);
        cur = d.parent_dir as usize;
    };
    for &node in chain.iter() {
        owner[node] = resolved;
    }
    resolved
}

/// Computes per-verified-subdirectory hardlink adjustments `(deductions, additions)` so `ls`
/// matches query-scoped hardlink attribution (`disk(usage)` and `walk`):
/// - Deductions: direct child files of `target` whose whole-volume hardlink winner landed inside
///   one of `verified_slots` (prevents double-counting with live direct files).
/// - Additions (subdirectory queries only): multi-hardlink files whose whole-volume winner landed
///   outside `target`, are not direct files of `target`, and have at least one link inside
///   `verified_slots` (credits once to the deterministic lexicographically smallest link in scope).
fn reconcile_ls_hardlinks(
    full: &FullFileSnapshot,
    target_did: u32,
    direct_file_ids: &HashSet<u64>,
    verified_slots: &[(usize, usize)],
) -> (HashMap<usize, u64>, HashMap<usize, u64>) {
    let mut dir_deductions: HashMap<usize, u64> = HashMap::new();
    let mut dir_additions: HashMap<usize, u64> = HashMap::new();
    if verified_slots.is_empty() || full.hardlink_winner_dir.is_empty() {
        return (dir_deductions, dir_additions);
    }

    let is_whole_volume = target_did == full.root_dir_id;
    let direct_hl_idxs: HashSet<u32> = direct_file_ids
        .iter()
        .filter_map(|fid| full.hardlink_file_refs.get(fid).copied())
        .collect();
    if is_whole_volume && direct_hl_idxs.is_empty() {
        return (dir_deductions, dir_additions);
    }

    let n_dirs = full.dirs.len();
    let mut owner = vec![OWNER_UNVISITED; n_dirs];
    if (full.root_dir_id as usize) < n_dirs {
        owner[full.root_dir_id as usize] = OWNER_OUTSIDE;
    }
    if (target_did as usize) < n_dirs {
        owner[target_did as usize] = OWNER_TARGET_SELF;
    }
    for &(_, sub_did) in verified_slots {
        if sub_did < n_dirs && sub_did < OWNER_OUTSIDE as usize {
            owner[sub_did] = sub_did as u32;
        }
    }
    let mut chain = Vec::with_capacity(32);

    // 1. Direct-file reconciliation: deduct from any verified child subdir holding the winner.
    for &file_idx in &direct_hl_idxs {
        let Some(&win_dir) = full.hardlink_winner_dir.get(&u64::from(file_idx)) else {
            continue;
        };
        let bytes = full.file_storage_bytes(file_idx as usize);
        if bytes == 0 {
            continue;
        }
        let win_owner = resolve_dir_owner(win_dir as usize, &full.dirs, &mut owner, &mut chain);
        if win_owner < OWNER_OUTSIDE {
            let total = dir_deductions.entry(win_owner as usize).or_default();
            *total = total.saturating_add(bytes);
        }
    }

    if is_whole_volume {
        return (dir_deductions, dir_additions);
    }

    // 2. Scoped cross-boundary hardlink attribution for subdirectory queries.
    let mut in_scope_extra: HashMap<u32, Vec<usize>> = HashMap::new();
    for (eidx, lk) in full.extra_links.iter().enumerate() {
        if (lk.flags & LINK_FLAG_DROPPED_ALIAS) != 0 || lk.parent_dir == u32::MAX {
            continue;
        }
        let sub_owner =
            resolve_dir_owner(lk.parent_dir as usize, &full.dirs, &mut owner, &mut chain);
        if sub_owner < OWNER_OUTSIDE {
            in_scope_extra.entry(lk.file_idx).or_default().push(eidx);
        }
    }

    let mut candidates: Vec<(u32, u32, u32, u16)> = Vec::with_capacity(4);
    for (&fi_u64, &win_dir) in &full.hardlink_winner_dir {
        let file_idx = fi_u64 as u32;
        if direct_hl_idxs.contains(&file_idx) {
            continue;
        }
        let win_owner = resolve_dir_owner(win_dir as usize, &full.dirs, &mut owner, &mut chain);
        if win_owner != OWNER_OUTSIDE {
            continue;
        }
        let Some(f) = full.files.get(file_idx as usize) else {
            continue;
        };
        let bytes = full.file_storage_bytes(file_idx as usize);
        if bytes == 0 {
            continue;
        }

        candidates.clear();
        if f.parent_dir != u32::MAX && f.name_len > 0 {
            let sub_owner =
                resolve_dir_owner(f.parent_dir as usize, &full.dirs, &mut owner, &mut chain);
            if sub_owner < OWNER_OUTSIDE {
                candidates.push((sub_owner, f.parent_dir, f.name_off, f.name_len));
            }
        }
        if let Some(list) = in_scope_extra.get(&file_idx) {
            for &eidx in list {
                let lk = full.extra_links[eidx];
                let sub_owner = owner[lk.parent_dir as usize];
                if sub_owner < OWNER_OUTSIDE {
                    candidates.push((sub_owner, lk.parent_dir, lk.name_off, lk.name_len));
                }
            }
        }
        if candidates.is_empty() {
            continue;
        }

        let first_sub = candidates[0].0;
        let winning_sub = if candidates.iter().all(|c| c.0 == first_sub) {
            first_sub
        } else {
            let mut best: Option<(u32, String, String)> = None;
            for &(sub_owner, pdir, name_off, name_len) in &candidates {
                let Some(rel) = full.dir_rel_path(pdir as usize, '\\') else {
                    continue;
                };
                let name = full.slice_name(name_off, name_len);
                let replace = match &best {
                    None => true,
                    Some((_, best_rel, best_name)) => {
                        hardlink_rank_key(&rel, name) < hardlink_rank_key(best_rel, best_name)
                    }
                };
                if replace {
                    best = Some((sub_owner, rel, name.to_owned()));
                }
            }
            match best {
                Some((sub_owner, _, _)) => sub_owner,
                None => continue,
            }
        };
        let total = dir_additions.entry(winning_sub as usize).or_default();
        *total = total.saturating_add(bytes);
    }

    (dir_deductions, dir_additions)
}

/// Direct child descriptor passed from `diagnostics::ls` for coherent batch lookup.
pub struct LsChildQuery<'a> {
    pub path: &'a Path,
    pub file_id: Option<u64>,
    pub is_dir: bool,
    pub is_unknown: bool,
}

/// Result of a coherent `ls` batch lookup: `(volume_identity, per_child_resolved, incomplete)`.
/// `incomplete` is `true` when one or more direct child subdirectories failed ACL verification
/// with `ERROR_ACCESS_DENIED` and were omitted (`None`) instead of falling back to full `walk`.
pub type LsBatchResult = (VolumeIdentity, Vec<Option<(&'static str, u64)>>, bool);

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

/// Resolves direct child directory sizes from an immutable `VolumeSnapshot` (both `Full` and
/// `DirSummary` tiers) with strict per-subdirectory ACL isolation and direct-file hardlink
/// reconciliation.
pub fn lookup_ls_children(
    snapshot: &VolumeSnapshot,
    target_file_id: Option<u64>,
    target: &Path,
    direct_file_ids: &HashSet<u64>,
    queries: &[LsChildQuery<'_>],
) -> Option<LsBatchResult> {
    let target_rel = volume_rel_backslash(&snapshot.drive_upper, target)?;
    let serial = snapshot.identity.serial;

    match &snapshot.payload {
        SnapshotPayload::Full(full) => {
            let target_did = full.locate_dir(target_file_id, &target_rel)?;
            let target_dir = full.dirs.get(target_did as usize)?;
            if (target_dir.flags & DIR_FLAG_REACHABLE) == 0
                || (target_dir.flags & DIR_FLAG_PRUNED) != 0
            {
                return None;
            }
            let target_acl = verify_dir_acl_and_identity(target, serial, target_dir.file_ref);
            if target_acl != DirAclCheck::Allowed {
                return None;
            }

            let mut results: Vec<Option<(&'static str, u64)>> = vec![None; queries.len()];
            let mut slot_dids: Vec<(usize, usize)> = Vec::new();
            let mut unknown_incomplete = false;

            for (slot, q) in queries.iter().enumerate() {
                if !q.is_dir && !q.is_unknown {
                    continue;
                }
                let Some(child_rel) = volume_rel_backslash(&snapshot.drive_upper, q.path) else {
                    if q.is_dir {
                        return None;
                    }
                    unknown_incomplete = true;
                    continue;
                };
                if q.is_dir {
                    let did = full.locate_dir(q.file_id, &child_rel)?;
                    let d = full.dirs.get(did as usize)?;
                    if (d.flags & DIR_FLAG_REACHABLE) == 0 || (d.flags & DIR_FLAG_PRUNED) != 0 {
                        return None;
                    }
                    slot_dids.push((slot, did as usize));
                } else {
                    // `DirectChildKind::Unknown`: resolve if it is a known non-pruned directory.
                    if let Some(did) = full.locate_dir(q.file_id, &child_rel)
                        && let Some(d) = full.dirs.get(did as usize)
                        && (d.flags & DIR_FLAG_REACHABLE) != 0
                        && (d.flags & DIR_FLAG_PRUNED) == 0
                    {
                        slot_dids.push((slot, did as usize));
                    } else {
                        unknown_incomplete = true;
                    }
                }
            }

            let (verified_slots, acl_incomplete) =
                filter_ls_slots_by_acl(target_acl, slot_dids, &mut results, |slot, did| {
                    verify_dir_acl_and_identity(queries[slot].path, serial, full.dirs[did].file_ref)
                })?;

            let (dir_deductions, dir_additions) =
                reconcile_ls_hardlinks(full, target_did, direct_file_ids, &verified_slots);

            for (slot, did) in verified_slots {
                let raw = full.dirs[did].subtree_bytes;
                let deduct = dir_deductions.get(&did).copied().unwrap_or(0);
                let add = dir_additions.get(&did).copied().unwrap_or(0);
                if raw == u64::MAX && deduct != 0 {
                    // A saturated subtree loses the bytes needed to undo whole-volume attribution.
                    return None;
                }
                results[slot] = Some(("dir", raw.saturating_sub(deduct).saturating_add(add)));
            }

            Some((
                snapshot.identity.clone(),
                results,
                acl_incomplete || unknown_incomplete,
            ))
        }
        SnapshotPayload::DirSummary(summary) => {
            let target_did = summary.locate_dir(target_file_id, &target_rel)?;
            let target_dir = summary.dirs.get(target_did as usize)?;
            if (target_dir.flags & DIR_FLAG_REACHABLE) == 0
                || (target_dir.flags & DIR_FLAG_PRUNED) != 0
            {
                return None;
            }
            let target_acl = verify_dir_acl_and_identity(target, serial, target_dir.file_ref);
            if target_acl != DirAclCheck::Allowed {
                return None;
            }

            let mut results: Vec<Option<(&'static str, u64)>> = vec![None; queries.len()];
            let mut slot_dids: Vec<(usize, usize)> = Vec::new();
            let mut unknown_incomplete = false;

            for (slot, q) in queries.iter().enumerate() {
                if !q.is_dir && !q.is_unknown {
                    continue;
                }
                let Some(child_rel) = volume_rel_backslash(&snapshot.drive_upper, q.path) else {
                    if q.is_dir {
                        return None;
                    }
                    unknown_incomplete = true;
                    continue;
                };
                if q.is_dir {
                    let did = summary.locate_dir(q.file_id, &child_rel)?;
                    let d = summary.dirs.get(did as usize)?;
                    if (d.flags & DIR_FLAG_REACHABLE) == 0 || (d.flags & DIR_FLAG_PRUNED) != 0 {
                        return None;
                    }
                    slot_dids.push((slot, did as usize));
                } else if let Some(did) = summary.locate_dir(q.file_id, &child_rel)
                    && let Some(d) = summary.dirs.get(did as usize)
                    && (d.flags & DIR_FLAG_REACHABLE) != 0
                    && (d.flags & DIR_FLAG_PRUNED) == 0
                {
                    slot_dids.push((slot, did as usize));
                } else {
                    unknown_incomplete = true;
                }
            }

            let (verified_slots, acl_incomplete) =
                filter_ls_slots_by_acl(target_acl, slot_dids, &mut results, |slot, did| {
                    verify_dir_acl_and_identity(
                        queries[slot].path,
                        serial,
                        summary.dirs[did].file_ref,
                    )
                })?;

            for (slot, did) in verified_slots {
                results[slot] = Some(("dir", summary.dirs[did].subtree_bytes));
            }
            Some((
                snapshot.identity.clone(),
                results,
                acl_incomplete || unknown_incomplete,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::fast_u64_map_with_capacity;
    use crate::storage::mft_snapshot::{FILE_FLAG_HAS_EXTRA_LINKS, FlatExtraLink, FlatFileNode};

    fn push_name(arena: &mut Vec<u8>, s: &str) -> (u32, u16) {
        let off = arena.len() as u32;
        arena.extend_from_slice(s.as_bytes());
        (off, s.len() as u16)
    }

    fn hardlink_snapshot() -> FullFileSnapshot {
        let mut arena = Vec::new();
        let (inf_off, inf_len) = push_name(&mut arena, "INF");
        let (sys_off, sys_len) = push_name(&mut arena, "System32");
        let (ds_off, ds_len) = push_name(&mut arena, "DriverStore");
        let (pkg_off, pkg_len) = push_name(&mut arena, "pkg");
        let (drv_off, drv_len) = push_name(&mut arena, "spool");
        let (f0_off, f0_len) = push_name(&mut arena, "shared.dll");
        let (f1_off, f1_len) = push_name(&mut arena, "direct_and_sub.dll");
        let (f2_off, f2_len) = push_name(&mut arena, "local_deduct.dll");
        let (f3_off, f3_len) = push_name(&mut arena, "ALIAS~1.DLL");

        // Dir tree:
        // 0: root
        // 1: INF (outside System32, lexicographically before System32)
        // 2: System32 (target)
        // 3: System32\DriverStore (verified child 0)
        // 4: System32\DriverStore\pkg
        // 5: System32\spool (verified child 1; lexicographically after DriverStore\pkg)
        let dirs = vec![
            FlatDirNode {
                file_ref: 5,
                subtree_bytes: 0,
                parent_dir: u32::MAX,
                name_off: 0,
                name_len: 0,
                depth: 0,
                flags: DIR_FLAG_REACHABLE,
                _pad: 0,
            },
            FlatDirNode {
                file_ref: 10,
                subtree_bytes: 3_000,
                parent_dir: 0,
                name_off: inf_off,
                name_len: inf_len,
                depth: 1,
                flags: DIR_FLAG_REACHABLE,
                _pad: 0,
            },
            FlatDirNode {
                file_ref: 20,
                subtree_bytes: 500,
                parent_dir: 0,
                name_off: sys_off,
                name_len: sys_len,
                depth: 1,
                flags: DIR_FLAG_REACHABLE,
                _pad: 0,
            },
            FlatDirNode {
                file_ref: 30,
                subtree_bytes: 0,
                parent_dir: 2,
                name_off: ds_off,
                name_len: ds_len,
                depth: 2,
                flags: DIR_FLAG_REACHABLE,
                _pad: 0,
            },
            FlatDirNode {
                file_ref: 40,
                subtree_bytes: 0,
                parent_dir: 3,
                name_off: pkg_off,
                name_len: pkg_len,
                depth: 3,
                flags: DIR_FLAG_REACHABLE,
                _pad: 0,
            },
            FlatDirNode {
                file_ref: 50,
                subtree_bytes: 500,
                parent_dir: 2,
                name_off: drv_off,
                name_len: drv_len,
                depth: 2,
                flags: DIR_FLAG_REACHABLE,
                _pad: 0,
            },
        ];

        // File 0 (1000 B): whole-volume winner in INF (dir 1); extra links in DriverStore\pkg (dir 4)
        //   and drivers (dir 5). Under System32 scope, DriverStore\pkg < drivers -> +1000 to dir 3.
        // File 1 (2000 B): whole-volume winner in INF (dir 1); extra link in drivers (dir 5), AND
        //   present as a direct file of System32 (in `direct_file_ids`) -> must NOT be added to dir 5.
        // File 2 (500 B): whole-volume winner in drivers (dir 5), AND present as a direct file of
        //   System32 -> must be deducted (-500) from dir 5.
        let files = vec![
            FlatFileNode {
                size_bytes: 1_000,
                parent_dir: 1,
                name_off: f0_off,
                mtime_secs: 1,
                name_len: f0_len,
                flags: FILE_FLAG_HAS_EXTRA_LINKS,
            },
            FlatFileNode {
                size_bytes: 2_000,
                parent_dir: 1,
                name_off: f1_off,
                mtime_secs: 1,
                name_len: f1_len,
                flags: FILE_FLAG_HAS_EXTRA_LINKS,
            },
            FlatFileNode {
                size_bytes: 500,
                parent_dir: 5,
                name_off: f2_off,
                mtime_secs: 1,
                name_len: f2_len,
                flags: FILE_FLAG_HAS_EXTRA_LINKS,
            },
        ];
        let extra_links = vec![
            FlatExtraLink {
                file_idx: 0,
                parent_dir: 4,
                name_off: f0_off,
                name_len: f0_len,
                flags: 0,
            },
            FlatExtraLink {
                file_idx: 0,
                parent_dir: 5,
                name_off: f0_off,
                name_len: f0_len,
                flags: 0,
            },
            // Dropped DOS alias in dir 3 must be ignored.
            FlatExtraLink {
                file_idx: 1,
                parent_dir: 3,
                name_off: f3_off,
                name_len: f3_len,
                flags: LINK_FLAG_DROPPED_ALIAS,
            },
            FlatExtraLink {
                file_idx: 1,
                parent_dir: 5,
                name_off: f1_off,
                name_len: f1_len,
                flags: 0,
            },
        ];

        let mut hardlink_file_refs = fast_u64_map_with_capacity(3);
        hardlink_file_refs.insert(100, 0);
        hardlink_file_refs.insert(101, 1);
        hardlink_file_refs.insert(102, 2);

        let mut hardlink_winner_dir = fast_u64_map_with_capacity(3);
        hardlink_winner_dir.insert(0, 1);
        hardlink_winner_dir.insert(1, 1);
        hardlink_winner_dir.insert(2, 5);

        FullFileSnapshot {
            root_dir_id: 0,
            files,
            dirs,
            extra_links,
            name_arena: arena,
            ref_to_dir: fast_u64_map_with_capacity(0),
            cloud_local_bytes: fast_u64_map_with_capacity(0),
            hardlink_file_refs,
            hardlink_winner_dir,
            dir_mtimes: vec![0; 6],
        }
    }

    #[test]
    fn scoped_hardlink_reconciliation_credits_cross_boundary_links_and_avoids_double_count() {
        let full = hardlink_snapshot();
        // Whole-volume root query: no cross-boundary additions.
        let (root_ded, root_add) =
            reconcile_ls_hardlinks(&full, 0, &HashSet::new(), &[(0, 1), (1, 2)]);
        assert!(root_ded.is_empty());
        assert!(root_add.is_empty());

        // Subdirectory query on System32 (dir 2) with direct files 101 and 102.
        let direct: HashSet<u64> = [101, 102].into_iter().collect();
        let (ded, add) = reconcile_ls_hardlinks(&full, 2, &direct, &[(0, 3), (1, 5)]);
        assert_eq!(add.get(&3).copied(), Some(1_000));
        assert_eq!(add.get(&5).copied(), None);
        assert_eq!(ded.get(&5).copied(), Some(500));
        assert_eq!(ded.get(&3).copied(), None);
    }

    fn extend_link_to_depth(
        full: &mut FullFileSnapshot,
        mut parent_dir: u32,
        depth: u16,
    ) -> FlatExtraLink {
        let mut node = full.dirs[4];
        for depth in full.dirs[parent_dir as usize].depth + 1..=depth {
            node.parent_dir = parent_dir;
            node.depth = depth;
            parent_dir = full.dirs.len() as u32;
            full.dirs.push(node);
        }
        FlatExtraLink {
            parent_dir,
            ..full.extra_links[0]
        }
    }

    #[test]
    fn too_deep_link_does_not_poison_shallower_owners() {
        let mut full = hardlink_snapshot();
        let shallow_link = extend_link_to_depth(&mut full, 4, 4);
        let deep_link = extend_link_to_depth(&mut full, shallow_link.parent_dir, 516);
        full.extra_links[0] = shallow_link;
        full.extra_links.insert(0, deep_link);
        let (_, add) =
            reconcile_ls_hardlinks(&full, 2, &HashSet::from([101, 102]), &[(0, 3), (1, 5)]);
        assert_eq!(add, HashMap::from([(3, 1_000)]));
    }

    #[test]
    fn single_owner_still_excludes_dos_aliases_and_unreconstructible_paths() {
        let mut full = hardlink_snapshot();
        let deep_link = extend_link_to_depth(&mut full, 4, 514);
        // Leave file 0 with just an out-of-scope primary, a deep link and a dropped alias.
        full.extra_links[0] = deep_link;
        full.extra_links[1].flags = LINK_FLAG_DROPPED_ALIAS;
        let (_, add) =
            reconcile_ls_hardlinks(&full, 2, &HashSet::from([101, 102]), &[(0, 3), (1, 5)]);
        assert!(add.is_empty());

        full.extra_links[0].parent_dir = full.dirs[deep_link.parent_dir as usize].parent_dir;
        let (_, add) =
            reconcile_ls_hardlinks(&full, 2, &HashSet::from([101, 102]), &[(0, 3), (1, 5)]);
        assert_eq!(add, HashMap::from([(3, 1_000)]));
    }

    #[test]
    fn hardlink_additions_saturate_like_usage_totals() {
        let mut full = hardlink_snapshot();
        full.files[0].size_bytes = u64::MAX;
        full.extra_links[1].parent_dir = 4;
        full.extra_links[3].parent_dir = 4;
        let (_, add) = reconcile_ls_hardlinks(&full, 2, &HashSet::from([102]), &[(0, 3)]);
        assert_eq!(add, HashMap::from([(3, u64::MAX)]));
    }
}
