use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pi_agent::{AgentMessage, BoxFuture};
use pi_ai::{ContentBlock, ToolResultMessage};
use pi_session::SessionEntry;
use serde_json::{Value, json};

use crate::discovery::strip_windows_verbatim_prefix;
use crate::error::{ServiceError, ServiceErrorKind};
use crate::session::slot::SessionSlot;

pub(crate) type RunbookOpenerFn =
    Arc<dyn Fn(PathBuf) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

pub type RunbookExecutorFn = Arc<
    dyn Fn(
            cst_kit::runbook::exec::RunbookExecRequest,
            Option<cst_kit::runbook::exec::StreamOutputCallback>,
        )
            -> BoxFuture<'static, Result<cst_kit::runbook::exec::RunbookExecutionDetails, String>>
        + Send
        + Sync,
>;

pub(crate) fn default_runbook_opener() -> RunbookOpenerFn {
    Arc::new(|file: PathBuf| {
        Box::pin(async move {
            #[cfg(windows)]
            {
                let notepad = cst_os::system_directory()?.join("notepad.exe");
                cst_os::process::with_spawn_inheritance_lock(|| {
                    tokio::process::Command::new(notepad).arg(&file).spawn()
                })
                .map(|_| ())
                .map_err(|_| "无法启动记事本".to_owned())
            }
            #[cfg(not(windows))]
            {
                let _ = file;
                Err("当前系统不支持本地清单打开".to_owned())
            }
        })
    })
}

pub(crate) use cst_kit::runbook::{
    extract_delivered_runbook_file, extract_runbook_plan_ref, extract_runbook_plan_snapshot,
};

pub(crate) fn annotate_deprecated_runbook_message(
    msg: &mut Value,
    deprecated: &std::collections::BTreeMap<String, Option<String>>,
) {
    if deprecated.is_empty() || msg.get("role").and_then(Value::as_str) != Some("toolResult") {
        return;
    }
    let Some(rb) = msg
        .get_mut("details")
        .and_then(|d| d.get_mut("runbook"))
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    if matches!(
        rb.get("action").and_then(Value::as_str),
        Some("deprecated" | "listed")
    ) {
        return;
    }
    let Some(id) = rb
        .get("runbookId")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return;
    };
    if let Some(reason) = deprecated.get(&id) {
        rb.insert("deprecated".to_owned(), json!(true));
        if let Some(reason_text) = reason
            && !reason_text.trim().is_empty()
        {
            rb.insert("deprecatedReason".to_owned(), json!(reason_text));
        }
    }
}

pub(crate) fn resolve_runbook_card(
    branch: &[SessionEntry],
    entry_id: &str,
    tool_call_id: &str,
) -> Result<ToolResultMessage, ServiceError> {
    let Some(index) = branch.iter().position(|e| e.id() == entry_id) else {
        return Err(ServiceError::new(
            ServiceErrorKind::InvalidInput,
            "invalid_request",
            "请求对应的清单调用不存在",
        ));
    };
    let SessionEntry::Message(msg_entry) = &branch[index] else {
        return Err(ServiceError::new(
            ServiceErrorKind::InvalidInput,
            "invalid_request",
            "请求对应的清单调用不存在",
        ));
    };
    let AgentMessage::Assistant(assistant) = &msg_entry.message else {
        return Err(ServiceError::new(
            ServiceErrorKind::InvalidInput,
            "invalid_request",
            "请求对应的清单调用不存在",
        ));
    };
    let Some(call_name) = assistant.content.iter().find_map(|part| match part {
        ContentBlock::ToolCall(tc)
            if tc.id == tool_call_id && cst_kit::runbook::is_runbook_plan_call(tc) =>
        {
            Some(tc.name.as_str())
        }
        _ => None,
    }) else {
        return Err(ServiceError::new(
            ServiceErrorKind::InvalidInput,
            "invalid_request",
            "请求对应的清单调用不存在",
        ));
    };

    for candidate in &branch[index + 1..] {
        let SessionEntry::Message(cand_msg) = candidate else {
            continue;
        };
        match &cand_msg.message {
            AgentMessage::Assistant(_) | AgentMessage::User(_) => break,
            AgentMessage::ToolResult(tr)
                if tr.tool_call_id == tool_call_id && tr.tool_name == call_name =>
            {
                if let Some((id, _)) = extract_runbook_plan_ref(tr) {
                    ensure_runbook_not_deprecated(branch, &id)?;
                }
                return Ok(tr.clone());
            }
            _ => {}
        }
    }

    Err(ServiceError::new(
        ServiceErrorKind::InvalidInput,
        "invalid_request",
        "请求对应的清单尚未完成或已失效",
    ))
}

fn ensure_runbook_not_deprecated(
    branch: &[SessionEntry],
    runbook_id: &str,
) -> Result<(), ServiceError> {
    let deprecated = cst_kit::runbook::collect_branch_deprecated_runbooks(branch);
    if let Some(reason) = deprecated.get(runbook_id) {
        let message = match reason {
            Some(r) if !r.trim().is_empty() => {
                format!("该命令清单已废弃（{r}），不可再运行")
            }
            _ => "该命令清单已废弃，仅支持查看和复制，不可再运行".to_owned(),
        };
        return Err(ServiceError::new(
            ServiceErrorKind::Conflict,
            "runbook_deprecated",
            message,
        ));
    }
    Ok(())
}

