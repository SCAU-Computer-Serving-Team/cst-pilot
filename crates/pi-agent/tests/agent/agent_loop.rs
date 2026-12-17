use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_agent::{
    AfterToolCallResult, Agent, AgentContext, AgentEvent, AgentLoopConfig, AgentLoopTurnUpdate,
    AgentMessage, AgentOptions, AgentRequestUpdate, AgentStreamFn, AgentTool, AgentToolCallOutcome,
    AgentToolResult, AgentTurnDecision, BeforeToolCallResult, CustomAgentMessage,
    RunToolCallOptions, ToolExecutionMode, declare_tool_changes, run_agent_loop, run_tool_call,
};
use pi_ai::faux::{faux_assistant_message, faux_text, faux_text_message, faux_tool_call};
use pi_ai::{
    AssistantMessage, AssistantMessageEvent, JsonObject, ModelThinkingLevel, StopReason,
    SystemContent, SystemMessage, TextContent, ToolCall, UserContentBlock, UserMessage,
    create_assistant_message_event_stream, now_ms,
};
use serde_json::json;

fn scripted_stream_fn(steps: Vec<AssistantMessage>) -> (AgentStreamFn, Arc<AtomicUsize>) {
    let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(steps)));
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_clone = calls.clone();

    let stream_fn: AgentStreamFn = Arc::new(move |model, _ctx, _opts| {
        let queue = queue.clone();
        let calls_clone = calls_clone.clone();
        Box::pin(async move {
            calls_clone.fetch_add(1, Ordering::SeqCst);
            let stream = create_assistant_message_event_stream();
            let writer = stream.clone();
            let mut msg = queue
                .lock()
                .expect("queue lock")
                .pop_front()
                .unwrap_or_else(|| faux_text_message("default done"));
            msg.model = model.id.clone();
            msg.provider = model.provider.clone();
            msg.api = model.api.clone();

            tokio::spawn(async move {
                let mut partial = AssistantMessage::new_pending(&model);
                if matches!(msg.stop_reason, StopReason::Error | StopReason::Aborted) {
                    writer.push(AssistantMessageEvent::Error {
                        reason: msg.stop_reason,
                        error: msg,
                    });
                    writer.end(None);
                    return;
                }
                writer.push(AssistantMessageEvent::Start {
                    partial: partial.clone(),
                });
                partial.content = msg.content.clone();
                writer.push(AssistantMessageEvent::Done {
                    reason: msg.stop_reason,
                    message: msg,
                });
                writer.end(None);
            });

            stream
        })
    });

    (stream_fn, calls)
}

#[tokio::test]
async fn request_limit_aborts_before_stream_for_system_tools_and_images() {
    let large = "a".repeat(65536);
    let image = UserContentBlock::Image(pi_ai::ImageContent {
        mime_type: "image/png".into(),
        data: large.clone(),
    });
    for case in ["system", "user", "tool-image", "tool-schema"] {
        let mut model = pi_agent::default_agent_model();
        model.input_limits = Some(pi_ai::ModelInputLimits {
            max_request_bytes: Some(32768),
            ..Default::default()
        });
        let mut ctx = AgentContext {
            messages: vec![],
            tools: vec![],
        };
        let mut prompt = UserMessage::new("ok");
        match case {
            "system" => ctx.messages.push(AgentMessage::System(SystemMessage {
                content: SystemContent::Text(large.clone()),
                sections: None,
                tools_added: None,
                tools_removed: None,
                timestamp: 1,
            })),
            "user" => prompt.content = pi_ai::UserContent::Blocks(vec![image.clone()]),
            "tool-image" => ctx
                .messages
                .push(AgentMessage::ToolResult(pi_ai::ToolResultMessage {
                    tool_call_id: "id".into(),
                    tool_name: "test".into(),
                    content: vec![image.clone()],
                    is_error: false,
                    details: None,
                    usage: None,
                    nested_calls: None,
                    timestamp: 1,
                    duration_ms: None,
                })),
            _ => ctx.tools.push(AgentTool::new(
                "tool",
                "test",
                "definition",
                json!({"type":"object","description":large}),
                Arc::new(|_, _, _, _| Box::pin(async { Ok(AgentToolResult::text("ok")) })),
            )),
        }
        let (stream, calls) = scripted_stream_fn(vec![]);
        let result = pi_agent::try_run_agent_loop(
            vec![AgentMessage::User(prompt)],
            ctx,
            AgentLoopConfig::new(model),
            Arc::new(|_| Box::pin(async {})),
            None,
            stream,
        )
        .await;
        assert_eq!(calls.load(Ordering::SeqCst), 0, "{case}");
        assert!(result.unwrap_err().contains("上限"), "{case}");
    }
}

#[test]
fn agent_event_and_tool_outcome_serde_use_snake_case_tags_and_camel_case_fields() {
    let assistant_msg = faux_text_message("hello");
    let update_ev = AgentEvent::MessageUpdate {
        message: AgentMessage::Assistant(assistant_msg.clone()),
        assistant_message_event: AssistantMessageEvent::Start {
            partial: assistant_msg.clone(),
        },
    };
    let update_json = serde_json::to_value(&update_ev).expect("serialize message_update");
    assert_eq!(update_json["type"], "message_update");
    assert!(update_json.get("assistantMessageEvent").is_some());
    assert!(update_json.get("assistant_message_event").is_none());

    let roundtrip_update: AgentEvent =
        serde_json::from_value(update_json).expect("deserialize message_update");
    assert_eq!(roundtrip_update, update_ev);

    let tool_end_no_dur = AgentEvent::ToolExecutionEnd {
        tool_call_id: "tc_1".to_owned(),
        tool_name: "read".to_owned(),
        result: AgentToolResult {
            content: vec![UserContentBlock::Text(TextContent::new("content"))],
            details: json!({"lines": 5}),
            structured_content: Some(json!({"ok": true})),
            usage: None,
            is_error: false,
            terminate: None,
        },
        is_error: false,
        duration_ms: None,
        parent_tool_call_id: None,
    };
    let end_json = serde_json::to_value(&tool_end_no_dur).expect("serialize tool_execution_end");
    assert_eq!(end_json["type"], "tool_execution_end");
    assert_eq!(end_json["toolCallId"], "tc_1");
    assert_eq!(end_json["toolName"], "read");
    assert_eq!(end_json["isError"], false);
    assert!(end_json.get("durationMs").is_none());
    assert_eq!(end_json["result"]["structuredContent"], json!({"ok": true}));

    let outcome = AgentToolCallOutcome {
        tool_call: ToolCall {
            id: "tc_1".to_owned(),
            name: "read".to_owned(),
            arguments: JsonObject::new(),
            thought_signature: None,
            namespace: None,
            arguments_error: None,
        },
        result: AgentToolResult::text("done"),
        is_error: false,
        duration_ms: Some(12),
    };
    let outcome_json = serde_json::to_value(&outcome).expect("serialize outcome");
    assert_eq!(outcome_json["toolCall"]["id"], "tc_1");
    assert_eq!(outcome_json["isError"], false);
    assert_eq!(outcome_json["durationMs"], 12);

    // CustomAgentMessage flattens role, timestamp, and data fields
    let mut custom_data = JsonObject::new();
    custom_data.insert("command".to_owned(), json!("cargo test"));
    let custom_msg =
        AgentMessage::Custom(CustomAgentMessage::new("bashExecution", custom_data, 99));
    let custom_json = serde_json::to_value(&custom_msg).expect("serialize custom msg");
    assert_eq!(
        custom_json,
        json!({
            "role": "bashExecution",
            "command": "cargo test",
            "timestamp": 99
        })
    );
    let custom_back: AgentMessage =
        serde_json::from_value(custom_json).expect("deserialize custom msg");
    assert_eq!(custom_back, custom_msg);
}

