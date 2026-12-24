use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex};

use pi_agent::AgentMessage;
use pi_ai::{ContentBlock, ToolResultMessage, now_ms};
use pi_session::{AgentSession, AgentSessionEvent, SessionEntry, parse_iso_timestamp_ms};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const INPUT_MESSAGE_CUSTOM_TYPE: &str = "cst-web-input-message";
pub const WORK_DURATION_CUSTOM_TYPE: &str = "cst-web-work-duration";
pub const TOOL_EXECUTION_CUSTOM_TYPE: &str = "cst-web-tool-execution";
pub const BITLOCKER_VERIFICATION_CUSTOM_TYPE: &str = cst_kit::bitlocker::VERIFICATION_CUSTOM_TYPE;
pub const IMAGE_ENV_CONTEXT_CUSTOM_TYPE: &str =
    cst_kit::image_context::IMAGE_ENV_CONTEXT_CUSTOM_TYPE;

/// Returns true for message roles that belong in browser snapshots, exports, and SSE streams.
pub fn is_browser_visible_message(message: &AgentMessage) -> bool {
    match message {
        AgentMessage::User(_) | AgentMessage::Assistant(_) | AgentMessage::ToolResult(_) => true,
        AgentMessage::Custom(c) => {
            matches!(c.role.as_str(), "branchSummary" | "compactionSummary")
        }
        AgentMessage::System(_) => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkDuration {
    pub started_at: u64,
    pub ended_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkRecord {
    pub message_timestamp: u64,
    pub started_at: u64,
    pub ended_at: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolExecutionRecord {
    pub message_timestamp: u64,
    pub tool_call_id: String,
    pub started_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    #[serde(skip)]
    pub stage: Option<String>,
    #[serde(skip)]
    pub partial_details: Option<Value>,
    #[serde(skip)]
    pub result: Option<ToolResultMessage>,
    #[serde(skip)]
    pub is_state_verification: bool,
}

struct DecoratorsInner {
    input_ids: HashMap<u64, String>,
    pending_inputs: VecDeque<String>,
    pending_users: HashMap<u64, (String, bool)>,
    work_records: HashMap<u64, WorkDuration>,
    current_work_started_at: Option<u64>,
    tool_records: HashMap<String, ToolExecutionRecord>,
    active_tools: HashMap<String, String>,
    /// `clientMessageId -> Vec<ImageEnvContextBinding>` staged before `UserMessage` commit.
    pending_image_contexts: HashMap<String, Vec<cst_kit::image_context::ImageEnvContextBinding>>,
    /// `message_timestamp -> Vec<ImageEnvContextBinding>` persisted in `.jsonl` `CustomEntry`.
    image_env_contexts: HashMap<u64, Vec<cst_kit::image_context::ImageEnvContextBinding>>,
}

type UnsubscribeBox = Box<dyn FnOnce() + Send + Sync>;

/// Subscribes to `AgentSessionEvent` and persists the three display custom entries
/// (`cst-web-input-message`, `cst-web-work-duration`, `cst-web-tool-execution`),
/// decorating outgoing HTTP snapshots and SSE events with `clientMessageId`, `work`, and `execution`.
#[derive(Clone)]
pub struct MessageDecorators {
    session: AgentSession,
    kit_root: std::path::PathBuf,
    disable_runbook_exec: bool,
    has_custom_runbook_executor: bool,
    inner: Arc<Mutex<DecoratorsInner>>,
    _unsubscribe: Arc<Mutex<Option<UnsubscribeBox>>>,
}

impl MessageDecorators {
    pub fn attach(session: AgentSession, kit_root: std::path::PathBuf) -> Self {
        Self::attach_with_options(session, kit_root, cst_os::runbook_exec_opt_out(), false)
    }

    pub fn attach_with_options(
        session: AgentSession,
        kit_root: std::path::PathBuf,
        disable_runbook_exec: bool,
        has_custom_runbook_executor: bool,
    ) -> Self {
        let mut inner = DecoratorsInner {
            input_ids: HashMap::new(),
            pending_inputs: VecDeque::new(),
            pending_users: HashMap::new(),
            work_records: HashMap::new(),
            current_work_started_at: None,
            tool_records: HashMap::new(),
            active_tools: HashMap::new(),
            pending_image_contexts: HashMap::new(),
            image_env_contexts: HashMap::new(),
        };

        let entries = session.with_session_manager(|sm| sm.get_entries());
        let mut unresolved_bitlocker_calls: Vec<(u64, String)> = Vec::new();
        for entry in entries {
            match entry {
                SessionEntry::Message(msg_entry) => match &msg_entry.message {
                    AgentMessage::Assistant(assistant) => {
                        for part in &assistant.content {
                            if let ContentBlock::ToolCall(tc) = part
                                && tc.name == "bitlocker"
                            {
                                unresolved_bitlocker_calls
                                    .push((assistant.timestamp, tc.id.clone()));
                            }
                        }
                    }
                    AgentMessage::ToolResult(tr) => {
                        unresolved_bitlocker_calls.retain(|(_, id)| id != &tr.tool_call_id);
                        for rec in inner.tool_records.values_mut() {
                            if rec.tool_call_id == tr.tool_call_id && rec.result.is_some() {
                                rec.result = None;
                                rec.is_state_verification = false;
                            }
                        }
                    }
                    _ => {}
                },
                SessionEntry::Custom(custom) => {
                    let Some(data) = custom.data else {
                        continue;
                    };
                    match custom.custom_type.as_str() {
                        pi_session::INPUT_CORRELATION_CUSTOM_TYPE => {
                            if let (Some(id), Some(entry_id)) = (
                                data["clientMessageId"].as_str(),
                                data["userEntryId"].as_str(),
                            ) && let Some(ts) =
                                session.with_session_manager(|sm| match sm.get_entry(entry_id) {
                                    Some(SessionEntry::Message(m)) => Some(m.message.timestamp()),
                                    _ => None,
                                })
                            {
                                inner.input_ids.insert(ts, id.to_owned());
                            }
                        }
                        INPUT_MESSAGE_CUSTOM_TYPE => {
                            if let (Some(id), Some(ts)) = (
                                data.get("id").and_then(Value::as_str),
                                data.get("timestamp").and_then(Value::as_u64),
                            ) {
                                inner.input_ids.insert(ts, id.to_owned());
                            }
                        }
                        WORK_DURATION_CUSTOM_TYPE => {
                            if let Ok(rec) = serde_json::from_value::<WorkRecord>(data)
                                && rec.ended_at >= rec.started_at
                            {
                                inner.work_records.insert(
                                    rec.message_timestamp,
                                    WorkDuration {
                                        started_at: rec.started_at,
                                        ended_at: rec.ended_at,
                                    },
                                );
                            }
                        }
                        TOOL_EXECUTION_CUSTOM_TYPE => {
                            if let Ok(rec) = serde_json::from_value::<ToolExecutionRecord>(data) {
                                let key = Self::tool_key(rec.message_timestamp, &rec.tool_call_id);
                                inner.tool_records.insert(key, rec);
                            }
                        }
                        BITLOCKER_VERIFICATION_CUSTOM_TYPE => {
                            let verified_at =
                                parse_iso_timestamp_ms(&custom.timestamp).unwrap_or_else(now_ms);
                            for (msg_ts, call_id) in &unresolved_bitlocker_calls {
                                let synthetic = cst_kit::bitlocker::synthesize_verification_result(
                                    call_id,
                                    &data,
                                    verified_at,
                                );
                                let key = Self::tool_key(*msg_ts, call_id);
                                inner
                                    .tool_records
                                    .entry(key)
                                    .and_modify(|rec| {
                                        rec.ended_at =
                                            Some(rec.ended_at.unwrap_or_else(|| {
                                                rec.started_at.max(verified_at)
                                            }));
                                        rec.result = Some(synthetic.clone());
                                        rec.is_state_verification = true;
                                    })
                                    .or_insert_with(|| ToolExecutionRecord {
                                        message_timestamp: *msg_ts,
                                        tool_call_id: call_id.clone(),
                                        started_at: *msg_ts,
                                        ended_at: Some((*msg_ts).max(verified_at)),
                                        stage: None,
                                        partial_details: None,
                                        result: Some(synthetic),
                                        is_state_verification: true,
                                    });
                            }
                        }
                        IMAGE_ENV_CONTEXT_CUSTOM_TYPE => {
                            // Scoped strictly to active branch below via `collect_branch_image_env_contexts`.
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        // P1-18: Initialize `image_env_contexts` strictly from the active branch, never sibling branches.
        let initial_branch = session.with_context_branch(|_, branch, _| branch);
        inner.image_env_contexts =
            cst_kit::image_context::collect_branch_image_env_contexts(&initial_branch);

        let shared_inner = Arc::new(Mutex::new(inner));
        let decorator = Self {
            session: session.clone(),
            kit_root,
            disable_runbook_exec,
            has_custom_runbook_executor,
            inner: shared_inner.clone(),
            _unsubscribe: Arc::new(Mutex::new(None)),
        };

        let sub_decorator = decorator.clone();
        let unsub = session.subscribe(Arc::new(move |event| {
            sub_decorator.on_event(&event);
        }));
        *decorator._unsubscribe.lock().expect("unsub lock") = Some(unsub);
        decorator
    }

    fn tool_key(message_timestamp: u64, tool_call_id: &str) -> String {
        format!("{message_timestamp}:{tool_call_id}")
    }

    fn on_event(&self, event: &AgentSessionEvent) {
        match event {
            AgentSessionEvent::MessageStart {
                message: AgentMessage::User(user),
            } => {
                let steer_id = self.session.inbox_steer_id(user.timestamp);
                let mut guard = self.inner.lock().expect("decorators lock");
                let steering = steer_id.is_some();
                if let Some(id) = steer_id.or_else(|| guard.pending_inputs.pop_front()) {
                    let metadata = guard.pending_image_contexts.get(&id).map(|images| {
                        (
                            IMAGE_ENV_CONTEXT_CUSTOM_TYPE.to_owned(),
                            json!({"messageTimestamp":user.timestamp,"images":images}),
                        )
                    });
                    self.session
                        .bind_inbox_input(user.timestamp, id.clone(), metadata);
                    guard.pending_users.insert(user.timestamp, (id, steering));
                }
                guard.current_work_started_at = Some(user.timestamp);
            }
            AgentSessionEvent::EntryAppended {
                entry: SessionEntry::Message(entry),
            } => {
                if let AgentMessage::User(user) = &entry.message {
                    let mut guard = self.inner.lock().expect("decorators lock");
                    if let Some((id, _)) = guard.pending_users.remove(&user.timestamp) {
                        if let Some(images) = guard.pending_image_contexts.remove(&id) {
                            guard.image_env_contexts.insert(user.timestamp, images);
                        }
                        guard.input_ids.insert(user.timestamp, id);
                    }
                }
            }
            AgentSessionEvent::MessageEnd { message } => match message {
                AgentMessage::Assistant(assistant) => {
                    let now = now_ms();
                    let record = {
                        let mut guard = self.inner.lock().expect("decorators lock");
                        let started_at =
                            guard.current_work_started_at.unwrap_or(assistant.timestamp);
                        let ended_at = started_at.max(now);
                        guard.work_records.insert(
                            assistant.timestamp,
                            WorkDuration {
                                started_at,
                                ended_at,
                            },
                        );
                        WorkRecord {
                            message_timestamp: assistant.timestamp,
                            started_at,
                            ended_at,
                        }
                    };
                    let _ = self.session.with_session_manager_mut(|sm| {
                        sm.append_custom_entry(
                            WORK_DURATION_CUSTOM_TYPE,
                            serde_json::to_value(record).ok(),
                        )
                    });
                }
                AgentMessage::ToolResult(tr) => {
                    let mut guard = self.inner.lock().expect("decorators lock");
                    for rec in guard.tool_records.values_mut() {
                        if rec.tool_call_id == tr.tool_call_id && rec.result.is_some() {
                            rec.result = None;
                            rec.is_state_verification = false;
                        }
                    }
                }
                _ => {}
            },
            AgentSessionEvent::ToolExecutionStart {
                tool_call_id,
                parent_tool_call_id,
                ..
            } => {
                if parent_tool_call_id.is_some() {
                    return;
                }
                let assistant_ts = self.session.state().messages.iter().rev().find_map(|msg| {
                    match msg {
                        AgentMessage::Assistant(a)
                            if a.content.iter().any(|part| {
                                matches!(part, ContentBlock::ToolCall(tc) if tc.id == *tool_call_id)
                            }) =>
                        {
                            Some(a.timestamp)
                        }
                        _ => None,
                    }
                });
                let Some(message_timestamp) = assistant_ts else {
                    return;
                };
                let started_at = now_ms();
                let record = ToolExecutionRecord {
                    message_timestamp,
                    tool_call_id: tool_call_id.clone(),
                    started_at,
                    ended_at: None,
                    stage: None,
                    partial_details: None,
                    result: None,
                    is_state_verification: false,
                };
                let persisted = serde_json::to_value(&record).ok();
                {
                    let mut guard = self.inner.lock().expect("decorators lock");
                    let key = Self::tool_key(message_timestamp, tool_call_id);
                    guard.tool_records.insert(key.clone(), record);
                    guard.active_tools.insert(tool_call_id.clone(), key);
                }
                let _ = self.session.with_session_manager_mut(|sm| {
                    sm.append_custom_entry(TOOL_EXECUTION_CUSTOM_TYPE, persisted)
                });
            }
            AgentSessionEvent::ToolExecutionUpdate {
                tool_call_id,
                partial_result,
                parent_tool_call_id,
                ..
            } => {
                if parent_tool_call_id.is_some() {
                    return;
                }
                let stage = cst_kit::bitlocker::extract_progress_stage(&partial_result.details)
                    .map(str::to_owned);
                let partial_details =
                    (!partial_result.details.is_null()).then(|| partial_result.details.clone());
                if stage.is_some() || partial_details.is_some() {
                    let mut guard = self.inner.lock().expect("decorators lock");
                    if let Some(key) = guard.active_tools.get(tool_call_id).cloned()
                        && let Some(rec) = guard.tool_records.get_mut(&key)
                    {
                        if let Some(s) = stage {
                            rec.stage = Some(s);
                        }
                        if let Some(details) = partial_details {
                            rec.partial_details = Some(details);
                        }
                    }
                }
            }
            AgentSessionEvent::ToolExecutionEnd {
                tool_call_id,
                tool_name,
                result,
                is_error,
                duration_ms,
                parent_tool_call_id,
            } => {
                if parent_tool_call_id.is_some() {
                    return;
                }
                let now = now_ms();
                let persisted = {
                    let mut guard = self.inner.lock().expect("decorators lock");
                    let Some(key) = guard.active_tools.remove(tool_call_id) else {
                        return;
                    };
                    let Some(rec) = guard.tool_records.get_mut(&key) else {
                        return;
                    };
                    let ended_at = rec.started_at.max(now);
                    rec.ended_at = Some(ended_at);
                    rec.partial_details = None;
                    rec.result = Some(ToolResultMessage {
                        tool_call_id: tool_call_id.clone(),
                        tool_name: tool_name.clone(),
                        content: result.content.clone(),
                        details: (!result.details.is_null()).then(|| result.details.clone()),
                        is_error: *is_error,
                        timestamp: ended_at,
                        usage: None,
                        nested_calls: None,
                        duration_ms: *duration_ms,
                    });
                    serde_json::to_value(&*rec).ok()
                };
                let _ = self.session.with_session_manager_mut(|sm| {
                    sm.append_custom_entry(TOOL_EXECUTION_CUSTOM_TYPE, persisted)
                });
            }
            AgentSessionEvent::AgentEnd { will_retry, .. } => {
                let to_persist: Vec<Value> = {
                    let mut guard = self.inner.lock().expect("decorators lock");
                    if !*will_retry {
                        guard.pending_inputs.clear();
                        guard.pending_users.clear();
                        guard.current_work_started_at = None;
                    }
                    let active_keys: Vec<String> =
                        guard.active_tools.drain().map(|(_, k)| k).collect();
                    let now = now_ms();
                    let mut out = Vec::new();
                    for key in active_keys {
                        if let Some(rec) = guard.tool_records.get_mut(&key) {
                            rec.ended_at = Some(rec.started_at.max(now));
                            rec.partial_details = None;
                            if let Ok(val) = serde_json::to_value(&*rec) {
                                out.push(val);
                            }
                        }
                    }
                    out
                };
                for val in to_persist {
                    let _ = self.session.with_session_manager_mut(|sm| {
                        sm.append_custom_entry(TOOL_EXECUTION_CUSTOM_TYPE, Some(val))
                    });
                }
            }
            _ => {}
        }
    }

    pub async fn track_input<T, F, Fut>(&self, id: &str, action: F) -> Result<T, String>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, String>>,
    {
        self.inner
            .lock()
            .expect("decorators lock")
            .pending_inputs
            .push_back(id.to_owned());
        let res = action().await;
        self.forget_pending_input(id);
        res
    }

    fn forget_pending_input(&self, id: &str) {
        let mut guard = self.inner.lock().expect("decorators lock");
        if let Some(pos) = guard.pending_inputs.iter().position(|item| item == id) {
            guard.pending_inputs.remove(pos);
        }
    }

    pub fn register_pending_image_contexts(
        &self,
        client_message_id: &str,
        bindings: Vec<cst_kit::image_context::ImageEnvContextBinding>,
    ) {
        if bindings.is_empty() {
            return;
        }
        self.inner
            .lock()
            .expect("decorators lock")
            .pending_image_contexts
            .insert(client_message_id.to_owned(), bindings);
    }

    pub fn forget_pending_image_contexts(&self, client_message_id: &str) {
        self.session.release_inbox_input(client_message_id);
        self.inner
            .lock()
            .expect("decorators lock")
            .pending_image_contexts
            .remove(client_message_id);
    }

    /// Rebuilds the cached `image_env_contexts` map strictly from the active branch entries (`P1-18`).
    pub fn refresh_image_env_contexts_from_branch(&self, branch: &[SessionEntry]) {
        let map = cst_kit::image_context::collect_branch_image_env_contexts(branch);
        self.inner
            .lock()
            .expect("decorators lock")
            .image_env_contexts = map;
    }

    pub fn has_input_message(&self, id: &str) -> bool {
        self.inner
            .lock()
            .expect("decorators lock")
            .input_ids
            .values()
            .any(|v| v == id)
    }

    pub fn early_tool_result(
        &self,
        message_timestamp: u64,
        tool_call_id: &str,
    ) -> Option<ToolResultMessage> {
        let key = Self::tool_key(message_timestamp, tool_call_id);
        self.inner
            .lock()
            .expect("decorators lock")
            .tool_records
            .get(&key)
            .and_then(|rec| rec.result.clone())
    }

    pub fn verified_bitlocker_result(
        &self,
        message_timestamp: u64,
        tool_call_id: &str,
    ) -> Option<ToolResultMessage> {
        let key = Self::tool_key(message_timestamp, tool_call_id);
        self.inner
            .lock()
            .expect("decorators lock")
            .tool_records
            .get(&key)
            .filter(|rec| rec.is_state_verification)
            .and_then(|rec| rec.result.clone())
    }

    /// Decorates an `AgentMessage` for HTTP snapshot output (injects `clientMessageId`, `work`, and `execution`).
    pub fn decorate_message_for_snapshot(&self, message: &AgentMessage) -> Value {
        let mut value = serde_json::to_value(message).unwrap_or(Value::Null);
        self.decorate_message_value(&mut value, true);
        value
    }

    /// Projects an `AgentSessionEvent` for browser SSE streams, omitting internal `system`
    /// messages from `message_*`, `turn_end`, `entry_appended`, and `agent_end.messages`.
    pub fn project_browser_event(&self, event: &AgentSessionEvent) -> Option<Value> {
        match event {
            AgentSessionEvent::MessageStart { message }
            | AgentSessionEvent::MessageUpdate { message, .. }
            | AgentSessionEvent::MessageEnd { message }
            | AgentSessionEvent::TurnEnd { message, .. }
                if !is_browser_visible_message(message) =>
            {
                None
            }
            AgentSessionEvent::EntryAppended {
                entry: SessionEntry::Message(m),
            } if !is_browser_visible_message(&m.message) => None,
            AgentSessionEvent::ToolExecutionStart {
                parent_tool_call_id: Some(_),
                ..
            }
            | AgentSessionEvent::ToolExecutionUpdate {
                parent_tool_call_id: Some(_),
                ..
            }
            | AgentSessionEvent::ToolExecutionEnd {
                parent_tool_call_id: Some(_),
                ..
            } => None,
            AgentSessionEvent::AgentEnd {
                messages,
                will_retry,
            } => {
                let visible: Vec<Value> = messages
                    .iter()
                    .filter(|m| is_browser_visible_message(m))
                    .map(|m| {
                        let mut val = serde_json::to_value(m).unwrap_or(Value::Null);
                        self.decorate_message_value(&mut val, false);
                        strip_inline_images(&mut val);
                        val
                    })
                    .collect();
                Some(json!({
                    "type": "agent_end",
                    "messages": visible,
                    "willRetry": will_retry,
                }))
            }
            _ => Some(self.decorate_event(event)),
        }
    }

    /// Decorates an `AgentSessionEvent` for SSE streaming (injects `clientMessageId` on `message`).
    pub fn decorate_event(&self, event: &AgentSessionEvent) -> Value {
        let mut value = serde_json::to_value(event).unwrap_or(Value::Null);
        if let Some(msg) = value.get_mut("message") {
            self.decorate_message_value(msg, false);
            strip_inline_images(msg);
        }
        if let Some(msg) = value
            .get_mut("entry")
            .and_then(|entry| entry.get_mut("message"))
        {
            self.decorate_message_value(msg, false);
            strip_inline_images(msg);
        }
        if let Some(results) = value.get_mut("toolResults").and_then(Value::as_array_mut) {
            for result in results {
                strip_inline_images(result);
                enrich_runbook_tool_result_value(
                    result,
                    &self.kit_root,
                    self.disable_runbook_exec,
                    self.has_custom_runbook_executor,
                );
            }
        }
        if matches!(event, AgentSessionEvent::AutoRetryStart { .. })
            && let Some(obj) = value.as_object_mut()
        {
            let provider = self.session.model().provider;
            if !provider.trim().is_empty() {
                obj.insert("provider".to_owned(), Value::String(provider));
            }
            obj.insert("scheduledAt".to_owned(), Value::from(now_ms()));
        }
        if value.get("toolName").and_then(Value::as_str)
            == Some(cst_kit::codemode::CODEMODE_TOOL_NAME)
            && let Some(result) = value.get_mut("result")
        {
            omit_image_blocks(result);
        }
        if value
            .get("toolName")
            .and_then(Value::as_str)
            .is_some_and(cst_kit::runbook::is_runbook_tool)
            && let Some(result) = value.get_mut("result")
        {
            enrich_runbook_details_in_object(
                result,
                &self.kit_root,
                self.disable_runbook_exec,
                self.has_custom_runbook_executor,
            );
        }
        value
    }

    fn decorate_message_value(&self, msg: &mut Value, include_work_and_tools: bool) {
        let Some(role) = msg.get("role").and_then(Value::as_str).map(str::to_owned) else {
            return;
        };
        if role == "toolResult" {
            enrich_runbook_tool_result_value(
                msg,
                &self.kit_root,
                self.disable_runbook_exec,
                self.has_custom_runbook_executor,
            );
            return;
        }
        let Some(ts) = msg.get("timestamp").and_then(Value::as_u64) else {
            return;
        };

        let guard = self.inner.lock().expect("decorators lock");
        if role == "user" {
            let client_id = guard
                .input_ids
                .get(&ts)
                .or_else(|| guard.pending_users.get(&ts).map(|(id, _)| id))
                .cloned();
            let bindings = guard.image_env_contexts.get(&ts).cloned().or_else(|| {
                client_id
                    .as_deref()
                    .and_then(|cid| guard.pending_image_contexts.get(cid))
                    .cloned()
            });
            drop(guard);
            if let Some(client_id) = client_id
                && let Some(obj) = msg.as_object_mut()
            {
                obj.insert("clientMessageId".to_owned(), Value::String(client_id));
            }
            if let Some(bindings) = bindings
                && let Some(content) = msg.get_mut("content").and_then(Value::as_array_mut)
            {
                attach_image_env_contexts_to_content(content, &bindings);
            }
            return;
        }

        if role == "assistant" {
            if let Some(work) = guard.work_records.get(&ts)
                && let Some(obj) = msg.as_object_mut()
                && let Ok(work_val) = serde_json::to_value(work)
            {
                obj.insert("work".to_owned(), work_val);
            }
            if include_work_and_tools
                && let Some(content) = msg.get_mut("content").and_then(Value::as_array_mut)
            {
                for part in content {
                    if part.get("type").and_then(Value::as_str) != Some("toolCall") {
                        continue;
                    }
                    let Some(tc_id) = part.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let key = Self::tool_key(ts, tc_id);
                    if let Some(rec) = guard.tool_records.get(&key)
                        && let Some(part_obj) = part.as_object_mut()
                    {
                        let mut exec = serde_json::Map::new();
                        exec.insert("startedAt".to_owned(), json!(rec.started_at));
                        if let Some(ended_at) = rec.ended_at {
                            exec.insert("endedAt".to_owned(), json!(ended_at));
                        }
                        if let Some(stage) = &rec.stage {
                            exec.insert("stage".to_owned(), json!(stage));
                        }
                        if let Some(partial) = &rec.partial_details {
                            exec.insert("partialDetails".to_owned(), partial.clone());
                        }
                        if let Some(result) = &rec.result
                            && let Ok(mut res_val) =
                                serde_json::to_value(AgentMessage::ToolResult(result.clone()))
                        {
                            enrich_runbook_tool_result_value(
                                &mut res_val,
                                &self.kit_root,
                                self.disable_runbook_exec,
                                self.has_custom_runbook_executor,
                            );
                            exec.insert("result".to_owned(), res_val);
                        }
                        part_obj.insert("execution".to_owned(), Value::Object(exec));
                    }
                }
            }
        }
    }

    pub fn close(&self) {
        if let Some(unsub) = self._unsubscribe.lock().expect("unsub lock").take() {
            unsub();
        }
    }
}

// User attachments and codemode results are available in the HTTP snapshot.
// Sending their base64 payloads can overflow both the live and replay SSE queues.
fn strip_inline_images(message: &mut Value) {
    // turn_end.toolResults also carries untagged ToolResultMessage values.
    if message.get("role").and_then(Value::as_str) == Some("user")
        || message.get("toolName").and_then(Value::as_str)
            == Some(cst_kit::codemode::CODEMODE_TOOL_NAME)
    {
        omit_image_blocks(message);
    }
}

fn omit_image_blocks(result: &mut Value) {
    if let Some(obj) = result.as_object_mut()
        && let Some(blocks) = obj.get_mut("content").and_then(Value::as_array_mut)
    {
        let before = blocks.len();
        blocks.retain(|block| block.get("type").and_then(Value::as_str) != Some("image"));
        if blocks.len() != before {
            obj.insert("contentPending".to_owned(), Value::Bool(true));
        }
    }
}

fn enrich_runbook_tool_result_value(
    msg: &mut Value,
    kit_root: &std::path::Path,
    disable_runbook_exec: bool,
    has_custom_runbook_executor: bool,
) {
    if msg
        .get("toolName")
        .and_then(Value::as_str)
        .is_some_and(cst_kit::runbook::is_runbook_tool)
    {
        enrich_runbook_details_in_object(
            msg,
            kit_root,
            disable_runbook_exec,
            has_custom_runbook_executor,
        );
    }
}

/// Attaches server-authoritative `machineMatched`, `execAvailable`, and per-step `stepPolicies`
/// (`executable`, `requiresConfirm`, optional `blockedReason`) onto outgoing runbook projections
/// without mutating stored JSONL or `data/plans/` files.
fn enrich_runbook_details_in_object(
    container: &mut Value,
    kit_root: &std::path::Path,
    disable_runbook_exec: bool,
    has_custom_runbook_executor: bool,
) {
    let Some(rb) = container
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
    let level = match rb.get("level").and_then(Value::as_str) {
        Some("safe") => cst_kit::runbook::model::Level::Safe,
        Some("low") => cst_kit::runbook::model::Level::Low,
        _ => cst_kit::runbook::model::Level::Confirm,
    };
    let exec_disabled = disable_runbook_exec || cst_os::runbook_exec_opt_out();
    let exec_available = !exec_disabled
        && (has_custom_runbook_executor
            || cst_kit::runbook::exec::runbook_exec_available_for_root(kit_root));
    let machine_matched = cst_kit::runbook::exec::plan_matches_current_machine(
        rb.get("machineFingerprint").and_then(Value::as_str),
    );
    let legacy_engine = rb.get("engine").and_then(Value::as_str)
        != Some(cst_kit::runbook::model::BUNDLED_PWSH7_ENGINE);
    let elevated = cst_os::is_elevated().unwrap_or(false);
    let policies: Vec<Value> = rb
        .get("commands")
        .and_then(Value::as_array)
        .map(|cmds| {
            cmds.iter()
                .map(|cmd| {
                    let shell_str = cmd.get("shell").and_then(Value::as_str).unwrap_or("cmd");
                    let shell = if shell_str.eq_ignore_ascii_case("powershell") {
                        cst_kit::runbook::model::Shell::Powershell
                    } else {
                        cst_kit::runbook::model::Shell::Cmd
                    };
                    let command = cmd
                        .get("command")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let summary = cmd
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let admin = cmd.get("admin").and_then(Value::as_bool).unwrap_or(false);
                    if shell != cst_kit::runbook::model::Shell::Powershell || legacy_engine {
                        return json!({
                            "executable": false,
                            "requiresConfirm": false,
                        });
                    }
                    let item = cst_kit::runbook::model::RunbookItem {
                        summary,
                        command,
                        shell,
                        admin,
                    };
                    match cst_kit::runbook::guard::inspect_for_execution(
                        &item,
                        level,
                        Some(kit_root),
                    ) {
                        cst_kit::runbook::guard::GuardDecision::Allow {
                            requires_confirm, ..
                        } => json!({
                            "executable": exec_available && machine_matched,
                            "requiresConfirm": requires_confirm,
                        }),
                        cst_kit::runbook::guard::GuardDecision::Block { reason } => json!({
                            "executable": false,
                            "requiresConfirm": false,
                            "blockedReason": reason,
                        }),
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    rb.insert("execAvailable".to_owned(), json!(exec_available));
    rb.insert("elevated".to_owned(), json!(elevated));
    if exec_disabled {
        rb.insert("execDisabled".to_owned(), json!(true));
    }
    if legacy_engine {
        rb.insert("legacyEngine".to_owned(), json!(true));
    }
    rb.insert("machineMatched".to_owned(), json!(machine_matched));
    rb.insert("stepPolicies".to_owned(), Value::Array(policies));
}

fn attach_image_env_contexts_to_content(
    content: &mut [Value],
    bindings: &[cst_kit::image_context::ImageEnvContextBinding],
) {
    use base64::Engine as _;
    use sha2::{Digest as _, Sha256};

    if bindings.is_empty() {
        return;
    }

    let mut used = vec![false; bindings.len()];
    let mut image_idx = 0usize;
    for part in content.iter_mut() {
        let Some(obj) = part.as_object_mut() else {
            continue;
        };
        if obj.get("type").and_then(Value::as_str) != Some("image") {
            continue;
        }
        let sha = obj
            .get("data")
            .and_then(Value::as_str)
            .and_then(|b64| base64::engine::general_purpose::STANDARD.decode(b64).ok())
            .map(|bytes| format!("{:x}", Sha256::digest(&bytes)));

        // P1-17: Require exact `(image_index, image_sha256)` match when `image_index` is stored,
        // or exact `image_sha256` match for legacy entries; NEVER fall back on mismatched hashes.
        if let Some(ref actual_sha) = sha {
            let matched_pos = bindings
                .iter()
                .enumerate()
                .find(|(idx, b)| {
                    !used[*idx] && b.image_index == Some(image_idx) && b.image_sha256 == *actual_sha
                })
                .or_else(|| {
                    bindings.iter().enumerate().find(|(idx, b)| {
                        !used[*idx] && b.image_index.is_none() && b.image_sha256 == *actual_sha
                    })
                })
                .map(|(idx, _)| idx);

            if let Some(pos) = matched_pos {
                used[pos] = true;
                obj.insert("envContext".to_owned(), bindings[pos].env_context.clone());
            }
        }
        image_idx += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_images_are_fetched_from_snapshots_instead_of_sse() {
        for mut message in [json!({"role": "user"}), json!({"toolName": "codemode"})] {
            message["content"] =
                json!([{"type": "text", "text": "summary"}, {"type": "image", "data": "..."}]);
            strip_inline_images(&mut message);
            assert_eq!(message["contentPending"], true);
            assert_eq!(
                message["content"],
                json!([{"type": "text", "text": "summary"}])
            );
        }
    }

    #[test]
    fn tool_execution_record_skips_ephemeral_partial_details_on_serialize() {
        let rec = ToolExecutionRecord {
            message_timestamp: 1234,
            tool_call_id: "call_cm_1".to_owned(),
            started_at: 1235,
            ended_at: None,
            stage: None,
            partial_details: Some(json!({
                "title": "收集配置",
                "calls": [{ "id": "n1", "name": "sys", "status": "running" }]
            })),
            result: None,
            is_state_verification: false,
        };
        let persisted = serde_json::to_value(&rec).expect("serialize record");
        assert!(persisted.get("partialDetails").is_none());
        let roundtrip: ToolExecutionRecord =
            serde_json::from_value(persisted).expect("deserialize record");
        assert!(roundtrip.partial_details.is_none());
    }
}
