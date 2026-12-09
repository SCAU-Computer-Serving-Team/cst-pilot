use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cst_client::{AppHttpClient, CstClient, VerifiedServerEndpoint};
use cst_desktop::open_desktop_shell_window_with_handle;
use cst_desktop::shell::register_shell_keys;
use cst_desktop::tools::bitlocker_card::{MAX_RECOVERY_PASSWORD_BYTES, SecretInput};
use cst_desktop::tools::normal_card::localized_normal_tool_title;
use cst_os::ProcessIdentity;
use gpui::{AppContext as _, ClipboardItem, EntityInputHandler, Role};
use gpui_kit::test::{TestAppContextExt, TestWindowExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct KitTempFixture {
    root: PathBuf,
}

impl KitTempFixture {
    fn create() -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir();
        let root = base.join(format!("desktop-tools-test-{}-{id}", std::process::id()));
        fs::create_dir_all(root.join("agent").join("home")).unwrap();
        Self { root }
    }
}

impl Drop for KitTempFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[gpui_kit::test]
async fn secret_input_55_byte_zeroize_accessibility_copy_block_and_paste_validation(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);

    let win = cx.add_window(|_, cx| SecretInput::new(cx));
    let secret = win.root(cx).unwrap();

    // The standalone field keeps its default ID and never exposes its value.
    cx.update(|cx| {
        let s = secret.read(cx);
        assert_eq!(s.accessibility().role(), Some(Role::PasswordInput));
        assert_eq!(
            s.accessibility().accessibility_id().map(|id| id.as_ref()),
            Some("bitlocker-secret-input"),
        );
        assert!(
            !s.accessibility().value_exposed(),
            "SecretInput must strictly suppress accessibility value exposure"
        );
    });

    // 2. Auto-hyphenation across 48 digits -> 55 bytes & byte-by-byte zeroize on Backspace
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("bitlocker-secret-input-box", cx);

        // Type 7 digits `"1234567"` -> auto-inserts hyphen at index 6 (`"123456-7"`, len = 8)
        for b in b"1234567" {
            secret.update(cx, |s, cx| {
                assert!(s.push_ascii_byte(*b, cx));
            });
        }
        let (snap_after_7, len_after_7) = secret.read(cx).snapshot_zeroizing_payload();
        assert_eq!(len_after_7, 8);
        assert_eq!(&snap_after_7[..8], b"123456-7");
        assert!(secret.read(cx).is_tail_zeroed());

        // Backspace deletes `'7'` AND trailing auto-hyphen `'-'`, zeroizing BOTH slots (`[6] == 0, [7] == 0`)!
        window.press("backspace", cx);
        let (snap_after_bs, len_after_bs) = secret.read(cx).snapshot_zeroizing_payload();
        assert_eq!(len_after_bs, 6);
        assert_eq!(&snap_after_bs[..6], b"123456");
        assert!(
            secret.read(cx).is_tail_zeroed(),
            "deleted hyphen & digit bytes in internal buffer must be zeroed immediately"
        );

        // 3. Copy & Cut (`Ctrl+C` / `Ctrl+X`) must NEVER export secret bytes to clipboard!
        cx.write_to_clipboard(ClipboardItem::new_string("SAFE_CLIPBOARD_MARKER".into()));
        window.press("ctrl-c", cx);
        window.press("ctrl-x", cx);
        let clip_after = cx
            .read_from_clipboard()
            .and_then(|c| c.text())
            .unwrap_or_default();
        assert_eq!(clip_after, "SAFE_CLIPBOARD_MARKER");
        assert_eq!(secret.read(cx).len(), 6);

        // 4. Invalid paste rejected with inline red error without overwriting existing buffer
        cx.write_to_clipboard(ClipboardItem::new_string("123456-BAD-CHARS".into()));
        window.press("ctrl-v", cx);
        assert!(window.find("bitlocker-secret-input-error").visible());
        assert_eq!(secret.read(cx).len(), 6);

        // 5. Valid 48-digit paste accepted and expanded to exact 55-byte capacity
        let valid_48 = "111111222222333333444444555555666666777777888888";
        cx.write_to_clipboard(ClipboardItem::new_string(valid_48.into()));
        window.press("ctrl-v", cx);
        assert!(window.try_find("bitlocker-secret-input-error").is_none());
        assert_eq!(secret.read(cx).len(), MAX_RECOVERY_PASSWORD_BYTES);
        let (snap_full, len_full) = secret.read(cx).snapshot_zeroizing_payload();
        assert_eq!(len_full, MAX_RECOVERY_PASSWORD_BYTES);
        assert_eq!(
            &snap_full[..],
            b"111111-222222-333333-444444-555555-666666-777777-888888"
        );

        // 56th digit rejected at capacity
        let accepted_extra = secret.update(cx, |s, cx| s.push_ascii_byte(b'9', cx));
        assert!(!accepted_extra);

        // 6. Clear zeroes all 55 bytes
        secret.update(cx, |s, cx| s.clear(cx));
        assert!(secret.read(cx).is_empty());
        assert!(secret.read(cx).is_tail_zeroed());
    })
    .unwrap();

    // Also verify all 13 normal tool localized titles are non-fallback
    for name in [
        "disk",
        "driver",
        "eventlog",
        "ls",
        "startup",
        "sys",
        "bitlocker",
        "read",
        "fffind",
        "ffgrep",
        "web_fetch",
        "source_check",
        "fetch_content",
        "get_search_content",
    ] {
        assert_ne!(localized_normal_tool_title(name), "诊断工具调用");
    }
}

struct ToolStateFixture {
    live: bool,
    result: Option<cst_client::tool_presenter::ToolCardView>,
    expanded: bool,
}

impl gpui::Render for ToolStateFixture {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{InteractiveElement as _, ParentElement as _, Styled as _};
        use gpui_kit::TestSupportExt as _;
        let palette = cst_desktop::theme::DesktopThemeGlobal::current(cx).palette;
        let entity = cx.entity();
        gpui::div()
            .flex()
            .flex_col()
            .child(
                cst_desktop::tools::normal_card::render_normal_tool_card_with_args(
                    "changing",
                    "read",
                    Some(&json!({"path": "test.txt"})),
                    None,
                    self.result.is_some(),
                    false,
                    self.live,
                    false,
                    None,
                    self.result.as_ref(),
                    self.expanded,
                    false,
                    "monospace".into(),
                    &palette,
                    &|_| false,
                    std::rc::Rc::new(move |_, _, cx| {
                        entity.update(cx, |this, cx| {
                            this.expanded = !this.expanded;
                            cx.notify();
                        })
                    }),
                    std::rc::Rc::new(|_, _, _| {}),
                    std::rc::Rc::new(|_, _, _| {}),
                    |_, _, _, _| {},
                    window,
                    cx,
                ),
            )
            .child(
                gpui::div()
                    .id("after-changing-tool")
                    .h(gpui::px(8.0))
                    .test_support(),
            )
    }
}

