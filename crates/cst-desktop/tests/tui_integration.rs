#![cfg(windows)]

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use cst_client::bootstrap::VerifiedServerEndpoint;
use cst_client::http::AppHttpClient;
use cst_client::runtime::CstClient;
use cst_client::{DraftKey, WorkspaceView};
use cst_desktop::open_desktop_shell_window_with_handle;
use cst_desktop::shell::register_shell_keys;
use cst_os::ProcessIdentity;
use gpui::{AppContext as _, Size, px};
use gpui_kit::test::TestWindowExt;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

#[derive(Default)]
struct MockTuiBackendState {
    tui_theme: String,
    tui_font_size: u16,
    desktop_patches: Vec<Value>,
    tui_patches: Vec<Value>,
    abort_posts: usize,
}

struct MockTuiBackend {
    rt: tokio::runtime::Runtime,
    port: u16,
    token: String,
    state: Arc<Mutex<MockTuiBackendState>>,
    app_events: tokio::sync::broadcast::Sender<String>,
    session_events: tokio::sync::broadcast::Sender<String>,
}

impl MockTuiBackend {
    fn start() -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let token = "tui-test-token".to_owned();
        let state = Arc::new(Mutex::new(MockTuiBackendState {
            tui_theme: "dark".to_owned(),
            tui_font_size: 14,
            desktop_patches: Vec::new(),
            tui_patches: Vec::new(),
            abort_posts: 0,
        }));
        let state_bg = Arc::clone(&state);
        let (app_events, _) = tokio::sync::broadcast::channel::<String>(16);
        let (session_events, _) = tokio::sync::broadcast::channel::<String>(16);
        let app_events_bg = app_events.clone();
        let session_events_bg = session_events.clone();
        let port = rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let st = Arc::clone(&state_bg);
                    let app_events = app_events_bg.clone();
                    let session_events = session_events_bg.clone();
                    tokio::spawn(async move {
                        let mut buf = vec![0u8; 16384];
                        let Ok(n) = stream.read(&mut buf).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let mut lines = req.lines();
                        let first = lines.next().unwrap_or("");
                        let mut parts = first.split_whitespace();
                        let method = parts.next().unwrap_or("GET");
                        let path = parts.next().unwrap_or("/");
                        let body_str = req.split("\r\n\r\n").nth(1).unwrap_or("");

                        if method == "GET" && (path.starts_with("/api/app/events") || path.starts_with("/api/events/stream")) {
                            let mut events = if path.starts_with("/api/app/events") { app_events.subscribe() } else { session_events.subscribe() };
                            if stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: keep-alive\r\n\r\n: connected\n\n").await.is_err() {
                                return;
                            }
                            if path.starts_with("/api/events/stream") {
                                let initial = "id: global:g0:1,s1:ep1:1\nevent: state\ndata: {\"type\":\"stream_ready\",\"subscribedSessions\":[\"s1\"]}\n\n";
                                let _ = stream.write_all(initial.as_bytes()).await;
                            }
                            while let Ok(frame) = events.recv().await {
                                if stream.write_all(frame.as_bytes()).await.is_err() {
                                    break;
                                }
                            }
                            return;
                        }
                        let (status, body) = match (method, path) {
                            ("GET", "/api/sessions/s1") => ("200 OK", json!({
                                "id": "s1", "eventCursor": "ep1:1", "cwd": "E:/test/project",
                                "running": true, "messages": [], "entries": []
                            }).to_string()),
                            ("POST", "/api/sessions/s1/abort") => {
                                st.lock().unwrap().abort_posts += 1;
                                ("200 OK", "{}".into())
                            }
                            ("PUT", p) if p.starts_with("/api/events/stream/") => ("200 OK", json!({"subscribedSessions":["s1"]}).to_string()),
                            ("GET", "/api/state") => (
                                "200 OK",
                                json!({
                                    "version": "0.7.0",
                                    "channelMode": "app_active",
                                    "commands": [],
                                    "sessions": [{"id":"s1", "title":"串流回归", "running":true}]
                                })
                                .to_string(),
                            ),
                            ("GET", "/api/models") => (
                                "200 OK",
                                json!({
                                    "models": [],
                                    "catalog": [],
                                    "selected": {
                                        "provider": "cstoa",
                                        "id": "deepseek-flash",
                                        "name": "DeepSeek Flash",
                                        "reasoning": true,
                                        "credentialReady": true,
                                        "thinkingLevels": ["off", "low", "medium", "high", "xhigh", "max"]
                                    },
                                    "thinkingLevels": ["off", "low", "medium", "high", "xhigh", "max"]
                                })
                                .to_string(),
                            ),
                            ("GET", "/api/auth/providers") => ("200 OK", "[]".to_owned()),
                            ("GET", "/api/account") => (
                                "200 OK",
                                json!({"providerId": "cstoa", "signedIn": false}).to_string(),
                            ),
                            ("GET", "/api/app/settings") => (
                                "200 OK",
                                json!({
                                    "theme": "light",
                                    "keyboardFocusStyle": "brackets",
                                    "defaultView": "gui",
                                    "sidebarCollapsed": false,
                                    "windowMaximized": false
                                })
                                .to_string(),
                            ),
                            ("PATCH", "/api/app/settings") => {
                                let patch: Value = serde_json::from_str(body_str).unwrap_or(json!({}));
                                let dv = patch
                                    .get("defaultView")
                                    .and_then(Value::as_str)
                                    .unwrap_or("gui")
                                    .to_owned();
                                st.lock().unwrap().desktop_patches.push(patch);
                                (
                                    "200 OK",
                                    json!({
                                        "theme": "light",
                                        "keyboardFocusStyle": "brackets",
                                        "defaultView": dv,
                                        "sidebarCollapsed": false,
                                        "windowMaximized": false
                                    })
                                    .to_string(),
                                )
                            }
                            ("GET", "/api/app/tui-settings") => {
                                let g = st.lock().unwrap();
                                (
                                    "200 OK",
                                    json!({
                                        "theme": g.tui_theme,
                                        "fontSize": g.tui_font_size
                                    })
                                    .to_string(),
                                )
                            }
                            ("PATCH", "/api/app/tui-settings") => {
                                let patch: Value = serde_json::from_str(body_str).unwrap_or(json!({}));
                                let mut g = st.lock().unwrap();
                                if let Some(t) = patch.get("theme").and_then(Value::as_str) {
                                    g.tui_theme = t.to_owned();
                                }
                                if let Some(fs) = patch.get("fontSize").and_then(Value::as_u64) {
                                    g.tui_font_size = fs as u16;
                                }
                                g.tui_patches.push(patch);
                                (
                                    "200 OK",
                                    json!({
                                        "theme": g.tui_theme,
                                        "fontSize": g.tui_font_size
                                    })
                                    .to_string(),
                                )
                            }
                            ("GET", "/api/app/update/status") => (
                                "200 OK",
                                json!({
                                    "currentVersion": "0.7.0",
                                    "status": { "phase": "idle", "message": "" }
                                })
                                .to_string(),
                            ),
                            _ => ("200 OK", "{}".to_owned()),
                        };

                        let resp = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                    });
                }
            });
            port
        });

        Self {
            rt,
            port,
            token,
            state,
            app_events,
            session_events,
        }
    }
}

