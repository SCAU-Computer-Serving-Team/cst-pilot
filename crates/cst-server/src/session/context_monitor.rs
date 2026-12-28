use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use pi_agent::{AgentMessage, AgentToolResult};
use pi_ai::{AssistantMessageEvent, UserContentBlock};
use pi_session::{
    AgentSession, AgentSessionEvent, ContextUsageSource, LiveContextUsage, SessionEntry,
    SessionProjection, live_context_usage_for_branch_with_options,
};
use serde_json::json;
use tokio::task::JoinHandle;

use crate::session::events::SessionEvents;
use crate::session::usage::{SessionUsagePayload, SessionUsageSummary, compute_branch_usage};

const STREAM_THROTTLE_INTERVAL: Duration = Duration::from_millis(350);
const STREAM_MIN_TOKEN_DELTA: u64 = 16;
const STREAM_MIN_PERCENT_DELTA: f64 = 0.05;
const ESTIMATED_IMAGE_BYTES: usize = 4800;

#[derive(Debug, Default)]
struct MonitorState {
    leaf_id: Option<String>,
    base_context: Option<LiveContextUsage>,
    usage: SessionUsageSummary,
    streaming_assistant_chars: usize,
    streaming_tool_chars: HashMap<String, usize>,
    last_published_at: Option<Instant>,
    last_published_leaf: Option<String>,
    last_published_context: Option<LiveContextUsage>,
    last_published_usage: Option<SessionUsageSummary>,
    pending_timer: Option<JoinHandle<()>>,
}

impl MonitorState {
    fn streaming_delta_tokens(&self) -> u64 {
        let tool_chars: usize = self.streaming_tool_chars.values().copied().sum();
        let total_chars = self.streaming_assistant_chars.saturating_add(tool_chars);
        (total_chars as u64).div_ceil(4)
    }

    fn effective_context(&self) -> Option<LiveContextUsage> {
        let base = self.base_context.as_ref()?;
        if base.context_window == 0 {
            return None;
        }
        let delta = self.streaming_delta_tokens();
        let tokens = base.tokens.saturating_add(delta);
        let source = if delta > 0 && base.source == ContextUsageSource::Exact {
            ContextUsageSource::Hybrid
        } else {
            base.source
        };
        let mut breakdown = base.breakdown.clone();
        breakdown.streaming_delta = delta;
        Some(LiveContextUsage {
            tokens,
            context_window: base.context_window,
            percent: (tokens as f64 / base.context_window as f64) * 100.0,
            source,
            streaming_delta_tokens: delta,
            breakdown,
        })
    }

    fn cancel_timer(&mut self) {
        if let Some(handle) = self.pending_timer.take() {
            handle.abort();
        }
    }
}

/// Per-session live context monitor.
///
/// Tracks persisted branch capacity and in-flight streaming deltas, pushing
/// single-hop `context_usage_updated` SSE events immediately on discrete
/// session mutations and throttled (~350ms) during streaming output.
pub struct ContextMonitor {
    session_id: String,
    skills_root: PathBuf,
    session_cwd: PathBuf,
    revision: AtomicU64,
    closed: AtomicBool,
    inner: Mutex<MonitorState>,
}

fn verified_live_context(
    branch: &[SessionEntry],
    projection: Option<SessionProjection>,
    context_window: u64,
    skills_root: &Path,
    session_cwd: &Path,
) -> Option<LiveContextUsage> {
    let mut proj = projection?;
    cst_kit::image_context::expand_image_env_contexts(branch, &mut proj.messages);
    let empty_hooks = HashMap::new();
    live_context_usage_for_branch_with_options(
        &proj,
        branch,
        context_window,
        0,
        Some(&empty_hooks),
        Some(skills_root),
        Some(session_cwd),
    )
}

impl ContextMonitor {
    pub fn new(session_id: String, session: &AgentSession, skills_root: PathBuf) -> Arc<Self> {
        let session_cwd = session.with_session_manager(|sm| PathBuf::from(sm.get_cwd().to_owned()));
        let mut initial = MonitorState::default();
        session.with_live_context_projection(|leaf, branch, projection, window| {
            initial.leaf_id = leaf.map(str::to_owned);
            initial.base_context =
                verified_live_context(&branch, projection, window, &skills_root, &session_cwd);
            initial.usage = compute_branch_usage(&branch);
        });
        Arc::new(Self {
            session_id,
            skills_root,
            session_cwd,
            revision: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            inner: Mutex::new(initial),
        })
    }

