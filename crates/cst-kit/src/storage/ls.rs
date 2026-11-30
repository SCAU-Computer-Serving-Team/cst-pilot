//! Thin lock-free `ls` query adapter over immutable `VolumeSnapshot` with per-subdirectory ACL isolation.

use super::mft_snapshot::{DIR_FLAG_PRUNED, DIR_FLAG_REACHABLE, SnapshotPayload, VolumeSnapshot};
use super::volume::{DirAclCheck, filter_ls_slots_by_acl, verify_dir_acl_and_identity};
use crate::diagnostics::volume_index::{VolumeIdentity, display_path};
use std::collections::{HashMap, HashSet};
use std::path::Path;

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
                filter_ls_slots_by_acl(target_acl, slot_dids, &mut results, |did| {
                    let expected_ref = full.dirs[did].file_ref;
                    let rel = full.dir_rel_path(did, '\\').unwrap_or_default();
                    let child_path =
                        Path::new(&format!("{}\\{rel}", snapshot.drive_upper)).to_path_buf();
                    verify_dir_acl_and_identity(&child_path, serial, expected_ref)
                })?;

            // Reconcile any direct child file whose hardlink winner landed inside one of the
            // verified child subdirectories so `totalSize` never double-counts that file.
            let mut dir_deductions: HashMap<usize, u64> = HashMap::new();
            if !direct_file_ids.is_empty() && !verified_slots.is_empty() {
                for &fid in direct_file_ids {
                    let Some(&file_idx) = full.hardlink_file_refs.get(&fid) else {
                        continue;
                    };
                    let Some(&win_dir) = full.hardlink_winner_dir.get(&u64::from(file_idx)) else {
                        continue;
                    };
                    let bytes = full.file_storage_bytes(file_idx as usize);
                    if bytes == 0 {
                        continue;
                    }
                    for &(_, sub_did) in &verified_slots {
                        if full.is_descendant_or_self(win_dir, sub_did as u32) {
                            *dir_deductions.entry(sub_did).or_insert(0) += bytes;
                            break;
                        }
                    }
                }
            }

            for (slot, did) in verified_slots {
                let raw = full.dirs[did].subtree_bytes;
                let deduct = dir_deductions.get(&did).copied().unwrap_or(0);
                results[slot] = Some(("dir", raw.saturating_sub(deduct)));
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
                filter_ls_slots_by_acl(target_acl, slot_dids, &mut results, |did| {
                    let expected_ref = summary.dirs[did].file_ref;
                    let rel = summary.dir_rel_path(did, '\\').unwrap_or_default();
                    let child_path =
                        Path::new(&format!("{}\\{rel}", snapshot.drive_upper)).to_path_buf();
                    verify_dir_acl_and_identity(&child_path, serial, expected_ref)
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