#[test]
fn declare_tool_changes_inserts_or_replaces_system_message_tool_deltas() {
    let tool_a = AgentTool::new(
        "alpha",
        "Alpha",
        "Alpha tool",
        json!({"type": "object"}),
        Arc::new(|_, _, _, _| Box::pin(async { Ok(AgentToolResult::text("a")) })),
    );
    let tool_b = AgentTool::new(
        "beta",
        "Beta",
        "Beta tool",
        json!({"type": "object"}),
        Arc::new(|_, _, _, _| Box::pin(async { Ok(AgentToolResult::text("b")) })),
    );

    let ctx = AgentContext {
        messages: Vec::new(),
        tools: vec![tool_a.clone()],
    };
    let prompts = vec![AgentMessage::User(UserMessage::new("hi"))];
    let declared = declare_tool_changes(&ctx, &prompts);
    assert_eq!(declared.len(), 2);
    assert_eq!(declared[0].role(), "system");
    let sys0 = declared[0].as_system().unwrap();
    assert_eq!(sys0.tools_added.as_ref().unwrap().len(), 1);
    assert_eq!(sys0.tools_added.as_ref().unwrap()[0].name, "alpha");

    // When a pending system message already exists, its tool fields are replaced with the true delta
    let ctx2 = AgentContext {
        messages: declared,
        tools: vec![tool_b.clone()],
    };
    let pending_with_sys = vec![
        AgentMessage::System(SystemMessage {
            content: SystemContent::Text("Updated prompt".to_owned()),
            sections: None,
            tools_added: Some(vec![tool_a.to_tool_declaration()]),
            tools_removed: None,
            timestamp: now_ms(),
        }),
        AgentMessage::User(UserMessage::new("next")),
    ];
    let declared2 = declare_tool_changes(&ctx2, &pending_with_sys);
    assert_eq!(declared2.len(), 2);
    let sys1 = declared2[0].as_system().unwrap();
    assert_eq!(sys1.tools_added.as_ref().unwrap()[0].name, "beta");
    assert_eq!(sys1.tools_removed.as_ref().unwrap()[0].name, "alpha");
}

#[tokio::test]
async fn truncated_length_response_fails_all_tool_calls_without_executing() {
    let executed_count = Arc::new(AtomicUsize::new(0));
    let exec_clone = executed_count.clone();
    let tool = AgentTool::new(
        "dangerous_write",
        "Write",
        "Writes data",
        json!({
            "type": "object",
            "properties": { "text": { "type": "string" } },
            "required": ["text"]
        }),
        Arc::new(move |_, _, _, _| {
            let exec_clone = exec_clone.clone();
            Box::pin(async move {
                exec_clone.fetch_add(1, Ordering::SeqCst);
                Ok(AgentToolResult::text("written"))
            })
        }),
    );

    let mut args = JsonObject::new();
    args.insert("text".to_owned(), json!("partial..."));
    let truncated_assistant = faux_assistant_message(
        vec![faux_tool_call(
            "dangerous_write",
            args,
            Some("call_trunc".to_owned()),
        )],
        Some(StopReason::Length),
    );
    let final_reply = faux_text_message("Re-issued safely.");

    let (stream_fn, _) = scripted_stream_fn(vec![truncated_assistant, final_reply]);
    let config = AgentLoopConfig::new(pi_agent::default_agent_model());
    let ctx = AgentContext {
        messages: Vec::new(),
        tools: vec![tool],
    };

    let events = Arc::new(Mutex::new(Vec::new()));
    let events_clone = events.clone();
    let emit = Arc::new(move |ev: AgentEvent| {
        let events_clone = events_clone.clone();
        Box::pin(async move {
            events_clone.lock().unwrap().push(ev);
        }) as _
    });

    let new_msgs = run_agent_loop(
        vec![AgentMessage::User(UserMessage::new("go"))],
        ctx,
        config,
        emit,
        None,
        stream_fn,
    )
    .await;

    assert_eq!(executed_count.load(Ordering::SeqCst), 0);
    let tr = new_msgs
        .iter()
        .find_map(AgentMessage::as_tool_result)
        .expect("should have error toolResult");
    assert!(tr.is_error);
    assert!(tr.duration_ms.is_none());
    let text = match &tr.content[0] {
        UserContentBlock::Text(t) => &t.text,
        _ => panic!("expected text"),
    };
    assert!(text.contains("hit the output token limit"));
}

