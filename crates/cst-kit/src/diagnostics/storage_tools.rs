use super::scan::SensitivePathFilter;
use super::volume::NativeScanSource;
use super::volume_index::{VolumeIndex, drive_key, is_volume_root};
use super::walk::WalkLimits;
use super::win_native::{Control, DiagnosticSource};
use super::{disk, ls};
use crate::storage::MftFallbackReason;
use crate::storage::cache::StorageSnapshotCache;
use crate::storage::usage::query_usage;
use crate::storage::volume::{query_dir_file_id, query_volume_identity};
use pi_session::ToolDefinition;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub fn definitions(root: &Path, source: Arc<dyn DiagnosticSource>) -> Vec<ToolDefinition> {
    let filter = Arc::new(
        cst_os::KitLayout::new(root)
            .map(|layout| SensitivePathFilter::from_layout(&layout))
            .unwrap_or_default(),
    );
    let index = Arc::new(VolumeIndex::new_production(Arc::new(
        NativeScanSource::with_filter((*filter).clone()),
    )));
    let ls_index = index.clone();
    let ls_source = source.clone();
    let ls_filter = filter.clone();
    let mut ls = ToolDefinition::from_typed(
        "ls",
        "LS",
        "按大小浏览目录直接子项，附占比与统计下界。",
        move |_, input: ls::LsInput, cancel, _, ctx| {
            let index = ls_index.clone();
            let source = ls_source.clone();
            let filter = ls_filter.clone();
            let cwd = PathBuf::from(ctx.cwd());
            async move {
                let value = super::execute(
                    source,
                    (input, cwd),
                    cancel.unwrap_or_default(),
                    Duration::from_secs(215),
                    move |_, (input, cwd), control| {
                        if let Some(top) = input.top
                            && !(1..=50).contains(&top)
                        {
                            return Err("top 必须是 1–50 之间的整数。".into());
                        }
                        let target = resolve(&cwd, &input.path)?;
                        ls::run_with_filter(
                            &index,
                            &target,
                            input.top.unwrap_or(20),
                            control,
                            WalkLimits::unbounded(),
                            &filter,
                        )
                    },
                )
                .await?;
                super::result::diagnostic_result(value)
            }
        },
    );
    ls.prompt_snippet =
        Some("按大小浏览目录，仅统计直接子项，未知大小和未完整统计在结果中说明。".into());
    ls.output_schema = Some(ls_output_schema());
    let disk_filter = filter;
    let mut disk = ToolDefinition::from_typed(
        "disk",
        "Disk",
        "卷空间、物理盘、可靠性与整树占用排行。",
        move |_, input: disk::DiskInput, cancel, _, ctx| {
            let index = index.clone();
            let source = source.clone();
            let filter = disk_filter.clone();
            let cwd = PathBuf::from(ctx.cwd());
            async move {
                let timeout =
                    Duration::from_secs(if matches!(input.scope, disk::DiskScope::Usage) {
                        215
                    } else {
                        30
                    });
                let value = super::execute(
                    source,
                    (input, cwd),
                    cancel.unwrap_or_default(),
                    timeout,
                    move |source, (input, cwd), control| {
                        if let Some(top) = input.top
                            && !(1..=100).contains(&top)
                        {
                            return Err("top 必须是 1–100 之间的整数。".into());
                        }
                        disk::normalize_drive(input.drive.as_deref())?;
                        if !matches!(input.scope, disk::DiskScope::Usage) {
                            return disk::run(source, input, control);
                        }
                        let target =
                            resolve(&cwd, input.path.as_deref().ok_or("usage 需要提供 path。")?)?;
                        let top = input.top.unwrap_or(20);
                        let usage = run_usage_with_filter(&index, &target, top, control, &filter)?;
                        Ok(serde_json::json!({"usage": usage}))
                    },
                )
                .await?;
                super::result::diagnostic_result(value)
            }
        },
    );
    disk.prompt_snippet = Some(
        "查询磁盘空间、设备、SMART 或整卷/目录树占用；管理员权限下本地 NTFS 卷使用统一只读 $MFT 不可变快照加速根目录及大型目录，其余场景使用标准 Win32 并行目录遍历。"
            .into(),
    );
    disk.output_schema = Some(disk_output_schema());
    vec![ls, disk]
}