#[gpui_kit::test]
async fn normal_tool_remeasures_when_result_arrives_and_omits_missing_result(
    cx: &mut gpui_kit::TestAppContext,
) {
    use cst_client::tool_presenter::{ToolCallInput, ToolResultInput, map_tool};
    cx.update(gpui_kit::init);
    let win = cx.add_window(|_, _| ToolStateFixture {
        live: true,
        result: None,
        expanded: false,
    });
    let state = win.root(cx).unwrap();

    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("normal-tool-hdr-changing", cx);
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_millis(260));
    let mut initial_y = gpui::px(0.0);
    cx.update_window(win.into(), |_, window, cx| {
        window.refresh();
        window.render_frame(cx);
        assert!(window.find("normal-tool-capsule-changing").visible());
        assert!(window.try_find("normal-tool-raw-toggle-changing").is_none());
        initial_y = window.find("after-changing-tool").bounds().origin.y;
    })
    .unwrap();

    let call = ToolCallInput {
        id: "changing".into(),
        name: "read".into(),
        arguments: Default::default(),
        execution: None,
    };
    let result = ToolResultInput::from_message_json(&json!({
        "content": [{"type": "text", "text": "line one\nline two\nline three"}]
    }));
    cx.update_window(win.into(), |_, window, cx| {
        state.update(cx, |this, cx| {
            this.result = Some(map_tool(&call, &result));
            this.live = false;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("norm-text-copy-changing-0").visible());
        assert!(window.find("normal-tool-raw-toggle-changing").visible());
        assert!(window.find("after-changing-tool").bounds().origin.y > initial_y);
    })
    .unwrap();

    cx.update_window(win.into(), |_, window, cx| {
        state.update(cx, |this, cx| {
            this.result = None;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("normal-tool-capsule-changing").visible());
        assert!(window.try_find("norm-text-copy-changing-0").is_none());
        assert!(window.try_find("normal-tool-raw-toggle-changing").is_none());
        assert_eq!(
            window.find("after-changing-tool").bounds().origin.y,
            initial_y
        );
    })
    .unwrap();
}

#[derive(Default)]
struct ToolsMockState {
    bitlocker_submissions: usize,
    bitlocker_unlocked: bool,
    runbook_opens: Vec<Value>,
}

struct ToolsMockBackend {
    rt: Option<tokio::runtime::Runtime>,
    port: u16,
    token: String,
    state: Arc<Mutex<ToolsMockState>>,
    stop: Arc<AtomicBool>,
}

async fn read_full_http(stream: &mut tokio::net::TcpStream) -> Option<(String, String, String)> {
    let mut data = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        data.extend_from_slice(&chunk[..n]);
        if let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&data[..header_end]).into_owned();
    let content_len = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while data.len() < header_end + content_len {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..n]);
    }
    let first = head.lines().next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_owned();
    let path = parts.next().unwrap_or("/").to_owned();
    let body = String::from_utf8_lossy(&data[header_end..data.len().min(header_end + content_len)])
        .into_owned();
    Some((method, path, body))
}

impl ToolsMockBackend {
    fn rt(&self) -> &tokio::runtime::Runtime {
        self.rt.as_ref().unwrap()
    }