    pub fn current_revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    pub fn current_payload(&self, session: &AgentSession) -> SessionUsagePayload {
        let mut guard = self.inner.lock().expect("context_monitor lock");
        session.with_live_context_projection(|leaf, branch, projection, window| {
            guard.leaf_id = leaf.map(str::to_owned);
            guard.base_context = verified_live_context(
                &branch,
                projection,
                window,
                &self.skills_root,
                &self.session_cwd,
            );
            guard.usage = compute_branch_usage(&branch);
        });
        let context_usage = guard.effective_context();
        SessionUsagePayload {
            revision: self.current_revision(),
            session_id: self.session_id.clone(),
            leaf_id: guard.leaf_id.clone(),
            context_usage,
            usage: guard.usage.clone(),
            session_totals: None,
        }
    }

    pub fn snapshot_fields(
        &self,
        session: &AgentSession,
    ) -> (
        Option<String>,
        Vec<SessionEntry>,
        Option<LiveContextUsage>,
        SessionUsageSummary,
        u64,
    ) {
        let mut guard = self.inner.lock().expect("context_monitor lock");
        let (leaf_id, branch, base_ctx) =
            session.with_live_context_projection(|leaf, branch, projection, window| {
                let ctx = verified_live_context(
                    &branch,
                    projection,
                    window,
                    &self.skills_root,
                    &self.session_cwd,
                );
                (leaf.map(str::to_owned), branch, ctx)
            });
        let usage = compute_branch_usage(&branch);
        guard.leaf_id = leaf_id.clone();
        guard.base_context = base_ctx;
        guard.usage = usage.clone();
        let context_usage = guard.effective_context();
        (
            leaf_id,
            branch,
            context_usage,
            usage,
            self.current_revision(),
        )
    }

