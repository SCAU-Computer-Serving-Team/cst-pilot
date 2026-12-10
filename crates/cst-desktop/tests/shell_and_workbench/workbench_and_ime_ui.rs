use crate::common::KitTempFixture;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cst_client::{AppHttpClient, CstClient, DraftKey, VerifiedServerEndpoint, WorkspaceView};
use cst_desktop::open_desktop_shell_window_with_handle;
use cst_desktop::shell::register_shell_keys;
use cst_desktop::shell::sidebar::ShellRoute;
use cst_desktop::workbench::markdown_view::MarkdownStreamStore;
use cst_os::ProcessIdentity;
use gpui::{AppContext as _, EntityInputHandler, Focusable as _};
use gpui_kit::test::{TestAppContextExt, TestWindowExt};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

#[gpui_kit::test]
async fn streaming_markdown_incremental_push_str_and_unclosed_code_fence(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);

    cx.update(|cx| {
        let mut store = MarkdownStreamStore::default();
        let mut acc = String::new();

        let first_entity = store.sync_entry("msg-stream-1", "# 磁盘与驱动巡检报告\n\n", cx);
        let first_id = first_entity.entity_id();
        acc.push_str("# 磁盘与驱动巡检报告\n\n");

        // Stream 120 incremental chunks including a long single paragraph and an unclosed ```powershell code block
        for i in 0..80 {
            let chunk = format!("第{i}段连续采样说明，核对系统卷簇大小与驱动签名状态。");
            acc.push_str(&chunk);
            let current = store.sync_entry("msg-stream-1", &acc, cx);
            assert_eq!(
                current.entity_id(),
                first_id,
                "streaming delta {i} must mutate existing TextViewState via push_str without recreating Entity"
            );
        }

        acc.push_str("\n\n```powershell\nGet-Volume | Format-Table DriveLetter, SizeRemaining\n");
        for i in 0..40 {
            let line = format!("Write-Output '采样行 {i}'\n");
            acc.push_str(&line);
            let current = store.sync_entry("msg-stream-1", &acc, cx);
            assert_eq!(current.entity_id(), first_id);
        }

        // Finalize closing fence via `message_end` snapshot reconciliation (`set_text` / `push_str`)
        acc.push_str("```\n\n| 盘符 | 剩余空间 |\n|---|---|\n| C: | 128 GB |\n");
        let finalized = store.sync_entry("msg-stream-1", &acc, cx);
        assert_eq!(finalized.entity_id(), first_id);
        assert_eq!(store.len(), 1);
    });
}

#[derive(Default)]
struct WorkbenchMockState {
    created_sessions: usize,
    sent_messages: Vec<Value>,
    reordered_queues: Vec<Value>,
    steered_items: Vec<String>,
    selected_thinking_bodies: Vec<Value>,
}

struct WorkbenchMockBackend {
    rt: Option<tokio::runtime::Runtime>,
    port: u16,
    token: String,
    state: Arc<Mutex<WorkbenchMockState>>,
    stop: Arc<AtomicBool>,
}

use crate::common::read_full_http as read_full_http_request;

impl WorkbenchMockBackend {
    fn rt(&self) -> &tokio::runtime::Runtime {
        self.rt.as_ref().unwrap()
    }