fn make_temp_kit() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cst-desktop-tui-int-{}", Uuid::new_v4()));
    fs::create_dir_all(dir.join("data/config")).unwrap();
    dir
}

#[gpui_kit::test]
async fn built_in_tui_switches_seamlessly_preserves_draft_and_reflows_same_frame_on_resize(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.executor().allow_parking();
    let kit_root = make_temp_kit();
    let backend = MockTuiBackend::start();
    let self_id = ProcessIdentity::current().unwrap();
    let endpoint = VerifiedServerEndpoint {
        kit_root: kit_root.clone(),
        pid: self_id.pid,
        process_created: self_id.created,
        port: backend.port,
        version: "0.7.0".into(),
        http: AppHttpClient::new(backend.port, &backend.token).unwrap(),
        spawned_by_client: false,
    };
    let handle = CstClient::from_verified_endpoint(backend.rt.handle(), endpoint, None).unwrap();

    // Seed a shared draft in WorkspaceState BEFORE switching to built-in TUI
    handle.with_workspace_mut(|ws| {
        let d = ws.draft_mut(DraftKey::NewSession);
        d.text = "帮我排查 C 盘空间 @data/logs/test.log".to_owned();
    });

    let (win, shell) = cx.update(|cx| {
        gpui_kit::init(cx);
        register_shell_keys(cx);
        open_desktop_shell_window_with_handle(handle.clone(), None, cx).unwrap()
    });

    // 1. Click topbar "终端" button -> enters built-in TUI inside the same window
    cx.simulate_window_resize(win, Size::new(px(1280.0), px(800.0)));
    cx.update_window(win, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("topbar-view-tui-btn").visible());
        window.click("topbar-view-tui-btn", cx);
        window.render_frame(cx);
        assert!(window.find("tui-viewport").visible());
    })
    .unwrap();

    assert_eq!(
        handle.with_workspace(|ws| ws.active_view()),
        WorkspaceView::Tui
    );

    let (cols_wide, rows_wide, screen_text) = cx
        .update_window(win, |_, _, cx| {
            let tv = shell.read(cx).tui_view().read(cx);
            let (c, r) = tv.grid_dimensions();
            let text = tv.rendered_plain_lines().join("\n");
            (c, r, text)
        })
        .unwrap();

    assert!(
        cols_wide >= 60,
        "expected >= 60 cols at 1280px, got {cols_wide}"
    );
    assert!(
        rows_wide >= 20,
        "expected >= 20 rows at 800px, got {rows_wide}"
    );
    // Branding header + shared draft text must be rendered inside the Ratatui buffer
    assert!(
        screen_text.contains("cst-pilot"),
        "expected branding header in TUI buffer"
    );
    assert!(
        screen_text.contains("帮我排查 C 盘空间"),
        "expected shared draft text in TUI editor: {screen_text}"
    );

    // 2. Resize window narrower -> same-frame prepaint immediately shrinks grid columns & rows
    cx.simulate_window_resize(win, Size::new(px(1024.0), px(640.0)));
    let (cols_narrow, rows_narrow) = cx
        .update_window(win, |_, window, cx| {
            window.render_frame(cx);
            shell.read(cx).tui_view().read(cx).grid_dimensions()
        })
        .unwrap();
    assert!(
        rows_narrow < rows_wide,
        "expected rows to shrink on 800 -> 640 resize ({rows_wide} -> {rows_narrow})"
    );
    assert!(cols_narrow >= 20);

    // 3. Switch back to GUI via topbar -> draft remains intact without reconnect
    cx.update_window(win, |_, window, cx| {
        window.click("topbar-view-gui-btn", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert_eq!(
        handle.with_workspace(|ws| ws.active_view()),
        WorkspaceView::Gui
    );
    let kept_draft = handle.with_workspace(|ws| {
        ws.draft(&DraftKey::NewSession)
            .map(|d| d.text.clone())
            .unwrap_or_default()
    });
    assert_eq!(kept_draft, "帮我排查 C 盘空间 @data/logs/test.log");

    // 4. Patch TUI settings independently (verifies `tui-settings` route without touching `desktop.json`)
    let patched = handle
        .patch_tui_settings(cst_client::TuiSettingsPatchDto {
            theme: Some(cst_client::ThemeModeDto::Light),
            font_size: Some(16),
        })
        .await
        .unwrap();
    assert_eq!(patched.value.theme, cst_client::ThemeModeDto::Light);
    assert_eq!(patched.value.font_size, 16);
    assert_eq!(backend.state.lock().unwrap().tui_patches.len(), 1);
    assert!(
        backend
            .state
            .lock()
            .unwrap()
            .desktop_patches
            .iter()
            .all(|p| p.get("fontSize").is_none())
    );

    // The same shell consumes the loopback server's real SSE framing.
    let _ = handle.activate_session(Some("s1".into())).await.unwrap();
    cx.update_window(win, |_, window, cx| {
        window.render_frame(cx);
        window.click("topbar-view-tui-btn", cx);
        let view = shell.read(cx).tui_view().clone();
        view.update(cx, |_, cx| {
            cx.emit(cst_desktop::tui::TuiViewEvent::SessionActivated(Some(
                "s1".into(),
            )))
        });
        window.render_frame(cx);
        assert!(window.find("tui-editor-region").visible());
    })
    .unwrap();

    let mut grid_before_zoom = (0u16, 0u16);
    cx.update_window(win, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell.read(cx).tui_view().read(cx);
        grid_before_zoom = tv.grid_dimensions();
    })
    .unwrap();

    let marker = "实时增量测试";
    let backend_wait = backend.rt.handle().clone();
    let stream = backend.session_events.clone();
    let events = backend.app_events.clone();
    let backend_state = backend.state.clone();
    let handle_wait = handle.clone();
    backend_wait.spawn(async move {
        tokio::time::timeout(std::time::Duration::from_secs(3), async move {
            while stream.receiver_count() == 0 || events.receiver_count() == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            backend_state.lock().unwrap().tui_font_size = 19;
            events.send("id: global:g0:2\nevent: state\ndata: {\"type\":\"settings_changed\",\"scope\":\"tui\"}\n\n".to_owned()).unwrap();
            let delta = json!({"sessionId":"s1","event":{"type":"message_update","message":{
                "id":"live", "role":"assistant", "content":[{"type":"text","text":marker}]
            }}});
            stream.send(format!("id: global:g0:2,s1:ep1:2\nevent: session\ndata: {delta}\n\n")).unwrap();
            while handle_wait.snapshot().tui_settings.font_size != 19 ||
                handle_wait.snapshot().loaded_sessions.get("s1").is_none_or(|s| s.streaming_assistant.is_none()) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        }).await.expect("SSE frames did not reach the client");
    }).await.unwrap();

    cx.executor().run_until_parked();
    cx.update_window(win, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell.read(cx).tui_view().read(cx);
        let rendered = tv.rendered_plain_lines().join("\n");
        assert!(rendered.contains(marker));
        assert!(
            !rendered.contains("19px"),
            "status bar must not render font size label"
        );
        assert!(
            tv.grid_dimensions().0 < grid_before_zoom.0,
            "19px font size must shrink rendered column count from {:?} -> {:?}",
            grid_before_zoom,
            tv.grid_dimensions()
        );
    })
    .unwrap();
    cx.simulate_keystrokes(win, "alt-m escape");
    assert!(handle.snapshot().loaded_sessions.get("s1").unwrap().running);
    assert_eq!(backend.state.lock().unwrap().abort_posts, 0);

    cx.update_window(win, |_, window, cx| {
        let view = shell.read(cx).tui_view().clone();
        view.update(cx, |view, cx| {
            gpui::EntityInputHandler::replace_text_in_range(view, None, "/ne", window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.simulate_keystrokes(win, "tab");
    assert_eq!(
        handle.with_workspace(|ws| ws
            .draft(&DraftKey::Session("s1".into()))
            .unwrap()
            .text
            .clone()),
        "/new "
    );

    // Regression: mouse wheel `ScrollDelta::Lines` and touchpad `ScrollDelta::Pixels` in TUI
    // must never invoke `window.request_animation_frame()` during event dispatch (GPUI panic guard).
    cx.update_window(win, |_, window, cx| {
        window.dispatch_event(
            gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                position: gpui::point(px(300.0), px(300.0)),
                delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 3.0)),
                ..Default::default()
            }),
            cx,
        );
        window.dispatch_event(
            gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                position: gpui::point(px(300.0), px(300.0)),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-18.0))),
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
    })
    .unwrap();

    handle.stop();
    let _ = fs::remove_dir_all(&kit_root);
}

