use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek};
use std::path::{Path, PathBuf};

use cst_os::Storage;
use pi_agent::AgentMessage;
use pi_ai::StopReason;
use pi_session::{
    ContextBreakdown, ContextUsageSource, FileEntry, LiveContextUsage, SessionEntry,
    SessionManager, find_latest_response, is_virtual_model,
    live_context_usage_for_branch_with_options, parse_session_entry_line,
};
use serde::Serialize;

use super::insights::{SessionTotalsSummary, compute_session_totals_summary};
use super::{SessionPool, SessionPoolError, default_model_reference, explicit_model};
use crate::locks::StorageError;

/// 单次有效模型回复的 Token 分项（与 `pi-ai` 归一化口径一致：`input`、`cache_read`、`cache_write` 互斥）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUsageTokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub total: u64,
}

/// 当前活跃分支最近一次有效模型调用的用量与缓存命中率。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUsageSummary {
    pub scope: &'static str,
    pub source_entry_id: Option<String>,
    pub tokens: SessionUsageTokens,
    pub cache_hit_rate: Option<f64>,
}

impl Default for SessionUsageSummary {
    fn default() -> Self {
        Self {
            scope: "last_assistant",
            source_entry_id: None,
            tokens: SessionUsageTokens::default(),
            cache_hit_rate: None,
        }
    }
}

/// `GET /api/sessions/:id/usage` 响应载荷。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUsagePayload {
    pub revision: u64,
    pub session_id: String,
    pub leaf_id: Option<String>,
    pub context_usage: Option<LiveContextUsage>,
    pub usage: SessionUsageSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_totals: Option<SessionTotalsSummary>,
}

/// 沿当前活跃分支逆序计算缓存命中率与用量：
/// 1. 只统计当前叶节点所在分支，排除其他分叉分支；
/// 2. 遇到 `Compaction`、`ContextEdit`、`BranchSummary` 边界即停止，压缩或分支总结后无新回复时返回 `cache_hit_rate: None`；
/// 3. 取边界之后最后一条非中止、非报错且含有效用量数据的 `Assistant` 回复；
/// 4. 命中率按 `cache_read / (input + cache_read + cache_write)` 计算。
pub fn compute_branch_usage(branch: &[SessionEntry]) -> SessionUsageSummary {
    for entry in branch.iter().rev() {
        match entry {
            SessionEntry::Compaction(_)
            | SessionEntry::ContextEdit(_)
            | SessionEntry::BranchSummary(_) => {
                break;
            }
            SessionEntry::Message(m) => {
                let AgentMessage::Assistant(assistant) = &m.message else {
                    continue;
                };
                if matches!(
                    assistant.stop_reason,
                    StopReason::Aborted | StopReason::Error
                ) {
                    continue;
                }
                let u = &assistant.usage;
                let total_input = u
                    .input
                    .saturating_add(u.cache_read)
                    .saturating_add(u.cache_write);
                let total = if u.total_tokens > 0 {
                    u.total_tokens
                } else {
                    total_input.saturating_add(u.output)
                };
                if total_input == 0 && total == 0 {
                    continue;
                }
                let cache_hit_rate = (total_input > 0).then(|| {
                    u.cache_read as f64
                        / (u.input as f64 + u.cache_read as f64 + u.cache_write as f64)
                });
                return SessionUsageSummary {
                    scope: "last_assistant",
                    source_entry_id: Some(m.id.clone()),
                    tokens: SessionUsageTokens {
                        input: u.input,
                        output: u.output,
                        cache_read: u.cache_read,
                        cache_write: u.cache_write,
                        total,
                    },
                    cache_hit_rate,
                };
            }
            _ => {}
        }
    }

    SessionUsageSummary {
        scope: "last_assistant",
        source_entry_id: None,
        tokens: SessionUsageTokens::default(),
        cache_hit_rate: None,
    }
}