    fn start() -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let state = Arc::new(Mutex::new(WorkbenchMockState::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let token = "wb-test-token".to_owned();

        let state_srv = Arc::clone(&state);
        let stop_srv = Arc::clone(&stop);
        let port = rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::spawn(async move {
                while !stop_srv.load(Ordering::Relaxed) {
                    let Ok((mut stream, _)) = listener.accept().await else {
                        break;
                    };
                    let st = Arc::clone(&state_srv);
                    let st_stop = Arc::clone(&stop_srv);
                    tokio::spawn(async move {
                        let Some((method_owned, path_owned, body_owned)) =
                            read_full_http_request(&mut stream).await
                        else {
                            return;
                        };
                        let method = method_owned.as_str();
                        let path = path_owned.as_str();
                        let body_str = body_owned.as_str();

                        if method == "GET"
                            && (path.starts_with("/api/app/events")
                                || path.starts_with("/api/events/stream"))
                        {
                            let hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\n: connected\n\n";
                            let _ = stream.write_all(hdr.as_bytes()).await;
                            while !st_stop.load(Ordering::Relaxed) {
                                tokio::time::sleep(Duration::from_millis(200)).await;
                                if stream.write_all(b": ping\n\n").await.is_err() {
                                    break;
                                }
                            }
                            return;
                        }

                        let (status_line, resp_json) = {
                            let mut guard = st.lock().unwrap();
                            match (method, path) {
                                ("GET", "/api/health") => (
                                    "HTTP/1.1 200 OK",
                                    json!({ "connected": true, "stopping": false, "version": "v0.1.0" }),
                                ),
                                ("GET", "/api/state") => (
                                    "HTTP/1.1 200 OK",
                                    json!({
                                        "version": "v0.1.0",
                                        "channelMode": "app_active",
                                        "multiplexStream": true
                                    }),
                                ),
                                ("GET", "/api/sessions") => {
                                    let sessions = if guard.created_sessions > 0 {
                                        vec![json!({
                                            "id": "sess-new",
                                            "title": "磁盘空间与蓝屏巡检",
                                            "running": true
                                        })]
                                    } else {
                                        Vec::new()
                                    };
                                    ("HTTP/1.1 200 OK", json!({ "sessions": sessions }))
                                }
                                ("POST", "/api/sessions") => {
                                    guard.created_sessions += 1;
                                    (
                                        "HTTP/1.1 200 OK",
                                        json!({
                                            "id": "sess-new",
                                            "title": "磁盘空间与蓝屏巡检",
                                            "running": false
                                        }),
                                    )
                                }
                                ("POST", "/api/sessions/sess-new/messages") => {
                                    if let Ok(v) = serde_json::from_str::<Value>(body_str) {
                                        guard.sent_messages.push(v);
                                    }
                                    (
                                        "HTTP/1.1 202 Accepted",
                                        json!({ "accepted": true, "sessionId": "sess-new" }),
                                    )
                                }
                                ("GET", "/api/sessions/sess-new") => (
                                    "HTTP/1.1 200 OK",
                                    json!({
                                        "id": "sess-new",
                                        "running": true,
                                        "contextUsage": {
                                            "tokens": 24000,
                                            "contextWindow": 128000,
                                            "percent": 18.75
                                        },
                                        "queue": {
                                            "version": 7,
                                            "paused": false,
                                            "items": [
                                                { "id": "q1", "text": "补充查看系统事件日志", "status": "pending", "delivery": "queue" },
                                                { "id": "q2", "text": "检查显卡驱动版本", "status": "pending", "delivery": "queue" }
                                            ]
                                        },
                                        "messages": [
                                            { "id": "u-1", "role": "user", "timestamp": 1000, "content": "你好，排查蓝屏" },
                                            { "id": "a-1", "role": "assistant", "timestamp": 1200, "durationMs": 1500, "content": "正在收集转储与磁盘状态。" }
                                        ],
                                        "entries": []
                                    }),
                                ),
                                ("PUT", p) if p.starts_with("/api/events/stream/") => (
                                    "HTTP/1.1 200 OK",
                                    json!({ "ok": true }),
                                ),
                                ("PUT", "/api/sessions/sess-new/queue/order") => {
                                    if let Ok(v) = serde_json::from_str::<Value>(body_str) {
                                        guard.reordered_queues.push(v);
                                    }
                                    if guard.reordered_queues.len() == 1 {
                                        ("HTTP/1.1 409 Conflict", json!({
                                            "error": "queue_version_conflict",
                                            "message": "队列已更新"
                                        }))
                                    } else {
                                    ("HTTP/1.1 200 OK", json!({
                                        "queue": {
                                            "version": 8,
                                            "items": [
                                                { "id": "q2", "text": "检查显卡驱动版本", "status": "pending", "delivery": "queue" },
                                                { "id": "q1", "text": "补充查看系统事件日志", "status": "pending", "delivery": "queue" },
                                                { "id": "q3", "text": "排查最新事件", "status": "pending", "delivery": "queue" }
                                            ]
                                        }
                                    }))
                                    }
                                }
                                ("POST", "/api/sessions/sess-new/queue/q1/steer") => {
                                    guard.steered_items.push("q1".to_owned());
                                    ("HTTP/1.1 200 OK", json!({ "ok": true }))
                                }
                                ("GET", p) if p.starts_with("/api/models") => (
                                    "HTTP/1.1 200 OK",
                                    json!({
                                        "models": [
                                            {
                                                "provider": "cstoa",
                                                "id": "gpt-5.4",
                                                "name": "GPT-5.4",
                                                "reasoning": true,
                                                "credentialReady": true,
                                                "thinkingLevels": ["low", "medium", "high", "max"],
                                                "thinkingLevel": "medium"
                                            }
                                        ],
                                        "catalog": [
                                            {
                                                "provider": "cstoa",
                                                "id": "gpt-5.4",
                                                "name": "GPT-5.4",
                                                "reasoning": true,
                                                "credentialReady": true,
                                                "thinkingLevels": ["low", "medium", "high", "max"],
                                                "thinkingLevel": "medium"
                                            }
                                        ],
                                        "selected": {
                                            "provider": "cstoa",
                                            "id": "gpt-5.4",
                                            "name": "GPT-5.4",
                                            "reasoning": true,
                                            "credentialReady": true,
                                            "thinkingLevels": ["low", "medium", "high", "max"],
                                            "thinkingLevel": "medium"
                                        },
                                        "thinkingLevels": ["low", "medium", "high", "max"],
                                        "contextUsage": {
                                            "tokens": 24000,
                                            "contextWindow": 128000,
                                            "percent": 18.75
                                        },
                                        "usage": {
                                            "cacheHitRate": 0.642
                                        },
                                        "unavailableEnabled": []
                                    }),
                                ),
                                ("POST", "/api/models/thinking") => {
                                    if let Ok(v) = serde_json::from_str::<Value>(body_str) {
                                        guard.selected_thinking_bodies.push(v);
                                    }
                                    ("HTTP/1.1 200 OK", json!({ "ok": true }))
                                }
                                ("GET", p) if p.starts_with("/api/quota") => (
                                    "HTTP/1.1 200 OK",
                                    json!({
                                        "supported": true,
                                        "provider": "cstoa",
                                        "unit": "credit",
                                        "balance": 12500.0
                                    }),
                                ),
                                ("GET", p) if p.starts_with("/api/files") => (
                                    "HTTP/1.1 200 OK",
                                    json!({
                                        "total": 1,
                                        "files": [
                                            { "path": "logs/minidump.dmp", "dir": "logs" }
                                        ]
                                    }),
                                ),
                                ("GET", "/api/auth") => ("HTTP/1.1 200 OK", json!({ "providers": [] })),
                                ("GET", p) if p.starts_with("/api/account") => (
                                    "HTTP/1.1 200 OK",
                                    json!({
                                        "providerId": "cstoa",
                                        "signedIn": true,
                                        "profile": { "supported": true, "studentId": "20260001", "name": "测试队员" }
                                    }),
                                ),
                                ("GET", "/api/app/settings") => (
                                    "HTTP/1.1 200 OK",
                                    json!({
                                        "theme": "light",
                                        "defaultView": "gui",
                                        "sidebarCollapsed": false,
                                        "windowMaximized": false
                                    }),
                                ),
                                ("GET", "/api/ui-hints") => ("HTTP/1.1 200 OK", json!({})),
                                ("GET", "/api/app/update/status") => (
                                    "HTTP/1.1 200 OK",
                                    json!({ "status": { "phase": "idle" } }),
                                ),
                                _ => ("HTTP/1.1 200 OK", json!({})),
                            }
                        };

                        let body_bytes = serde_json::to_vec(&resp_json).unwrap();
                        let header = format!(
                            "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body_bytes.len()
                        );
                        let _ = stream.write_all(header.as_bytes()).await;
                        let _ = stream.write_all(&body_bytes).await;
                    });
                }
            });
            port
        });

        Self {
            rt: Some(rt),
            port,
            token,
            state,
            stop,
        }
    }
}

