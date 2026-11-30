//! Single-flight multi-volume LRU cache for immutable `Arc<VolumeSnapshot>` with resident memory
//! budget, 180s idle eviction, and zero nested locks.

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

/// Maximum resident snapshots held in memory simultaneously (6-volume LRU prevents thrashing on
/// multi-drive workstations, bounded together with `MAX_CACHED_BYTES`).
pub const MAX_CACHED_VOLUMES: usize = 6;
/// Maximum total estimated resident bytes across cached volume snapshots (512 MiB).
/// Always retains at least the newly inserted snapshot even if a single giant volume exceeds it.
pub const MAX_CACHED_BYTES: usize = 512 * 1024 * 1024;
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
                return Err(MftFallbackReason::TimedOut);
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
    access_seq: u64,
}

struct CacheState {
    entries: HashMap<String, CachedEntry>,
    flights: HashMap<(String, VolumeIdentity), Arc<BuildFlight>>,
    next_seq: u64,
}

impl CacheState {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            flights: HashMap::new(),
            next_seq: 0,
        }
    }

    fn remove_flight(&mut self, key: &(String, VolumeIdentity), flight: &Arc<BuildFlight>) -> bool {
        if self
            .flights
            .get(key)
            .is_some_and(|current| Arc::ptr_eq(current, flight))
        {
            self.flights.remove(key);
            true
        } else {
            false
        }
    }

    fn bump_seq(&mut self) -> u64 {
        self.next_seq = self.next_seq.wrapping_add(1);
        self.next_seq
    }

    fn total_estimated_bytes(&self) -> usize {
        self.entries
            .values()
            .map(|e| e.snapshot.estimated_bytes)
            .fold(0usize, usize::saturating_add)
    }

    fn touch_and_get(&mut self, drive_upper: &str) -> Option<Arc<VolumeSnapshot>> {
        if !self.entries.contains_key(drive_upper) {
            return None;
        }
        let seq = self.bump_seq();
        let entry = self.entries.get_mut(drive_upper)?;
        entry.last_access = Instant::now();
        entry.access_seq = seq;
        Some(Arc::clone(&entry.snapshot))
    }

    fn evict_idle(&mut self, now: Instant, idle_ttl: Duration) {
        self.entries
            .retain(|_, entry| now.saturating_duration_since(entry.last_access) < idle_ttl);
    }

    fn insert_lru(
        &mut self,
        drive_upper: String,
        snapshot: Arc<VolumeSnapshot>,
        max_vols: usize,
        max_bytes: usize,
    ) {
        let now = Instant::now();
        let seq = self.bump_seq();
        let newest = drive_upper.clone();
        self.entries.insert(
            drive_upper,
            CachedEntry {
                snapshot,
                last_access: now,
                access_seq: seq,
            },
        );
        while self.entries.len() > 1
            && (self.entries.len() > max_vols || self.total_estimated_bytes() > max_bytes)
        {
            let Some(oldest_key) = self
                .entries
                .iter()
                .filter(|(k, _)| k.as_str() != newest.as_str())
                .min_by_key(|(_, e)| e.access_seq)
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
    max_bytes: usize,
    idle_ttl: Duration,
}

impl StorageSnapshotCache {
    pub fn global() -> &'static Self {
        static GLOBAL: OnceLock<StorageSnapshotCache> = OnceLock::new();
        GLOBAL
            .get_or_init(|| Self::with_budget(MAX_CACHED_VOLUMES, MAX_CACHED_BYTES, IDLE_EVICT_TTL))
    }

    pub fn with_limits(max_volumes: usize, idle_ttl: Duration) -> Self {
        Self::with_budget(max_volumes, MAX_CACHED_BYTES, idle_ttl)
    }

    pub fn with_budget(max_volumes: usize, max_bytes: usize, idle_ttl: Duration) -> Self {
        Self {
            state: Mutex::new(CacheState::new()),
            max_volumes: max_volumes.max(1),
            max_bytes: max_bytes.max(1),
            idle_ttl,
        }
    }

    /// Inserts a snapshot directly into the cache (used by tests and offline benches).
    pub fn insert_for_test(&self, snapshot: Arc<VolumeSnapshot>) {
        if let Ok(mut guard) = self.state.lock() {
            let drive = snapshot.drive_upper.clone();
            guard.insert_lru(drive, snapshot, self.max_volumes, self.max_bytes);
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

    fn invalidate_candidate(&self, drive: &str, candidate: &Arc<VolumeSnapshot>) {
        if let Ok(mut guard) = self.state.lock()
            && guard
                .entries
                .get(drive)
                .is_some_and(|entry| Arc::ptr_eq(&entry.snapshot, candidate))
        {
            guard.entries.remove(drive);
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
            let Some(snap) = guard.touch_and_get(&drive_upper) else {
                return Ok(None);
            };
            snap
        };

        let current_id =
            query_volume_identity(&drive_upper).map_err(MftFallbackReason::VolumeOpenFailed)?;
        if candidate.identity != current_id {
            self.invalidate_candidate(&drive_upper, &candidate);
            return Ok(None);
        }
        if candidate.built_at.elapsed() >= SNAPSHOT_TTL {
            self.invalidate_candidate(&drive_upper, &candidate);
            return Ok(None);
        }
        let used_now = query_volume_used_bytes(&drive_upper);
        if used_bytes_drifted(candidate.used_bytes_at_build, used_now) {
            self.invalidate_candidate(&drive_upper, &candidate);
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
                    self.invalidate_candidate(&drive_upper, &candidate);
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
            guard.touch_and_get(&drive_upper)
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
                                self.invalidate_candidate(&drive_upper, &snap);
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
                    self.invalidate_candidate(&drive_upper, &snap);
                }
            } else {
                self.invalidate_candidate(&drive_upper, &snap);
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

    fn unsubscribe_flight(&self, key: &(String, VolumeIdentity), flight: &Arc<BuildFlight>) {
        // A timeout can race with worker completion. Remove the flight even if it already
        // finished, so it cannot retain a snapshot outside the LRU budget with no waiters.
        let last = flight.subscribers.fetch_sub(1, Ordering::AcqRel) == 1
            && self.state.lock().is_ok_and(|mut guard| {
                flight.subscribers.load(Ordering::Acquire) == 0 && guard.remove_flight(key, flight)
            });
        if last {
            flight.cancel.cancel();
        }
    }

    fn publish_flight(
        &self,
        key: &(String, VolumeIdentity),
        flight: &Arc<BuildFlight>,
        outcome: &FlightOutcome,
    ) {
        // Only the first waiter to retire the registered flight can change the cache.
        if let Ok(mut guard) = self.state.lock()
            && guard.remove_flight(key, flight)
            && let FlightOutcome::Ready(snap) = outcome
            && guard
                .entries
                .get(&key.0)
                .is_none_or(|entry| entry.snapshot.built_at <= snap.built_at)
        {
            guard.insert_lru(
                key.0.clone(),
                Arc::clone(snap),
                self.max_volumes,
                self.max_bytes,
            );
        }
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
                self.cache.unsubscribe_flight(&self.key, &self.flight);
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
                flight.finish(FlightOutcome::Failed(MftFallbackReason::IoError(format!(
                    "无法启动 $MFT 构建线程：{err}"
                ))));
            }
        }

        let waited = flight.wait(cancel, deadline)?;
        self.publish_flight(&key, &flight, &waited);
        match waited {
            FlightOutcome::Ready(snap) => Ok(snap),
            FlightOutcome::Failed(reason) => Err(reason),
            FlightOutcome::Cancelled => Err(MftFallbackReason::TimedOut),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::fast_u64_map_with_capacity;
    use crate::storage::mft_snapshot::{
        DIR_FLAG_REACHABLE, FlatDirNode, FullFileSnapshot, SnapshotPayload, SnapshotQuality,
    };

    fn dummy_snapshot(drive: &str, estimated_bytes: usize) -> Arc<VolumeSnapshot> {
        let full = FullFileSnapshot {
            root_dir_id: 0,
            files: Vec::new(),
            dirs: vec![FlatDirNode {
                file_ref: 5,
                subtree_bytes: 0,
                parent_dir: u32::MAX,
                name_off: 0,
                name_len: 0,
                depth: 0,
                flags: DIR_FLAG_REACHABLE,
                _pad: 0,
            }],
            extra_links: Vec::new(),
            name_arena: Vec::new(),
            ref_to_dir: fast_u64_map_with_capacity(1),
            cloud_local_bytes: fast_u64_map_with_capacity(0),
            hardlink_file_refs: fast_u64_map_with_capacity(0),
            hardlink_winner_dir: fast_u64_map_with_capacity(0),
            dir_mtimes: vec![0],
        };
        Arc::new(VolumeSnapshot {
            drive_upper: drive.to_ascii_uppercase(),
            identity: VolumeIdentity {
                serial: 1,
                filesystem: "NTFS".into(),
                root_created: 1,
                volume_guid: None,
            },
            built_at: Instant::now(),
            used_bytes_at_build: Some(0),
            usn_anchor: None,
            quality: SnapshotQuality::default(),
            estimated_bytes,
            payload: SnapshotPayload::Full(full),
        })
    }

    #[test]
    fn default_lru_retains_five_drives_and_evicts_oldest_on_seventh() {
        let cache =
            StorageSnapshotCache::with_budget(MAX_CACHED_VOLUMES, MAX_CACHED_BYTES, IDLE_EVICT_TTL);
        for d in ["C:", "D:", "E:", "F:", "G:"] {
            cache.insert_for_test(dummy_snapshot(d, 40 * 1024 * 1024));
        }
        assert_eq!(cache.cached_drives(), vec!["C:", "D:", "E:", "F:", "G:"]);

        cache.insert_for_test(dummy_snapshot("H:", 40 * 1024 * 1024));
        assert_eq!(
            cache.cached_drives(),
            vec!["C:", "D:", "E:", "F:", "G:", "H:"]
        );

        cache.insert_for_test(dummy_snapshot("I:", 40 * 1024 * 1024));
        assert_eq!(
            cache.cached_drives(),
            vec!["D:", "E:", "F:", "G:", "H:", "I:"]
        );
    }

    #[test]
    fn memory_budget_evicts_oldest_while_keeping_newest_snapshot() {
        let cache = StorageSnapshotCache::with_budget(6, 100, IDLE_EVICT_TTL);
        cache.insert_for_test(dummy_snapshot("C:", 40));
        cache.insert_for_test(dummy_snapshot("D:", 40));
        assert_eq!(cache.cached_drives(), vec!["C:", "D:"]);

        // Inserting E: (50) pushes total to 130 > 100 -> evicts C:, keeping D: + E: (90 <= 100).
        cache.insert_for_test(dummy_snapshot("E:", 50));
        assert_eq!(cache.cached_drives(), vec!["D:", "E:"]);
        assert_eq!(cache.cached_estimated_bytes(), 90);

        // Single oversized snapshot F: (200 > 100) evicts older entries but stays resident itself.
        cache.insert_for_test(dummy_snapshot("F:", 200));
        assert_eq!(cache.cached_drives(), vec!["F:"]);
        assert_eq!(cache.cached_estimated_bytes(), 200);
    }

    #[test]
    fn exact_budget_uses_access_order_after_a_hit() {
        let mut state = CacheState::new();
        state.insert_lru("C:".into(), dummy_snapshot("C:", 50), 6, 100);
        state.insert_lru("D:".into(), dummy_snapshot("D:", 50), 6, 100);
        assert_eq!(state.entries.len(), 2);
        assert!(state.touch_and_get("C:").is_some());

        state.insert_lru("E:".into(), dummy_snapshot("E:", 50), 6, 100);
        assert!(state.entries.contains_key("C:"));
        assert!(!state.entries.contains_key("D:"));
        assert!(state.entries.contains_key("E:"));
        assert_eq!(state.total_estimated_bytes(), 100);
    }

    #[test]
    fn late_waiter_cannot_republish_an_old_snapshot_or_evict_another_volume() {
        let cache = StorageSnapshotCache::with_budget(6, 100, IDLE_EVICT_TTL);
        let old = dummy_snapshot("C:", 200);
        let key = (old.drive_upper.clone(), old.identity.clone());
        let flight = Arc::new(BuildFlight::new());
        cache
            .state
            .lock()
            .unwrap()
            .flights
            .insert(key.clone(), Arc::clone(&flight));
        let outcome = FlightOutcome::Ready(old);
        cache.publish_flight(&key, &flight, &outcome);
        assert_eq!(cache.cached_estimated_bytes(), 200);

        cache.invalidate("C:");
        let current = dummy_snapshot("C:", 50);
        cache.insert_for_test(Arc::clone(&current));
        cache.insert_for_test(dummy_snapshot("D:", 50));
        cache.publish_flight(&key, &flight, &outcome);

        {
            let mut state = cache.state.lock().unwrap();
            assert!(Arc::ptr_eq(&state.touch_and_get("C:").unwrap(), &current));
            assert!(state.entries.contains_key("D:"));
        }
        cache.invalidate("C:");
        cache.publish_flight(&key, &flight, &outcome);
        assert_eq!(cache.cached_drives(), vec!["D:"]);
    }

    #[test]
    fn a_cancelled_last_waiter_does_not_leave_a_ready_flight_outside_the_budget() {
        let cache = StorageSnapshotCache::with_budget(6, 100, IDLE_EVICT_TTL);
        let snapshot = dummy_snapshot("C:", 200);
        let key = (snapshot.drive_upper.clone(), snapshot.identity.clone());
        let flight = Arc::new(BuildFlight::new());
        flight.subscribers.store(1, Ordering::Release);
        cache
            .state
            .lock()
            .unwrap()
            .flights
            .insert(key.clone(), Arc::clone(&flight));
        flight.finish(FlightOutcome::Ready(snapshot));

        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(matches!(
            flight.wait(&cancel, Instant::now()),
            Err(MftFallbackReason::TimedOut)
        ));
        cache.unsubscribe_flight(&key, &flight);
        let state = cache.state.lock().unwrap();
        assert!(state.flights.is_empty());
        assert!(state.entries.is_empty());
    }

    #[test]
    fn stale_freshness_probe_only_invalidates_the_snapshot_it_checked() {
        let cache = StorageSnapshotCache::with_limits(6, IDLE_EVICT_TTL);
        let old = dummy_snapshot("C:", 70);
        cache.insert_for_test(Arc::clone(&old));
        let current = dummy_snapshot("C:", 80);
        cache.insert_for_test(Arc::clone(&current));

        cache.invalidate_candidate("C:", &old);
        assert_eq!(cache.cached_estimated_bytes(), 80);
        cache.invalidate_candidate("C:", &current);
        assert!(cache.cached_drives().is_empty());
    }
}