fn ls_output_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "required": ["path", "totalChildren", "totalSize", "method", "entries"],
        "properties": {
            "path": { "type": "string" },
            "totalChildren": { "type": "integer" },
            "totalSize": { "type": "string" },
            "method": { "type": "string" },
            "entries": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["name", "type"],
                    "properties": {
                        "name": { "type": "string" },
                        "type": { "type": "string" },
                        "bytes": { "type": ["integer", "null"] },
                        "size": { "type": ["string", "null"] },
                        "pct": { "type": ["number", "null"] }
                    }
                }
            },
            "omitted": { "type": "object" },
            "notice": { "type": "string" }
        }
    })
}

pub fn disk_output_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "space": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "drive": { "type": "string" },
                        "totalGB": { "type": "number" },
                        "freeGB": { "type": "number" },
                        "usedPct": { "type": ["number", "null"] }
                    }
                }
            },
            "physicalDisks": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "FriendlyName": { "type": "string" },
                        "SerialNumber": { "type": "string" },
                        "MediaType": { "type": "string" },
                        "BusType": { "type": "string" },
                        "HealthStatus": { "type": "string" },
                        "DeviceId": { "type": "string" },
                        "sizeGB": { "type": ["number", "null"] },
                        "drives": { "type": "array", "items": { "type": "string" } },
                        "isSystemDisk": { "type": "boolean" }
                    }
                }
            },
            "volumes": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "drive": { "type": "string" },
                        "label": { "type": "string" },
                        "fs": { "type": "string" },
                        "totalGB": { "type": ["number", "null"] },
                        "freeGB": { "type": ["number", "null"] },
                        "physicalDiskIds": { "type": "array", "items": { "type": "string" } },
                        "isSystemVolume": { "type": "boolean" }
                    }
                }
            },
            "smart": { "type": ["array", "null"], "items": { "type": "object" } },
            "usage": {
                "type": "object",
                "properties": {
                    "method": { "type": "string" },
                    "root": { "type": "string" },
                    "totalGB": { "type": "number" },
                    "topDirs": { "type": "array", "items": { "type": "object" } },
                    "topFiles": { "type": "array", "items": { "type": "object" } },
                    "extAgg": { "type": "array", "items": { "type": "object" } },
                    "staleFiles": { "type": "array", "items": { "type": "object" } },
                    "notice": { "type": "string" }
                }
            },
            "notice": { "type": "string" }
        }
    })
}

enum MftAttempt {
    NotEligible,
    Succeeded(serde_json::Value),
    Degraded(String),
}

pub fn run_usage(
    index: &VolumeIndex,
    target: &Path,
    top: usize,
    control: &Control,
) -> Result<serde_json::Value, String> {
    run_usage_with_filter(index, target, top, control, &SensitivePathFilter::default())
}

