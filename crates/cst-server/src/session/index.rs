use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::UNIX_EPOCH;

use pi_session::{SessionInfo, build_session_info_sync, read_session_header};
use tokio::sync::Mutex as AsyncMutex;

use crate::locks::{StorageError, atomic_write_json, atomic_write_json_sync};
use crate::session::attachments::is_valid_session_id_key;
use crate::session::{SessionPoolError, UnflushedSessionSnapshot};

type FileFingerprint = (u64, u64);
type HeaderCacheMap = HashMap<PathBuf, (FileFingerprint, Option<String>)>;
type InfoCacheMap = HashMap<PathBuf, (FileFingerprint, Option<SessionInfo>)>;

/// Persists and queries session index metadata (`created.json`, `unflushed/`, `deleted/` tombstones,
/// and project JSONL directories) independently from in-memory `SessionSlot` management.
#[derive(Clone)]
pub struct SessionIndexStore {
    sessions_root: PathBuf,
    inbox_root: PathBuf,
    created_lock: Arc<AsyncMutex<()>>,
    removed: Arc<Mutex<BTreeSet<String>>>,
    header_cache: Arc<RwLock<HeaderCacheMap>>,
    info_cache: Arc<RwLock<InfoCacheMap>>,
}

impl SessionIndexStore {
    pub fn new(sessions_root: PathBuf, inbox_root: PathBuf) -> Self {
        Self {
            sessions_root,
            inbox_root,
            created_lock: Arc::new(AsyncMutex::new(())),
            removed: Arc::new(Mutex::new(BTreeSet::new())),
            header_cache: Arc::new(RwLock::new(HashMap::new())),
            info_cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub fn created_file(&self) -> PathBuf {
        self.inbox_root.join("created.json")
    }

    fn legacy_created_times_file(&self) -> PathBuf {
        self.inbox_root.join("created-times.json")
    }

    pub fn unflushed_dir(&self) -> PathBuf {
        self.inbox_root.join("unflushed")
    }

    fn unflushed_file(&self, id: &str) -> PathBuf {
        self.unflushed_dir().join(format!("{id}.json"))
    }

    fn deleted_file(&self, id: &str) -> Result<PathBuf, SessionPoolError> {
        if !is_valid_session_id_key(id) {
            return Err(SessionPoolError::InvalidInput("会话 ID 无效".to_owned()));
        }
        Ok(self.inbox_root.join("deleted").join(id))
    }

    pub fn is_deleted_sync(&self, id: &str) -> Result<bool, SessionPoolError> {
        if self.removed.lock().expect("removed lock").contains(id) {
            return Ok(true);
        }
        let path = self.deleted_file(id)?;
        Ok(path.exists())
    }

    pub fn mark_deleted_sync(&self, id: &str) -> Result<(), SessionPoolError> {
        let tombstone_path = self.deleted_file(id)?;
        if let Some(parent) = tombstone_path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                SessionPoolError::Storage(StorageError::from_io(&e, "创建会话删除墓碑目录"))
            })?;
        }
        {
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tombstone_path)
                .map_err(|e| {
                    if e.kind() == io::ErrorKind::AlreadyExists {
                        SessionPoolError::NotFound("会话不存在".to_owned())
                    } else {
                        SessionPoolError::Storage(StorageError::from_io(&e, "写入会话删除墓碑"))
                    }
                })?;
            let _ = f.write_all(b"deleted");
            let _ = f.sync_all();
        }
        self.removed
            .lock()
            .expect("removed lock")
            .insert(id.to_owned());
        Ok(())
    }

    pub fn read_created_sync(&self) -> Result<BTreeMap<String, Option<String>>, SessionPoolError> {
        let path = self.created_file();
        match fs::read(&path) {
            Ok(bytes) => {
                let map: BTreeMap<String, Option<String>> = serde_json::from_slice(&bytes)
                    .map_err(|_| {
                        SessionPoolError::ConfigurationUnavailable("会话索引损坏".to_owned())
                    })?;
                if !map.iter().all(|(k, v)| {
                    is_valid_session_id_key(k)
                        && v.as_ref().is_none_or(|id| is_valid_session_id_key(id))
                }) {
                    return Err(SessionPoolError::ConfigurationUnavailable(
                        "会话索引损坏".to_owned(),
                    ));
                }
                Ok(map)
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(err) => Err(SessionPoolError::Storage(StorageError::from_io(
                &err,
                "读取会话创建索引",
            ))),
        }
    }

    /// Registers a new session ID under `request_key` (writing `unflushed/<id>.json` and `created.json`),
    /// or returns the previously registered session ID if `request_key` already exists.
    pub async fn get_or_create_registration(
        &self,
        request_key: &str,
        build_snapshot: impl FnOnce() -> UnflushedSessionSnapshot,
    ) -> Result<(String, bool), SessionPoolError> {
        let _serial = self.created_lock.lock().await;
        let mut entries = self.read_created_sync()?;
        if let Some(existing) = entries.get(request_key) {
            return match existing {
                Some(id) => Ok((id.clone(), false)),
                None => Err(SessionPoolError::Conflict(
                    "创建请求对应的会话已删除".to_owned(),
                )),
            };
        }
        let unflushed = build_snapshot();
        let id = unflushed.id.clone();
        self.write_unflushed_sync(&unflushed)?;
        entries.insert(request_key.to_owned(), Some(id.clone()));
        atomic_write_json(&self.created_file(), &entries, "保存会话创建索引")
            .await
            .map_err(SessionPoolError::Storage)?;
        Ok((id, true))
    }

    pub async fn clear_created_for_deleted(&self, id: &str) {
        let _serial = self.created_lock.lock().await;
        if let Ok(mut created) = self.read_created_sync() {
            let mut changed = false;
            for val in created.values_mut() {
                if val.as_deref() == Some(id) {
                    *val = None;
                    changed = true;
                }
            }
            if changed {
                let _ = atomic_write_json(&self.created_file(), &created, "更新会话创建索引").await;
            }
        }
    }

    pub fn read_legacy_created_times_sync(&self) -> BTreeMap<String, String> {
        let path = self.legacy_created_times_file();
        fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn read_unflushed_sync(&self, id: &str) -> Option<UnflushedSessionSnapshot> {
        let path = self.unflushed_file(id);
        let bytes = fs::read(path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub fn list_all_unflushed_sync(&self) -> Vec<UnflushedSessionSnapshot> {
        let dir = self.unflushed_dir();
        let Ok(entries) = fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            if let Ok(bytes) = fs::read(&path)
                && let Ok(snap) = serde_json::from_slice::<UnflushedSessionSnapshot>(&bytes)
            {
                out.push(snap);
            }
        }
        out
    }

    pub fn write_unflushed_sync(
        &self,
        snapshot: &UnflushedSessionSnapshot,
    ) -> Result<(), SessionPoolError> {
        let path = self.unflushed_file(&snapshot.id);
        atomic_write_json_sync(&path, snapshot, "保存未落盘会话快照")
            .map_err(SessionPoolError::Storage)
    }

    pub fn remove_unflushed_sync(&self, id: &str) {
        let _ = fs::remove_file(self.unflushed_file(id));
    }

    /// Locates all persisted `.jsonl` files whose session header matches `id`, using an
    /// `(mtime, size)`-validated header cache so opening a session never parses full JSONL histories.
    pub async fn find_session_jsonl_paths(&self, id: &str) -> Vec<PathBuf> {
        let store = self.clone();
        let target_id = id.to_owned();
        tokio::task::spawn_blocking(move || store.find_session_jsonl_paths_sync(&target_id))
            .await
            .unwrap_or_default()
    }

    fn find_session_jsonl_paths_sync(&self, target_id: &str) -> Vec<PathBuf> {
        let files = collect_project_jsonl_files(&self.sessions_root);
        let mut live_paths = HashSet::with_capacity(files.len());
        let mut matches = Vec::new();
        let mut to_update: Vec<(PathBuf, FileFingerprint, Option<String>)> = Vec::new();

        {
            let cache = self.header_cache.read().expect("header_cache read lock");
            for path in &files {
                let Some(fp) = jsonl_fingerprint(path) else {
                    continue;
                };
                live_paths.insert(path.clone());
                if let Some((cached_fp, cached_id)) = cache.get(path)
                    && *cached_fp == fp
                {
                    if cached_id.as_deref() == Some(target_id) {
                        matches.push(path.clone());
                    }
                    continue;
                }
                let parsed_id = read_session_header_id_sync(path);
                if parsed_id.as_deref() == Some(target_id) {
                    matches.push(path.clone());
                }
                to_update.push((path.clone(), fp, parsed_id));
            }
        }

        if !to_update.is_empty()
            || self
                .header_cache
                .read()
                .expect("header_cache read lock")
                .len()
                > live_paths.len()
        {
            let mut cache = self.header_cache.write().expect("header_cache write lock");
            cache.retain(|path, _| live_paths.contains(path));
            for (path, fp, parsed_id) in to_update {
                cache.insert(path, (fp, parsed_id));
            }
        }
        matches
    }

    /// Scans `data/sessions/*.jsonl` and all `data/sessions/--*--/*.jsonl` workspace subdirectories,
    /// reusing `(mtime, size)`-validated cached `SessionInfo` entries for unchanged files.
    pub async fn list_all_project_sessions(&self) -> Vec<SessionInfo> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.list_all_project_sessions_sync())
            .await
            .unwrap_or_default()
    }

    fn list_all_project_sessions_sync(&self) -> Vec<SessionInfo> {
        let files = collect_project_jsonl_files(&self.sessions_root);
        let mut live_paths = HashSet::with_capacity(files.len());
        let mut all = Vec::with_capacity(files.len());
        let mut info_updates: Vec<(PathBuf, FileFingerprint, Option<SessionInfo>)> = Vec::new();
        let mut header_updates = Vec::new();

        {
            let cache = self.info_cache.read().expect("info_cache read lock");
            for path in &files {
                let Some(fp) = jsonl_fingerprint(path) else {
                    continue;
                };
                live_paths.insert(path.clone());
                if let Some((cached_fp, cached_info)) = cache.get(path)
                    && *cached_fp == fp
                {
                    if let Some(info) = cached_info {
                        all.push(info.clone());
                    }
                    continue;
                }
                let built = build_session_info_sync(path);
                if let Some(ref info) = built {
                    header_updates.push((path.clone(), fp, Some(info.id.clone())));
                    all.push(info.clone());
                }
                info_updates.push((path.clone(), fp, built));
            }
        }

        if !info_updates.is_empty()
            || self.info_cache.read().expect("info_cache read lock").len() > live_paths.len()
        {
            let mut cache = self.info_cache.write().expect("info_cache write lock");
            cache.retain(|path, _| live_paths.contains(path));
            for (path, fp, info) in info_updates {
                cache.insert(path, (fp, info));
            }
        }
        if !header_updates.is_empty() {
            let mut hcache = self.header_cache.write().expect("header_cache write lock");
            hcache.retain(|path, _| live_paths.contains(path));
            for (path, fp, id) in header_updates {
                hcache.insert(path, (fp, id));
            }
        }
        all.sort_by_key(|a| std::cmp::Reverse(a.modified_ms));
        all
    }
}

