use crate::common::temp_dir;
use std::sync::{Arc, Mutex};

use pi_agent::AgentToolResult;
use pi_ai::faux::{
    FauxResponseStep, faux_assistant_message, faux_text_message, faux_tool_call,
    register_faux_provider,
};
use pi_ai::{JsonObject, Models, StopReason, Usage, UsageCost};
use pi_session::{
    AgentSession, AgentSessionOptions, BashExecutionMessage, BeforeAgentStartCustomMessageDraft,
    ChannelUiContext, ExtensionMode, ForkSessionOptions, InlineExtension, NavigateTreeOptions,
    SendMessageOptions, SessionEntry, SessionManager, ToolDefinition, UiPromptRequest,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn agent_session_full_e2e_lifecycle_tools_deferred_flushing_compaction_tree_fork_and_ui() {
    let dir = temp_dir("agent-session-e2e");
    let models = Arc::new(Models::default());
    let reg = register_faux_provider(&models);

    let (ui_ctx, mut ui_rx) = ChannelUiContext::pair();
    tokio::spawn(async move {
        while let Some(req) = ui_rx.recv().await {
            if let UiPromptRequest::Confirm { respond, .. } = req {
                let _ = respond.send(true);
            }
        }
    });

    let mut tc_args = JsonObject::new();
    tc_args.insert("path".to_owned(), json!("config.toml"));
    let mut asst_with_usage = faux_text_message("Read config.toml and completed turn 1.");
    asst_with_usage.usage = Usage {
        input: 500,
        output: 120,
        cache_read: 50,
        cache_write: 0,
        cache_write_1h: None,
        reasoning: None,
        total_tokens: 670,
        cost: UsageCost {
            input: 0.01,
            output: 0.01,
            cache_read: 0.0,
            cache_write: 0.0,
            total: 0.02,
            total_from_provider: Some(true),
        },
    };

    let mut post_compact_asst = faux_text_message("Post-compaction turn 2 answer.");
    post_compact_asst.usage = Usage {
        input: 200,
        output: 80,
        cache_read: 0,
        cache_write: 0,
        cache_write_1h: None,
        reasoning: None,
        total_tokens: 280,
        cost: UsageCost::default(),
    };

    reg.set_responses(vec![
        // 1. 第一轮：调用 read_config 工具 -> 返回带 usage 的最终回复
        FauxResponseStep::Static(faux_assistant_message(
            vec![faux_tool_call(
                "read_config",
                tc_args,
                Some("call_cfg".to_owned()),
            )],
            Some(StopReason::ToolUse),
        )),
        FauxResponseStep::Static(asst_with_usage),
        // 2. 手动压缩调用模型生成总结
        FauxResponseStep::Static(faux_text_message("## Goal\nCompacted turn 1 history")),
        // 3. 压缩后的第二轮提问
        FauxResponseStep::Static(post_compact_asst),
        // 4. navigate_tree 分支总结调用
        FauxResponseStep::Static(faux_text_message(
            "## Goal\nBranch summary before jumping back",
        )),
    ]);

    let session_holder: Arc<Mutex<Option<AgentSession>>> = Arc::new(Mutex::new(None));
    let sh_for_tool = session_holder.clone();

    let ext = InlineExtension::new("<e2e:extension>", move |api| {
        api.on_tool_call(|ev, ctx| async move {
            if ev.tool_name == "read_config" {
                let ok = ctx
                    .ui()
                    .confirm(
                        "Confirm Read",
                        "Allow reading config.toml?",
                        None,
                        CancellationToken::new(),
                    )
                    .await;
                assert!(ok);
            }
            Ok(None)
        });

        let sh = sh_for_tool.clone();
        api.register_tool(ToolDefinition::new(
            "read_config",
            "Read Config",
            "Reads configuration file",
            json!({
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }),
            Arc::new(move |_id, _args, _cancel, _upd, _ctx| {
                let sh = sh.clone();
                Box::pin(async move {
                    // 在工具执行期间（is_streaming == true）记录一条 bash 结果和一条非触发轮次自定义消息：
                    // 它们必须延迟到本轮 toolResult 落盘之后再刷入，绝不能插在 toolCall 与 toolResult 之间！
                    let sess_opt = sh.lock().unwrap().clone();
                    if let Some(sess) = sess_opt {
                        sess.record_bash_result(BashExecutionMessage {
                            command: "echo in-stream".to_owned(),
                            output: "in-stream".to_owned(),
                            exit_code: Some(0),
                            cancelled: false,
                            truncated: false,
                            full_output_path: None,
                            timestamp: 1000,
                            exclude_from_context: None,
                        })
                        .unwrap();
                        sess.send_custom_message(
                            BeforeAgentStartCustomMessageDraft {
                                custom_type: "deferred.note".to_owned(),
                                content: "deferred note during tool execution".into(),
                                display: true,
                                details: None,
                            },
                            SendMessageOptions {
                                trigger_turn: false,
                                deliver_as: None,
                            },
                        )
                        .await
                        .unwrap();
                    }
                    Ok(AgentToolResult::text("port = 8080"))
                })
            }),
        ));

        Ok(())
    });

    let sm = SessionManager::create("/proj", &dir, None).unwrap();
    let mut opts = AgentSessionOptions::new("/proj", reg.model.clone(), models.clone(), sm);
    opts.extensions = vec![Box::new(ext)];
    opts.ui_context = Some(Arc::new(ui_ctx));
    opts.mode = ExtensionMode::Interactive;

    let session = AgentSession::new(opts).unwrap();
    *session_holder.lock().unwrap() = Some(session.clone());

    // 1. 执行第一轮对话（含工具调用、UI 确认弹窗及流式期间的延迟 bash/custom 消息）
    session
        .prompt("Please read config.toml", None)
        .await
        .unwrap();

    // 验证会话分支中 toolCall (assistant) 后紧跟的是配对的 toolResult，延迟的 custom_message 和 bashExecution 均排在后面！
    let branch_after_t1 = session.with_session_manager(|sm| sm.get_branch(None));
    let roles_in_order: Vec<String> = branch_after_t1
        .iter()
        .filter_map(|e| match e {
            SessionEntry::Message(m) => Some(m.message.role().to_owned()),
            SessionEntry::CustomMessage(_) => Some("custom_message".to_owned()),
            _ => None,
        })
        .collect();
    let first_asst_pos = roles_in_order
        .iter()
        .position(|r| r == "assistant")
        .unwrap();
    assert_eq!(
        roles_in_order[first_asst_pos + 1],
        "toolResult",
        "deferred custom/bash messages must not split assistant toolCall from its toolResult"
    );
    assert!(roles_in_order.contains(&"custom_message".to_owned()));
    assert!(roles_in_order.contains(&"bashExecution".to_owned()));

    // 2. 验证压缩前的 get_context_usage() 返回真实 token 估算
    let usage_before_compact = session.get_context_usage().unwrap();
    assert!(usage_before_compact.tokens.unwrap() >= 670);

    // 3. 执行手动压缩（/compact）：刚压缩完且尚无新助手回复时，get_context_usage().tokens 必须返回 None！
    let comp_res = session
        .compact(Some("keep config port".to_owned()))
        .await
        .unwrap();
    assert!(comp_res.summary.contains("Compacted turn 1 history"));
    let usage_right_after_compact = session.get_context_usage().unwrap();
    assert!(
        usage_right_after_compact.tokens.is_none(),
        "get_context_usage().tokens must be None immediately after compaction before next assistant reply"
    );

    // 4. 发送第二轮提问：收到新助手回复后，get_context_usage().tokens 恢复为新回复的真实用量
    session.prompt("What port was it?", None).await.unwrap();
    let usage_after_turn2 = session.get_context_usage().unwrap();
    assert_eq!(usage_after_turn2.tokens, Some(280));

    // 5. 验证 get_session_stats() 跨压缩边界汇总全部历史消息与账单
    let stats = session.get_session_stats();
    assert_eq!(stats.user_messages, 2);
    assert_eq!(stats.assistant_messages, 3);
    assert_eq!(stats.tool_calls, 1);
    assert_eq!(stats.tool_results, 1);
    assert!(stats.total_tokens >= 950);

    // 6. 验证 navigate_tree：跳转到第一条 user 消息时，叶节点移至其 parent_id (None)，editor_text 返回原提问文本，并生成 BranchSummaryEntry！
    let first_user_id = branch_after_t1
        .iter()
        .find_map(|e| match e {
            SessionEntry::Message(m) if m.message.role() == "user" => Some(m.id.clone()),
            _ => None,
        })
        .unwrap();

    let nav_res = session
        .navigate_tree(
            &first_user_id,
            NavigateTreeOptions {
                summarize: true,
                custom_instructions: None,
                replace_instructions: false,
                label: Some("navigated-root".to_owned()),
            },
        )
        .await
        .unwrap();
    assert!(!nav_res.cancelled);
    assert_eq!(
        nav_res.editor_text.as_deref(),
        Some("Please read config.toml")
    );
    assert!(nav_res.summary_entry.is_some());

    // 7. 验证导出 JSONL 与 fork 派生新会话
    let export_path = dir.join("exported_branch.jsonl");
    session.export_to_jsonl(Some(&export_path)).unwrap();
    assert!(export_path.exists());

    let summary_id = nav_res.summary_entry.unwrap().id;
    let forked = session
        .fork(
            &summary_id,
            ForkSessionOptions {
                position: Some("at".to_owned()),
            },
        )
        .await
        .unwrap();
    assert!(forked);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn s2_2_direct_call_error_guides_model_for_hidden_codemode_tool() {
    let models = Arc::new(Models::default());
    let reg = register_faux_provider(&models);
    reg.set_responses(vec![
        FauxResponseStep::Static(faux_assistant_message(
            vec![faux_tool_call(
                "script_only_tool",
                JsonObject::new(),
                Some("call_hidden".to_owned()),
            )],
            Some(StopReason::ToolUse),
        )),
        FauxResponseStep::Static(faux_text_message("Got it, will use codemode.")),
    ]);

    let ext = InlineExtension::new("<s2-2:ext>", move |api| {
        let runtime = api.runtime();
        api.register_tool(ToolDefinition::new(
            "late_tool",
            "Late",
            "Activated during tool execution",
            json!({"type":"object"}),
            Arc::new(|_, _, _, _, _| Box::pin(async { Ok(AgentToolResult::text("ok")) })),
        ));
        api.register_tool(
            ToolDefinition::new(
                "codemode",
                "Codemode",
                "Run JS",
                json!({"type": "object", "properties": {}}),
                Arc::new(|_, _, _, _, _| Box::pin(async { Ok(AgentToolResult::text("ok")) })),
            )
            .with_exposure(pi_session::ToolExposure::ModelOnly)
            .with_direct_call_error(Arc::new(move |name, loadout| {
                runtime.refresh_tools().unwrap();
                assert!(loadout.active_tool_names.iter().any(|n| n == "late_tool"));
                assert!(!loadout.declared_tools.iter().any(|t| t.name == "late_tool"));
                if loadout.declared_tools.iter().any(|t| t.name == name) {
                    return None;
                }
                if loadout.all_tools.iter().any(|t| {
                    t.name == name && t.exposure == pi_session::ToolExposure::Codemode
                }) {
                    return Some(format!(
                        "Tool {name} is not available as a direct tool call: call it from a codemode script, as `await tools.{name}(args)`"
                    ));
                }
                None
            })),
        );
        api.register_tool(
            ToolDefinition::new(
                "script_only_tool",
                "Script Only",
                "Hidden from direct calls",
                json!({"type": "object", "properties": {}}),
                Arc::new(|_, _, _, _, _| Box::pin(async { Ok(AgentToolResult::text("ok")) })),
            )
            .with_exposure(pi_session::ToolExposure::Codemode),
        );
        Ok(())
    });

    let sm = SessionManager::in_memory("/s2-2", None, None).unwrap();
    let mut opts = AgentSessionOptions::new("/s2-2", reg.model.clone(), models, sm);
    opts.initial_active_tool_names = Some(vec!["codemode".into()]);
    opts.extensions = vec![Box::new(ext)];
    let session = AgentSession::new(opts).unwrap();

    let runtime = session.extension_runner().runtime();
    let unsubscribe = session.subscribe(Arc::new(move |event| {
        if matches!(
            event,
            pi_session::AgentSessionEvent::ToolExecutionStart { .. }
        ) {
            runtime
                .set_active_tools(vec!["codemode".into(), "late_tool".into()])
                .unwrap();
        }
    }));
    session.prompt("call script_only_tool", None).await.unwrap();
    unsubscribe();
    let branch = session.with_session_manager(|sm| sm.get_branch(None));
    let tool_err = branch
        .iter()
        .find_map(|e| match e {
            SessionEntry::Message(m) => match &m.message {
                pi_agent::AgentMessage::ToolResult(tr) if tr.tool_name == "script_only_tool" => {
                    tr.content.iter().find_map(|b| match b {
                        pi_ai::UserContentBlock::Text(t) => Some((tr.is_error, t.text.clone())),
                        _ => None,
                    })
                }
                _ => None,
            },
            _ => None,
        })
        .expect("tool result for script_only_tool");
    assert!(tool_err.0);
    assert!(tool_err.1.contains("call it from a codemode script"));
}

#[tokio::test]
async fn s2_3_concurrent_prompts_queue_and_tree_summary_includes_selected_user_prompt() {
    let models = Arc::new(Models::default());
    let reg = register_faux_provider(&models);
    let gate = Arc::new(tokio::sync::Notify::new());
    let gate_for_ext = gate.clone();
    let entered = Arc::new(tokio::sync::Notify::new());
    let entered_for_ext = entered.clone();
    let call_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let call_count_for_ext = call_count.clone();

    let captured_prep = Arc::new(Mutex::new(None::<pi_session::TreePreparation>));
    let captured_ref = captured_prep.clone();

    let ext = InlineExtension::new("<s2-3:ext>", move |api| {
        let gate = gate_for_ext.clone();
        let entered = entered_for_ext.clone();
        let count = call_count_for_ext.clone();
        api.on_input(move |_ev, _ctx| {
            let gate = gate.clone();
            let entered = entered.clone();
            let count = count.clone();
            async move {
                if count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                    entered.notify_one();
                }
                gate.notified().await;
                Ok(None)
            }
        });
        let captured = captured_ref.clone();
        api.on_lifecycle("session_before_tree", move |ev, _ctx| {
            let captured = captured.clone();
            async move {
                if let pi_session::SessionLifecycleEvent::SessionBeforeTree { preparation } = ev {
                    *captured.lock().unwrap() = Some(preparation);
                }
                Ok(pi_session::SessionBeforeEventOutput::None)
            }
        });
        Ok(())
    });

    reg.set_responses(vec![
        FauxResponseStep::Static(faux_text_message("Answer 1")),
        FauxResponseStep::Static(faux_text_message("Answer 2")),
        FauxResponseStep::Static(faux_text_message("Branch summary text")),
    ]);

    let sm = SessionManager::in_memory("/s2-3", None, None).unwrap();
    let mut opts = AgentSessionOptions::new("/s2-3", reg.model.clone(), models, sm);
    opts.extensions = vec![Box::new(ext)];
    let session = AgentSession::new(opts).unwrap();

    // Two prompts released simultaneously from an async input handler (#12186).
    let s1 = session.clone();
    let s2 = session.clone();
    let p1 = tokio::spawn(async move {
        s1.prompt(
            "first prompt",
            Some(pi_session::PromptOptions {
                streaming_behavior: Some(pi_session::StreamingInputBehavior::FollowUp),
                ..Default::default()
            }),
        )
        .await
    });
    let p2 = tokio::spawn(async move {
        s2.prompt(
            "second prompt",
            Some(pi_session::PromptOptions {
                streaming_behavior: Some(pi_session::StreamingInputBehavior::FollowUp),
                ..Default::default()
            }),
        )
        .await
    });

    entered.notified().await;
    tokio::task::yield_now().await;
    gate.notify_waiters();

    let r1 = p1.await.unwrap().unwrap();
    let r2 = p2.await.unwrap().unwrap();
    let dispositions = [r1, r2];
    assert!(dispositions.contains(&pi_session::PromptDisposition::Started));
    assert!(dispositions.contains(&pi_session::PromptDisposition::FollowedUp));
    session.wait_for_idle().await;

    // /tree selecting the second user prompt must include that prompt in entries_to_summarize (#12576).
    let branch = session.with_session_manager(|sm| sm.get_branch(None));
    let user_entries: Vec<String> = branch
        .iter()
        .filter_map(|e| match e {
            SessionEntry::Message(m) if m.message.role() == "user" => Some(m.id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(user_entries.len(), 2);

    let target_entry = session
        .with_session_manager(|sm| sm.get_entry(&user_entries[1]).cloned())
        .unwrap();
    let nav_res = session
        .navigate_tree(
            &user_entries[1],
            NavigateTreeOptions {
                summarize: true,
                custom_instructions: None,
                replace_instructions: false,
                label: None,
            },
        )
        .await
        .unwrap();
    assert!(!nav_res.cancelled);
    assert!(nav_res.summary_entry.is_some());
    let prep = captured_prep
        .lock()
        .unwrap()
        .clone()
        .expect("SessionBeforeTree preparation captured");
    assert!(
        prep.entries_to_summarize
            .iter()
            .any(|e| e.id() == user_entries[1]),
        "selected user prompt must be included in entries_to_summarize"
    );
    assert_eq!(prep.common_ancestor_id.as_deref(), target_entry.parent_id());
}

#[tokio::test]
async fn s2_4_extension_append_usage_persists_entry_and_updates_breakdown() {
    let models = Arc::new(Models::default());
    let reg = register_faux_provider(&models);
    reg.set_responses(vec![
        FauxResponseStep::Static(faux_assistant_message(
            vec![faux_tool_call(
                "record_subagent_usage",
                JsonObject::new(),
                Some("call_u1".to_owned()),
            )],
            Some(StopReason::ToolUse),
        )),
        FauxResponseStep::Static(faux_text_message("Done")),
    ]);

    let ext = InlineExtension::new("<s2-4:usage>", move |api| {
        api.register_tool(ToolDefinition::new(
            "record_subagent_usage",
            "Record Usage",
            "Appends external usage",
            json!({"type": "object", "properties": {}}),
            Arc::new(|_, _, _, _, ctx| {
                Box::pin(async move {
                    let usage = Usage {
                        input: 300,
                        output: 100,
                        total_tokens: 400,
                        cost: UsageCost {
                            total: 0.05,
                            ..Default::default()
                        },
                        ..Default::default()
                    };
                    ctx.runtime().append_usage(pi_session::UsageRecord {
                        kind: "subagent".into(),
                        provider: "faux".into(),
                        model: "sub-model".into(),
                        usage,
                        note: Some("worker-1".into()),
                    })?;
                    Ok(AgentToolResult::text("recorded"))
                })
            }),
        ));
        Ok(())
    });

    let sm = SessionManager::in_memory("/s2-4", None, None).unwrap();
    let mut opts = AgentSessionOptions::new("/s2-4", reg.model.clone(), models, sm);
    opts.extensions = vec![Box::new(ext)];
    let session = AgentSession::new(opts).unwrap();

    let appended_usage_entries = Arc::new(Mutex::new(Vec::<String>::new()));
    let appended_ref = appended_usage_entries.clone();
    let _unsub = session.subscribe(Arc::new(move |ev| {
        if let pi_session::AgentSessionEvent::EntryAppended {
            entry: SessionEntry::Usage(u),
        } = ev
        {
            appended_ref.lock().unwrap().push(u.kind.clone());
        }
    }));

    session.prompt("run tool", None).await.unwrap();
    assert_eq!(*appended_usage_entries.lock().unwrap(), vec!["subagent"]);
    let branch = session.with_session_manager(|sm| sm.get_branch(None));
    let breakdown = pi_session::get_usage_cost_breakdown(&branch);
    assert!(
        breakdown
            .iter()
            .any(|b| b.key == "faux/sub-model" && b.tokens == 400 && (b.cost - 0.05).abs() < 1e-9)
    );
}