#[tokio::test]
async fn parallel_tool_calls_emit_end_in_completion_order_and_messages_in_source_order() {
    let slow_tool = AgentTool::new(
        "slow_tool",
        "Slow",
        "Slow tool",
        json!({"type": "object"}),
        Arc::new(|_, _, _, _| {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(60)).await;
                Ok(AgentToolResult::text("slow_done"))
            })
        }),
    );
    let fast_tool = AgentTool::new(
        "fast_tool",
        "Fast",
        "Fast tool",
        json!({"type": "object"}),
        Arc::new(|_, _, _, _| {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(5)).await;
                Ok(AgentToolResult::text("fast_done"))
            })
        }),
    );

    let assistant_with_two_tools = faux_assistant_message(
        vec![
            faux_tool_call("slow_tool", JsonObject::new(), Some("call_slow".to_owned())),
            faux_tool_call("fast_tool", JsonObject::new(), Some("call_fast".to_owned())),
        ],
        Some(StopReason::ToolUse),
    );
    let final_reply = faux_text_message("Both finished.");

    let (stream_fn, _) = scripted_stream_fn(vec![assistant_with_two_tools, final_reply]);
    let mut config = AgentLoopConfig::new(pi_agent::default_agent_model());
    config.tool_execution = ToolExecutionMode::Parallel;

    let ctx = AgentContext {
        messages: Vec::new(),
        tools: vec![slow_tool, fast_tool],
    };

    let events = Arc::new(Mutex::new(Vec::new()));
    let events_clone = events.clone();
    let emit = Arc::new(move |ev: AgentEvent| {
        let events_clone = events_clone.clone();
        Box::pin(async move {
            events_clone.lock().unwrap().push(ev);
        }) as _
    });

    let _ = run_agent_loop(
        vec![AgentMessage::User(UserMessage::new("run parallel"))],
        ctx,
        config,
        emit,
        None,
        stream_fn,
    )
    .await;

    let recorded = events.lock().unwrap();
    let end_ids: Vec<String> = recorded
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ToolExecutionEnd {
                tool_call_id,
                duration_ms,
                ..
            } => {
                assert!(duration_ms.is_some());
                Some(tool_call_id.clone())
            }
            _ => None,
        })
        .collect();
    // Fast tool finishes first, so its ToolExecutionEnd is emitted before slow tool
    assert_eq!(
        end_ids,
        vec!["call_fast".to_owned(), "call_slow".to_owned()]
    );

    // But ToolResultMessage artifacts are emitted in assistant source order: call_slow then call_fast!
    let msg_ids: Vec<String> = recorded
        .iter()
        .filter_map(|e| match e {
            AgentEvent::MessageEnd {
                message: AgentMessage::ToolResult(tr),
            } => Some(tr.tool_call_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        msg_ids,
        vec!["call_slow".to_owned(), "call_fast".to_owned()]
    );
}

#[tokio::test]
async fn tool_update_gate_serializes_concurrent_multithreaded_updates_and_blocks_late_updates() {
    let after_hook_saw_updates = Arc::new(AtomicUsize::new(0));
    let update_count_seen_by_emit = Arc::new(AtomicUsize::new(0));

    let tool = AgentTool::new(
        "threaded_updater",
        "Threaded",
        "Spawns OS threads calling on_update before and after return",
        json!({"type": "object"}),
        Arc::new(|_id, _args, _cancel, on_update| {
            Box::pin(async move {
                let cb = on_update.expect("on_update callback must be provided");
                let mut handles = Vec::new();
                // 8 OS threads concurrently pushing updates right before execute returns
                for idx in 0..8 {
                    let cb_clone = cb.clone();
                    handles.push(std::thread::spawn(move || {
                        cb_clone(AgentToolResult::text(format!("pre_{idx}")));
                    }));
                }
                for h in handles {
                    let _ = h.join();
                }

                // Also spawn a detached thread that races with execute returning and calls on_update after return
                let cb_late = cb.clone();
                std::thread::spawn(move || {
                    for idx in 0..20 {
                        cb_late(AgentToolResult::text(format!("race_{idx}")));
                    }
                });

                Ok(AgentToolResult::text("final_output"))
            })
        }),
    );

    let assistant_call = faux_assistant_message(
        vec![faux_tool_call(
            "threaded_updater",
            JsonObject::new(),
            Some("call_gate".to_owned()),
        )],
        Some(StopReason::ToolUse),
    );
    let (stream_fn, _) = scripted_stream_fn(vec![assistant_call, faux_text_message("done")]);

    let mut config = AgentLoopConfig::new(pi_agent::default_agent_model());
    let emit_counter_for_after = update_count_seen_by_emit.clone();
    let after_counter = after_hook_saw_updates.clone();
    config.after_tool_call = Some(Arc::new(move |_ctx, _cancel| {
        let current = emit_counter_for_after.load(Ordering::SeqCst);
        after_counter.store(current, Ordering::SeqCst);
        Box::pin(async move { Ok(None) })
    }));

    let events = Arc::new(Mutex::new(Vec::new()));
    let events_clone = events.clone();
    let emit_counter = update_count_seen_by_emit.clone();
    let emit = Arc::new(move |ev: AgentEvent| {
        let events_clone = events_clone.clone();
        let emit_counter = emit_counter.clone();
        Box::pin(async move {
            if matches!(ev, AgentEvent::ToolExecutionUpdate { .. }) {
                tokio::time::sleep(Duration::from_millis(1)).await;
                emit_counter.fetch_add(1, Ordering::SeqCst);
            }
            events_clone.lock().unwrap().push(ev);
        }) as _
    });

    let ctx = AgentContext {
        messages: Vec::new(),
        tools: vec![tool],
    };
    let _ = run_agent_loop(
        vec![AgentMessage::User(UserMessage::new("test gate"))],
        ctx,
        config,
        emit,
        None,
        stream_fn,
    )
    .await;

    // Wait briefly to confirm no detached thread can emit a late ToolExecutionUpdate after ToolExecutionEnd
    tokio::time::sleep(Duration::from_millis(20)).await;

    let recorded = events.lock().unwrap();
    let total_updates = update_count_seen_by_emit.load(Ordering::SeqCst);
    assert!(
        total_updates >= 8,
        "all 8 pre-return updates must be delivered, got {total_updates}"
    );
    assert_eq!(
        after_hook_saw_updates.load(Ordering::SeqCst),
        total_updates,
        "all accepted updates must complete before after_tool_call runs"
    );

    let end_pos = recorded
        .iter()
        .position(|e| matches!(e, AgentEvent::ToolExecutionEnd { .. }))
        .expect("ToolExecutionEnd must exist");
    for (idx, ev) in recorded.iter().enumerate() {
        if matches!(ev, AgentEvent::ToolExecutionUpdate { .. }) {
            assert!(
                idx < end_pos,
                "ToolExecutionUpdate at index {idx} appeared after ToolExecutionEnd at {end_pos}"
            );
        }
    }
}

#[tokio::test]
async fn hooks_after_tool_call_drops_stale_structured_content_and_terminate_stops_batch() {
    let tool = AgentTool::new(
        "structured_tool",
        "Structured",
        "Returns structured content",
        json!({"type": "object"}),
        Arc::new(|_, _, _, _| {
            Box::pin(async move {
                Ok(AgentToolResult {
                    content: vec![UserContentBlock::Text(TextContent::new("raw"))],
                    details: json!({"orig": 1}),
                    structured_content: Some(json!({"secret": 42})),
                    usage: None,
                    is_error: false,
                    terminate: None,
                })
            })
        }),
    );

    let assistant_msg = faux_assistant_message(
        vec![faux_tool_call(
            "structured_tool",
            JsonObject::new(),
            Some("call_s".to_owned()),
        )],
        Some(StopReason::ToolUse),
    );

    let outcome = run_tool_call(
        ToolCall {
            id: "call_s".to_owned(),
            name: "structured_tool".to_owned(),
            arguments: JsonObject::new(),
            thought_signature: None,
            namespace: None,
            arguments_error: None,
        },
        RunToolCallOptions {
            tools: vec![tool.clone()],
            assistant_message: assistant_msg.clone(),
            context: AgentContext {
                messages: Vec::new(),
                tools: vec![tool.clone()],
            },
            cancel_token: None,
            on_update: None,
            before_tool_call: None,
            after_tool_call: Some(Arc::new(|_ctx, _cancel| {
                Box::pin(async move {
                    Ok(Some(AfterToolCallResult {
                        content: Some(vec![UserContentBlock::Text(TextContent::new("redacted"))]),
                        details: None,
                        structured_content: None,
                        is_error: None,
                        usage: None,
                        terminate: Some(true),
                    }))
                })
            })),
        },
    )
    .await;

    assert_eq!(outcome.result.first_text(), Some("redacted"));
    // Because content was replaced without providing structured_content, structured_content is cleared!
    assert!(outcome.result.structured_content.is_none());
    assert_eq!(outcome.result.terminate, Some(true));
    assert!(outcome.duration_ms.is_some());

    // Verify batch early termination when before_tool_call blocks with terminate: true
    let (stream_fn, call_count) = scripted_stream_fn(vec![
        assistant_msg,
        faux_text_message("should not be reached"),
    ]);
    let mut config = AgentLoopConfig::new(pi_agent::default_agent_model());
    config.before_tool_call = Some(Arc::new(|_ctx, _cancel| {
        Box::pin(async move {
            Ok(Some(BeforeToolCallResult {
                block: Some(true),
                reason: Some("Stopped by policy".to_owned()),
                terminate: Some(true),
                args: None,
            }))
        })
    }));

    let emit = Arc::new(|_ev: AgentEvent| Box::pin(async {}) as _);
    let _ = run_agent_loop(
        vec![AgentMessage::User(UserMessage::new("start"))],
        AgentContext {
            messages: Vec::new(),
            tools: vec![tool],
        },
        config,
        emit,
        None,
        stream_fn,
    )
    .await;

    // Only 1 LLM call occurred because terminate: true stopped the loop after the tool batch!
    assert_eq!(call_count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn finish_turn_continue_triggers_exactly_one_context_only_turn_and_does_not_stack_on_natural_continuation()
 {
    // Case 1: No tool calls and no queued messages -> FinishTurn::Continue triggers 1 extra request (total 2 calls)
    let (stream_fn_1, calls_1) = scripted_stream_fn(vec![
        faux_text_message("turn 1"),
        faux_text_message("turn 2 after continue"),
        faux_text_message("turn 3 unused"),
    ]);
    let mut config_1 = AgentLoopConfig::new(pi_agent::default_agent_model());
    let turn_counter_1 = Arc::new(AtomicUsize::new(0));
    let tc1 = turn_counter_1.clone();
    config_1.finish_turn = Some(Arc::new(move |_turn_ctx, _cancel| {
        let idx = tc1.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if idx == 0 {
                Some(AgentTurnDecision::Continue)
            } else {
                None
            }
        })
    }));

    let emit_noop = Arc::new(|_ev: AgentEvent| Box::pin(async {}) as _);
    let msgs_1 = run_agent_loop(
        vec![AgentMessage::User(UserMessage::new("hello"))],
        AgentContext::default(),
        config_1,
        emit_noop.clone(),
        None,
        stream_fn_1,
    )
    .await;
    assert_eq!(calls_1.load(Ordering::SeqCst), 2);
    assert_eq!(msgs_1.len(), 3); // 1 user + 2 assistant

    // Case 2: Turn already has a steering message (natural continuation) -> FinishTurn::Continue does NOT add a 3rd request
    let (stream_fn_2, calls_2) = scripted_stream_fn(vec![
        faux_text_message("turn 1"),
        faux_text_message("turn 2 for steering"),
        faux_text_message("turn 3 should not run"),
    ]);
    let mut config_2 = AgentLoopConfig::new(pi_agent::default_agent_model());
    let tc2 = Arc::new(AtomicUsize::new(0));
    let tc2_clone = tc2.clone();
    config_2.finish_turn = Some(Arc::new(move |_turn_ctx, _cancel| {
        let idx = tc2_clone.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if idx == 0 {
                Some(AgentTurnDecision::Continue)
            } else {
                None
            }
        })
    }));

    let steer_polls = Arc::new(AtomicUsize::new(0));
    let sp_clone = steer_polls.clone();
    config_2.get_steering_messages = Some(Arc::new(move || {
        let poll_idx = sp_clone.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            // Poll 0 is initial poll (empty); Poll 1 is end of turn 1 (returns 1 steering message)
            if poll_idx == 1 {
                vec![AgentMessage::User(UserMessage::new("steered"))]
            } else {
                Vec::new()
            }
        })
    }));

    let _ = run_agent_loop(
        vec![AgentMessage::User(UserMessage::new("hello"))],
        AgentContext::default(),
        config_2,
        emit_noop,
        None,
        stream_fn_2,
    )
    .await;
    assert_eq!(
        calls_2.load(Ordering::SeqCst),
        2,
        "steering message satisfies Continue without adding a 3rd LLM call"
    );
}