/// Resolves an exported `.txt` from the tool result's `file` or searches
/// `artifacts/<日期>/runbook/` using the branch's plan snapshot. Leaves the export unchanged.
pub(crate) async fn resolve_or_find_exported_runbook_file(
    slot: &SessionSlot,
    kit_root: &Path,
    entry_id: &str,
    tool_call_id: &str,
) -> Result<String, ServiceError> {
    let result = slot.session().with_session_manager(|sm| {
        resolve_runbook_card(&sm.get_branch(None), entry_id, tool_call_id)
    })?;
    if let Some(file) = extract_delivered_runbook_file(&result) {
        return Ok(file);
    }
    let store = cst_kit::runbook::RunbookStore::new(kit_root).map_err(|msg| {
        ServiceError::new(ServiceErrorKind::Unavailable, "runbook_unavailable", msg)
    })?;
    let Some(plan) = extract_runbook_plan_snapshot(&result) else {
        return Err(ServiceError::new(
            ServiceErrorKind::InvalidInput,
            "runbook_plan_unavailable",
            "命令方案快照缺失或损坏，请重新生成",
        ));
    };
    let found = store
        .find_exported_file_for_plan(plan, tokio_util::sync::CancellationToken::new())
        .await;
    match found {
        Ok(Some(path)) => Ok(path.to_string_lossy().into_owned()),
        Ok(None) => Err(ServiceError::new(
            ServiceErrorKind::NotFound,
            "runbook_not_exported",
            "请求对应的命令清单尚未导出文本文件",
        )),
        Err(msg) => Err(ServiceError::new(
            ServiceErrorKind::InvalidInput,
            "runbook_open_failed",
            msg,
        )),
    }
}

pub(crate) async fn export_from_slot_and_maybe_open(
    slot: &SessionSlot,
    kit_root: &Path,
    artifacts_root: &Path,
    entry_id: &str,
    tool_call_id: &str,
    open: bool,
    opener: &RunbookOpenerFn,
) -> Result<Value, ServiceError> {
    let store = cst_kit::runbook::RunbookStore::new(kit_root).map_err(|msg| {
        ServiceError::new(ServiceErrorKind::Unavailable, "runbook_unavailable", msg)
    })?;
    let result = slot.session().with_session_manager(|sm| {
        resolve_runbook_card(&sm.get_branch(None), entry_id, tool_call_id)
    })?;
    let cancel = tokio_util::sync::CancellationToken::new();
    let export_error =
        |msg| ServiceError::new(ServiceErrorKind::InvalidInput, "runbook_export_failed", msg);
    let Some(plan) = extract_runbook_plan_snapshot(&result) else {
        return Err(export_error(
            "命令方案快照缺失或损坏，请重新生成".to_owned(),
        ));
    };
    slot.session().with_session_manager(|sm| {
        resolve_runbook_card(&sm.get_branch(None), entry_id, tool_call_id)
    })?;
    let mut exported = store
        .export_plan_today(plan, cancel)
        .await
        .map_err(export_error)?;
    let mut launched = false;
    let mut launch_error: Option<String> = None;
    if open
        && let Some(file) = exported
            .pointer("/runbook/file")
            .and_then(Value::as_str)
            .map(str::to_owned)
    {
        match validate_and_open_runbook(&file, kit_root, artifacts_root, opener).await {
            Ok(_) => launched = true,
            Err(err) => launch_error = Some(err.message),
        }
    }
    if let Some(rb) = exported.get_mut("runbook").and_then(Value::as_object_mut) {
        for key in ["file", "dir"] {
            if let Some(raw) = rb.get(key).and_then(Value::as_str).map(str::to_owned) {
                let clean = crate::discovery::strip_windows_verbatim_prefix(Path::new(&raw));
                rb.insert(key.into(), json!(clean.to_string_lossy()));
            }
        }
    }
    if let Some(obj) = exported.as_object_mut() {
        obj.insert("launched".into(), json!(launched));
        if let Some(msg) = launch_error {
            obj.insert("launchError".into(), json!(msg));
        }
    }
    Ok(exported)
}

fn strip_trusted_base(target: &Path, base: &Path) -> Option<PathBuf> {
    if let Ok(rel) = target.strip_prefix(base) {
        return Some(rel.to_path_buf());
    }
    #[cfg(windows)]
    {
        let target_norm = strip_windows_verbatim_prefix(target);
        let base_norm = strip_windows_verbatim_prefix(base);
        let t_str = target_norm.to_string_lossy();
        let b_str = base_norm.to_string_lossy();
        let b_trimmed = b_str.trim_end_matches(['\\', '/']);
        if t_str.len() > b_trimmed.len()
            && t_str
                .get(..b_trimmed.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b_trimmed))
        {
            let rest = &t_str[b_trimmed.len()..];
            if let Some(rel) = rest.strip_prefix('\\').or_else(|| rest.strip_prefix('/')) {
                return Some(PathBuf::from(rel));
            }
        }
    }
    None
}

