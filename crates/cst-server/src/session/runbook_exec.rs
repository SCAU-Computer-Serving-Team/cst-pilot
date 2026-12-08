use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use chrono::{SecondsFormat, Utc};
use cst_kit::runbook::exec::{
    RUNBOOK_EXEC_CUSTOM_TYPE, RunbookExecutionDetails, collect_branch_runbook_plans,
    format_context_message, load_execution_ledger, record_execution_ledger,
};
use cst_kit::runbook::model::Plan;
use pi_agent::AgentMessage;
use pi_ai::{ContentBlock, ToolResultMessage};
use pi_session::{
    BeforeAgentStartCustomMessageDraft, CustomMessageContent, SendMessageOptions, SessionEntry,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::error::{ServiceError, ServiceErrorKind};
use crate::session::slot::SessionSlot;

const MAX_RECENT_COMPLETED: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct StepKey {
    entry_id: String,
    tool_call_id: String,
    step_index: usize,
}

struct ActiveRun {
    step_key: StepKey,
    cancel: CancellationToken,
    started_instant: Instant,
    snapshot: RunbookExecutionDetails,
}

#[derive(Default)]
struct RegistryState {
    paused: bool,
    active: HashMap<String, ActiveRun>,
    in_flight_steps: HashSet<StepKey>,
    /// Terminal executions kept until observed in persisted `branch_entries` (bridges the gap
    /// between command completion and `pending_custom_messages` flush during LLM streaming).
    recent_completed: Vec<(String, RunbookExecutionDetails)>,
}

/// Manages concurrent per-session interactive Runbook command executions.
/// Different steps may run concurrently in independent Job Objects; duplicate concurrent runs
/// for the exact same `(entryId, toolCallId, stepIndex)` are rejected.
#[derive(Clone, Default)]
pub struct RunbookExecRegistry {
    inner: Arc<Mutex<RegistryState>>,
}

pub struct RunLease {
    registry: RunbookExecRegistry,
    run_id: String,
    cancel: CancellationToken,
}

impl RunLease {
    pub fn cancellation_token(&self) -> CancellationToken {
        self.cancel.clone()
    }
}

impl Drop for RunLease {
    fn drop(&mut self) {
        self.cancel.cancel();
        let mut state = self.registry.inner.lock().expect("runbook_execs lock");
        if let Some(run) = state.active.remove(&self.run_id) {
            state.in_flight_steps.remove(&run.step_key);
        }
    }
}

impl RunbookExecRegistry {
    pub fn try_register(
        &self,
        entry_id: String,
        tool_call_id: String,
        step_index: usize,
        runbook_id: String,
        version: u64,
        command: String,
    ) -> Result<(RunbookExecutionDetails, RunLease), ServiceError> {
        let key = StepKey {
            entry_id: entry_id.clone(),
            tool_call_id: tool_call_id.clone(),
            step_index,
        };
        let mut guard = self.inner.lock().expect("runbook_execs lock");
        if guard.paused {
            return Err(ServiceError::new(
                ServiceErrorKind::Conflict,
                "runbook_exec_unavailable",
                "会话正在关闭，暂时不能执行命令",
            ));
        }
        if guard.in_flight_steps.contains(&key) {
            return Err(ServiceError::new(
                ServiceErrorKind::Conflict,
                "runbook_step_running",
                "该步骤正在运行中，请等待完成或先中止后再重试",
            ));
        }

        let run_id = Uuid::new_v4().to_string();
        let started_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let snapshot = RunbookExecutionDetails {
            run_id: run_id.clone(),
            runbook_id,
            version,
            step_index,
            entry_id: Some(entry_id),
            tool_call_id: Some(tool_call_id),
            shell: "powershell".to_owned(),
            command,
            status: "running".to_owned(),
            exit_code: None,
            duration_ms: 0,
            started_at: started_at.clone(),
            finished_at: String::new(),
            output: String::new(),
            truncated: false,
            truncated_bytes: None,
            truncated_lines: None,
            raw_overflow_bytes: None,
            full_output_path: None,
            error_summary: None,
            status_note: None,
        };
        let cancel = CancellationToken::new();
        guard.in_flight_steps.insert(key.clone());
        guard.active.insert(
            run_id.clone(),
            ActiveRun {
                step_key: key,
                cancel: cancel.clone(),
                started_instant: Instant::now(),
                snapshot: snapshot.clone(),
            },
        );
        Ok((
            snapshot,
            RunLease {
                registry: self.clone(),
                run_id,
                cancel,
            },
        ))
    }

    pub fn update_preview(&self, run_id: &str, output: &str) {
        let mut guard = self.inner.lock().expect("runbook_execs lock");
        if let Some(run) = guard.active.get_mut(run_id) {
            run.snapshot.output = output.to_owned();
            run.snapshot.duration_ms = run
                .started_instant
                .elapsed()
                .as_millis()
                .min(u64::MAX as u128) as u64;
        }
    }

    /// Stashes terminal details until flushed to JSONL. The lease pins the slot through publication.
    pub fn stash_completed(&self, entry_id: String, details: RunbookExecutionDetails) {
        let mut guard = self.inner.lock().expect("runbook_execs lock");
        Self::push_recent_locked(&mut guard, entry_id, details);
    }

    fn push_recent_locked(
        guard: &mut RegistryState,
        entry_id: String,
        details: RunbookExecutionDetails,
    ) {
        guard
            .recent_completed
            .retain(|(_, d)| d.run_id != details.run_id);
        guard.recent_completed.push((entry_id, details));
        if guard.recent_completed.len() > MAX_RECENT_COMPLETED {
            let overflow = guard.recent_completed.len() - MAX_RECENT_COMPLETED;
            guard.recent_completed.drain(..overflow);
        }
    }

    fn recent_completed_for_branch(
        &self,
        branch_entry_ids: &HashSet<&str>,
        already_persisted: &HashSet<String>,
    ) -> Vec<RunbookExecutionDetails> {
        let mut guard = self.inner.lock().expect("runbook_execs lock");
        guard
            .recent_completed
            .retain(|(_, d)| !already_persisted.contains(&d.run_id));
        guard
            .recent_completed
            .iter()
            .filter(|(eid, d)| {
                branch_entry_ids.contains(eid.as_str()) && !already_persisted.contains(&d.run_id)
            })
            .map(|(_, d)| d.clone())
            .collect()
    }

    pub fn cancel_run(&self, run_id: &str) -> bool {
        let guard = self.inner.lock().expect("runbook_execs lock");
        if let Some(run) = guard.active.get(run_id) {
            run.cancel.cancel();
            true
        } else {
            false
        }
    }

    pub fn pause_and_cancel_all(&self) {
        let mut guard = self.inner.lock().expect("runbook_execs lock");
        guard.paused = true;
        for run in guard.active.values() {
            run.cancel.cancel();
        }
    }

    pub fn resume(&self) {
        self.inner.lock().expect("runbook_execs lock").paused = false;
    }

    pub fn active_count(&self) -> usize {
        self.inner.lock().expect("runbook_execs lock").active.len()
    }

    pub fn has_active(&self) -> bool {
        self.active_count() > 0
    }

    pub fn active_snapshots(&self) -> Vec<RunbookExecutionDetails> {
        let guard = self.inner.lock().expect("runbook_execs lock");
        let mut list: Vec<RunbookExecutionDetails> = guard
            .active
            .values()
            .map(|run| {
                let mut snap = run.snapshot.clone();
                snap.duration_ms = run
                    .started_instant
                    .elapsed()
                    .as_millis()
                    .min(u64::MAX as u128) as u64;
                snap
            })
            .collect();
        list.sort_by(|a, b| a.started_at.cmp(&b.started_at));
        list
    }
}

/// Aggregates persisted `cst-runbook-exec` custom message entries from the entire branch
/// (preserving pre-compaction cards), merged with the plan-scoped machine execution ledger
/// (so branch rewinds, forks, and mid-run branch switches never hide already-executed steps),
/// unflushed recent completions on this branch, and currently running executions.
pub fn build_runbook_executions_snapshot(
    kit_root: &Path,
    branch_entries: &[SessionEntry],
    registry: &RunbookExecRegistry,
) -> Vec<RunbookExecutionDetails> {
    let mut out = Vec::new();
    let mut seen_run_ids = HashSet::new();
    let branch_entry_ids: HashSet<&str> = branch_entries.iter().map(SessionEntry::id).collect();
    let branch_plans = collect_branch_runbook_plans(branch_entries);

    let mut push_branch_record = |details: RunbookExecutionDetails| {
        let matches_branch = branch_plans.contains(&(details.runbook_id.clone(), details.version));
        if matches_branch && seen_run_ids.insert(details.run_id.clone()) {
            let mut adjusted = details;
            if adjusted
                .entry_id
                .as_deref()
                .is_some_and(|id| !branch_entry_ids.contains(id))
            {
                adjusted.entry_id = None;
                adjusted.tool_call_id = None;
            }
            out.push(adjusted);
        }
    };

    for entry in branch_entries {
        let SessionEntry::CustomMessage(cm) = entry else {
            continue;
        };
        if cm.custom_type != RUNBOOK_EXEC_CUSTOM_TYPE {
            continue;
        }
        let Some(details_val) = cm.details.as_ref() else {
            continue;
        };
        if let Some(records) = details_val
            .get("records")
            .and_then(serde_json::Value::as_array)
        {
            for rec_val in records {
                if let Ok(details) =
                    serde_json::from_value::<RunbookExecutionDetails>(rec_val.clone())
                {
                    push_branch_record(details);
                }
            }
            continue;
        }
        if let Ok(details) = serde_json::from_value::<RunbookExecutionDetails>(details_val.clone())
        {
            push_branch_record(details);
        }
    }

    let persisted_on_branch = seen_run_ids.clone();
    // Merge machine-level plan ledger entries for all Runbook plans visible on this branch.
    // Preserves `entry_id`/`tool_call_id` when the originating card is on this branch (keeping
    // cross-card isolation), and falls back to `(runbookId, version)` on remapped forks.
    for (runbook_id, version) in &branch_plans {
        for mut rec in load_execution_ledger(kit_root, runbook_id, *version) {
            if !seen_run_ids.insert(rec.run_id.clone()) {
                continue;
            }
            if rec
                .entry_id
                .as_deref()
                .is_some_and(|id| !branch_entry_ids.contains(id))
            {
                rec.entry_id = None;
                rec.tool_call_id = None;
            }
            out.push(rec);
        }
    }

    for completed in registry.recent_completed_for_branch(&branch_entry_ids, &persisted_on_branch) {
        if seen_run_ids.insert(completed.run_id.clone()) {
            out.push(completed);
        }
    }

    for active in registry.active_snapshots() {
        let on_branch = active
            .entry_id
            .as_deref()
            .is_none_or(|eid| branch_entry_ids.contains(eid));
        if on_branch && seen_run_ids.insert(active.run_id.clone()) {
            out.push(active);
        }
    }

    out
}

/// Verifies the loaded step still matches the immutable result the user reviewed.
/// The route resolves the plan reference first, then rechecks the loaded file before spawn.
pub fn matches_card_step(
    slot: &SessionSlot,
    entry_id: &str,
    tool_call_id: &str,
    plan: &Plan,
    step_index: usize,
) -> bool {
    let branch = slot
        .session()
        .with_session_manager(|sm| sm.get_branch(None));
    let Some(index) = branch.iter().position(|entry| entry.id() == entry_id) else {
        return false;
    };
    let SessionEntry::Message(entry) = &branch[index] else {
        return false;
    };
    let AgentMessage::Assistant(assistant) = &entry.message else {
        return false;
    };
    let Some(tool_name) = assistant.content.iter().find_map(|part| match part {
        ContentBlock::ToolCall(call)
            if call.id == tool_call_id && cst_kit::runbook::is_runbook_tool(&call.name) =>
        {
            Some(call.name.as_str())
        }
        _ => None,
    }) else {
        return false;
    };
    let matches_result = |result: &ToolResultMessage| {
        if result.is_error {
            return false;
        }
        let Some(card) = result
            .details
            .as_ref()
            .and_then(|details| details.get("runbook"))
        else {
            return false;
        };
        let Some(step) = plan.commands.get(step_index) else {
            return false;
        };
        card["runbookId"].as_str() == Some(plan.runbook_id.as_str())
            && card["version"].as_u64() == Some(plan.version)
            && card["machineFingerprint"].as_str() == plan.machine_fingerprint.as_deref()
            && card["level"] == json!(plan.level)
            && card["commands"]
                .get(step_index)
                .is_some_and(|item| item == &json!(step))
    };
    for entry in &branch[index + 1..] {
        let SessionEntry::Message(entry) = entry else {
            continue;
        };
        match &entry.message {
            AgentMessage::User(_) | AgentMessage::Assistant(_) => break,
            AgentMessage::ToolResult(result)
                if result.tool_call_id == tool_call_id && result.tool_name == tool_name =>
            {
                return matches_result(result);
            }
            _ => {}
        }
    }
    slot.decorators
        .early_tool_result(assistant.timestamp, tool_call_id)
        .is_some_and(|result| result.tool_name == tool_name && matches_result(&result))
}

/// Persists a terminal Runbook execution record silently into session context
/// (`trigger_turn: false`, `display: false`) if the originating card entry is still on the active branch,
/// THEN publishes `runbook_exec_end` on the `"session"` SSE channel, and emits a `cst-collect` audit record.
pub async fn finish_and_record_execution(
    slot: &SessionSlot,
    collection_hub: &Arc<cst_collect::CollectionHub>,
    entry_id: &str,
    details: &RunbookExecutionDetails,
) {
    // Always record terminal executions in the plan-scoped machine ledger first so branch rewinds,
    // mid-run branch switches, forks, or reloads without sending a message never lose real OS state.
    if let Err(error) = record_execution_ledger(slot.kit_root(), details).await {
        cst_collect::emit_collected!(
            collection_hub,
            cst_collect::EventDomain::Session,
            cst_collect::SeverityLevel::Error,
            "runbook.ledger_write_failed",
            format!("命令清单本机执行台账写入失败：{error}") => |d| d.with_session_id(Some(slot.id.clone()))
        );
    }

    // Guard against `/tree` branch switches while the command was running:
    // only append into session context if the card's `entryId` is still on the current branch.
    let still_on_branch = details.tool_call_id.as_deref().is_some_and(|call_id| {
        crate::runbook::resolve_runbook_plan_from_slot(slot, entry_id, call_id)
            .is_ok_and(|(id, version)| id == details.runbook_id && version == details.version)
    });
    if still_on_branch {
        slot.runbook_execs
            .stash_completed(entry_id.to_owned(), details.clone());
        let draft = BeforeAgentStartCustomMessageDraft {
            custom_type: RUNBOOK_EXEC_CUSTOM_TYPE.to_owned(),
            content: CustomMessageContent::Text(format_context_message(details)),
            display: false,
            details: serde_json::to_value(details).ok(),
        };
        if let Err(error) = slot
            .session()
            .send_custom_message(
                draft,
                SendMessageOptions {
                    trigger_turn: false,
                    deliver_as: None,
                },
            )
            .await
        {
            cst_collect::emit_collected!(
                collection_hub,
                cst_collect::EventDomain::Session,
                cst_collect::SeverityLevel::Error,
                "runbook.context_write_failed",
                format!("命令清单上下文写入失败：{error}") => |d| d.with_session_id(Some(slot.id.clone()))
            );
        }
    }

    slot.events.publish(
        "session",
        &json!({
            "type": "runbook_exec_end",
            "execution": details,
        }),
    );

    let severity = match details.status.as_str() {
        "succeeded" => cst_collect::SeverityLevel::Info,
        "blocked" | "cancelled" | "timed_out" => cst_collect::SeverityLevel::Warn,
        _ => cst_collect::SeverityLevel::Error,
    };
    cst_collect::emit_collected!(
        collection_hub,
        cst_collect::EventDomain::Session,
        severity,
        "runbook.step_finished",
        format!(
            "命令清单步骤结束：status={} step={} duration_ms={} exit={:?}",
            details.status,
            details.step_index + 1,
            details.duration_ms,
            details.exit_code
        ) => |d| d.with_session_id(Some(slot.id.clone()))
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_receipts_without_a_branch_card_do_not_enter_the_snapshot() {
        let registry = RunbookExecRegistry::default();
        let (mut details, lease) = registry
            .try_register(
                "selected-entry".into(),
                "call".into(),
                0,
                "unrelated-plan".into(),
                1,
                "Write-Output ok".into(),
            )
            .unwrap();
        drop(lease);
        details.status = "succeeded".into();
        let entries = [SessionEntry::CustomMessage(
            pi_session::CustomMessageEntry {
                id: "selected-entry".into(),
                parent_id: None,
                timestamp: details.started_at.clone(),
                custom_type: RUNBOOK_EXEC_CUSTOM_TYPE.to_owned(),
                content: CustomMessageContent::Text(String::new()),
                display: false,
                details: Some(json!(details)),
            },
        )];
        assert!(build_runbook_executions_snapshot(Path::new("."), &entries, &registry).is_empty());
    }

    #[test]
    fn dropping_a_run_lease_cancels_and_unpins_even_without_a_result() {
        let registry = RunbookExecRegistry::default();
        let start = || {
            registry.try_register(
                "entry".into(),
                "call".into(),
                0,
                "rb".into(),
                1,
                "Write-Output ok".into(),
            )
        };
        let (_, lease) = start().unwrap();
        let cancel = lease.cancellation_token();
        assert_eq!(registry.active_count(), 1);
        assert!(start().is_err());
        drop(lease);
        assert!(cancel.is_cancelled());
        assert_eq!(registry.active_count(), 0);
        assert!(start().is_ok());
        registry.pause_and_cancel_all();
        assert!(start().is_err());
        registry.resume();
        assert!(start().is_ok());
    }
}