impl Drop for WorkbenchMockBackend {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

#[gpui_kit::test]
async fn headless_ime_composition_isolation_slash_tokens_draft_sharing_queue_and_model_picker(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.executor().allow_parking();
    let fixture = KitTempFixture::create();
    let backend = WorkbenchMockBackend::start();
    let self_id = ProcessIdentity::current().unwrap();
    let endpoint = VerifiedServerEndpoint {
        kit_root: fixture.root.clone(),
        pid: self_id.pid,
        process_created: self_id.created,
        port: backend.port,
        version: "v0.1.0".into(),
        http: AppHttpClient::new(backend.port, &backend.token).unwrap(),
        spawned_by_client: false,
    };
    let handle = CstClient::from_verified_endpoint(backend.rt().handle(), endpoint, None).unwrap();
    backend.rt().block_on(handle.refresh_globals()).unwrap();
    backend.rt().block_on(handle.refresh_models(None)).unwrap();

    let (win_handle, shell) = cx.update(|cx| {
        gpui_kit::init(cx);
        register_shell_keys(cx);
        open_desktop_shell_window_with_handle(handle.clone(), None, cx).unwrap()
    });

    // 1. Focus Home Composer, open Context Popover, and simulate active Chinese IME preedit (`replace_and_mark_text_in_range`)
    cx.update_window(win_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("workspace-home-view").visible());

        window.click("composer-context-ring-btn", cx);
        assert!(window.find("composer-context-popover-h5jg6d").visible());

        let home_comp = shell.read(cx).workbench().read(cx).home_composer().clone();
        let textarea = home_comp.read(cx).textarea_state().clone();
        textarea.update(cx, |st, cx| {
            let fh = st.presentation().focus_handle().clone();
            fh.focus(window, cx);
            EntityInputHandler::replace_and_mark_text_in_range(st, None, "nihao", None, window, cx);
        });
        let composing = home_comp.update(cx, |comp, cx| comp.is_ime_composing(window, cx));
        assert!(
            composing,
            "TextareaState must report active IME marked range during preedit"
        );
    })
    .unwrap();

    // Pressing `enter` and `escape` during IME composition MUST NOT submit OR dismiss the open popover!
    cx.update_window(win_handle, |_, window, cx| {
        window.press("enter", cx);
        window.press("escape", cx);
        assert!(
            window.find("composer-context-popover-h5jg6d").visible(),
            "IME Escape must only end IME composition without closing open popovers"
        );

        // Now that IME composition has ended, pressing `escape` closes the popover cleanly!
        window.press("escape", cx);
        assert!(window.try_find("composer-context-popover-h5jg6d").is_none());
    })
    .unwrap();

    assert_eq!(
        backend.state.lock().unwrap().created_sessions,
        0,
        "IME candidate selection Enter must NEVER trigger session creation or message send!"
    );

    // Tab accepts an open completion at the caret (preserving suffix) and lets focus escape when closed.
    cx.update_window(win_handle, |_, window, cx| {
        let textarea = shell
            .read(cx)
            .workbench()
            .read(cx)
            .home_composer()
            .read(cx)
            .textarea_state()
            .clone();
        textarea.update(cx, |st, cx| {
            st.focus(window, cx);
            st.set_value("尾部", window, cx);
        });
        window.press("home", cx);
        // With no active completion menu, Tab escapes composer without inserting text or opening completion.
        window.press("tab", cx);
        assert!(
            window
                .try_find("composer-completion-popover-p2bit")
                .is_none()
        );
        assert!(
            !textarea
                .read(cx)
                .presentation()
                .focus_handle()
                .is_focused(window),
            "Tab with no completion menu must move focus out of composer textarea"
        );
        assert_eq!(textarea.read(cx).value().as_ref(), "尾部");
        // Refocus composer at caret 0 and type `/` to trigger slash completion before the suffix.
        textarea.update(cx, |st, cx| {
            st.presentation().focus_handle().focus(window, cx);
            st.set_selected_range(0..0, cx);
            EntityInputHandler::replace_text_in_range(st, None, "/", window, cx);
        });
    })
    .unwrap();
    cx.update_window(win_handle, |_, window, cx| {
        let textarea = shell
            .read(cx)
            .workbench()
            .read(cx)
            .home_composer()
            .read(cx)
            .textarea_state()
            .clone();
        window.render_frame(cx);
        assert!(window.find("composer-completion-popover-p2bit").visible());
        window.press("down", cx);
        window.press("tab", cx);
        assert_eq!(textarea.read(cx).value().as_ref(), "/skill:ls 尾部");
    })
    .unwrap();

    // 2. Clear cancelled preedit, commit `/disk`, and test `/` completion -> `InlineToken` + GUI/TUI draft sharing!
    cx.update_window(win_handle, |_, window, cx| {
        let home_comp = shell.read(cx).workbench().read(cx).home_composer().clone();
        let textarea = home_comp.read(cx).textarea_state().clone();
        textarea.update(cx, |st, cx| {
            let fh = st.presentation().focus_handle().clone();
            fh.focus(window, cx);
            st.set_value("", window, cx);
            EntityInputHandler::replace_text_in_range(st, None, "/disk", window, cx);
        });
        let composing = home_comp.update(cx, |comp, cx| comp.is_ime_composing(window, cx));
        assert!(!composing);
    })
    .unwrap();

    cx.update_window(win_handle, |_, window, cx| {
        window.render_frame(cx);
        // `/` slash completion popover (`p2biT`) must be visible!
        assert!(window.find("composer-completion-popover-p2bit").visible());
        assert!(window.find("slash-item-disk").visible());

        // Press `enter` to accept `/skill:disk` into an atomic `InlineToken`!
        window.press("enter", cx);
        assert!(
            window
                .try_find("composer-completion-popover-p2bit")
                .is_none()
        );

        // Append user diagnostic question after the inline token
        let home_comp = shell.read(cx).workbench().read(cx).home_composer().clone();
        let textarea = home_comp.read(cx).textarea_state().clone();
        textarea.update(cx, |st, cx| {
            st.insert("你好，排查蓝屏", window, cx);
        });
    })
    .unwrap();

    cx.update_window(win_handle, |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();

    // Verify GUI <-> TUI shared `WorkspaceState` draft holds both `skill: "disk"` and `"你好，排查蓝屏"`
    let (draft_skill, draft_text) = handle.with_workspace_mut(|ws| {
        ws.switch_view(WorkspaceView::Tui, None);
        ws.switch_view(WorkspaceView::Gui, None);
        let d = ws.draft(&DraftKey::NewSession).unwrap();
        (d.skill_name().map(str::to_owned), d.text.clone())
    });
    assert_eq!(draft_skill.as_deref(), Some("disk"));
    assert_eq!(draft_text, "你好，排查蓝屏");

    // 3. Press `enter` (with IME idle) -> optimistic two-phase Home submission transitions to `ShellRoute::Session`!
    cx.update_window(win_handle, |_, window, cx| {
        window.press("enter", cx);
        window.press("enter", cx); // The unacknowledged draft must not be submitted again.
    })
    .unwrap();

    cx.wait_for(win_handle, Duration::from_secs(3), |window, _| {
        window.try_find("workspace-session-view").is_some()
            && window.try_find("composer-queue-bar-rneha").is_some()
    })
    .await;

    cx.update(|cx| {
        assert_eq!(shell.read(cx).route(), ShellRoute::Session);
    });
    {
        let guard = backend.state.lock().unwrap();
        assert_eq!(guard.created_sessions, 1);
        assert_eq!(guard.sent_messages.len(), 1);
        assert_eq!(
            guard.sent_messages[0].get("skill").and_then(Value::as_str),
            Some("disk")
        );
        assert_eq!(
            guard.sent_messages[0].get("text").and_then(Value::as_str),
            Some("你好，排查蓝屏")
        );
    }

    // 4. Verify `QueueBar` (`rnehA`) reorder (`version = 7`) and `立即` steer!
    cx.update_window(win_handle, |_, window, cx| {
        assert!(window.find("session-header-hukqs").visible());
        let q1_y = window.find("queue-item-row-q1").bounds().origin.y;
        let q2_y = window.find("queue-item-row-q2").bounds().origin.y;
        window.click("queue-move-down-q1", cx);
        // Controls reflect the optimistic order immediately; FLIP starts the
        // rows at their previous visual positions in that same frame.
        assert!(window.try_find("queue-move-up-q1").is_some());
        assert!(window.try_find("queue-move-down-q1").is_none());
        assert_eq!(window.find("queue-item-row-q1").bounds().origin.y, q1_y);
        assert_eq!(window.find("queue-item-row-q2").bounds().origin.y, q2_y);
    })
    .unwrap();

    // A rejected mutation restores the authoritative order and allows retry.
    cx.wait_for(win_handle, Duration::from_secs(2), |window, _| {
        window.try_find("workspace-top-error-bar").is_some()
            && window.try_find("queue-move-down-q1").is_some()
    })
    .await;
    cx.update_window(win_handle, |_, window, cx| {
        window.click("queue-move-down-q1", cx);
    })
    .unwrap();
    cx.wait_for(win_handle, Duration::from_secs(2), |window, _| {
        window.try_find("queue-item-row-q3").is_some()
    })
    .await;
    cx.update_window(win_handle, |_, window, cx| {
        window.click("queue-steer-btn-q1", cx);
    })
    .unwrap();

    let st_wait_q = Arc::clone(&backend.state);
    cx.wait_for(win_handle, Duration::from_secs(2), move |_, _| {
        let g = st_wait_q.lock().unwrap();
        !g.reordered_queues.is_empty() && !g.steered_items.is_empty()
    })
    .await;
    {
        let guard = backend.state.lock().unwrap();
        assert_eq!(guard.reordered_queues.len(), 2);
        for reorder in &guard.reordered_queues {
            assert_eq!(reorder["version"], 7);
            assert_eq!(reorder["ids"], json!(["q2", "q1"]));
        }
        assert_eq!(guard.steered_items, vec!["q1"]);
    }

    // Dismiss the context popover and select Max from the thinking submenu.
    cx.update_window(win_handle, |_, window, cx| {
        window.click("composer-context-ring-btn", cx);
        assert!(window.find("composer-context-popover-h5jg6d").visible());

        // Press `escape` -> closes context popover and restores focus to ring button
        window.press("escape", cx);
        assert!(window.try_find("composer-context-popover-h5jg6d").is_none());

        // Open two-level Model Picker (`d8zzg`) -> Thinking page (`L7GWjV`) -> select `Max`!
        window.click("composer-model-picker-btn", cx);
        assert!(window.find("composer-model-picker-d8zzg").visible());
        window.press("down", cx);
        window.press("enter", cx);
    })
    .unwrap();

    cx.wait_for(win_handle, Duration::from_secs(2), |window, _| {
        window
            .try_find("thinking-picker-back-btn")
            .is_some_and(|el| el.visible())
            && window
                .try_find("thinking-option-max")
                .is_some_and(|el| el.visible())
    })
    .await;

    cx.update_window(win_handle, |_, window, cx| {
        window.press("end", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        // Selecting a thinking level returns to Main (matching Web); Esc closes the picker.
        assert!(window.find("composer-model-picker-d8zzg").visible());
        assert!(window.try_find("thinking-option-max").is_none());
        window.press("escape", cx);
        assert!(window.try_find("composer-model-picker-d8zzg").is_none());
    })
    .unwrap();

    let st_wait_t = Arc::clone(&backend.state);
    cx.wait_for(win_handle, Duration::from_secs(2), move |_, _| {
        !st_wait_t
            .lock()
            .unwrap()
            .selected_thinking_bodies
            .is_empty()
    })
    .await;
    {
        let guard = backend.state.lock().unwrap();
        assert_eq!(guard.selected_thinking_bodies.len(), 1);
        assert_eq!(
            guard.selected_thinking_bodies[0],
            json!({ "sessionId": "sess-new", "level": "max" })
        );
    }

    // 5. Rapid consecutive `Shift+Tab` presses in an active session must have zero cooldown,
    // advance optimistically on every single press without losing textarea focus, and persist
    // the final settled level to the backend.
    cx.update_window(win_handle, |_, window, cx| {
        let composer = shell
            .read(cx)
            .workbench()
            .read(cx)
            .session_composer()
            .clone();
        composer.update(cx, |c, cx| c.focus_input(window, cx));
        window.render_frame(cx);

        for expected in ["low", "medium", "high"] {
            window.press("shift-tab", cx);
            let actual = handle.with_workspace(|ws| {
                ws.draft(&DraftKey::Session("sess-new".into()))
                    .and_then(|d| d.selected_thinking_level.clone())
            });
            assert_eq!(
                actual.as_deref(),
                Some(expected),
                "rapid Shift+Tab must advance immediately without cooldown"
            );
            assert!(
                composer.read(cx).focus_handle(cx).is_focused(window),
                "rapid Shift+Tab must keep focus on composer textarea"
            );
        }
    })
    .unwrap();

    let st_wait_rapid = Arc::clone(&backend.state);
    cx.wait_for(win_handle, Duration::from_secs(2), move |_, _| {
        st_wait_rapid
            .lock()
            .unwrap()
            .selected_thinking_bodies
            .last()
            .is_some_and(|v| v == &json!({ "sessionId": "sess-new", "level": "high" }))
    })
    .await;
}

#[derive(Default)]
struct ChatActionsMockState {
    navigated_entries: Vec<Value>,
    cleared_count: usize,
    forked_entries: Vec<Value>,
    deleted_queue_items: Vec<(String, Value)>,
    sent_messages: Vec<(String, Value)>,
}

struct ChatActionsMockBackend {
    rt: Option<tokio::runtime::Runtime>,
    port: u16,
    token: String,
    state: Arc<Mutex<ChatActionsMockState>>,
    stop: Arc<AtomicBool>,
}

impl ChatActionsMockBackend {
    fn rt(&self) -> &tokio::runtime::Runtime {
        self.rt.as_ref().unwrap()
    }

    fn start() -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let state = Arc::new(Mutex::new(ChatActionsMockState::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let token = "chat-actions-token".to_owned();

        let state_srv = Arc::clone(&state);
        let stop_srv = Arc::clone(&stop);
        let port = rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::spawn(async move {
                while !stop_srv.load(Ordering::Relaxed) {
                    let Ok((mut stream, _)) = listener.accept().await else {
                        break;
                    };
                    let st = Arc::clone(&state_srv);
                    let st_stop = Arc::clone(&stop_srv);
                    tokio::spawn(async move {
                        let Some((method_owned, path_owned, body_owned)) =
                            read_full_http_request(&mut stream).await
                        else {
                            return;
                        };
                        let method = method_owned.as_str();
                        let path = path_owned.as_str();
                        let body_str = body_owned.as_str();

                        if method == "GET"
                            && (path.starts_with("/api/app/events")
                                || path.starts_with("/api/events/stream"))
                        {
                            let hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\n: connected\n\n";
                            let _ = stream.write_all(hdr.as_bytes()).await;
                            while !st_stop.load(Ordering::Relaxed) {
                                tokio::time::sleep(Duration::from_millis(200)).await;
                                if stream.write_all(b": ping\n\n").await.is_err() {
                                    break;
                                }
                            }
                            return;
                        }

                        if method == "GET" && path == "/api/sessions/sess-forked/attachments/queue-attachment" {
                            use image::ImageEncoder as _;
                            assert!(st.lock().unwrap().deleted_queue_items.is_empty());
                            let mut png = Vec::new();
                            image::codecs::png::PngEncoder::new(&mut png)
                                .write_image(&[255, 0, 0, 255], 1, 1, image::ExtendedColorType::Rgba8)
                                .unwrap();
                            let header = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                png.len()
                            );
                            let _ = stream.write_all(header.as_bytes()).await;
                            let _ = stream.write_all(&png).await;
                            return;
                        }

                        let (status_line, resp_json) = {
                            let mut guard = st.lock().unwrap();
                            match (method, path) {
                                ("GET", "/api/health") => (
                                    "HTTP/1.1 200 OK",
                                    json!({ "connected": true, "stopping": false, "version": "v0.1.0" }),
                                ),
                                ("GET", "/api/state") => {
                                    let mut sessions = vec![json!({
                                        "id": "sess-chat",
                                        "title": "磁盘与分区排查",
                                        "createdAt": "2026-11-23T08:00:00Z",
                                        "updatedAt": "2026-11-23T08:05:00Z",
                                        "running": false
                                    })];
                                    if !guard.forked_entries.is_empty() {
                                        sessions.insert(
                                            0,
                                            json!({
                                                "id": "sess-forked",
                                                "title": "磁盘与分区排查 (分支)",
                                                "createdAt": "2026-11-23T08:06:00Z",
                                                "updatedAt": "2026-11-23T08:06:00Z",
                                                "running": true
                                            }),
                                        );
                                    }
                                    (
                                        "HTTP/1.1 200 OK",
                                        json!({
                                            "version": "v0.1.0",
                                            "channelMode": "app_active",
                                            "multiplexStream": true,
                                            "sessions": sessions
                                        }),
                                    )
                                }
                                ("GET", "/api/sessions") => {
                                    let mut sessions = vec![json!({
                                        "id": "sess-chat",
                                        "title": "磁盘与分区排查",
                                        "createdAt": "2026-11-23T08:00:00Z",
                                        "updatedAt": "2026-11-23T08:05:00Z",
                                        "running": false
                                    })];
                                    if !guard.forked_entries.is_empty() {
                                        sessions.insert(
                                            0,
                                            json!({
                                                "id": "sess-forked",
                                                "title": "磁盘与分区排查 (分支)",
                                                "createdAt": "2026-11-23T08:06:00Z",
                                                "updatedAt": "2026-11-23T08:06:00Z",
                                                "running": true
                                            }),
                                        );
                                    }
                                    ("HTTP/1.1 200 OK", json!({ "sessions": sessions }))
                                }
                                ("GET", "/api/sessions/sess-chat") => (
                                    "HTTP/1.1 200 OK",
                                    json!({
                                        "id": "sess-chat",
                                        "running": false,
                                        "leafId": "a-1",
                                        "entries": [
                                            {
                                                "id": "u-0",
                                                "parentId": null,
                                                "message": { "role": "user", "timestamp": 1000, "content": "你好" }
                                            },
                                            {
                                                "id": "a-0",
                                                "parentId": "u-0",
                                                "message": {
                                                    "role": "assistant",
                                                    "timestamp": 1200,
                                                    "durationMs": 1200,
                                                    "stopReason": "stop",
                                                    "content": [
                                                        { "type": "toolCall", "id": "tc-disk", "name": "disk", "arguments": { "scope": "space" } },
                                                        { "type": "text", "text": "你好，刚才查过 C 盘空间充足。" }
                                                    ]
                                                }
                                            },
                                            {
                                                "id": "r-0",
                                                "parentId": "a-0",
                                                "message": {
                                                    "role": "toolResult",
                                                    "toolCallId": "tc-disk",
                                                    "toolName": "disk",
                                                    "isError": false,
                                                    "content": [{ "type": "text", "text": "{\"volumes\":[]}" }]
                                                }
                                            },
                                            {
                                                "id": "u-1",
                                                "parentId": "a-0",
                                                "message": { "role": "user", "timestamp": 2000, "content": "排查 D 盘" }
                                            },
                                            {
                                                "id": "a-1",
                                                "parentId": "u-1",
                                                "message": {
                                                    "role": "assistant",
                                                    "timestamp": 2400,
                                                    "durationMs": 800,
                                                    "stopReason": "stop",
                                                    "content": [{ "type": "text", "text": "D 盘未加密，剩余 512 GB。" }]
                                                }
                                            }
                                        ],
                                        "messages": []
                                    }),
                                ),
                                ("GET", "/api/sessions/sess-chat/tree") => (
                                    "HTTP/1.1 200 OK",
                                    json!({
                                        "leafId": "a-1",
                                        "tree": [
                                            {
                                                "entry": { "id": "u-0", "parentId": null, "type": "message", "message": { "role": "user", "content": "你好" } },
                                                "children": [
                                                    {
                                                        "entry": { "id": "a-0", "parentId": "u-0", "type": "message", "message": { "role": "assistant", "content": "你好" } },
                                                        "children": [
                                                            {
                                                                "entry": { "id": "u-1", "parentId": "a-0", "type": "message", "message": { "role": "user", "content": "排查 D 盘" } },
                                                                "children": [
                                                                    {
                                                                        "entry": { "id": "a-1", "parentId": "u-1", "type": "message", "message": { "role": "assistant", "content": "D 盘未加密" } },
                                                                        "children": []
                                                                    }
                                                                ]
                                                            }
                                                        ]
                                                    }
                                                ]
                                            }
                                        ]
                                    }),
                                ),
                                ("POST", "/api/sessions/sess-chat/tree/navigate") => {
                                    if let Ok(v) = serde_json::from_str::<Value>(body_str) {
                                        guard.navigated_entries.push(v);
                                    }
                                    ("HTTP/1.1 200 OK", json!({ "cancelled": false }))
                                }
                                ("POST", "/api/sessions/sess-chat/clear") => {
                                    guard.cleared_count += 1;
                                    ("HTTP/1.1 200 OK", json!({ "ok": true }))
                                }
                                ("POST", "/api/sessions/sess-chat/fork") => {
                                    if let Ok(v) = serde_json::from_str::<Value>(body_str) {
                                        guard.forked_entries.push(v);
                                    }
                                    ("HTTP/1.1 200 OK", json!({ "id": "sess-forked" }))
                                }
                                ("GET", "/api/sessions/sess-forked") => {
                                    let q_items = if guard.deleted_queue_items.is_empty() {
                                        vec![json!({
                                            "id": "q1",
                                            "text": "然后是D盘",
                                            "skill": "disk",
                                            "images": [{"id": "queue-attachment", "mimeType": "image/png"}],
                                            "status": "pending",
                                            "delivery": "queue"
                                        })]
                                    } else {
                                        Vec::new()
                                    };
                                    (
                                        "HTTP/1.1 200 OK",
                                        json!({
                                            "id": "sess-forked",
                                            "running": true,
                                            "leafId": "a-0",
                                            "queue": {
                                                "version": if guard.deleted_queue_items.is_empty() { 3 } else { 4 },
                                                "paused": false,
                                                "items": q_items
                                            },
                                            "entries": [
                                                {
                                                    "id": "u-0",
                                                    "parentId": null,
                                                    "message": { "role": "user", "timestamp": 1000, "content": "你好" }
                                                },
                                                {
                                                    "id": "a-0",
                                                    "parentId": "u-0",
                                                    "message": {
                                                        "role": "assistant",
                                                        "timestamp": 1200,
                                                        "durationMs": 1200,
                                                        "stopReason": "stop",
                                                        "content": [{ "type": "text", "text": "你好，刚才查过 C 盘空间充足。" }]
                                                    }
                                                }
                                            ],
                                            "messages": []
                                        }),
                                    )
                                }
                                ("DELETE", "/api/sessions/sess-forked/queue/q1") => {
                                    let parsed = serde_json::from_str::<Value>(body_str)
                                        .unwrap_or_else(|_| json!({}));
                                    guard.deleted_queue_items.push(("q1".to_owned(), parsed));
                                    (
                                        "HTTP/1.1 200 OK",
                                        json!({
                                            "queue": {
                                                "version": 4,
                                                "paused": false,
                                                "items": []
                                            }
                                        }),
                                    )
                                }
                                ("POST", p) if p.ends_with("/messages") => {
                                    if let Ok(v) = serde_json::from_str::<Value>(body_str) {
                                        guard.sent_messages.push((p.to_owned(), v));
                                    }
                                    (
                                        "HTTP/1.1 202 Accepted",
                                        json!({ "accepted": true }),
                                    )
                                }
                                ("PUT", p) if p.starts_with("/api/events/stream/") => {
                                    ("HTTP/1.1 200 OK", json!({ "ok": true }))
                                }
                                ("GET", p) if p.starts_with("/api/models") => (
                                    "HTTP/1.1 200 OK",
                                    json!({
                                        "models": [{
                                            "provider": "cstoa",
                                            "id": "gpt-5.4",
                                            "name": "GPT-5.4",
                                            "reasoning": true,
                                            "credentialReady": true,
                                            "thinkingLevels": ["low", "medium", "high"],
                                            "thinkingLevel": "medium"
                                        }],
                                        "catalog": [{
                                            "provider": "cstoa",
                                            "id": "gpt-5.4",
                                            "name": "GPT-5.4",
                                            "reasoning": true,
                                            "credentialReady": true,
                                            "thinkingLevels": ["low", "medium", "high"],
                                            "thinkingLevel": "medium"
                                        }],
                                        "selected": {
                                            "provider": "cstoa",
                                            "id": "gpt-5.4",
                                            "name": "GPT-5.4",
                                            "reasoning": true,
                                            "credentialReady": true,
                                            "thinkingLevels": ["low", "medium", "high"],
                                            "thinkingLevel": "medium"
                                        },
                                        "thinkingLevels": ["low", "medium", "high"],
                                        "unavailableEnabled": []
                                    }),
                                ),
                                ("GET", "/api/auth") => {
                                    ("HTTP/1.1 200 OK", json!({ "providers": [] }))
                                }
                                ("GET", p) if p.starts_with("/api/account") => (
                                    "HTTP/1.1 200 OK",
                                    json!({ "providerId": "cstoa", "signedIn": true }),
                                ),
                                ("GET", "/api/app/settings") => (
                                    "HTTP/1.1 200 OK",
                                    json!({
                                        "theme": "light",
                                        "defaultView": "gui",
                                        "sidebarCollapsed": false,
                                        "windowMaximized": false
                                    }),
                                ),
                                ("GET", "/api/ui-hints") => ("HTTP/1.1 200 OK", json!({})),
                                ("GET", "/api/app/update/status") => (
                                    "HTTP/1.1 200 OK",
                                    json!({ "status": { "phase": "idle" } }),
                                ),
                                _ => ("HTTP/1.1 200 OK", json!({})),
                            }
                        };

                        let body_bytes = serde_json::to_vec(&resp_json).unwrap();
                        let header = format!(
                            "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body_bytes.len()
                        );
                        let _ = stream.write_all(header.as_bytes()).await;
                        let _ = stream.write_all(&body_bytes).await;
                    });
                }
            });
            port
        });

        Self {
            rt: Some(rt),
            port,
            token,
            state,
            stop,
        }
    }
}

