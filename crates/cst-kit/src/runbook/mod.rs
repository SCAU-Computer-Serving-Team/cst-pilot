pub mod exec;
pub mod guard;
pub mod model;
mod plan_store;
pub(crate) mod storage;

use crate::diagnostics::result::diagnostic_result;
use model::RunbookToolInput;
use pi_agent::AgentMessage;
use pi_session::{SessionEntry, ToolDefinition};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use storage::{Storage, cancelled};
use tokio_util::sync::CancellationToken;

pub use storage::DirectoryLock;

#[derive(Clone)]
pub struct RunbookStore {
    layout: cst_os::KitLayout,
    storage: Storage,
    root_state: Arc<crate::kit::KitRootState>,
}

impl RunbookStore {
    pub fn new(root: impl AsRef<Path>) -> Result<Self, String> {
        let layout = cst_os::KitLayout::new(root.as_ref())?;
        let root_state = crate::kit::root_state_for(layout.root())?;
        Ok(Self {
            storage: Storage::new(layout.root())?,
            layout,
            root_state,
        })
    }

    async fn locked_exports<T, F>(&self, cancel: CancellationToken, task: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(&Storage, &Path, &CancellationToken) -> Result<T, String> + Send + 'static,
    {
        let activity = self.root_state.gate.enter()?;
        let writers = self.root_state.runbook_writes.clone();
        let child = cancel.child_token();
        let _cancel_on_drop = child.clone().drop_guard();
        let permit = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err("命令导出已取消。".into()),
            permit = writers.lock_owned() => permit,
        };
        let layout = self.layout.clone();
        let root_storage = self.storage.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let _activity = activity;
            cancelled(&child)?;
            let legacy_plans_dir = layout.plans_dir();
            task(&root_storage, &legacy_plans_dir, &child)
        })
        .await
        .map_err(|_| "命令导出工作线程异常退出。".to_string())?
    }
}

pub fn is_runbook_tool(name: &str) -> bool {
    matches!(name, "runbook" | "command_plan" | "runbook_deliver")
}

pub fn is_runbook_delivery_tool(name: &str) -> bool {
    matches!(name, "runbook" | "runbook_deliver")
}

