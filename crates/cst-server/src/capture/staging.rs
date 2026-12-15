use std::collections::VecDeque;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use base64::Engine;
use cst_capture::{
    CaptureError, CapturedPayload, MAX_COMPOSER_CAPTURE_BYTES, MAX_LOSSLESS_CAPTURE_BYTES,
    RawCapturedImage,
};
use cst_os::{DirectoryLease, FileIdentity, Storage};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{
    CallerIdentity, CaptureClaimError as Error, CaptureTargetChannel, MAX_STAGED_CAPTURES,
    STAGED_CAPTURE_TTL, extension_for_mime, is_valid_capture_id,
};

const RETRY_WINDOW: Duration = Duration::from_secs(60);
const HELD_LEASE_TTL: Duration = Duration::from_secs(1800);
const MAX_STAGED_TOTAL_BYTES: usize = 128 * 1024 * 1024;

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn is_staged_capture_filename(name: &str) -> bool {
    let trimmed = if let Some(inner) = name.strip_prefix('.').and_then(|s| s.strip_suffix(".tmp")) {
        inner
    } else {
        name
    };
    if let Some(overlay_inner) = trimmed.strip_prefix(".overlay-") {
        let candidate = overlay_inner.strip_suffix(".bin").unwrap_or(overlay_inner);
        let Some((stem, ext)) = candidate.rsplit_once('.') else {
            return false;
        };
        return matches!(ext, "png" | "webp" | "jpg") && Uuid::parse_str(stem).is_ok();
    }
    let Some((stem, ext)) = trimmed.rsplit_once('.') else {
        return false;
    };
    matches!(ext, "png" | "webp" | "jpg") && Uuid::parse_str(stem).is_ok()
}

fn is_overlay_handoff_filename(name: &str) -> bool {
    let Some(without_prefix) = name.strip_prefix(".overlay-") else {
        return false;
    };
    let Some((stem, ext)) = without_prefix.rsplit_once('.') else {
        return false;
    };
    matches!(ext, "png" | "webp" | "jpg") && Uuid::parse_str(stem).is_ok()
}

fn pin_captures_storage_dir(dir: &Path, create: bool) -> Result<(DirectoryLease, PathBuf), String> {
    let parent = dir.parent().ok_or("暂存目录无效")?;
    let root = if parent.ends_with(".state") || parent.ends_with("data") {
        parent.parent().ok_or("暂存根目录无效")?
    } else {
        parent
    };
    let storage = Storage::new(root)?;
    let relative = dir.strip_prefix(root).map_err(|_| "暂存目录越界")?;
    let lease = storage.pin_directory(relative, create)?;
    let resolved = storage.directory(relative, false)?;
    if !lease.leaf_same_handle(&resolved)? {
        return Err("暂存目录发生变化".into());
    }
    Ok((lease, resolved))
}

/// Writes compressed binary capture bytes directly from `cst-server --overlay` into the pinned
/// `.state/captures/` directory so large 4K/8K lossless images never travel as Base64 JSON (P1-07).
pub fn write_overlay_binary_handoff(
    captures_dir: &Path,
    bytes: &[u8],
    mime_type: &str,
) -> Result<String, String> {
    if bytes.is_empty() {
        return Err("截图内容为空".into());
    }
    if bytes.len() > MAX_LOSSLESS_CAPTURE_BYTES {
        return Err(format!(
            "单张截图超出安全体积上限（{} MiB）",
            MAX_LOSSLESS_CAPTURE_BYTES / (1024 * 1024)
        ));
    }
    let (lease, dir) = pin_captures_storage_dir(captures_dir, true)?;
    let leaf = lease.leaf_handle().ok_or("无法锁定暂存目录")?;
    let name = format!(
        ".overlay-{}.{}",
        Uuid::new_v4(),
        extension_for_mime(mime_type)
    );
    let path = dir.join(&name);
    let (file, tmp) =
        cst_os::open_exclusive_temp_file_in_pinned_dir(leaf, &dir, &format!(".{name}.tmp"))?;
    let temp = Temp(tmp);
    let mut file = file;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| e.to_string())?;
    let commit =
        cst_os::commit_open_temp_file_no_overwrite(&file, leaf, &temp.0, &path, name.as_ref());
    drop(file);
    if let Err(err) = &commit
        && temp.0.exists()
    {
        return Err(err.clone());
    }
    drop(temp);
    commit?;
    Ok(name)
}