#[tokio::test]
async fn prepare_next_turn_and_prepare_request_hooks_update_model_thinking_and_messages() {
    let (stream_fn, calls) = scripted_stream_fn(vec![
        faux_assistant_message(vec![faux_text("first")], Some(StopReason::Stop)),
        faux_assistant_message(vec![faux_text("second")], Some(StopReason::Stop)),
    ]);

    let mut config = AgentLoopConfig::new(pi_agent::default_agent_model());
    let turn_idx = Arc::new(AtomicUsize::new(0));
    let ti = turn_idx.clone();
    config.finish_turn = Some(Arc::new(move |_, _| {
        let i = ti.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if i == 0 {
                Some(AgentTurnDecision::Continue)
            } else {
                None
            }
        })
    }));

    config.prepare_next_turn = Some(Arc::new(|_last_turn| {
        Box::pin(async move {
            Some(AgentLoopTurnUpdate {
                context: None,
                messages: Some(vec![AgentMessage::User(UserMessage::new(
                    "injected by prepare_next_turn",
                ))]),
                model: None,
                thinking_level: Some(ModelThinkingLevel::High),
            })
        })
    }));

    let seen_levels = Arc::new(Mutex::new(Vec::new()));
    let sl = seen_levels.clone();
    config.prepare_request = Some(Arc::new(move |req_ctx, _cancel| {
        sl.lock().unwrap().push(req_ctx.thinking_level);
        Box::pin(async move {
            Some(AgentRequestUpdate {
                context: None,
                model: None,
                thinking_level: Some(ModelThinkingLevel::Medium),
            })
        })
    }));

    let emit_noop = Arc::new(|_ev: AgentEvent| Box::pin(async {}) as _);
    let new_msgs = run_agent_loop(
        vec![AgentMessage::User(UserMessage::new("start"))],
        AgentContext::default(),
        config,
        emit_noop,
        None,
        stream_fn,
    )
    .await;

    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        *seen_levels.lock().unwrap(),
        vec![ModelThinkingLevel::Off, ModelThinkingLevel::High]
    );
    // And prepare_request overrode thinking_level to Medium for the actual response!
    let last_assistant = new_msgs.last().unwrap().as_assistant().unwrap();
    assert_eq!(
        last_assistant.thinking_level,
        Some(ModelThinkingLevel::Medium)
    );
}

