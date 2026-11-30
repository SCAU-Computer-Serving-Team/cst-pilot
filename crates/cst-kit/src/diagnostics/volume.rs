use super::scan::{ScanSnapshot, SensitivePathFilter};
use super::volume_index::{ScanSource, VolumeIdentity};
use super::win_native::Control;

#[derive(Default)]
pub struct NativeScanSource {
    #[allow(dead_code)]
    filter: SensitivePathFilter,
}

impl NativeScanSource {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_filter(filter: SensitivePathFilter) -> Self {
        Self { filter }
    }
}

impl ScanSource for NativeScanSource {
    fn is_native_windows_source(&self) -> bool {
        cfg!(windows)
    }

    fn identity(&self, drive: &str) -> Result<VolumeIdentity, String> {
        volume_identity(drive)
    }

    fn scan_volume(&self, drive: &str, control: &Control) -> Result<ScanSnapshot, String> {
        control.check()?;
        if !crate::storage::mft_enabled() {
            return Err("原生 $MFT 直读已通过 CST_DISABLE_MFT 禁用，当前使用目录遍历。".into());
        }
        let identity = volume_identity(drive)?;
        if !identity.filesystem.eq_ignore_ascii_case("NTFS") {
            return Err(format!(
                "卷 {drive} 文件系统为 {}，仅本地 NTFS 支持原生 $MFT 索引。",
                identity.filesystem
            ));
        }
        if !cst_os::is_elevated().unwrap_or(false) {
            return Err("当前非管理员权限，无法直读 NTFS 主文件表（$MFT）。".into());
        }
        Err("生产路径由统一 storage 引擎接管。".into())
    }
}

pub(crate) fn volume_identity(drive: &str) -> Result<VolumeIdentity, String> {
    crate::storage::volume::query_volume_identity(drive)
}