impl Drop for ChatActionsMockBackend {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

#[gpui_kit::test]
async fn message_actions_direct_fork_queue_edit_backfill_scroll_anchor_and_ime_clear(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.executor().allow_parking();
    let fixture = KitTempFixture::create();
    let backend = ChatActionsMockBackend::start();
    let self_id = ProcessIdentity::current().unwrap();
    let endpoint = VerifiedServerEndpoint {
        kit_root: fixture.root.clone(),
        pid: self_id.pid,
        process_created: self_id.created,
        port: backend.port,
        version: "v0.1.0".into(),
        http: AppHttpClient::new(backend.port, &backend.token).unwrap(),
        spawned_by_client: false,
    };
    let handle = CstClient::from_verified_endpoint(backend.rt().handle(), endpoint, None).unwrap();
    backend.rt().block_on(handle.refresh_globals()).unwrap();
    backend.rt().block_on(handle.refresh_models(None)).unwrap();

    let (win_handle, shell) = cx.update(|cx| {
        gpui_kit::init(cx);
        register_shell_keys(cx);
        open_desktop_shell_window_with_handle(handle.clone(), None, cx).unwrap()
    });

    cx.wait_for(win_handle, Duration::from_secs(3), |window, _| {
        window.try_find("sidebar-session-row-sess-chat").is_some()
    })
    .await;
    cx.update_window(win_handle, |_, window, cx| {
        window.click("sidebar-session-row-sess-chat", cx);
    })
    .unwrap();

    cx.wait_for(win_handle, Duration::from_secs(3), |window, _| {
        window.try_find("assistant-actions-u-0").is_some()
            && window.try_find("assistant-actions-u-1").is_some()
    })
    .await;

    // 1. Expanding a collapsible process header must disable `auto_follow_bottom` so the row stays stationary.
    cx.update_window(win_handle, |_, window, cx| {
        let ml = shell.read(cx).workbench().read(cx).message_list().clone();
        assert!(ml.read(cx).is_auto_following());
        window.click("process-hdr-u-0:process-start", cx);
        assert!(
            !ml.read(cx).is_auto_following(),
            "manual expand/collapse must stop auto-follow so the header row stays stationary"
        );
    })
    .unwrap();

    // 2. Put an unsent draft in `session_composer`; verify `重新生成` (`assistant-retry-btn-u-1`)
    // navigates to `a-0` and resubmits `"排查 D 盘"` directly WITHOUT wiping the unsent draft!
    cx.update_window(win_handle, |_, window, cx| {
        let sess_comp = shell
            .read(cx)
            .workbench()
            .read(cx)
            .session_composer()
            .clone();
        let textarea = sess_comp.read(cx).textarea_state().clone();
        textarea.update(cx, |st, cx| {
            st.focus(window, cx);
            st.set_value("保留中的草稿", window, cx);
        });
        window.render_frame(cx);
        window.click("assistant-retry-btn-u-1", cx);
    })
    .unwrap();

    let st_retry = Arc::clone(&backend.state);
    let shell_retry = shell.clone();
    cx.wait_for(win_handle, Duration::from_secs(3), move |_, cx| {
        let g = st_retry.lock().unwrap();
        let settled = shell_retry
            .read(cx)
            .workbench()
            .read(cx)
            .message_list()
            .read(cx)
            .is_auto_following();
        g.navigated_entries.len() == 1 && g.sent_messages.len() == 1 && settled
    })
    .await;
    {
        let g = backend.state.lock().unwrap();
        assert_eq!(g.navigated_entries[0]["entryId"], "u-1");
        assert_eq!(g.sent_messages[0].0, "/api/sessions/sess-chat/messages");
        assert_eq!(g.sent_messages[0].1["text"], "排查 D 盘");
    }
    cx.update(|cx| {
        let val = shell
            .read(cx)
            .workbench()
            .read(cx)
            .session_composer()
            .read(cx)
            .textarea_state()
            .read(cx)
            .value()
            .to_string();
        assert_eq!(
            val, "保留中的草稿",
            "regenerating a history turn must preserve unsent composer draft"
        );
    });

    // 3. Edit Turn 0 (`user-edit-btn-u-0`; assistant side `VS7mw` has no edit button):
    // enters seamless inline editing inside the original user bubble without opening any draft-overwrite modal
    // and without disturbing the unsent bottom composer draft `"保留中的草稿"`.
    cx.update_window(win_handle, |_, window, cx| {
        let ml = shell.read(cx).workbench().read(cx).message_list().clone();
        ml.update(cx, |m, cx| m.scroll_to_top(cx));
        window.render_frame(cx);
        assert!(
            window.try_find("assistant-edit-btn-u-0").is_none(),
            "assistant action bar must not render edit message button"
        );
        window.click("user-edit-btn-u-0", cx);
    })
    .unwrap();
    cx.update_window(win_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("overwrite-draft-confirm-card").is_none(),
            "inline bubble edit must not show draft overwrite dialog"
        );
        assert!(window.find("user-inline-edit-bubble-u-0").visible());
        window.click("user-inline-edit-cancel-u-0", cx);
        window.render_frame(cx);
        assert!(window.try_find("user-inline-edit-bubble-u-0").is_none());
    })
    .unwrap();
    assert_eq!(backend.state.lock().unwrap().navigated_entries.len(), 1);

    cx.update_window(win_handle, |_, window, cx| {
        window.click("user-edit-btn-u-0", cx);
        window.render_frame(cx);
        let inline_ta = shell
            .read(cx)
            .workbench()
            .read(cx)
            .message_list()
            .read(cx)
            .inline_edit_textarea()
            .expect("inline bubble textarea must be active");
        // Whitespace-only edit (unchanged after trim) closes inline edit without regenerating.
        inline_ta.update(cx, |st, cx| {
            st.set_value("  你好  ", window, cx);
        });
        window.render_frame(cx);
        window.click("user-inline-edit-submit-u-0", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("user-inline-edit-bubble-u-0").is_none(),
            "whitespace-only edit must close inline edit without submitting"
        );
    })
    .unwrap();
    assert_eq!(backend.state.lock().unwrap().navigated_entries.len(), 1);
    assert_eq!(backend.state.lock().unwrap().sent_messages.len(), 1);

    cx.update_window(win_handle, |_, window, cx| {
        window.click("user-edit-btn-u-0", cx);
        window.render_frame(cx);
        let inline_ta = shell
            .read(cx)
            .workbench()
            .read(cx)
            .message_list()
            .read(cx)
            .inline_edit_textarea()
            .expect("inline bubble textarea must be active");
        let short_bounds = window.find("user-inline-edit-bubble-u-0").bounds();
        // Expanding single-line CJK text grows bubble width in real time without premature wrapping.
        inline_ta.update(cx, |st, cx| {
            st.set_value("测试一下各种工具，主要是边缘情况", window, cx);
        });
        window.render_frame(cx);
        window.render_frame(cx);
        let cjk_bounds = window.find("user-inline-edit-bubble-u-0").bounds();
        assert!(
            cjk_bounds.size.width > short_bounds.size.width,
            "inline edit bubble width must expand in real time for longer CJK text: short={:?}, cjk={:?}",
            short_bounds.size,
            cjk_bounds.size
        );
        assert!(
            (f32::from(cjk_bounds.size.height) - f32::from(short_bounds.size.height)).abs() <= 2.0,
            "single-line CJK text must not wrap prematurely inside inline edit bubble: short={:?}, cjk={:?}",
            short_bounds.size,
            cjk_bounds.size
        );
        // Multi-line text grows bubble height via Textarea auto-grow to wrap all lines cleanly.
        inline_ta.update(cx, |st, cx| {
            st.set_value("第一行文字\n第二行文字\n第三行文字", window, cx);
        });
        window.render_frame(cx);
        window.render_frame(cx);
        let multi_bounds = window.find("user-inline-edit-bubble-u-0").bounds();
        assert!(
            multi_bounds.size.height > cjk_bounds.size.height,
            "multi-line inline edit bubble must expand vertically to contain all lines: short={:?}, multi={:?}",
            short_bounds.size,
            multi_bounds.size
        );
        inline_ta.update(cx, |st, cx| {
            st.set_value("  修改后的你好  ", window, cx);
        });
        window.render_frame(cx);
        window.click("user-inline-edit-submit-u-0", cx);
    })
    .unwrap();

    let st_edit_done = Arc::clone(&backend.state);
    let shell_edit_done = shell.clone();
    cx.wait_for(win_handle, Duration::from_secs(3), move |_, cx| {
        let g = st_edit_done.lock().unwrap();
        let rewound = g.navigated_entries.len() == 2;
        let sent_edited =
            g.sent_messages.len() == 2 && g.sent_messages[1].1["text"] == "修改后的你好";
        let ml = shell_edit_done
            .read(cx)
            .workbench()
            .read(cx)
            .message_list()
            .read(cx);
        let settled = !ml.is_action_in_flight();
        let draft_preserved = shell_edit_done
            .read(cx)
            .workbench()
            .read(cx)
            .session_composer()
            .read(cx)
            .textarea_state()
            .read(cx)
            .value()
            .as_ref()
            == "保留中的草稿";
        rewound && sent_edited && settled && draft_preserved
    })
    .await;
    assert_eq!(
        backend.state.lock().unwrap().navigated_entries[1]["entryId"],
        "u-0"
    );

    // 4. Direct Fork (`assistant-fork-btn-u-0`): posts `entryId: "a-0"` and switches straight to `"sess-forked"`!
    cx.update_window(win_handle, |_, window, cx| {
        let ml = shell.read(cx).workbench().read(cx).message_list().clone();
        ml.update(cx, |m, cx| m.scroll_to_top(cx));
        window.render_frame(cx);
        window.click("assistant-fork-btn-u-0", cx);
    })
    .unwrap();

    cx.wait_for(win_handle, Duration::from_secs(3), |window, _| {
        window.try_find("queue-steer-btn-q1").is_some()
            && window.try_find("queue-edit-btn-q1").is_some()
    })
    .await;
    {
        let g = backend.state.lock().unwrap();
        assert_eq!(g.forked_entries.len(), 1);
        assert_eq!(
            g.forked_entries[0]["entryId"], "a-0",
            "fork must pass the target assistant entry ID directly"
        );
    }

    // 5. Queue chinese message submission with active IME preedit via mouse click on `composer-send-btn-b0mrik`:
    // composer must clear both Chinese text and IME marked range immediately!
    cx.update_window(win_handle, |_, window, cx| {
        let sess_comp = shell
            .read(cx)
            .workbench()
            .read(cx)
            .session_composer()
            .clone();
        let textarea = sess_comp.read(cx).textarea_state().clone();
        textarea.update(cx, |st, cx| {
            st.focus(window, cx);
            st.set_value("检查内存", window, cx);
            let end_utf16 = st.value().encode_utf16().count();
            EntityInputHandler::replace_and_mark_text_in_range(
                st,
                Some(end_utf16..end_utf16),
                "占用",
                None,
                window,
                cx,
            );
        });
        assert!(sess_comp.update(cx, |c, cx| c.is_ime_composing(window, cx)));
        window.render_frame(cx);
        window.click("composer-send-btn-b0mrik", cx);

        assert_eq!(
            textarea.read(cx).value().as_ref(),
            "",
            "Chinese text must be cleared from composer immediately upon queuing/sending"
        );
        assert!(
            !sess_comp.update(cx, |c, cx| c.is_ime_composing(window, cx)),
            "IME marked range must be cleared immediately after queuing/sending"
        );
    })
    .unwrap();

    let st_queued = Arc::clone(&backend.state);
    cx.wait_for(win_handle, Duration::from_secs(3), move |_, _| {
        st_queued.lock().unwrap().sent_messages.len() == 3
    })
    .await;
    assert_eq!(
        backend.state.lock().unwrap().sent_messages[2].1["text"],
        "检查内存占用"
    );

    // 6. Queue Edit (`queue-edit-btn-q1`): non-empty draft prompts confirmation, then `DELETE /queue/q1` (`version: 3`)
    // removes the queued item and backfills `/skill:disk` + `"然后是D盘"` into the main composer!
    cx.update_window(win_handle, |_, window, cx| {
        let textarea = shell
            .read(cx)
            .workbench()
            .read(cx)
            .session_composer()
            .read(cx)
            .textarea_state()
            .clone();
        textarea.update(cx, |st, cx| {
            st.focus(window, cx);
            st.set_value("未发草稿", window, cx);
        });
        window.render_frame(cx);
        window.click("queue-edit-btn-q1", cx);
    })
    .unwrap();
    cx.update_window(win_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("overwrite-draft-confirm-card").visible());
        window.click("overwrite-draft-confirm-btn", cx);
    })
    .unwrap();

    let st_qedit = Arc::clone(&backend.state);
    let shell_qedit = shell.clone();
    cx.wait_for(win_handle, Duration::from_secs(3), move |_, cx| {
        let deleted = st_qedit.lock().unwrap().deleted_queue_items.len() == 1;
        let val = shell_qedit
            .read(cx)
            .workbench()
            .read(cx)
            .session_composer()
            .read(cx)
            .textarea_state()
            .read(cx)
            .value()
            .to_string();
        deleted && val == "/skill:disk 然后是D盘"
    })
    .await;
    {
        let g = backend.state.lock().unwrap();
        assert_eq!(g.deleted_queue_items[0].0, "q1");
        assert_eq!(g.deleted_queue_items[0].1["version"], 3);
    }
    handle.with_workspace_mut(|ws| {
        let key = DraftKey::Session("sess-forked".into());
        assert_eq!(ws.draft(&key).unwrap().images.len(), 1);
        assert!(ws.image_pool().used_bytes() > 0);
        ws.draft_mut(key).images.clear();
        assert_eq!(ws.image_pool().used_bytes(), 0);
    });

    let sid = "sess-forked";
    let recovered = cst_client::ComposerDraft {
        text: "取回的排队消息".into(),
        ..Default::default()
    };
    for edit in [true, false] {
        handle.retain_recovered_payload(sid, &recovered).unwrap();
        let id =
            handle.with_outbox(|outbox| outbox.session_items(sid)[0].client_message_id.clone());
        let edit_id = format!("outbox-edit-{id}");
        let remove_id = format!("outbox-remove-{id}");
        cx.update_window(win_handle, |_, window, cx| {
            let list = shell.read(cx).workbench().read(cx).message_list().clone();
            list.update(cx, |view, cx| view.scroll_to_bottom_and_follow(cx));
            window.render_frame(cx);
        })
        .unwrap();
        cx.wait_for(win_handle, Duration::from_secs(3), |window, _| {
            window.try_find(edit_id.clone()).is_some()
                && window.try_find(remove_id.clone()).is_some()
        })
        .await;
        cx.update_window(win_handle, |_, window, cx| {
            assert!(window.try_find(format!("outbox-retry-{id}")).is_none());
            window.click(if edit { edit_id } else { remove_id }, cx);
        })
        .unwrap();
        if edit {
            cx.wait_for(win_handle, Duration::from_secs(2), |window, _| {
                window.try_find("overwrite-draft-confirm-card").is_some()
            })
            .await;
            cx.update_window(win_handle, |_, window, cx| {
                window.click("overwrite-draft-confirm-btn", cx);
            })
            .unwrap();
        }
        cx.wait_for(win_handle, Duration::from_secs(2), |_, _| {
            handle.with_outbox(|outbox| outbox.session_items(sid).is_empty())
        })
        .await;
        if edit {
            handle.with_workspace(|ws| {
                assert_eq!(
                    ws.draft(&DraftKey::Session(sid.into())).unwrap().text,
                    recovered.text
                )
            });
        }
    }
}