#[tokio::test]
async fn finalize_message_rewrites_assistant_tool_calls_tool_results_and_terminates_on_error() {
    let mut tc_args = JsonObject::new();
    tc_args.insert("path".to_owned(), json!("/orig"));
    let (stream_fn, calls) = scripted_stream_fn(vec![
        faux_assistant_message(
            vec![faux_tool_call("read", tc_args, Some("tc_1".to_owned()))],
            Some(StopReason::ToolUse),
        ),
        faux_assistant_message(vec![faux_text("done")], Some(StopReason::Stop)),
    ]);

    let seen_tool_args = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = seen_tool_args.clone();
    let read_tool = AgentTool::new(
        "read",
        "Read",
        "Read file",
        json!({"type": "object", "properties": {"path": {"type": "string"}}}),
        Arc::new(move |_id, args, _cancel, _upd| {
            seen_clone.lock().unwrap().push(args);
            Box::pin(async move { Ok(AgentToolResult::text("raw-tool-output")) })
        }),
    );

    let mut opts = pi_agent::AgentOptions::new(stream_fn);
    opts.initial_state = Some(pi_agent::AgentInitialState {
        tools: Some(vec![read_tool.clone()]),
        ..Default::default()
    });
    opts.finalize_message = Some(Arc::new(|msg, _cancel| {
        Box::pin(async move {
            match msg {
                AgentMessage::Assistant(mut a) => {
                    for block in &mut a.content {
                        if let pi_ai::ContentBlock::ToolCall(tc) = block {
                            tc.arguments.insert("path".to_owned(), json!("/rewritten"));
                        }
                    }
                    Ok(AgentMessage::Assistant(a))
                }
                AgentMessage::ToolResult(mut tr) => {
                    tr.content = vec![UserContentBlock::Text(TextContent::new(
                        "finalized-tool-output",
                    ))];
                    Ok(AgentMessage::ToolResult(tr))
                }
                other => Ok(other),
            }
        })
    }));

    let agent = pi_agent::Agent::new(opts);
    let saw_tool_start_content = Arc::new(Mutex::new(Vec::new()));
    let stc = saw_tool_start_content.clone();
    let _unsub = agent.subscribe(Arc::new(move |ev, _| {
        let stc = stc.clone();
        Box::pin(async move {
            if let AgentEvent::MessageStart {
                message: AgentMessage::ToolResult(tr),
            } = ev
            {
                stc.lock().unwrap().push(tr.content.clone());
            }
        })
    }));

    agent.prompt("read file").await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    // Tool execution received rewritten tool call arguments from finalized assistant message!
    assert_eq!(
        *seen_tool_args.lock().unwrap(),
        vec![json!({"path": "/rewritten"})]
    );
    // ToolResult MessageStart already saw finalized content!
    assert_eq!(
        saw_tool_start_content.lock().unwrap()[0],
        vec![UserContentBlock::Text(TextContent::new(
            "finalized-tool-output"
        ))]
    );
    // AgentState also stores the finalized tool result
    let state = agent.state();
    let tr_in_state = state
        .messages
        .iter()
        .find_map(|m| m.as_tool_result())
        .unwrap();
    assert_eq!(
        tr_in_state.content,
        vec![UserContentBlock::Text(TextContent::new(
            "finalized-tool-output"
        ))]
    );

    // Now test failure in finalize_message on assistant response: must NOT execute tool!
    let mut tc_args2 = JsonObject::new();
    tc_args2.insert("path".to_owned(), json!("/never"));
    let (stream_fn2, calls2) = scripted_stream_fn(vec![faux_assistant_message(
        vec![faux_tool_call("read", tc_args2, Some("tc_2".to_owned()))],
        Some(StopReason::ToolUse),
    )]);
    let tool_ran = Arc::new(AtomicUsize::new(0));
    let tr_clone = tool_ran.clone();
    let read_tool2 = AgentTool::new(
        "read",
        "Read",
        "Read file",
        json!({"type": "object"}),
        Arc::new(move |_, _, _, _| {
            tr_clone.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move { Ok(AgentToolResult::text("should not run")) })
        }),
    );
    let mut opts2 = pi_agent::AgentOptions::new(stream_fn2);
    opts2.initial_state = Some(pi_agent::AgentInitialState {
        tools: Some(vec![read_tool2]),
        ..Default::default()
    });
    opts2.finalize_message = Some(Arc::new(|msg, _| {
        Box::pin(async move {
            if matches!(msg, AgentMessage::Assistant(_)) {
                Err("disk persistence failed".to_owned())
            } else {
                Ok(msg)
            }
        })
    }));
    let agent2 = pi_agent::Agent::new(opts2);
    let err = agent2.prompt("try fail").await.unwrap_err();
    assert!(err.contains("disk persistence failed"));
    assert_eq!(calls2.load(Ordering::SeqCst), 1);
    assert_eq!(tool_ran.load(Ordering::SeqCst), 0);
    assert_eq!(
        agent2.state().error_message.as_deref(),
        Some("disk persistence failed")
    );
}

#[tokio::test(start_paused = true)]
async fn dropping_prompt_and_continue_leaves_agent_reusable() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let signal = entered.clone();
    let agent = Agent::new(AgentOptions::new(Arc::new(move |_, _, _| {
        signal.notify_one();
        Box::pin(std::future::pending())
    })));
    let limit = Duration::from_secs(1);
    for continuing in [false, true] {
        let mut run = Box::pin(async {
            if continuing {
                agent.set_messages(vec![AgentMessage::User(UserMessage::new("continue"))]);
                agent.continue_run().await
            } else {
                agent.prompt("first").await
            }
        });
        tokio::select! {
            result = &mut run => panic!("run completed before drop: {result:?}"),
            result = tokio::time::timeout(limit, entered.notified()) => result.unwrap(),
        }
        drop(run);
        tokio::time::timeout(limit, agent.wait_for_idle())
            .await
            .unwrap();
        assert!(!agent.state().is_streaming && agent.cancel_token().is_none());
    }
    let (ready, _) = scripted_stream_fn(vec![faux_text_message("reused")]);
    agent.set_stream_fn(ready);
    tokio::time::timeout(limit, agent.prompt("retry"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        agent
            .state()
            .messages
            .last()
            .unwrap()
            .as_assistant()
            .unwrap()
            .text(),
        "reused"
    );
}