fn session_not_found() -> SessionPoolError {
    SessionPoolError::NotFound("会话不存在或 ID 不唯一".to_owned())
}

fn usage_io(error: std::io::Error) -> SessionPoolError {
    SessionPoolError::Storage(StorageError::from_io(&error, "读取会话用量"))
}

fn parse_line(line: &[u8]) -> Option<FileEntry> {
    std::str::from_utf8(line)
        .ok()
        .and_then(parse_session_entry_line)
}

/// 有界读取首个非空头部并提取会话 ID，确保概览枚举与单会话读取对前导空白和重名 ID 判定完全一致（R3-P0-02）。
fn read_session_header_id_bounded(file: &mut File) -> Option<String> {
    const HEADER_LIMIT: u64 = 1024 * 1024;
    let mut header = BufReader::new(file.take(HEADER_LIMIT + 1));
    let mut line = Vec::new();
    let mut scanned = 0u64;
    loop {
        line.clear();
        let Ok(n) = header.read_until(b'\n', &mut line) else {
            return None;
        };
        scanned += n as u64;
        if n == 0 || scanned > HEADER_LIMIT {
            return None;
        }
        if !line.iter().all(u8::is_ascii_whitespace) {
            return match parse_line(&line) {
                Some(FileEntry::Session(h)) if !h.id.is_empty() => Some(h.id),
                _ => None,
            };
        }
    }
}

fn has_session_id(file: &mut File, id: &str) -> bool {
    read_session_header_id_bounded(file).as_deref() == Some(id)
}

pub(super) fn read_saved_manager(
    root: &Path,
    data: &Path,
    id: &str,
) -> Result<Option<SessionManager>, SessionPoolError> {
    let cancel = tokio_util::sync::CancellationToken::new();
    read_saved_manager_with_cancel(root, data, id, &cancel)
}

/// 支持取消检查的受限目录单会话读取，保证断开连接时目录扫描与行读取都能及时中止（R3-P1-04）。
pub(super) fn read_saved_manager_with_cancel(
    root: &Path,
    data: &Path,
    id: &str,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<Option<SessionManager>, SessionPoolError> {
    if cancel.is_cancelled() {
        return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
    }
    if !data.join("sessions").exists() {
        return Ok(None);
    }
    // Honor the configured data-root override while validating and pinning its descendants.
    let (anchor, rel) = data
        .strip_prefix(root)
        .map_or((data, Path::new("")), |rel| (root, rel));
    let storage = Storage::new(anchor).map_err(SessionPoolError::Conflict)?;
    let relative = rel.join("sessions");
    let _root_pin = storage
        .pin_directory(&relative, false)
        .map_err(SessionPoolError::Conflict)?;
    let root = storage.root.join(&relative);
    let mut dirs = vec![relative];
    for entry in fs::read_dir(&root)
        .map_err(usage_io)?
        .filter_map(Result::ok)
    {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            dirs.push(dirs[0].join(entry.file_name()));
        }
    }
    let mut matched = None;
    for dir in dirs {
        if cancel.is_cancelled() {
            return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
        }
        let Ok(_pin) = storage.pin_directory(&dir, false) else {
            continue;
        };
        let Ok(entries) = fs::read_dir(storage.root.join(dir)) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            if cancel.is_cancelled() {
                return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
            }
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                continue;
            }
            let Ok(Some(mut file)) = storage.open_read(&path) else {
                continue;
            };
            if has_session_id(&mut file, id) && matched.replace(file).is_some() {
                return Err(session_not_found());
            }
        }
    }
    let Some(mut file) = matched else {
        return Ok(None);
    };
    file.rewind().map_err(usage_io)?;
    let mut reader = BufReader::new(file);
    let mut entries = Vec::new();
    let mut line = Vec::new();
    let mut lines_read = 0usize;
    while reader.read_until(b'\n', &mut line).map_err(usage_io)? != 0 {
        if lines_read & 63 == 0 && cancel.is_cancelled() {
            return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
        }
        lines_read += 1;
        if let Some(entry) = parse_line(&line) {
            entries.push(entry);
        }
        line.clear();
    }
    let Some(FileEntry::Session(header)) = entries.first() else {
        return Err(SessionPoolError::Conflict(
            "会话文件缺少有效头部".to_owned(),
        ));
    };
    if header.id != id {
        return Err(session_not_found());
    }
    SessionManager::in_memory(header.cwd.clone(), None, Some(entries))
        .map(Some)
        .map_err(|err| SessionPoolError::Conflict(err.to_string()))
}