    pub fn on_session_event(
        self: &Arc<Self>,
        event: &AgentSessionEvent,
        session: &AgentSession,
        events: &SessionEvents,
    ) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        match event {
            AgentSessionEvent::MessageStart {
                message: AgentMessage::Assistant(_),
            } => {
                let mut guard = self.inner.lock().expect("context_monitor lock");
                guard.streaming_assistant_chars = 0;
            }
            AgentSessionEvent::MessageUpdate {
                assistant_message_event,
                ..
            } => {
                let added = assistant_event_delta_chars(assistant_message_event);
                if added == 0 {
                    return;
                }
                {
                    let mut guard = self.inner.lock().expect("context_monitor lock");
                    guard.streaming_assistant_chars =
                        guard.streaming_assistant_chars.saturating_add(added);
                }
                self.schedule_or_publish_streaming(events);
            }
            AgentSessionEvent::ToolExecutionUpdate {
                tool_call_id,
                partial_result,
                ..
            } => {
                let chars = estimate_tool_result_chars(partial_result);
                let changed = {
                    let mut guard = self.inner.lock().expect("context_monitor lock");
                    guard
                        .streaming_tool_chars
                        .insert(tool_call_id.clone(), chars)
                        != Some(chars)
                };
                if changed {
                    self.schedule_or_publish_streaming(events);
                }
            }
            AgentSessionEvent::ToolExecutionEnd { tool_call_id, .. } => {
                {
                    let mut guard = self.inner.lock().expect("context_monitor lock");
                    guard.streaming_tool_chars.remove(tool_call_id);
                }
                self.refresh_and_publish(session, events);
            }
            AgentSessionEvent::MessageEnd { message } => {
                if matches!(message, AgentMessage::Assistant(_)) {
                    let mut guard = self.inner.lock().expect("context_monitor lock");
                    guard.streaming_assistant_chars = 0;
                }
                self.refresh_and_publish(session, events);
            }
            AgentSessionEvent::EntryAppended { .. } | AgentSessionEvent::CompactionEnd { .. } => {
                self.refresh_and_publish(session, events);
            }
            AgentSessionEvent::AgentEnd { .. } | AgentSessionEvent::AgentSettled { .. } => {
                {
                    let mut guard = self.inner.lock().expect("context_monitor lock");
                    guard.streaming_assistant_chars = 0;
                    guard.streaming_tool_chars.clear();
                }
                self.refresh_and_publish(session, events);
            }
            _ => {}
        }
    }

    /// Recomputes base branch context from `AgentSession` and publishes an immediate
    /// `context_usage_updated` event when state changed.
    pub fn refresh_and_publish(&self, session: &AgentSession, events: &SessionEvents) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        let payload_to_emit = {
            let mut guard = self.inner.lock().expect("context_monitor lock");
            guard.cancel_timer();
            session.with_live_context_projection(|leaf, branch, projection, window| {
                guard.leaf_id = leaf.map(str::to_owned);
                guard.base_context = verified_live_context(
                    &branch,
                    projection,
                    window,
                    &self.skills_root,
                    &self.session_cwd,
                );
                guard.usage = compute_branch_usage(&branch);
            });
            let context_usage = guard.effective_context();
            let unchanged = guard.last_published_at.is_some()
                && guard.last_published_leaf == guard.leaf_id
                && guard.last_published_context == context_usage
                && guard.last_published_usage.as_ref() == Some(&guard.usage);
            if unchanged {
                None
            } else {
                let rev = self.revision.fetch_add(1, Ordering::SeqCst) + 1;
                guard.last_published_at = Some(Instant::now());
                guard.last_published_leaf = guard.leaf_id.clone();
                guard.last_published_context = context_usage.clone();
                guard.last_published_usage = Some(guard.usage.clone());
                Some(SessionUsagePayload {
                    revision: rev,
                    session_id: self.session_id.clone(),
                    leaf_id: guard.leaf_id.clone(),
                    context_usage,
                    usage: guard.usage.clone(),
                    session_totals: None,
                })
            }
        };
        if let Some(payload) = payload_to_emit {
            publish_usage_event(events, &payload);
        }
    }

    fn schedule_or_publish_streaming(self: &Arc<Self>, events: &SessionEvents) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        let now = Instant::now();
        let mut emit_now: Option<SessionUsagePayload> = None;
        let mut arm_delay: Option<Duration> = None;
        {
            let mut guard = self.inner.lock().expect("context_monitor lock");
            let Some(context_usage) = guard.effective_context() else {
                return;
            };
            let prev = guard.last_published_context.as_ref();
            let token_diff = prev
                .map(|p| context_usage.tokens.abs_diff(p.tokens))
                .unwrap_or(context_usage.tokens);
            let pct_diff = prev
                .map(|p| (context_usage.percent - p.percent).abs())
                .unwrap_or(context_usage.percent);
            if prev == Some(&context_usage) {
                return;
            }
            let elapsed = guard
                .last_published_at
                .map(|t| now.saturating_duration_since(t));
            let window_ready = elapsed.is_none_or(|d| d >= STREAM_THROTTLE_INTERVAL);
            let significant =
                token_diff >= STREAM_MIN_TOKEN_DELTA || pct_diff >= STREAM_MIN_PERCENT_DELTA;
            if window_ready && significant {
                guard.cancel_timer();
                let rev = self.revision.fetch_add(1, Ordering::SeqCst) + 1;
                guard.last_published_at = Some(now);
                guard.last_published_leaf = guard.leaf_id.clone();
                guard.last_published_context = Some(context_usage.clone());
                guard.last_published_usage = Some(guard.usage.clone());
                emit_now = Some(SessionUsagePayload {
                    revision: rev,
                    session_id: self.session_id.clone(),
                    leaf_id: guard.leaf_id.clone(),
                    context_usage: Some(context_usage),
                    usage: guard.usage.clone(),
                    session_totals: None,
                });
            } else if guard.pending_timer.is_none() {
                let remaining = match elapsed {
                    Some(d) if d < STREAM_THROTTLE_INTERVAL => STREAM_THROTTLE_INTERVAL - d,
                    _ => STREAM_THROTTLE_INTERVAL,
                };
                arm_delay = Some(remaining);
            }
        }

        if let Some(payload) = emit_now {
            publish_usage_event(events, &payload);
            return;
        }
        if let Some(delay) = arm_delay
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let weak: Weak<ContextMonitor> = Arc::downgrade(self);
            let events_clone = events.clone();
            let task = handle.spawn(async move {
                tokio::time::sleep(delay).await;
                if let Some(monitor) = weak.upgrade() {
                    monitor.flush_trailing_streaming(&events_clone);
                }
            });
            let mut guard = self.inner.lock().expect("context_monitor lock");
            if guard.pending_timer.is_none() && !self.closed.load(Ordering::SeqCst) {
                guard.pending_timer = Some(task);
            } else {
                task.abort();
            }
        }
    }

    fn flush_trailing_streaming(&self, events: &SessionEvents) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        let emit = {
            let mut guard = self.inner.lock().expect("context_monitor lock");
            guard.pending_timer = None;
            let Some(context_usage) = guard.effective_context() else {
                return;
            };
            if guard.last_published_context.as_ref() == Some(&context_usage) {
                None
            } else {
                let rev = self.revision.fetch_add(1, Ordering::SeqCst) + 1;
                guard.last_published_at = Some(Instant::now());
                guard.last_published_leaf = guard.leaf_id.clone();
                guard.last_published_context = Some(context_usage.clone());
                guard.last_published_usage = Some(guard.usage.clone());
                Some(SessionUsagePayload {
                    revision: rev,
                    session_id: self.session_id.clone(),
                    leaf_id: guard.leaf_id.clone(),
                    context_usage: Some(context_usage),
                    usage: guard.usage.clone(),
                    session_totals: None,
                })
            }
        };
        if let Some(payload) = emit {
            publish_usage_event(events, &payload);
        }
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.inner.lock() {
            guard.cancel_timer();
        }
    }
}