/// Reads and immediately removes an overlay binary handoff file from the pinned `.state/captures/`
/// directory, validating regular file identity, single link count, size cap, and SHA-256 (P1-07).
pub fn read_and_delete_overlay_binary_handoff(
    captures_dir: &Path,
    temp_file_name: &str,
    expected_sha256: &str,
) -> Result<Vec<u8>, String> {
    if !is_overlay_handoff_filename(temp_file_name) {
        return Err("叠加层回传文件名无效".into());
    }
    let (lease, dir) = pin_captures_storage_dir(captures_dir, false)?;
    let leaf = lease.leaf_handle().ok_or("无法锁定暂存目录")?;
    let path = dir.join(temp_file_name);

    #[cfg(windows)]
    let delete_identity =
        cst_os::fs_safe::inspect_file_in_pinned_dir(leaf, temp_file_name.as_ref())
            .map(|(id, _, _)| id)
            .map_err(|e| format!("检查叠加层回传文件失败：{e}"))?;

    #[cfg(not(windows))]
    let mut non_win_identity = None;

    let read_res = {
        let opened = cst_os::try_open_read_in_pinned_dir(leaf, &path, temp_file_name.as_ref())
            .map_err(|e| format!("读取叠加层回传文件失败：{e}"))?
            .ok_or_else(|| "叠加层回传文件不存在".to_owned())?;
        let (file, opened_identity, len) = opened;

        #[cfg(windows)]
        if opened_identity != delete_identity {
            return Err("叠加层回传文件身份发生变化".into());
        }

        let res = (|| -> Result<Vec<u8>, String> {
            if len == 0 || len > MAX_LOSSLESS_CAPTURE_BYTES as u64 {
                return Err("叠加层回传文件体积超出安全上限".into());
            }
            if cst_os::link_count(&file) != Ok(1) {
                return Err("叠加层回传文件链接数异常".into());
            }
            let mut bytes = Vec::with_capacity(len as usize);
            file.take(MAX_LOSSLESS_CAPTURE_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| format!("读取叠加层回传字节失败：{e}"))?;
            if bytes.len() > MAX_LOSSLESS_CAPTURE_BYTES {
                return Err("叠加层回传文件体积超出安全上限".into());
            }
            let actual_sha = format!("{:x}", Sha256::digest(&bytes));
            if !expected_sha256.is_empty() && actual_sha != expected_sha256 {
                return Err("叠加层回传文件校验和不一致".into());
            }
            Ok(bytes)
        })();

        #[cfg(windows)]
        {
            // Explicitly release `opened_identity` (cloned from the SHARE_READ-only read handle)
            // before opening the file with DELETE access via `delete_identity` (SHARE_ALL).
            drop(opened_identity);
        }
        #[cfg(not(windows))]
        {
            non_win_identity = Some(opened_identity);
        }
        res
    };

    #[cfg(windows)]
    let _ = cst_os::fs_safe::remove_entry_in_pinned_dir(
        leaf,
        temp_file_name.as_ref(),
        Some(&delete_identity),
    );
    #[cfg(not(windows))]
    if lease.leaf_same_handle(&dir).unwrap_or(false)
        && fs::symlink_metadata(&path).is_ok_and(|m| m.is_file())
        && FileIdentity::from_path(&path)
            .ok()
            .zip(non_win_identity)
            .is_some_and(|(id, expected)| id == expected)
    {
        let _ = fs::remove_file(&path);
    }

    read_res
}

/// Safely removes orphaned `<uuid>.{png,webp,jpg}` and `.<uuid>.{png,webp,jpg}.tmp` files left in
/// `.state/captures/` after an abnormal process exit, preserving unrelated user files (P1-05).
fn prune_orphaned_staged_files(captures_dir: &Path) {
    let Some(parent) = captures_dir.parent() else {
        return;
    };
    let Some(root) = (if parent.ends_with(".state") {
        parent.parent()
    } else {
        Some(parent)
    }) else {
        return;
    };
    if !captures_dir.exists() {
        return;
    }
    let Ok(storage) = Storage::new(root) else {
        return;
    };
    let Ok(relative) = captures_dir.strip_prefix(root) else {
        return;
    };
    let Ok(lease) = storage.pin_directory(relative, false) else {
        return;
    };
    let Some(leaf) = lease.leaf_handle() else {
        return;
    };
    #[cfg(not(windows))]
    let _ = leaf;
    let Ok(dir) = storage.directory(relative, false) else {
        return;
    };
    if !lease.leaf_same_handle(&dir).unwrap_or(false) {
        return;
    }
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !is_staged_capture_filename(name_str) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() || cst_os::is_reparse_or_symlink(&meta) {
            continue;
        }
        let Ok(identity) = FileIdentity::from_path(&path) else {
            continue;
        };
        #[cfg(windows)]
        let _ = cst_os::fs_safe::remove_entry_in_pinned_dir(leaf, &name, Some(&identity));
        #[cfg(not(windows))]
        if lease.leaf_same_handle(&dir).unwrap_or(false)
            && FileIdentity::from_path(&path).is_ok_and(|id| id == identity)
        {
            let _ = fs::remove_file(&path);
        }
    }
}

// The lease pins the actual directory. Readers keep the file alive even when
// a channel change or DELETE removes the entry from the index.
struct StagedFile {
    path: PathBuf,
    lease: DirectoryLease,
    identity: FileIdentity,
    bytes_len: usize,
}

