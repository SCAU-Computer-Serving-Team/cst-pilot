use super::{DesktopHarness, UI};
use cst_client::{DraftKey, WorkspaceView, queue::ParsedQueueSnapshot};
use cst_e2e::mock_llm::{MockStreamSpec, MockTurn};
use gpui::EntityInputHandler;
use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Notify;

#[gpui_kit::test]
async fn home_chat_streams_over_real_server_and_persists_usage(cx: &mut TestAppContext) {
    let mut app = DesktopHarness::launch(cx, "desktop_chat_streams_and_persists_usage").unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;

        app.enqueue_llm_turn(MockTurn::reasoned_text(
            vec!["正在分析用户的磁盘排查诉求"],
            vec!["系统卷健康状态正常，", "无需进一步修复。"],
        ));

        // 1. Verify Home view is mounted and submit the first message.
        app.wait_for_element(cx, "workspace-home-view", UI).await;
        app.send_prompt(cx, "请检查一下 C 盘状态").await;

        // 2. Seamless Home -> Session transition and streamed reply over real HTTP/SSE.
        app.wait_for_element(cx, "workspace-session-view", UI).await;
        let session_id = app
            .wait_for_assistant_text(cx, "系统卷健康状态正常", UI)
            .await;
        assert!(!session_id.is_empty());

        // 3. Verify the real MockLlmServer received deepseek-flash with CST Pilot's real tool list.
        let llm_reqs = app.mock_llm().recorded_requests();
        assert_eq!(llm_reqs.len(), 1, "首条消息应触发且仅触发 1 次模型请求");
        assert_eq!(llm_reqs[0].model.as_deref(), Some("deepseek-flash"));
        assert!(
            llm_reqs[0].tool_names.iter().any(|t| t == "sys"),
            "真实 KitHost 应向模型注入诊断工具列表"
        );

        // 4. Verify the session persisted to isolated `data/sessions/`.
        let session_files = app.backend.fixture.session_jsonl_files();
        assert!(
            !session_files.is_empty(),
            "真实会话应落盘为隔离目录下的 .jsonl 文件"
        );

        let client = app.client.clone();
        app.wait_for(cx, UI, |_, _| {
            client.snapshot().loaded_sessions[&session_id]
                .usage
                .as_ref()
                .and_then(|usage| usage.get("cacheHitRate"))
                .and_then(serde_json::Value::as_f64)
                .is_some_and(|rate| rate > 0.0)
        })
        .await;
        let persisted = std::fs::read_to_string(&session_files[0]).unwrap();
        assert!(persisted.contains("正在分析用户的磁盘排查诉求"));
        assert!(persisted.contains("无需进一步修复。"));
    })
    .await;
}

#[gpui_kit::test]
async fn ime_preedit_never_sends_or_closes_context_picker(cx: &mut TestAppContext) {
    let mut app = DesktopHarness::launch(cx, "desktop_ime_preedit").unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        app.click(cx, "composer-context-ring-btn");
        app.wait_for_element(cx, "composer-context-popover-h5jg6d", UI)
            .await;
        app.frame(cx, |window, cx| {
            let field = app
                .shell
                .read(cx)
                .workbench()
                .read(cx)
                .home_composer()
                .read(cx)
                .textarea_state()
                .clone();
            field.update(cx, |state, cx| {
                state
                    .presentation()
                    .focus_handle()
                    .clone()
                    .focus(window, cx);
                EntityInputHandler::replace_and_mark_text_in_range(
                    state, None, "zhongwen", None, window, cx,
                );
            });
        });
        app.frame(cx, |window, cx| {
            window.press("enter", cx);
            window.press("escape", cx);
            assert!(window.find("composer-context-popover-h5jg6d").visible());
            window.press("escape", cx);
            assert!(window.try_find("composer-context-popover-h5jg6d").is_none());
        });
        assert!(app.client.snapshot().sessions.is_empty());
        assert_eq!(app.mock_llm().request_count(), 0);
    })
    .await;
}