fn publish_usage_event(events: &SessionEvents, payload: &SessionUsagePayload) {
    events.publish(
        "session",
        &json!({
            "type": "context_usage_updated",
            "revision": payload.revision,
            "sessionId": payload.session_id,
            "leafId": payload.leaf_id,
            "contextUsage": payload.context_usage,
            "usage": payload.usage,
        }),
    );
}

fn assistant_event_delta_chars(ev: &AssistantMessageEvent) -> usize {
    match ev {
        AssistantMessageEvent::TextDelta { delta, .. }
        | AssistantMessageEvent::ThinkingDelta { delta, .. }
        | AssistantMessageEvent::ToolCallDelta { delta, .. } => delta.len(),
        _ => 0,
    }
}

fn estimate_tool_result_chars(result: &AgentToolResult) -> usize {
    let mut chars = 0usize;
    for block in &result.content {
        match block {
            UserContentBlock::Text(t) => chars = chars.saturating_add(t.text.len()),
            UserContentBlock::Image(_) => chars = chars.saturating_add(ESTIMATED_IMAGE_BYTES),
        }
    }
    chars
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_delta_rounds_up_bytes_div_four_and_clears_on_zero() {
        let mut st = MonitorState::default();
        assert_eq!(st.streaming_delta_tokens(), 0);
        st.streaming_assistant_chars = 1;
        assert_eq!(st.streaming_delta_tokens(), 1);
        st.streaming_assistant_chars = 400;
        st.streaming_tool_chars.insert("tc-1".into(), 200);
        assert_eq!(st.streaming_delta_tokens(), 150);
    }

    #[test]
    fn effective_context_upgrades_exact_to_hybrid_during_streaming() {
        let mut st = MonitorState {
            base_context: Some(LiveContextUsage {
                tokens: 1000,
                context_window: 10_000,
                percent: 10.0,
                source: ContextUsageSource::Exact,
                streaming_delta_tokens: 0,
                breakdown: Default::default(),
            }),
            ..MonitorState::default()
        };
        assert_eq!(
            st.effective_context().unwrap().source,
            ContextUsageSource::Exact
        );
        st.streaming_assistant_chars = 400;
        let live = st.effective_context().unwrap();
        assert_eq!(live.tokens, 1100);
        assert_eq!(live.source, ContextUsageSource::Hybrid);
        assert_eq!(live.streaming_delta_tokens, 100);
        assert_eq!(live.breakdown.streaming_delta, 100);
        assert!((live.percent - 11.0).abs() < 1e-9);
    }
}