/// 核对指定会话 ID 在受限磁盘目录中是否存在两份及以上有效 JSONL，供已加载活动槽复核重名（R3-P0-02）。
/// 0 份（未落盘内存会话）或 1 份返回 `Ok(false)`；>= 2 份返回 `Ok(true)`。
pub(super) fn is_duplicate_saved_session_id_safe(
    root: &Path,
    data: &Path,
    id: &str,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<bool, SessionPoolError> {
    if cancel.is_cancelled() {
        return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
    }
    if !data.join("sessions").exists() {
        return Ok(false);
    }
    let (anchor, rel) = data
        .strip_prefix(root)
        .map_or((data, Path::new("")), |rel| (root, rel));
    let storage = Storage::new(anchor).map_err(SessionPoolError::Conflict)?;
    let relative = rel.join("sessions");
    let _root_pin = storage
        .pin_directory(&relative, false)
        .map_err(SessionPoolError::Conflict)?;
    let sessions_dir = storage.root.join(&relative);
    let mut dirs = vec![relative];
    for entry in fs::read_dir(&sessions_dir)
        .map_err(usage_io)?
        .filter_map(Result::ok)
    {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            dirs.push(dirs[0].join(entry.file_name()));
        }
    }
    let mut hits = 0usize;
    for dir in dirs {
        if cancel.is_cancelled() {
            return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
        }
        let Ok(_pin) = storage.pin_directory(&dir, false) else {
            continue;
        };
        let Ok(entries) = fs::read_dir(storage.root.join(&dir)) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            if cancel.is_cancelled() {
                return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
            }
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                continue;
            }
            let Ok(Some(mut file)) = storage.open_read(&path) else {
                continue;
            };
            if has_session_id(&mut file, id) {
                hits += 1;
                if hits >= 2 {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// 复用与 `read_saved_manager` 一致的目录固定、防符号链接逃逸、有界首个非空头部与重名拒绝规则，
/// 返回 `(唯一合法会话路径表, 磁盘重名 ID 集合)`，供概览同时拦截冷会话与已加载活动槽的重名（R3-P0-02 / R3-P1-04）。
pub(super) fn scan_saved_session_paths_safe(
    root: &Path,
    data: &Path,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<(BTreeMap<String, PathBuf>, BTreeSet<String>), SessionPoolError> {
    if !data.join("sessions").exists() {
        return Ok((BTreeMap::new(), BTreeSet::new()));
    }
    let (anchor, rel) = data
        .strip_prefix(root)
        .map_or((data, Path::new("")), |rel| (root, rel));
    let storage = Storage::new(anchor).map_err(SessionPoolError::Conflict)?;
    let relative = rel.join("sessions");
    let _root_pin = storage
        .pin_directory(&relative, false)
        .map_err(SessionPoolError::Conflict)?;
    let sessions_dir = storage.root.join(&relative);
    let mut dirs = vec![relative];
    for entry in fs::read_dir(&sessions_dir)
        .map_err(usage_io)?
        .filter_map(Result::ok)
    {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            dirs.push(dirs[0].join(entry.file_name()));
        }
    }

    let mut seen_paths: BTreeMap<String, Option<PathBuf>> = BTreeMap::new();
    let mut duplicate_ids: BTreeSet<String> = BTreeSet::new();
    for dir in dirs {
        if cancel.is_cancelled() {
            return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
        }
        let Ok(_pin) = storage.pin_directory(&dir, false) else {
            continue;
        };
        let Ok(entries) = fs::read_dir(storage.root.join(&dir)) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            if cancel.is_cancelled() {
                return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
            }
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                continue;
            }
            let Ok(Some(mut file)) = storage.open_read(&path) else {
                continue;
            };
            let Some(header_id) = read_session_header_id_bounded(&mut file) else {
                continue;
            };
            if !super::attachments::is_valid_session_id_key(&header_id) {
                continue;
            }
            seen_paths
                .entry(header_id.clone())
                .and_modify(|slot| {
                    *slot = None;
                    duplicate_ids.insert(header_id.clone());
                })
                .or_insert(Some(path));
        }
    }

    let unique = seen_paths
        .into_iter()
        .filter_map(|(id, path_opt)| path_opt.map(|p| (id, p)))
        .collect();
    Ok((unique, duplicate_ids))
}

/// 按安全固定目录单文件流式解析已保存会话，支持行级取消检查，供概览逐文件聚合后立即释放内存（R3-P1-04）。
pub(super) fn load_saved_manager_from_path_safe(
    root: &Path,
    data: &Path,
    expected_id: &str,
    path: &Path,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<Option<SessionManager>, SessionPoolError> {
    if cancel.is_cancelled() {
        return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
    }
    let (anchor, rel) = data
        .strip_prefix(root)
        .map_or((data, Path::new("")), |rel| (root, rel));
    let storage = Storage::new(anchor).map_err(SessionPoolError::Conflict)?;
    let relative = rel.join("sessions");
    let _root_pin = storage
        .pin_directory(&relative, false)
        .map_err(SessionPoolError::Conflict)?;
    if let Ok(rel_file) = path.strip_prefix(&storage.root)
        && let Some(parent) = rel_file.parent()
    {
        let _parent_pin = storage
            .pin_directory(parent, false)
            .map_err(SessionPoolError::Conflict)?;
    }
    let Ok(Some(file)) = storage.open_read(path) else {
        return Ok(None);
    };
    let mut reader = BufReader::new(file);
    let mut entries = Vec::new();
    let mut line = Vec::new();
    let mut lines_read = 0usize;
    loop {
        if lines_read & 63 == 0 && cancel.is_cancelled() {
            return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
        }
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(_) => {
                lines_read += 1;
                if let Some(entry) = parse_line(&line) {
                    entries.push(entry);
                }
                line.clear();
            }
            Err(_) => return Ok(None),
        }
    }
    let Some(FileEntry::Session(header)) = entries.first() else {
        return Ok(None);
    };
    if header.id != expected_id {
        return Ok(None);
    }
    Ok(SessionManager::in_memory(header.cwd.clone(), None, Some(entries)).ok())
}

impl SessionPool {
    /// Read a loaded session or project a saved transcript without opening a writer or inbox.
    pub async fn read_session_usage(
        &self,
        id: &str,
    ) -> Result<SessionUsagePayload, SessionPoolError> {
        let loading = self.load_locks.lock(id).await;
        if self.is_deleted_sync(id)? {
            return Err(session_not_found());
        }
        let loaded = self.slots.lock().await.get(id).cloned();
        if let Some(slot) = loaded {
            // 一次加锁原子取得 leafId、branch、contextUsage、usage 与 revision，避免切分支后错配（R3-P1-10）。
            let (leaf_id, branch, context_usage, usage, revision) =
                slot.context_monitor.snapshot_fields(slot.session());
            drop(loading);
            let kit = self.host.kit();
            let kit_root = kit.root().to_owned();
            let data_dir = kit.data_dir().to_owned();
            let runtime = self.host.auth().runtime().clone();
            let sid = id.to_owned();
            let totals = tokio::task::spawn_blocking(move || -> Result<_, SessionPoolError> {
                let cancel = tokio_util::sync::CancellationToken::new();
                // 即使会话已加载在内存槽中，若磁盘出现重名文件也一律拒绝（R3-P0-02）。
                if is_duplicate_saved_session_id_safe(&kit_root, &data_dir, &sid, &cancel)? {
                    return Err(session_not_found());
                }
                Ok(compute_session_totals_summary(
                    &kit_root, &data_dir, &runtime, &sid, &branch,
                ))
            })
            .await
            .map_err(|_| SessionPoolError::Conflict("计算会话累计任务异常退出".to_owned()))??;
            return Ok(SessionUsagePayload {
                revision,
                session_id: id.to_owned(),
                leaf_id,
                context_usage,
                usage,
                session_totals: Some(totals),
            });
        }
        drop(loading);

        let kit = self.host.kit();
        let root = kit.root().to_owned();
        let data = kit.data_dir().to_owned();
        let saved_id = id.to_owned();
        let runtime_clone = self.host.auth().runtime().clone();
        let default_ref = default_model_reference(&self.settings_manager());
        let saved_result = tokio::task::spawn_blocking(move || -> Result<_, SessionPoolError> {
            let Some(manager) = read_saved_manager(&root, &data, &saved_id)? else {
                return Ok(None);
            };
            let branch = manager.get_branch(None);
            let mut projection = manager.build_session_projection();
            cst_kit::image_context::expand_image_env_contexts(&branch, &mut projection.messages);
            let (provider, model_id) = projection
                .model
                .as_ref()
                .map(|model| (model.provider.clone(), model.model_id.clone()))
                .unwrap_or(default_ref);
            let model = explicit_model(&runtime_clone, &provider, &model_id);
            let window = if is_virtual_model(&model) {
                find_latest_response(&projection.messages)
                    .and_then(|reply| runtime_clone.get_model(&reply.provider, &reply.model))
                    .map_or(model.context_window, |physical| physical.context_window)
            } else {
                model.context_window
            };
            let totals =
                compute_session_totals_summary(&root, &data, &runtime_clone, &saved_id, &branch);
            let empty_hooks = HashMap::new();
            let skills_root = root.join("app").join("skills");
            let session_cwd = Path::new(manager.get_cwd());
            Ok(Some((
                manager.get_leaf_id().map(str::to_owned),
                compute_branch_usage(&branch),
                live_context_usage_for_branch_with_options(
                    &projection,
                    &branch,
                    window,
                    0,
                    Some(&empty_hooks),
                    Some(&skills_root),
                    Some(session_cwd),
                ),
                Some(totals),
            )))
        })
        .await
        .map_err(|_| SessionPoolError::Conflict("读取会话用量任务异常退出".to_owned()))??;
        let runtime = self.host.auth().runtime();
        let default_model = || default_model_reference(&self.settings_manager());
        let (leaf_id, usage, context_usage, session_totals) = if let Some(computed) = saved_result {
            computed
        } else {
            let unflushed = self.read_unflushed_sync(id);
            if unflushed.is_none()
                && !self
                    .read_created_sync()?
                    .values()
                    .any(|saved| saved.as_deref() == Some(id))
            {
                return Err(session_not_found());
            }
            let (provider, model_id) = unflushed
                .and_then(|saved| saved.model)
                .map(|model| (model.provider, model.model_id))
                .unwrap_or_else(default_model);
            let window = explicit_model(runtime, &provider, &model_id).context_window;
            let context = (window > 0).then_some(LiveContextUsage {
                tokens: 0,
                context_window: window,
                percent: 0.0,
                source: ContextUsageSource::Exact,
                streaming_delta_tokens: 0,
                breakdown: ContextBreakdown::default(),
            });
            (
                None,
                compute_branch_usage(&[]),
                context,
                Some(SessionTotalsSummary::default()),
            )
        };
        Ok(SessionUsagePayload {
            revision: 0,
            session_id: id.to_owned(),
            leaf_id,
            context_usage,
            usage,
            session_totals,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::compute_branch_usage;
    use pi_agent::AgentMessage;
    use pi_ai::{AssistantMessage, StopReason, UserContent, UserMessage};
    use pi_session::{
        BranchSummaryEntry, CompactionEntry, ContextEditEntry, SessionEntry, SessionMessageEntry,
    };
    use serde_json::json;

    fn user_entry(id: &str, parent_id: Option<&str>) -> SessionEntry {
        SessionEntry::Message(SessionMessageEntry {
            id: id.to_owned(),
            parent_id: parent_id.map(str::to_owned),
            timestamp: "2026-11-24T00:00:00.000Z".to_owned(),
            message: AgentMessage::User(UserMessage {
                content: UserContent::Text("hello".to_owned()),
                timestamp: 1,
            }),
        })
    }

    fn assistant_entry(
        id: &str,
        parent_id: Option<&str>,
        stop_reason: StopReason,
        input: u64,
        output: u64,
        cache_read: u64,
        cache_write: u64,
    ) -> SessionEntry {
        let total_tokens = input + output + cache_read + cache_write;
        let mut msg: AssistantMessage = serde_json::from_value(json!({
            "role": "assistant",
            "content": [{"type": "text", "text": "ok"}],
            "api": "openai-completions",
            "provider": "deepseek",
            "model": "deepseek-flash",
            "usage": {
                "input": input,
                "output": output,
                "cacheRead": cache_read,
                "cacheWrite": cache_write,
                "totalTokens": total_tokens,
                "cost": {
                    "input": 0.0,
                    "output": 0.0,
                    "cacheRead": 0.0,
                    "cacheWrite": 0.0,
                    "total": 0.0
                }
            },
            "stopReason": "stop",
            "timestamp": 2
        }))
        .expect("assistant message fixture");
        msg.stop_reason = stop_reason;
        SessionEntry::Message(SessionMessageEntry {
            id: id.to_owned(),
            parent_id: parent_id.map(str::to_owned),
            timestamp: "2026-11-24T00:00:01.000Z".to_owned(),
            message: AgentMessage::Assistant(msg),
        })
    }

    fn compaction_entry(id: &str, parent_id: Option<&str>) -> SessionEntry {
        SessionEntry::Compaction(CompactionEntry {
            id: id.to_owned(),
            parent_id: parent_id.map(str::to_owned),
            timestamp: "2026-11-24T00:00:02.000Z".to_owned(),
            summary: "summary".to_owned(),
            first_kept_entry_id: id.to_owned(),
            first_kept_entry_index: None,
            tokens_before: 20_000,
            tokens_after: None,
            duration_ms: None,
            trigger: None,
            details: None,
            from_hook: None,
            system_message: None,
            usage: None,
        })
    }

    fn branch_summary_entry(id: &str, parent_id: Option<&str>, from_id: &str) -> SessionEntry {
        SessionEntry::BranchSummary(BranchSummaryEntry {
            id: id.to_owned(),
            parent_id: parent_id.map(str::to_owned),
            timestamp: "2026-11-24T00:00:03.000Z".to_owned(),
            from_id: from_id.to_owned(),
            summary: "branch summary".to_owned(),
            details: None,
            from_hook: None,
            usage: None,
        })
    }

    #[test]
    fn empty_or_user_only_branch_has_no_cache_hit_rate() {
        let empty = compute_branch_usage(&[]);
        assert!(empty.cache_hit_rate.is_none());
        assert!(empty.source_entry_id.is_none());
        assert_eq!(empty.tokens.total, 0);

        let user_only = compute_branch_usage(&[user_entry("u1", None)]);
        assert!(user_only.cache_hit_rate.is_none());
        assert!(user_only.source_entry_id.is_none());
    }

    #[test]
    fn uses_last_valid_assistant_not_cumulative_totals() {
        let branch = vec![
            user_entry("u1", None),
            assistant_entry("a1", Some("u1"), StopReason::Stop, 5000, 200, 0, 0),
            user_entry("u2", Some("a1")),
            assistant_entry("a2", Some("u2"), StopReason::Stop, 1000, 150, 9000, 0),
            // Aborted / errored trailing replies are ignored so the last valid reply stays intact.
            assistant_entry("a3", Some("a2"), StopReason::Error, 100, 0, 0, 0),
            assistant_entry("a4", Some("a3"), StopReason::Aborted, 100, 0, 0, 0),
        ];
        let summary = compute_branch_usage(&branch);
        assert_eq!(summary.source_entry_id.as_deref(), Some("a2"));
        assert_eq!(summary.tokens.input, 1000);
        assert_eq!(summary.tokens.output, 150);
        assert_eq!(summary.tokens.cache_read, 9000);
        assert_eq!(summary.tokens.total, 10_150);
        let rate = summary.cache_hit_rate.expect("hit rate");
        assert!((rate - 0.9).abs() < 1e-9);
    }

    #[test]
    fn resets_after_compaction_and_recomputes_on_post_compaction_reply() {
        let compacted_only = vec![
            user_entry("u1", None),
            assistant_entry("a1", Some("u1"), StopReason::Stop, 1000, 100, 9000, 0),
            compaction_entry("c1", Some("a1")),
        ];
        let after_compact = compute_branch_usage(&compacted_only);
        assert!(after_compact.cache_hit_rate.is_none());
        assert!(after_compact.source_entry_id.is_none());

        let mut with_reply = compacted_only;
        with_reply.push(user_entry("u2", Some("c1")));
        with_reply.push(assistant_entry(
            "a2",
            Some("u2"),
            StopReason::Stop,
            1307,
            136,
            5632,
            0,
        ));
        let post = compute_branch_usage(&with_reply);
        assert_eq!(post.source_entry_id.as_deref(), Some("a2"));
        let expected = 5632.0 / (1307.0 + 5632.0);
        assert!((post.cache_hit_rate.unwrap() - expected).abs() < 1e-9);
    }

    #[test]
    fn stops_at_branch_summary_and_context_edit_boundaries() {
        let after_branch_summary = vec![
            user_entry("u1", None),
            assistant_entry("a1", Some("u1"), StopReason::Stop, 200, 50, 800, 0),
            branch_summary_entry("bs1", Some("a1"), "other_leaf"),
        ];
        assert!(
            compute_branch_usage(&after_branch_summary)
                .cache_hit_rate
                .is_none()
        );

        let context_edit = ContextEditEntry {
            id: "ce1".to_owned(),
            parent_id: Some("a1".to_owned()),
            timestamp: "2026-11-24T00:00:04.000Z".to_owned(),
            target_id: "u1".to_owned(),
            replacement: None,
        };
        let after_edit = vec![
            user_entry("u1", None),
            assistant_entry("a1", Some("u1"), StopReason::Stop, 200, 50, 800, 0),
            SessionEntry::ContextEdit(context_edit),
        ];
        assert!(compute_branch_usage(&after_edit).cache_hit_rate.is_none());
    }

    #[test]
    fn includes_cache_write_in_total_input_denominator() {
        // Anthropic-style reply: 200 fresh input + 6000 cache read + 3800 cache write = 10000 input
        let branch = vec![
            user_entry("u1", None),
            assistant_entry("a1", Some("u1"), StopReason::Stop, 200, 400, 6000, 3800),
        ];
        let summary = compute_branch_usage(&branch);
        assert_eq!(summary.tokens.cache_write, 3800);
        let rate = summary.cache_hit_rate.expect("hit rate");
        assert!((rate - 0.6).abs() < 1e-9);
    }
}