#[gpui_kit::test]
async fn held_stream_keeps_draft_and_session_across_tui_and_aborts(cx: &mut TestAppContext) {
    let mut app = DesktopHarness::launch(cx, "desktop_tui_held_stream").unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        // Establish and subscribe to the session first so the held stream's SSE deltas cannot race
        // with the initial 40ms session-subscription debounce.
        app.enqueue_llm_turn(MockTurn::text("初始化订阅会话"));
        app.send_prompt(cx, "准备会话").await;
        app.wait_for_element(cx, "workspace-session-view", UI).await;
        let id = app.active_session_id();
        let client = app.client.clone();
        app.wait_for(cx, UI, |_, _| {
            client
                .snapshot()
                .loaded_sessions
                .get(&id)
                .is_some_and(|state| {
                    !state.running
                        && state
                            .messages
                            .iter()
                            .any(|message| message.to_string().contains("初始化订阅会话"))
                })
        })
        .await;

        let hold = Arc::new(Notify::new());
        let entered = Arc::new(Notify::new());
        let entered_hit = Arc::new(AtomicBool::new(false));
        let entered_notified = entered.clone().notified_owned();
        {
            let entered_hit = entered_hit.clone();
            app.rt().spawn(async move {
                entered_notified.await;
                entered_hit.store(true, Ordering::Release);
            });
        }
        app.enqueue_llm_turn(MockTurn::Stream(MockStreamSpec {
            reasoning_chunks: vec!["分段思考".into()],
            content_chunks: vec!["实时增量测试".into()],
            hold_before_finish: Some(hold),
            entered_hold: Some(entered),
            ..Default::default()
        }));
        app.send_prompt(cx, "验证运行中切换").await;
        app.wait_for(cx, UI, |_, _| {
            entered_hit.load(Ordering::Acquire)
                && client
                    .snapshot()
                    .loaded_sessions
                    .get(&id)
                    .is_some_and(|state| {
                        state.running
                            && (state.streaming_assistant.as_ref().is_some_and(|message| {
                                message.to_string().contains("实时增量测试")
                            }) || state
                                .messages
                                .iter()
                                .any(|message| message.to_string().contains("实时增量测试")))
                    })
        })
        .await;
        let queue = || {
            ParsedQueueSnapshot::from_json(client.snapshot().loaded_sessions[&id].queue.as_ref())
        };
        app.send_prompt(cx, "队列第一条").await;
        app.wait_for(cx, UI, |_, _| queue().items.len() == 1).await;
        client.with_workspace_mut(|ws| {
            ws.draft_mut(DraftKey::Session(id.clone())).text = "队列第二条".into();
        });
        app.rt()
            .block_on(client.submit_draft(DraftKey::Session(id.clone())))
            .unwrap();
        app.wait_for(cx, UI, |_, _| queue().reorderable_ids().len() == 2)
            .await;
        let second = queue().reorderable_ids()[1].clone();
        app.wait_for_element(cx, &format!("queue-move-up-{second}"), UI)
            .await;
        app.click(cx, &format!("queue-move-up-{second}"));
        let shell = app.shell.clone();
        let mutation_pending = |cx: &gpui::App| {
            shell
                .read(cx)
                .workbench()
                .read(cx)
                .session_composer()
                .read(cx)
                .has_pending_queue_edit()
        };
        app.wait_for(cx, UI, |_, cx| {
            !mutation_pending(cx) && queue().reorderable_ids().first() == Some(&second)
        })
        .await;
        app.click(cx, &format!("queue-edit-btn-{second}"));
        app.wait_for(cx, UI, |_, cx| {
            !mutation_pending(cx) && queue().items.len() == 1
        })
        .await;
        assert_eq!(
            client.with_workspace(|ws| ws
                .draft(&DraftKey::Session(id.clone()))
                .unwrap()
                .text
                .clone()),
            "队列第二条"
        );
        app.set_draft(cx, "保留这条未发送的草稿");
        app.click(cx, "topbar-view-tui-btn");
        app.wait_for_element(cx, "tui-editor-region", UI).await;
        assert_eq!(
            app.client.with_workspace(|ws| ws.active_view()),
            WorkspaceView::Tui
        );
        app.frame(cx, |_, cx| {
            let lines = app
                .shell
                .read(cx)
                .tui_view()
                .read(cx)
                .rendered_plain_lines()
                .join("\n");
            assert!(lines.contains("实时增量测试"), "{lines}");
            assert!(lines.contains("保留这条未发送的草稿"), "{lines}");
        });
        app.press(cx, "alt-m");
        app.press(cx, "escape");
        assert!(client.snapshot().loaded_sessions[&id].running);
        app.click(cx, "topbar-view-gui-btn");
        app.wait_for_element(cx, "workspace-session-view", UI).await;
        assert_eq!(app.active_session_id(), id);
        assert_eq!(
            app.client.with_workspace(|ws| {
                ws.draft(&DraftKey::Session(id.clone()))
                    .unwrap()
                    .text
                    .clone()
            }),
            "保留这条未发送的草稿"
        );
        app.press(cx, "escape");
        app.wait_for(cx, UI, |_, _| {
            !client.snapshot().loaded_sessions[&id].running
        })
        .await;
        assert_eq!(app.mock_llm().request_count(), 2);
    })
    .await;
}