    fn start() -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let state = Arc::new(Mutex::new(ToolsMockState::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let token = "tools-test-token".to_owned();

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
                        let Some((m_own, p_own, b_own)) = read_full_http(&mut stream).await else {
                            return;
                        };
                        let method = m_own.as_str();
                        let path = p_own.as_str();
                        let body_str = b_own.as_str();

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

                        let expires_at = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap()
                            .as_millis() as u64
                            + 180_000;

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
                                        "multiplexStream": true,
                                        "sessions": [
                                            { "id": "sess-tools", "title": "BitLocker 与工具专项测试", "running": true }
                                        ]
                                    }),
                                ),
                                ("GET", "/api/sessions") => (
                                    "HTTP/1.1 200 OK",
                                    json!({
                                        "sessions": [
                                            { "id": "sess-tools", "title": "BitLocker 与工具专项测试", "running": true }
                                        ]
                                    }),
                                ),
                                ("PUT", p) if p.starts_with("/api/events/stream/") => (
                                    "HTTP/1.1 200 OK",
                                    json!({ "subscribed": ["sess-tools"] }),
                                ),
                                ("GET", "/api/sessions/sess-tools") => {
                                    let bl_requests = if guard.bitlocker_unlocked {
                                        Vec::new()
                                    } else {
                                        vec![json!({
                                            "requestId": "req-bl-1",
                                            "toolCallId": "tc-bl-unlock",
                                            "kind": "password",
                                            "targets": [{"drive": "D:"}],
                                            "expiresAt": expires_at
                                        })]
                                    };
                                    (
                                        "HTTP/1.1 200 OK",
                                        json!({
                                            "id": "sess-tools",
                                            "running": true,
                                            "bitlocker": {
                                                "revision": if guard.bitlocker_unlocked { 2 } else { 1 },
                                                "requests": bl_requests
                                            },
                                            "messages": [
                                                { "id": "u-tools", "role": "user", "timestamp": 1000, "content": "全套巡检并解锁 D 盘" },
                                                {
                                                    "id": "a-tools",
                                                    "role": "assistant",
                                                    "timestamp": 1200,
                                                    "durationMs": 3200,
                                                    "content": [
                                                        { "type": "toolCall", "id": "tc-disk", "name": "disk", "arguments": { "scope": "volumes" } },
                                                        { "type": "toolCall", "id": "tc-disk-running", "name": "disk", "arguments": { "scope": "usage", "path": "C:\\Users\\Test", "top": 10 } },
                                                        { "type": "toolCall", "id": "tc-sys", "name": "sys", "arguments": { "scope": "overview" } },
                                                        { "type": "toolCall", "id": "tc-ws", "name": "web_search", "arguments": { "queries": ["0x116 nvlddmkm", "BitLocker error"] } },
                                                        { "type": "toolCall", "id": "tc-rb", "name": "runbook_deliver", "arguments": { "name": "fix-d-drive.txt" } },
                                                        { "type": "toolCall", "id": "tc-bl-unlock", "name": "bitlocker", "arguments": { "scope": "unlock", "drive": "D:" } },
                                                        { "type": "toolCall", "id": "tc-bl-unknown", "name": "bitlocker", "arguments": { "scope": "decrypt", "drive": "E:" } }
                                                    ]
                                                },
                                                {
                                                    "role": "toolResult",
                                                    "toolCallId": "tc-disk",
                                                    "toolName": "disk",
                                                    "durationMs": 420,
                                                    "content": [{ "type": "text", "text": "{\"volumes\":[{\"drive\":\"C:\",\"freeBytes\":68719476736,\"totalBytes\":274877906944}]}" }],
                                                    "details": {
                                                        "volumes": {
                                                            "volumes": [
                                                                { "drive": "C:", "freeGB": 64.0, "totalGB": 256.0 }
                                                            ]
                                                        }
                                                    }
                                                },
                                                {
                                                    "role": "toolResult",
                                                    "toolCallId": "tc-sys",
                                                    "toolName": "sys",
                                                    "content": [{ "type": "text", "text": "已采集整机概览" }],
                                                    "details": {
                                                        "overview": {
                                                            "cpuTotalPct": 32.5,
                                                            "logicalCores": 16,
                                                            "mem": { "usedPct": 58.0, "usedMB": 19005, "totalMB": 32768 },
                                                            "machine": { "vendor": "Lenovo", "model": "ThinkPad T14", "cpu": "Core Ultra 7" },
                                                            "uptime": { "text": "2 小时", "bootTime": "2026-11-20 00:10" }
                                                        }
                                                    }
                                                },
                                                {
                                                    "role": "toolResult",
                                                    "toolCallId": "tc-ws",
                                                    "toolName": "web_search",
                                                    "content": [{ "type": "text", "text": "部分检索超时" }],
                                                    "details": {
                                                        "successfulQueries": 1,
                                                        "queryCount": 2,
                                                        "queries": [
                                                            { "query": "0x116 nvlddmkm" },
                                                            { "query": "BitLocker error", "error": "BitLocker error 查询超时" }
                                                        ]
                                                    }
                                                },
                                                {
                                                    "role": "toolResult",
                                                    "toolCallId": "tc-rb",
                                                    "toolName": "runbook_deliver",
                                                    "content": [{ "type": "text", "text": "已生成清单" }],
                                                    "details": {
                                                        "runbook": {
                                                            "levelLabel": "需确认操作",
                                                            "items": 1,
                                                            "file": "artifacts/2026-11-20/fix-d-drive.txt",
                                                            "name": "fix-d-drive.txt",
                                                            "commands": [
                                                                { "shell": "powershell", "admin": true, "summary": "查看卷保护状态", "command": "Get-BitLockerVolume -MountPoint D:" }
                                                            ]
                                                        }
                                                    }
                                                },
                                                {
                                                    "role": "toolResult",
                                                    "toolCallId": "tc-bl-unknown",
                                                    "toolName": "bitlocker",
                                                    "content": [{ "type": "text", "text": "执行中断，结果未确认" }],
                                                    "details": {
                                                        "bitlocker": {
                                                            "scope": "decrypt",
                                                            "operation": {
                                                                "status": "unknown",
                                                                "reason": "manage-bde 子进程异常中断，需复查 E: 当前状态"
                                                            },
                                                            "volumes": []
                                                        }
                                                    }
                                                }
                                            ],
                                            "entries": []
                                        }),
                                    )
                                }
                                ("POST", "/api/sessions/sess-tools/bitlocker/req-bl-1") => {
                                    let parsed = serde_json::from_str::<Value>(body_str).unwrap_or_default();
                                    let pw = parsed
                                        .get("password")
                                        .and_then(Value::as_str)
                                        .unwrap_or("");
                                    assert!(cst_client::bitlocker::is_recovery_password(pw.as_bytes()));
                                    guard.bitlocker_submissions += 1;
                                    if guard.bitlocker_submissions == 1 {
                                        (
                                            "HTTP/1.1 400 Bad Request",
                                            json!({
                                                "error": {
                                                    "code": "invalid_bitlocker_input",
                                                    "message": "恢复密码必须为八组六位数字，用连字符分隔"
                                                }
                                            }),
                                        )
                                    } else {
                                        guard.bitlocker_unlocked = true;
                                        ("HTTP/1.1 200 OK", json!({ "answered": true }))
                                    }
                                }
                                ("POST", "/api/sessions/sess-tools/runbook/open") => {
                                    if let Ok(v) = serde_json::from_str::<Value>(body_str) {
                                        guard.runbook_opens.push(v);
                                    }
                                    ("HTTP/1.1 200 OK", json!({ "opened": true }))
                                }
                                ("GET", p) if p.starts_with("/api/models") => (
                                    "HTTP/1.1 200 OK",
                                    json!({ "models": [], "catalog": [], "unavailableEnabled": [] }),
                                ),
                                ("GET", "/api/auth") => ("HTTP/1.1 200 OK", json!({ "providers": [] })),
                                ("GET", p) if p.starts_with("/api/account") => (
                                    "HTTP/1.1 200 OK",
                                    json!({ "providerId": "cstoa", "signedIn": false, "profile": { "supported": true } }),
                                ),
                                ("GET", "/api/app/settings") => (
                                    "HTTP/1.1 200 OK",
                                    json!({ "theme": "light", "defaultView": "gui", "sidebarCollapsed": false, "windowMaximized": false }),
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

impl Drop for ToolsMockBackend {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

#[gpui_kit::test]
async fn headless_tools_17_cards_bitlocker_400_retry_ime_restore_unknown_review_and_runbook_open(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.executor().allow_parking();
    let fixture = KitTempFixture::create();
    let backend = ToolsMockBackend::start();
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

    let (win_handle, shell) = cx.update(|cx| {
        gpui_kit::init(cx);
        register_shell_keys(cx);
        open_desktop_shell_window_with_handle(handle.clone(), None, cx).unwrap()
    });

    // 1. Open `sess-tools` from sidebar -> verify all 4 standalone special cards + collapsible normal tools!
    cx.wait_for(win_handle, Duration::from_secs(2), |window, _| {
        window.try_find("sidebar-session-row-sess-tools").is_some()
    })
    .await;

    cx.update_window(win_handle, |_, window, cx| {
        window.click("sidebar-session-row-sess-tools", cx);
    })
    .unwrap();

    cx.wait_for(win_handle, Duration::from_secs(3), |window, _| {
        window.try_find("special-sys-overview-tc-sys").is_some()
            && window.try_find("special-web-search-tc-ws").is_some()
            && window.try_find("special-runbook-card-tc-rb").is_some()
            && window
                .try_find("special-bitlocker-card-tc-bl-unlock")
                .is_some()
            && window
                .try_find("special-bitlocker-card-tc-bl-unknown")
                .is_some()
    })
    .await;

    // 2. Verify Unknown-Status BitLocker Review Card (`operation.status == "unknown"`, empty `volumes`)
    //    NEVER infers success and displays warning + `"结果未确认"` + first error!
    cx.update_window(win_handle, |_, window, cx| {
        assert!(
            window
                .find("bitlocker-status-label-tc-bl-unknown")
                .visible()
        );
        assert!(window.find("bitlocker-first-error-tc-bl-unknown").visible());

        // Scroll up to top of turn to inspect earlier collapsible normal tool & Runbook cards
        let ml = shell.read(cx).workbench().read(cx).message_list().clone();
        ml.update(cx, |m, cx| m.scroll_to_top(cx));
        window.render_frame(cx);

        // Live turn process segment (`running: true`) starts expanded by default, while its
        // consecutive ordinary tool group (`tc-disk` + `tc-disk-running`) starts collapsed.
        assert!(window.find("tool-group-hdr-tc-disk").visible());
        assert!(window.try_find("normal-tool-hdr-tc-disk").is_none());
        window.click("process-hdr-u-tools:process-start", cx);
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_millis(260));
    cx.update_window(win_handle, |_, window, cx| {
        window.refresh();
        window.render_frame(cx);
        assert!(window.try_find("tool-group-hdr-tc-disk").is_none());
        window.click("process-hdr-u-tools:process-start", cx);
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_millis(260));
    cx.update_window(win_handle, |_, window, cx| {
        window.refresh();
        window.render_frame(cx);
        assert!(window.find("tool-group-hdr-tc-disk").visible());
        window.click("tool-group-hdr-tc-disk", cx);
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_millis(260));
    cx.update_window(win_handle, |_, window, cx| {
        window.refresh();
        window.render_frame(cx);
        assert!(window.find("normal-tool-hdr-tc-disk").visible());
        assert!(window.find("normal-tool-hdr-tc-disk-running").visible());
        window.click("normal-tool-hdr-tc-disk", cx);
        window.click("normal-tool-hdr-tc-disk-running", cx);
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_millis(260));
    cx.update_window(win_handle, |_, window, cx| {
        window.refresh();
        window.render_frame(cx);
        assert!(window.find("normal-tool-raw-toggle-tc-disk").visible());
        assert!(
            window.find("normal-tool-capsule-tc-disk-running").visible(),
            "running normal tool card still expands its call parameter capsule"
        );
        assert!(
            window
                .try_find("norm-text-copy-tc-disk-running-0")
                .is_none(),
            "running normal tool card must not render empty-result text box"
        );
        assert!(
            window
                .try_find("normal-tool-raw-toggle-tc-disk-running")
                .is_none(),
            "running normal tool card must not render raw output toggle"
        );

        // Scroll back to bottom so Runbook & BitLocker cards are inside viewport
        let ml = shell.read(cx).workbench().read(cx).message_list().clone();
        ml.update(cx, |m, cx| m.scroll_to_bottom_and_follow(cx));
        window.render_frame(cx);

        // Click Runbook filename button -> calls `POST /api/sessions/sess-tools/runbook/open`
        window.click("runbook-open-file-btn-tc-rb", cx);
    })
    .unwrap();

    let st_rb = Arc::clone(&backend.state);
    cx.wait_for(win_handle, Duration::from_secs(2), move |_, _| {
        !st_rb.lock().unwrap().runbook_opens.is_empty()
    })
    .await;
    assert_eq!(
        backend.state.lock().unwrap().runbook_opens[0],
        json!({ "entryId": "a-tools", "toolCallId": "tc-rb" })
    );

    // 3. Focus BitLocker `SecretInput` -> verify IME unbind (`accepts_text_input == false`),
    //    A rejected submit retains the request and shows the server error inline.
    cx.update_window(win_handle, |_, window, cx| {
        window.click("bitlocker-secret-input-box", cx);
        let ml = shell.read(cx).workbench().read(cx).message_list().clone();
        let si = ml
            .read(cx)
            .secret_input_for_call("tc-bl-unlock")
            .unwrap()
            .clone();
        let accepts_ime = si.update(cx, |s, cx| {
            EntityInputHandler::accepts_text_input(s, window, cx)
        });
        assert!(
            !accepts_ime,
            "SecretInput must unbind IME (`accepts_text_input == false`) while focused"
        );

        si.update(cx, |s, cx| {
            assert!(!s.try_paste_str("123456-123456", cx));
            assert!(s.try_paste_str("111111222222333333444444555555666666777777888888", cx));
        });
        window.render_frame(cx);
        window.click("bitlocker-unlock-submit-btn-tc-bl-unlock", cx);
    })
    .unwrap();

    cx.wait_for(win_handle, Duration::from_secs(2), |window, _| {
        window.try_find("bitlocker-secret-input-error").is_some()
    })
    .await;

    // Verify `SessionOutbox` stays completely empty (BitLocker bypasses outbox!)
    assert_eq!(handle.with_outbox(|ob| ob.total_unresolved_count()), 0);

    // 4. Correct password (`48` digits -> `55` hyphenated bytes) -> resubmit -> `200 OK` + immediate zeroize!
    cx.update_window(win_handle, |_, window, cx| {
        let ml = shell.read(cx).workbench().read(cx).message_list().clone();
        let si = ml
            .read(cx)
            .secret_input_for_call("tc-bl-unlock")
            .unwrap()
            .clone();
        si.update(cx, |s, cx| {
            assert!(s.try_paste_str("123456123456123456123456123456123456123456123456", cx));
        });
        window.render_frame(cx);
        window.click("bitlocker-unlock-submit-btn-tc-bl-unlock", cx);
    })
    .unwrap();

    let st_bl = Arc::clone(&backend.state);
    cx.wait_for(win_handle, Duration::from_secs(2), move |_, _| {
        st_bl.lock().unwrap().bitlocker_unlocked
    })
    .await;

    // Verify `SecretInput` memory was wiped to `[0u8; 55]` immediately upon `200 OK`!
    cx.update(|cx| {
        let ml = shell.read(cx).workbench().read(cx).message_list().clone();
        if let Some(si) = ml.read(cx).secret_input_for_call("tc-bl-unlock") {
            assert!(si.read(cx).is_empty());
            assert!(si.read(cx).is_tail_zeroed());
        }
    });

    // 5. Return focus to `session_composer`'s `TextareaState` -> verify Chinese IME preedit & commit restore cleanly!
    cx.update_window(win_handle, |_, window, cx| {
        let sess_comp = shell
            .read(cx)
            .workbench()
            .read(cx)
            .session_composer()
            .clone();
        let textarea = sess_comp.read(cx).textarea_state().clone();
        let accepts_ime = textarea.update(cx, |st, cx| {
            let fh = st.presentation().focus_handle().clone();
            fh.focus(window, cx);
            let accepts = EntityInputHandler::accepts_text_input(st, window, cx);
            EntityInputHandler::replace_and_mark_text_in_range(
                st, None, "zhongwen", None, window, cx,
            );
            accepts
        });
        assert!(
            accepts_ime,
            "Composer Textarea must restore `accepts_text_input == true` after leaving SecretInput"
        );
        let composing = sess_comp.update(cx, |comp, cx| comp.is_ime_composing(window, cx));
        assert!(composing);

        textarea.update(cx, |st, cx| {
            EntityInputHandler::replace_text_in_range(st, None, "中文输入恢复正常", window, cx);
        });
    })
    .unwrap();

    cx.update_window(win_handle, |_, window, cx| {
        window.render_frame(cx);
        let sess_comp = shell
            .read(cx)
            .workbench()
            .read(cx)
            .session_composer()
            .clone();
        assert_eq!(
            sess_comp
                .read(cx)
                .textarea_state()
                .read(cx)
                .value()
                .as_ref(),
            "中文输入恢复正常"
        );
    })
    .unwrap();
}

struct RunbookCopyFixture {
    copied: Vec<String>,
}

impl gpui::Render for RunbookCopyFixture {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use cst_client::tool_presenter::{CommandItem, RunbookStepPolicyView, SpecialStatus};
        use cst_desktop::tools::runbook_card::{
            RunbookCardCallbacks, RunbookCardProps, RunbookStepUi, render_runbook_card,
        };
        let palette = cst_desktop::theme::DesktopThemeGlobal::current(cx).palette;
        let commands = vec![
            CommandItem {
                summary: "清空 npm 缓存".into(),
                shell: "cmd".into(),
                admin: false,
                command: "npm cache clean --force".into(),
            },
            CommandItem {
                summary: "清理 pip 缓存".into(),
                shell: "powershell".into(),
                admin: false,
                command: "pip cache purge".into(),
            },
        ];
        let policies = [
            RunbookStepPolicyView {
                executable: false,
                requires_confirm: false,
                blocked_reason: None,
            },
            RunbookStepPolicyView {
                executable: true,
                requires_confirm: false,
                blocked_reason: None,
            },
        ];
        let step_states = [
            RunbookStepUi {
                policy: Some(&policies[0]),
                ..Default::default()
            },
            RunbookStepUi {
                policy: Some(&policies[1]),
                ..Default::default()
            },
        ];
        let copied_list = self.copied.clone();
        render_runbook_card(
            RunbookCardProps {
                call_id: "rb1",
                entry_id: "e1",
                status: SpecialStatus::Success,
                title: "C盘清理-开发缓存",
                summary: "已生成",
                raw: "",
                fields: &[],
                commands: &commands,
                step_states: &step_states,
                level: "low",
                machine_matched: true,
                exec_available: true,
                delivery: None,
                errors: &[],
                details_expanded: false,
                running_light_allowed: false,
                export_mode: false,
                kbd_focus_style: cst_client::KeyboardFocusStyleDto::Brackets,
                scroll_handle: None,
                deprecated: false,
                deprecated_reason: None,
            },
            "monospace".into(),
            &palette,
            &|id| copied_list.iter().any(|c| c == id),
            RunbookCardCallbacks {
                on_toggle_details: std::rc::Rc::new(|_, _| {}),
                on_open_runbook: std::rc::Rc::new(|_, _, _, _| {}),
                on_export_runbook: std::rc::Rc::new(|_, _, _, _| {}),
                on_run_step: std::rc::Rc::new(|_, _, _, _, _, _| {}),
                on_cancel_run: std::rc::Rc::new(|_, _, _| {}),
                on_toggle_confirm: std::rc::Rc::new(|_, _, _, _, _, _| {}),
                on_toggle_output: std::rc::Rc::new(|_, _, _, _, _| {}),
            },
            |this: &mut Self, cid, _, cx| {
                this.copied.push(cid.to_string());
                cx.notify();
            },
            window,
            cx,
        )
    }
}

#[gpui_kit::test]
async fn runbook_copy_buttons_write_clipboard_without_reentrant_panic(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    let win = cx.add_window(|_, _| RunbookCopyFixture { copied: Vec::new() });
    let root = win.root(cx).unwrap();

    // Click copy button on command 0 (cmd, copy-only under Option A)
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("runbook-cmd-copy-rb1-0", cx);
        window.render_frame(cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("npm cache clean --force")
        );
    })
    .unwrap();

    // Click copy button on command 1 (PowerShell)
    cx.update_window(win.into(), |_, window, cx| {
        window.click("runbook-cmd-copy-rb1-1", cx);
        window.render_frame(cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("pip cache purge")
        );
    })
    .unwrap();

    cx.update(|cx| {
        let copied = &root.read(cx).copied;
        assert!(copied.iter().any(|id| id == "runbook-cmd-copy-rb1-0"));
        assert!(copied.iter().any(|id| id == "runbook-cmd-copy-rb1-1"));
    });
}

struct RunbookInteractiveFixture {
    confirming_step: Option<usize>,
    play_focus: gpui::FocusHandle,
    blocked_play_focus: gpui::FocusHandle,
    ran_steps: Vec<(usize, bool)>,
    exported: bool,
}

impl gpui::Render for RunbookInteractiveFixture {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use cst_client::RunbookExecutionDto;
        use cst_client::tool_presenter::{CommandItem, RunbookStepPolicyView, SpecialStatus};
        use cst_desktop::tools::runbook_card::{
            RunbookCardCallbacks, RunbookCardProps, RunbookStepUi, render_runbook_card,
        };

        let palette = cst_desktop::theme::DesktopThemeGlobal::current(cx).palette;
        let commands = vec![
            CommandItem {
                summary: "清空回收站".into(),
                shell: "powershell".into(),
                admin: true,
                command: "Clear-RecycleBin -Force".into(),
            },
            CommandItem {
                summary: "高危拦截步骤".into(),
                shell: "powershell".into(),
                admin: true,
                command: "Remove-Item C:\\Windows\\WinSxS\\*".into(),
            },
            CommandItem {
                summary: "查看网络配置".into(),
                shell: "cmd".into(),
                admin: false,
                command: "ipconfig /all".into(),
            },
        ];
        let policies = [
            RunbookStepPolicyView {
                executable: true,
                requires_confirm: true,
                blocked_reason: None,
            },
            RunbookStepPolicyView {
                executable: false,
                requires_confirm: false,
                blocked_reason: Some("该命令命中高危系统破坏红线，已拦截。".into()),
            },
            RunbookStepPolicyView {
                executable: false,
                requires_confirm: false,
                blocked_reason: None,
            },
        ];
        let blocked_exec = RunbookExecutionDto {
            run_id: "rb-blocked-1".into(),
            runbook_id: "rb2".into(),
            version: 1,
            step_index: 1,
            entry_id: Some("e2".into()),
            tool_call_id: Some("rb2".into()),
            shell: "powershell".into(),
            command: commands[1].command.clone(),
            status: "blocked".into(),
            exit_code: None,
            duration_ms: 0,
            started_at: "2026-12-08T10:00:00Z".into(),
            finished_at: "2026-12-08T10:00:00Z".into(),
            output: String::new(),
            truncated: false,
            full_output_path: None,
            error_summary: Some("该命令命中高危系统破坏红线，已拦截。".into()),
            status_note: None,
        };
        let step_states = [
            RunbookStepUi {
                policy: Some(&policies[0]),
                execution: None,
                confirming: self.confirming_step == Some(0),
                pending: false,
                output_expanded: false,
                play_focus: Some(self.play_focus.clone()),
            },
            RunbookStepUi {
                policy: Some(&policies[1]),
                execution: Some(&blocked_exec),
                confirming: false,
                pending: false,
                output_expanded: true,
                play_focus: Some(self.blocked_play_focus.clone()),
            },
            RunbookStepUi {
                policy: Some(&policies[2]),
                execution: None,
                confirming: false,
                pending: false,
                output_expanded: false,
                play_focus: None,
            },
        ];
        let entity = cx.entity();
        let entity_run = entity.clone();
        let entity_exp = entity.clone();
        render_runbook_card(
            RunbookCardProps {
                call_id: "rb2",
                entry_id: "e2",
                status: SpecialStatus::Success,
                title: "系统维护方案",
                summary: "已生成",
                raw: "",
                fields: &[],
                commands: &commands,
                step_states: &step_states,
                level: "confirm",
                machine_matched: true,
                exec_available: true,
                delivery: None,
                errors: &[],
                details_expanded: false,
                running_light_allowed: false,
                export_mode: false,
                kbd_focus_style: cst_client::KeyboardFocusStyleDto::Brackets,
                scroll_handle: None,
                deprecated: false,
                deprecated_reason: None,
            },
            "monospace".into(),
            &palette,
            &|_| false,
            RunbookCardCallbacks {
                on_toggle_details: std::rc::Rc::new(|_, _| {}),
                on_open_runbook: std::rc::Rc::new(|_, _, _, _| {}),
                on_export_runbook: std::rc::Rc::new(move |_, _, _, cx| {
                    entity_exp.update(cx, |this, cx| {
                        this.exported = true;
                        cx.notify();
                    });
                }),
                on_run_step: std::rc::Rc::new(move |_, _, step_idx, confirmed, _, cx| {
                    entity_run.update(cx, |this, cx| {
                        this.ran_steps.push((step_idx, confirmed));
                        cx.notify();
                    });
                }),
                on_cancel_run: std::rc::Rc::new(|_, _, _| {}),
                on_toggle_confirm: std::rc::Rc::new(
                    move |_, step_idx, open, restore_focus, w, cx| {
                        entity.update(cx, |this, cx| {
                            this.confirming_step = if open { Some(step_idx) } else { None };
                            if !open && restore_focus {
                                this.play_focus.focus(w, cx);
                            }
                            cx.notify();
                        });
                    },
                ),
                on_toggle_output: std::rc::Rc::new(|_, _, _, _, _| {}),
            },
            |_, _, _, _| {},
            window,
            cx,
        )
    }
}

#[gpui_kit::test]
async fn runbook_interactive_confirm_esc_blocked_and_option_a(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let win = cx.add_window(|_, cx| RunbookInteractiveFixture {
        confirming_step: None,
        play_focus: cx.focus_handle().tab_stop(true),
        blocked_play_focus: cx.focus_handle().tab_stop(true),
        ran_steps: Vec::new(),
        exported: false,
    });
    let root = win.root(cx).unwrap();

    // 1. Option A: cmd step (index 2) has copy button and NO play button;
    //    blocked step (index 1) shows blocked reason and clicking disabled play does not run it.
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("runbook-cmd-copy-rb2-2").visible());
        assert!(window.try_find("runbook-cmd-play-rb2-2").is_none());
        assert!(window.find("runbook-step-output-toggle-rb2-1").visible());
        assert!(window.find("runbook-step-reason-box-rb2-1").visible());
        assert!(window.find("runbook-export-file-btn-rb2").visible());
        let play_focus = root.read(cx).play_focus.clone();
        let blocked_focus = root.read(cx).blocked_play_focus.clone();
        play_focus.focus(window, cx);
        let mut cycled_to_play = false;
        for _ in 0..12 {
            window.focus_next(cx);
            assert!(!blocked_focus.is_focused(window));
            if play_focus.is_focused(window) {
                cycled_to_play = true;
                break;
            }
        }
        assert!(cycled_to_play);

        // Clicking disabled play on blocked step 1 must NOT trigger execution
        window.click("runbook-cmd-play-rb2-1", cx);
        window.render_frame(cx);
        assert!(root.read(cx).ran_steps.is_empty());

        // Click play on confirm-required step 0 -> enters confirming state without running yet
        window.click("runbook-cmd-play-rb2-0", cx);
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_millis(260));

    // 2. Confirming state shows inline notice + [x] / [check]; pressing Escape cancels and restores focus to play
    cx.update_window(win.into(), |_, window, cx| {
        window.refresh();
        window.render_frame(cx);
        assert!(window.find("runbook-confirm-notice-rb2-0").visible());
        assert!(window.find("runbook-cmd-cancel-confirm-rb2-0").visible());
        assert!(window.find("runbook-cmd-confirm-rb2-0").visible());
        assert!(root.read(cx).ran_steps.is_empty());

        let pf = root.read(cx).play_focus.clone();
        pf.focus(window, cx);
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(root.read(cx).confirming_step.is_none());
        assert!(root.read(cx).play_focus.is_focused(window));
    })
    .unwrap();

    // 3. Re-enter confirming state and click [x] cancel button -> must dismiss without re-entrant entity panic and restore focus
    cx.update_window(win.into(), |_, window, cx| {
        window.click("runbook-cmd-play-rb2-0", cx);
        window.render_frame(cx);
        assert!(root.read(cx).confirming_step == Some(0));
        window.click("runbook-cmd-cancel-confirm-rb2-0", cx);
        window.render_frame(cx);
        assert!(root.read(cx).confirming_step.is_none());
        assert!(root.read(cx).play_focus.is_focused(window));
        assert!(root.read(cx).ran_steps.is_empty());

        // 4. Re-enter confirming state and click [check] -> invokes on_run_step(0, confirmed = true)
        window.click("runbook-cmd-play-rb2-0", cx);
        window.render_frame(cx);
        window.click("runbook-cmd-confirm-rb2-0", cx);
        window.render_frame(cx);
        assert_eq!(root.read(cx).ran_steps, vec![(0, true)]);

        // 5. Unified footer `导出 .txt` triggers export callback
        window.click("runbook-export-file-btn-rb2", cx);
        window.render_frame(cx);
        assert!(root.read(cx).exported);

        // 6. Full shared keyboard focus flow: Enter opens confirming + activates gliding kbd indicator,
        //    Left moves focus to [x], Enter cancels and restores focus to play, Right returns to [check], Enter executes.
        let pf = root.read(cx).play_focus.clone();
        pf.focus(window, cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(root.read(cx).confirming_step, Some(0));
        assert!(window.try_find("kbd-dyn-active-runbook-rb2").is_some());

        window.press("left", cx);
        window.render_frame(cx);
        assert!(!root.read(cx).play_focus.is_focused(window));
        assert!(window.try_find("kbd-dyn-active-runbook-rb2").is_some());

        window.press("enter", cx);
        window.render_frame(cx);
        assert!(root.read(cx).confirming_step.is_none());
        assert!(root.read(cx).play_focus.is_focused(window));

        window.press("enter", cx);
        window.render_frame(cx);
        window.press("left", cx);
        window.render_frame(cx);
        window.press("right", cx);
        window.render_frame(cx);
        assert!(root.read(cx).play_focus.is_focused(window));
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(root.read(cx).ran_steps, vec![(0, true), (0, true)]);
    })
    .unwrap();
}

struct RunbookExportModeFixture;

impl gpui::Render for RunbookExportModeFixture {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use cst_client::RunbookExecutionDto;
        use cst_client::tool_presenter::{CommandItem, RunbookStepPolicyView, SpecialStatus};
        use cst_desktop::tools::runbook_card::{
            RunbookCardCallbacks, RunbookCardProps, RunbookStepUi, render_runbook_card,
        };

        let palette = cst_desktop::theme::DesktopThemeGlobal::current(cx).palette;
        let commands = vec![
            CommandItem {
                summary: "清理临时目录".into(),
                shell: "powershell".into(),
                admin: true,
                command: "Write-Output ok".into(),
            },
            CommandItem {
                summary: "静态拦截命令".into(),
                shell: "powershell".into(),
                admin: true,
                command: "Remove-Item C:\\Windows\\WinSxS\\*".into(),
            },
        ];
        let exec_ok = RunbookExecutionDto {
            run_id: "rb-exp-1".into(),
            runbook_id: "rb-exp".into(),
            version: 1,
            step_index: 0,
            entry_id: Some("e-exp".into()),
            tool_call_id: Some("rb-exp".into()),
            shell: "powershell".into(),
            command: commands[0].command.clone(),
            status: "succeeded".into(),
            exit_code: Some(0),
            duration_ms: 420,
            started_at: "2026-12-08T10:00:00Z".into(),
            finished_at: "2026-12-08T10:00:01Z".into(),
            output: "ok".into(),
            truncated: false,
            full_output_path: None,
            error_summary: None,
            status_note: None,
        };
        let static_policy = RunbookStepPolicyView {
            executable: false,
            requires_confirm: false,
            blocked_reason: Some("该命令命中受保护系统目录，已拦截。".into()),
        };
        let step_states = [
            RunbookStepUi {
                policy: None,
                execution: Some(&exec_ok),
                confirming: false,
                pending: false,
                output_expanded: true,
                play_focus: None,
            },
            RunbookStepUi {
                policy: Some(&static_policy),
                execution: None,
                confirming: false,
                pending: false,
                output_expanded: true,
                play_focus: None,
            },
        ];
        render_runbook_card(
            RunbookCardProps {
                call_id: "rb-exp",
                entry_id: "e-exp",
                status: SpecialStatus::Success,
                title: "导出快照测试",
                summary: "已生成",
                raw: "",
                fields: &[],
                commands: &commands,
                step_states: &step_states,
                level: "safe",
                machine_matched: true,
                exec_available: true,
                delivery: None,
                errors: &[],
                details_expanded: true,
                running_light_allowed: false,
                export_mode: true,
                kbd_focus_style: cst_client::KeyboardFocusStyleDto::Brackets,
                scroll_handle: None,
                deprecated: false,
                deprecated_reason: None,
            },
            "monospace".into(),
            &palette,
            &|_| false,
            RunbookCardCallbacks {
                on_toggle_details: std::rc::Rc::new(|_, _| {}),
                on_open_runbook: std::rc::Rc::new(|_, _, _, _| {}),
                on_export_runbook: std::rc::Rc::new(|_, _, _, _| {}),
                on_run_step: std::rc::Rc::new(|_, _, _, _, _, _| {}),
                on_cancel_run: std::rc::Rc::new(|_, _, _| {}),
                on_toggle_confirm: std::rc::Rc::new(|_, _, _, _, _, _| {}),
                on_toggle_output: std::rc::Rc::new(|_, _, _, _, _| {}),
            },
            |_, _, _, _| {},
            window,
            cx,
        )
    }
}

