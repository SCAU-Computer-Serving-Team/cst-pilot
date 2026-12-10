//! Triple orthogonal freshness gate (`GetDiskFreeSpaceExW` volume invariant + read-only
//! `USN_RECORD_V2` probe/overlay + TTL). Never mutates snapshots or creates USN journals.

use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// Physical volume used-bytes drift threshold (`64 MiB`). Any file deletion or write shifting
/// volume occupancy by `>= 64 MiB` invalidates the cached snapshot in ~27 µs.
pub const MAX_USED_BYTES_DRIFT: u64 = 64 * 1024 * 1024;
/// Maximum USN events scanned read-only before triggering a clean full snapshot rebuild.
pub const MAX_USN_OVERLAY_EVENTS: usize = 5_000;
/// Maximum snapshot age for `ls` / `disk(usage)` when neither volume drift (`>= 64 MiB`) nor
/// USN change count (`>= 5,000`) has triggered an earlier rebuild.
pub const SNAPSHOT_TTL: Duration = Duration::from_secs(300);

pub const USN_REASON_DATA_OVERWRITE: u32 = 0x0000_0001;
pub const USN_REASON_DATA_EXTEND: u32 = 0x0000_0002;
pub const USN_REASON_DATA_TRUNCATION: u32 = 0x0000_0004;
pub const USN_REASON_FILE_CREATE: u32 = 0x0000_0100;
pub const USN_REASON_FILE_DELETE: u32 = 0x0000_0200;
pub const USN_REASON_RENAME_OLD_NAME: u32 = 0x0000_1000;
pub const USN_REASON_RENAME_NEW_NAME: u32 = 0x0000_2000;
pub const USN_REASON_HARD_LINK_CHANGE: u32 = 0x0001_0000;
pub const USN_REASON_CLOSE: u32 = 0x8000_0000;

const FILE_ATTRIBUTE_DIRECTORY_BIT: u32 = 0x0000_0010;
const FILE_ATTRIBUTE_REPARSE_BIT: u32 = 0x0000_0400;

/// Read-only USN journal anchor captured right before scanning `$MFT`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsnAnchor {
    pub journal_id: u64,
    pub usn: i64,
}

/// Raw parsed `USN_RECORD_V2` event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsnRecordV2 {
    pub file_ref: u64,
    pub parent_ref: u64,
    pub usn: i64,
    pub reason: u32,
    pub file_attributes: u32,
    pub name: String,
    pub name_lossless: bool,
}

