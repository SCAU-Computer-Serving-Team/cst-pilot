//! Windows volume identity, alignment, physical space counter, and directory ACL helpers.

use crate::diagnostics::volume_index::{VolumeIdentity, display_path};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirAclCheck {
    Allowed,
    AccessDenied,
    Mismatch,
}

/// Filters `ls` child directory slots using per-directory ACL/identity results.
/// - Target directory must be `Allowed`; otherwise abort lookup (`None`).
/// - An `AccessDenied` direct child directory (such as `C:\System Volume Information` or
///   `C:\Windows\CSC` even under elevation) is omitted (`None`) and marks the lookup `incomplete`,
///   allowing all accessible siblings to stay on the `$MFT` fast path.
/// - Any `Mismatch` (identity drift or reparse point) aborts lookup (`None`).
pub fn filter_ls_slots_by_acl(
    target_status: DirAclCheck,
    slot_dids: Vec<(usize, usize)>,
    results: &mut [Option<(&'static str, u64)>],
    mut check_child: impl FnMut(usize, usize) -> DirAclCheck,
) -> Option<(Vec<(usize, usize)>, bool)> {
    if target_status != DirAclCheck::Allowed {
        return None;
    }
    let mut verified = Vec::with_capacity(slot_dids.len());
    let mut incomplete = false;
    for (slot, did) in slot_dids {
        match check_child(slot, did) {
            DirAclCheck::Allowed => verified.push((slot, did)),
            DirAclCheck::AccessDenied => {
                results[slot] = None;
                incomplete = true;
            }
            DirAclCheck::Mismatch => return None,
        }
    }
    Some((verified, incomplete))
}

/// Splits a canonical Windows path into `(drive_upper, optional_subtree_rel_forward_slash)`.
pub fn split_windows_drive_and_subtree(path: &Path) -> Option<(String, Option<String>)> {
    let text = display_path(path);
    let bytes = text.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return None;
    }
    let drive = text[..2].to_ascii_uppercase();
    let rest = text[2..].trim_matches(['\\', '/']);
    let subtree = if rest.is_empty() {
        None
    } else {
        Some(rest.replace('\\', "/"))
    };
    Some((drive, subtree))
}

/// Returns the raw volume device path preferring stable `\\?\Volume{...}` GUID over `\\.\C:`.
pub fn raw_volume_device_path(drive_upper: &str, volume_guid: Option<&str>) -> String {
    volume_guid
        .map(|g| g.trim_end_matches('\\').to_owned())
        .filter(|g| g.starts_with(r"\\?\Volume{"))
        .unwrap_or_else(|| format!(r"\\.\{drive_upper}"))
}

#[cfg(windows)]
pub fn query_volume_identity(drive: &str) -> Result<VolumeIdentity, String> {
    use std::fs;
    use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetDriveTypeW, GetFileInformationByHandle,
        GetVolumeInformationW, GetVolumeNameForVolumeMountPointW,
    };
    use windows::core::PCWSTR;

    const DRIVE_FIXED: u32 = 3;
    const DRIVE_REMOVABLE: u32 = 2;

    if drive.len() != 2 || !drive.as_bytes()[0].is_ascii_alphabetic() || drive.as_bytes()[1] != b':'
    {
        return Err("卷身份查询需要有效盘符。".into());
    }
    let path = format!("{drive}\\");
    let wide: Vec<u16> = std::ffi::OsStr::new(&path)
        .encode_wide()
        .chain(Some(0))
        .collect();
    // SAFETY: The drive-root string is NUL-terminated and remains live during the call.
    let drive_type = unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) };
    if drive_type != DRIVE_FIXED && drive_type != DRIVE_REMOVABLE {
        return Err("目标卷不是本地固定或可移动磁盘。".into());
    }
    let mut guid_buf = [0u16; 128];
    let volume_guid =
        // SAFETY: The root string is NUL-terminated and the GUID output slice is writable.
        unsafe { GetVolumeNameForVolumeMountPointW(PCWSTR(wide.as_ptr()), &mut guid_buf).ok() }
            .map(|()| {
                let len = guid_buf
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(guid_buf.len());
                String::from_utf16_lossy(&guid_buf[..len])
            })
            .filter(|g| !g.is_empty());

    let mut serial = 0u32;
    let mut filesystem = [0u16; 64];
    // SAFETY: The root string is NUL-terminated and the serial and filesystem outputs are writable.
    unsafe {
        GetVolumeInformationW(
            PCWSTR(wide.as_ptr()),
            None,
            Some(&mut serial),
            None,
            None,
            Some(&mut filesystem),
        )
    }
    .map_err(|_| "卷信息无法读取。")?;
    let file = fs::OpenOptions::new()
        .read(true)
        .access_mode(0)
        .share_mode(7)
        .custom_flags(0x02000000)
        .open(&path)
        .map_err(|_| "卷根目录无法打开。")?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: The file keeps the borrowed handle open and the output record is writable.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }
        .map_err(|_| "卷根目录身份无法读取。")?;
    if serial == 0 || serial != info.dwVolumeSerialNumber {
        return Err("卷身份不稳定。".into());
    }
    let len = filesystem
        .iter()
        .position(|c| *c == 0)
        .unwrap_or(filesystem.len());
    Ok(VolumeIdentity {
        serial,
        filesystem: String::from_utf16_lossy(&filesystem[..len]),
        root_created: ((info.ftCreationTime.dwHighDateTime as u64) << 32)
            | info.ftCreationTime.dwLowDateTime as u64,
        volume_guid,
    })
}

