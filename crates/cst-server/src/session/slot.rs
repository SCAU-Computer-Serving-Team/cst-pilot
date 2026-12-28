use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use cst_kit::HostedSession;
use pi_agent::{AgentMessage, BoxFuture};
use pi_ai::{ImageContent, StopReason};
use pi_session::{
    AgentSession, AgentSessionEvent, InputSource, PromptOptions, SessionEntry,
    parse_iso_timestamp_ms,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::discovery::SessionOwnerLock;
use crate::session::attachments::{ImageRef, ImageStore};
use crate::session::context_monitor::ContextMonitor;
use crate::session::decorators::{MessageDecorators, is_browser_visible_message};
use crate::session::events::{SessionEvents, sanitize_browser_json_in_place};
use crate::session::inbox::{InboxError, InboxExecutor, SessionInbox};
use crate::session::interactions::{BitLockerSessionBridge, ServerUiBridge};
use crate::session::runbook_exec::{
    PlanStepCoordinator, RunbookExecRegistry, build_runbook_executions_snapshot,
};
use crate::session::search_index::SessionSearchIndex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompactSessionError {
    AlreadyCompacted(String),
    NothingToCompact(String),
    Busy(String),
    Failed(String),
}

impl CompactSessionError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::AlreadyCompacted(_) => "already_compacted",
            Self::NothingToCompact(_) => "nothing_to_compact",
            Self::Busy(_) => "conflict",
            Self::Failed(_) => "invalid_request",
        }
    }

    pub fn status_code(&self) -> u16 {
        match self {
            Self::AlreadyCompacted(_) | Self::NothingToCompact(_) | Self::Busy(_) => 409,
            Self::Failed(_) => 400,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::AlreadyCompacted(m)
            | Self::NothingToCompact(m)
            | Self::Busy(m)
            | Self::Failed(m) => m.as_str(),
        }
    }
}

#[derive(Clone)]
struct SlotInboxExecutor {
    session_id: String,
    hosted: Arc<HostedSession>,
    decorators: MessageDecorators,
    images: ImageStore,
    global_events: SessionEvents,
    invalid_auth: Arc<Mutex<BTreeSet<String>>>,
}

struct AttemptListener(Option<Box<dyn FnOnce() + Send + Sync>>);

impl Drop for AttemptListener {
    fn drop(&mut self) {
        if let Some(unsubscribe) = self.0.take() {
            unsubscribe();
        }
    }
}

fn record_attempt_error(error: &mut Option<String>, message: &AgentMessage) {
    if let AgentMessage::Assistant(assistant) = message {
        *error = if assistant.stop_reason == StopReason::Error {
            assistant.error_message.clone()
        } else {
            None
        };
    }
}

impl SlotInboxExecutor {
    async fn load_images(&self, refs: &[ImageRef]) -> Result<Vec<ImageContent>, String> {
        let mut out = Vec::with_capacity(refs.len());
        for r in refs {
            let bytes = self
                .images
                .read(&self.session_id, &r.id)
                .await
                .map_err(|e| e.to_string())?;
            out.push(ImageContent {
                mime_type: r.mime_type.clone(),
                data: base64::engine::general_purpose::STANDARD.encode(bytes),
            });
        }
        Ok(out)
    }

    fn format_skill_message(text: &str, skill: Option<&str>) -> String {
        match skill {
            Some(s) if text.is_empty() => format!("/skill:{s}"),
            Some(s) => format!("/skill:{s} {text}"),
            None => text.to_owned(),
        }
    }

    fn is_auth_failure_message(msg: &str) -> bool {
        let lower = msg.to_ascii_lowercase();
        lower.contains("401")
            || lower.contains("unauthorized")
            || lower.contains("invalid api key")
            || lower.contains("invalid_api_key")
            || lower.contains("authentication failed")
            || lower.contains("authentication_failed")
    }