/// Candidate entry discovered via read-only USN overlay (`CREATE | RENAME_NEW_NAME`), passed to
/// `PathGuard` for live single-handle verification without mutating the immutable snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsnOverlayCandidate {
    pub file_ref: u64,
    pub parent_ref: u64,
    pub name: String,
    pub is_dir: bool,
    pub is_reparse: bool,
    pub name_lossless: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsnProbeError {
    NotActive,
    AccessDenied,
    Wrapped,
    UnsupportedVersion,
    Malformed,
    IoFailed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UsnProbeOutcome {
    Fresh {
        events: usize,
        overlay: Vec<UsnOverlayCandidate>,
    },
    NeedRebuild(String),
    NoJournal,
}

/// Pure function evaluating whether volume used-bytes drift exceeds `MAX_USED_BYTES_DRIFT`.
pub fn used_bytes_drifted(at_build: Option<u64>, current: Option<u64>) -> bool {
    match (at_build, current) {
        (Some(old), Some(now)) => old.abs_diff(now) >= MAX_USED_BYTES_DRIFT,
        _ => false,
    }
}

/// Pure function parsing a Windows `FSCTL_READ_USN_JOURNAL` response buffer (`next_usn` +
/// `USN_RECORD_V2` sequence). Rejects V3/unknown versions and malformed offsets cleanly.
pub fn parse_usn_v2_buffer(buf: &[u8]) -> Result<(i64, Vec<UsnRecordV2>), UsnProbeError> {
    if buf.len() < 8 {
        return Err(UsnProbeError::Malformed);
    }
    let next_usn = i64::from_le_bytes(buf[..8].try_into().map_err(|_| UsnProbeError::Malformed)?);
    let mut off = 8usize;
    let mut records = Vec::new();
    while off < buf.len() {
        if buf.len() - off < 60 {
            return Err(UsnProbeError::Malformed);
        }
        let rec_len = u32::from_le_bytes(buf[off..off + 4].try_into().unwrap_or([0; 4])) as usize;
        if rec_len < 60 || off + rec_len > buf.len() {
            return Err(UsnProbeError::Malformed);
        }
        let major = u16::from_le_bytes([buf[off + 4], buf[off + 5]]);
        if major != 2 {
            return Err(UsnProbeError::UnsupportedVersion);
        }
        let file_ref = u64::from_le_bytes(buf[off + 8..off + 16].try_into().unwrap());
        let parent_ref = u64::from_le_bytes(buf[off + 16..off + 24].try_into().unwrap());
        let usn = i64::from_le_bytes(buf[off + 24..off + 32].try_into().unwrap());
        let reason = u32::from_le_bytes(buf[off + 40..off + 44].try_into().unwrap());
        let file_attributes = u32::from_le_bytes(buf[off + 52..off + 56].try_into().unwrap());
        let name_len = u16::from_le_bytes([buf[off + 56], buf[off + 57]]) as usize;
        let name_off = u16::from_le_bytes([buf[off + 58], buf[off + 59]]) as usize;
        if name_off < 60 || name_off + name_len > rec_len || !name_len.is_multiple_of(2) {
            return Err(UsnProbeError::Malformed);
        }
        let raw_u16: Vec<u16> = buf[off + name_off..off + name_off + name_len]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        let (name, name_lossless) = match String::from_utf16(&raw_u16) {
            Ok(s) => (s, true),
            Err(_) => (String::from_utf16_lossy(&raw_u16), false),
        };
        records.push(UsnRecordV2 {
            file_ref,
            parent_ref,
            usn,
            reason,
            file_attributes,
            name,
            name_lossless,
        });
        off += rec_len;
    }
    Ok((next_usn, records))
}

/// Extracts overlay candidates from parsed USN V2 records without mutating any index graph.
/// Handles cumulative `RENAME_OLD | RENAME_NEW | CLOSE` masks cleanly: any record carrying
/// `FILE_CREATE` or `RENAME_NEW_NAME` (and not simultaneously `FILE_DELETE`) is forwarded for
/// live `PathGuard` verification.
pub fn extract_overlay_candidates(records: &[UsnRecordV2]) -> Vec<UsnOverlayCandidate> {
    let mut out = Vec::new();
    for rec in records {
        if (rec.reason & USN_REASON_FILE_DELETE) != 0 {
            continue;
        }
        let added_or_renamed = (rec.reason
            & (USN_REASON_FILE_CREATE | USN_REASON_RENAME_NEW_NAME | USN_REASON_HARD_LINK_CHANGE))
            != 0;
        if !added_or_renamed {
            continue;
        }
        if rec.name.is_empty() {
            continue;
        }
        out.push(UsnOverlayCandidate {
            file_ref: rec.file_ref,
            parent_ref: rec.parent_ref,
            name: rec.name.clone(),
            is_dir: (rec.file_attributes & FILE_ATTRIBUTE_DIRECTORY_BIT) != 0,
            is_reparse: (rec.file_attributes & FILE_ATTRIBUTE_REPARSE_BIT) != 0,
            name_lossless: rec.name_lossless,
        });
    }
    out
}

#[cfg(windows)]
mod win_usn {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_JOURNAL_DELETE_IN_PROGRESS,
        ERROR_JOURNAL_ENTRY_DELETED, ERROR_JOURNAL_NOT_ACTIVE, GENERIC_READ, HANDLE,
        INVALID_HANDLE_VALUE,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::{FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_USN_JOURNAL};
    use windows::core::PCWSTR;

    #[repr(C)]
    #[derive(Default)]
    struct UsnJournalDataV0 {
        usn_journal_id: u64,
        first_usn: i64,
        next_usn: i64,
        lowest_valid_usn: i64,
        max_usn: i64,
        maximum_size: u64,
        allocation_delta: u64,
    }

    #[repr(C)]
    struct ReadUsnJournalDataV0 {
        start_usn: i64,
        reason_mask: u32,
        return_only_on_close: u32,
        timeout: u64,
        bytes_to_wait_for: u64,
        usn_journal_id: u64,
    }

    struct VolumeHandle(HANDLE);
    impl Drop for VolumeHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() && self.0 != INVALID_HANDLE_VALUE {
                // SAFETY: The guard owns a successful volume open and excludes invalid handle sentinels.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    fn map_err(err: &windows::core::Error) -> UsnProbeError {
        let code = err.code().0 as u32 & 0xFFFF;
        if code == ERROR_JOURNAL_NOT_ACTIVE.0 || code == ERROR_JOURNAL_DELETE_IN_PROGRESS.0 {
            UsnProbeError::NotActive
        } else if code == ERROR_JOURNAL_ENTRY_DELETED.0 {
            UsnProbeError::Wrapped
        } else if code == ERROR_ACCESS_DENIED.0 {
            UsnProbeError::AccessDenied
        } else {
            UsnProbeError::IoFailed
        }
    }

    fn open_vol(raw_vol_path: &str) -> Result<VolumeHandle, UsnProbeError> {
        let wide: Vec<u16> = OsStr::new(raw_vol_path)
            .encode_wide()
            .chain(Some(0))
            .collect();
        // SAFETY: The raw volume path is terminated and lives through the open.
        let h = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        }
        .map_err(|e| map_err(&e))?;
        if h.is_invalid() || h == INVALID_HANDLE_VALUE {
            return Err(UsnProbeError::IoFailed);
        }
        Ok(VolumeHandle(h))
    }

    fn query_journal(h: &VolumeHandle) -> Result<UsnJournalDataV0, UsnProbeError> {
        let mut data = UsnJournalDataV0::default();
        let mut ret = 0u32;
        // SAFETY: The guard keeps the volume handle live; the writable record matches the journal query.
        unsafe {
            DeviceIoControl(
                h.0,
                FSCTL_QUERY_USN_JOURNAL,
                None,
                0,
                Some((&raw mut data).cast()),
                std::mem::size_of::<UsnJournalDataV0>() as u32,
                Some(&mut ret),
                None,
            )
        }
        .map_err(|e| map_err(&e))?;
        if (ret as usize) < std::mem::size_of::<UsnJournalDataV0>() {
            return Err(UsnProbeError::IoFailed);
        }
        Ok(data)
    }

    pub(super) fn query_anchor(raw_vol_path: &str) -> Option<UsnAnchor> {
        let h = open_vol(raw_vol_path).ok()?;
        let info = query_journal(&h).ok()?;
        (info.usn_journal_id != 0).then_some(UsnAnchor {
            journal_id: info.usn_journal_id,
            usn: info.next_usn,
        })
    }

    pub(super) fn probe_since(
        raw_vol_path: &str,
        anchor: UsnAnchor,
        collect_overlay: bool,
        deadline: Option<Instant>,
        cancel: &CancellationToken,
    ) -> UsnProbeOutcome {
        let h = match open_vol(raw_vol_path) {
            Ok(h) => h,
            Err(UsnProbeError::NotActive | UsnProbeError::AccessDenied) => {
                return UsnProbeOutcome::NoJournal;
            }
            Err(e) => return UsnProbeOutcome::NeedRebuild(format!("打开卷探测 USN 失败：{e:?}")),
        };
        let info = match query_journal(&h) {
            Ok(info) => info,
            Err(UsnProbeError::NotActive) => return UsnProbeOutcome::NoJournal,
            Err(e) => return UsnProbeOutcome::NeedRebuild(format!("查询 USN 日志失败：{e:?}")),
        };
        if info.usn_journal_id != anchor.journal_id {
            return UsnProbeOutcome::NeedRebuild("USN 日志代际变化".into());
        }
        if anchor.usn < info.first_usn || anchor.usn < info.lowest_valid_usn {
            return UsnProbeOutcome::NeedRebuild("USN 游标已回卷".into());
        }
        let high_water = info.next_usn;
        if anchor.usn >= high_water {
            return UsnProbeOutcome::Fresh {
                events: 0,
                overlay: Vec::new(),
            };
        }

        let mut cursor = anchor.usn;
        let mut total_events = 0usize;
        let mut overlay = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];

        while cursor < high_water {
            if cancel.is_cancelled() || deadline.is_some_and(|dl| Instant::now() >= dl) {
                return UsnProbeOutcome::NeedRebuild("USN 探测达到预算或已取消".into());
            }
            let req = ReadUsnJournalDataV0 {
                start_usn: cursor,
                reason_mask: 0xFFFF_FFFF,
                return_only_on_close: 0,
                timeout: 0,
                bytes_to_wait_for: 0,
                usn_journal_id: anchor.journal_id,
            };
            let mut ret = 0u32;
            // SAFETY: The live volume and initialized USN request are borrowed; the buffer covers the advertised output length.
            if let Err(e) = unsafe {
                DeviceIoControl(
                    h.0,
                    FSCTL_READ_USN_JOURNAL,
                    Some((&raw const req).cast()),
                    std::mem::size_of::<ReadUsnJournalDataV0>() as u32,
                    Some(buf.as_mut_ptr().cast()),
                    buf.len() as u32,
                    Some(&mut ret),
                    None,
                )
            } {
                return UsnProbeOutcome::NeedRebuild(format!("读取 USN 失败：{:?}", map_err(&e)));
            }
            let (next_cursor, batch) = match parse_usn_v2_buffer(&buf[..ret as usize]) {
                Ok(parsed) => parsed,
                Err(e) => return UsnProbeOutcome::NeedRebuild(format!("解析 USN 失败：{e:?}")),
            };
            if next_cursor < cursor {
                return UsnProbeOutcome::NeedRebuild("USN 游标倒退".into());
            }
            if batch.is_empty() {
                if next_cursor >= high_water {
                    break;
                }
                return UsnProbeOutcome::NeedRebuild("USN 空批且未达高水位".into());
            }
            for rec in &batch {
                if rec.usn >= high_water {
                    return UsnProbeOutcome::Fresh {
                        events: total_events,
                        overlay,
                    };
                }
                total_events += 1;
                if total_events > MAX_USN_OVERLAY_EVENTS {
                    return UsnProbeOutcome::NeedRebuild(format!(
                        "USN 变更数超过 {MAX_USN_OVERLAY_EVENTS} 条阈值"
                    ));
                }
            }
            if collect_overlay {
                overlay.extend(extract_overlay_candidates(&batch));
            }
            if next_cursor <= cursor {
                return UsnProbeOutcome::NeedRebuild("USN 游标未推进".into());
            }
            cursor = next_cursor;
        }

        UsnProbeOutcome::Fresh {
            events: total_events,
            overlay,
        }
    }
}

/// Captures the current read-only USN anchor before `$MFT` scanning (never enables/creates USN).
pub fn query_usn_anchor(raw_vol_path: &str) -> Option<UsnAnchor> {
    #[cfg(windows)]
    {
        win_usn::query_anchor(raw_vol_path)
    }
    #[cfg(not(windows))]
    {
        let _ = raw_vol_path;
        None
    }
}

/// Read-only USN probe from `anchor` up to current high-water mark.
pub fn probe_usn_since(
    raw_vol_path: &str,
    anchor: UsnAnchor,
    collect_overlay: bool,
    deadline: Option<Instant>,
    cancel: &CancellationToken,
) -> UsnProbeOutcome {
    #[cfg(windows)]
    {
        win_usn::probe_since(raw_vol_path, anchor, collect_overlay, deadline, cancel)
    }
    #[cfg(not(windows))]
    {
        let _ = (raw_vol_path, anchor, collect_overlay, deadline, cancel);
        UsnProbeOutcome::NoJournal
    }
}
