use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::{Value, json};

pub use crate::conversation::AutoRetryState;
use crate::sse::{SessionCursor, parse_single_cursor};

pub const DEFAULT_MAX_CACHED_SESSIONS: usize = 16;
pub const DEFAULT_MAX_CACHED_BYTES: usize = 32 * 1024 * 1024;
pub const DEFAULT_MAX_LOADING_BUFFER_BYTES: usize = 4 * 1024 * 1024;

fn parse_auto_retry(val: &Value) -> Option<AutoRetryState> {
    let obj = val.as_object()?;
    let attempt = obj.get("attempt").and_then(Value::as_u64)? as u32;
    if attempt == 0 {
        return None;
    }
    let max_attempts = obj.get("maxAttempts").and_then(Value::as_u64).unwrap_or(0) as u32;
    let delay_ms = obj.get("delayMs").and_then(Value::as_u64).unwrap_or(0);
    let error_message = obj
        .get("errorMessage")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let provider = obj
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let scheduled_at_ms = obj
        .get("scheduledAt")
        .and_then(Value::as_u64)
        .unwrap_or_else(now_epoch_ms);
    let in_flight = obj
        .get("inFlight")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(AutoRetryState {
        attempt,
        max_attempts,
        delay_ms,
        error_message,
        provider,
        scheduled_at_ms,
        in_flight,
    })
}

#[derive(Debug, Clone)]
pub struct SessionViewSnapshot {
    pub id: String,
    pub cwd: Option<String>,
    pub revision: u64,
    pub event_cursor: Option<SessionCursor>,
    pub leaf_id: Option<String>,
    pub running: bool,
    pub compacting: bool,
    pub auto_retry: Option<AutoRetryState>,
    pub messages: Arc<Vec<Value>>,
    pub entries: Arc<Vec<Value>>,
    pub context_usage: Option<Value>,
    pub usage: Option<Value>,
    pub queue: Option<Value>,
    pub ui: Option<Value>,
    pub bitlocker: Option<Value>,
    pub runbook_executions: Arc<Vec<crate::state::RunbookExecutionDto>>,
    pub runbook_exec_available: bool,
    pub streaming_assistant: Option<Value>,
    pub active_tools: Arc<BTreeMap<String, Value>>,
    pub active_turn_started_ms: Option<u64>,
    pub estimated_bytes: usize,
}