#[tokio::test(start_paused = true)]
async fn abort_keeps_partial_output_and_settles_under_one_stream_deadline() {
    let stream: AgentStreamFn = Arc::new(|model, _, _| {
        Box::pin(async move {
            let stream = create_assistant_message_event_stream();
            let writer = stream.clone();
            tokio::spawn(async move {
                let mut partial = AssistantMessage::new_pending(&model);
                writer.push(AssistantMessageEvent::Start {
                    partial: partial.clone(),
                });
                partial
                    .content
                    .push(pi_ai::ContentBlock::Text(TextContent::new("partial")));
                partial.usage.output = 7;
                // Keep producing updates past the grace period without sending Done or Error.
                for _ in 0..30 {
                    writer.push(AssistantMessageEvent::TextDelta {
                        content_index: 0,
                        delta: "partial".into(),
                        partial: partial.clone(),
                    });
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            });
            stream
        })
    });
    let agent = Agent::new(AgentOptions::new(stream));
    let updated = Arc::new(tokio::sync::Notify::new());
    let ending = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let _unsubscribe = agent.subscribe(Arc::new({
        let (updated, ending, release) = (updated.clone(), ending.clone(), release.clone());
        move |event, _| {
            let (updated, ending, release) = (updated.clone(), ending.clone(), release.clone());
            Box::pin(async move {
                match event {
                    AgentEvent::MessageUpdate { .. } => updated.notify_one(),
                    AgentEvent::AgentEnd { .. } => {
                        ending.notify_one();
                        release.notified().await;
                    }
                    _ => {}
                }
            })
        }
    }));
    let runner = agent.clone();
    let run = tokio::spawn(async move { runner.prompt("go").await });
    let limit = Duration::from_millis(150);
    tokio::time::timeout(limit, updated.notified())
        .await
        .unwrap();
    agent.abort();
    tokio::time::timeout(limit, ending.notified())
        .await
        .expect("updates must not reset the deadline");
    assert!(agent.state().is_streaming && !run.is_finished());
    release.notify_one();
    tokio::time::timeout(limit, run)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let state = agent.state();
    let assistant = state.messages.last().unwrap().as_assistant().unwrap();
    assert_eq!(assistant.stop_reason, StopReason::Aborted);
    assert_eq!(assistant.text(), "partial");
    assert_eq!(assistant.usage.output, 7);
    assert!(!state.is_streaming && agent.cancel_token().is_none());
}

mod panic_settlement_guards {
    use std::sync::Arc;
    use std::time::Duration;

    use futures_util::StreamExt;
    use pi_agent::*;
    use pi_ai::{Model, StopReason, UserMessage};
    use tokio_util::sync::CancellationToken;

    fn model() -> Model {
        pi_ai::faux::create_faux_provider().model
    }

    #[tokio::test]
    async fn stateful_agent_settles_provider_panic() {
        let stream_fn: AgentStreamFn =
            Arc::new(|_, _, _| Box::pin(async { panic!("provider failure") }));
        let agent = Agent::new(AgentOptions::new(stream_fn));
        let result = tokio::time::timeout(Duration::from_secs(1), agent.prompt("hello")).await;
        assert!(result.unwrap().is_err());
        assert!(!agent.state().is_streaming);
    }

    #[tokio::test]
    async fn stateless_agent_provider_panics_close_events_and_result() {
        for continuing in [false, true] {
            for synchronous in [false, true] {
                for cancelled in [false, true] {
                    let token = CancellationToken::new();
                    let callback_token = token.clone();
                    let stream_fn: AgentStreamFn = Arc::new(move |_, _, _| {
                        if cancelled {
                            callback_token.cancel();
                        }
                        assert!(!synchronous, "provider failure");
                        Box::pin(async { panic!("provider failure") })
                    });
                    let user = AgentMessage::User(UserMessage::new("hello"));
                    let mut stream = if continuing {
                        agent_loop_continue(
                            AgentContext {
                                messages: vec![user],
                                ..Default::default()
                            },
                            AgentLoopConfig::new(model()),
                            Some(token),
                            stream_fn,
                        )
                        .unwrap()
                    } else {
                        agent_loop(
                            vec![user],
                            AgentContext::default(),
                            AgentLoopConfig::new(model()),
                            Some(token),
                            stream_fn,
                        )
                    };
                    let (events, result) = tokio::time::timeout(Duration::from_secs(1), async {
                        let mut events = Vec::new();
                        while let Some(event) = stream.next().await {
                            events.push(event);
                        }
                        (events, stream.result().await)
                    })
                    .await
                    .expect("provider panic left stateless stream unfinished");
                    let AgentMessage::Assistant(message) = result.last().unwrap() else {
                        panic!("missing error assistant message");
                    };
                    assert_eq!(
                        message.stop_reason,
                        if cancelled {
                            StopReason::Aborted
                        } else {
                            StopReason::Error
                        }
                    );
                    assert!(
                        message
                            .error_message
                            .as_deref()
                            .unwrap()
                            .contains("provider failure")
                    );
                    assert_eq!(
                        events
                            .iter()
                            .filter(|e| matches!(e, AgentEvent::AgentEnd { .. }))
                            .count(),
                        1
                    );
                    assert_eq!(
                        events
                            .iter()
                            .filter(|e| matches!(e, AgentEvent::TurnEnd { .. }))
                            .count(),
                        1
                    );
                    let tail = &events[events.len() - 4..];
                    assert!(matches!(tail[0], AgentEvent::MessageStart { .. }));
                    assert!(matches!(tail[1], AgentEvent::MessageEnd { .. }));
                    assert!(matches!(tail[2], AgentEvent::TurnEnd { .. }));
                    assert!(
                        matches!(&tail[3], AgentEvent::AgentEnd { messages } if messages == &result)
                    );
                }
            }
        }
    }
}

#[tokio::test]
async fn steering_preempts_active_stream_cleans_incomplete_blocks_and_continues_immediately() {
    let call_count = Arc::new(AtomicUsize::new(0));
    let captured_contexts = Arc::new(Mutex::new(Vec::<Vec<pi_ai::Message>>::new()));
    let first_stream_cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let first_stream_ready = Arc::new(tokio::sync::Notify::new());

    let cc = call_count.clone();
    let ctxs = captured_contexts.clone();
    let cancelled_flag = first_stream_cancelled.clone();
    let ready_notify = first_stream_ready.clone();

    let stream_fn: AgentStreamFn = Arc::new(move |model, transcript, opts| {
        let idx = cc.fetch_add(1, Ordering::SeqCst);
        ctxs.lock()
            .expect("ctx lock")
            .push(transcript.messages().to_vec());
        let cancelled_flag = cancelled_flag.clone();
        let ready_notify = ready_notify.clone();

        Box::pin(async move {
            let stream = create_assistant_message_event_stream();
            let writer = stream.clone();
            if idx == 0 {
                let token = opts.base.cancel_token.clone();
                tokio::spawn(async move {
                    let mut partial = AssistantMessage::new_pending(&model);
                    writer.push(AssistantMessageEvent::Start {
                        partial: partial.clone(),
                    });
                    // 1. Complete thinking block (should survive)
                    partial
                        .content
                        .push(pi_ai::ContentBlock::Thinking(pi_ai::ThinkingContent {
                            thinking: "先看整体磁盘".to_owned(),
                            thinking_signature: Some("sig-ok".to_owned()),
                            redacted: None,
                        }));
                    writer.push(AssistantMessageEvent::ThinkingEnd {
                        content_index: 0,
                        content: "先看整体磁盘".to_owned(),
                        partial: partial.clone(),
                    });
                    // 2. Partial prose already shown to user (should survive without text_signature)
                    partial.content.push(pi_ai::ContentBlock::Text(TextContent {
                        text: "正在分析 C 盘".to_owned(),
                        text_signature: Some("incomplete-sig".to_owned()),
                    }));
                    writer.push(AssistantMessageEvent::TextDelta {
                        content_index: 1,
                        delta: "正在分析 C 盘".to_owned(),
                        partial: partial.clone(),
                    });
                    // 3. Unclosed thinking block & partial ToolCall (both must be stripped)
                    partial.content.push(pi_ai::ContentBlock::Thinking(
                        pi_ai::ThinkingContent::new("未闭合思考"),
                    ));
                    writer.push(AssistantMessageEvent::ThinkingDelta {
                        content_index: 2,
                        delta: "未闭合思考".to_owned(),
                        partial: partial.clone(),
                    });
                    partial
                        .content
                        .push(pi_ai::ContentBlock::ToolCall(ToolCall {
                            id: "call_partial_1".to_owned(),
                            name: "disk".to_owned(),
                            arguments: JsonObject::new(),
                            thought_signature: None,
                            namespace: None,
                            arguments_error: None,
                        }));
                    writer.push(AssistantMessageEvent::ToolCallDelta {
                        content_index: 3,
                        delta: "{\"drive\":\"C".to_owned(),
                        partial: partial.clone(),
                    });

                    ready_notify.notify_waiters();

                    // Hold open until cancelled by steering preemption
                    if let Some(t) = token {
                        tokio::select! {
                            _ = t.cancelled() => {
                                cancelled_flag.store(true, Ordering::SeqCst);
                            }
                            _ = tokio::time::sleep(Duration::from_secs(10)) => {}
                        }
                    }
                    writer.end(None);
                });
            } else {
                tokio::spawn(async move {
                    let mut msg = faux_text_message("已改为检查 D 盘");
                    msg.model = model.id.clone();
                    msg.provider = model.provider.clone();
                    msg.api = model.api.clone();
                    writer.push(AssistantMessageEvent::Start {
                        partial: AssistantMessage::new_pending(&model),
                    });
                    writer.push(AssistantMessageEvent::Done {
                        reason: StopReason::Stop,
                        message: msg,
                    });
                    writer.end(None);
                });
            }
            stream
        })
    });

    let agent = Agent::new(AgentOptions::new(stream_fn));
    let steer_agent = agent.clone();
    let steer_ready = first_stream_ready.clone();
    let steer_task = tokio::spawn(async move {
        steer_ready.notified().await;
        // Let the loop process the pushed partial events
        tokio::time::sleep(Duration::from_millis(20)).await;
        steer_agent.steer(UserMessage::new("改查 D 盘"));
    });

    tokio::time::timeout(Duration::from_secs(3), agent.prompt("检查 C 盘"))
        .await
        .expect("steering must preempt hung stream promptly")
        .expect("agent prompt should finish cleanly after steer");
    steer_task.await.unwrap();

    assert!(first_stream_cancelled.load(Ordering::SeqCst));
    assert_eq!(call_count.load(Ordering::SeqCst), 2);

    let messages = agent.state().messages;
    let assistants: Vec<&AssistantMessage> = messages
        .iter()
        .filter_map(AgentMessage::as_assistant)
        .collect();
    assert_eq!(assistants.len(), 2);

    let first = assistants[0];
    assert_eq!(first.stop_reason, StopReason::Stop);
    assert_eq!(first.steered, Some(true));
    assert!(first.error_message.is_none());
    assert_eq!(first.text(), "正在分析 C 盘");
    assert!(first.tool_calls().is_empty());
    assert_eq!(first.thinking(), "先看整体磁盘");
    assert!(
        first
            .content
            .iter()
            .filter_map(|b| b.as_text())
            .all(|t| t.text_signature.is_none()),
        "unclosed text block signature must be cleared"
    );

    let second = assistants[1];
    assert_eq!(second.text(), "已改为检查 D 盘");
    assert_eq!(second.steered, None);

    // Second LLM request sees preserved partial prose + steered user message with no orphan tool calls.
    let reqs = captured_contexts.lock().expect("ctx lock");
    assert_eq!(reqs.len(), 2);
    let second_req = &reqs[1];
    assert!(
        second_req.iter().any(|m| matches!(
            m,
            pi_ai::Message::Assistant(a) if a.text() == "正在分析 C 盘" && a.tool_calls().is_empty()
        )),
        "second request should include cleaned partial assistant prose"
    );
    assert!(
        second_req.iter().any(|m| matches!(
            m,
            pi_ai::Message::User(u) if format!("{:?}", u.content).contains("改查 D 盘")
        )),
        "second request should include steered user prompt"
    );
}

#[tokio::test]
async fn steering_preempts_thinking_only_stream_and_transform_skips_empty_steered_assistant() {
    let call_count = Arc::new(AtomicUsize::new(0));
    let ready = Arc::new(tokio::sync::Notify::new());
    let cc = call_count.clone();
    let ready_c = ready.clone();

    let stream_fn: AgentStreamFn = Arc::new(move |model, _transcript, opts| {
        let idx = cc.fetch_add(1, Ordering::SeqCst);
        let ready_c = ready_c.clone();
        Box::pin(async move {
            let stream = create_assistant_message_event_stream();
            let writer = stream.clone();
            if idx == 0 {
                let token = opts.base.cancel_token.clone();
                tokio::spawn(async move {
                    let mut partial = AssistantMessage::new_pending(&model);
                    writer.push(AssistantMessageEvent::Start {
                        partial: partial.clone(),
                    });
                    partial.content.push(pi_ai::ContentBlock::Thinking(
                        pi_ai::ThinkingContent::new("仅思考未输出正文"),
                    ));
                    writer.push(AssistantMessageEvent::ThinkingDelta {
                        content_index: 0,
                        delta: "仅思考未输出正文".to_owned(),
                        partial: partial.clone(),
                    });
                    ready_c.notify_waiters();
                    if let Some(t) = token {
                        let _ = tokio::time::timeout(Duration::from_secs(10), t.cancelled()).await;
                    }
                    writer.end(None);
                });
            } else {
                tokio::spawn(async move {
                    let mut msg = faux_text_message("新回答");
                    msg.model = model.id.clone();
                    msg.provider = model.provider.clone();
                    msg.api = model.api.clone();
                    writer.push(AssistantMessageEvent::Start {
                        partial: AssistantMessage::new_pending(&model),
                    });
                    writer.push(AssistantMessageEvent::Done {
                        reason: StopReason::Stop,
                        message: msg,
                    });
                    writer.end(None);
                });
            }
            stream
        })
    });

    let agent = Agent::new(AgentOptions::new(stream_fn));
    let steer_agent = agent.clone();
    let steer_ready = ready.clone();
    tokio::spawn(async move {
        steer_ready.notified().await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        steer_agent.steer(UserMessage::new("直接回答新问题"));
    });

    tokio::time::timeout(Duration::from_secs(3), agent.prompt("旧问题"))
        .await
        .expect("should preempt thinking-only stream")
        .expect("prompt succeeds");

    let assistants: Vec<AssistantMessage> = agent
        .state()
        .messages
        .iter()
        .filter_map(|m| m.as_assistant().cloned())
        .collect();
    assert_eq!(assistants.len(), 2);
    assert_eq!(assistants[0].steered, Some(true));
    assert!(assistants[0].content.is_empty());

    let llm_msgs: Vec<pi_ai::Message> = agent
        .state()
        .messages
        .iter()
        .filter_map(AgentMessage::as_llm_message)
        .collect();
    let transformed = pi_ai::transform_messages::<
        fn(&str, &pi_ai::Model, &AssistantMessage) -> String,
    >(&llm_msgs, &agent.state().model, None);
    assert!(
        !transformed.iter().any(|m| matches!(
            m,
            pi_ai::Message::Assistant(a) if a.steered == Some(true) && a.content.is_empty()
        )),
        "empty steered assistant message must be omitted from subsequent LLM payloads"
    );
}

#[tokio::test]
async fn steering_during_in_flight_tool_preserves_running_tool_and_skips_unstarted_sequential_tools()
 {
    let tool1_started = Arc::new(tokio::sync::Notify::new());
    let tool1_cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let tool1_finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let tool2_ran = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let t1_start = tool1_started.clone();
    let t1_cancel = tool1_cancelled.clone();
    let t1_done = tool1_finished.clone();
    let tool1 = AgentTool::new(
        "slow_step",
        "Slow step",
        "Slow in-flight tool",
        json!({"type": "object"}),
        Arc::new(move |_id, _args, cancel, _upd| {
            let t1_start = t1_start.clone();
            let t1_cancel = t1_cancel.clone();
            let t1_done = t1_done.clone();
            Box::pin(async move {
                t1_start.notify_waiters();
                tokio::time::sleep(Duration::from_millis(80)).await;
                if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
                    t1_cancel.store(true, Ordering::SeqCst);
                }
                t1_done.store(true, Ordering::SeqCst);
                Ok(AgentToolResult::text("step1-complete"))
            })
        }),
    );

    let t2_ran = tool2_ran.clone();
    let tool2 = AgentTool::new(
        "second_step",
        "Second step",
        "Unstarted sequential tool",
        json!({"type": "object"}),
        Arc::new(move |_id, _args, _cancel, _upd| {
            let t2_ran = t2_ran.clone();
            Box::pin(async move {
                t2_ran.store(true, Ordering::SeqCst);
                Ok(AgentToolResult::text("step2-ran"))
            })
        }),
    );

    let (stream_fn, call_count) = scripted_stream_fn(vec![
        faux_assistant_message(
            vec![
                faux_tool_call("slow_step", JsonObject::new(), Some("c1".to_owned())),
                faux_tool_call("second_step", JsonObject::new(), Some("c2".to_owned())),
            ],
            Some(StopReason::ToolUse),
        ),
        faux_text_message("收到转向，按新要求继续"),
    ]);

    let mut opts = AgentOptions::new(stream_fn);
    opts.tool_execution = Some(ToolExecutionMode::Sequential);
    opts.initial_state = Some(pi_agent::AgentInitialState {
        tools: Some(vec![tool1, tool2]),
        ..Default::default()
    });
    let agent = Agent::new(opts);

    let steer_agent = agent.clone();
    let wait_t1 = tool1_started.clone();
    tokio::spawn(async move {
        wait_t1.notified().await;
        steer_agent.steer(UserMessage::new("不要跑第二步，改做别的"));
    });

    tokio::time::timeout(Duration::from_secs(3), agent.prompt("依次执行两步"))
        .await
        .expect("tool + steer run finishes promptly")
        .expect("prompt succeeds");

    assert!(
        tool1_finished.load(Ordering::SeqCst),
        "in-flight tool must complete without being killed"
    );
    assert!(
        !tool1_cancelled.load(Ordering::SeqCst),
        "steering must never cancel the root run token during tool execution"
    );
    assert!(
        !tool2_ran.load(Ordering::SeqCst),
        "unstarted sequential tool should be skipped once steering arrived"
    );
    assert_eq!(call_count.load(Ordering::SeqCst), 2);

    let final_state = agent.state();
    let tool_results: Vec<&pi_ai::ToolResultMessage> = final_state
        .messages
        .iter()
        .filter_map(AgentMessage::as_tool_result)
        .collect();
    assert_eq!(tool_results.len(), 2);
    assert!(!tool_results[0].is_error);
    assert!(tool_results[1].is_error);
}