#[gpui_kit::test]
async fn tui_selection_copy_and_terminal_shortcuts_work_end_to_end(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.executor().allow_parking();
    let kit_root = make_temp_kit();
    let backend = MockTuiBackend::start();
    let self_id = ProcessIdentity::current().unwrap();
    let endpoint = VerifiedServerEndpoint {
        kit_root: kit_root.clone(),
        pid: self_id.pid,
        process_created: self_id.created,
        port: backend.port,
        version: "0.7.0".into(),
        http: AppHttpClient::new(backend.port, &backend.token).unwrap(),
        spawned_by_client: false,
    };
    let handle = CstClient::from_verified_endpoint(backend.rt.handle(), endpoint, None).unwrap();

    let (win, shell) = cx.update(|cx| {
        gpui_kit::init(cx);
        register_shell_keys(cx);
        open_desktop_shell_window_with_handle(handle.clone(), None, cx).unwrap()
    });

    cx.simulate_window_resize(win, Size::new(px(1280.0), px(800.0)));
    let _ = handle.activate_session(Some("s1".into())).await.unwrap();

    let markdown = "联网搜索当前不可用\n\n## 实测结果\n\n| 调用 | 结果 |\n|---|---|\n| web_search | 失败 |\n\n```powershell\nResolve-DnsName example.com\n```";
    let stream = backend.session_events.clone();
    let handle_wait = handle.clone();
    backend
        .rt
        .handle()
        .spawn(async move {
            tokio::time::timeout(std::time::Duration::from_secs(3), async move {
                while stream.receiver_count() == 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
                let delta = json!({"sessionId":"s1","event":{"type":"message_update","message":{
                    "id":"m-copy", "role":"assistant", "content":[{"type":"text","text":markdown}]
                }}});
                stream
                    .send(format!(
                        "id: global:g0:2,s1:ep1:2\nevent: session\ndata: {delta}\n\n"
                    ))
                    .unwrap();
                while handle_wait
                    .snapshot()
                    .loaded_sessions
                    .get("s1")
                    .is_none_or(|s| s.streaming_assistant.is_none())
                {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
        })
        .await
        .unwrap();

    cx.executor().run_until_parked();
    cx.update_window(win, |_, window, cx| {
        window.render_frame(cx);
        window.click("topbar-view-tui-btn", cx);
        let view = shell.read(cx).tui_view().clone();
        view.update(cx, |_, cx| {
            cx.emit(cst_desktop::tui::TuiViewEvent::SessionActivated(Some(
                "s1".into(),
            )))
        });
        window.render_frame(cx);
    })
    .unwrap();

    let vp_bounds = cx
        .update_window(win, |_, window, _cx| window.find("tui-viewport").bounds())
        .unwrap();
    let (_, grid_rows) = cx
        .update_window(win, |_, _, cx| {
            shell.read(cx).tui_view().read(cx).grid_dimensions()
        })
        .unwrap();
    let row_h = (f32::from(vp_bounds.size.height) - 32.0) / f32::from(grid_rows);

    let drag_y = |cx: &mut gpui_kit::TestAppContext,
                  y_px: f32,
                  keystroke: &str|
     -> Option<String> {
        let x0 = f32::from(vp_bounds.origin.x) + 20.0;
        let x1 = f32::from(vp_bounds.origin.x) + 600.0;
        cx.update(|cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("SENTINEL".into())));
        cx.update_window(win, |_, window, cx| {
            window.dispatch_event(
                gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                    button: gpui::MouseButton::Left,
                    position: gpui::point(px(x0), px(y_px)),
                    modifiers: gpui::Modifiers::none(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                    position: gpui::point(px(x1), px(y_px)),
                    pressed_button: Some(gpui::MouseButton::Left),
                    modifiers: gpui::Modifiers::none(),
                }),
                cx,
            );
            window.dispatch_event(
                gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                    button: gpui::MouseButton::Left,
                    position: gpui::point(px(x1), px(y_px)),
                    modifiers: gpui::Modifiers::none(),
                    click_count: 1,
                }),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
        cx.simulate_keystrokes(win, keystroke);
        cx.update_window(win, |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.read_from_clipboard().and_then(|c| c.text())
    };

    // Sweep visible conversation bands and verify paragraph, heading, Markdown table row,
    // and code block are ALL copyable via real GPUI mouse drag + `ctrl-c` / `ctrl-shift-c`.
    let mut copied_samples = Vec::new();
    for step in 12..=34 {
        let y = f32::from(vp_bounds.origin.y) + 16.0 + (step as f32 + 0.5) * (row_h * 0.8);
        let ks = if step % 2 == 0 {
            "ctrl-c"
        } else {
            "ctrl-shift-c"
        };
        if let Some(text) = drag_y(cx, y, ks)
            && text != "SENTINEL"
        {
            copied_samples.push(text);
        }
    }
    assert!(
        copied_samples
            .iter()
            .any(|s| s.contains("联网搜索当前不可用")),
        "paragraph copy must succeed: {copied_samples:?}"
    );
    assert!(
        copied_samples
            .iter()
            .any(|s| s.contains("web_search") && s.contains("失败")),
        "Markdown table row copy must succeed: {copied_samples:?}"
    );
    assert!(
        copied_samples
            .iter()
            .any(|s| s.contains("Resolve-DnsName example.com")),
        "code block copy must succeed: {copied_samples:?}"
    );

    // 2. Verify terminal editing shortcuts through real GPUI keystroke dispatch
    let draft_text = || {
        handle.with_workspace(|ws| {
            ws.draft(&DraftKey::Session("s1".into()))
                .map(|d| d.text.clone())
                .unwrap_or_default()
        })
    };
    cx.update_window(win, |_, window, cx| {
        let view = shell.read(cx).tui_view().clone();
        view.update(cx, |view, cx| {
            gpui::EntityInputHandler::replace_text_in_range(
                view,
                None,
                "alpha beta gamma delta",
                window,
                cx,
            );
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.simulate_keystrokes(win, "ctrl-backspace");
    assert_eq!(draft_text(), "alpha beta gamma ");
    cx.simulate_keystrokes(win, "ctrl-w");
    assert_eq!(draft_text(), "alpha beta ");
    cx.simulate_keystrokes(win, "alt-backspace");
    assert_eq!(draft_text(), "alpha ");
    cx.simulate_keystrokes(win, "ctrl-u");
    assert_eq!(draft_text(), "");

    cx.update_window(win, |_, window, cx| {
        let view = shell.read(cx).tui_view().clone();
        view.update(cx, |view, cx| {
            gpui::EntityInputHandler::replace_text_in_range(
                view,
                None,
                "one two three",
                window,
                cx,
            );
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.simulate_keystrokes(win, "ctrl-home");
    cx.simulate_keystrokes(win, "ctrl-delete");
    assert_eq!(draft_text(), " two three");
    cx.simulate_keystrokes(win, "alt-d");
    assert_eq!(draft_text(), " three");
    cx.simulate_keystrokes(win, "ctrl-k");
    assert_eq!(draft_text(), "");

    // `Ctrl+A` + `Ctrl+C` copies editor input even inside `Root` (`on_action(Copy)` owns Ctrl+C)
    cx.update_window(win, |_, window, cx| {
        let view = shell.read(cx).tui_view().clone();
        view.update(cx, |view, cx| {
            gpui::EntityInputHandler::replace_text_in_range(
                view,
                None,
                "keep this line",
                window,
                cx,
            );
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("SENTINEL".into())));
    cx.simulate_keystrokes(win, "ctrl-a");
    cx.simulate_keystrokes(win, "ctrl-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("keep this line")
    );
    cx.simulate_keystrokes(win, "ctrl-a");
    cx.simulate_keystrokes(win, "ctrl-x");
    assert_eq!(draft_text(), "");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("keep this line")
    );

    handle.stop();
    let _ = fs::remove_dir_all(&kit_root);
}
