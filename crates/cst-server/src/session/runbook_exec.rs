use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use chrono::{SecondsFormat, Utc};
use cst_kit::runbook::exec::{
    RUNBOOK_EXEC_CUSTOM_TYPE, RunbookExecutionDetails, collect_branch_runbook_plans,
    format_context_message,
};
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
    branch_anchor: String,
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

    pub(crate) fn branch_anchor(&self) -> Option<String> {
        self.registry
            .inner
            .lock()
            .expect("runbook_execs lock")
            .active
            .get(&self.run_id)
            .map(|run| run.branch_anchor.clone())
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

    #[cfg(test)]
    fn try_register(
        &self,
        entry_id: String,
        tool_call_id: String,
        step_index: usize,
        runbook_id: String,
        version: u64,
        command: String,
    ) -> Result<(RunbookExecutionDetails, RunLease), ServiceError> {
        self.try_register_on_branch(
            (entry_id.clone(), &entry_id),
            tool_call_id,
            step_index,
            runbook_id,
            version,
            command,
        )
    }

    pub(crate) fn try_register_on_branch(
        &self,
        (entry_id, branch_anchor): (String, &str),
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
                branch_anchor: branch_anchor.to_owned(),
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

    /// Freeze each visible run's origin at the departing branch tip before tree navigation.
    pub(crate) fn pin_running_to_branch_tip(&self, branch: &[&SessionEntry]) {
        let Some(tip) = branch.last() else { return };
        let ids: HashSet<_> = branch.iter().map(|entry| entry.id()).collect();
        let mut state = self.inner.lock().expect("runbook_execs lock");
        for run in state.active.values_mut() {
            if ids.contains(run.branch_anchor.as_str()) {
                tip.id().clone_into(&mut run.branch_anchor);
            }
        }
    }

    pub fn active_count(&self) -> usize {
        self.inner.lock().expect("runbook_execs lock").active.len()
    }

    pub fn has_active(&self) -> bool {
        self.active_count() > 0
    }

    fn active_snapshots(&self, branch_entry_ids: &HashSet<&str>) -> Vec<RunbookExecutionDetails> {
        let guard = self.inner.lock().expect("runbook_execs lock");
        let mut list: Vec<RunbookExecutionDetails> = guard
            .active
            .values()
            .filter(|run| branch_entry_ids.contains(run.branch_anchor.as_str()))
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

/// Merges persisted `cst-runbook-exec` messages from the full branch with unflushed
/// completions and active runs for plans on that branch.
pub fn build_runbook_executions_snapshot(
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

    for active in registry.active_snapshots(&branch_entry_ids) {
        if !run_indices.contains_key(&active.run_id) {
            out.push(active);
        }
    }

    out
}

/// Persists a terminal receipt on the originating branch, without starting a model turn.
pub async fn finish_and_record_execution(
    slot: &SessionSlot,
    collection_hub: &Arc<cst_collect::CollectionHub>,
    branch_anchor: &str,
    details: &RunbookExecutionDetails,
) -> RunbookExecutionDetails {
    let mut published = details.clone();
    let session = slot.session();
    let still_on_branch = session.with_session_manager(|sm| {
        sm.with_branch_refs(None, |branch| {
            branch.iter().any(|entry| entry.id() == branch_anchor)
        })
    });
    let draft = BeforeAgentStartCustomMessageDraft {
        custom_type: RUNBOOK_EXEC_CUSTOM_TYPE.to_owned(),
        content: CustomMessageContent::Text(format_context_message(details)),
        display: false,
        details: serde_json::to_value(details).ok(),
    };
    let result = if still_on_branch {
        session
            .send_custom_message(
                draft,
                SendMessageOptions {
                    trigger_turn: false,
                    deliver_as: None,
                },
            )
            .await
    } else {
        session.with_session_manager_mut(|sm| {
            let mut parent = branch_anchor.to_owned();
            while let Some(child) = sm.get_children(&parent).into_iter().find(|entry| {
                matches!(entry, SessionEntry::CustomMessage(cm) if cm.custom_type == RUNBOOK_EXEC_CUSTOM_TYPE)
            }) {
                parent = child.id().to_owned();
            }
            sm.append_detached_custom_message(&parent, draft).map(|_| ())
        }).map_err(|err| err.to_string())
    };
    if let Err(error) = result {
        let note = "执行记录未能保存到会话";
        if let Some(existing) = &mut published.status_note {
            existing.push('；');
            existing.push_str(note);
        } else {
            published.status_note = Some(note.to_owned());
        }
        cst_collect::emit_collected!(
            collection_hub,
            cst_collect::EventDomain::Session,
            cst_collect::SeverityLevel::Error,
            "runbook.context_write_failed",
            format!("命令清单上下文写入失败：{error}") => |d| d.with_session_id(Some(slot.id.clone()))
        );
    }
    if still_on_branch {
        slot.runbook_execs
            .stash_completed(branch_anchor.to_owned(), published.clone());
        slot.events.publish(
            "session",
            &json!({ "type": "runbook_exec_end", "execution": published }),
        );
    } else {
        slot.events
            .publish("session", &json!({ "type": "session_tree" }));
    }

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
        assert!(build_runbook_executions_snapshot(&entries, &registry).is_empty());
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