#[cfg(not(windows))]
pub fn query_volume_identity(_drive: &str) -> Result<VolumeIdentity, String> {
    Err("卷身份查询仅支持 Windows。".into())
}

/// Reads the live physical used-bytes counter (`total - free`) for a volume via
/// `GetDiskFreeSpaceExW`. Measured P50 = 26.8 µs on Windows 11.
#[cfg(windows)]
pub fn query_volume_used_bytes(drive_upper: &str) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::PCWSTR;

    let root = format!("{drive_upper}\\");
    let wide: Vec<u16> = std::ffi::OsStr::new(&root)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut free_caller = 0u64;
    let mut total_bytes = 0u64;
    let mut total_free = 0u64;
    // SAFETY: The root string is NUL-terminated and all three u64 outputs are writable.
    unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            Some(&mut free_caller),
            Some(&mut total_bytes),
            Some(&mut total_free),
        )
    }
    .ok()?;
    Some(total_bytes.saturating_sub(total_free))
}

#[cfg(not(windows))]
pub fn query_volume_used_bytes(_drive_upper: &str) -> Option<u64> {
    None
}

#[cfg(windows)]
pub fn query_volume_alignment(raw_path: &str) -> usize {
    use std::ffi::OsStr;
    use std::mem::{size_of, zeroed};
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::{
        DISK_GEOMETRY_EX, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_STORAGE_QUERY_PROPERTY,
        PropertyStandardQuery, STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR, STORAGE_PROPERTY_QUERY,
        StorageAccessAlignmentProperty,
    };
    use windows::core::PCWSTR;

    let wide: Vec<u16> = OsStr::new(raw_path).encode_wide().chain(Some(0)).collect();
    // SAFETY: The raw-device path is a live NUL-terminated string; no template handle is supplied.
    let handle = match unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    } {
        Ok(h) if !h.is_invalid() && h != INVALID_HANDLE_VALUE => h,
        _ => return 4096,
    };
    struct Guard(HANDLE);
    impl Drop for Guard {
        fn drop(&mut self) {
            debug_assert!(!self.0.is_invalid());
            // SAFETY: The guard owns a successful handle acquisition with invalid values excluded.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
    let _guard = Guard(handle);

    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageAccessAlignmentProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    // SAFETY: Alignment descriptor fields are integers and permit all-zero initialization.
    let mut align_desc: STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR = unsafe { zeroed() };
    let mut ret = 0u32;
    // SAFETY: The device handle is live and the input query and writable descriptor have the advertised sizes.
    if unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&raw const query).cast()),
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some((&raw mut align_desc).cast()),
            size_of::<STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR>() as u32,
            Some(&mut ret),
            None,
        )
    }
    .is_ok()
        && (ret as usize) >= size_of::<STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR>()
    {
        let candidate = (align_desc.BytesPerPhysicalSector as usize)
            .max(align_desc.BytesPerLogicalSector as usize);
        if candidate.is_power_of_two() && (512..=65_536).contains(&candidate) {
            return candidate;
        }
    }

    // SAFETY: The geometry record contains integer fields and inline bytes, all valid when zeroed.
    let mut geom: DISK_GEOMETRY_EX = unsafe { zeroed() };
    ret = 0;
    // SAFETY: The device handle is live and the geometry out record matches the advertised size.
    if unsafe {
        DeviceIoControl(
            handle,
            IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
            None,
            0,
            Some((&raw mut geom).cast()),
            size_of::<DISK_GEOMETRY_EX>() as u32,
            Some(&mut ret),
            None,
        )
    }
    .is_ok()
        && (ret as usize) >= size_of::<DISK_GEOMETRY_EX>()
    {
        let bps = geom.Geometry.BytesPerSector as usize;
        if bps.is_power_of_two() && (512..=65_536).contains(&bps) {
            return bps;
        }
    }
    4096
}

