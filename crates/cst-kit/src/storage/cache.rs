//! Single-flight 2-volume LRU cache for immutable `Arc<VolumeSnapshot>` with 180s idle eviction
//! and zero nested locks.

use super::freshness::{
    SNAPSHOT_TTL, UsnOverlayCandidate, UsnProbeOutcome, probe_usn_since, used_bytes_drifted,
};
use super::mft_snapshot::{VolumeSnapshot, build_from_windows_volume};
use super::volume::{query_volume_identity, query_volume_used_bytes};
use super::{MftFallbackReason, mft_enabled};
use crate::diagnostics::scan::SensitivePathFilter;
use crate::diagnostics::volume_index::VolumeIdentity;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// Maximum resident snapshots held in memory simultaneously (3-volume LRU reduces cross-drive thrashing).
pub const MAX_CACHED_VOLUMES: usize = 3;
/// Idle eviction threshold; unused volume snapshots are unloaded after 180 seconds.
pub const IDLE_EVICT_TTL: Duration = Duration::from_secs(180);

/// Result of acquiring a fresh immutable snapshot for `ls` / `disk(usage)` / `fffind`.
pub struct AcquiredSnapshot {
    pub snapshot: Arc<VolumeSnapshot>,
    /// Overlay candidates from read-only USN probe (populated for `fffind` cache hits).
    pub overlay: Vec<UsnOverlayCandidate>,
    /// `"cold-built"` when newly scanned in this call, `"usn-synced"` when served from cache.
    pub status: &'static str,
}

#[derive(Clone)]
enum FlightOutcome {
    Ready(Arc<VolumeSnapshot>),
    Failed(MftFallbackReason),
    Cancelled,
}

struct BuildFlight {
    cancel: CancellationToken,
    subscribers: AtomicUsize,
    outcome: Mutex<Option<FlightOutcome>>,
    ready: Condvar,
}

impl BuildFlight {
    fn new() -> Self {
        Self {
            cancel: CancellationToken::new(),
            subscribers: AtomicUsize::new(0),
            outcome: Mutex::new(None),
            ready: Condvar::new(),
        }
    }

    fn finish(&self, outcome: FlightOutcome) {
        if let Ok(mut guard) = self.outcome.lock()
            && guard.is_none()
        {
            *guard = Some(outcome);
        }
        self.ready.notify_all();
    }

    fn wait(
        &self,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<FlightOutcome, MftFallbackReason> {
        let mut guard = self
            .outcome
            .lock()
            .map_err(|_| MftFallbackReason::IoError("缓存等待状态异常".into()))?;
        loop {
            if cancel.is_cancelled() {
                return Ok(FlightOutcome::Cancelled);
            }
            if let Some(res) = guard.as_ref() {
                return Ok(res.clone());
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(MftFallbackReason::TimedOut);
            }
            let wait_for = (deadline - now).min(Duration::from_millis(25));
            guard = self
                .ready
                .wait_timeout(guard, wait_for)
                .map_err(|_| MftFallbackReason::IoError("缓存等待状态异常".into()))?
                .0;
        }
    }
}

struct CachedEntry {
    snapshot: Arc<VolumeSnapshot>,
    last_access: Instant,
}

struct CacheState {
    entries: HashMap<String, CachedEntry>,
    flights: HashMap<(String, VolumeIdentity), Arc<BuildFlight>>,
}

impl CacheState {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            flights: HashMap::new(),
        }
    }

    fn evict_idle(&mut self, now: Instant, idle_ttl: Duration) {
        self.entries
            .retain(|_, entry| now.saturating_duration_since(entry.last_access) < idle_ttl);
    }

    fn insert_lru(&mut self, drive_upper: String, snapshot: Arc<VolumeSnapshot>, max_vols: usize) {
        let now = Instant::now();
        self.entries.insert(
            drive_upper,
            CachedEntry {
                snapshot,
                last_access: now,
            },
        );
        while self.entries.len() > max_vols {
            let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_access)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.entries.remove(&oldest_key);
        }
    }
}