impl StagedFile {
    fn write_bytes(dir: &Path, bytes: &[u8], mime_type: &str) -> Result<Self, String> {
        let (lease, dir) = pin_captures_storage_dir(dir, true)?;
        let leaf = lease.leaf_handle().ok_or("无法锁定目录")?;
        let bytes_len = bytes.len();
        if bytes_len == 0 {
            return Err("截图数据为空".into());
        }
        if bytes_len > MAX_COMPOSER_CAPTURE_BYTES {
            return Err("单张截图超过对话 12 MiB 上限".into());
        }
        let name = format!("{}.{}", Uuid::new_v4(), extension_for_mime(mime_type));
        let path = dir.join(&name);
        let (file, tmp) =
            cst_os::open_exclusive_temp_file_in_pinned_dir(leaf, &dir, &format!(".{name}.tmp"))?;
        let temp = Temp(tmp);
        let mut file = file;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| e.to_string())?;
        let commit =
            cst_os::commit_open_temp_file_no_overwrite(&file, leaf, &temp.0, &path, name.as_ref());
        drop(file);
        // A failed rename leaves the exclusive temporary file in place.
        if let Err(err) = &commit
            && temp.0.exists()
        {
            return Err(err.clone());
        }
        drop(temp);
        let identity = FileIdentity::from_path(&path)?;
        let staged = Self {
            path,
            lease,
            identity,
            bytes_len,
        };
        commit?;
        Ok(staged)
    }

    fn read(&self) -> Result<Vec<u8>, Error> {
        let (mut file, id, len) = cst_os::try_open_read_in_pinned_dir(
            self.lease.leaf_handle().unwrap(),
            &self.path,
            self.path.file_name().unwrap(),
        )
        .map_err(|_| Error::IoFailed)?
        .ok_or(Error::NotFound)?;
        if id != self.identity
            || len > MAX_COMPOSER_CAPTURE_BYTES as u64
            || cst_os::link_count(&file) != Ok(1)
        {
            return Err(Error::IoFailed);
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(|_| Error::IoFailed)?;
        Ok(bytes)
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        #[cfg(windows)]
        let _ = cst_os::fs_safe::remove_entry_in_pinned_dir(
            self.lease.leaf_handle().unwrap(),
            self.path.file_name().unwrap(),
            Some(&self.identity),
        );
        #[cfg(not(windows))]
        if self
            .lease
            .leaf_same_handle(self.path.parent().unwrap())
            .unwrap_or(false)
            && fs::symlink_metadata(&self.path).is_ok_and(|m| m.is_file())
            && FileIdentity::from_path(&self.path).is_ok_and(|id| id == self.identity)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[derive(Clone)]
enum Claim {
    Pending,
    Reading,
    Delivered {
        claimant: String,
        until: Instant,
    },
    Held {
        owner: Option<String>,
        until: Instant,
    },
}

struct Entry {
    payload: CapturedPayload,
    file: Arc<StagedFile>,
    target: CaptureTargetChannel,
    created: Instant,
    claim: Claim,
}

impl Entry {
    fn normalize_claim(&mut self, now: Instant) {
        if matches!(self.claim, Claim::Delivered { until, .. } if now >= until) {
            self.claim = Claim::Pending;
        }
    }

    fn available(&mut self, now: Instant) -> bool {
        self.normalize_claim(now);
        matches!(self.claim, Claim::Pending)
    }

    fn is_expired(&mut self, now: Instant) -> bool {
        self.normalize_claim(now);
        match self.claim {
            Claim::Pending => now.saturating_duration_since(self.created) >= STAGED_CAPTURE_TTL,
            Claim::Held { until, .. } => now >= until,
            Claim::Delivered { .. } | Claim::Reading => false,
        }
    }

    fn owner(&self) -> Option<&str> {
        match &self.claim {
            Claim::Delivered { claimant, .. } => Some(claimant.as_str()),
            Claim::Held {
                owner: Some(owner), ..
            } => Some(owner.as_str()),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct CaptureStagingSlot {
    captures_dir: PathBuf,
    entries: Arc<Mutex<VecDeque<Entry>>>,
    closed: Arc<RwLock<bool>>,
    max_captures: usize,
    max_total_bytes: usize,
}

impl CaptureStagingSlot {
    pub fn new(captures_dir: PathBuf) -> Self {
        Self::with_limits(captures_dir, MAX_STAGED_CAPTURES, MAX_STAGED_TOTAL_BYTES)
    }

    fn with_limits(captures_dir: PathBuf, max_captures: usize, max_total_bytes: usize) -> Self {
        prune_orphaned_staged_files(&captures_dir);
        Self {
            captures_dir,
            entries: Default::default(),
            closed: Default::default(),
            max_captures,
            max_total_bytes,
        }
    }

    pub fn captures_dir(&self) -> &Path {
        &self.captures_dir
    }

    pub fn cleanup_all(&self) {
        let removed = std::mem::take(&mut *self.entries.lock().unwrap());
        drop(removed);
    }

    pub(super) fn close(&self) {
        *self.closed.write().unwrap() = true;
        self.cleanup_all();
    }

    fn prune_locked(
        entries: &mut VecDeque<Entry>,
        now: Instant,
        active: Option<CaptureTargetChannel>,
    ) {
        entries.retain_mut(|e| {
            if e.is_expired(now) {
                return false;
            }
            let free = e.available(now);
            if active.is_some_and(|target| e.target != target) {
                return e.target == CaptureTargetChannel::App && !free;
            }
            true
        });
    }

    pub(super) fn prune(&self, now: Instant, active: Option<CaptureTargetChannel>) {
        let mut entries = self.entries.lock().unwrap();
        Self::prune_locked(&mut entries, now, active);
    }

    pub async fn stage_payload(
        &self,
        payload: &CapturedPayload,
        target: CaptureTargetChannel,
    ) -> Result<PathBuf, CaptureError> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&payload.data_base64)
            .map_err(|e| CaptureError::ScreenCapture(e.to_string()))?;
        self.stage_raw_bytes(payload, bytes, target).await
    }

    pub async fn stage_raw_bytes(
        &self,
        payload: &CapturedPayload,
        raw_bytes: Vec<u8>,
        target: CaptureTargetChannel,
    ) -> Result<PathBuf, CaptureError> {
        if !is_valid_capture_id(&payload.id) {
            return Err(CaptureError::ScreenCapture("截图标识格式无效".into()));
        }
        let slot = self.clone();
        let mut payload = payload.clone();
        tokio::task::spawn_blocking(move || {
            let closed = slot.closed.read().unwrap();
            if *closed {
                return Err(CaptureError::Cancelled);
            }
            let file = Arc::new(
                StagedFile::write_bytes(&slot.captures_dir, &raw_bytes, &payload.mime_type)
                    .map_err(CaptureError::ScreenCapture)?,
            );
            let entry_bytes = file.bytes_len;
            let path = cst_os::strip_windows_verbatim_prefix(&file.path);
            payload.data_base64 = String::new();
            payload.staged_path = None;
            payload.bytes = entry_bytes;
            let now = Instant::now();
            let mut entries = slot.entries.lock().unwrap();
            Self::prune_locked(&mut entries, now, None);
            if entries.iter().any(|e| e.payload.id == payload.id) {
                return Err(CaptureError::ScreenCapture("截图标识重复".into()));
            }
            // Evict oldest unclaimed (`Pending`) entries first until count & byte caps are met.
            loop {
                let total_bytes: usize = entries.iter().map(|e| e.file.bytes_len).sum();
                let count_ok = entries.len() < slot.max_captures;
                let bytes_ok = total_bytes.saturating_add(entry_bytes) <= slot.max_total_bytes;
                if count_ok && bytes_ok {
                    break;
                }
                if let Some(i) = entries.iter_mut().position(|e| e.available(now)) {
                    entries.remove(i);
                } else {
                    // All remaining entries are actively held/reading: enforce hard cap and drop
                    // `file` cleanly via RAII instead of unbounded growth (P1-05).
                    drop(entries);
                    drop(file);
                    return Err(CaptureError::ScreenCapture(
                        "暂存截图已达上限（最多 32 张或 128 MiB），请先发送或清理已有截图后再试"
                            .into(),
                    ));
                }
            }
            entries.push_back(Entry {
                payload,
                file,
                target,
                created: now,
                claim: Claim::Pending,
            });
            Ok(path)
        })
        .await
        .map_err(|e| CaptureError::ScreenCapture(e.to_string()))?
    }

    fn find<'a>(
        entries: &'a mut VecDeque<Entry>,
        id: &str,
        caller: CallerIdentity,
    ) -> Result<&'a mut Entry, Error> {
        if !is_valid_capture_id(id) {
            return Err(Error::InvalidId);
        }
        let entry = entries
            .iter_mut()
            .find(|e| e.payload.id == id)
            .ok_or(Error::NotFound)?;
        if !entry.target.matches_caller(caller) {
            return Err(Error::Forbidden);
        }
        Ok(entry)
    }

    pub fn acknowledge(
        &self,
        id: &str,
        caller: CallerIdentity,
        claimant: &str,
    ) -> Result<(), Error> {
        if !is_valid_capture_id(claimant) {
            return Err(Error::InvalidId);
        }
        let now = Instant::now();
        let mut entries = self.entries.lock().unwrap();
        Self::prune_locked(&mut entries, now, None);
        let entry = Self::find(&mut entries, id, caller)?;
        entry.normalize_claim(now);
        match &entry.claim {
            Claim::Delivered {
                claimant: owner, ..
            }
            | Claim::Held {
                owner: Some(owner), ..
            } if owner == claimant => {
                entry.claim = Claim::Held {
                    owner: Some(owner.clone()),
                    until: now + HELD_LEASE_TTL,
                };
                Ok(())
            }
            _ => Err(Error::AlreadyClaimed),
        }
    }

    pub async fn claim_for_caller(
        &self,
        id: &str,
        caller: CallerIdentity,
    ) -> Result<CapturedPayload, Error> {
        self.fetch(id, caller, None, false, false).await
    }

    pub async fn fetch(
        &self,
        id: &str,
        caller: CallerIdentity,
        claimant: Option<&str>,
        readonly: bool,
        is_head: bool,
    ) -> Result<CapturedPayload, Error> {
        if claimant.is_some_and(|v| !is_valid_capture_id(v)) {
            return Err(Error::InvalidId);
        }
        let now = Instant::now();
        self.prune(now, None);
        if is_head {
            let mut entries = self.entries.lock().unwrap();
            let entry = Self::find(&mut entries, id, caller)?;
            if readonly {
                match &entry.claim {
                    Claim::Held {
                        owner: Some(owner), ..
                    }
                    | Claim::Delivered {
                        claimant: owner, ..
                    } if claimant != Some(owner.as_str()) => {
                        return Err(Error::AlreadyClaimed);
                    }
                    Claim::Pending | Claim::Reading => return Err(Error::AlreadyClaimed),
                    _ => {}
                }
            }
            return Ok(entry.payload.clone());
        }

        let (mut payload, file, previous) = {
            let mut entries = self.entries.lock().unwrap();
            let entry = Self::find(&mut entries, id, caller)?;
            entry.normalize_claim(now);
            let prior = if readonly {
                // Recovery reads (`/staged`) enforce lease ownership and renew the owner's lease (P1-06).
                match &mut entry.claim {
                    Claim::Held {
                        owner: Some(owner),
                        until,
                    } if claimant == Some(owner.as_str()) => {
                        *until = now + HELD_LEASE_TTL;
                    }
                    Claim::Held { owner: None, until } => {
                        *until = now + HELD_LEASE_TTL;
                    }
                    Claim::Delivered {
                        claimant: owner,
                        until,
                    } if claimant == Some(owner.as_str()) => {
                        *until = now + RETRY_WINDOW;
                    }
                    _ => return Err(Error::AlreadyClaimed),
                }
                None
            } else {
                match &entry.claim {
                    Claim::Pending => {}
                    Claim::Delivered {
                        claimant: owner, ..
                    }
                    | Claim::Held {
                        owner: Some(owner), ..
                    } if claimant == Some(owner.as_str()) => {}
                    _ => return Err(Error::AlreadyClaimed),
                }
                Some(std::mem::replace(&mut entry.claim, Claim::Reading))
            };
            (entry.payload.clone(), entry.file.clone(), prior)
        };
        let slot = self.clone();
        let claimant = claimant.map(str::to_owned);
        // The worker owns the reservation even if the HTTP response is disconnected.
        tokio::task::spawn_blocking(move || {
            let data = file
                .read()
                .map(|b| base64::engine::general_purpose::STANDARD.encode(b));
            let finish_now = Instant::now();
            let mut entries = slot.entries.lock().unwrap();
            let entry = Self::find(&mut entries, &payload.id, caller)?;
            if !Arc::ptr_eq(&entry.file, &file) {
                return Err(Error::NotFound);
            }
            if let Some(previous) = previous {
                entry.claim = if data.is_err() {
                    previous
                } else if matches!(previous, Claim::Held { owner: Some(_), .. }) {
                    // Owner idempotently retried GET after ACK already succeeded (e.g. lost ACK response):
                    // preserve `Held` ownership and renew its lease (P1-06).
                    Claim::Held {
                        owner: claimant,
                        until: finish_now + HELD_LEASE_TTL,
                    }
                } else if let Some(claimant) = claimant {
                    Claim::Delivered {
                        claimant,
                        until: finish_now + RETRY_WINDOW,
                    }
                } else {
                    Claim::Held {
                        owner: None,
                        until: finish_now + HELD_LEASE_TTL,
                    }
                };
            }
            drop(entries);
            payload.data_base64 = data?;
            if !readonly && caller == CallerIdentity::App {
                payload.staged_path = Some(
                    cst_os::strip_windows_verbatim_prefix(&file.path)
                        .to_string_lossy()
                        .into_owned(),
                );
            }
            Ok(payload)
        })
        .await
        .map_err(|_| Error::IoFailed)?
    }

    pub async fn delete_for_caller(
        &self,
        id: &str,
        caller: CallerIdentity,
        claimant: Option<&str>,
    ) -> Result<bool, Error> {
        if claimant.is_some_and(|v| !is_valid_capture_id(v)) {
            return Err(Error::InvalidId);
        }
        let removed = {
            let mut entries = self.entries.lock().unwrap();
            match Self::find(&mut entries, id, caller) {
                Err(Error::NotFound) => return Ok(false),
                Err(err) => return Err(err),
                Ok(entry) => {
                    if let Some(owner) = entry.owner() {
                        match caller {
                            CallerIdentity::Web { .. } if claimant != Some(owner) => {
                                return Err(Error::AlreadyClaimed);
                            }
                            CallerIdentity::App
                                if claimant.is_some() && claimant != Some(owner) =>
                            {
                                return Err(Error::AlreadyClaimed);
                            }
                            _ => {}
                        }
                    }
                }
            }
            let pos = entries.iter().position(|e| e.payload.id == id).unwrap();
            entries.remove(pos)
        };
        drop(removed);
        Ok(true)
    }
}

const MAX_TRACKED_OVERSIZED_CAPTURES: usize = 16;

#[derive(Debug, Clone)]
pub struct SavedOversizedInfo {
    pub id: String,
    pub file_name: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    pub saved_path: PathBuf,
}

#[derive(Debug)]
pub struct SavedOversizedDownload {
    pub file_name: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
    pub content_length: usize,
}

struct OversizedEntry {
    info: SavedOversizedInfo,
    target: CaptureTargetChannel,
    lease: DirectoryLease,
    identity: FileIdentity,
}

/// Persists lossless captures that exceed the 12 MiB composer limit into `<data_dir>/captures/`
/// so users keep exact full-resolution originals and can open or download them safely (P1-07 Option A).
#[derive(Clone)]
pub struct OversizedCaptureStore {
    data_dir: PathBuf,
    entries: Arc<Mutex<VecDeque<OversizedEntry>>>,
}

impl OversizedCaptureStore {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            entries: Default::default(),
        }
    }

    pub async fn save_original(
        &self,
        raw: &RawCapturedImage,
        target: CaptureTargetChannel,
    ) -> Result<SavedOversizedInfo, CaptureError> {
        if !is_valid_capture_id(&raw.id) {
            return Err(CaptureError::ScreenCapture("截图标识格式无效".into()));
        }
        if raw.bytes.is_empty() || raw.bytes.len() > MAX_LOSSLESS_CAPTURE_BYTES {
            return Err(CaptureError::ScreenCapture(
                "无损原图体积超出本地保存安全上限".into(),
            ));
        }
        let store = self.clone();
        let id = raw.id.clone();
        let mime_type = raw.mime_type.clone();
        let width = raw.width;
        let height = raw.height;
        let bytes = raw.bytes.clone();
        tokio::task::spawn_blocking(move || {
            let captures_dir = store.data_dir.join("captures");
            let (lease, dir) = pin_captures_storage_dir(&captures_dir, true)
                .map_err(CaptureError::ScreenCapture)?;
            let leaf = lease
                .leaf_handle()
                .ok_or_else(|| CaptureError::ScreenCapture("无法锁定原图保存目录".into()))?;
            let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
            let short_id: String = id
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(8)
                .collect();
            let short_id = if short_id.is_empty() {
                "lossless".to_owned()
            } else {
                short_id
            };
            let ext = extension_for_mime(&mime_type);
            let file_name = format!("screenshot-{stamp}-{short_id}.{ext}");
            let path = dir.join(&file_name);
            let (file, tmp) = cst_os::open_exclusive_temp_file_in_pinned_dir(
                leaf,
                &dir,
                &format!(".{file_name}.tmp"),
            )
            .map_err(CaptureError::ScreenCapture)?;
            let temp = Temp(tmp);
            let mut file = file;
            file.write_all(&bytes)
                .and_then(|()| file.sync_all())
                .map_err(|e| CaptureError::ScreenCapture(e.to_string()))?;
            let commit = cst_os::commit_open_temp_file_no_overwrite(
                &file,
                leaf,
                &temp.0,
                &path,
                file_name.as_ref(),
            );
            drop(file);
            if let Err(err) = &commit
                && temp.0.exists()
            {
                return Err(CaptureError::ScreenCapture(err.clone()));
            }
            drop(temp);
            commit.map_err(CaptureError::ScreenCapture)?;
            let identity = FileIdentity::from_path(&path).map_err(CaptureError::ScreenCapture)?;
            let info = SavedOversizedInfo {
                id: id.clone(),
                file_name,
                mime_type,
                width,
                height,
                bytes: bytes.len(),
                saved_path: cst_os::strip_windows_verbatim_prefix(&path),
            };
            let mut guard = store.entries.lock().unwrap();
            guard.retain(|e| e.info.id != id);
            while guard.len() >= MAX_TRACKED_OVERSIZED_CAPTURES {
                guard.pop_front();
            }
            guard.push_back(OversizedEntry {
                info: info.clone(),
                target,
                lease,
                identity,
            });
            Ok(info)
        })
        .await
        .map_err(|e| CaptureError::ScreenCapture(e.to_string()))?
    }

    pub async fn read_for_caller(
        &self,
        id: &str,
        caller: CallerIdentity,
        is_head: bool,
    ) -> Result<SavedOversizedDownload, Error> {
        if !is_valid_capture_id(id) {
            return Err(Error::InvalidId);
        }
        let store = self.clone();
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let guard = store.entries.lock().unwrap();
            let entry = guard
                .iter()
                .find(|e| e.info.id == id)
                .ok_or(Error::NotFound)?;
            if !entry.target.matches_caller(caller) {
                return Err(Error::Forbidden);
            }
            let leaf = entry.lease.leaf_handle().ok_or(Error::IoFailed)?;
            let (file, identity, len) = cst_os::try_open_read_in_pinned_dir(
                leaf,
                &entry.info.saved_path,
                entry.info.file_name.as_ref(),
            )
            .map_err(|_| Error::IoFailed)?
            .ok_or(Error::NotFound)?;
            if identity != entry.identity
                || len > MAX_LOSSLESS_CAPTURE_BYTES as u64
                || cst_os::link_count(&file) != Ok(1)
            {
                return Err(Error::IoFailed);
            }
            let file_name = entry.info.file_name.clone();
            let mime_type = entry.info.mime_type.clone();
            drop(guard);
            let content_length = len as usize;
            let bytes = if is_head {
                Vec::new()
            } else {
                let mut buf = Vec::with_capacity(content_length);
                file.take(len + 1)
                    .read_to_end(&mut buf)
                    .map_err(|_| Error::IoFailed)?;
                if buf.len() != content_length {
                    return Err(Error::IoFailed);
                }
                buf
            };
            Ok(SavedOversizedDownload {
                file_name,
                mime_type,
                bytes,
                content_length,
            })
        })
        .await
        .map_err(|_| Error::IoFailed)?
    }

    pub fn open_target_for_caller(
        &self,
        id: &str,
        caller: CallerIdentity,
    ) -> Result<PathBuf, Error> {
        if !is_valid_capture_id(id) {
            return Err(Error::InvalidId);
        }
        let guard = self.entries.lock().unwrap();
        let entry = guard
            .iter()
            .find(|e| e.info.id == id)
            .ok_or(Error::NotFound)?;
        if !entry.target.matches_caller(caller) {
            return Err(Error::Forbidden);
        }
        let leaf = entry.lease.leaf_handle().ok_or(Error::IoFailed)?;
        let (file, identity, _) = cst_os::try_open_read_in_pinned_dir(
            leaf,
            &entry.info.saved_path,
            entry.info.file_name.as_ref(),
        )
        .map_err(|_| Error::IoFailed)?
        .ok_or(Error::NotFound)?;
        if identity != entry.identity || cst_os::link_count(&file) != Ok(1) {
            return Err(Error::IoFailed);
        }
        Ok(entry.info.saved_path.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cst_capture::CaptureTrigger;

    fn make_payload(id: &str, raw: &[u8]) -> CapturedPayload {
        CapturedPayload {
            id: id.to_owned(),
            trigger: CaptureTrigger::Quick,
            mime_type: "image/png".to_owned(),
            data_base64: base64::engine::general_purpose::STANDARD.encode(raw),
            width: 1,
            height: 1,
            bytes: raw.len(),
            original_bytes: raw.len(),
            sha256: "0".repeat(64),
            staged_path: None,
            env_context: None,
            copied_to_clipboard: false,
            focus_app: false,
            notify: false,
        }
    }

    #[tokio::test]
    async fn staging_rejects_beyond_held_count_and_byte_budget_and_cleans_disk() {
        let root = std::env::temp_dir().join(format!("cst-p1-05-cap-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let captures_dir = root.join(".state").join("captures");
        let slot = CaptureStagingSlot::with_limits(captures_dir.clone(), 2, 16);
        let caller = CallerIdentity::Web { cookie_epoch: 1 };
        let target = CaptureTargetChannel::Web { cookie_epoch: 1 };

        // Stage & hold 2 captures of 6 bytes each (12 bytes total)
        for idx in 1..=2 {
            let id = format!("held-{idx}");
            slot.stage_payload(&make_payload(&id, &[idx as u8; 6]), target)
                .await
                .unwrap();
            slot.fetch(&id, caller, Some("tab-a"), false, false)
                .await
                .unwrap();
            slot.acknowledge(&id, caller, "tab-a").unwrap();
        }
        // 3rd capture exceeds max_captures=2 while all entries are Held -> must reject & leave 2 files on disk
        let err = slot
            .stage_payload(&make_payload("held-3", &[3u8; 4]), target)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("上限"));
        assert_eq!(fs::read_dir(&captures_dir).unwrap().count(), 2);

        // Byte budget check: free one slot, then try staging a 12-byte capture (6 + 12 = 18 > 16)
        slot.delete_for_caller("held-2", caller, Some("tab-a"))
            .await
            .unwrap();
        let err = slot
            .stage_payload(&make_payload("too-big", &[9u8; 12]), target)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("上限"));
        assert_eq!(fs::read_dir(&captures_dir).unwrap().count(), 1);

        slot.close();
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn startup_orphan_cleanup_removes_crashed_uuid_files_and_keeps_unrelated_files() {
        let root = std::env::temp_dir().join(format!("cst-p1-05-orphan-{}", Uuid::new_v4()));
        let captures_dir = root.join(".state").join("captures");
        fs::create_dir_all(&captures_dir).unwrap();
        let orphan_png = captures_dir.join(format!("{}.png", Uuid::new_v4()));
        let orphan_tmp = captures_dir.join(format!(".{}.webp.tmp", Uuid::new_v4()));
        let keep_file = captures_dir.join("keep-notes.txt");
        let keep_named_png = captures_dir.join("manual-reference.png");
        fs::write(&orphan_png, b"orphan").unwrap();
        fs::write(&orphan_tmp, b"tmp").unwrap();
        fs::write(&keep_file, b"keep").unwrap();
        fs::write(&keep_named_png, b"keep").unwrap();

        let _slot = CaptureStagingSlot::new(captures_dir.clone());
        assert!(!orphan_png.exists(), "orphan uuid png must be pruned");
        assert!(!orphan_tmp.exists(), "orphan uuid tmp must be pruned");
        assert!(keep_file.exists(), "unrelated txt file must be preserved");
        assert!(
            keep_named_png.exists(),
            "non-uuid png file must be preserved"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn owner_can_idempotently_retry_get_after_ack_and_staged_enforces_owner() {
        let root = std::env::temp_dir().join(format!("cst-p1-06-owner-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let captures_dir = root.join(".state").join("captures");
        let slot = CaptureStagingSlot::new(captures_dir);
        let caller = CallerIdentity::Web { cookie_epoch: 3 };
        let target = CaptureTargetChannel::Web { cookie_epoch: 3 };
        slot.stage_payload(&make_payload("cap-own", b"pixels"), target)
            .await
            .unwrap();

        // HEAD is non-consuming
        slot.fetch("cap-own", caller, None, false, true)
            .await
            .unwrap();
        // /staged cannot be read before claiming
        assert_eq!(
            slot.fetch("cap-own", caller, Some("tab-a"), true, false)
                .await
                .unwrap_err(),
            Error::AlreadyClaimed
        );

        // Claim + ACK by tab-a
        slot.fetch("cap-own", caller, Some("tab-a"), false, false)
            .await
            .unwrap();
        slot.acknowledge("cap-own", caller, "tab-a").unwrap();

        // Owner can idempotently retry GET after ACK (e.g. lost ACK response)
        let retry = slot
            .fetch("cap-own", caller, Some("tab-a"), false, false)
            .await
            .unwrap();
        assert_eq!(retry.id, "cap-own");

        // Other claimant or missing claimant cannot GET, /staged, or DELETE
        assert_eq!(
            slot.fetch("cap-own", caller, Some("tab-b"), false, false)
                .await
                .unwrap_err(),
            Error::AlreadyClaimed
        );
        assert_eq!(
            slot.fetch("cap-own", caller, None, true, false)
                .await
                .unwrap_err(),
            Error::AlreadyClaimed
        );
        assert_eq!(
            slot.fetch("cap-own", caller, Some("tab-b"), true, false)
                .await
                .unwrap_err(),
            Error::AlreadyClaimed
        );
        assert_eq!(
            slot.delete_for_caller("cap-own", caller, Some("tab-b"))
                .await
                .unwrap_err(),
            Error::AlreadyClaimed
        );

        // Owner can recover via /staged and delete with matching claimant
        let staged = slot
            .fetch("cap-own", caller, Some("tab-a"), true, false)
            .await
            .unwrap();
        assert_eq!(staged.id, "cap-own");
        assert!(
            slot.delete_for_caller("cap-own", caller, Some("tab-a"))
                .await
                .unwrap()
        );
        slot.close();
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn expired_held_lease_is_reclaimed_on_prune() {
        let root = std::env::temp_dir().join(format!("cst-p1-05-lease-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let captures_dir = root.join(".state").join("captures");
        let slot = CaptureStagingSlot::new(captures_dir);
        let caller = CallerIdentity::Web { cookie_epoch: 1 };
        let target = CaptureTargetChannel::Web { cookie_epoch: 1 };
        let path = slot
            .stage_payload(&make_payload("cap-lease", b"abc"), target)
            .await
            .unwrap();
        slot.fetch("cap-lease", caller, Some("tab-a"), false, false)
            .await
            .unwrap();
        slot.acknowledge("cap-lease", caller, "tab-a").unwrap();
        assert!(path.exists());

        slot.prune(
            Instant::now() + HELD_LEASE_TTL + Duration::from_secs(1),
            None,
        );
        assert!(
            !path.exists(),
            "expired Held lease must be reclaimed from disk"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn stage_raw_bytes_enforces_exact_12_mib_boundary() {
        let root = std::env::temp_dir().join(format!("cst-p1-07-boundary-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let captures_dir = root.join(".state").join("captures");
        let slot = CaptureStagingSlot::new(captures_dir);
        let target = CaptureTargetChannel::App;

        let exact = vec![0x5Au8; MAX_COMPOSER_CAPTURE_BYTES];
        let mut exact_meta = make_payload("cap-exact-12m", b"");
        exact_meta.bytes = exact.len();
        exact_meta.original_bytes = exact.len();
        let path = slot
            .stage_raw_bytes(&exact_meta, exact.clone(), target)
            .await
            .expect("exact 12 MiB must be accepted");
        assert_eq!(fs::metadata(&path).unwrap().len() as usize, exact.len());

        let over = vec![0xA5u8; MAX_COMPOSER_CAPTURE_BYTES + 1];
        let mut over_meta = make_payload("cap-over-12m", b"");
        over_meta.bytes = over.len();
        over_meta.original_bytes = over.len();
        let err = slot
            .stage_raw_bytes(&over_meta, over, target)
            .await
            .expect_err("12 MiB + 1 byte must be rejected by staging gate");
        assert!(err.to_string().contains("12 MiB"), "unexpected err: {err}");

        slot.close();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn overlay_binary_handoff_handles_25_mib_and_prunes_orphans() {
        let root = std::env::temp_dir().join(format!("cst-p1-07-handoff-{}", Uuid::new_v4()));
        let captures_dir = root.join(".state").join("captures");
        fs::create_dir_all(&captures_dir).unwrap();

        let payload_len = 25 * 1024 * 1024;
        let payload: Vec<u8> = (0..payload_len).map(|i| (i % 251) as u8).collect();
        let expected_sha = format!("{:x}", Sha256::digest(&payload));

        let temp_name = write_overlay_binary_handoff(&captures_dir, &payload, "image/png").unwrap();
        assert!(temp_name.starts_with(".overlay-"));
        assert!(temp_name.ends_with(".png"));
        assert!(captures_dir.join(&temp_name).is_file());

        // Invalid filename or mismatched checksum must be rejected.
        assert!(
            read_and_delete_overlay_binary_handoff(&captures_dir, "../escape.bin", &expected_sha)
                .is_err()
        );
        let read_back =
            read_and_delete_overlay_binary_handoff(&captures_dir, &temp_name, &expected_sha)
                .expect("25 MiB binary handoff must succeed without Base64");
        assert_eq!(read_back.len(), payload_len);
        assert_eq!(read_back, payload);
        assert!(
            !captures_dir.join(&temp_name).exists(),
            "handoff file must be deleted after consumption"
        );

        // Crashed subprocess orphan `.overlay-<uuid>.png.bin` is pruned on startup.
        let orphan_name =
            write_overlay_binary_handoff(&captures_dir, b"crashed-overlay", "image/png").unwrap();
        assert!(captures_dir.join(&orphan_name).exists());
        let _slot = CaptureStagingSlot::new(captures_dir.clone());
        assert!(
            !captures_dir.join(&orphan_name).exists(),
            "orphaned overlay handoff file must be cleaned on startup"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn oversized_capture_store_saves_original_and_enforces_channel_isolation() {
        let root = std::env::temp_dir().join(format!("cst-p1-07-oversized-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let store = OversizedCaptureStore::new(root.join("data"));
        let raw_bytes = vec![0x42u8; MAX_COMPOSER_CAPTURE_BYTES + 1024];
        let raw = cst_capture::RawCapturedImage {
            id: "cap-oversized-1".to_owned(),
            trigger: CaptureTrigger::Quick,
            mime_type: "image/png".to_owned(),
            sha256: format!("{:x}", Sha256::digest(&raw_bytes)),
            original_bytes: raw_bytes.len(),
            bytes: raw_bytes.clone(),
            width: 3840,
            height: 2160,
            env_context: None,
            copied_to_clipboard: false,
            focus_app: false,
            notify: false,
        };

        let saved = store
            .save_original(&raw, CaptureTargetChannel::Web { cookie_epoch: 5 })
            .await
            .expect("save oversized original");
        assert!(saved.saved_path.is_file());
        assert_eq!(saved.bytes, raw_bytes.len());
        assert!(saved.file_name.starts_with("screenshot-"));
        assert!(saved.file_name.ends_with(".png"));

        // App and wrong Web epoch must be forbidden.
        assert_eq!(
            store
                .read_for_caller(&saved.id, CallerIdentity::App, false)
                .await
                .unwrap_err(),
            Error::Forbidden
        );
        assert_eq!(
            store
                .read_for_caller(&saved.id, CallerIdentity::Web { cookie_epoch: 4 }, false,)
                .await
                .unwrap_err(),
            Error::Forbidden
        );
        assert_eq!(
            store
                .open_target_for_caller(&saved.id, CallerIdentity::App)
                .unwrap_err(),
            Error::Forbidden
        );

        // Authorized Web epoch can HEAD, GET, and resolve open target.
        let head = store
            .read_for_caller(&saved.id, CallerIdentity::Web { cookie_epoch: 5 }, true)
            .await
            .expect("authorized HEAD");
        assert!(head.bytes.is_empty());
        let downloaded = store
            .read_for_caller(&saved.id, CallerIdentity::Web { cookie_epoch: 5 }, false)
            .await
            .expect("authorized GET");
        assert_eq!(downloaded.bytes, raw_bytes);
        let open_target = store
            .open_target_for_caller(&saved.id, CallerIdentity::Web { cookie_epoch: 5 })
            .expect("authorized open target");
        assert_eq!(open_target, saved.saved_path);

        let _ = fs::remove_dir_all(&root);
    }
}
