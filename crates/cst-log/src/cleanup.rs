use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::NaiveDate;
use cst_os::{KitLayout, Storage, is_reparse_or_symlink, link_count};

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
    if raw.is_empty() || (raw.len() > 1 && raw.starts_with('0')) || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u32>().ok()
}

/// Strict whitelist matcher for `<data_dir>/logs/<YYYY-MM-DD>/*.jsonl` (`doc/log/API.md`):
/// - `(desktop|server|updater|web)-<pid>.<seq>.jsonl`
/// - `crash-(desktop|server|updater)-<pid>.jsonl`
pub fn parse_managed_log_filename(file_name: &str) -> Option<ManagedLogFile> {
    let stem = file_name.strip_suffix(".jsonl")?;
    if let Some(crash_rest) = stem.strip_prefix("crash-") {
        let (role, pid_str) = crash_rest.split_once('-')?;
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

/// Resolves the runtime logs directory to open in the file manager:
/// - If today's `YYYY-MM-DD` directory already exists (verified via [`Storage`]), returns it.
/// - Otherwise ensures `<data_dir>/logs/` exists without creating an empty date subdirectory.
pub fn resolve_logs_open_target(layout: &KitLayout) -> Result<PathBuf, String> {
    let (storage, logs_rel) = open_logs_storage(layout)?;
    let _logs_pin = storage.pin_directory(&logs_rel, true)?;
    let logs_root = cst_os::strip_windows_verbatim_prefix(&layout.logs_dir());
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let daily = layout.daily_logs_dir(&today);
    if let Ok(meta) = fs::symlink_metadata(&daily)
        && meta.is_dir()
        && !is_reparse_or_symlink(&meta)
    {
        let daily_rel = logs_rel.join(&today);
        if storage.pin_directory(&daily_rel, false).is_ok() {
            return Ok(cst_os::strip_windows_verbatim_prefix(&daily));
        }
    }
    Ok(logs_root)
}

/// Opens an anchored [`cst_os::Storage`] covering `<data_dir>` and returns `(Storage, relative_logs_dir)`.
pub(crate) fn open_logs_storage(layout: &KitLayout) -> Result<(Storage, PathBuf), String> {
    layout.validate_logs_data_dir()?;
    if let Ok(rel_data) = layout.data_dir().strip_prefix(layout.root()) {
        let storage = Storage::new(layout.root())?;
        Ok((storage, rel_data.join("logs")))
    } else {
        if layout.data_dir().exists() {
            let lmeta = fs::symlink_metadata(layout.data_dir())
                .map_err(|e| format!("无法校验外部数据目录：{e}"))?;
            if is_reparse_or_symlink(&lmeta) || !lmeta.is_dir() {
                return Err("外部数据目录包含重解析点或不是普通目录。".to_owned());
            }
        } else {
            fs::create_dir_all(layout.data_dir())
                .map_err(|e| format!("无法创建外部数据目录：{e}"))?;
        }
        let storage = Storage::new(layout.data_dir())?;
        Ok((storage, PathBuf::from("logs")))
    }
}

#[derive(Debug)]
struct CandidateSlice {
    date: NaiveDate,
    date_name: String,
    file_name: String,
    full_path: PathBuf,
    pid: u32,
    size: u64,
    modified: SystemTime,
}

/// Enforces retention (`retention_days`, default `14`) and capacity-first (`max_total_bytes`, default `256 MiB`)
/// over closed historical `.jsonl` slices without recursive directory deletion (`remove_dir_all` forbidden).
pub fn run_cleanup(
    layout: &KitLayout,
    current_pid: u32,
    today: NaiveDate,
    retention_days: u16,
    max_total_bytes: u64,
) -> Result<u64, String> {
    layout.validate_logs_data_dir()?;
    if !layout.logs_dir().exists() {
        return Ok(0);
    }

    let (storage, logs_rel) = open_logs_storage(layout)?;
    let logs_dir = storage.root.join(&logs_rel);
    let mut candidates: Vec<CandidateSlice> = Vec::new();
    let mut date_dirs_checked: Vec<(PathBuf, NaiveDate)> = Vec::new();

    {
        let _logs_lease = storage.pin_directory(&logs_rel, false)?;
        let entries = fs::read_dir(&logs_dir).map_err(|e| format!("读取日志根目录失败：{e}"))?;
        for entry in entries.filter_map(Result::ok) {
            let dir_name = entry.file_name();
            let Some(dir_name_str) = dir_name.to_str() else {
                continue;
            };
            let Some(dir_date) = parse_date_dir_name(dir_name_str) else {
                continue;
            };
            let date_rel = logs_rel.join(dir_name_str);
            let date_path = storage.root.join(&date_rel);
            let Ok(_date_lease) = storage.pin_directory(&date_rel, false) else {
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
                let Some(parsed) = parse_managed_log_filename(fname) else {
                    continue;
                };
                let fpath = date_path.join(fname);
                let Ok(lmeta) = fs::symlink_metadata(&fpath) else {
                    continue;
                };
                if is_reparse_or_symlink(&lmeta) || !lmeta.is_file() {
                    continue;
                }
                if let Ok(file) = fs::File::open(&fpath)
                    && link_count(&file).unwrap_or(2) != 1
                {
                    continue;
                }
                candidates.push(CandidateSlice {
                    date: dir_date,
                    date_name: dir_name_str.to_owned(),
                    file_name: fname.to_owned(),
                    full_path: fpath,
                    pid: parsed.pid,
                    size: lmeta.len(),
                    modified: lmeta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                });
            }
            date_dirs_checked.push((date_path, dir_date));
        }
    }

    let mut total_bytes: u64 = candidates.iter().map(|c| c.size).sum();
    let mut removed_bytes: u64 = 0;
    let retention_cutoff = i64::from(retention_days);

    // Pass 1: Delete closed slices older than `retention_days` (future dates have negative age and stay).
    for item in &mut candidates {
        if item.pid == current_pid || item.size == 0 && !item.full_path.exists() {
            continue;
        }
        let age_days = today.signed_duration_since(item.date).num_days();
        if age_days >= retention_cutoff && try_remove_verified_slice(&storage, &logs_rel, item) {
            total_bytes = total_bytes.saturating_sub(item.size);
            removed_bytes = removed_bytes.saturating_add(item.size);
            item.size = u64::MAX; // mark removed
        }
    }

    // Pass 2: Capacity-first eviction (`max_total_bytes` overrides `retention_days`).
    if total_bytes > max_total_bytes {
        candidates.retain(|c| c.size != u64::MAX);
        candidates.sort_by(|a, b| {
            a.date
                .cmp(&b.date)
                .then_with(|| a.modified.cmp(&b.modified))
                .then_with(|| a.file_name.cmp(&b.file_name))
        });
        for item in &candidates {
            if total_bytes <= max_total_bytes {
                break;
            }
            if item.pid == current_pid {
                continue;
            }
            if try_remove_verified_slice(&storage, &logs_rel, item) {
                total_bytes = total_bytes.saturating_sub(item.size);
                removed_bytes = removed_bytes.saturating_add(item.size);
            }
        }
    }

    // Pass 3: Non-recursively remove date directories that are now completely empty.
    for (date_path, dir_date) in date_dirs_checked {
        if dir_date == today {
            continue;
        }
        if is_dir_completely_empty(&date_path) {
            let _ = fs::remove_dir(&date_path);
        }
    }

    Ok(removed_bytes)
}

fn try_remove_verified_slice(
    storage: &Storage,
    logs_rel: &Path,
    item: &CandidateSlice,
) -> bool {
    let date_rel = logs_rel.join(&item.date_name);
    let Ok(_lease) = storage.pin_directory(&date_rel, false) else {
        return false;
    };
    let Ok(lmeta) = fs::symlink_metadata(&item.full_path) else {
        return false;
    };
    if is_reparse_or_symlink(&lmeta) || !lmeta.is_file() {
        return false;
    }
    fs::remove_file(&item.full_path).is_ok()
}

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
        assert!(parse_managed_log_filename("server-018420.0.jsonl").is_none());
        assert!(parse_managed_log_filename("notes.jsonl").is_none());
        assert!(parse_managed_log_filename("crash-web-900.jsonl").is_none());
        assert!(parse_managed_log_filename("../server-1.0.jsonl").is_none());
    }
}