#[gpui_kit::test]
async fn model_http_faults_keep_session_and_unsent_draft(cx: &mut TestAppContext) {
    let mut app = DesktopHarness::launch(cx, "desktop_http_fault_recovery").unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        app.enqueue_llm_turn(MockTurn::text("建立可恢复的会话"));
        app.send_prompt(cx, "开始故障恢复验证").await;
        let id = app
            .wait_for_assistant_text(cx, "建立可恢复的会话", UI)
            .await;
        let client = app.client.clone();
        for status in [429, 500] {
            let marker = format!("fixture error {status}");
            app.enqueue_llm_turn(MockTurn::http_error(status, "fixture_failure", &marker));
            app.send_prompt(cx, "此请求将失败").await;
            app.set_draft(cx, "下一条草稿");
            app.wait_for(cx, UI, |win, _| {
                let snapshot = client.snapshot();
                let session = &snapshot.loaded_sessions[&id];
                !session.running
                    && session
                        .messages
                        .iter()
                        .any(|message| message.to_string().contains(&marker))
                    && gpui_kit::base::test_support::snapshots(win)
                        .iter()
                        .any(|node| {
                            node.visible()
                                && format!("{:?}", node.path()).contains("assistant-error-")
                        })
            })
            .await;
            assert_eq!(app.active_session_id(), id);
            assert_eq!(
                client.with_workspace(|ws| ws
                    .draft(&DraftKey::Session(id.clone()))
                    .unwrap()
                    .text
                    .clone()),
                "下一条草稿"
            );
            app.enqueue_llm_turn(MockTurn::text(format!("恢复 {status}")));
            app.press(cx, "enter");
            assert_eq!(
                app.wait_for_assistant_text(cx, &format!("恢复 {status}"), UI)
                    .await,
                id
            );
        }
        assert_eq!(app.mock_llm().request_count(), 5);
    })
    .await;
}

#[gpui_kit::test]
async fn insights_sidebar_and_popover_flow_with_esc_date_dismiss(cx: &mut TestAppContext) {
    let mut app = DesktopHarness::launch(cx, "desktop_insights_flow").unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        // 1. Open Context Insights from sidebar navigation.
        app.click(cx, "sidebar-dashboard-btn");
        app.wait_for_element(cx, "insights-view", UI).await;

        // 2. Open date picker popover -> verify calendar grid (`gML5y`), toggle draft "截至当前",
        // then press Esc -> popover closes while applied range stays unchanged (`R5-P1-03`).
        app.click(cx, "insights-date-trigger");
        app.wait_for_element(cx, "insights-date-popover", UI).await;
        app.wait_for_element(cx, "insights-date-cal-grid", UI).await;
        app.click(cx, "insights-date-until-now");
        app.press(cx, "escape");
        app.wait_for(cx, UI, |win, _| {
            win.try_find("insights-date-popover").is_none()
                && win.try_find("insights-view").is_some_and(|n| n.visible())
                && win.try_find("insights-cstoa-col").is_none()
        })
        .await;

        // 3. Second Esc navigates back to Home workspace.
        app.press(cx, "escape");
        app.wait_for(cx, UI, |win, _| win.try_find("insights-view").is_none())
            .await;

        // 4. Create a session, open context popover, and jump directly to Insights Session tab.
        app.enqueue_llm_turn(MockTurn::text("已采集系统上下文用于洞察验证"));
        app.send_prompt(cx, "排查上下文洞察").await;
        app.wait_for_assistant_text(cx, "已采集系统上下文用于洞察验证", UI)
            .await;
        app.click(cx, "composer-context-ring-btn");
        app.wait_for_element(cx, "context-popover-open-insights-btn", UI)
            .await;
        app.click(cx, "context-popover-open-insights-btn");
        app.wait_for_element(cx, "insights-view", UI).await;
        // R5-P2-04: Assert real session detail loaded (not failed/mismatched), not merely open-chat btn.
        app.wait_for_element(cx, "ci-session-detail-loaded", UI)
            .await;
        app.wait_for_element(cx, "ci-open-chat-btn", UI).await;
        app.wait_for(cx, UI, |win, _| {
            win.try_find("ci-session-detail-loaded")
                .is_some_and(|n| n.visible())
                && win.try_find("insights-cstoa-col").is_none()
        })
        .await;

        // 5. Return to the active session, open Ctrl+P command palette, and open Insights ->
        // must land directly on that session's detail tab rather than Overview.
        app.click(cx, "ci-open-chat-btn");
        app.wait_for(cx, UI, |win, _| win.try_find("insights-view").is_none())
            .await;
        app.press(cx, "ctrl-p");
        app.wait_for_element(cx, "command-palette-modal-i70mz", UI)
            .await;
        app.click(cx, "command-palette-item-6");
        app.wait_for_element(cx, "ci-session-detail-loaded", UI)
            .await;

        // 6. Navigate to Home (outside any session), open Ctrl+P -> Insights must land on Overview.
        app.press(cx, "escape");
        app.wait_for(cx, UI, |win, _| win.try_find("insights-view").is_none())
            .await;
        app.press(cx, "ctrl-n");
        app.press(cx, "ctrl-p");
        app.wait_for_element(cx, "command-palette-modal-i70mz", UI)
            .await;
        app.click(cx, "command-palette-item-6");
        app.wait_for_element(cx, "insights-view", UI).await;
        app.wait_for(cx, UI, |win, _| {
            win.try_find("insights-view").is_some_and(|n| n.visible())
                && win.try_find("ci-session-detail-loaded").is_none()
        })
        .await;
    })
    .await;
}