#[gpui_kit::test]
async fn runbook_export_mode_hides_interactive_controls_and_preserves_results(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    let win = cx.add_window(|_, _| RunbookExportModeFixture);
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("runbook-cmd-copy-rb-exp-0").is_none());
        assert!(window.try_find("runbook-cmd-play-rb-exp-0").is_none());
        assert!(window.try_find("runbook-export-file-btn-rb-exp").is_none());
        assert!(window.find("runbook-step-output-toggle-rb-exp-0").visible());
        assert!(window.find("runbook-step-reason-box-rb-exp-1").visible());
    })
    .unwrap();
}

struct RunbookDeprecatedFixture {
    running: bool,
}

impl gpui::Render for RunbookDeprecatedFixture {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        use cst_client::tool_presenter::{CommandItem, RunbookStepPolicyView, SpecialStatus};
        use cst_desktop::tools::runbook_card::{
            RunbookCardCallbacks, RunbookCardProps, RunbookStepUi, render_runbook_card,
        };
        let palette = cst_desktop::theme::DesktopPalette::light();
        let commands = [CommandItem {
            summary: "清理临时目录".into(),
            shell: "powershell".into(),
            admin: false,
            command: "Write-Output ok".into(),
        }];
        let exec_ok = cst_client::RunbookExecutionDto {
            run_id: "rb-dep-1".into(),
            runbook_id: "rb-dep".into(),
            version: 1,
            step_index: 0,
            entry_id: Some("e-dep".into()),
            tool_call_id: Some("rb-dep".into()),
            shell: "powershell".into(),
            command: commands[0].command.clone(),
            status: if self.running { "running" } else { "succeeded" }.into(),
            exit_code: (!self.running).then_some(0),
            duration_ms: 210,
            started_at: "2026-12-09T10:00:00Z".into(),
            finished_at: "2026-12-09T10:00:01Z".into(),
            output: "ok".into(),
            truncated: false,
            full_output_path: None,
            error_summary: None,
            status_note: None,
        };
        let policy = RunbookStepPolicyView {
            executable: true,
            requires_confirm: false,
            blocked_reason: None,
        };
        let step_states = [RunbookStepUi {
            policy: Some(&policy),
            execution: Some(&exec_ok),
            confirming: !self.running,
            pending: false,
            output_expanded: false,
            play_focus: None,
        }];
        render_runbook_card(
            RunbookCardProps {
                call_id: "rb-dep",
                entry_id: "e-dep",
                status: SpecialStatus::Success,
                title: "已废弃方案测试",
                summary: "已生成",
                raw: "{}",
                fields: &[],
                commands: &commands,
                step_states: &step_states,
                level: "safe",
                machine_matched: true,
                exec_available: true,
                delivery: None,
                errors: &[],
                details_expanded: false,
                running_light_allowed: false,
                export_mode: false,
                kbd_focus_style: cst_client::KeyboardFocusStyleDto::Brackets,
                scroll_handle: None,
                deprecated: true,
                deprecated_reason: Some("目录权限已变更，请改用新清单"),
            },
            "monospace".into(),
            &palette,
            &|_| false,
            RunbookCardCallbacks {
                on_toggle_details: std::rc::Rc::new(|_, _| {}),
                on_open_runbook: std::rc::Rc::new(|_, _, _, _| {}),
                on_export_runbook: std::rc::Rc::new(|_, _, _, _| {}),
                on_run_step: std::rc::Rc::new(|_, _, _, _, _, _| {}),
                on_cancel_run: std::rc::Rc::new(|_, _, _| {}),
                on_toggle_confirm: std::rc::Rc::new(|_, _, _, _, _, _| {}),
                on_toggle_output: std::rc::Rc::new(|_, _, _, _, _| {}),
            },
            |_, _, _, _| {},
            window,
            cx,
        )
    }
}