pub(crate) async fn validate_and_open_runbook(
    file: &str,
    kit_root: &Path,
    artifacts_root: &Path,
    opener: &RunbookOpenerFn,
) -> Result<Value, ServiceError> {
    let raw_target = strip_windows_verbatim_prefix(Path::new(file));
    if !raw_target.is_absolute() {
        return Err(ServiceError::new(
            ServiceErrorKind::InvalidInput,
            "runbook_invalid_file",
            "文件不属于已交付的文本清单",
        ));
    }

    let mut matched_storage: Option<(cst_os::fs_safe::Storage, PathBuf)> = None;
    for candidate_base in [artifacts_root.to_path_buf(), kit_root.join("outbox")] {
        let Ok(storage) = cst_os::fs_safe::Storage::new(&candidate_base) else {
            continue;
        };
        let clean_base = strip_windows_verbatim_prefix(&storage.root);
        if let Some(rel) = strip_trusted_base(&raw_target, &clean_base) {
            matched_storage = Some((storage, rel));
            break;
        }
    }

    let Some((storage, rel)) = matched_storage else {
        return Err(ServiceError::new(
            ServiceErrorKind::InvalidInput,
            "runbook_invalid_file",
            "文件不属于已交付的文本清单",
        ));
    };

    if rel.as_os_str().is_empty()
        || !rel
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
        || !rel
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("txt"))
    {
        return Err(ServiceError::new(
            ServiceErrorKind::InvalidInput,
            "runbook_invalid_file",
            "文件不属于已交付的文本清单",
        ));
    }

    let rel_parent = rel.parent().unwrap_or_else(|| Path::new(""));
    let _dir_lease = storage.pin_directory(rel_parent, false).map_err(|msg| {
        if msg.contains("系统错误 2") || msg.contains("系统错误 3") {
            ServiceError::new(
                ServiceErrorKind::NotFound,
                "runbook_missing",
                "清单文件已不存在，请使用卡片中的命令或重新生成清单。",
            )
        } else if msg.contains("系统错误 5") {
            ServiceError::new(
                ServiceErrorKind::AccessDenied,
                "runbook_access_denied",
                "没有权限访问清单，请检查文件权限。",
            )
        } else {
            ServiceError::new(
                ServiceErrorKind::InvalidInput,
                "runbook_invalid_file",
                "文件不属于已交付的文本清单",
            )
        }
    })?;

    let verified_path = storage.root.join(&rel);
    match fs::symlink_metadata(&verified_path) {
        Ok(meta) => {
            if cst_os::fs_safe::is_reparse_or_symlink(&meta) || !meta.is_file() {
                return Err(ServiceError::new(
                    ServiceErrorKind::InvalidInput,
                    "runbook_invalid_file",
                    "交付路径包含链接、重解析点或未指向文本文件",
                ));
            }
        }
        Err(err) => {
            return Err(match err.kind() {
                io::ErrorKind::NotFound => ServiceError::new(
                    ServiceErrorKind::NotFound,
                    "runbook_missing",
                    "清单文件已不存在，请使用卡片中的命令或重新生成清单。",
                ),
                io::ErrorKind::PermissionDenied => ServiceError::new(
                    ServiceErrorKind::AccessDenied,
                    "runbook_access_denied",
                    "没有权限访问清单，请检查文件权限。",
                ),
                _ => ServiceError::new(
                    ServiceErrorKind::Internal,
                    "runbook_unavailable",
                    "无法读取清单，请检查所在介质。",
                ),
            });
        }
    }

    let opened = storage.open_read(&verified_path).map_err(|msg| {
        if msg.contains("系统错误 5") {
            ServiceError::new(
                ServiceErrorKind::AccessDenied,
                "runbook_access_denied",
                "没有权限访问清单，请检查文件权限。",
            )
        } else if msg.contains("硬链接") || msg.contains("链接") || msg.contains("重解析点")
        {
            ServiceError::new(
                ServiceErrorKind::InvalidInput,
                "runbook_invalid_file",
                "文件不属于已交付的文本清单",
            )
        } else {
            ServiceError::new(
                ServiceErrorKind::Internal,
                "runbook_unavailable",
                "无法读取清单，请检查所在介质。",
            )
        }
    })?;
    let Some(opened_file) = opened else {
        return Err(ServiceError::new(
            ServiceErrorKind::NotFound,
            "runbook_missing",
            "清单文件已不存在，请使用卡片中的命令或重新生成清单。",
        ));
    };
    drop(opened_file);

    let launch_path = strip_windows_verbatim_prefix(&verified_path);
    opener(launch_path).await.map_err(|_| {
        ServiceError::new(
            ServiceErrorKind::Unavailable,
            "runbook_launch_failed",
            "无法启动记事本，可使用详情中的路径手动打开。",
        )
    })?;

    Ok(json!({ "launched": true }))
}