pub fn run_usage_with_filter(
    index: &VolumeIndex,
    target: &Path,
    top: usize,
    control: &Control,
    filter: &SensitivePathFilter,
) -> Result<serde_json::Value, String> {
    let elevated_ntfs = index.allows_mft()
        && cst_os::is_elevated().unwrap_or(false)
        && index
            .filesystem(target)
            .is_some_and(|fs| fs.eq_ignore_ascii_case("NTFS"));

    // Production native Windows path: use the unified read-only `StorageSnapshotCache` for both
    // volume roots and arbitrary subdirectories, rebuilding on cache miss or freshness invalidation.
    if index.uses_unified_mft()
        && elevated_ntfs
        && let Some(drive) = drive_key(target)
    {
        let cache = StorageSnapshotCache::global();
        let deadline = Instant::now() + Duration::from_secs(90).min(control.remaining());
        let dir_file_id = query_dir_file_id(target);

        match cache.get_or_build_for_storage(&drive, filter, &control.cancel, deadline) {
            Ok(snapshot) => {
                control.check()?;
                if let Some((expected_id, val)) =
                    query_usage(&snapshot, dir_file_id, target, top, filter, control)?
                {
                    if query_volume_identity(&drive).ok().as_ref() == Some(&expected_id) {
                        return Ok(val);
                    }
                    let mut fallback = super::walk::usage_with_filter(
                        target,
                        top,
                        control,
                        WalkLimits::unbounded(),
                        filter,
                    )?;
                    fallback["degradedFrom"] = serde_json::json!(
                        MftFallbackReason::VolumeIdentityChanged.to_degraded_from()
                    );
                    fallback["degraded"] = serde_json::json!(true);
                    return Ok(fallback);
                }
                let mut fallback = super::walk::usage_with_filter(
                    target,
                    top,
                    control,
                    WalkLimits::unbounded(),
                    filter,
                )?;
                fallback["degradedFrom"] =
                    serde_json::json!(MftFallbackReason::TargetNotFound.to_degraded_from());
                fallback["degraded"] = serde_json::json!(true);
                return Ok(fallback);
            }
            Err(reason) => {
                control.check()?;
                let mut fallback = super::walk::usage_with_filter(
                    target,
                    top,
                    control,
                    WalkLimits::unbounded(),
                    filter,
                )?;
                fallback["degradedFrom"] = serde_json::json!(reason.to_degraded_from());
                fallback["degraded"] = serde_json::json!(true);
                return Ok(fallback);
            }
        }
    }

    // Injected-mock `VolumeIndex` path (used by offline unit tests with `MockScan`).
    let attempt = if elevated_ntfs && is_volume_root(target) {
        let scan = Control::new(
            control.cancel.child_token(),
            Duration::from_secs(180).min(control.remaining()),
        );
        let fast = index.scan(target, true, &scan);
        if control.cancel.is_cancelled() {
            control.check()?;
        }
        match fast {
            Ok(Some(snapshot)) => {
                if !index.is_current(&snapshot, target) {
                    MftAttempt::Degraded("扫描期间卷身份变化".into())
                } else {
                    MftAttempt::Succeeded(snapshot.usage(
                        target,
                        top,
                        snapshot.identity.as_ref().map(|id| id.filesystem.as_str()),
                    ))
                }
            }
            Ok(None) => MftAttempt::Degraded("卷身份无法确认或未生成索引快照".into()),
            Err(error) => {
                control.check()?;
                MftAttempt::Degraded(error)
            }
        }
    } else {
        MftAttempt::NotEligible
    };

    match attempt {
        MftAttempt::Succeeded(value) => Ok(value),
        MftAttempt::NotEligible => {
            super::walk::usage_with_filter(target, top, control, WalkLimits::unbounded(), filter)
        }
        MftAttempt::Degraded(reason) => {
            let mut value = super::walk::usage_with_filter(
                target,
                top,
                control,
                WalkLimits::unbounded(),
                filter,
            )?;
            value["degradedFrom"] = serde_json::json!(format!("native-mft: {reason}"));
            value["degraded"] = serde_json::json!(true);
            Ok(value)
        }
    }
}

/// Resolves user-supplied directory path, normalizing bare Windows drive letters (`"C:"`) to the
/// drive root (`"C:\"`) instead of Windows drive-relative current directory semantics.
pub(crate) fn normalize_path_input(input: &str) -> String {
    let trimmed = input.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        format!("{trimmed}\\")
    } else {
        trimmed.to_owned()
    }
}

fn resolve(cwd: &Path, input: &str) -> Result<PathBuf, String> {
    if input.trim().is_empty() {
        return Err("目录路径不能为空。".into());
    }
    let normalized = normalize_path_input(input);
    let target = cwd.join(normalized);
    let meta = std::fs::symlink_metadata(&target)
        .map_err(|err| super::walk::map_dir_metadata_err(&err))?;
    if super::walk::linked(&meta) || !meta.is_dir() {
        return Err(
            "目标路径不是普通目录（可能是文件、符号链接、目录联接或云占位目录），请改查真实目标目录或上级目录。"
                .into(),
        );
    }
    target.canonicalize().map_err(|_| {
        "目标目录路径无法解析（可能存在失效挂载点、权限受限或非法路径段），请核对路径后重试。"
            .into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_drive_letter_normalizes_to_volume_root() {
        assert_eq!(normalize_path_input("C:"), "C:\\");
        assert_eq!(normalize_path_input(" d: "), "d:\\");
        assert_eq!(normalize_path_input("C:\\Windows"), "C:\\Windows");
        assert_eq!(normalize_path_input("sub\\dir"), "sub\\dir");
    }

    #[test]
    fn resolve_distinguishes_empty_dir_and_missing_dir() {
        let base = std::env::temp_dir().join(format!("cst-resolve-{}", uuid::Uuid::new_v4()));
        let empty = base.join("empty_sub");
        std::fs::create_dir_all(&empty).unwrap();

        let resolved = resolve(&base, "empty_sub").unwrap();
        assert_eq!(resolved, empty.canonicalize().unwrap());

        let missing_err = resolve(&base, "does_not_exist").unwrap_err();
        assert_eq!(missing_err, "目标目录不存在。");

        std::fs::remove_dir_all(&base).unwrap();
    }
}