    fn check_and_mark_auth_error(&self, provider: String, error_text: Option<&str>) {
        if error_text.is_some_and(Self::is_auth_failure_message) {
            self.invalid_auth
                .lock()
                .expect("invalid_auth lock")
                .insert(provider.clone());
            self.global_events.publish(
                "state",
                &json!({
                    "type": "auth_changed",
                    "providerId": provider,
                }),
            );
        }
    }
}

impl InboxExecutor for SlotInboxExecutor {
    fn is_busy(&self) -> bool {
        !self.hosted.session().is_idle()
    }

    fn prompt(
        &self,
        text: String,
        images: Vec<ImageRef>,
        skill: Option<String>,
        message_id: String,
    ) -> BoxFuture<'static, Result<(), String>> {
        let exec = self.clone();
        Box::pin(async move {
            let hosted = &exec.hosted;
            let session = hosted.session();
            let selected = session.model();
            if let Some(latest) = hosted
                .auth
                .runtime()
                .get_model(&selected.provider, &selected.id)
                && (latest.base_url != selected.base_url || latest.api != selected.api)
            {
                let _ = session.set_model(latest).await;
            }
            let image_blocks = exec.load_images(&images).await?;
            let image_bindings: Vec<cst_kit::image_context::ImageEnvContextBinding> = images
                .iter()
                .enumerate()
                .filter_map(|(idx, r)| {
                    r.env_context.as_ref().map(|ctx| {
                        cst_kit::image_context::ImageEnvContextBinding {
                            image_index: Some(idx),
                            image_sha256: r.id.clone(),
                            env_context: ctx.clone(),
                        }
                    })
                })
                .collect();
            exec.decorators
                .register_pending_image_contexts(&message_id, image_bindings);
            let formatted = Self::format_skill_message(&text, skill.as_deref());
            let has_skill = skill.is_some();
            let session_clone = session.clone();
            let attempt_error = Arc::new(Mutex::new(None));
            let seen_error = attempt_error.clone();
            let listener = AttemptListener(Some(session.subscribe(Arc::new(move |event| {
                if let AgentSessionEvent::MessageEnd { message } = event {
                    record_attempt_error(
                        &mut seen_error.lock().expect("attempt error lock"),
                        &message,
                    );
                }
            }))));
            let res = exec
                .decorators
                .track_input(&message_id, move || async move {
                    session_clone
                        .prompt(
                            &formatted,
                            Some(PromptOptions {
                                expand_prompt_templates: Some(has_skill),
                                images: Some(image_blocks),
                                source: Some(InputSource::Rpc),
                                ..Default::default()
                            }),
                        )
                        .await
                        .map(|_| ())
                })
                .await;

            if res.is_err() && !exec.decorators.has_input_message(&message_id) {
                exec.decorators.forget_pending_image_contexts(&message_id);
            }

            if res.is_ok() && !exec.decorators.has_input_message(&message_id) {
                return Err("输入尚未持久化，请重试。".into());
            }
            drop(listener);
            let attempt_error = attempt_error.lock().expect("attempt error lock");
            exec.check_and_mark_auth_error(
                selected.provider,
                attempt_error
                    .as_deref()
                    .or_else(|| res.as_ref().err().map(String::as_str)),
            );
            res
        })
    }

    fn steer(
        &self,
        text: String,
        images: Vec<ImageRef>,
        skill: Option<String>,
        message_id: String,
    ) -> BoxFuture<'static, Result<(), String>> {
        let exec = self.clone();
        Box::pin(async move {
            let loaded_images = exec.load_images(&images).await?;
            let image_bindings: Vec<cst_kit::image_context::ImageEnvContextBinding> = images
                .iter()
                .enumerate()
                .filter_map(|(idx, r)| {
                    r.env_context.as_ref().map(|ctx| {
                        cst_kit::image_context::ImageEnvContextBinding {
                            image_index: Some(idx),
                            image_sha256: r.id.clone(),
                            env_context: ctx.clone(),
                        }
                    })
                })
                .collect();
            exec.decorators
                .register_pending_image_contexts(&message_id, image_bindings);
            let formatted = Self::format_skill_message(&text, skill.as_deref());
            let res = exec
                .hosted
                .session()
                .steer_from_inbox(
                    message_id.clone(),
                    formatted,
                    loaded_images,
                    skill.is_some(),
                )
                .await;
            if res.is_err() && !exec.decorators.has_input_message(&message_id) {
                exec.decorators.forget_pending_image_contexts(&message_id);
            }
            res
        })
    }

    fn release_input(&self, id: &str) {
        self.decorators.forget_pending_image_contexts(id);
    }

    fn was_accepted(&self, id: &str) -> bool {
        self.decorators.has_input_message(id)
    }

    fn is_streaming(&self) -> bool {
        self.hosted.session().is_streaming()
    }
}

