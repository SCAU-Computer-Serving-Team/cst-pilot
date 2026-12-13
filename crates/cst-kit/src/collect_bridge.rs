//! Session, model, tool, and BitLocker collection bridge (`crates/cst-kit/src/collect_bridge.rs`)
//! publishing structured facts to [`cst_collect::CollectionHub`] without altering [`crate::telemetry`].

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cst_collect::{
    CollectedPayload, CollectionHub, ErrorDetail, EventDomain, InFlightTracker, ModelAttributes,
    SessionAttributes, SeverityLevel, ToolAttributes, emit_collected, extract_tool_result_features,
    normalize_tool_scope, redact_hard_credentials, resolve_provider_currency, sanitize_url_or_path,
    summarize_tool_arguments,
};
use pi_agent::{AgentMessage, AgentToolResult, BoxFuture};
use pi_ai::{AssistantMessageEvent, StopReason, UserContentBlock};
use pi_session::{
    AgentSessionEvent, BoundaryEventKind, CompactionReason, ExtensionContext, ExtensionRegistrar,
    InputEventResult, InputSource, SessionBeforeEventOutput, SessionLifecycleEvent,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::bitlocker::{
    BitLockerAnswer, BitLockerHostChannel, BitLockerPendingKind, model::Volume,
};

struct ActiveSessionState {
    session_id: String,
    generation: u64,
    turn_id: u64,
    agent_started_at: Option<Instant>,
}

/// Session-scoped collection bridge reused across `reload` generations on a single session host.
pub(crate) struct SessionCollectBridge {
    hub: Arc<CollectionHub>,
    channel: String,
    cwd: String,
    currency: Option<BTreeMap<String, String>>,
    next_generation: AtomicU64,
    state: Mutex<ActiveSessionState>,
    tracker: InFlightTracker,
}

impl SessionCollectBridge {
    pub(crate) fn new(
        hub: Arc<CollectionHub>,
        channel: impl Into<String>,
        cwd: impl Into<String>,
        currency: Option<BTreeMap<String, String>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            hub,
            channel: channel.into(),
            cwd: cwd.into(),
            currency,
            next_generation: AtomicU64::new(1),
            state: Mutex::new(ActiveSessionState {
                session_id: String::new(),
                generation: 0,
                turn_id: 0,
                agent_started_at: None,
            }),
            tracker: InFlightTracker::new(),
        })
    }

    fn snapshot_ids(&self) -> (String, u64, u64) {
        let guard = self.state.lock().expect("collect bridge state");
        let sid = if guard.session_id.is_empty() {
            None
        } else {
            Some(guard.session_id.clone())
        };
        (sid.unwrap_or_default(), guard.generation, guard.turn_id)
    }

    pub(crate) fn on_session_event(&self, event: AgentSessionEvent) {
        match event {
            AgentSessionEvent::CompactionEnd {
                reason,
                result,
                aborted,
                error_message,
                ..
            } => {
                let (sid, generation, _) = self.snapshot_ids();
                let sid_opt = (!sid.is_empty()).then_some(sid);
                let overflow = reason == CompactionReason::Overflow;
                let (level, outcome, msg_label, tokens_before, err_detail) =
                    if let Some(res) = result {
                        (
                            SeverityLevel::Info,
                            "completed",
                            "上下文压缩完成",
                            Some(res.tokens_before),
                            None,
                        )
                    } else if let Some(err_msg) = error_message {
                        (
                            SeverityLevel::Error,
                            "failed",
                            "上下文压缩失败",
                            None,
                            Some(ErrorDetail::new(
                                "compaction_failed",
                                redact_hard_credentials(&err_msg),
                            )),
                        )
                    } else if aborted {
                        (
                            SeverityLevel::Warn,
                            "skipped",
                            "上下文压缩已取消跳过",
                            None,
                            None,
                        )
                    } else {
                        (
                            SeverityLevel::Info,
                            "skipped",
                            "上下文压缩无需执行",
                            None,
                            None,
                        )
                    };

                emit_collected!(
                    &self.hub,
                    EventDomain::Session,
                    level,
                    "session.compaction_end",
                    msg_label => |d| {
                        let mut draft = d
                            .with_session_id(sid_opt)
                            .with_attributes(CollectedPayload::session(SessionAttributes {
                                channel: Some(self.channel.clone()),
                                session_generation: Some(generation),
                                tokens_before_compaction: tokens_before,
                                triggered_by_overflow: Some(overflow),
                                compaction_outcome: Some(outcome.to_owned()),
                                ..Default::default()
                            }));
                        if let Some(err) = err_detail {
                            draft = draft.with_error(err);
                        }
                        draft
                    }
                );
            }
            AgentSessionEvent::AutoRetryStart {
                attempt,
                delay_ms,
                error_message,
                ..
            } => {
                let (sid, _, _) = self.snapshot_ids();
                let sid_opt = (!sid.is_empty()).then_some(sid);
                let safe_err = redact_hard_credentials(&error_message);
                emit_collected!(
                    &self.hub,
                    EventDomain::Model,
                    SeverityLevel::Warn,
                    "model.attempt_completed",
                    format!("会话级模型自动重试已排程（第 {attempt} 次）") => |d| d
                        .with_session_id(sid_opt)
                        .with_attributes(CollectedPayload::model(ModelAttributes {
                            attempt_index: Some(attempt),
                            retry_delay_ms: Some(delay_ms),
                            stop_reason: Some("auto_retry_scheduled".to_owned()),
                            ..Default::default()
                        }))
                        .with_error(ErrorDetail::new("auto_retry_scheduled", safe_err))
                );
            }
            AgentSessionEvent::AutoRetryEnd {
                success,
                attempt,
                final_error,
            } => {
                let (sid, _, _) = self.snapshot_ids();
                let sid_opt = (!sid.is_empty()).then_some(sid);
                let level = if success {
                    SeverityLevel::Info
                } else {
                    SeverityLevel::Error
                };
                let retry_outcome = if success {
                    "auto_retry_recovered"
                } else {
                    "auto_retry_exhausted"
                };
                emit_collected!(
                    &self.hub,
                    EventDomain::Model,
                    level,
                    "model.attempt_completed",
                    format!(
                        "会话级模型自动重试结束：{}",
                        if success { "已恢复" } else { "最终失败" }
                    ) => |d| {
                        let mut draft = d
                            .with_session_id(sid_opt)
                            .with_attributes(CollectedPayload::model(ModelAttributes {
                                attempt_index: Some(attempt),
                                stop_reason: Some(retry_outcome.to_owned()),
                                ..Default::default()
                            }));
                        if let Some(err_msg) = final_error {
                            draft = draft.with_error(ErrorDetail::new(
                                "auto_retry_exhausted",
                                redact_hard_credentials(&err_msg),
                            ));
                        }
                        draft
                    }
                );
            }
            _ => {}
        }
    }

    pub(crate) fn register(self: &Arc<Self>, api: &mut ExtensionRegistrar) {
        let bridge = self.clone();
        api.on_input(move |event, ctx| {
            let (_, generation, _) = bridge.snapshot_ids();
            let sid = ctx.session_id();
            let source_str = match event.source {
                InputSource::Interactive => "interactive",
                InputSource::Rpc => "rpc",
                InputSource::Extension => "extension",
            };
            let input_chars = event.text.chars().count();
            let attachment_count = event.images.as_ref().map_or(0, Vec::len);
            emit_collected!(
                &bridge.hub,
                EventDomain::Session,
                SeverityLevel::Info,
                "session.input",
                "收到会话输入" => |d| d
                    .with_session_id(Some(sid))
                    .with_attributes(CollectedPayload::session(SessionAttributes {
                        channel: Some(bridge.channel.clone()),
                        session_generation: Some(generation),
                        input_source: Some(source_str.to_owned()),
                        input_chars: Some(input_chars),
                        attachment_count: Some(attachment_count),
                        ..Default::default()
                    }))
            );
            async { Ok(Some(InputEventResult::Continue)) }
        });

        let bridge = self.clone();
        api.on_before_provider_headers(Arc::new(move |_, ctx| {
            let sid = ctx.session_id();
            let (_, generation, turn_id) = bridge.snapshot_ids();
            let (provider, model_id, endpoint_url) = match ctx.model() {
                Some(m) => (
                    m.provider.clone(),
                    m.id.clone(),
                    (!m.base_url.trim().is_empty()).then(|| sanitize_url_or_path(&m.base_url)),
                ),
                None => (String::new(), String::new(), None),
            };
            let pre_ctx = ctx.get_context_usage();
            let pre_context_tokens = pre_ctx.as_ref().and_then(|u| u.tokens);
            let pre_context_window = pre_ctx.as_ref().map(|u| u.context_window);
            let thinking = ctx.thinking_level().as_str().to_owned();
            bridge
                .tracker
                .start_model_request(generation, turn_id, &provider, &model_id, &thinking);
            let obs_hub = bridge.hub.clone();
            let obs_sid = sid.clone();
            let obs_provider = provider.clone();
            let obs_model_id = model_id.clone();
            let obs_thinking = thinking.clone();
            pi_ai::install_task_retry_observer(Arc::new(move |report| {
                let (level, attempt_stop) = if report.error_summary.is_none() {
                    (SeverityLevel::Info, "http_attempt_succeeded")
                } else if report.will_retry {
                    (SeverityLevel::Warn, "http_attempt_retrying")
                } else {
                    (SeverityLevel::Error, "http_attempt_failed")
                };
                let err_detail = report
                    .error_summary
                    .map(|m| ErrorDetail::new("http_attempt_failed", redact_hard_credentials(m)));
                emit_collected!(
                    &obs_hub,
                    EventDomain::Model,
                    level,
                    "model.attempt_completed",
                    format!(
                        "模型 HTTP 请求尝试结束（attempt={}，willRetry={}）",
                        report.attempt_index, report.will_retry
                    ) => |d| {
                        let mut draft = d
                            .with_session_id(Some(obs_sid.clone()))
                            .with_attributes(CollectedPayload::model(ModelAttributes {
                                provider: (!obs_provider.is_empty()).then(|| obs_provider.clone()),
                                model_id: (!obs_model_id.is_empty()).then(|| obs_model_id.clone()),
                                thinking_level: (!obs_thinking.is_empty()).then(|| obs_thinking.clone()),
                                attempt_index: Some(report.attempt_index),
                                http_status: report.http_status,
                                stop_reason: Some(attempt_stop.to_owned()),
                                ..Default::default()
                            }));
                        if let Some(err) = err_detail {
                            draft = draft.with_error(err);
                        }
                        draft
                    }
                );
            }));
            emit_collected!(
                &bridge.hub,
                EventDomain::Model,
                SeverityLevel::Debug,
                "model.request_start",
                "发起模型推理请求" => |d| d
                    .with_session_id(Some(sid))
                    .with_attributes(CollectedPayload::model(ModelAttributes {
                        provider: Some(provider),
                        model_id: Some(model_id),
                        thinking_level: Some(thinking),
                        context_tokens: pre_context_tokens,
                        context_window_tokens: pre_context_window,
                        endpoint_url,
                        ..Default::default()
                    }))
            );
            Box::pin(async { Ok(()) })
        }));

        let bridge = self.clone();
        api.on_after_provider_response(move |event, ctx| {
            let sid = ctx.session_id();
            let (_, generation, turn_id) = bridge.snapshot_ids();
            let gateway_id = event
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("x-oneapi-request-id"))
                .map(|(_, val)| val.trim().to_owned())
                .filter(|v| !v.is_empty());
            bridge
                .tracker
                .record_gateway_request_id(generation, turn_id, gateway_id.as_deref());
            let (provider, model_id) = match ctx.model() {
                Some(m) => (Some(m.provider), Some(m.id)),
                None => (None, None),
            };
            let level = if (200..300).contains(&event.status) {
                SeverityLevel::Debug
            } else {
                SeverityLevel::Error
            };
            emit_collected!(
                &bridge.hub,
                EventDomain::Model,
                level,
                "model.response_headers",
                format!("收到模型响应头 HTTP {}", event.status) => |d| d
                    .with_session_id(Some(sid))
                    .with_gateway_request_id(gateway_id)
                    .with_attributes(CollectedPayload::model(ModelAttributes {
                        provider,
                        model_id,
                        http_status: Some(event.status),
                        ..Default::default()
                    }))
            );
            async { Ok(()) }
        });

        let bridge = self.clone();
        api.on_turn_end(move |event, ctx| {
            if let BoundaryEventKind::TurnEnd { message, .. } = event.kind {
                let sid = ctx.session_id();
                let (_, generation, turn_id) = bridge.snapshot_ids();
                let tracked = bridge.tracker.finish_model_request(generation, turn_id);
                let context_usage = ctx.get_context_usage();
                let context_tokens = context_usage.as_ref().and_then(|u| u.tokens);
                let context_window_tokens = context_usage.as_ref().map(|u| u.context_window);

                if let AgentMessage::Assistant(ref msg) = message {
                    let stop_str = match msg.stop_reason {
                        StopReason::Stop => "stop",
                        StopReason::Length => "length",
                        StopReason::ToolUse => "tool_use",
                        StopReason::Error => "error",
                        StopReason::Aborted => "aborted",
                        StopReason::Pending => "pending",
                        StopReason::Deferred => "deferred",
                    };
                    let level = match msg.stop_reason {
                        StopReason::Error => SeverityLevel::Error,
                        StopReason::Aborted => SeverityLevel::Warn,
                        _ => SeverityLevel::Info,
                    };
                    let currency =
                        resolve_provider_currency(&msg.provider, bridge.currency.as_ref());
                    let estimated_cost = if msg.provider == "cstoa" {
                        None
                    } else if msg.usage.cost.total.is_finite() && msg.usage.cost.total >= 0.0 {
                        Some(msg.usage.cost.total)
                    } else {
                        None
                    };
                    let thinking = tracked
                        .as_ref()
                        .map(|t| t.thinking_level.clone())
                        .filter(|s| !s.is_empty());
                    let gateway_id = tracked.as_ref().and_then(|t| t.gateway_request_id.clone());
                    let first_delta_ms = tracked.as_ref().and_then(|t| t.first_delta_ms);
                    let duration_ms = tracked.as_ref().map(|t| t.duration_ms);
                    let err_detail = if msg.stop_reason == StopReason::Error {
                        msg.error_message
                            .as_ref()
                            .filter(|s| !s.is_empty())
                            .map(|m| {
                                ErrorDetail::new("model_turn_error", redact_hard_credentials(m))
                            })
                    } else {
                        None
                    };

                    emit_collected!(
                        &bridge.hub,
                        EventDomain::Model,
                        level,
                        "model.turn_end",
                        format!("模型推理轮次结束：{stop_str}") => |d| {
                            let mut draft = d
                                .with_session_id(Some(sid))
                                .with_gateway_request_id(gateway_id)
                                .with_duration_ms(duration_ms)
                                .with_attributes(CollectedPayload::model(ModelAttributes {
                                    provider: Some(msg.provider.clone()),
                                    model_id: Some(msg.model.clone()),
                                    thinking_level: thinking,
                                    first_delta_ms,
                                    input_tokens: Some(msg.usage.input),
                                    output_tokens: Some(msg.usage.output),
                                    cache_read_tokens: Some(msg.usage.cache_read),
                                    cache_write_tokens: Some(msg.usage.cache_write),
                                    total_tokens: Some(msg.usage.total_tokens),
                                    estimated_cost,
                                    currency: (!currency.is_empty()).then(|| currency.to_owned()),
                                    stop_reason: Some(stop_str.to_owned()),
                                    context_tokens,
                                    context_window_tokens,
                                    ..Default::default()
                                }));
                            if let Some(err) = err_detail {
                                draft = draft.with_error(err);
                            }
                            draft
                        }
                    );
                } else {
                    let duration_ms = tracked.as_ref().map(|t| t.duration_ms);
                    let gateway_id = tracked.as_ref().and_then(|t| t.gateway_request_id.clone());
                    emit_collected!(
                        &bridge.hub,
                        EventDomain::Model,
                        SeverityLevel::Warn,
                        "model.turn_end",
                        "模型轮次结束（无助手消息）" => |d| d
                            .with_session_id(Some(sid))
                            .with_gateway_request_id(gateway_id)
                            .with_duration_ms(duration_ms)
                            .with_attributes(CollectedPayload::model(ModelAttributes {
                                context_tokens,
                                context_window_tokens,
                                ..Default::default()
                            }))
                    );
                }
            }
            async { Ok(None) }
        });

        for name in [
            "session_start",
            "session_shutdown",
            "session_tree",
            "agent_start",
            "agent_settled",
            "turn_start",
            "message_update",
            "tool_execution_start",
            "tool_execution_end",
        ] {
            let bridge = self.clone();
            api.on_lifecycle(name, move |event, ctx| {
                let bridge = bridge.clone();
                async move {
                    bridge.on_lifecycle_event(event, ctx);
                    Ok(SessionBeforeEventOutput::None)
                }
            });
        }
    }

    fn on_lifecycle_event(&self, event: SessionLifecycleEvent, ctx: ExtensionContext) {
        let sid = ctx.session_id();
        match event {
            SessionLifecycleEvent::SessionStart { reason, .. } => {
                let generation = {
                    let mut guard = self.state.lock().expect("collect bridge state");
                    if reason == "reload" && guard.session_id == sid && guard.generation > 0 {
                        guard.generation
                    } else {
                        if guard.generation > 0 {
                            self.tracker.clear_session_generation(guard.generation);
                        }
                        let next = self.next_generation.fetch_add(1, Ordering::Relaxed);
                        guard.session_id = sid.clone();
                        guard.generation = next;
                        guard.turn_id = 0;
                        guard.agent_started_at = None;
                        next
                    }
                };
                emit_collected!(
                    &self.hub,
                    EventDomain::Session,
                    SeverityLevel::Info,
                    "session.start",
                    format!("会话已就绪：{reason}") => |d| d
                        .with_session_id(Some(sid))
                        .with_attributes(CollectedPayload::session(SessionAttributes {
                            channel: Some(self.channel.clone()),
                            session_generation: Some(generation),
                            start_reason: Some(reason),
                            cwd: Some(self.cwd.clone()),
                            ..Default::default()
                        }))
                );
            }
            SessionLifecycleEvent::SessionShutdown { reason, .. } => {
                let (_, generation, _) = self.snapshot_ids();
                let entries = pi_session::build_context_entries(&ctx.session_branch(), None, None)
                    .len() as u64;
                self.tracker.clear_session_generation(generation);
                emit_collected!(
                    &self.hub,
                    EventDomain::Session,
                    SeverityLevel::Info,
                    "session.end",
                    format!("会话关闭：{reason}") => |d| d
                        .with_session_id(Some(sid))
                        .with_attributes(CollectedPayload::session(SessionAttributes {
                            channel: Some(self.channel.clone()),
                            session_generation: Some(generation),
                            end_reason: Some(reason),
                            context_entry_count: Some(entries),
                            ..Default::default()
                        }))
                );
            }
            SessionLifecycleEvent::SessionTree { new_leaf_id, .. } => {
                let (_, generation, _) = self.snapshot_ids();
                emit_collected!(
                    &self.hub,
                    EventDomain::Session,
                    SeverityLevel::Info,
                    "session.branch_switched",
                    "会话分支已切换" => |d| d
                        .with_session_id(Some(sid))
                        .with_attributes(CollectedPayload::session(SessionAttributes {
                            channel: Some(self.channel.clone()),
                            session_generation: Some(generation),
                            target_entry_id: new_leaf_id,
                            ..Default::default()
                        }))
                );
            }
            SessionLifecycleEvent::AgentStart => {
                let generation = {
                    let mut guard = self.state.lock().expect("collect bridge state");
                    guard.agent_started_at = Some(Instant::now());
                    guard.generation
                };
                emit_collected!(
                    &self.hub,
                    EventDomain::Session,
                    SeverityLevel::Info,
                    "session.agent_start",
                    "Agent 开始执行" => |d| d
                        .with_session_id(Some(sid))
                        .with_attributes(CollectedPayload::session(SessionAttributes {
                            channel: Some(self.channel.clone()),
                            session_generation: Some(generation),
                            ..Default::default()
                        }))
                );
            }
            SessionLifecycleEvent::AgentSettled { .. } => {
                let (generation, dur_ms) = {
                    let mut guard = self.state.lock().expect("collect bridge state");
                    let dur = guard
                        .agent_started_at
                        .take()
                        .map(|started| started.elapsed().as_millis() as u64);
                    (guard.generation, dur)
                };
                // Reclaim any tool entries left unfinished by cancellation/abort (`P1-05`).
                for (key, timing) in self.tracker.drain_unfinished_tools(generation) {
                    emit_collected!(
                        &self.hub,
                        EventDomain::Tool,
                        SeverityLevel::Warn,
                        "tool.execution_end",
                        format!("工具 {} 随会话轮次中断取消结束", timing.tool_name) => |d| d
                            .with_session_id(Some(sid.clone()))
                            .with_tool_call_id(Some(key.tool_call_id))
                            .with_duration_ms(Some(timing.duration_ms))
                            .with_attributes(CollectedPayload::tool(ToolAttributes {
                                tool_name: timing.tool_name,
                                tool_scope: timing.tool_scope,
                                is_error: Some(true),
                                ..Default::default()
                            }))
                            .with_error(ErrorDetail::new(
                                "tool_cancelled",
                                "工具调用在轮次落定时未完成（已取消或中断）",
                            ))
                    );
                }
                emit_collected!(
                    &self.hub,
                    EventDomain::Session,
                    SeverityLevel::Info,
                    "session.agent_settled",
                    "Agent 轮次已落定" => |d| d
                        .with_session_id(Some(sid))
                        .with_duration_ms(dur_ms)
                        .with_attributes(CollectedPayload::session(SessionAttributes {
                            channel: Some(self.channel.clone()),
                            session_generation: Some(generation),
                            ..Default::default()
                        }))
                );
            }
            SessionLifecycleEvent::TurnStart { .. } => {
                let (generation, turn_id) = {
                    let mut guard = self.state.lock().expect("collect bridge state");
                    guard.turn_id = guard.turn_id.saturating_add(1);
                    (guard.generation, guard.turn_id)
                };
                let _ = turn_id;
                emit_collected!(
                    &self.hub,
                    EventDomain::Session,
                    SeverityLevel::Debug,
                    "session.turn_start",
                    "推理轮次开始" => |d| d
                        .with_session_id(Some(sid))
                        .with_attributes(CollectedPayload::session(SessionAttributes {
                            channel: Some(self.channel.clone()),
                            session_generation: Some(generation),
                            ..Default::default()
                        }))
                );
            }
            SessionLifecycleEvent::MessageUpdate {
                assistant_message_event,
                ..
            } => {
                // Only count non-empty content deltas (`ToolCallStart` has no content bytes yet, `P1-05`).
                let delta_kind = match &assistant_message_event {
                    AssistantMessageEvent::TextDelta { delta, .. } if !delta.is_empty() => {
                        Some("text")
                    }
                    AssistantMessageEvent::ThinkingDelta { delta, .. } if !delta.is_empty() => {
                        Some("thinking")
                    }
                    AssistantMessageEvent::ToolCallDelta { delta, .. } if !delta.is_empty() => {
                        Some("tool_call")
                    }
                    _ => None,
                };
                if let Some(kind) = delta_kind {
                    let (_, generation, turn_id) = self.snapshot_ids();
                    if let Some(obs) = self.tracker.record_first_delta(generation, turn_id) {
                        emit_collected!(
                            &self.hub,
                            EventDomain::Model,
                            SeverityLevel::Debug,
                            "model.first_delta",
                            "收到首个非空模型流增量" => |d| d
                                .with_session_id(Some(sid))
                                .with_gateway_request_id(obs.gateway_request_id)
                                .with_attributes(CollectedPayload::model(ModelAttributes {
                                    first_delta_ms: Some(obs.first_delta_ms),
                                    delta_kind: Some(kind.to_owned()),
                                    ..Default::default()
                                }))
                        );
                    }
                }
            }
            SessionLifecycleEvent::ToolExecutionStart {
                tool_call_id,
                tool_name,
                args,
                parent_tool_call_id,
            } => {
                if parent_tool_call_id.is_some() {
                    return;
                }
                let (_, generation, turn_id) = self.snapshot_ids();
                let scope = normalize_tool_scope(&tool_name, &args);
                self.tracker.start_tool(
                    generation,
                    turn_id,
                    tool_call_id.clone(),
                    tool_name.clone(),
                    scope.clone(),
                );
                if self.hub.is_enabled(EventDomain::Tool, SeverityLevel::Debug) {
                    let summary = summarize_tool_arguments(&tool_name, &args);
                    emit_collected!(
                        &self.hub,
                        EventDomain::Tool,
                        SeverityLevel::Debug,
                        "tool.execution_start",
                        format!("开始执行工具 {tool_name}") => |d| d
                            .with_session_id(Some(sid))
                            .with_tool_call_id(Some(tool_call_id))
                            .with_attributes(CollectedPayload::tool(ToolAttributes {
                                tool_name,
                                tool_scope: scope,
                                arguments_summary: Some(summary),
                                ..Default::default()
                            }))
                    );
                }
            }
            SessionLifecycleEvent::ToolExecutionEnd {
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
                let (_, generation, turn_id) = self.snapshot_ids();
                let tracked = self.tracker.finish_tool(generation, turn_id, &tool_call_id);
                let scope = tracked.as_ref().and_then(|t| t.tool_scope.clone());
                let effective_duration = duration_ms.or_else(|| tracked.map(|t| t.duration_ms));
                self.emit_tool_end_and_substages(
                    sid,
                    tool_call_id,
                    tool_name,
                    scope,
                    &result,
                    is_error,
                    effective_duration,
                );
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_tool_end_and_substages(
        &self,
        sid: String,
        tool_call_id: String,
        tool_name: String,
        tool_scope: Option<String>,
        result: &AgentToolResult,
        is_error: bool,
        duration_ms: Option<u64>,
    ) {
        let concatenated_text: String = result
            .content
            .iter()
            .filter_map(|block| match block {
                UserContentBlock::Text(text) => Some(text.text.as_str()),
                _ => None,
            })
            .collect();

        let features = extract_tool_result_features(
            &tool_name,
            tool_scope.as_deref(),
            is_error,
            &concatenated_text,
            &result.details,
        );

        let details = &result.details;
        let index_mode = details
            .get("indexMode")
            .or_else(|| details.pointer("/usage/indexMode"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let fallback_reason = details
            .get("degradedFrom")
            .or_else(|| details.pointer("/usage/degradedFrom"))
            .or_else(|| details.get("fallbackReason"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let volume_path = details
            .get("volume")
            .or_else(|| details.pointer("/bitlocker/volume"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let runbook_path = details
            .get("path")
            .or_else(|| details.pointer("/runbook/path"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let unreadable_count = details.get("unreadableCount").and_then(Value::as_u64);
        let queue_wait_ms = details.get("queueWaitMs").and_then(Value::as_u64);
        let mut encoding_counts = BTreeMap::new();
        if let Some(enc_obj) = details.get("encodingCounts").and_then(Value::as_object) {
            for (k, v) in enc_obj {
                if let Some(n) = v.as_u64() {
                    encoding_counts.insert(k.clone(), n);
                }
            }
        }

        // Emit internal diagnostic substage if storage/search/eventlog reported sub-channel details.
        if index_mode.is_some()
            || fallback_reason.is_some()
            || unreadable_count.is_some()
            || queue_wait_ms.is_some()
            || !encoding_counts.is_empty()
        {
            let sub_level = if fallback_reason.is_some() || unreadable_count.unwrap_or(0) > 0 {
                SeverityLevel::Warn
            } else {
                SeverityLevel::Debug
            };
            emit_collected!(
                &self.hub,
                EventDomain::Tool,
                sub_level,
                "tool.substage_completed",
                format!("工具 {tool_name} 内部子阶段完成") => |d| d
                    .with_session_id(Some(sid.clone()))
                    .with_tool_call_id(Some(tool_call_id.clone()))
                    .with_attributes(CollectedPayload::tool(ToolAttributes {
                        tool_name: tool_name.clone(),
                        tool_scope: tool_scope.clone(),
                        substage_name: Some("engine_diagnostics".to_owned()),
                        volume_path: volume_path.clone(),
                        index_mode: index_mode.clone(),
                        fallback_reason: fallback_reason.clone(),
                        queue_wait_ms,
                        unreadable_count,
                        scan_truncated: Some(features.is_truncated),
                        encoding_counts: encoding_counts.clone(),
                        ..Default::default()
                    }))
            );
        }

        let err_detail = if is_error {
            let raw_msg = if matches!(
                tool_name.as_str(),
                crate::codemode::CODEMODE_TOOL_NAME | crate::pwsh::PWSH_TOOL_NAME
            ) {
                match details.get("errorKind").and_then(Value::as_str) {
                    Some("timeout") => "脚本执行超时。",
                    Some("aborted" | "cancelled") => "脚本执行已取消。",
                    _ => "脚本执行失败。",
                }
                .to_owned()
            } else {
                details
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| concatenated_text.clone())
            };
            let msg = redact_hard_credentials(&raw_msg);
            let is_validation_err = (msg.contains("参数")
                && (msg.contains("无效") || msg.contains("缺少") || msg.contains("格式")))
                || msg.contains("Validation failed")
                || msg.contains("Invalid arguments")
                || msg.contains("missing field")
                || msg.contains("invalid type");
            if is_validation_err {
                emit_collected!(
                    &self.hub,
                    EventDomain::Tool,
                    SeverityLevel::Error,
                    "tool.validation_failed",
                    format!("工具 {tool_name} 参数校验失败") => |d| d
                        .with_session_id(Some(sid.clone()))
                        .with_tool_call_id(Some(tool_call_id.clone()))
                        .with_attributes(CollectedPayload::tool(ToolAttributes {
                            tool_name: tool_name.clone(),
                            tool_scope: tool_scope.clone(),
                            ..Default::default()
                        }))
                        .with_error(ErrorDetail::new("validation_failed", msg.clone()))
                );
            }
            let err_kind = if is_validation_err {
                "validation_failed"
            } else if msg.contains("已取消") || msg.contains("aborted") || msg.contains("cancelled")
            {
                "tool_cancelled"
            } else if msg.contains("超时") || msg.contains("timed out") {
                "tool_timeout"
            } else {
                "tool_execution_error"
            };
            Some(ErrorDetail::new(err_kind, msg))
        } else {
            None
        };

        let level = if is_error {
            SeverityLevel::Error
        } else if features.is_degraded || features.is_truncated {
            SeverityLevel::Warn
        } else {
            SeverityLevel::Info
        };

        emit_collected!(
            &self.hub,
            EventDomain::Tool,
            level,
            "tool.execution_end",
            format!("工具 {tool_name} 执行结束") => |d| {
                let mut draft = d
                    .with_session_id(Some(sid))
                    .with_tool_call_id(Some(tool_call_id))
                    .with_duration_ms(duration_ms)
                    .with_attributes(CollectedPayload::tool(ToolAttributes {
                        tool_name,
                        tool_scope,
                        volume_path,
                        index_mode,
                        fallback_reason,
                        queue_wait_ms,
                        unreadable_count,
                        encoding_counts,
                        is_error: Some(is_error),
                        is_degraded: Some(features.is_degraded),
                        is_truncated: Some(features.is_truncated),
                        result_bytes: Some(features.result_bytes),
                        delivered_item_count: features.delivered_item_count,
                        runbook_path,
                        public_provider: features.public_provider,
                        public_fetch_mode: features.public_fetch_mode,
                        ..Default::default()
                    }));
                if let Some(err) = err_detail {
                    draft = draft.with_error(err);
                }
                draft
            }
        );
    }
}

/// Wraps a [`BitLockerHostChannel`] to emit `tool.bitlocker_prompt` metadata while never reading
/// or logging recovery password answers.
pub(crate) struct ObservingBitLockerHost {
    inner: Arc<dyn BitLockerHostChannel>,
    hub: Arc<CollectionHub>,
}

impl ObservingBitLockerHost {
    pub(crate) fn wrap(
        inner: Arc<dyn BitLockerHostChannel>,
        hub: Arc<CollectionHub>,
    ) -> Arc<dyn BitLockerHostChannel> {
        Arc::new(Self { inner, hub })
    }
}

impl BitLockerHostChannel for ObservingBitLockerHost {
    fn is_available(&self) -> bool {
        self.inner.is_available()
    }

    fn request(
        &self,
        tool_call_id: &str,
        kind: BitLockerPendingKind,
        targets: Vec<Volume>,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> BoxFuture<'static, Option<BitLockerAnswer>> {
        let action_name = match kind {
            BitLockerPendingKind::Password => "unlock_password_prompt",
            BitLockerPendingKind::Parameter => "parameter_prompt",
            BitLockerPendingKind::Decrypt => "decrypt_confirmation_prompt",
        };
        let volumes = targets
            .iter()
            .map(|v| v.drive.clone().unwrap_or_else(|| v.volume_id.clone()))
            .collect::<Vec<_>>()
            .join(",");
        let call_id_owned = tool_call_id.to_owned();
        let current_sid = crate::kit::current_tool_execution_ids().map(|(s, _, _)| s);
        emit_collected!(
            &self.hub,
            EventDomain::Tool,
            SeverityLevel::Info,
            "tool.bitlocker_prompt",
            format!("发起 BitLocker 本地交互确认：{action_name}") => |d| d
                .with_session_id(current_sid)
                .with_tool_call_id(Some(call_id_owned.clone()))
                .with_attributes(CollectedPayload::tool(ToolAttributes {
                    tool_name: "bitlocker".to_owned(),
                    volume_path: (!volumes.is_empty()).then_some(volumes),
                    prompt_action: Some(action_name.to_owned()),
                    ..Default::default()
                }))
        );
        self.inner
            .request(tool_call_id, kind, targets, timeout, cancel)
    }
}