pub fn extract_runbook_object(message: &pi_ai::ToolResultMessage) -> Option<serde_json::Value> {
    if message.is_error {
        return None;
    }
    let details_val = message.details.clone().or_else(|| {
        let joined: String = message
            .content
            .iter()
            .filter_map(|part| match part {
                pi_ai::UserContentBlock::Text(t) => Some(t.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        serde_json::from_str::<serde_json::Value>(&joined).ok()
    })?;
    details_val.get("runbook").cloned()
}

/// Extracts the delivered/exported runbook text file path from a `runbook` or legacy `runbook_deliver` tool result.
pub fn extract_delivered_runbook_file(message: &pi_ai::ToolResultMessage) -> Option<String> {
    extract_runbook_object(message)?
        .get("file")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
}

/// Extracts `(runbookId, version)` from a saved `runbook` or legacy `command_plan` tool result.
pub fn extract_runbook_plan_ref(message: &pi_ai::ToolResultMessage) -> Option<(String, u64)> {
    let rb = extract_runbook_object(message)?;
    if matches!(
        rb.get("action").and_then(serde_json::Value::as_str),
        Some("deprecated" | "listed")
    ) {
        return None;
    }
    let id = rb.get("runbookId")?.as_str()?.to_owned();
    let version = rb
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(1);
    Some((id, version))
}

/// Extracts `(runbookId, reason)` when a paired `runbook(action="deprecate")` result succeeded.
pub fn extract_runbook_deprecated_action(
    message: &pi_ai::ToolResultMessage,
) -> Option<(String, Option<String>)> {
    let rb = extract_runbook_object(message)?;
    if rb.get("action").and_then(serde_json::Value::as_str) != Some("deprecated") {
        return None;
    }
    let id = rb.get("runbookId")?.as_str()?.to_owned();
    let reason = rb
        .get("reason")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some((id, reason))
}

/// Parses an embedded `Plan` snapshot directly from a `runbook` tool result's `details.runbook`.
pub fn extract_runbook_plan_snapshot(message: &pi_ai::ToolResultMessage) -> Option<model::Plan> {
    let mut rb = extract_runbook_object(message)?;
    if matches!(
        rb.get("action").and_then(serde_json::Value::as_str),
        Some("deprecated" | "listed")
    ) {
        return None;
    }
    let obj = rb.as_object_mut()?;
    obj.get("runbookId")?.as_str()?;
    obj.get("commands")?.as_array()?;
    let mut plan: model::Plan =
        serde_json::from_value(serde_json::Value::Object(obj.clone())).ok()?;
    if plan.level_label.is_empty() {
        plan.level_label = plan.level.label().into();
    }
    if plan.version == 0 {
        plan.version = 1;
    }
    if plan.commands.is_empty() {
        return None;
    }
    Some(plan)
}

/// Scans a session branch in chronological order and collects deprecated `runbookId -> reason`.
pub fn collect_branch_deprecated_runbooks(
    entries: &[SessionEntry],
) -> BTreeMap<String, Option<String>> {
    let mut deprecated = BTreeMap::new();
    let mut calls = HashSet::new();
    for entry in entries {
        let SessionEntry::Message(msg) = entry else {
            continue;
        };
        match &msg.message {
            AgentMessage::Assistant(assistant) => {
                calls.clear();
                calls.extend(
                    assistant
                        .tool_calls()
                        .into_iter()
                        .filter(|call| is_runbook_tool(&call.name))
                        .map(|call| (call.id.as_str(), call.name.as_str())),
                );
            }
            AgentMessage::User(_) => calls.clear(),
            AgentMessage::ToolResult(result) => {
                let paired =
                    calls.remove(&(result.tool_call_id.as_str(), result.tool_name.as_str()));
                if paired && let Some((id, reason)) = extract_runbook_deprecated_action(result) {
                    deprecated.insert(id, reason);
                }
            }
            _ => {}
        }
    }
    deprecated
}

/// Finds the latest embedded `Plan` snapshot for `runbook_id` on the session branch.
pub fn find_branch_runbook_plan(entries: &[SessionEntry], runbook_id: &str) -> Option<model::Plan> {
    let mut found = None;
    let mut calls = HashSet::new();
    for entry in entries {
        let SessionEntry::Message(msg) = entry else {
            continue;
        };
        match &msg.message {
            AgentMessage::Assistant(assistant) => {
                calls.clear();
                calls.extend(
                    assistant
                        .tool_calls()
                        .into_iter()
                        .filter(|call| is_runbook_tool(&call.name))
                        .map(|call| (call.id.as_str(), call.name.as_str())),
                );
            }
            AgentMessage::User(_) => calls.clear(),
            AgentMessage::ToolResult(result) => {
                let paired =
                    calls.remove(&(result.tool_call_id.as_str(), result.tool_name.as_str()));
                if paired
                    && let Some(plan) = extract_runbook_plan_snapshot(result)
                    && plan.runbook_id == runbook_id
                {
                    found = Some(plan);
                }
            }
            _ => {}
        }
    }
    found
}

pub fn definitions(root: &Path) -> Result<Vec<ToolDefinition>, String> {
    let store = RunbookStore::new(root)?;
    let mut runbook = ToolDefinition::from_typed(
        "runbook",
        "Runbook",
        "唯一命令清单工具，默认仅随会话树保存且不写入 data/plans/。action=\"plan\"（默认）总是新建一份清单并签发新 runbookId（传 export=true 可同步导出 .txt）；action=\"deprecate\" 按 runbookId 标记既有清单为已废弃（可选 reason 短句显示于卡片底栏，前端置灰并禁用全部运行按钮）；action=\"list\" 列举当前会话分支中有效的命令清单与执行统计；action=\"export\" 按 runbookId 导出 UTF-8 BOM + CRLF 纯文本至 artifacts/<日期>/runbook/。命令须严格兼容 Windows PowerShell 5.1（禁 &&/||/??/三元等 7+ 语法与动态求值，仅 cmd 专属内置命令用 cmd）。本工具只写方案不执行命令，只读诊断须继续调用原生诊断工具。",
        move |_, input: RunbookToolInput, cancel, _, ctx| {
            let store = store.clone();
            let branch = if ctx.check_active().is_ok() {
                ctx.session_branch()
            } else {
                Vec::new()
            };
            async move {
                diagnostic_result(
                    store
                        .execute_in_branch(input, &branch, cancel.unwrap_or_default())
                        .await?,
                )
            }
        },
    );
    runbook.prompt_snippet = Some(
        "管理手动修复命令清单（默认不写盘，随会话保存）：action=\"plan\"（默认，总是新建清单；export=true 同步导出）、\"deprecate\"（废弃旧清单）、\"list\"（列举有效清单）与 \"export\"（按 runbookId 导出）。"
            .into(),
    );
    runbook.prompt_guidelines = Some(vec![
        "生成新命令清单前先按 <available_skills> 中 runbook 的 <location> 绝对路径调用 read 阅读技能规范；命令优先采用 Windows PowerShell 5.1 语法并设 shell=\"powershell\"（禁 &&/||/??/三元等 7+ 语法与动态求值，仅 cmd 专属内置命令用 cmd）；合并同风险档命令，不写入诊断采集或破坏系统的操作，工具绝不自动执行命令。".into(),
        "每次调整或补充命令都直接通过 action=\"plan\" 新建一份独立清单；若已有清单已运行完成或不再适用，先调用 action=\"deprecate\"（传 runbookId 与可选短句 reason）将其置灰废弃；需要查看本分支已有清单状态时用 action=\"list\"；仅在明确需要纯文本文件时设 export=true 或调用 action=\"export\"（传 runbookId）。".into(),
    ]);
    Ok(vec![runbook])
}