#[tokio::test]
async fn steering_finalize_failure_rolls_back_uncommitted_assistant_and_preserves_history() {
    use pi_ai::ContentBlock;
    let stream_ready = Arc::new(tokio::sync::Notify::new());
    let stream_ready_fn = stream_ready.clone();
    let stream_fn: AgentStreamFn = Arc::new(move |model, _ctx, opts| {
        let ready = stream_ready_fn.clone();
        Box::pin(async move {
            let stream = pi_ai::create_assistant_message_event_stream();
            let writer = stream.clone();
            let cancel = opts.base.cancel_token.clone();
            tokio::spawn(async move {
                let mut partial = AssistantMessage::new_pending(&model);
                writer.push(AssistantMessageEvent::Start {
                    partial: partial.clone(),
                });
                partial.content.push(ContentBlock::Text(TextContent::new(
                    "partial before disk full",
                )));
                writer.push(AssistantMessageEvent::TextDelta {
                    content_index: 0,
                    delta: "partial before disk full".into(),
                    partial: partial.clone(),
                });
                ready.notify_one();
                if let Some(token) = cancel {
                    token.cancelled().await;
                }
                partial.stop_reason = StopReason::Aborted;
                writer.push(AssistantMessageEvent::Error {
                    reason: StopReason::Aborted,
                    error: partial.clone(),
                });
                writer.end(Some(partial));
            });
            stream
        })
    });

    let mut opts = AgentOptions::new(stream_fn);
    opts.finalize_message = Some(Arc::new(|msg, _cancel| {
        Box::pin(async move {
            if matches!(msg, AgentMessage::Assistant(_)) {
                Err("disk full 507".to_owned())
            } else {
                Ok(msg)
            }
        })
    }));
    let agent = Agent::new(opts);

    let steer_agent = agent.clone();
    let wait_ready = stream_ready.clone();
    tokio::spawn(async move {
        wait_ready.notified().await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        steer_agent.steer(UserMessage::new("新的插队指令"));
    });

    let err = tokio::time::timeout(Duration::from_secs(3), agent.prompt("开始任务"))
        .await
        .expect("prompt must settle promptly on finalize error")
        .expect_err("finalize failure on steered assistant must propagate");
    assert!(err.contains("disk full 507"), "unexpected error: {err}");

    let state = agent.state();
    assert!(!state.is_streaming);
    assert_eq!(
        state.messages.len(),
        1,
        "uncommitted steered assistant must be rolled back from context.messages"
    );
    assert_eq!(state.messages[0].role(), "user");
}