fn collect_project_jsonl_files(root: &Path) -> Vec<PathBuf> {
    if !root.exists() {
        return Vec::new();
    }
    let mut dirs = vec![root.to_path_buf()];
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.is_dir() && !dirs.contains(&path) {
                dirs.push(path);
            }
        }
    }
    let mut files = Vec::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some("jsonl") {
                files.push(path);
            }
        }
    }
    files
}

fn jsonl_fingerprint(path: &Path) -> Option<FileFingerprint> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(u64::MAX as u128) as u64)
        .unwrap_or(0);
    Some((mtime_ns, meta.len()))
}

fn read_session_header_id_sync(path: &Path) -> Option<String> {
    read_session_header(path)
        .ok()
        .flatten()
        .map(|header| header.id)
        .filter(|id| !id.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_index_skips_blank_lines_and_survives_unreadable_summary() {
        let root = std::env::temp_dir().join(format!("cst-index-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("session.jsonl");
        fs::write(&path, b"\r\n  \n{\"type\":\"session\",\"version\":3,\"id\":\"s1\",\"timestamp\":\"2026-01-01T00:00:00Z\",\"cwd\":\".\"}\n\xff\n").unwrap();
        let index = SessionIndexStore::new(root.clone(), root.join("inbox"));
        assert_eq!(
            index.find_session_jsonl_paths_sync("s1"),
            vec![path.clone()]
        );
        assert!(index.list_all_project_sessions_sync().is_empty());
        assert_eq!(index.find_session_jsonl_paths_sync("s1"), vec![path]);
        fs::remove_dir_all(root).unwrap();
    }
}