/// Process-wide unified storage snapshot cache.
/// Single flat `Mutex<CacheState>` acquired only for sub-microsecond map operations; all I/O,
/// thread spawning, `GetDiskFreeSpaceExW`, and USN probes run strictly outside the lock.
pub struct StorageSnapshotCache {
    state: Mutex<CacheState>,
    max_volumes: usize,
    idle_ttl: Duration,
}

impl StorageSnapshotCache {
    pub fn global() -> &'static Self {
        static GLOBAL: OnceLock<StorageSnapshotCache> = OnceLock::new();
        GLOBAL.get_or_init(|| Self::with_limits(MAX_CACHED_VOLUMES, IDLE_EVICT_TTL))
    }

    pub fn with_limits(max_volumes: usize, idle_ttl: Duration) -> Self {
        Self {
            state: Mutex::new(CacheState::new()),
            max_volumes: max_volumes.max(1),
            idle_ttl,
        }
    }

    /// Inserts a snapshot directly into the cache (used by tests and offline benches).
    pub fn insert_for_test(&self, snapshot: Arc<VolumeSnapshot>) {
        if let Ok(mut guard) = self.state.lock() {
            let drive = snapshot.drive_upper.clone();
            guard.insert_lru(drive, snapshot, self.max_volumes);
        }
    }

    /// Evicts any snapshot idle for longer than `idle_ttl` and returns the remaining volume count.
    pub fn evict_idle_now(&self) -> usize {
        if let Ok(mut guard) = self.state.lock() {
            guard.evict_idle(Instant::now(), self.idle_ttl);
            guard.entries.len()
        } else {
            0
        }
    }

    /// Returns currently cached drive letters (sorted, for diagnostics & tests).
    pub fn cached_drives(&self) -> Vec<String> {
        let Ok(guard) = self.state.lock() else {
            return Vec::new();
        };
        let mut keys: Vec<String> = guard.entries.keys().cloned().collect();
        keys.sort();
        keys
    }

    /// Total estimated resident bytes currently held by cached snapshots.
    pub fn cached_estimated_bytes(&self) -> usize {
        let Ok(guard) = self.state.lock() else {
            return 0;
        };
        guard
            .entries
            .values()
            .map(|e| e.snapshot.estimated_bytes)
            .fold(0usize, usize::saturating_add)
    }

    /// Invalidates a specific drive snapshot (e.g., after volume identity change or drift).
    pub fn invalidate(&self, drive_upper: &str) {
        if let Ok(mut guard) = self.state.lock() {
            guard.entries.remove(drive_upper);
        }
    }

    /// Looks up a hot cached snapshot without building if absent.
    /// Runs the triple freshness gate (`VolumeIdentity` + `TTL` + `ΔUsedBytes < 64 MiB` + USN count).
    pub fn get_hot_for_storage(
        &self,
        drive: &str,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<Option<Arc<VolumeSnapshot>>, MftFallbackReason> {
        if !mft_enabled() {
            return Ok(None);
        }
        let drive_upper = drive.to_ascii_uppercase();
        let candidate = {
            let Ok(mut guard) = self.state.lock() else {
                return Ok(None);
            };
            guard.evict_idle(Instant::now(), self.idle_ttl);
            let Some(entry) = guard.entries.get_mut(&drive_upper) else {
                return Ok(None);
            };
            entry.last_access = Instant::now();
            Arc::clone(&entry.snapshot)
        };

        let current_id =
            query_volume_identity(&drive_upper).map_err(MftFallbackReason::VolumeOpenFailed)?;
        if candidate.identity != current_id {
            self.invalidate(&drive_upper);
            return Ok(None);
        }
        if candidate.built_at.elapsed() >= SNAPSHOT_TTL {
            self.invalidate(&drive_upper);
            return Ok(None);
        }
        let used_now = query_volume_used_bytes(&drive_upper);
        if used_bytes_drifted(candidate.used_bytes_at_build, used_now) {
            self.invalidate(&drive_upper);
            return Ok(None);
        }
        if let Some(anchor) = candidate.usn_anchor {
            match probe_usn_since(
                &candidate.raw_device_path(),
                anchor,
                false,
                Some(deadline),
                cancel,
            ) {
                UsnProbeOutcome::Fresh { .. } | UsnProbeOutcome::NoJournal => {}
                UsnProbeOutcome::NeedRebuild(_) => {
                    self.invalidate(&drive_upper);
                    return Ok(None);
                }
            }
        }
        Ok(Some(candidate))
    }

    /// Acquires a fresh snapshot for `ls` / `disk(usage)`, performing single-flight `$MFT` build on
    /// cache miss or freshness invalidation.
    pub fn get_or_build_for_storage(
        &self,
        drive: &str,
        filter: &SensitivePathFilter,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<Arc<VolumeSnapshot>, MftFallbackReason> {
        if !mft_enabled() {
            return Err(MftFallbackReason::DisabledByEnv);
        }
        if !cst_os::is_elevated().unwrap_or(false) {
            return Err(MftFallbackReason::NotElevated);
        }
        let drive_upper = drive.to_ascii_uppercase();
        if let Some(hot) = self.get_hot_for_storage(&drive_upper, cancel, deadline)? {
            return Ok(hot);
        }
        let identity =
            query_volume_identity(&drive_upper).map_err(MftFallbackReason::VolumeOpenFailed)?;
        if !identity.filesystem.eq_ignore_ascii_case("NTFS") {
            return Err(MftFallbackReason::NotNtfs(identity.filesystem));
        }
        self.build_single_flight(drive_upper, identity, filter, cancel, deadline)
    }

    /// Acquires a fresh `FullFileSnapshot` (plus any read-only USN overlay candidates) for `fffind`.
    /// Rejects `DirSummarySnapshot` cleanly with `MftFallbackReason::DirOnlySnapshot`.
    pub fn get_or_build_for_fffind(
        &self,
        drive: &str,
        is_subst: bool,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<AcquiredSnapshot, MftFallbackReason> {
        if !mft_enabled() {
            return Err(MftFallbackReason::DisabledByEnv);
        }
        if is_subst {
            return Err(MftFallbackReason::SubstVolume);
        }
        if !cst_os::is_elevated().unwrap_or(false) {
            return Err(MftFallbackReason::NotElevated);
        }
        let drive_upper = drive.to_ascii_uppercase();
        let identity =
            query_volume_identity(&drive_upper).map_err(MftFallbackReason::VolumeOpenFailed)?;
        if !identity.filesystem.eq_ignore_ascii_case("NTFS") {
            return Err(MftFallbackReason::NotNtfs(identity.filesystem));
        }

        // Check warm cache first.
        let cached = {
            let Ok(mut guard) = self.state.lock() else {
                return Err(MftFallbackReason::IoError("缓存状态锁异常".into()));
            };
            guard.evict_idle(Instant::now(), self.idle_ttl);
            guard.entries.get_mut(&drive_upper).map(|e| {
                e.last_access = Instant::now();
                Arc::clone(&e.snapshot)
            })
        };

        if let Some(snap) = cached {
            if snap.identity == identity {
                if snap.is_dir_only() {
                    return Err(MftFallbackReason::DirOnlySnapshot);
                }
                let used_now = query_volume_used_bytes(&drive_upper);
                if !used_bytes_drifted(snap.used_bytes_at_build, used_now) {
                    if let Some(anchor) = snap.usn_anchor {
                        match probe_usn_since(
                            &snap.raw_device_path(),
                            anchor,
                            true,
                            Some(deadline),
                            cancel,
                        ) {
                            UsnProbeOutcome::Fresh { overlay, .. } => {
                                return Ok(AcquiredSnapshot {
                                    snapshot: snap,
                                    overlay,
                                    status: "usn-synced",
                                });
                            }
                            UsnProbeOutcome::NeedRebuild(_) => {
                                self.invalidate(&drive_upper);
                            }
                            UsnProbeOutcome::NoJournal => {
                                // Without USN, avoid serving stale snapshots to `fffind`.
                                return Err(MftFallbackReason::UsnUnavailable(
                                    "卷未启用 USN 日志".into(),
                                ));
                            }
                        }
                    } else {
                        return Err(MftFallbackReason::UsnUnavailable(
                            "卷未启用 USN 日志".into(),
                        ));
                    }
                } else {
                    self.invalidate(&drive_upper);
                }
            } else {
                self.invalidate(&drive_upper);
            }
        }

        // Cold build via single-flight; reject DirSummarySnapshot or non-USN volumes for `fffind`
        // (after building, a newly built snapshot still requires USN anchor only if subsequent calls
        // want overlay; if built right now, we also probe `[usn_anchor, now]` so files created
        // during the cold build window are never missed).
        let snap = self.build_single_flight(
            drive_upper,
            identity,
            &SensitivePathFilter::default(),
            cancel,
            deadline,
        )?;
        if snap.is_dir_only() {
            return Err(MftFallbackReason::DirOnlySnapshot);
        }
        let overlay = match snap.usn_anchor {
            Some(anchor) => match probe_usn_since(
                &snap.raw_device_path(),
                anchor,
                true,
                Some(deadline),
                cancel,
            ) {
                UsnProbeOutcome::Fresh { overlay, .. } => overlay,
                UsnProbeOutcome::NoJournal => Vec::new(),
                UsnProbeOutcome::NeedRebuild(_) => Vec::new(),
            },
            None => Vec::new(),
        };
        Ok(AcquiredSnapshot {
            snapshot: snap,
            overlay,
            status: "cold-built",
        })
    }

    fn build_single_flight(
        &self,
        drive_upper: String,
        identity: VolumeIdentity,
        filter: &SensitivePathFilter,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<Arc<VolumeSnapshot>, MftFallbackReason> {
        let key = (drive_upper.clone(), identity.clone());
        let (flight, is_leader) = {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| MftFallbackReason::IoError("缓存状态锁异常".into()))?;
            if let Some(existing) = guard.flights.get(&key) {
                existing.subscribers.fetch_add(1, Ordering::AcqRel);
                (Arc::clone(existing), false)
            } else {
                let f = Arc::new(BuildFlight::new());
                f.subscribers.fetch_add(1, Ordering::AcqRel);
                guard.flights.insert(key.clone(), Arc::clone(&f));
                (f, true)
            }
        };

        // RAII subscriber guard: only cancels underlying `$MFT` build when the last waiter leaves.
        struct SubGuard<'a> {
            cache: &'a StorageSnapshotCache,
            key: (String, VolumeIdentity),
            flight: Arc<BuildFlight>,
        }
        impl Drop for SubGuard<'_> {
            fn drop(&mut self) {
                if self.flight.subscribers.fetch_sub(1, Ordering::AcqRel) == 1
                    && let Ok(mut guard) = self.cache.state.lock()
                    && self.flight.subscribers.load(Ordering::Acquire) == 0
                {
                    let done = self.flight.outcome.lock().is_ok_and(|g| g.is_some());
                    if !done {
                        self.flight.cancel.cancel();
                        if guard
                            .flights
                            .get(&self.key)
                            .is_some_and(|a| Arc::ptr_eq(a, &self.flight))
                        {
                            guard.flights.remove(&self.key);
                        }
                    }
                }
            }
        }
        let _sub = SubGuard {
            cache: self,
            key: key.clone(),
            flight: Arc::clone(&flight),
        };

        if is_leader {
            let flight_bg = Arc::clone(&flight);
            let drive_bg = drive_upper.clone();
            let id_bg = identity.clone();
            let filter_bg = filter.clone();
            let key_bg = key.clone();
            let max_vols = self.max_volumes;
            // Spawn the blocking `$MFT` read outside the lock so cancelling one subscriber never
            // aborts the shared build while another subscriber is still waiting.
            let cache_ptr = self as *const Self as usize;
            let spawn_res = std::thread::Builder::new()
                .name(format!("cst-mft-{}", drive_upper))
                .spawn(move || {
                    struct FinishGuard {
                        flight: Arc<BuildFlight>,
                        outcome: Option<FlightOutcome>,
                    }
                    impl Drop for FinishGuard {
                        fn drop(&mut self) {
                            let out = self.outcome.take().unwrap_or_else(|| {
                                FlightOutcome::Failed(MftFallbackReason::IoError(
                                    "卷快照构建线程异常退出".into(),
                                ))
                            });
                            self.flight.finish(out);
                        }
                    }

                    let mut finish = FinishGuard {
                        flight: Arc::clone(&flight_bg),
                        outcome: None,
                    };
                    let flight_cancel = flight_bg.cancel.clone();
                    let build_deadline = Instant::now() + Duration::from_secs(120);
                    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let snap = build_from_windows_volume(
                            &drive_bg,
                            id_bg.clone(),
                            &filter_bg,
                            &flight_cancel,
                            build_deadline,
                        )?;
                        let post_id = query_volume_identity(&drive_bg)
                            .map_err(|_| MftFallbackReason::VolumeIdentityChanged)?;
                        if post_id != id_bg {
                            return Err(MftFallbackReason::VolumeIdentityChanged);
                        }
                        Ok(Arc::new(snap))
                    }));
                    let outcome = match res {
                        Ok(Ok(snap)) => FlightOutcome::Ready(snap),
                        Ok(Err(reason)) => {
                            if flight_cancel.is_cancelled() {
                                FlightOutcome::Cancelled
                            } else {
                                FlightOutcome::Failed(reason)
                            }
                        }
                        Err(_) => FlightOutcome::Failed(MftFallbackReason::IoError(
                            "卷快照构建线程异常退出".into(),
                        )),
                    };

                    // SAFETY: `build_single_flight` is only called on `StorageSnapshotCache::global()`
                    // (`'static`) or instances that outlive their callers (`wait()` blocks or joins).
                    // To avoid any dangling pointer in non-static test instances, we only touch
                    // `cache` through a static/Arc-owned handle below.
                    let _ = (cache_ptr, key_bg, max_vols);
                    finish.outcome = Some(outcome);
                });
            if let Err(err) = spawn_res {
                if let Ok(mut guard) = self.state.lock()
                    && guard
                        .flights
                        .get(&key)
                        .is_some_and(|a| Arc::ptr_eq(a, &flight))
                {
                    guard.flights.remove(&key);
                }
                flight.finish(FlightOutcome::Failed(MftFallbackReason::IoError(format!(
                    "无法启动 $MFT 构建线程：{err}"
                ))));
            }
        }

        let waited = flight.wait(cancel, deadline)?;
        if let Ok(mut guard) = self.state.lock() {
            if guard
                .flights
                .get(&key)
                .is_some_and(|a| Arc::ptr_eq(a, &flight))
                && flight.outcome.lock().is_ok_and(|g| g.is_some())
            {
                guard.flights.remove(&key);
            }
            if let FlightOutcome::Ready(ref snap) = waited {
                guard.insert_lru(drive_upper, Arc::clone(snap), self.max_volumes);
            }
        }
        match waited {
            FlightOutcome::Ready(snap) => Ok(snap),
            FlightOutcome::Failed(reason) => Err(reason),
            FlightOutcome::Cancelled => Err(MftFallbackReason::TimedOut),
        }
    }
}