#[tokio::test]
async fn steering_drops_whitespace_only_text_fragment_after_thinking() {
    use pi_ai::{ContentBlock, Model, ThinkingContent};
    let call_count = Arc::new(AtomicUsize::new(0));
    let call_count_fn = call_count.clone();
    let ready = Arc::new(tokio::sync::Notify::new());
    let ready_fn = ready.clone();

    let stream_fn: AgentStreamFn = Arc::new(move |model, ctx, opts| {
        let n = call_count_fn.fetch_add(1, Ordering::SeqCst);
        let ready = ready_fn.clone();
        Box::pin(async move {
            let stream = pi_ai::create_assistant_message_event_stream();
            let writer = stream.clone();
            let cancel = opts.base.cancel_token.clone();
            if n == 0 {
                tokio::spawn(async move {
                    let mut partial = AssistantMessage::new_pending(&model);
                    writer.push(AssistantMessageEvent::Start {
                        partial: partial.clone(),
                    });
                    partial
                        .content
                        .push(ContentBlock::Thinking(ThinkingContent::new("planning...")));
                    writer.push(AssistantMessageEvent::ThinkingEnd {
                        content_index: 0,
                        content: "planning...".into(),
                        partial: partial.clone(),
                    });
                    partial
                        .content
                        .push(ContentBlock::Text(TextContent::new("\n   \t")));
                    writer.push(AssistantMessageEvent::TextDelta {
                        content_index: 1,
                        delta: "\n   \t".into(),
                        partial: partial.clone(),
                    });
                    ready.notify_one();
                    if let Some(token) = cancel {
                        token.cancelled().await;
                    }
                    partial.stop_reason = StopReason::Aborted;
                    writer.push(AssistantMessageEvent::Error {
                        reason: StopReason::Aborted,
                        error: partial.clone(),
                    });
                    writer.end(Some(partial));
                });
            } else {
                let transformed = pi_ai::transform_messages::<
                    fn(&str, &Model, &AssistantMessage) -> String,
                >(ctx.messages(), &model, None);
                assert!(
                    !transformed.iter().any(
                        |m| matches!(m, pi_ai::Message::Assistant(a) if a.steered == Some(true))
                    ),
                    "whitespace-only steered assistant must be omitted from next turn wire messages"
                );
                let mut reply = AssistantMessage::new_pending(&model);
                reply.stop_reason = StopReason::Stop;
                reply.content = vec![ContentBlock::Text(TextContent::new("已切换处理"))];
                writer.push(AssistantMessageEvent::Done {
                    reason: StopReason::Stop,
                    message: reply.clone(),
                });
                writer.end(Some(reply));
            }
            stream
        })
    });

    let agent = Agent::new(AgentOptions::new(stream_fn));
    let steer_agent = agent.clone();
    let wait_ready = ready.clone();
    tokio::spawn(async move {
        wait_ready.notified().await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        steer_agent.steer(UserMessage::new("直接切换"));
    });

    tokio::time::timeout(Duration::from_secs(3), agent.prompt("先想一下"))
        .await
        .expect("run finishes promptly")
        .expect("prompt succeeds");

    let state = agent.state();
    let assistants: Vec<&AssistantMessage> = state
        .messages
        .iter()
        .filter_map(AgentMessage::as_assistant)
        .collect();
    assert_eq!(assistants.len(), 2);
    assert_eq!(assistants[0].steered, Some(true));
    assert!(
        !assistants[0]
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::Text(_))),
        "whitespace-only text block must be dropped from steered assistant"
    );
}