type UnsubscribeFn = Box<dyn FnOnce() + Send + Sync>;

/// Keeps a loaded session usable and out of LRU eviction for the handle's lifetime.
pub struct SessionLease {
    slot: Option<Arc<SessionSlot>>,
    on_release: Arc<dyn Fn() + Send + Sync>,
}

impl std::ops::Deref for SessionLease {
    type Target = SessionSlot;

    fn deref(&self) -> &Self::Target {
        self.slot.as_deref().expect("live session lease")
    }
}

impl Clone for SessionLease {
    fn clone(&self) -> Self {
        self.slot
            .as_ref()
            .expect("live session lease")
            .lease(self.on_release.clone())
    }
}

impl Drop for SessionLease {
    fn drop(&mut self) {
        let slot = self.slot.take().expect("live session lease");
        let last = slot.active_leases.fetch_sub(1, Ordering::SeqCst) == 1;
        // Release the raw Arc before scheduling eviction, including its owner lock.
        drop(slot);
        if last {
            (self.on_release)();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoRetrySnapshot {
    pub attempt: u32,
    pub max_attempts: u32,
    pub delay_ms: u64,
    pub error_message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    pub scheduled_at: u64,
    pub in_flight: bool,
}

fn display_title_for_session(session: &AgentSession) -> String {
    if let Some(name) = session.session_name() {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    let first_text = session.with_session_manager(|sm| {
        sm.get_entries().into_iter().find_map(|entry| {
            let pi_session::SessionEntry::Message(m) = entry else {
                return None;
            };
            let AgentMessage::User(u) = m.message else {
                return None;
            };
            let raw = match u.content {
                pi_ai::UserContent::Text(s) => s,
                pi_ai::UserContent::Blocks(blocks) => blocks
                    .into_iter()
                    .filter_map(|b| match b {
                        pi_ai::UserContentBlock::Text(tc) => Some(tc.text),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(" "),
            };
            let cleaned = super::normalize_session_title_source(&raw);
            (!cleaned.is_empty()).then(|| cleaned.chars().take(160).collect::<String>())
        })
    });
    first_text.unwrap_or_else(|| "新对话".to_owned())
}

/// Payload passed to the server-level automatic session naming hook on the first normal `AgentEnd`.
#[derive(Debug, Clone)]
pub struct AutoTitleTrigger {
    pub session_id: String,
    pub manual_gen_before: u64,
    pub branch: Vec<SessionEntry>,
    pub fallback_title: String,
}

pub type AutoTitleTriggerFn = Arc<dyn Fn(AutoTitleTrigger) + Send + Sync>;

/// Single active session instance inside `SessionPool`.
pub struct SessionSlot {
    pub id: String,
    pub hosted: Arc<HostedSession>,
    _owner_lock: Arc<SessionOwnerLock>,
    pub decorators: MessageDecorators,
    pub inbox: SessionInbox,
    pub events: SessionEvents,
    pub context_monitor: Arc<ContextMonitor>,
    pub ui: ServerUiBridge,
    pub bitlocker: BitLockerSessionBridge,
    pub runbook_execs: RunbookExecRegistry,
    kit_root: std::path::PathBuf,
    disable_runbook_exec: bool,
    has_custom_runbook_executor: bool,
    auto_retry: Arc<Mutex<Option<AutoRetrySnapshot>>>,
    manual_name_gen: Arc<AtomicU64>,
    auto_title_claimed: Arc<AtomicBool>,
    last_touched: AtomicU64,
    active_leases: AtomicUsize,
    unsubscribers: Mutex<Vec<UnsubscribeFn>>,
}

impl SessionSlot {
    #[allow(clippy::too_many_arguments)]
    pub fn assemble(
        id: String,
        hosted: HostedSession,
        owner_lock: SessionOwnerLock,
        ui: ServerUiBridge,
        bitlocker: BitLockerSessionBridge,
        inbox_root: &Path,
        images: ImageStore,
        global_events: SessionEvents,
        invalid_auth: Arc<Mutex<BTreeSet<String>>>,
        search_index: SessionSearchIndex,
        on_flushed: Arc<dyn Fn(&str) + Send + Sync>,
        initial_touch: u64,
        collection_hub: Arc<cst_collect::CollectionHub>,
        kit_root: std::path::PathBuf,
        runbook_steps: PlanStepCoordinator,
        disable_runbook_exec: bool,
        has_custom_runbook_executor: bool,
        on_auto_title: Option<AutoTitleTriggerFn>,
    ) -> Result<Arc<Self>, String> {
        let session = hosted.session().clone();
        bitlocker.bind_session(session.clone());
        let decorators = MessageDecorators::attach_with_options(
            session.clone(),
            kit_root.clone(),
            disable_runbook_exec,
            has_custom_runbook_executor,
        );
        let events = SessionEvents::new();
        let hosted = Arc::new(hosted);

        let events_for_ui = events.clone();
        ui.set_on_change(move |questions| {
            events_for_ui.publish(
                "session",
                &json!({
                    "type": "ui_requests",
                    "questions": questions,
                }),
            );
        });

        let events_for_bitlocker = events.clone();
        bitlocker.set_on_change(move |snapshot| {
            events_for_bitlocker.publish(
                "session",
                &BitLockerSessionBridge::to_sse_event_value(&snapshot),
            );
        });

        let executor = Arc::new(SlotInboxExecutor {
            session_id: id.clone(),
            hosted: hosted.clone(),
            decorators: decorators.clone(),
            images: images.clone(),
            global_events: global_events.clone(),
            invalid_auth,
        });

        let events_for_queue = events.clone();
        let inbox = SessionInbox::new(
            inbox_root,
            id.clone(),
            executor,
            Some(Arc::new(move |queue_snap| {
                if let Ok(val) = serde_json::to_value(queue_snap) {
                    events_for_queue.publish("queue", &val);
                }
            })),
        )
        .map_err(|e| e.to_string())?
        .with_image_store(images)
        .with_collection_hub(collection_hub);

        let events_for_session = events.clone();
        let decorators_for_session = decorators.clone();
        let global_for_session = global_events;
        let hosted_for_session = hosted.clone();
        let inbox_for_session = inbox.clone();
        let id_for_session = id.clone();
        let search_for_session = search_index;
        let auto_retry: Arc<Mutex<Option<AutoRetrySnapshot>>> = Arc::new(Mutex::new(None));
        let auto_retry_for_session = auto_retry.clone();
        let manual_name_gen = Arc::new(AtomicU64::new(0));
        let manual_name_gen_for_session = manual_name_gen.clone();
        let initially_claimed = session.session_name().is_some()
            || session.with_session_manager(|sm| {
                crate::session::auto_title::session_has_completed_turn(&sm.get_entries())
            });
        let auto_title_claimed = Arc::new(AtomicBool::new(initially_claimed));
        let auto_title_claimed_for_session = auto_title_claimed.clone();
        let on_auto_title_for_session = on_auto_title;
        let context_monitor =
            ContextMonitor::new(id.clone(), &session, kit_root.join("app").join("skills"));
        let context_monitor_for_session = context_monitor.clone();

        let unsub = session.subscribe(Arc::new(move |event| {
            {
                let mut guard = auto_retry_for_session.lock().expect("auto_retry lock");
                match &event {
                    AgentSessionEvent::AutoRetryStart {
                        attempt,
                        max_attempts,
                        delay_ms,
                        error_message,
                    } => {
                        let provider = hosted_for_session.session().model().provider;
                        *guard = Some(AutoRetrySnapshot {
                            attempt: *attempt,
                            max_attempts: *max_attempts,
                            delay_ms: *delay_ms,
                            error_message: error_message.clone(),
                            provider: (!provider.trim().is_empty()).then_some(provider),
                            scheduled_at: pi_ai::now_ms(),
                            in_flight: false,
                        });
                    }
                    AgentSessionEvent::AgentStart => {
                        if let Some(retry) = guard.as_mut() {
                            retry.in_flight = true;
                        }
                    }
                    AgentSessionEvent::MessageEnd {
                        message: AgentMessage::Assistant(assistant),
                    } if assistant.stop_reason != StopReason::Error => {
                        *guard = None;
                    }
                    AgentSessionEvent::AutoRetryEnd { .. }
                    | AgentSessionEvent::AgentSettled { .. }
                    | AgentSessionEvent::AgentEnd {
                        will_retry: false, ..
                    } => {
                        *guard = None;
                    }
                    _ => {}
                }
            }
            if let Some(projected) = decorators_for_session.project_browser_event(&event) {
                events_for_session.publish("session", &projected);
            }
            context_monitor_for_session.on_session_event(
                &event,
                hosted_for_session.session(),
                &events_for_session,
            );
            let is_non_visible_message_lifecycle = matches!(
                &event,
                AgentSessionEvent::MessageStart { message }
                    | AgentSessionEvent::MessageEnd { message }
                    if !is_browser_visible_message(message)
            );

            let is_now_flushed = hosted_for_session
                .session()
                .with_session_manager(|sm| sm.is_flushed());
            if is_now_flushed {
                on_flushed(&id_for_session);
            }

            if !is_non_visible_message_lifecycle
                && matches!(
                    event,
                    AgentSessionEvent::MessageEnd { .. }
                        | AgentSessionEvent::AgentEnd { .. }
                        | AgentSessionEvent::CompactionEnd { .. }
                        | AgentSessionEvent::SessionInfoChanged { .. }
                )
            {
                hosted_for_session.session().with_session_manager(|sm| {
                    search_for_session.upsert_from_manager(sm);
                });
            }

            match &event {
                AgentSessionEvent::AgentStart
                | AgentSessionEvent::AgentSettled { .. }
                | AgentSessionEvent::CompactionEnd { .. }
                | AgentSessionEvent::MessageEnd {
                    message: AgentMessage::User(_),
                } => {
                    let inbox_wake = inbox_for_session.clone();
                    tokio::spawn(async move {
                        tokio::task::yield_now().await;
                        inbox_wake.wake();
                    });
                }
                _ => {}
            }

            if matches!(
                event,
                AgentSessionEvent::AgentEnd { .. } | AgentSessionEvent::CompactionEnd { .. }
            ) || matches!(
                &event,
                AgentSessionEvent::EntryAppended {
                    entry: SessionEntry::ContextEdit(_)
                }
            ) {
                global_for_session.publish(
                    "state",
                    &json!({
                        "type": "usage_changed",
                        "sessionId": id_for_session,
                    }),
                );
            }
            if matches!(event, AgentSessionEvent::AgentEnd { .. }) {
                let provider = hosted_for_session.session().model().provider;
                if hosted_for_session
                    .auth
                    .invalidate_provider_account(&provider)
                {
                    global_for_session.publish(
                        "state",
                        &json!({
                            "type": "quota_changed",
                            "providerId": provider,
                        }),
                    );
                }
            }

            if !is_non_visible_message_lifecycle
                && matches!(
                    event,
                    AgentSessionEvent::MessageStart { .. }
                        | AgentSessionEvent::MessageEnd { .. }
                        | AgentSessionEvent::AgentStart
                        | AgentSessionEvent::AgentEnd { .. }
                        | AgentSessionEvent::SessionInfoChanged { .. }
                )
            {
                global_for_session.publish(
                    "state",
                    &json!({
                        "type": "sessions_changed",
                        "sessionId": id_for_session,
                    }),
                );
            }

            if let AgentSessionEvent::AgentEnd {
                messages,
                will_retry,
            } = &event
                && !*will_retry
                && let Some(ref trigger_fn) = on_auto_title_for_session
            {
                let ended_normally = messages
                    .iter()
                    .rev()
                    .find_map(|m| match m {
                        AgentMessage::Assistant(a) => Some(a.stop_reason == StopReason::Stop),
                        _ => None,
                    })
                    .unwrap_or(false);
                if ended_normally
                    && hosted_for_session.session().session_name().is_none()
                    && auto_title_claimed_for_session
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                {
                    let sess = hosted_for_session.session();
                    let branch = sess.with_session_manager(|sm| sm.get_branch(None));
                    let fallback_title =
                        crate::aux_llm::redact_sensitive_text(&display_title_for_session(sess));
                    let manual_gen_before = manual_name_gen_for_session.load(Ordering::Acquire);
                    trigger_fn(AutoTitleTrigger {
                        session_id: id_for_session.clone(),
                        manual_gen_before,
                        branch,
                        fallback_title,
                    });
                }
            }
        }));

        Ok(Arc::new(Self {
            id,
            hosted,
            _owner_lock: Arc::new(owner_lock),
            decorators,
            inbox,
            events,
            context_monitor,
            ui,
            bitlocker,
            runbook_execs: RunbookExecRegistry::with_coordinator(runbook_steps),
            kit_root,
            disable_runbook_exec,
            has_custom_runbook_executor,
            auto_retry,
            manual_name_gen,
            auto_title_claimed,
            last_touched: AtomicU64::new(initial_touch),
            active_leases: AtomicUsize::new(0),
            unsubscribers: Mutex::new(vec![unsub]),
        }))
    }

    pub fn mark_manually_named(&self) {
        self.manual_name_gen.fetch_add(1, Ordering::AcqRel);
        self.auto_title_claimed.store(true, Ordering::Release);
    }

    pub fn manual_name_gen(&self) -> u64 {
        self.manual_name_gen.load(Ordering::Acquire)
    }

    pub fn session(&self) -> &AgentSession {
        self.hosted.session()
    }

    pub fn kit_root(&self) -> &Path {
        &self.kit_root
    }

    pub(crate) fn lease(self: &Arc<Self>, on_release: Arc<dyn Fn() + Send + Sync>) -> SessionLease {
        self.active_leases.fetch_add(1, Ordering::SeqCst);
        SessionLease {
            slot: Some(self.clone()),
            on_release,
        }
    }

    pub fn touch(&self, seq: u64) {
        self.last_touched.store(seq, Ordering::SeqCst);
    }

    pub fn last_touched(&self) -> u64 {
        self.last_touched.load(Ordering::SeqCst)
    }

    pub fn is_flushed(&self) -> bool {
        self.session().with_session_manager(|sm| sm.is_flushed())
    }

    /// Computes this session's canonical display title matching `SessionPool::list()`:
    /// explicit trimmed `SessionInfo.name` -> chronological first user message across all JSONL entries -> `"新对话"`.
    pub fn display_title(&self) -> String {
        display_title_for_session(self.session())
    }

    /// A retained session handle or any of these four conditions prevents LRU eviction:
    /// 1. Model, tool, or compaction is running (`!is_idle() || is_streaming() || is_compacting()`).
    /// 2. `SessionInbox` has `Pending` or `Delivering` items.
    /// 3. UI or BitLocker requests are pending, or a Runbook execution is active.
    /// 4. `SessionEvents` has >= 1 active SSE subscriber.
    pub async fn is_pinned(&self) -> bool {
        if self.active_leases.load(Ordering::SeqCst) > 0 {
            return true;
        }
        let session = self.session();
        if !session.is_idle() || session.is_streaming() || session.is_compacting() {
            return true;
        }
        if self.ui.has_pending() || self.bitlocker.has_pending() || self.runbook_execs.has_active()
        {
            return true;
        }
        if self.events.active_subscriber_count() > 0 {
            return true;
        }
        self.inbox.has_active_or_pending().await
    }

    pub async fn compact(&self, instructions: Option<String>) -> Result<(), CompactSessionError> {
        let session = self.session();
        if !session.is_idle() || session.is_streaming() || session.is_compacting() {
            return Err(CompactSessionError::Busy(
                "会话正在执行，请等待完成后再压缩".to_owned(),
            ));
        }
        if self.runbook_execs.has_active() {
            return Err(CompactSessionError::Busy(
                "有正在运行的命令，请等待完成或中止后再压缩".to_owned(),
            ));
        }
        match session.compact(instructions).await {
            Ok(_) => {
                self.events
                    .publish("session", &json!({ "type": "session_tree" }));
                Ok(())
            }
            Err(err) if err.contains("Already compacted") => {
                Err(CompactSessionError::AlreadyCompacted(
                    "会话已压缩，继续对话后可再次压缩".to_owned(),
                ))
            }
            Err(err) if err.contains("Nothing to compact") => Err(
                CompactSessionError::NothingToCompact("当前没有可压缩的较早内容".to_owned()),
            ),
            Err(err) => Err(CompactSessionError::Failed(err)),
        }
    }

    /// Builds the full `GET /api/sessions/:id` snapshot, decorated and sanitized via `browser_json_value`.
    pub async fn full_snapshot(&self) -> Result<Value, InboxError> {
        let (pre_seq, streaming_assistant, active_tools) = self.events.live_snapshot();
        let event_cursor = format!("{}:{pre_seq}", self.events.epoch());
        let session = self.session();
        let state = session.state();

        let (leaf_id, branch_entries, context_usage, usage, usage_revision) =
            self.context_monitor.snapshot_fields(session);
        // P1-18: Keep decorated image env contexts strictly scoped to the active branch.
        self.decorators
            .refresh_image_env_contexts_from_branch(&branch_entries);
        let deprecated_runbooks =
            cst_kit::runbook::collect_branch_deprecated_runbooks(&branch_entries);
        let messages: Vec<Value> = state
            .messages
            .iter()
            .filter(|msg| is_browser_visible_message(msg))
            .map(|msg| {
                let mut val = self.decorators.decorate_message_for_snapshot(msg);
                crate::runbook::annotate_deprecated_runbook_message(&mut val, &deprecated_runbooks);
                val
            })
            .collect();
        let runbook_executions =
            build_runbook_executions_snapshot(&branch_entries, &self.runbook_execs);
        let mut entries_json = Vec::new();
        for entry in branch_entries {
            match entry {
                SessionEntry::Message(m) => {
                    if !is_browser_visible_message(&m.message) {
                        continue;
                    }
                    let mut decorated = self.decorators.decorate_message_for_snapshot(&m.message);
                    crate::runbook::annotate_deprecated_runbook_message(
                        &mut decorated,
                        &deprecated_runbooks,
                    );
                    entries_json.push(json!({
                        "id": m.id,
                        "parentId": m.parent_id,
                        "message": decorated,
                    }));
                }
                SessionEntry::BranchSummary(bs) => {
                    let ts = parse_iso_timestamp_ms(&bs.timestamp).unwrap_or(0);
                    entries_json.push(json!({
                        "id": bs.id,
                        "parentId": bs.parent_id,
                        "message": {
                            "role": "branchSummary",
                            "parentId": bs.parent_id,
                            "summary": bs.summary,
                            "fromId": bs.from_id,
                            "timestamp": ts,
                        }
                    }));
                }
                SessionEntry::Compaction(c) => {
                    let ts = parse_iso_timestamp_ms(&c.timestamp).unwrap_or(0);
                    entries_json.push(json!({
                        "id": c.id,
                        "parentId": c.parent_id,
                        "message": {
                            "role": "compactionSummary",
                            "summary": c.summary,
                            "tokensBefore": c.tokens_before,
                            "firstKeptEntryId": c.first_kept_entry_id,
                            "timestamp": ts,
                        }
                    }));
                }
                _ => {}
            }
        }

        let queue = self.inbox.snapshot().await?;
        let auto_retry = self.auto_retry.lock().expect("auto_retry lock").clone();
        let mut raw = json!({
            "id": self.id,
            "eventCursor": event_cursor,
            "streamingAssistant": streaming_assistant,
            "activeTools": active_tools,
            "cwd": session.with_session_manager(|manager| manager.get_cwd().to_owned()),
            "leafId": leaf_id,
            "bitlocker": self.bitlocker.snapshot(),
            "runbookExecutions": runbook_executions,
            "deprecatedRunbooks": deprecated_runbooks,
            "runbookExecAvailable": !self.disable_runbook_exec
                && (self.has_custom_runbook_executor
                    || cst_kit::runbook::exec::runbook_exec_available_for_root(&self.kit_root)),
            "machineFingerprint": cst_kit::runbook::exec::current_machine_fingerprint(),
            "messages": messages,
            "entries": entries_json,
            "running": session.is_streaming() || auto_retry.is_some(),
            "compacting": session.is_compacting(),
            "autoRetry": auto_retry,
            "contextUsage": context_usage,
            "usage": usage,
            "usageRevision": usage_revision,
            "queue": queue,
            "ui": self.ui.snapshot(),
        });
        sanitize_browser_json_in_place(&mut raw);
        Ok(raw)
    }

    pub async fn close(&self) {
        self.inbox.close().await;
        let unsubs: Vec<UnsubscribeFn> = {
            let mut guard = self.unsubscribers.lock().expect("unsubscribers lock");
            std::mem::take(&mut *guard)
        };
        for unsub in unsubs {
            unsub();
        }
        self.context_monitor.close();
        self.decorators.close();
        self.ui.close();
        self.bitlocker.close();
        self.runbook_execs.pause_and_cancel_all();
        self.events.close_all();
        let _ = self.hosted.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use super::{SlotInboxExecutor, record_attempt_error};
    use pi_agent::AgentMessage;
    use pi_ai::{AssistantMessage, StopReason};
    use serde_json::json;

    fn make_assistant(stop_reason: StopReason, error_message: Option<&str>) -> AgentMessage {
        let mut msg: AssistantMessage = serde_json::from_value(json!({
            "role": "assistant",
            "content": [{"type": "text", "text": "ok"}],
            "api": "openai-completions",
            "provider": "deepseek",
            "model": "deepseek-flash",
            "usage": {
                "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
                "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0, "total": 0.0}
            },
            "stopReason": "stop",
            "timestamp": 1
        }))
        .expect("assistant message fixture");
        msg.stop_reason = stop_reason;
        msg.error_message = error_message.map(str::to_owned);
        AgentMessage::Assistant(msg)
    }

    #[test]
    fn auth_failure_does_not_cross_attempts() {
        let mut previous = None;
        record_attempt_error(
            &mut previous,
            &make_assistant(StopReason::Error, Some("401 Unauthorized")),
        );
        assert!(
            previous
                .as_deref()
                .is_some_and(SlotInboxExecutor::is_auth_failure_message)
        );

        let mut current = None;
        assert_eq!(current, None); // No assistant event in the new attempt.
        record_attempt_error(&mut current, &make_assistant(StopReason::Stop, None));
        assert_eq!(current, None);
    }
}