#[cfg(not(windows))]
pub fn query_volume_alignment(_raw_path: &str) -> usize {
    4096
}

#[cfg(windows)]
pub fn query_dir_file_id(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle, OPEN_EXISTING,
    };
    use windows::core::PCWSTR;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: The path is NUL-terminated and lives through the open.
    let h = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_LIST_DIRECTORY.0 | FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .ok()?;
    if h == INVALID_HANDLE_VALUE || h.is_invalid() {
        return None;
    }
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: The opened handle is live and the file-information record is writable.
    let ok = unsafe { GetFileInformationByHandle(h, &mut info) }.is_ok();
    // SAFETY: This function owns the successful open result and closes it here.
    unsafe {
        let _ = CloseHandle(h);
    }
    if !ok {
        return None;
    }
    let id = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
    (id != 0).then_some(id)
}

#[cfg(not(windows))]
pub fn query_dir_file_id(_path: &Path) -> Option<u64> {
    None
}

/// Verifies that `path` grants `FILE_LIST_DIRECTORY`, is a real non-reparse directory,
/// and resolves to the exact `(expected_serial, expected_file_ref)` stored in the snapshot.
#[cfg(windows)]
pub fn verify_dir_acl_and_identity(
    path: &Path,
    expected_serial: u32,
    expected_file_ref: u64,
) -> DirAclCheck {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, GetFileInformationByHandle, OPEN_EXISTING,
    };
    use windows::core::PCWSTR;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: The path is NUL-terminated and lives through the open.
    let h = match unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_LIST_DIRECTORY.0 | FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    } {
        Ok(h) if !h.is_invalid() && h != INVALID_HANDLE_VALUE => h,
        Err(e) => {
            let code = e.code().0 as u32 & 0xFFFF;
            if code == ERROR_ACCESS_DENIED.0 {
                return DirAclCheck::AccessDenied;
            }
            return DirAclCheck::Mismatch;
        }
        Ok(_) => return DirAclCheck::Mismatch,
    };
    struct Guard(HANDLE);
    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: The guard owns the validated open result and closes it once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
    let _g = Guard(h);
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: The guard keeps the handle open and the info record is writable.
    if unsafe { GetFileInformationByHandle(h, &mut info) }.is_err() {
        return DirAclCheck::Mismatch;
    }
    if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) == 0
        || (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
    {
        return DirAclCheck::Mismatch;
    }
    if expected_serial != 0 && info.dwVolumeSerialNumber != expected_serial {
        return DirAclCheck::Mismatch;
    }
    let actual_id = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
    if actual_id != 0 && actual_id == expected_file_ref {
        DirAclCheck::Allowed
    } else {
        DirAclCheck::Mismatch
    }
}

#[cfg(not(windows))]
pub fn verify_dir_acl_and_identity(
    _path: &Path,
    _expected_serial: u32,
    _expected_file_ref: u64,
) -> DirAclCheck {
    DirAclCheck::Allowed
}