impl SessionViewSnapshot {
    pub fn from_http_payload(payload: Value, revision: u64) -> Option<Self> {
        let obj = payload.as_object()?;
        let id = obj.get("id")?.as_str()?.to_owned();
        let event_cursor = obj
            .get("eventCursor")
            .and_then(Value::as_str)
            .and_then(parse_single_cursor);
        let leaf_id = obj.get("leafId").and_then(Value::as_str).map(str::to_owned);
        let auto_retry = obj.get("autoRetry").and_then(parse_auto_retry);
        let running =
            obj.get("running").and_then(Value::as_bool).unwrap_or(false) || auto_retry.is_some();
        let compacting = obj
            .get("compacting")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let messages_vec = obj
            .get("messages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let entries_vec = obj
            .get("entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let streaming_assistant = obj
            .get("streamingAssistant")
            .filter(|message| running && message["role"] == "assistant")
            .cloned();
        let active_tools = obj
            .get("activeTools")
            .and_then(Value::as_object)
            .filter(|_| running)
            .map(|tools| {
                tools
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect::<BTreeMap<_, _>>()
            })
            .unwrap_or_default();
        let estimated_bytes = streaming_assistant.as_ref().map_or(0, json_size)
            + active_tools.values().map(json_size).sum::<usize>()
            + serde_json::to_vec(&messages_vec)
                .map(|b| b.len())
                .unwrap_or(1024)
            + serde_json::to_vec(&entries_vec)
                .map(|b| b.len())
                .unwrap_or(512);
        let runbook_executions: Vec<crate::state::RunbookExecutionDto> = obj
            .get("runbookExecutions")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let runbook_exec_available = obj
            .get("runbookExecAvailable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Some(Self {
            id,
            cwd: obj.get("cwd").and_then(Value::as_str).map(str::to_owned),
            revision,
            event_cursor,
            leaf_id,
            running,
            compacting,
            auto_retry,
            messages: Arc::new(messages_vec),
            entries: Arc::new(entries_vec),
            context_usage: obj.get("contextUsage").filter(|v| !v.is_null()).cloned(),
            usage: obj.get("usage").filter(|v| !v.is_null()).cloned(),
            queue: obj.get("queue").cloned(),
            ui: obj.get("ui").cloned(),
            bitlocker: obj.get("bitlocker").cloned(),
            runbook_executions: Arc::new(runbook_executions),
            runbook_exec_available,
            streaming_assistant,
            active_tools: Arc::new(active_tools),
            active_turn_started_ms: running.then(now_epoch_ms),
            estimated_bytes,
        })
    }

    pub fn server_inbox_ids(&self) -> Vec<String> {
        self.queue
            .as_ref()
            .and_then(|q| q.get("items"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| item.get("id").and_then(Value::as_str).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone)]
pub enum BufferedSessionFrame {
    SessionEvent {
        cursor: Option<SessionCursor>,
        event: Value,
    },
    QueueSnapshot {
        cursor: Option<SessionCursor>,
        queue: Value,
    },
}

enum SlotState {
    Loading {
        generation: u64,
        buffered: Vec<BufferedSessionFrame>,
        buffered_bytes: usize,
        overflowed: bool,
        previous: Option<(Arc<SessionViewSnapshot>, u64)>,
    },
    Ready {
        generation: u64,
        snapshot: Arc<SessionViewSnapshot>,
        last_touched: u64,
        usage_revision: u64,
        totals_revision: u64,
        totals_leaf_id: Option<Option<String>>,
    },
}

#[derive(Debug)]
pub enum FinishLoadingOutcome {
    Installed(Arc<SessionViewSnapshot>),
    StaleGeneration,
    BufferOverflowNeedsReload,
    InvalidPayload,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CursorDisposition {
    ApplyAndAdvance,
    ApplyWithoutCursor,
    SkipAlreadyCovered,
    EpochMismatch,
}

fn evaluate_frame_cursor(
    snapshot_cursor: &Option<SessionCursor>,
    frame_cursor: &Option<SessionCursor>,
) -> CursorDisposition {
    match (snapshot_cursor, frame_cursor) {
        (Some((snap_ep, snap_seq)), Some((frame_ep, frame_seq))) => {
            if snap_ep != frame_ep {
                CursorDisposition::EpochMismatch
            } else if frame_seq <= snap_seq {
                CursorDisposition::SkipAlreadyCovered
            } else {
                CursorDisposition::ApplyAndAdvance
            }
        }
        (None, Some(_)) => CursorDisposition::ApplyAndAdvance,
        _ => CursorDisposition::ApplyWithoutCursor,
    }
}

/// On-demand per-session snapshot cache with generation-guarded loading, SSE cursor watermarks,
/// bounded in-flight frame buffering, and pinned-exempt LRU eviction.
pub struct SessionStore {
    slots: BTreeMap<String, SlotState>,
    next_revision: u64,
    next_touch: u64,
    next_generation: u64,
    max_sessions: usize,
    max_bytes: usize,
    max_loading_buffer_bytes: usize,
}

impl Default for SessionStore {
    fn default() -> Self {
        Self::with_limits(
            DEFAULT_MAX_CACHED_SESSIONS,
            DEFAULT_MAX_CACHED_BYTES,
            DEFAULT_MAX_LOADING_BUFFER_BYTES,
        )
    }
}

impl SessionStore {
    pub fn new(max_sessions: usize, max_bytes: usize) -> Self {
        Self::with_limits(max_sessions, max_bytes, DEFAULT_MAX_LOADING_BUFFER_BYTES)
    }

    pub fn with_limits(
        max_sessions: usize,
        max_bytes: usize,
        max_loading_buffer_bytes: usize,
    ) -> Self {
        Self {
            slots: BTreeMap::new(),
            next_revision: 1,
            next_touch: 1,
            next_generation: 1,
            max_sessions: max_sessions.max(1),
            max_bytes: max_bytes.max(1024 * 1024),
            max_loading_buffer_bytes: max_loading_buffer_bytes.max(512),
        }
    }

    fn alloc_revision(&mut self) -> u64 {
        let rev = self.next_revision;
        self.next_revision = self.next_revision.wrapping_add(1);
        rev
    }

    fn alloc_touch(&mut self) -> u64 {
        let t = self.next_touch;
        self.next_touch = self.next_touch.wrapping_add(1);
        t
    }

    fn alloc_generation(&mut self) -> u64 {
        let g = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1);
        g
    }

    pub fn has_ready(&self, session_id: &str) -> bool {
        matches!(self.slots.get(session_id), Some(SlotState::Ready { .. }))
    }

    pub(crate) fn ready_generation(&self, session_id: &str) -> Option<u64> {
        match self.slots.get(session_id) {
            Some(SlotState::Ready { generation, .. }) => Some(*generation),
            _ => None,
        }
    }

    pub fn ready_cursor(&self, session_id: &str) -> Option<SessionCursor> {
        match self.slots.get(session_id) {
            Some(SlotState::Ready { snapshot, .. }) => snapshot.event_cursor.clone(),
            _ => None,
        }
    }

    pub fn is_loading(&self, session_id: &str) -> bool {
        matches!(self.slots.get(session_id), Some(SlotState::Loading { .. }))
    }

    pub fn loading_generation(&self, session_id: &str) -> Option<u64> {
        match self.slots.get(session_id) {
            Some(SlotState::Loading { generation, .. }) => Some(*generation),
            _ => None,
        }
    }

    /// Marks `session_id` as loading BEFORE establishing its SSE subscription so in-flight frames
    /// arriving while `GET /api/sessions/<id>` is running are buffered and merged without gaps.
    pub fn begin_loading_if_absent(&mut self, session_id: &str) -> Option<u64> {
        if self.slots.contains_key(session_id) {
            return None;
        }
        let generation = self.alloc_generation();
        self.slots.insert(
            session_id.to_owned(),
            SlotState::Loading {
                generation,
                buffered: Vec::new(),
                buffered_bytes: 0,
                overflowed: false,
                previous: None,
            },
        );
        Some(generation)
    }

    /// Start a new generation while continuing to serve the last usable snapshot.
    pub fn reset_to_loading(&mut self, session_id: &str) -> u64 {
        let generation = self.alloc_generation();
        let previous = match self.slots.remove(session_id) {
            Some(SlotState::Ready {
                snapshot,
                last_touched,
                ..
            }) => Some((snapshot, last_touched)),
            Some(SlotState::Loading { previous, .. }) => previous,
            None => None,
        };
        self.slots.insert(
            session_id.to_owned(),
            SlotState::Loading {
                generation,
                buffered: Vec::new(),
                buffered_bytes: 0,
                overflowed: false,
                previous,
            },
        );
        generation
    }

    pub(crate) fn has_reload_fallback(&self, session_id: &str) -> bool {
        matches!(
            self.slots.get(session_id),
            Some(SlotState::Loading {
                previous: Some(_),
                ..
            })
        )
    }

    pub fn cancel_loading(&mut self, session_id: &str) {
        if let Some(generation) = self.loading_generation(session_id) {
            self.cancel_loading_if_generation(session_id, generation);
        }
    }

    pub fn cancel_loading_if_generation(&mut self, session_id: &str, generation: u64) -> bool {
        if matches!(
            self.slots.get(session_id),
            Some(SlotState::Loading { generation: g, .. }) if *g == generation
        ) {
            if let Some(SlotState::Loading {
                previous: Some((snapshot, last_touched)),
                ..
            }) = self.slots.remove(session_id)
            {
                self.slots.insert(
                    session_id.to_owned(),
                    SlotState::Ready {
                        generation,
                        snapshot,
                        last_touched,
                        usage_revision: 0,
                        totals_revision: 0,
                        totals_leaf_id: None,
                    },
                );
            }
            return true;
        }
        false
    }

    pub fn remove(&mut self, session_id: &str) -> bool {
        self.slots.remove(session_id).is_some()
    }

    pub fn leaf_id(&self, session_id: &str) -> Option<Option<String>> {
        match self.slots.get(session_id) {
            Some(SlotState::Ready { snapshot, .. })
            | Some(SlotState::Loading {
                previous: Some((snapshot, _)),
                ..
            }) => Some(snapshot.leaf_id.clone()),
            _ => None,
        }
    }

    pub fn tracked_session_ids(&self) -> Vec<String> {
        self.slots.keys().cloned().collect()
    }

    pub fn touch(&mut self, session_id: &str) {
        let t = self.alloc_touch();
        if let Some(SlotState::Ready { last_touched, .. }) = self.slots.get_mut(session_id) {
            *last_touched = t;
        }
    }

    /// Installs the full HTTP snapshot for `(session_id, generation)` and replays newer buffered SSE frames.
    pub fn finish_loading_snapshot(
        &mut self,
        session_id: &str,
        generation: u64,
        http_payload: Value,
    ) -> FinishLoadingOutcome {
        match self.slots.get(session_id) {
            Some(SlotState::Loading {
                generation: cur_gen,
                ..
            }) if *cur_gen == generation => {}
            _ => return FinishLoadingOutcome::StaleGeneration,
        }

        let rev = self.alloc_revision();
        let touch = self.alloc_touch();
        let mut usage_revision = http_payload
            .get("usageRevision")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let has_initial_totals = http_payload
            .get("usage")
            .and_then(|u| u.get("sessionTotals"))
            .is_some_and(|v| !v.is_null());
        let mut totals_revision = if has_initial_totals {
            usage_revision
        } else {
            0
        };
        let Some(mut snap) = SessionViewSnapshot::from_http_payload(http_payload, rev)
            .filter(|snapshot| snapshot.id == session_id)
        else {
            return FinishLoadingOutcome::InvalidPayload;
        };
        let mut totals_leaf_id: Option<Option<String>> =
            has_initial_totals.then(|| snap.leaf_id.clone());

        let Some(SlotState::Loading {
            buffered,
            overflowed,
            previous,
            ..
        }) = self.slots.get_mut(session_id)
        else {
            unreachable!("generation already checked");
        };
        if *overflowed {
            return FinishLoadingOutcome::BufferOverflowNeedsReload;
        }
        if snap.running
            && let Some((prev_snap, _)) = previous.as_ref()
            && let Some(prev_start) = prev_snap.active_turn_started_ms
        {
            snap.active_turn_started_ms = Some(prev_start);
        }
        let buffered = std::mem::take(buffered);

        for frame in buffered {
            let frame_cursor = match &frame {
                BufferedSessionFrame::SessionEvent { cursor, .. }
                | BufferedSessionFrame::QueueSnapshot { cursor, .. } => cursor.clone(),
            };
            match evaluate_frame_cursor(&snap.event_cursor, &frame_cursor) {
                CursorDisposition::SkipAlreadyCovered => continue,
                CursorDisposition::EpochMismatch => {
                    return FinishLoadingOutcome::BufferOverflowNeedsReload;
                }
                CursorDisposition::ApplyAndAdvance => {
                    apply_frame_to_snapshot(
                        &mut snap,
                        &mut usage_revision,
                        &mut totals_revision,
                        &mut totals_leaf_id,
                        frame,
                    );
                    snap.event_cursor = frame_cursor;
                }
                CursorDisposition::ApplyWithoutCursor => {
                    apply_frame_to_snapshot(
                        &mut snap,
                        &mut usage_revision,
                        &mut totals_revision,
                        &mut totals_leaf_id,
                        frame,
                    );
                }
            }
        }
        snap.revision = self.alloc_revision();
        let arc = Arc::new(snap);
        self.slots.insert(
            session_id.to_owned(),
            SlotState::Ready {
                generation,
                snapshot: Arc::clone(&arc),
                last_touched: touch,
                usage_revision,
                totals_revision,
                totals_leaf_id,
            },
        );
        FinishLoadingOutcome::Installed(arc)
    }

    pub fn apply_session_event(
        &mut self,
        session_id: &str,
        cursor: Option<SessionCursor>,
        event: Value,
        approx_bytes: usize,
    ) -> bool {
        self.apply_frame(
            session_id,
            BufferedSessionFrame::SessionEvent { cursor, event },
            approx_bytes,
        )
    }

    /// Anchors `active_turn_started_ms` on an already-running session snapshot to an earlier
    /// client-local submit timestamp so the live `"工作中 Xs"` timer never resets when SSE
    /// `agent_start` arrives after optimistic outbox rendering.
    pub fn seed_active_turn_started_ms(&mut self, session_id: &str, started_ms: u64) -> bool {
        let (snapshot, last_touched) = match self.slots.get_mut(session_id) {
            Some(SlotState::Ready {
                snapshot,
                last_touched,
                ..
            }) => (snapshot, last_touched),
            Some(SlotState::Loading {
                previous: Some((snapshot, last_touched)),
                ..
            }) => (snapshot, last_touched),
            _ => return false,
        };
        if !snapshot.running {
            return false;
        }
        if snapshot
            .active_turn_started_ms
            .is_some_and(|existing| existing <= started_ms)
        {
            return false;
        }
        let mut updated = (**snapshot).clone();
        updated.active_turn_started_ms = Some(started_ms);
        updated.revision = self.next_revision;
        self.next_revision = self.next_revision.wrapping_add(1);
        *last_touched = self.next_touch;
        self.next_touch = self.next_touch.wrapping_add(1);
        *snapshot = Arc::new(updated);
        true
    }

    pub fn apply_queue_snapshot(
        &mut self,
        session_id: &str,
        cursor: Option<SessionCursor>,
        queue: Value,
        approx_bytes: usize,
    ) -> bool {
        self.apply_frame(
            session_id,
            BufferedSessionFrame::QueueSnapshot { cursor, queue },
            approx_bytes,
        )
    }

    /// Upserts a Runbook step execution record from an HTTP response directly into the
    /// authoritative session snapshot so views never need a separate local execution mirror.
    pub fn upsert_runbook_execution(
        &mut self,
        session_id: &str,
        exec: crate::state::RunbookExecutionDto,
    ) -> bool {
        let (snapshot, last_touched) = match self.slots.get_mut(session_id) {
            Some(SlotState::Ready {
                snapshot,
                last_touched,
                ..
            }) => (snapshot, last_touched),
            Some(SlotState::Loading {
                previous: Some((snapshot, last_touched)),
                ..
            }) => (snapshot, last_touched),
            _ => return false,
        };
        let mut list = (*snapshot.runbook_executions).clone();
        if !upsert_runbook_execution_in_list(&mut list, exec) {
            return false;
        }
        let mut updated = (**snapshot).clone();
        updated.runbook_executions = Arc::new(list);
        updated.revision = self.next_revision;
        self.next_revision = self.next_revision.wrapping_add(1);
        *last_touched = self.next_touch;
        self.next_touch = self.next_touch.wrapping_add(1);
        *snapshot = Arc::new(updated);
        true
    }

    fn apply_frame(
        &mut self,
        session_id: &str,
        frame: BufferedSessionFrame,
        approx_bytes: usize,
    ) -> bool {
        let mut fallback_usage_rev = 0u64;
        let mut fallback_totals_rev = 0u64;
        let mut fallback_totals_leaf: Option<Option<String>> = None;
        let (snapshot, last_touched, usage_revision, totals_revision, totals_leaf_id) =
            match self.slots.get_mut(session_id) {
                Some(SlotState::Loading {
                    buffered,
                    buffered_bytes,
                    overflowed,
                    previous,
                    ..
                }) => {
                    if !*overflowed {
                        let cost = approx_bytes.max(64);
                        if buffered_bytes.saturating_add(cost) > self.max_loading_buffer_bytes {
                            buffered.clear();
                            *buffered_bytes = 0;
                            *overflowed = true;
                        } else {
                            *buffered_bytes += cost;
                            buffered.push(frame.clone());
                        }
                    }
                    let Some((snapshot, last_touched)) = previous else {
                        return false;
                    };
                    (
                        snapshot,
                        last_touched,
                        &mut fallback_usage_rev,
                        &mut fallback_totals_rev,
                        &mut fallback_totals_leaf,
                    )
                }
                Some(SlotState::Ready {
                    snapshot,
                    last_touched,
                    usage_revision,
                    totals_revision,
                    totals_leaf_id,
                    ..
                }) => (
                    snapshot,
                    last_touched,
                    usage_revision,
                    totals_revision,
                    totals_leaf_id,
                ),
                None => return false,
            };
        let cursor = match &frame {
            BufferedSessionFrame::SessionEvent { cursor, .. }
            | BufferedSessionFrame::QueueSnapshot { cursor, .. } => cursor.clone(),
        };
        let disposition = evaluate_frame_cursor(&snapshot.event_cursor, &cursor);
        if disposition == CursorDisposition::SkipAlreadyCovered {
            return false;
        }
        let mut updated = (**snapshot).clone();
        apply_frame_to_snapshot(
            &mut updated,
            usage_revision,
            totals_revision,
            totals_leaf_id,
            frame,
        );
        if matches!(
            disposition,
            CursorDisposition::ApplyAndAdvance | CursorDisposition::EpochMismatch
        ) {
            updated.event_cursor = cursor;
        }
        updated.revision = self.next_revision;
        self.next_revision = self.next_revision.wrapping_add(1);
        *last_touched = self.next_touch;
        self.next_touch = self.next_touch.wrapping_add(1);
        *snapshot = Arc::new(updated);
        true
    }

    /// Evicts oldest unpinned sessions when cached count > `max_sessions` or total bytes > `max_bytes`.
    /// Exempts `pinned_ids` (active session, running sessions, sessions with unresolved outbox or unsent drafts).
    pub fn evict_lru(&mut self, pinned_ids: &BTreeSet<String>) -> bool {
        let mut evicted_any = false;
        loop {
            let mut ready_count = 0usize;
            let mut total_bytes = 0usize;
            let mut oldest_candidate: Option<(u64, String)> = None;

            for (id, state) in &self.slots {
                if let SlotState::Ready {
                    snapshot,
                    last_touched,
                    ..
                } = state
                {
                    ready_count += 1;
                    total_bytes = total_bytes.saturating_add(snapshot.estimated_bytes);
                    if !snapshot.running && !pinned_ids.contains(id) {
                        match &oldest_candidate {
                            None => oldest_candidate = Some((*last_touched, id.clone())),
                            Some((best_t, _)) if *last_touched < *best_t => {
                                oldest_candidate = Some((*last_touched, id.clone()));
                            }
                            _ => {}
                        }
                    }
                }
            }

            if ready_count <= self.max_sessions && total_bytes <= self.max_bytes {
                break;
            }
            let Some((_, victim_id)) = oldest_candidate else {
                break;
            };
            self.slots.remove(&victim_id);
            evicted_any = true;
        }
        evicted_any
    }

    #[cfg(test)]
    pub(crate) fn apply_session_usage(
        &mut self,
        session_id: &str,
        generation: u64,
        context_usage: Option<Value>,
        usage: Option<Value>,
    ) -> bool {
        self.apply_session_usage_with_revision(
            session_id,
            generation,
            0,
            None,
            context_usage,
            usage,
        )
    }

    pub(crate) fn apply_session_usage_with_revision(
        &mut self,
        session_id: &str,
        generation: u64,
        incoming_revision: u64,
        incoming_leaf_id: Option<Option<&str>>,
        context_usage: Option<Value>,
        usage: Option<Value>,
    ) -> bool {
        let Some(SlotState::Ready {
            generation: current,
            snapshot,
            usage_revision,
            totals_revision,
            totals_leaf_id,
            ..
        }) = self.slots.get_mut(session_id)
        else {
            return false;
        };
        if *current != generation {
            return false;
        }
        let incoming_totals = usage
            .as_ref()
            .and_then(|u| u.get("sessionTotals"))
            .filter(|v| !v.is_null())
            .cloned();
        // 区分缺省(None)与明确空根(Some(None))，严格比对叶节点，禁止把空根当通配符（R4-P1-03）。
        let normalized_incoming_leaf = incoming_leaf_id.map(|opt| opt.filter(|s| !s.is_empty()));
        let leaf_matches = match normalized_incoming_leaf {
            Some(inc) => inc == snapshot.leaf_id.as_deref(),
            None => true,
        };
        let accept_live = incoming_revision == 0 || incoming_revision >= *usage_revision;
        let accept_totals = incoming_totals.is_some()
            && (accept_live || leaf_matches)
            && (incoming_revision == 0 || incoming_revision >= *totals_revision);

        if !accept_live && !accept_totals {
            return false;
        }

        let mut updated = (**snapshot).clone();
        if accept_live {
            if incoming_revision > *usage_revision {
                *usage_revision = incoming_revision;
            }
            if let Some(inc_leaf) = normalized_incoming_leaf {
                let next_leaf = inc_leaf.map(str::to_owned);
                if updated.leaf_id != next_leaf {
                    *totals_revision = 0;
                    *totals_leaf_id = None;
                }
                updated.leaf_id = next_leaf;
            }
            updated.context_usage = context_usage;
            let mut next_usage = usage;
            let keep_prev_totals = incoming_totals.is_none()
                && leaf_matches
                && totals_leaf_id
                    .as_ref()
                    .is_none_or(|tl| *tl == updated.leaf_id);
            if keep_prev_totals
                && let Some(prev_totals) = snapshot
                    .usage
                    .as_ref()
                    .and_then(|u| u.get("sessionTotals"))
                    .filter(|v| !v.is_null())
                    .cloned()
                && let Some(obj) = next_usage.as_mut().and_then(Value::as_object_mut)
            {
                obj.insert("sessionTotals".to_owned(), prev_totals);
            }
            updated.usage = next_usage;
        }

        if accept_totals && let Some(totals) = incoming_totals {
            if incoming_revision > *totals_revision {
                *totals_revision = incoming_revision;
            }
            *totals_leaf_id = Some(updated.leaf_id.clone());
            let obj = updated
                .usage
                .get_or_insert_with(|| json!({}))
                .as_object_mut();
            if let Some(obj) = obj {
                obj.insert("sessionTotals".to_owned(), totals);
            }
        }

        if snapshot.context_usage == updated.context_usage
            && snapshot.usage == updated.usage
            && snapshot.leaf_id == updated.leaf_id
        {
            return false;
        }
        updated.revision = self.next_revision;
        self.next_revision = self.next_revision.wrapping_add(1);
        *snapshot = Arc::new(updated);
        true
    }

    pub fn export_ready_map(&self) -> BTreeMap<String, Arc<SessionViewSnapshot>> {
        let mut out = BTreeMap::new();
        for (id, state) in &self.slots {
            match state {
                SlotState::Ready { snapshot, .. }
                | SlotState::Loading {
                    previous: Some((snapshot, _)),
                    ..
                } => {
                    out.insert(id.clone(), Arc::clone(snapshot));
                }
                SlotState::Loading { .. } => {}
            }
        }
        out
    }

    pub fn ready_count(&self) -> usize {
        self.slots
            .values()
            .filter(|s| matches!(s, SlotState::Ready { .. }))
            .count()
    }
}

fn apply_frame_to_snapshot(
    snap: &mut SessionViewSnapshot,
    usage_revision: &mut u64,
    totals_revision: &mut u64,
    totals_leaf_id: &mut Option<Option<String>>,
    frame: BufferedSessionFrame,
) {
    match frame {
        BufferedSessionFrame::QueueSnapshot { queue, .. } => {
            let new_ver = queue.get("version").and_then(Value::as_u64);
            let cur_ver = snap
                .queue
                .as_ref()
                .and_then(|q| q.get("version"))
                .and_then(Value::as_u64);
            if match (new_ver, cur_ver) {
                (Some(nv), Some(cv)) => nv >= cv,
                _ => true,
            } {
                snap.queue = Some(queue);
            }
        }
        BufferedSessionFrame::SessionEvent { event: ev, .. } => {
            let Some(ev_type) = ev.get("type").and_then(Value::as_str) else {
                return;
            };
            match ev_type {
                "agent_start" | "turn_start" => {
                    snap.running = true;
                    if snap.active_turn_started_ms.is_none() {
                        snap.active_turn_started_ms = Some(now_epoch_ms());
                    }
                    if let Some(retry) = snap.auto_retry.as_mut() {
                        retry.in_flight = true;
                    }
                }
                "agent_end" => {
                    let will_retry = ev
                        .get("willRetry")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    snap.streaming_assistant = None;
                    if !snap.active_tools.is_empty() {
                        snap.active_tools = Arc::new(BTreeMap::new());
                    }
                    if will_retry {
                        snap.running = true;
                        if snap.active_turn_started_ms.is_none() {
                            snap.active_turn_started_ms = Some(now_epoch_ms());
                        }
                    } else {
                        snap.running = false;
                        snap.active_turn_started_ms = None;
                        snap.auto_retry = None;
                    }
                }
                "auto_retry_start" => {
                    snap.running = true;
                    if snap.active_turn_started_ms.is_none() {
                        snap.active_turn_started_ms = Some(now_epoch_ms());
                    }
                    snap.auto_retry = parse_auto_retry(&ev);
                }
                "auto_retry_end" => {
                    snap.auto_retry = None;
                }
                "agent_settled" => {
                    snap.running = false;
                    snap.streaming_assistant = None;
                    snap.active_turn_started_ms = None;
                    snap.auto_retry = None;
                    if !snap.active_tools.is_empty() {
                        snap.active_tools = Arc::new(BTreeMap::new());
                    }
                }
                "message_start" => {
                    if let Some(msg) = ev.get("message")
                        && msg.get("role").and_then(Value::as_str) == Some("assistant")
                    {
                        snap.running = true;
                        if snap.active_turn_started_ms.is_none() {
                            snap.active_turn_started_ms = Some(now_epoch_ms());
                        }
                        snap.streaming_assistant = Some(msg.clone());
                    }
                }
                "message_update" => {
                    if let Some(msg) = ev.get("message") {
                        snap.running = true;
                        if snap.active_turn_started_ms.is_none() {
                            snap.active_turn_started_ms = Some(now_epoch_ms());
                        }
                        snap.streaming_assistant = Some(msg.clone());
                    } else if let Some(delta_ev) = ev.get("assistantMessageEvent") {
                        apply_assistant_delta(&mut snap.streaming_assistant, delta_ev);
                    }
                }
                "compaction_start" => {
                    snap.compacting = true;
                }
                "compaction_end" => {
                    snap.compacting = false;
                }
                "context_usage_updated" => {
                    let incoming_rev = ev.get("revision").and_then(Value::as_u64).unwrap_or(0);
                    if incoming_rev == 0 || incoming_rev >= *usage_revision {
                        if incoming_rev > *usage_revision {
                            *usage_revision = incoming_rev;
                        }
                        // 区分 leafId 字段缺失与显式 null（空根），确保切回空根也立刻失效旧分支累计（R4-P1-03）。
                        let incoming_leaf: Option<Option<String>> = match ev.get("leafId") {
                            None => None,
                            Some(Value::Null) => Some(None),
                            Some(Value::String(s)) => Some((!s.is_empty()).then(|| s.clone())),
                            Some(_) => None,
                        };
                        let leaf_changed = match &incoming_leaf {
                            Some(next) => *next != snap.leaf_id,
                            None => false,
                        };
                        if let Some(next) = incoming_leaf {
                            snap.leaf_id = next;
                        }
                        let totals_stale = leaf_changed
                            || totals_leaf_id
                                .as_ref()
                                .is_some_and(|tl| *tl != snap.leaf_id);
                        if totals_stale {
                            *totals_revision = 0;
                            *totals_leaf_id = None;
                        }
                        if let Some(ctx) = ev.get("contextUsage") {
                            snap.context_usage = (!ctx.is_null()).then(|| ctx.clone());
                        }
                        if let Some(u) = ev.get("usage") {
                            let prev_totals = (!totals_stale)
                                .then(|| {
                                    snap.usage
                                        .as_ref()
                                        .and_then(|old| old.get("sessionTotals"))
                                        .cloned()
                                })
                                .flatten();
                            let mut next_usage = (!u.is_null()).then(|| u.clone());
                            if let Some(totals) = prev_totals
                                && let Some(obj) =
                                    next_usage.as_mut().and_then(Value::as_object_mut)
                                && !obj.contains_key("sessionTotals")
                            {
                                obj.insert("sessionTotals".to_owned(), totals);
                            }
                            snap.usage = next_usage;
                        } else if totals_stale
                            && let Some(obj) = snap.usage.as_mut().and_then(Value::as_object_mut)
                        {
                            obj.remove("sessionTotals");
                        }
                    }
                }
                "message_end" => {
                    if let Some(msg) = ev.get("message") {
                        if msg.get("role").and_then(Value::as_str) == Some("assistant") {
                            snap.streaming_assistant = None;
                            if msg.get("stopReason").and_then(Value::as_str) != Some("error") {
                                snap.auto_retry = None;
                            }
                        }
                        if msg.get("role").and_then(Value::as_str) != Some("system") {
                            let added_bytes = serde_json::to_vec(msg).map(|b| b.len()).unwrap_or(0);
                            let previous_bytes = upsert_message(&mut snap.messages, msg.clone());
                            let (old_entry, new_entry) =
                                upsert_entry_message(&mut snap.entries, msg.clone());
                            snap.estimated_bytes = snap
                                .estimated_bytes
                                .saturating_sub(previous_bytes + old_entry)
                                .saturating_add(added_bytes + new_entry);
                        }
                    }
                }
                "entry_appended" => {
                    if let Some(entry) = ev.get("entry") {
                        if let Some(eid) = entry
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            let parent_id = entry
                                .get("parentId")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned);
                            let old_leaf = snap.leaf_id.clone();
                            let next_leaf = Some(eid.to_owned());
                            // 先收到切分支后的 entry_appended 时立即失效旧分支累计，防止后续同叶 SSE 保留旧账（R4-P1-03）。
                            if parent_id != old_leaf {
                                *totals_revision = 0;
                                *totals_leaf_id = None;
                                if let Some(obj) =
                                    snap.usage.as_mut().and_then(Value::as_object_mut)
                                {
                                    obj.remove("sessionTotals");
                                }
                            } else if *totals_leaf_id == Some(old_leaf) {
                                *totals_leaf_id = Some(next_leaf.clone());
                            }
                            snap.leaf_id = next_leaf;
                        }
                        if let Some(normalized) = normalize_appended_entry(entry) {
                            let added_bytes = serde_json::to_vec(&normalized)
                                .map(|b| b.len())
                                .unwrap_or(0);
                            let previous_bytes =
                                upsert_persisted_entry(&mut snap.entries, normalized.clone());
                            // Summaries belong to the tree projection. Compaction/tree events
                            // reload the model context instead of appending synthetic messages.
                            let (old_message, new_message) =
                                if entry.get("type").and_then(Value::as_str) == Some("message")
                                    && let Some(msg) = normalized.get("message")
                                {
                                    (
                                        upsert_message(&mut snap.messages, msg.clone()),
                                        json_size(msg),
                                    )
                                } else {
                                    (0, 0)
                                };
                            snap.estimated_bytes = snap
                                .estimated_bytes
                                .saturating_sub(previous_bytes + old_message)
                                .saturating_add(added_bytes + new_message);
                        }
                    }
                }
                "tool_execution_start" | "tool_execution_update" => {
                    if ev
                        .get("parentToolCallId")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty())
                    {
                        return;
                    }
                    if let Some(tc_id) = ev.get("toolCallId").and_then(Value::as_str) {
                        let mut map = (*snap.active_tools).clone();
                        let mut next_ev = ev.clone();
                        if ev_type == "tool_execution_update"
                            && let Some(prev) = map.get(tc_id)
                            && next_ev.get("startedAt").is_none()
                            && let Some(started) = prev.get("startedAt").cloned()
                            && let Some(obj) = next_ev.as_object_mut()
                        {
                            obj.insert("startedAt".to_owned(), started);
                        }
                        map.insert(tc_id.to_owned(), next_ev);
                        snap.active_tools = Arc::new(map);
                    }
                }
                "tool_execution_end" => {
                    if ev
                        .get("parentToolCallId")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty())
                    {
                        return;
                    }
                    if let Some(tc_id) = ev.get("toolCallId").and_then(Value::as_str) {
                        let mut map = (*snap.active_tools).clone();
                        map.remove(tc_id);
                        snap.active_tools = Arc::new(map);
                    }
                }
                "ui_requests" => {
                    if let Some(questions) = ev.get("questions") {
                        snap.ui = Some(questions.clone());
                    } else if let Some(reqs) = ev.get("requests") {
                        snap.ui = Some(reqs.clone());
                    } else {
                        snap.ui = Some(ev);
                    }
                }
                "bitlocker_requests_changed" => {
                    let candidate = ev.get("bitlocker").unwrap_or(&ev);
                    let new_epoch = candidate.get("epoch").and_then(Value::as_str);
                    let cur_epoch = snap
                        .bitlocker
                        .as_ref()
                        .and_then(|b| b.get("epoch"))
                        .and_then(Value::as_str);
                    let same_epoch = match (new_epoch, cur_epoch) {
                        (Some(ne), Some(ce)) => ne == ce,
                        _ => true,
                    };
                    let new_rev = candidate.get("revision").and_then(Value::as_i64);
                    let cur_rev = snap
                        .bitlocker
                        .as_ref()
                        .and_then(|b| b.get("revision"))
                        .and_then(Value::as_i64);
                    if !same_epoch
                        || match (new_rev, cur_rev) {
                            (Some(nr), Some(cr)) => nr >= cr,
                            _ => true,
                        }
                    {
                        snap.bitlocker = Some(candidate.clone());
                    }
                }
                "runbook_exec_start" | "runbook_exec_end" => {
                    if let Some(exec_val) = ev.get("execution")
                        && let Ok(exec) = serde_json::from_value::<crate::state::RunbookExecutionDto>(
                            exec_val.clone(),
                        )
                    {
                        let mut list = (*snap.runbook_executions).clone();
                        if upsert_runbook_execution_in_list(&mut list, exec) {
                            snap.runbook_executions = Arc::new(list);
                        }
                    }
                }
                "runbook_exec_update" => {
                    if let (Some(run_id), Some(output)) = (
                        ev.get("runId").and_then(Value::as_str),
                        ev.get("output").and_then(Value::as_str),
                    ) {
                        let mut list = (*snap.runbook_executions).clone();
                        if let Some(existing) = list.iter_mut().find(|r| r.run_id == run_id)
                            && existing.status == "running"
                            && existing.output != output
                        {
                            existing.output = output.to_owned();
                            snap.runbook_executions = Arc::new(list);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

fn upsert_runbook_execution_in_list(
    list: &mut Vec<crate::state::RunbookExecutionDto>,
    exec: crate::state::RunbookExecutionDto,
) -> bool {
    if let Some(existing) = list.iter_mut().find(|r| r.run_id == exec.run_id) {
        // Start events and POST receipts are initial snapshots. Replays must not
        // replace live output, elapsed time or a terminal result for the same run.
        if exec.status == "running" {
            return false;
        }
        if *existing == exec {
            return false;
        }
        *existing = exec;
        true
    } else {
        list.push(exec);
        true
    }
}

fn message_dedup_key(msg: &Value) -> Option<String> {
    let obj = msg.as_object()?;
    if let Some(id) = obj.get("id").and_then(Value::as_str) {
        return Some(format!("id:{id}"));
    }
    if let Some(cmid) = obj.get("clientMessageId").and_then(Value::as_str) {
        return Some(format!("cmid:{cmid}"));
    }
    if obj.get("role").and_then(Value::as_str) == Some("toolResult")
        && let Some(tcid) = obj.get("toolCallId").and_then(Value::as_str)
    {
        // The provider can reuse a call ID in later assistant messages. Match the
        // live result and its persisted entry by their shared result timestamp too.
        return Some(format!(
            "tool:{}:{tcid}",
            obj.get("timestamp").unwrap_or(&Value::Null)
        ));
    }
    Some(format!(
        "timestamp:{}:{}",
        obj.get("role")?.as_str()?,
        obj.get("timestamp")?
    ))
}

fn same_message(left: &Value, right: &Value) -> bool {
    if left == right {
        return true;
    }
    let Some(key) = message_dedup_key(left) else {
        return false;
    };
    message_dedup_key(right).as_ref() == Some(&key)
        && (!key.starts_with("timestamp:") || left.get("content") == right.get("content"))
}

fn json_size(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(0, |bytes| bytes.len())
}

/// Merge messages already covered by the HTTP snapshot and return the replaced size.
fn upsert_message(messages: &mut Arc<Vec<Value>>, msg: Value) -> usize {
    let vec = Arc::make_mut(messages);
    if let Some(existing) = vec
        .iter_mut()
        .rfind(|existing| same_message(existing, &msg))
    {
        let previous = serde_json::to_vec(existing).map_or(0, |bytes| bytes.len());
        *existing = msg;
        return previous;
    }
    vec.push(msg);
    0
}

fn normalize_appended_entry(entry: &Value) -> Option<Value> {
    let obj = entry.as_object()?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    let parent_id = obj.get("parentId").cloned().unwrap_or(Value::Null);
    let entry_type = obj.get("type").and_then(Value::as_str).unwrap_or("message");
    let msg = match entry_type {
        "message" => {
            let m = obj.get("message")?;
            if m.get("role").and_then(Value::as_str) == Some("system") {
                return None;
            }
            m.clone()
        }
        "compaction" => json!({
            "role": "compactionSummary",
            "summary": obj.get("summary").and_then(Value::as_str).unwrap_or(""),
            "tokensBefore": obj.get("tokensBefore").and_then(Value::as_u64).unwrap_or(0),
            "timestamp": obj.get("timestamp").cloned().unwrap_or(Value::Null),
        }),
        "branch_summary" => json!({
            "role": "branchSummary",
            "summary": obj.get("summary").and_then(Value::as_str).unwrap_or(""),
            "fromId": obj.get("fromId").cloned().unwrap_or(Value::Null),
            "timestamp": obj.get("timestamp").cloned().unwrap_or(Value::Null),
        }),
        _ => return None,
    };
    Some(json!({
        "id": id,
        "parentId": parent_id,
        "message": msg,
    }))
}

fn upsert_persisted_entry(entries: &mut Arc<Vec<Value>>, entry: Value) -> usize {
    let vec = Arc::make_mut(entries);
    let target_id = entry.get("id").and_then(Value::as_str);
    let msg = entry.get("message");
    if let Some(existing) = vec.iter_mut().rfind(|existing| {
        let existing_id = existing.get("id").and_then(Value::as_str);
        if target_id.is_some() && existing_id == target_id {
            return true;
        }
        let is_synthetic =
            existing_id.is_none_or(|id| id.starts_with("stream-") || id.starts_with("entry-"));
        is_synthetic
            && msg.is_some_and(|msg| same_message(existing.get("message").unwrap_or(existing), msg))
    }) {
        let previous = serde_json::to_vec(existing).map_or(0, |bytes| bytes.len());
        *existing = entry;
        return previous;
    }
    vec.push(entry);
    0
}

fn upsert_entry_message(entries: &mut Arc<Vec<Value>>, msg: Value) -> (usize, usize) {
    if let Some(index) = entries
        .iter()
        .rposition(|entry| same_message(entry.get("message").unwrap_or(entry), &msg))
    {
        let existing = &entries[index];
        if existing.get("parentId").is_some() {
            // The persisted entry is authoritative, including any snapshot-only decoration.
            return (0, 0);
        }
        let previous = json_size(existing);
        let existing = &mut Arc::make_mut(entries)[index];
        if let Some(obj) = existing.as_object_mut()
            && obj.contains_key("message")
        {
            obj.insert("message".to_owned(), msg);
        } else {
            *existing = msg;
        }
        return (previous, json_size(existing));
    }
    let entry = json!({
        "id": format!("stream-{}-{}", msg["role"].as_str().unwrap_or("msg"), entries.len()),
        "message": msg,
    });
    let size = json_size(&entry);
    Arc::make_mut(entries).push(entry);
    (0, size)
}

fn apply_assistant_delta(slot: &mut Option<Value>, delta_ev: &Value) {
    let Some(kind) = delta_ev.get("type").and_then(Value::as_str) else {
        return;
    };
    if let Some(partial) = delta_ev.get("partial")
        && partial.is_object()
    {
        *slot = Some(partial.clone());
        return;
    }
    if kind == "text_delta"
        && let Some(delta) = delta_ev.get("delta").and_then(Value::as_str)
    {
        let current = slot.get_or_insert_with(|| {
            json!({
                "role": "assistant",
                "content": [{ "type": "text", "text": "" }],
            })
        });
        if let Some(arr) = current.get_mut("content").and_then(Value::as_array_mut) {
            if let Some(last_text) = arr
                .iter_mut()
                .rev()
                .find(|p| p.get("type").and_then(Value::as_str) == Some("text"))
                && let Some(s) = last_text.get_mut("text")
            {
                let combined = format!("{}{delta}", s.as_str().unwrap_or(""));
                *s = Value::String(combined);
                return;
            }
            arr.push(json!({ "type": "text", "text": delta }));
        }
    }
}

fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_usage_response_cannot_overwrite_reloaded_branch() {
        let mut store = SessionStore::default();
        let initial = store.begin_loading_if_absent("s1").unwrap();
        store.finish_loading_snapshot("s1", initial, json!({"id": "s1", "leafId": "a"}));
        assert!(store.apply_session_usage(
            "s1",
            initial,
            None,
            Some(json!({"sourceEntryId": "a"}))
        ));

        let reloaded = store.reset_to_loading("s1");
        assert!(!store.apply_session_usage("s1", initial, None, None));
        store.finish_loading_snapshot(
            "s1",
            reloaded,
            json!({
                "id": "s1",
                "leafId": "b",
                "usage": {"sourceEntryId": "b"}
            }),
        );
        assert!(!store.apply_session_usage(
            "s1",
            initial,
            None,
            Some(json!({"sourceEntryId": "a"}))
        ));
        assert_eq!(
            store.export_ready_map()["s1"].usage,
            Some(json!({"sourceEntryId": "b"}))
        );

        assert!(store.apply_session_usage("s1", reloaded, Some(json!({"tokens": 42})), None));
        assert!(store.export_ready_map()["s1"].usage.is_none());
    }

    #[test]
    fn buffered_assistant_completion_overlapping_http_snapshot_is_applied_once() {
        let assistant = json!({"role": "assistant", "timestamp": 100, "content": [{"type": "text", "text": "完成"}]});
        let mut store = SessionStore::default();
        let g = store.begin_loading_if_absent("s1").unwrap();
        let live = json!({"role": "assistant", "timestamp": 100, "content": "完"});
        let FinishLoadingOutcome::Installed(partial) = store.finish_loading_snapshot(
            "s1",
            g,
            json!({
                "id": "s1", "eventCursor": "ep1:4", "running": true, "streamingAssistant": live,
                "activeTools": {"tool-1": {"toolCallId": "tool-1"}}
            }),
        ) else {
            panic!("expected in-progress snapshot")
        };
        assert_eq!(partial.streaming_assistant.as_ref(), Some(&live));
        assert!(partial.active_tools.contains_key("tool-1"));
        let g = store.reset_to_loading("s1");
        store.apply_session_event(
            "s1",
            Some(("ep1".into(), 5)),
            json!({"type": "message_end", "message": assistant}),
            128,
        );
        let FinishLoadingOutcome::Installed(snap) = store.finish_loading_snapshot(
            "s1",
            g,
            json!({"id": "s1", "eventCursor": "ep1:5", "messages": [assistant]}),
        ) else {
            panic!("expected Installed");
        };
        assert_eq!(snap.messages.as_slice(), &[assistant]);
        assert_eq!(snap.event_cursor, Some(("ep1".into(), 5)));
        assert!(snap.streaming_assistant.is_none() && snap.active_tools.is_empty());
    }

    #[test]
    fn failed_reload_keeps_visible_snapshot_and_merges_later_sse_on_retry() {
        let mut store = SessionStore::default();
        let initial = store.begin_loading_if_absent("s1").unwrap();
        assert!(matches!(
            store.finish_loading_snapshot(
                "s1",
                initial,
                json!({"id":"s1", "eventCursor":"ep:3", "compacting":true}),
            ),
            FinishLoadingOutcome::Installed(_)
        ));

        let reload = store.reset_to_loading("s1");
        assert!(store.export_ready_map()["s1"].compacting);
        assert!(matches!(
            store.finish_loading_snapshot("s1", reload, Value::Null),
            FinishLoadingOutcome::InvalidPayload
        ));
        assert!(store.has_reload_fallback("s1"));

        assert!(store.apply_session_event(
            "s1",
            Some(("ep".into(), 4)),
            json!({"type":"compaction_end"}),
            64
        ));
        assert!(!store.export_ready_map()["s1"].compacting);
        let message = json!({"role":"assistant", "timestamp":123, "content":"post-reload"});
        store.apply_session_event(
            "s1",
            Some(("ep".into(), 5)),
            json!({"type":"message_end","message":message}),
            96,
        );
        let FinishLoadingOutcome::Installed(loaded) =
            store.finish_loading_snapshot("s1", reload, json!({"id":"s1", "eventCursor":"ep:4"}))
        else {
            panic!("expected recovered snapshot");
        };
        assert_eq!(loaded.messages.as_slice(), &[message]);
        assert_eq!(loaded.event_cursor, Some(("ep".into(), 5)));
    }

    #[test]
    fn stale_generation_snapshot_is_rejected_and_overflow_requests_reload() {
        let mut store = SessionStore::with_limits(4, 2 * 1024 * 1024, 512);
        let g1 = store.begin_loading_if_absent("s1").unwrap();
        let g2 = store.reset_to_loading("s1");
        assert!(matches!(
            store.finish_loading_snapshot("s1", g1, json!({"id": "s1", "messages": []})),
            FinishLoadingOutcome::StaleGeneration
        ));
        assert!(store.is_loading("s1"));

        // Overflow g2's loading buffer
        store.apply_session_event(
            "s1",
            Some(("ep1".into(), 1)),
            json!({"type": "turn_start"}),
            400,
        );
        store.apply_session_event(
            "s1",
            Some(("ep1".into(), 2)),
            json!({"type": "agent_end"}),
            400,
        );
        assert!(matches!(
            store.finish_loading_snapshot("s1", g2, json!({"id": "s1", "messages": []})),
            FinishLoadingOutcome::BufferOverflowNeedsReload
        ));
    }

    #[test]
    fn same_millisecond_messages_keep_distinct_entries_and_account_for_both_copies() {
        let mut store = SessionStore::default();
        let generation = store.begin_loading_if_absent("s").unwrap();
        store.finish_loading_snapshot(
            "s",
            generation,
            json!({"id": "s", "messages": [], "entries": []}),
        );
        for (id, content) in [("a1", "first"), ("a2", "second")] {
            let message = json!({"role": "assistant", "timestamp": 5, "content": content});
            store.apply_session_event(
                "s",
                None,
                json!({"type": "message_end", "message": message}),
                0,
            );
            store.apply_session_event(
                "s",
                None,
                json!({
                    "type": "entry_appended", "entry": {
                        "id": id, "type": "message", "parentId": null, "message": message
                    }
                }),
                0,
            );
        }
        let map = store.export_ready_map();
        let snapshot = &map["s"];
        assert_eq!(snapshot.entries.len(), 2);
        assert_eq!(snapshot.entries[0]["id"], "a1");
        assert_eq!(snapshot.entries[1]["id"], "a2");
        assert_eq!(snapshot.messages.len(), 2);
        // Array separators are ignored by the incremental estimate.
        assert_eq!(
            snapshot.estimated_bytes,
            serde_json::to_vec(snapshot.messages.as_ref())
                .unwrap()
                .len()
                + serde_json::to_vec(snapshot.entries.as_ref()).unwrap().len()
                - 2,
        );
    }

    #[test]
    fn turn_zero_entry_appended_and_message_end_populate_real_entry_ids_in_either_order() {
        let user_msg = json!({
            "role": "user",
            "timestamp": 1000,
            "clientMessageId": "cm-1",
            "content": [{"type": "text", "text": "你好"}]
        });
        let asst_msg = json!({
            "role": "assistant",
            "timestamp": 1200,
            "stopReason": "stop",
            "content": [{"type": "text", "text": "你好，有什么可以帮你的？"}]
        });
        let user_entry = json!({
            "id": "u-real-1",
            "parentId": null,
            "type": "message",
            "message": user_msg
        });
        let asst_entry = json!({
            "id": "a-real-1",
            "parentId": "u-real-1",
            "type": "message",
            "message": asst_msg
        });

        // Order A: `message_end` arrives before `entry_appended` on a brand-new Turn 0 session (`entries: []`).
        let mut store_a = SessionStore::default();
        let g_a = store_a.begin_loading_if_absent("s0").unwrap();
        assert!(matches!(
            store_a.finish_loading_snapshot(
                "s0",
                g_a,
                json!({"id": "s0", "eventCursor": "ep:1", "messages": [], "entries": []}),
            ),
            FinishLoadingOutcome::Installed(_)
        ));
        store_a.apply_session_event(
            "s0",
            Some(("ep".into(), 2)),
            json!({"type": "message_end", "message": user_msg}),
            128,
        );
        store_a.apply_session_event(
            "s0",
            Some(("ep".into(), 3)),
            json!({"type": "message_end", "message": asst_msg}),
            128,
        );
        let mid_a = store_a.export_ready_map()["s0"].clone();
        assert_eq!(mid_a.entries.len(), 2);
        assert!(
            mid_a.entries[0]["id"]
                .as_str()
                .unwrap()
                .starts_with("stream-user-")
        );

        store_a.apply_session_event(
            "s0",
            Some(("ep".into(), 4)),
            json!({"type": "entry_appended", "entry": user_entry}),
            128,
        );
        store_a.apply_session_event(
            "s0",
            Some(("ep".into(), 5)),
            json!({"type": "entry_appended", "entry": asst_entry}),
            128,
        );
        let final_a = store_a.export_ready_map()["s0"].clone();
        assert_eq!(final_a.leaf_id.as_deref(), Some("a-real-1"));
        assert_eq!(final_a.messages.len(), 2);
        assert_eq!(final_a.entries.len(), 2);
        assert_eq!(final_a.entries[0]["id"], "u-real-1");
        assert_eq!(final_a.entries[1]["id"], "a-real-1");
        assert_eq!(final_a.entries[1]["parentId"], "u-real-1");

        // Order B: `entry_appended` arrives before `message_end` on a brand-new Turn 0 session (`entries: []`).
        let mut store_b = SessionStore::default();
        let g_b = store_b.begin_loading_if_absent("s0").unwrap();
        assert!(matches!(
            store_b.finish_loading_snapshot(
                "s0",
                g_b,
                json!({"id": "s0", "eventCursor": "ep:1", "messages": [], "entries": []}),
            ),
            FinishLoadingOutcome::Installed(_)
        ));
        store_b.apply_session_event(
            "s0",
            Some(("ep".into(), 2)),
            json!({"type": "entry_appended", "entry": user_entry}),
            128,
        );
        store_b.apply_session_event(
            "s0",
            Some(("ep".into(), 3)),
            json!({"type": "message_end", "message": user_msg}),
            128,
        );
        store_b.apply_session_event(
            "s0",
            Some(("ep".into(), 4)),
            json!({"type": "entry_appended", "entry": asst_entry}),
            128,
        );
        store_b.apply_session_event(
            "s0",
            Some(("ep".into(), 5)),
            json!({"type": "message_end", "message": asst_msg}),
            128,
        );
        let final_b = store_b.export_ready_map()["s0"].clone();
        assert_eq!(final_b.leaf_id.as_deref(), Some("a-real-1"));
        assert_eq!(final_b.messages.len(), 2);
        assert_eq!(final_b.entries.len(), 2);
        assert_eq!(final_b.entries[0]["id"], "u-real-1");
        assert_eq!(final_b.entries[1]["id"], "a-real-1");
        assert_eq!(final_b.entries[1]["parentId"], "u-real-1");
    }

    #[test]
    fn auto_retry_keeps_turn_running_timer_monotonic_and_clears_on_end() {
        let mut store = SessionStore::default();
        let load_gen = store.begin_loading_if_absent("s-retry").unwrap();
        assert!(matches!(
            store.finish_loading_snapshot(
                "s-retry",
                load_gen,
                json!({"id": "s-retry", "eventCursor": "ep:1", "messages": [], "entries": []}),
            ),
            FinishLoadingOutcome::Installed(_)
        ));

        store.apply_session_event(
            "s-retry",
            Some(("ep".into(), 2)),
            json!({"type": "agent_start"}),
            64,
        );
        let started_ms = store.export_ready_map()["s-retry"]
            .active_turn_started_ms
            .expect("turn start timestamp");

        // Retryable failure emits agent_end(willRetry: true) + auto_retry_start.
        store.apply_session_event(
            "s-retry",
            Some(("ep".into(), 3)),
            json!({"type": "agent_end", "messages": [], "willRetry": true}),
            64,
        );
        store.apply_session_event(
            "s-retry",
            Some(("ep".into(), 4)),
            json!({
                "type": "auto_retry_start",
                "attempt": 1,
                "maxAttempts": 3,
                "delayMs": 2000,
                "errorMessage": "HTTP 429: Resource exhausted",
                "provider": "google-vertex",
                "scheduledAt": started_ms + 500
            }),
            128,
        );
        let waiting = store.export_ready_map()["s-retry"].clone();
        assert!(waiting.running);
        assert_eq!(waiting.active_turn_started_ms, Some(started_ms));
        let retry = waiting.auto_retry.as_ref().expect("auto_retry present");
        assert_eq!(retry.attempt, 1);
        assert_eq!(retry.max_attempts, 3);
        assert_eq!(retry.delay_ms, 2000);
        assert!(!retry.in_flight);

        // Next attempt starts -> timer stays monotonic, retry switches to in_flight.
        store.apply_session_event(
            "s-retry",
            Some(("ep".into(), 5)),
            json!({"type": "agent_start"}),
            64,
        );
        let retrying = store.export_ready_map()["s-retry"].clone();
        assert!(retrying.running);
        assert_eq!(retrying.active_turn_started_ms, Some(started_ms));
        assert!(retrying.auto_retry.as_ref().unwrap().in_flight);

        // Retries exhausted -> clears auto_retry and running.
        store.apply_session_event(
            "s-retry",
            Some(("ep".into(), 6)),
            json!({"type": "agent_end", "messages": [], "willRetry": false}),
            64,
        );
        store.apply_session_event(
            "s-retry",
            Some(("ep".into(), 7)),
            json!({"type": "auto_retry_end", "success": false, "attempt": 3}),
            64,
        );
        let settled = store.export_ready_map()["s-retry"].clone();
        assert!(!settled.running);
        assert!(settled.active_turn_started_ms.is_none());
        assert!(settled.auto_retry.is_none());
    }

    #[test]
    fn reused_tool_call_id_keeps_separate_live_and_persisted_results_per_turn() {
        let result = |timestamp| {
            json!({"role": "toolResult", "toolName": "runbook",
            "toolCallId": "reused", "timestamp": timestamp})
        };
        let first = result(100);
        let second = result(200);
        let mut messages = Arc::new(vec![first.clone()]);
        let mut entries = Arc::new(vec![
            json!({"id": "first", "parentId": "a1", "message": first}),
        ]);

        upsert_message(&mut messages, second.clone());
        upsert_entry_message(&mut entries, second.clone());
        upsert_persisted_entry(
            &mut entries,
            json!({"id": "second", "parentId": "a2", "message": second}),
        );
        upsert_message(&mut messages, second);

        assert_eq!(messages.as_slice(), [first, result(200)]);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["id"], "first");
        assert_eq!(entries[1]["id"], "second");
    }

    #[test]
    fn runbook_execution_upsert_does_not_regress_terminal_status() {
        let mut store = SessionStore::default();
        let g = store.begin_loading_if_absent("s-rb").unwrap();
        store.finish_loading_snapshot("s-rb", g, json!({"id": "s-rb"}));

        let running = crate::state::RunbookExecutionDto {
            run_id: "run-1".into(),
            runbook_id: "rb-1".into(),
            version: 1,
            step_index: 0,
            entry_id: Some("e1".into()),
            tool_call_id: Some("c1".into()),
            shell: "powershell".into(),
            command: "Write-Output ok".into(),
            status: "running".into(),
            exit_code: None,
            duration_ms: 0,
            started_at: "2026-12-08T10:00:00Z".into(),
            finished_at: String::new(),
            output: String::new(),
            truncated: false,
            full_output_path: None,
            error_summary: None,
            status_note: None,
        };
        assert!(store.upsert_runbook_execution("s-rb", running.clone()));
        assert_eq!(store.export_ready_map()["s-rb"].runbook_executions.len(), 1);
        assert!(running.matches_card("e1", "c1", Some("rb-1"), Some(1)));
        assert!(!running.matches_card("other-entry", "c1", Some("rb-1"), Some(1)));
        assert!(!running.matches_card("e1", "other-call", Some("rb-1"), Some(1)));
        assert!(!running.matches_card("e1", "c1", Some("other-plan"), Some(1)));
        assert!(!running.matches_card("e1", "c1", Some("rb-1"), Some(2)));
        assert!(store.apply_session_event(
            "s-rb",
            Some(("ep".into(), 1)),
            json!({"type": "runbook_exec_update", "runId": "run-1", "output": "preview"}),
            64,
        ));
        assert!(!store.upsert_runbook_execution("s-rb", running.clone()));
        assert_eq!(
            store.export_ready_map()["s-rb"].runbook_executions[0].output,
            "preview"
        );

        let mut succeeded = running.clone();
        succeeded.status = "succeeded".into();
        succeeded.exit_code = Some(0);
        succeeded.output = "ok".into();
        assert!(store.apply_session_event(
            "s-rb",
            Some(("ep".into(), 2)),
            json!({"type": "runbook_exec_end", "execution": succeeded}),
            128,
        ));
        assert_eq!(
            store.export_ready_map()["s-rb"].runbook_executions[0].status,
            "succeeded"
        );

        // Out-of-order HTTP/SSE `running` or `runbook_exec_update` must never clobber terminal state.
        assert!(!store.upsert_runbook_execution("s-rb", running));
        store.apply_session_event(
            "s-rb",
            Some(("ep".into(), 3)),
            json!({"type": "runbook_exec_update", "runId": "run-1", "output": "stale"}),
            64,
        );
        let final_exec = &store.export_ready_map()["s-rb"].runbook_executions[0];
        assert_eq!(final_exec.status, "succeeded");
        assert_eq!(final_exec.output, "ok");
    }

    #[test]
    fn seed_active_turn_started_ms_anchors_running_turn_to_earlier_submit_time() {
        let mut store = SessionStore::default();
        let g = store.begin_loading_if_absent("s-time").unwrap();
        store.finish_loading_snapshot("s-time", g, json!({"id": "s-time", "running": false}));

        // Idle session must ignore seed
        assert!(!store.seed_active_turn_started_ms("s-time", 1_000));

        // Once SSE `agent_start` marks session running, seeding with an earlier local send timestamp succeeds
        assert!(store.apply_session_event(
            "s-time",
            Some(("ep".into(), 1)),
            json!({"type": "agent_start"}),
            64,
        ));
        let sse_ts = store.export_ready_map()["s-time"]
            .active_turn_started_ms
            .expect("agent_start sets active_turn_started_ms");
        let earlier = sse_ts.saturating_sub(1_200);
        assert!(store.seed_active_turn_started_ms("s-time", earlier));
        assert_eq!(
            store.export_ready_map()["s-time"].active_turn_started_ms,
            Some(earlier)
        );
        // A later timestamp must not overwrite the earlier anchor
        assert!(!store.seed_active_turn_started_ms("s-time", sse_ts));
        assert_eq!(
            store.export_ready_map()["s-time"].active_turn_started_ms,
            Some(earlier)
        );
    }

    #[test]
    fn bitlocker_requests_changed_accepts_lower_revision_on_new_epoch() {
        let mut store = SessionStore::default();
        let g = store.begin_loading_if_absent("s-bl").unwrap();
        store.finish_loading_snapshot(
            "s-bl",
            g,
            json!({
                "id": "s-bl",
                "bitlocker": {
                    "epoch": "epoch-1",
                    "revision": 5,
                    "requests": [{"requestId": "req-old", "kind": "password"}]
                }
            }),
        );

        // Same epoch with lower revision is ignored.
        store.apply_session_event(
            "s-bl",
            Some(("ep".into(), 1)),
            json!({
                "type": "bitlocker_requests_changed",
                "bitlocker": {
                    "epoch": "epoch-1",
                    "revision": 3,
                    "requests": []
                }
            }),
            64,
        );
        assert_eq!(
            store.export_ready_map()["s-bl"].bitlocker.as_ref().unwrap()["revision"],
            5
        );

        // New epoch with lower revision (e.g., server restart resetting counter to 1) is accepted.
        store.apply_session_event(
            "s-bl",
            Some(("ep".into(), 2)),
            json!({
                "type": "bitlocker_requests_changed",
                "bitlocker": {
                    "epoch": "epoch-2",
                    "revision": 1,
                    "requests": [{"requestId": "req-new", "kind": "decrypt"}]
                }
            }),
            64,
        );
        let bl = store.export_ready_map()["s-bl"].bitlocker.clone().unwrap();
        assert_eq!(bl["epoch"], "epoch-2");
        assert_eq!(bl["revision"], 1);
        assert_eq!(bl["requests"][0]["requestId"], "req-new");
    }

    #[test]
    fn context_usage_updated_sse_updates_in_place_and_blocks_stale_http_revision() {
        let mut store = SessionStore::default();
        let generation = store.begin_loading_if_absent("s-live").unwrap();
        store.finish_loading_snapshot(
            "s-live",
            generation,
            json!({
                "id": "s-live",
                "eventCursor": "ep:1",
                "usageRevision": 2,
                "contextUsage": { "tokens": 1000, "contextWindow": 100000, "percent": 1.0, "source": "exact" },
                "usage": { "cacheHitRate": 0.5 },
                "messages": [],
                "entries": [],
                "running": true,
            }),
        );

        assert!(store.apply_session_event(
            "s-live",
            Some(("ep".into(), 2)),
            json!({
                "type": "context_usage_updated",
                "revision": 5,
                "sessionId": "s-live",
                "leafId": "leaf-5",
                "contextUsage": { "tokens": 2450, "contextWindow": 100000, "percent": 2.45, "source": "hybrid" },
                "usage": { "cacheHitRate": 0.75 },
            }),
            128,
        ));
        let snap = store.export_ready_map()["s-live"].clone();
        assert_eq!(snap.leaf_id.as_deref(), Some("leaf-5"));
        assert_eq!(snap.context_usage.as_ref().unwrap()["tokens"], 2450);
        assert_eq!(snap.context_usage.as_ref().unwrap()["source"], "hybrid");
        assert_eq!(snap.usage.as_ref().unwrap()["cacheHitRate"], 0.75);

        // Stale HTTP response (revision 3 < 5) must NOT overwrite the newer SSE live occupancy,
        // yet MUST still merge `sessionTotals` when leaf matches so cumulative totals are never lost.
        assert!(!store.apply_session_usage_with_revision(
            "s-live",
            generation,
            3,
            Some(Some("leaf-5")),
            Some(json!({ "tokens": 1200, "contextWindow": 100000, "percent": 1.2 })),
            Some(json!({ "cacheHitRate": 0.5 })),
        ));
        assert!(store.apply_session_usage_with_revision(
            "s-live",
            generation,
            4,
            Some(Some("leaf-5")),
            Some(json!({ "tokens": 1800, "contextWindow": 100000, "percent": 1.8 })),
            Some(json!({
                "cacheHitRate": 0.6,
                "sessionTotals": { "totalTokens": 9900, "compactionCount": 1 }
            })),
        ));
        let merged = store.export_ready_map()["s-live"].clone();
        assert_eq!(merged.context_usage.as_ref().unwrap()["tokens"], 2450);
        assert_eq!(merged.usage.as_ref().unwrap()["cacheHitRate"], 0.75);
        assert_eq!(
            merged.usage.as_ref().unwrap()["sessionTotals"]["totalTokens"],
            9900
        );

        // Switching to a different branch via SSE invalidates stale branch sessionTotals.
        assert!(store.apply_session_event(
            "s-live",
            Some(("ep".into(), 3)),
            json!({
                "type": "context_usage_updated",
                "revision": 6,
                "sessionId": "s-live",
                "leafId": "leaf-branch-b",
                "contextUsage": { "tokens": 900, "contextWindow": 100000, "percent": 0.9, "source": "exact" },
                "usage": { "cacheHitRate": 0.2 },
            }),
            128,
        ));
        let switched = store.export_ready_map()["s-live"].clone();
        assert_eq!(switched.leaf_id.as_deref(), Some("leaf-branch-b"));
        assert!(
            switched
                .usage
                .as_ref()
                .unwrap()
                .get("sessionTotals")
                .is_none()
        );

        // Late HTTP totals from old leaf must be ignored on the new branch.
        assert!(!store.apply_session_usage_with_revision(
            "s-live",
            generation,
            5,
            Some(Some("leaf-5")),
            Some(json!({ "tokens": 2450, "contextWindow": 100000, "percent": 2.45 })),
            Some(json!({
                "cacheHitRate": 0.75,
                "sessionTotals": { "totalTokens": 9900, "compactionCount": 1 }
            })),
        ));
        assert!(
            store.export_ready_map()["s-live"]
                .usage
                .as_ref()
                .unwrap()
                .get("sessionTotals")
                .is_none()
        );

        // R4-P1-03: Install totals on branch B, then switch to empty root (explicit leafId: null).
        // Empty root must NOT be treated as a wildcard; branch B totals must be invalidated.
        assert!(store.apply_session_usage_with_revision(
            "s-live",
            generation,
            6,
            Some(Some("leaf-branch-b")),
            Some(json!({ "tokens": 900, "contextWindow": 100000, "percent": 0.9 })),
            Some(json!({
                "cacheHitRate": 0.2,
                "sessionTotals": { "totalTokens": 1200, "compactionCount": 0 }
            })),
        ));
        assert!(store.apply_session_event(
            "s-live",
            Some(("ep".into(), 4)),
            json!({
                "type": "context_usage_updated",
                "revision": 7,
                "sessionId": "s-live",
                "leafId": null,
                "contextUsage": { "tokens": 0, "contextWindow": 100000, "percent": 0.0, "source": "exact" },
                "usage": { "cacheHitRate": null },
            }),
            128,
        ));
        let empty_root = store.export_ready_map()["s-live"].clone();
        assert_eq!(empty_root.leaf_id, None);
        assert!(
            empty_root
                .usage
                .as_ref()
                .unwrap()
                .get("sessionTotals")
                .is_none(),
            "switching to empty root (null leafId) must invalidate old branch totals"
        );

        // R4-P1-03: Branch jump where entry_appended(C) arrives BEFORE context_usage_updated(C).
        assert!(store.apply_session_usage_with_revision(
            "s-live",
            generation,
            7,
            Some(None),
            Some(json!({ "tokens": 0, "contextWindow": 100000, "percent": 0.0 })),
            Some(json!({
                "cacheHitRate": null,
                "sessionTotals": { "totalTokens": 0, "compactionCount": 0 }
            })),
        ));
        assert!(store.apply_session_event(
            "s-live",
            Some(("ep".into(), 5)),
            json!({
                "type": "entry_appended",
                "entry": {
                    "id": "leaf-branch-c",
                    "parentId": "leaf-branch-b",
                    "type": "message",
                    "timestamp": "2026-12-20T00:00:00Z",
                    "message": { "role": "user", "content": "branch c", "timestamp": 100 }
                }
            }),
            128,
        ));
        assert!(
            store.export_ready_map()["s-live"]
                .usage
                .as_ref()
                .unwrap()
                .get("sessionTotals")
                .is_none(),
            "entry_appended on another branch must invalidate stale totals immediately"
        );
        assert!(store.apply_session_event(
            "s-live",
            Some(("ep".into(), 6)),
            json!({
                "type": "context_usage_updated",
                "revision": 8,
                "sessionId": "s-live",
                "leafId": "leaf-branch-c",
                "contextUsage": { "tokens": 500, "contextWindow": 100000, "percent": 0.5, "source": "exact" },
                "usage": { "cacheHitRate": 0.4 },
            }),
            128,
        ));
        assert!(
            store.export_ready_map()["s-live"]
                .usage
                .as_ref()
                .unwrap()
                .get("sessionTotals")
                .is_none(),
            "subsequent same-leaf SSE after entry_appended branch jump must not resurrect stale totals"
        );
    }
}