#[gpui_kit::test]
async fn runbook_deprecated_card_removes_run_and_export_controls_while_preserving_copy_outputs_and_reason(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    for running in [false, true] {
        let win = cx.add_window(move |_, _| RunbookDeprecatedFixture { running });
        cx.update_window(win.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("runbook-cmd-copy-rb-dep-0").visible());
            assert!(window.try_find("runbook-cmd-play-rb-dep-0").is_none());
            assert!(window.try_find("runbook-cmd-confirm-rb-dep-0").is_none());
            assert!(
                window
                    .try_find("runbook-cmd-cancel-confirm-rb-dep-0")
                    .is_none()
            );
            assert!(window.try_find("runbook-cmd-stop-rb-dep-0").is_none());
            assert!(window.try_find("runbook-export-file-btn-rb-dep").is_none());
            assert!(window.find("runbook-step-output-toggle-rb-dep-0").visible());
            assert!(window.find("runbook-deprecated-reason-rb-dep").visible());
            assert!(window.find("runbook-detail-toggle-rb-dep").visible());
        })
        .unwrap();
    }
}

struct SelectableToolCardsFixture {
    ls_result: cst_client::tool_presenter::ToolCardView,
}

impl gpui::Render for SelectableToolCardsFixture {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use cst_client::tool_presenter::{CommandItem, SpecialStatus};
        use cst_desktop::tools::normal_card::render_normal_tool_card_with_args;
        use cst_desktop::tools::runbook_card::{
            RunbookCardCallbacks, RunbookCardProps, render_runbook_card,
        };
        use gpui::{InteractiveElement as _, ParentElement as _, Styled as _, px};
        use gpui_kit::TestSupportExt as _;

