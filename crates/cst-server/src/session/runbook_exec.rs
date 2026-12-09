use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use chrono::{SecondsFormat, Utc};
use cst_kit::runbook::exec::{
    RUNBOOK_EXEC_CUSTOM_TYPE, RunbookExecutionDetails, collect_branch_runbook_plans,
    format_context_message, load_execution_ledger_with_pending_ids, record_execution_ledger,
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
const LEDGER_UNSAVED_NOTE: &str = "本机执行记录暂未写入磁盘，重启后可能无法自动同步";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PlanStepKey {
    runbook_id: String,
    version: u64,
    step_index: usize,
}

/// Session-pool coordinator preventing duplicate concurrent runs of the exact same
/// `(runbookId, version, stepIndex)` across cards and sessions while allowing distinct
/// steps to execute concurrently.
#[derive(Clone, Default)]
pub struct PlanStepCoordinator {
    in_flight: Arc<Mutex<HashSet<PlanStepKey>>>,
}

struct ActiveRun {
    plan_step_key: PlanStepKey,
    cancel: CancellationToken,
    started_instant: Instant,
    snapshot: RunbookExecutionDetails,
}

#[derive(Default)]
struct RegistryState {
    paused: bool,
    active: HashMap<String, ActiveRun>,
    blocked_receipts: usize,
    /// Terminal executions kept until observed in persisted `branch_entries` (bridges the gap
    /// between command completion and `pending_custom_messages` flush during LLM streaming).
    recent_completed: Vec<(String, RunbookExecutionDetails)>,
}

/// Manages concurrent per-session interactive Runbook command executions.
/// Different steps may run concurrently in independent Job Objects; duplicate concurrent runs
/// for the exact same `(runbookId, version, stepIndex)` across cards or sessions are rejected.
#[derive(Clone, Default)]
pub struct RunbookExecRegistry {
    inner: Arc<Mutex<RegistryState>>,
    coordinator: PlanStepCoordinator,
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
            self.registry
                .coordinator
                .in_flight
                .lock()
                .expect("runbook_step_coordinator lock")
                .remove(&run.plan_step_key);
        }
    }
}

pub(crate) struct BlockedReceiptLease(RunbookExecRegistry);

impl Drop for BlockedReceiptLease {
    fn drop(&mut self) {
        self.0
            .inner
            .lock()
            .expect("runbook_execs lock")
            .blocked_receipts -= 1;
    }
}

fn ensure_open(state: &RegistryState) -> Result<(), ServiceError> {
    if state.paused {
        return Err(ServiceError::new(
            ServiceErrorKind::Conflict,
            "runbook_exec_unavailable",
            "会话正在关闭，暂时不能执行命令",
        ));
    }
    Ok(())
}

impl RunbookExecRegistry {
    pub fn with_coordinator(coordinator: PlanStepCoordinator) -> Self {
        Self {
            inner: Arc::new(Mutex::new(RegistryState::default())),
            coordinator,
        }
    }

