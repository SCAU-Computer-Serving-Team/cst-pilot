//! Unified read-only Windows storage diagnostic & file-search engine (`ls`, `disk(usage)`, `fffind`).
//!
//! Architecture invariants (ADR-034):
//! 1. Single-pass streaming immutable snapshots (`Arc<VolumeSnapshot>`), zero in-place mutation.
//! 2. Adaptive dual-tier cutoff: `R <= 6M` -> `FullFileSnapshot`, `6M < R <= 20M` -> `DirSummarySnapshot`.
//! 3. Triple orthogonal freshness gate: `GetDiskFreeSpaceExW` (`ΔUsed >= 64 MiB`), read-only USN probe
//!    (`> 5,000` events or journal rollover), and `300s` freshness TTL; 6-volume / 512 MiB LRU cache
//!    with `180s` idle eviction (see [`STORAGE_CACHE_LIMITS`]).
//! 4. Per-entry fault tolerance & per-subdirectory ACL isolation.
//! 5. Standard Win32 `CreateFileW` + `FileIdBothDirectoryInfo` parallel walk fallback.

pub mod cache;
pub mod fff_adapter;
pub mod freshness;
pub mod ls;
pub mod mft_snapshot;
pub mod usage;
pub mod volume;

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::time::Duration;

/// Single typed source of truth for storage snapshot freshness and LRU cache limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StorageCacheLimits {
    pub snapshot_ttl: Duration,
    pub idle_evict_ttl: Duration,
    pub max_cached_volumes: usize,
    pub max_cached_bytes: usize,
}

/// Canonical storage cache limits shared by `freshness` and `cache`.
pub const STORAGE_CACHE_LIMITS: StorageCacheLimits = StorageCacheLimits {
    snapshot_ttl: freshness::SNAPSHOT_TTL,
    idle_evict_ttl: cache::IDLE_EVICT_TTL,
    max_cached_volumes: cache::MAX_CACHED_VOLUMES,
    max_cached_bytes: cache::MAX_CACHED_BYTES,
};

fn env_truthy(name: &str) -> bool {
    std::env::var(name)
        .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "YES"))
        .unwrap_or(false)
}

/// Kill-switch that overrides any enable setting and blocks MFT scanning, cache reads, and USN probes.
pub fn mft_disabled_by_env() -> bool {
    env_truthy("CST_DISABLE_MFT")
}

/// Raw `$MFT` reads are enabled by default for elevated local NTFS volumes unless `CST_DISABLE_MFT=1`.
pub fn mft_enabled() -> bool {
    !mft_disabled_by_env()
}

/// Deterministic fast 64-bit integer hasher for MFT `file_ref -> dir_idx` lookups.
/// Benchmarked at 1.69x faster snapshot assembly on 8M records compared to SipHash.
#[derive(Default)]
pub struct FastU64Hasher(u64);

impl Hasher for FastU64Hasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        for &b in bytes {
            h = h
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                .wrapping_add(u64::from(b));
        }
        self.0 = h;
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (i ^ (i >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        self.0 ^= self.0 >> 27;
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.write_u64(u64::from(i));
    }
}

#[derive(Clone, Copy, Default)]
pub struct FastU64BuildHasher;

impl BuildHasher for FastU64BuildHasher {
    type Hasher = FastU64Hasher;

    #[inline]
    fn build_hasher(&self) -> Self::Hasher {
        FastU64Hasher::default()
    }
}

pub type FastU64Map<V> = HashMap<u64, V, FastU64BuildHasher>;

#[inline]
pub fn fast_u64_map_with_capacity<V>(cap: usize) -> FastU64Map<V> {
    HashMap::with_capacity_and_hasher(cap, FastU64BuildHasher)
}

/// Structured reason explaining why a query bypassed or fell back from `$MFT` to Win32 `walk`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MftFallbackReason {
    DisabledByEnv,
    NotElevated,
    NotNtfs(String),
    SubstVolume,
    VolumeOpenFailed(String),
    RecordLimitExceeded(u64),
    CorruptMft(String),
    DirOnlySnapshot,
    TimedOut,
    TargetNotFound,
    VolumeIdentityChanged,
    UsnUnavailable(String),
    IoError(String),
}

impl MftFallbackReason {
    pub fn to_reason_string(&self) -> String {
        match self {
            Self::DisabledByEnv => "已通过 CST_DISABLE_MFT 禁用 $MFT 直读".into(),
            Self::NotElevated => "当前非管理员权限，无法直读 NTFS $MFT".into(),
            Self::NotNtfs(fs) => format!("文件系统为 {fs}，仅本地 NTFS 支持 $MFT 直读"),
            Self::SubstVolume => "SUBST 映射目录不走整卷 $MFT 索引".into(),
            Self::VolumeOpenFailed(msg) => format!("无法以只读方式打开卷：{msg}"),
            Self::RecordLimitExceeded(recs) => {
                format!("$MFT 记录数（{recs}）超过上限，已回退目录遍历")
            }
            Self::CorruptMft(msg) => format!("$MFT 元数据损坏：{msg}"),
            Self::DirOnlySnapshot => "超大卷已降档为仅目录快照，文件检索回退目录遍历".into(),
            Self::TimedOut => "$MFT 构建或查询达到时间预算，已回退目录遍历".into(),
            Self::TargetNotFound => "目标目录未在卷快照中定位，已回退目录遍历".into(),
            Self::VolumeIdentityChanged => "扫描期间卷身份变化，已回退目录遍历".into(),
            Self::UsnUnavailable(msg) => format!("USN 日志不可用：{msg}"),
            Self::IoError(msg) => msg.clone(),
        }
    }

    pub fn to_degraded_from(&self) -> String {
        format!("native-mft: {}", self.to_reason_string())
    }
}