        let palette = cst_desktop::theme::DesktopThemeGlobal::current(cx).palette;
        let commands = vec![CommandItem {
            summary: "清空 npm 缓存".into(),
            shell: "powershell".into(),
            admin: false,
            command: "Remove-Item -LiteralPath $env:TEMP -Force".into(),
        }];

        gpui::div()
            .size_full()
            .p(px(16.0))
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(gpui_kit::base::TextSelectionLayer)
            .child(
                gpui::div()
                    .id("drag-normal-card-box")
                    .test_support()
                    .w(px(640.0))
                    .child(render_normal_tool_card_with_args(
                        "ls-drag",
                        "ls",
                        Some(&json!({"path": "C:\\", "top": 20})),
                        Some(120),
                        true,
                        false,
                        false,
                        false,
                        None,
                        Some(&self.ls_result),
                        true,
                        false,
                        "monospace".into(),
                        &palette,
                        &|_| false,
                        std::rc::Rc::new(|_, _, _| {}),
                        std::rc::Rc::new(|_, _, _| {}),
                        std::rc::Rc::new(|_, _, _| {}),
                        |_, _, _, _| {},
                        window,
                        cx,
                    )),
            )
            .child(
                gpui::div()
                    .id("drag-runbook-card-box")
                    .test_support()
                    .w(px(640.0))
                    .child(render_runbook_card(
                        RunbookCardProps {
                            call_id: "rb-drag",
                            entry_id: "e-drag",
                            status: SpecialStatus::Success,
                            title: "C盘清理方案",
                            summary: "已生成",
                            raw: "",
                            fields: &[],
                            commands: &commands,
                            step_states: &[],
                            level: "safe",
                            machine_matched: true,
                            exec_available: true,
                            delivery: None,
                            errors: &[],
                            details_expanded: false,
                            running_light_allowed: false,
                            export_mode: false,
                            kbd_focus_style: cst_client::KeyboardFocusStyleDto::Brackets,
                            scroll_handle: None,
                            deprecated: false,
                            deprecated_reason: None,
                        },
                        "monospace".into(),
                        &palette,
                        &|_| false,
                        RunbookCardCallbacks {
                            on_toggle_details: std::rc::Rc::new(|_, _| {}),
                            on_open_runbook: std::rc::Rc::new(|_, _, _, _| {}),
                            on_export_runbook: std::rc::Rc::new(|_, _, _, _| {}),
                            on_run_step: std::rc::Rc::new(|_, _, _, _, _, _| {}),
                            on_cancel_run: std::rc::Rc::new(|_, _, _| {}),
                            on_toggle_confirm: std::rc::Rc::new(|_, _, _, _, _, _| {}),
                            on_toggle_output: std::rc::Rc::new(|_, _, _, _, _| {}),
                        },
                        |_, _, _, _| {},
                        window,
                        cx,
                    )),
            )
    }
}

