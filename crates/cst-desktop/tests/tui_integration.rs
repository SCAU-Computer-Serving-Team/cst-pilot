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
}

struct MockTuiBackend {
    rt: tokio::runtime::Runtime,
    port: u16,
    token: String,
    state: Arc<Mutex<MockTuiBackendState>>,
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
        }));
        let state_bg = Arc::clone(&state);
        let port = rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let st = Arc::clone(&state_bg);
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

                        let (status, body) = match (method, path) {
                            ("GET", "/api/app/events") => {
                                let _ = stream
                                    .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                    .await;
                                return;
                            }
                            ("GET", "/api/state") => (
                                "200 OK",
                                json!({
                                    "version": "0.7.0",
                                    "channelMode": "app_active",
                                    "commands": [],
                                    "sessions": []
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

    let _ = fs::remove_dir_all(&kit_root);
}
