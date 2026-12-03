use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use chrono::NaiveDate;
#[cfg(windows)]
use cst_os::fs_safe::{inspect_file_in_pinned_dir, remove_entry_in_pinned_dir};
#[cfg(not(windows))]
use cst_os::try_open_read_in_pinned_dir;
use cst_os::{
    DirectoryLease, FileIdentity, KitLayout, Storage, is_reparse_or_symlink, link_count,
    pin_child_directory_handle, pin_directory_handle, strip_windows_verbatim_prefix,
    try_pin_child_directory_handle,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagedLogFile {
    pub pid: u32,
    pub is_crash: bool,
}

/// Strictly parses `<YYYY-MM-DD>` directory names (exact 10-byte ASCII date).
pub fn parse_date_dir_name(name: &str) -> Option<NaiveDate> {
    if name.len() != 10 {
        return None;
    }
    let bytes = name.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    if !bytes
        .iter()
        .enumerate()
        .all(|(idx, b)| idx == 4 || idx == 7 || b.is_ascii_digit())
    {
        return None;
    }
    NaiveDate::parse_from_str(name, "%Y-%m-%d").ok()
}

fn parse_canonical_u32(raw: &str) -> Option<u32> {
    if raw.is_empty()
        || (raw.len() > 1 && raw.starts_with('0'))
        || !raw.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    raw.parse::<u32>().ok()
}

/// Strict whitelist matcher for `<data_dir>/logs/<YYYY-MM-DD>/*.jsonl` (`doc/log/API.md`):
/// - `(desktop|server|updater|web)-<pid>.<seq>.jsonl`
/// - `crash-(desktop|server|updater)-<pid>.jsonl`
/// - `crash-(desktop|server|updater)-<pid>.<seq>.jsonl`
pub fn parse_managed_log_filename(file_name: &str) -> Option<ManagedLogFile> {
    let stem = file_name.strip_suffix(".jsonl")?;
    if let Some(crash_rest) = stem.strip_prefix("crash-") {
        let (role_pid, maybe_seq) = match crash_rest.split_once('.') {
            Some((rp, seq)) => (rp, Some(seq)),
            None => (crash_rest, None),
        };
        if let Some(seq_str) = maybe_seq {
            let _seq = parse_canonical_u32(seq_str)?;
        }
        let (role, pid_str) = role_pid.split_once('-')?;
        if !matches!(role, "desktop" | "server" | "updater") {
            return None;
        }
        let pid = parse_canonical_u32(pid_str)?;
        return Some(ManagedLogFile {
            pid,
            is_crash: true,
        });
    }

    let (role_pid, seq_str) = stem.split_once('.')?;
    let _seq = parse_canonical_u32(seq_str)?;
    let (role, pid_str) = role_pid.split_once('-')?;
    if !matches!(role, "desktop" | "server" | "updater" | "web") {
        return None;
    }
    let pid = parse_canonical_u32(pid_str)?;
    Some(ManagedLogFile {
        pid,
        is_crash: false,
    })
}

/// Walks component-by-component from the volume root (`C:\` or `/`) down to `<data_dir>/logs`,
/// rejecting any symlink or reparse point at every ancestor BEFORE creating any missing directory,
/// and returns `(Storage_at_data_dir, DirectoryLease_for_data_and_logs)`.
pub(crate) fn pin_verified_data_and_logs(
    layout: &KitLayout,
    create_missing: bool,
) -> Result<Option<(Storage, DirectoryLease)>, String> {
    layout.validate_logs_data_dir()?;
    let clean_data = strip_windows_verbatim_prefix(layout.data_dir());
    if !clean_data.is_absolute() || !clean_data.has_root() {
        return Err("日志数据目录必须是绝对路径。".to_owned());
    }

    let mut anchor = PathBuf::new();
    let mut saw_root = false;
    let mut data_parts: Vec<std::ffi::OsString> = Vec::new();
    for comp in clean_data.components() {
        match comp {
            Component::Prefix(p) => anchor.push(p.as_os_str()),
            Component::RootDir => {
                saw_root = true;
                anchor.push(comp.as_os_str());
            }
            Component::Normal(part) => data_parts.push(part.to_os_string()),
            Component::CurDir | Component::ParentDir => {
                return Err("日志数据目录不得包含相对跳转段。".to_owned());
            }
        }
    }
    if !saw_root || anchor.as_os_str().is_empty() || data_parts.is_empty() {
        return Err("日志数据目录路径无效。".to_owned());
    }

    let mut ancestor_handles: Vec<File> = Vec::with_capacity(data_parts.len() + 2);
    let (root_h, _) = pin_directory_handle(&anchor)?;
    ancestor_handles.push(root_h);

    let mut cur_path = anchor;
    for part in &data_parts {
        cur_path.push(part);
        let parent_h = ancestor_handles.last().expect("parent handle present");
        let child_h = match try_pin_child_directory_handle(parent_h, &cur_path, part)? {
            Some((h, _)) => h,
            None if create_missing => {
                pin_child_directory_handle(parent_h, &cur_path, part, true)?.0
            }
            None => return Ok(None),
        };
        ancestor_handles.push(child_h);
    }

    let data_dir_handle = ancestor_handles
        .pop()
        .ok_or_else(|| "数据目录句柄缺失。".to_owned())?;
    let logs_path = cur_path.join("logs");
    let logs_part = OsStr::new("logs");
    let logs_dir_handle =
        match try_pin_child_directory_handle(&data_dir_handle, &logs_path, logs_part)? {
            Some((h, _)) => h,
            None if create_missing => {
                pin_child_directory_handle(&data_dir_handle, &logs_path, logs_part, true)?.0
            }
            None => return Ok(None),
        };

    let storage = Storage::new(&cur_path)?;
    // Keep the full chain pinned while cleanup enumerates directories by path.
    ancestor_handles.extend([data_dir_handle, logs_dir_handle]);
    let lease = DirectoryLease::from_handles(ancestor_handles);
    Ok(Some((storage, lease)))
}

/// Resolves the runtime logs directory to open in the file manager:
/// - If today's `YYYY-MM-DD` directory already exists (verified via [`DirectoryLease`]), returns it.
/// - Otherwise ensures `<data_dir>/logs/` exists without creating an empty date subdirectory.
pub fn resolve_logs_open_target(layout: &KitLayout) -> Result<PathBuf, String> {
    let (_, logs_lease) = pin_verified_data_and_logs(layout, true)?
        .ok_or_else(|| "无法准备运行日志目录。".to_owned())?;
    let logs_root = strip_windows_verbatim_prefix(&layout.logs_dir());
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let daily = layout.daily_logs_dir(&today);
    if let Some(logs_h) = logs_lease.leaf_handle()
        && let Ok(Some(_)) = try_pin_child_directory_handle(logs_h, &daily, OsStr::new(&today))
    {
        return Ok(strip_windows_verbatim_prefix(&daily));
    }
    Ok(logs_root)
}

#[derive(Debug)]
struct CandidateSlice {
    date: NaiveDate,
    date_name: String,
    file_name: String,
    full_path: PathBuf,
    identity: Option<FileIdentity>,
    size: u64,
    modified: SystemTime,
}

fn try_acquire_cleanup_lock(logs_dir: &Path) -> Option<File> {
    let lock_path = logs_dir.join(".cleanup.lock");
    if let Ok(meta) = fs::symlink_metadata(&lock_path)
        && (is_reparse_or_symlink(&meta) || !meta.is_file())
    {
        return None;
    }
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Exclusive `share_mode(0)` so concurrent processes sharing the same `data_dir`
        // skip duplicate cleanup passes immediately without blocking!
        opts.share_mode(0).custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let f = opts.open(&lock_path).ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() || is_reparse_or_symlink(&meta) || link_count(&f).unwrap_or(2) != 1 {
        return None;
    }
    Some(f)
}

/// Enforces retention (`retention_days`, default `14`) and capacity-first (`max_total_bytes`, default `256 MiB`)
/// over closed historical `.jsonl` slices without recursive directory deletion (`remove_dir_all` forbidden).
pub fn run_cleanup(
    layout: &KitLayout,
    _current_pid: u32,
    today: NaiveDate,
    retention_days: u16,
    max_total_bytes: u64,
) -> Result<u64, String> {
    run_cleanup_with_context(layout, today, retention_days, max_total_bytes, 0, &[], &[])
}

pub(crate) fn run_cleanup_with_context(
    layout: &KitLayout,
    today: NaiveDate,
    retention_days: u16,
    max_total_bytes: u64,
    reserved_bytes: u64,
    protected_identities: &[&FileIdentity],
    protected_paths: &[&Path],
) -> Result<u64, String> {
    let Some((storage, logs_lease)) = pin_verified_data_and_logs(layout, false)? else {
        return Ok(0);
    };
    let Some(logs_dir_handle) = logs_lease.leaf_handle() else {
        return Ok(0);
    };
    let logs_dir = storage.root.join("logs");

    // Non-blocking per-`data_dir` cleanup leader lock.
    let Some(_cleanup_guard) = try_acquire_cleanup_lock(&logs_dir) else {
        return Ok(0);
    };

    let mut candidates: Vec<CandidateSlice> = Vec::new();
    let mut date_dirs_checked: Vec<(String, PathBuf, NaiveDate)> = Vec::new();

    let entries = fs::read_dir(&logs_dir).map_err(|e| format!("读取日志根目录失败：{e}"))?;
    for entry in entries.filter_map(Result::ok) {
        let dir_name = entry.file_name();
        let Some(dir_name_str) = dir_name.to_str() else {
            continue;
        };
        let Some(dir_date) = parse_date_dir_name(dir_name_str) else {
            continue;
        };
        let date_path = logs_dir.join(dir_name_str);
        let Ok(Some((date_dir_h, _))) =
            try_pin_child_directory_handle(logs_dir_handle, &date_path, OsStr::new(dir_name_str))
        else {
            continue;
        };
        let Ok(file_entries) = fs::read_dir(&date_path) else {
            continue;
        };
        for fentry in file_entries.filter_map(Result::ok) {
            let fname_os = fentry.file_name();
            let Some(fname) = fname_os.to_str() else {
                continue;
            };
            if parse_managed_log_filename(fname).is_none() {
                continue;
            }
            let fpath = date_path.join(fname);
            let Some((file_id, size, modified)) = inspect_slice(&date_dir_h, &fpath, &fname_os)
            else {
                continue;
            };
            candidates.push(CandidateSlice {
                date: dir_date,
                date_name: dir_name_str.to_owned(),
                file_name: fname.to_owned(),
                full_path: fpath,
                identity: Some(file_id),
                size,
                modified,
            });
        }
        drop(date_dir_h);
        date_dirs_checked.push((dir_name_str.to_owned(), date_path, dir_date));
    }

    let is_protected = |item: &CandidateSlice| -> bool {
        item.identity
            .as_ref()
            .is_some_and(|id| protected_identities.contains(&id))
            || protected_paths.contains(&item.full_path.as_path())
    };

    let mut total_bytes = candidates
        .iter()
        .fold(0u64, |sum, c| sum.saturating_add(c.size));
    let mut removed_bytes: u64 = 0;
    let retention_cutoff = i64::from(retention_days);
    let effective_budget = max_total_bytes.saturating_sub(reserved_bytes.min(max_total_bytes / 2));

    // Pass 1: Delete closed slices older than `retention_days` (future dates have negative age and stay).
    for item in &mut candidates {
        if is_protected(item) {
            continue;
        }
        let age_days = today.signed_duration_since(item.date).num_days();
        if age_days >= retention_cutoff && try_remove_verified_slice(logs_dir_handle, item) {
            total_bytes = total_bytes.saturating_sub(item.size);
            removed_bytes = removed_bytes.saturating_add(item.size);
            item.size = u64::MAX; // mark removed
        }
    }

    // Pass 2: Capacity-first eviction (`effective_budget` overrides `retention_days`, including self closed slices).
    if total_bytes > effective_budget {
        candidates.retain(|c| c.size != u64::MAX);
        candidates.sort_by(|a, b| {
            a.date
                .cmp(&b.date)
                .then_with(|| a.modified.cmp(&b.modified))
                .then_with(|| a.file_name.cmp(&b.file_name))
        });
        for item in &mut candidates {
            if total_bytes <= effective_budget {
                break;
            }
            if is_protected(item) {
                continue;
            }
            if try_remove_verified_slice(logs_dir_handle, item) {
                total_bytes = total_bytes.saturating_sub(item.size);
                removed_bytes = removed_bytes.saturating_add(item.size);
            }
        }
    }

    // Release all remaining candidate `FileIdentity` handles before checking empty historical directories.
    drop(candidates);

    // Pass 3: While `logs_lease` STILL pins `<data_dir>/logs`, non-recursively remove empty historical date dirs.
    for (dir_name, date_path, dir_date) in date_dirs_checked {
        if dir_date == today {
            continue;
        }
        #[cfg(windows)]
        {
            let _ = date_path;
            let _ = remove_entry_in_pinned_dir(logs_dir_handle, OsStr::new(&dir_name), None);
        }
        #[cfg(not(windows))]
        if try_pin_child_directory_handle(logs_dir_handle, &date_path, OsStr::new(&dir_name))
            .is_ok_and(|entry| entry.is_some())
            && is_dir_completely_empty(&date_path)
        {
            let _ = fs::remove_dir(&date_path);
        }
    }

    Ok(removed_bytes)
}

fn inspect_slice(
    parent: &File,
    path: &Path,
    name: &OsStr,
) -> Option<(FileIdentity, u64, SystemTime)> {
    #[cfg(windows)]
    {
        let _ = path;
        inspect_file_in_pinned_dir(parent, name).ok()
    }
    #[cfg(not(windows))]
    {
        let (file, id, size) = try_open_read_in_pinned_dir(parent, path, name).ok()??;
        if link_count(&file).unwrap_or(2) != 1 {
            return None;
        }
        let modified = file
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        Some((id, size, modified))
    }
}

fn try_remove_verified_slice(logs_dir_handle: &File, item: &mut CandidateSlice) -> bool {
    let Some(expected_id) = item.identity.take() else {
        return false;
    };
    let Some(date_parent) = item.full_path.parent() else {
        return false;
    };
    let Ok(Some((date_dir_h, _))) =
        try_pin_child_directory_handle(logs_dir_handle, date_parent, OsStr::new(&item.date_name))
    else {
        return false;
    };
    #[cfg(windows)]
    {
        remove_entry_in_pinned_dir(&date_dir_h, OsStr::new(&item.file_name), Some(&expected_id))
            .is_ok()
    }
    #[cfg(not(windows))]
    {
        if !inspect_slice(&date_dir_h, &item.full_path, OsStr::new(&item.file_name))
            .is_some_and(|(id, _, _)| id == expected_id)
        {
            return false;
        }
        fs::remove_file(&item.full_path).is_ok()
    }
}

#[cfg(not(windows))]
fn is_dir_completely_empty(path: &Path) -> bool {
    let Ok(lmeta) = fs::symlink_metadata(path) else {
        return false;
    };
    if is_reparse_or_symlink(&lmeta) || !lmeta.is_dir() {
        return false;
    }
    let Ok(mut iter) = fs::read_dir(path) else {
        return false;
    };
    iter.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitelist_accepts_only_canonical_slices_and_crash_files() {
        assert_eq!(
            parse_managed_log_filename("server-18420.0.jsonl"),
            Some(ManagedLogFile {
                pid: 18420,
                is_crash: false
            })
        );
        assert_eq!(
            parse_managed_log_filename("web-18420.12.jsonl"),
            Some(ManagedLogFile {
                pid: 18420,
                is_crash: false
            })
        );
        assert_eq!(
            parse_managed_log_filename("crash-desktop-900.jsonl"),
            Some(ManagedLogFile {
                pid: 900,
                is_crash: true
            })
        );
        assert_eq!(
            parse_managed_log_filename("crash-server-900.1.jsonl"),
            Some(ManagedLogFile {
                pid: 900,
                is_crash: true
            })
        );
        assert!(parse_managed_log_filename("server-018420.0.jsonl").is_none());
        assert!(parse_managed_log_filename("notes.jsonl").is_none());
        assert!(parse_managed_log_filename("crash-web-900.jsonl").is_none());
        assert!(parse_managed_log_filename("../server-1.0.jsonl").is_none());
    }
}