    pub fn try_register(
        &self,
        entry_id: String,
        tool_call_id: String,
        step_index: usize,
        runbook_id: String,
        version: u64,
        command: String,
    ) -> Result<(RunbookExecutionDetails, RunLease), ServiceError> {
        let plan_key = PlanStepKey {
            runbook_id: runbook_id.clone(),
            version,
            step_index,
        };
        let mut guard = self.inner.lock().expect("runbook_execs lock");
        ensure_open(&guard)?;
        // Both registration and lease drop take the registry before the pool coordinator.
        {
            let mut coord = self
                .coordinator
                .in_flight
                .lock()
                .expect("runbook_step_coordinator lock");
            if !coord.insert(plan_key.clone()) {
                return Err(ServiceError::new(
                    ServiceErrorKind::Conflict,
                    "runbook_step_running",
                    "该步骤正在运行中，请等待完成或先中止后再重试",
                ));
            }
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
        guard.active.insert(
            run_id.clone(),
            ActiveRun {
                plan_step_key: plan_key,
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

    pub(crate) fn track_blocked_receipt(&self) -> Result<BlockedReceiptLease, ServiceError> {
        let mut guard = self.inner.lock().expect("runbook_execs lock");
        ensure_open(&guard)?;
        guard.blocked_receipts += 1;
        Ok(BlockedReceiptLease(self.clone()))
    }

    pub(crate) fn has_unsettled_receipts(&self) -> bool {
        let guard = self.inner.lock().expect("runbook_execs lock");
        !guard.active.is_empty() || guard.blocked_receipts != 0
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
    let mut run_indices = HashMap::new();
    let branch_entry_ids: HashSet<&str> = branch_entries.iter().map(SessionEntry::id).collect();
    let branch_plans = collect_branch_runbook_plans(branch_entries);

    let mut push_branch_record = |details: RunbookExecutionDetails| {
        let matches_branch = branch_plans.contains(&(details.runbook_id.clone(), details.version));
        if matches_branch && !run_indices.contains_key(&details.run_id) {
            run_indices.insert(details.run_id.clone(), out.len());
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

    let persisted_on_branch = run_indices.keys().cloned().collect();
    for completed in registry.recent_completed_for_branch(&branch_entry_ids, &persisted_on_branch) {
        if !run_indices.contains_key(&completed.run_id) {
            run_indices.insert(completed.run_id.clone(), out.len());
            out.push(completed);
        }
    }

    // Merge machine-level plan ledger entries for all Runbook plans visible on this branch.
    // Preserves `entry_id`/`tool_call_id` when the originating card is on this branch (keeping
    // cross-card isolation), and falls back to `(runbookId, version)` on remapped forks.
    for (runbook_id, version) in &branch_plans {
        let (records, pending_ids) =
            load_execution_ledger_with_pending_ids(kit_root, runbook_id, *version);
        for mut rec in records {
            if let Some(&index) = run_indices.get(&rec.run_id) {
                if !pending_ids.contains(&rec.run_id) {
                    // A durable receipt carries the original note without the temporary warning.
                    out[index].status_note = rec.status_note;
                }
                continue;
            }
            run_indices.insert(rec.run_id.clone(), out.len());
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

    for active in registry.active_snapshots() {
        let on_branch = active
            .entry_id
            .as_deref()
            .is_none_or(|eid| branch_entry_ids.contains(eid));
        if on_branch && !run_indices.contains_key(&active.run_id) {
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
) -> RunbookExecutionDetails {
    // Always record terminal executions in the plan-scoped machine ledger first so branch rewinds,
    // mid-run branch switches, forks, or reloads without sending a message never lose real OS state.
    let mut published = details.clone();
    if let Err(error) = record_execution_ledger(slot.kit_root(), details).await {
        cst_collect::emit_collected!(
            collection_hub,
            cst_collect::EventDomain::Session,
            cst_collect::SeverityLevel::Error,
            "runbook.ledger_write_failed",
            format!("命令清单本机执行台账写入失败：{error}") => |d| d.with_session_id(Some(slot.id.clone()))
        );
        match &mut published.status_note {
            Some(existing) if !existing.trim().is_empty() => {
                existing.push('；');
                existing.push_str(LEDGER_UNSAVED_NOTE);
            }
            slot_note => *slot_note = Some(LEDGER_UNSAVED_NOTE.to_owned()),
        }
    }

    // Guard against `/tree` branch switches while the command was running:
    // only append into session context if the card's `entryId` is still on the current branch.
    let still_on_branch = published.tool_call_id.as_deref().is_some_and(|call_id| {
        crate::runbook::resolve_runbook_plan_from_slot(slot, entry_id, call_id)
            .is_ok_and(|(id, version)| id == published.runbook_id && version == published.version)
    });
    if still_on_branch {
        slot.runbook_execs
            .stash_completed(entry_id.to_owned(), published.clone());
        let draft = BeforeAgentStartCustomMessageDraft {
            custom_type: RUNBOOK_EXEC_CUSTOM_TYPE.to_owned(),
            content: CustomMessageContent::Text(format_context_message(details)),
            display: false,
            details: serde_json::to_value(&published).ok(),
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
            "execution": published,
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
    published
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

    #[tokio::test]
    async fn snapshot_keeps_warning_while_queued_and_restores_original_note_after_flush() {
        let root = std::env::temp_dir().join(format!("cst-rb-snapshot-{}", Uuid::new_v4()));
        let plans = root.join("data/plans");
        std::fs::create_dir_all(&plans).unwrap();
        let runbook_id = Uuid::new_v4().to_string();
        let registry = RunbookExecRegistry::default();
        let (mut details, lease) = registry
            .try_register(
                "card".into(),
                "call".into(),
                0,
                runbook_id.clone(),
                1,
                "Write-Output ok".into(),
            )
            .unwrap();
        details.status = "succeeded".into();
        details.status_note = Some("原执行说明".into());
        drop(lease);
        let mut published = details.clone();
        published.status_note = Some(format!("原执行说明；{LEDGER_UNSAVED_NOTE}"));
        registry.stash_completed("card".into(), published.clone());

        let model = pi_ai::builtin_providers()
            .into_iter()
            .find(|p| p.id() == "openai")
            .unwrap()
            .get_models()
            .pop()
            .unwrap();
        let mut assistant = pi_ai::AssistantMessage::new_pending(&model);
        assistant.content = vec![ContentBlock::ToolCall(pi_ai::ToolCall {
            id: "call".into(),
            name: "runbook".into(),
            arguments: Default::default(),
            thought_signature: None,
            namespace: None,
            arguments_error: None,
        })];
        let branch = [
            SessionEntry::Message(pi_session::SessionMessageEntry {
                id: "card".into(),
                parent_id: None,
                timestamp: details.started_at.clone(),
                message: AgentMessage::Assistant(assistant),
            }),
            SessionEntry::Message(pi_session::SessionMessageEntry {
                id: "result".into(),
                parent_id: Some("card".into()),
                timestamp: details.started_at.clone(),
                message: AgentMessage::ToolResult(ToolResultMessage {
                    tool_call_id: "call".into(),
                    tool_name: "runbook".into(),
                    content: vec![],
                    details: Some(json!({"runbook": {"runbookId": runbook_id, "version": 1}})),
                    is_error: false,
                    timestamp: 0,
                    duration_ms: None,
                    nested_calls: None,
                    usage: None,
                }),
            }),
        ];
        let lock = cst_os::locks::RunbookDirectoryLock::acquire(&plans).unwrap();
        assert!(record_execution_ledger(&root, &details).await.is_err());
        let snapshot = build_runbook_executions_snapshot(&root, &branch, &registry);
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].status_note, published.status_note);
        drop(lock);
        cst_kit::runbook::exec::flush_pending_execution_ledger(&root).await;
        let snapshot = build_runbook_executions_snapshot(&root, &branch, &registry);
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].status_note, details.status_note);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shutdown_waits_for_blocked_receipt_and_disallows_new_ones() {
        let registry = RunbookExecRegistry::default();
        let receipt = registry.track_blocked_receipt().unwrap();
        assert!(!registry.has_active());
        registry.pause_and_cancel_all();
        assert!(registry.has_unsettled_receipts());
        assert!(registry.track_blocked_receipt().is_err());
        drop(receipt);
        assert!(!registry.has_unsettled_receipts());
        registry.resume();
        assert!(registry.track_blocked_receipt().is_ok());
    }

    #[test]
    fn shared_plan_step_coordinator_serializes_same_step_across_cards_and_allows_distinct_steps() {
        let coordinator = PlanStepCoordinator::default();
        let reg_a = RunbookExecRegistry::with_coordinator(coordinator.clone());
        let reg_b = RunbookExecRegistry::with_coordinator(coordinator);

        let (_, lease_step0_a) = reg_a
            .try_register(
                "entry-a".into(),
                "call-a".into(),
                0,
                "rb-shared".into(),
                1,
                "Write-Output step0".into(),
            )
            .unwrap();

        // Same (runbook_id, version, step_index) on a different card/session must conflict.
        let dup_other_card = reg_a.try_register(
            "entry-a2".into(),
            "call-a2".into(),
            0,
            "rb-shared".into(),
            1,
            "Write-Output step0".into(),
        );
        assert!(dup_other_card.is_err());

        let dup_other_session = reg_b.try_register(
            "entry-b".into(),
            "call-b".into(),
            0,
            "rb-shared".into(),
            1,
            "Write-Output step0".into(),
        );
        assert!(dup_other_session.is_err());

        // Different step_index or different plan version remains freely concurrent.
        let (_, lease_step1_b) = reg_b
            .try_register(
                "entry-b".into(),
                "call-b".into(),
                1,
                "rb-shared".into(),
                1,
                "Write-Output step1".into(),
            )
            .unwrap();
        let (_, lease_v2_b) = reg_b
            .try_register(
                "entry-b".into(),
                "call-b".into(),
                0,
                "rb-shared".into(),
                2,
                "Write-Output v2".into(),
            )
            .unwrap();

        drop(lease_step0_a);
        // Once released, another session can immediately run step 0.
        let (_, lease_step0_b) = reg_b
            .try_register(
                "entry-b".into(),
                "call-b".into(),
                0,
                "rb-shared".into(),
                1,
                "Write-Output step0".into(),
            )
            .unwrap();
        drop(lease_step0_b);
        drop(lease_step1_b);
        drop(lease_v2_b);
    }
}