#[gpui_kit::test]
async fn tool_cards_support_mouse_drag_text_selection(cx: &mut gpui_kit::TestAppContext) {
    use cst_client::tool_presenter::{ToolCallInput, ToolResultInput, map_tool};
    use gpui::{Modifiers, MouseButton, point, px};
    use gpui_kit::base::TextSelection;

    cx.update(gpui_kit::init);
    let call = ToolCallInput {
        id: "ls-drag".into(),
        name: "ls".into(),
        arguments: serde_json::from_value(json!({"path": "C:\\", "top": 20})).unwrap(),
        execution: None,
    };
    let result = ToolResultInput::from_message_json(&json!({
        "details": {
            "path": "C:\\",
            "totalChildren": 2,
            "totalSize": "147.29 GB",
            "method": "native-index",
            "entries": [
                {"name": "Users", "type": "dir", "bytes": 117673748180_u64, "size": "109.59 GB", "pct": 74.4},
                {"name": "Windows", "type": "dir", "bytes": 40478622095_u64, "size": "37.70 GB", "pct": 25.6}
            ]
        }
    }));
    let ls_result = map_tool(&call, &result);

    let (_, vcx) = cx.add_window_view(|_, _| SelectableToolCardsFixture { ls_result });
    vcx.update(|window, cx| {
        window.render_frame(cx);
    });

    // 1. Drag-select across the command box inside runbook_card.
    let cmd_bounds = vcx.update(|window, _| window.find("runbook-cmd-box-rb-drag-0").bounds());
    let start = point(
        cmd_bounds.left() + px(14.0),
        cmd_bounds.top() + cmd_bounds.size.height / 2.0,
    );
    let end = point(
        cmd_bounds.right() - px(44.0),
        cmd_bounds.top() + cmd_bounds.size.height / 2.0,
    );
    vcx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    vcx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    vcx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    let selected_cmd = vcx.update(|window, cx| {
        window.render_frame(cx);
        TextSelection::selected_text(window, cx)
    });
    assert!(
        selected_cmd.contains("Remove-Item"),
        "expected drag-selected runbook command text (cmd_bounds={cmd_bounds:?}), got: {selected_cmd:?}"
    );

    // 2. Drag-select across the ls card body (fields + listing table) inside normal_card.
    let normal_bounds = vcx.update(|window, _| window.find("drag-normal-card-box").bounds());
    let n_start = point(
        normal_bounds.left() + px(28.0),
        normal_bounds.top() + px(36.0),
    );
    let n_end = point(
        normal_bounds.right() - px(16.0),
        normal_bounds.bottom() - px(4.0),
    );
    vcx.simulate_mouse_down(n_start, MouseButton::Left, Modifiers::default());
    vcx.simulate_mouse_move(n_end, Some(MouseButton::Left), Modifiers::default());
    vcx.simulate_mouse_up(n_end, MouseButton::Left, Modifiers::default());
    let selected_ls = vcx.update(|window, cx| {
        window.render_frame(cx);
        TextSelection::selected_text(window, cx)
    });
    assert!(
        selected_ls.contains("Users") && selected_ls.contains("109.59 GB"),
        "expected drag-selected normal tool card listing text (normal_bounds={normal_bounds:?}), got: {selected_ls:?}"
    );
}
