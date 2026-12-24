use crate::common::{TempDir, write_kit_resources};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cst_kit::auth::{AuthRuntime, Channel, oa::OaClient};
use cst_kit::bitlocker::{
    BitLockerPendingKind,
    core::{BitLockerSource, Executor},
    model::{Protector, Scope, Snapshot, Volume},
};
use cst_kit::diagnostics::win_native::{Control, NativeError};
use cst_kit::telemetry::TelemetryOptions;
use cst_kit::update::service::UpdateOptions;
use cst_kit::{Kit, KitHost};
use cst_server::mode::CallerIdentity;
use cst_server::session::events::SessionEvents;
use cst_server::{RunningServer, ServerConfig};
use pi_agent::AgentMessage;
use pi_ai::faux::{faux_assistant_message, faux_tool_call};
use pi_ai::{StopReason, TextContent, ToolResultMessage, UserContentBlock, now_ms};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

struct MockBitLockerVolumes {
    unlocked_passwords: Mutex<Vec<String>>,
}

impl Default for MockBitLockerVolumes {
    fn default() -> Self {
        Self {
            unlocked_passwords: Mutex::new(Vec::new()),
        }
    }
}

impl BitLockerSource for MockBitLockerVolumes {
    fn snapshot(&self, _control: &Control) -> Result<Snapshot, NativeError> {
        let unlocked = !self.unlocked_passwords.lock().unwrap().is_empty();
        Ok(Snapshot {
            collected_at: "2026-11-09T00:00:00.000Z".to_owned(),
            admin: true,
            volumes: vec![Volume {
                volume_id: "\\\\?\\Volume{11111111-2222-3333-4444-555555555555}\\".to_owned(),
                drive: Some("D:".to_owned()),
                volume_type: Some(1),
                conversion_status: Some(1),
                encryption_percentage: Some(100),
                encryption_method: Some(6),
                protection_status: Some(1),
                lock_status: Some(if unlocked { 0 } else { 1 }),
                auto_unlock_enabled: Some(false),
                auto_unlock_keys_stored: None,
                key_protectors: vec![Protector {
                    id: "{AAAA-BBBB}".to_owned(),
                    r#type: Some(3),
                }],
                collection_errors: Vec::new(),
                operation: None,
            }],
            collection_errors: Vec::new(),
        })
    }

    fn mutate(
        &self,
        _target: &Volume,
        scope: Scope,
        password: Option<&str>,
        _control: &Control,
    ) -> Result<u32, NativeError> {
        if scope == Scope::Unlock
            && let Some(pw) = password
        {
            self.unlocked_passwords.lock().unwrap().push(pw.to_owned());
        }
        Ok(0)
    }
}

struct ContractFixture {
    root: TempDir,
    opened_runbooks: Arc<Mutex<Vec<PathBuf>>>,
    opened_exports: Arc<Mutex<Vec<PathBuf>>>,
}

impl ContractFixture {
    fn new() -> Self {
        let root = TempDir::new("cst-server-contract");
        write_kit_resources(&root.0);
        // Create a dummy `index.html` in static dir to test static serving + theme injection + ticket redemption
        let static_dir = root.0.join("static");
        fs::create_dir_all(&static_dir).unwrap();
        fs::write(
            static_dir.join("index.html"),
            "<!doctype html><html><head><title>CST Pilot</title></head><body></body></html>",
        )
        .unwrap();

        Self {
            root,
            opened_runbooks: Arc::new(Mutex::new(Vec::new())),
            opened_exports: Arc::new(Mutex::new(Vec::new())),
        }
    }

    async fn start_server(&self, standalone_web: bool) -> RunningServer {
        self.start_server_with(standalone_web, |_| {}).await
    }

    async fn start_server_with(
        &self,
        standalone_web: bool,
        customize: impl FnOnce(&mut ServerConfig),
    ) -> RunningServer {
        let kit = Kit::new(&self.root.0).unwrap();
        let oa = OaClient::new("https://oa.example").unwrap();
        let auth = AuthRuntime::create(&self.root.0, Channel::Gui, oa)
            .await
            .unwrap();
        // Configure a dummy OpenAI key so session creation & model selection preflight pass
        auth.runtime()
            .set_runtime_api_key("openai", "sk-test-openai")
            .await
            .unwrap();
        auth.runtime()
            .set_runtime_api_key("deepseek", "sk-test-deepseek")
            .await
            .unwrap();

        let mock_bl = Arc::new(MockBitLockerVolumes::default());
        let host = KitHost::new(
            kit,
            auth,
            TelemetryOptions::default(),
            UpdateOptions::Disabled,
        )
        .await
        .unwrap()
        .with_bitlocker_executor(Executor::new(mock_bl));

        let opened = self.opened_runbooks.clone();
        let opened_exports = self.opened_exports.clone();
        let mut cfg = ServerConfig::new(&self.root.0);
        cfg.port = Some(0);
        cfg.static_dir = Some(self.root.0.join("static"));
        cfg.acquire_instance_lock = false;
        cfg.mode_config.standalone_web = standalone_web;
        cfg.open_runbook = Some(Arc::new(move |path| {
            let opened = opened.clone();
            Box::pin(async move {
                opened.lock().unwrap().push(path);
                Ok(())
            })
        }));
        cfg.open_export_directory = Some(Arc::new(move |path| {
            let opened_exports = opened_exports.clone();
            Box::pin(async move {
                opened_exports.lock().unwrap().push(path);
                Ok(())
            })
        }));

        customize(&mut cfg);
        RunningServer::start(host, cfg).await.unwrap()
    }
}

async fn authorized_browser(server: &RunningServer) -> reqwest::Client {
    let (_, ticket) = server.state.mode.open_web(server.port()).await.unwrap();
    let cookie = server.state.mode.redeem_ticket(&ticket).await.unwrap();
    let mut headers = http::HeaderMap::new();
    headers.insert(
        "cookie",
        format!("cst-web-session={cookie}").parse().unwrap(),
    );
    reqwest::Client::builder()
        .no_proxy()
        .default_headers(headers)
        .build()
        .unwrap()
}

#[tokio::test]
async fn standalone_ticket_is_single_use_and_capture_is_isolated_between_clients() {
    let fixture = ContractFixture::new();
    let server = fixture.start_server(true).await;
    let base = server.base_url();
    let guest = reqwest::Client::builder().no_proxy().build().unwrap();
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    for path in ["/", "/chat/deep", "/?other=1"] {
        let res = guest
            .get(format!("{base}{path}"))
            .header("accept", "text/html")
            .send()
            .await
            .unwrap();
        assert!(res.status().is_success());
        assert!(!res.headers().contains_key("set-cookie"));
    }
    let (launch, _) = server.state.mode.open_web(server.port()).await.unwrap();
    let res = client.get(&launch.url).send().await.unwrap();
    assert_eq!(res.status(), 303);
    assert_eq!(res.headers()["location"], "/");
    let cookie = res.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    assert_eq!(guest.get(&launch.url).send().await.unwrap().status(), 403);
    assert!(!server.state.capture.hotkey_status().available);
    let url = format!("{base}/api/capture/demo");
    let payload = cst_capture::CapturedPayload {
        id: "demo".into(),
        trigger: cst_capture::CaptureTrigger::Quick,
        mime_type: "image/png".into(),
        data_base64: "aW1n".into(),
        width: 1,
        height: 1,
        bytes: 3,
        original_bytes: 3,
        sha256: "0".repeat(64),
        staged_path: Some("private".into()),
        env_context: Some(cst_capture::CapturedEnvContext {
            captured_at_ms: 123,
            ..Default::default()
        }),
        copied_to_clipboard: false,
        focus_app: false,
        notify: false,
    };
    server
        .state
        .capture
        .staging
        .stage_payload(
            &payload,
            cst_server::capture::CaptureTargetChannel::Web { cookie_epoch: 1 },
        )
        .await
        .unwrap();
    for path in [
        "/api/events",
        "/api/events/stream?clientId=guest",
        "/api/settings/capture",
        "/api/capture/demo",
        "/api/capture/demo/staged",
    ] {
        for fake in ["", "cst-web-session=1.forged"] {
            assert_eq!(
                guest
                    .get(format!("{base}{path}"))
                    .header("cookie", fake)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                403,
                "{path}"
            );
        }
    }
    let patch = |client: &reqwest::Client| {
        client
            .patch(format!("{base}/api/settings/capture"))
            .header("origin", &base)
            .header("x-cst-web-request", "1")
            .header("Idempotency-Key", "capture-test")
            .json(&json!({"enabled":false}))
    };
    assert_eq!(patch(&guest).send().await.unwrap().status(), 403);
    assert_eq!(
        patch(&client)
            .header("cookie", cookie)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .get(format!("{base}/api/events"))
            .header("cookie", cookie)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        guest
            .delete(&url)
            .header("origin", &base)
            .header("x-cst-web-request", "1")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        client
            .head(&url)
            .header("cookie", cookie)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let get = |suffix: &str| {
        client
            .get(format!("{url}{suffix}"))
            .header("cookie", cookie)
    };
    for _ in 0..2 {
        let image = get("?claimant=page-a")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert!(image.get("stagedPath").is_none());
        assert_eq!(image["dataBase64"], "aW1n");
        assert_eq!(get("?claimant=page-b").send().await.unwrap().status(), 409);
    }
    let ack = |owner: &str| {
        client
            .post(format!("{url}/ack?claimant={owner}"))
            .header("cookie", cookie)
            .header("origin", &base)
            .header("x-cst-web-request", "1")
    };
    assert_eq!(ack("page-b").send().await.unwrap().status(), 409);
    for _ in 0..2 {
        assert_eq!(ack("page-a").send().await.unwrap().status(), 200);
    }
    // Owner can idempotently retry GET even after ACK wrote Held state (P1-06).
    assert_eq!(get("?claimant=page-a").send().await.unwrap().status(), 200);
    assert_eq!(get("?claimant=page-b").send().await.unwrap().status(), 409);
    // `/staged` recovery enforces owner identity (missing or mismatched claimant -> 409).
    assert_eq!(get("/staged").send().await.unwrap().status(), 409);
    assert_eq!(
        get("/staged?claimant=page-b")
            .send()
            .await
            .unwrap()
            .status(),
        409
    );
    let restored = get("/staged?claimant=page-a")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(restored["envContext"]["capturedAtMs"], 123);
    assert_eq!(restored["dataBase64"], "aW1n");
    assert!(restored.get("stagedPath").is_none());
    assert_eq!(get("").send().await.unwrap().status(), 409);
    // Wrong claimant cannot delete another tab's staged capture.
    assert_eq!(
        client
            .delete(format!("{url}?claimant=page-b"))
            .header("cookie", cookie)
            .header("origin", &base)
            .header("x-cst-web-request", "1")
            .send()
            .await
            .unwrap()
            .status(),
        409
    );
    assert_eq!(
        client
            .delete(format!("{url}?claimant=page-a"))
            .header("cookie", cookie)
            .header("origin", &base)
            .header("x-cst-web-request", "1")
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        get("/staged?claimant=page-a")
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    server.shutdown().await;
}

#[tokio::test]
async fn standalone_browser_logging_requires_a_cookie_and_limits_the_current_epoch() {
    let fixture = ContractFixture::new();
    let server = fixture.start_server(true).await;
    let base = server.base_url();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let (launch, _) = server.state.mode.open_web(server.port()).await.unwrap();
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .get(launch.url)
        .send()
        .await
        .unwrap();
    let cookie = response.headers()["set-cookie"].to_str().unwrap();
    let cookie = cookie.split(';').next().unwrap().to_owned();
    let url = format!("{base}/api/logs/web");
    let body = json!({"level": "warn", "eventName": "web.worker_state", "message": "测试"});
    let request = || client.post(&url).header("origin", &base).json(&body);

    let without_cookie = request()
        .header("x-cst-web-request", "1")
        .send()
        .await
        .unwrap();
    assert_eq!(without_cookie.status(), 403);
    assert_eq!(
        without_cookie.json::<Value>().await.unwrap()["error"]["code"],
        "web_mode_inactive"
    );
    let without_header = request().header("cookie", &cookie).send().await.unwrap();
    assert_eq!(without_header.status(), 403);

    for _ in 0..10 {
        let response = request()
            .header("cookie", &cookie)
            .header("x-cst-web-request", "1")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 204);
    }
    let limited = request()
        .header("cookie", &cookie)
        .header("x-cst-web-request", "1")
        .send()
        .await
        .unwrap();
    assert_eq!(limited.status(), 429);
    server.shutdown().await;
}

#[tokio::test]
async fn bitlocker_wakeup_settlement_validates_before_consuming_and_redacts_passwords() {
    let fixture = ContractFixture::new();
    let server = fixture.start_server(true).await;
    let port = server.port();
    let host_header = format!("127.0.0.1:{port}");
    let origin_header = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();

    // 1. Create a session via HTTP
    let create_res: Value = client
        .post(format!("{}/api/sessions", server.base_url()))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "create-bl-sess")
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let session_id = create_res["id"].as_str().unwrap().to_owned();

    // Check `/api/sessions/creation/create-bl-sess` receipt
    let receipt_res: Value = client
        .get(format!(
            "{}/api/sessions/creation/create-bl-sess",
            server.base_url()
        ))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(receipt_res["status"], "done");
    assert_eq!(receipt_res["sessionId"], session_id);

    let slot = server.state.pool.open_saved(&session_id).await.unwrap();

    // Append an assistant toolCall entry so `BitLockerSessionBridge` resolves `entry_id`
    let entry_id = slot
        .session()
        .with_session_manager_mut(|sm| {
            let msg = faux_assistant_message(
                vec![faux_tool_call(
                    "bitlocker",
                    json!({"scope": "unlock", "drive": "D:"})
                        .as_object()
                        .unwrap()
                        .clone(),
                    Some("tc-bitlocker-1".to_owned()),
                )],
                Some(StopReason::ToolUse),
            );
            sm.append_message(AgentMessage::Assistant(msg))
        })
        .unwrap();

    // 2. Spawn the BitLocker password request on `slot.bitlocker` (simulating the `bitlocker` tool waiting for local password)
    let bridge = slot.bitlocker.clone();
    let wait_handle = tokio::spawn(async move {
        use cst_kit::bitlocker::BitLockerHostChannel;
        bridge
            .request(
                "tc-bitlocker-1",
                BitLockerPendingKind::Password,
                vec![Volume {
                    volume_id: "\\\\?\\Volume{11111111-2222-3333-4444-555555555555}\\".to_owned(),
                    drive: Some("D:".to_owned()),
                    ..Default::default()
                }],
                Duration::from_secs(180),
                CancellationToken::new(),
            )
            .await
    });

    tokio::time::sleep(Duration::from_millis(20)).await;

    // 3. Query `GET /api/sessions/:id/bitlocker`: verify pending request is listed with `entryId`
    let bl_state: Value = client
        .get(format!(
            "{}/api/sessions/{session_id}/bitlocker",
            server.base_url()
        ))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let requests = bl_state["requests"].as_array().unwrap();
    assert_eq!(requests.len(), 1);
    let request_id = requests[0]["requestId"].as_str().unwrap().to_owned();
    assert_eq!(requests[0]["entryId"].as_str(), Some(entry_id.as_str()));
    assert_eq!(requests[0]["kind"], "password");

    // 4. Submit WRONG action type (`{ confirm: true }` for a `password` prompt) -> 400 `invalid_bitlocker_input`,
    // and verify the `requestId` is PRESERVED!
    let bad_action = client
        .post(format!(
            "{}/api/sessions/{session_id}/bitlocker/{request_id}",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .json(&json!({ "confirm": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_action.status(), 400);
    let bad_action_json: Value = bad_action.json().await.unwrap();
    assert_eq!(bad_action_json["error"]["code"], "invalid_bitlocker_input");

    // 5. Submit MALFORMED recovery password -> 400 `invalid_bitlocker_input`, and `requestId` is STILL preserved!
    let bad_pw = client
        .post(format!(
            "{}/api/sessions/{session_id}/bitlocker/{request_id}",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .json(&json!({ "password": "123456-invalid" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_pw.status(), 400);

    // 6. Now submit a VALID 48-digit recovery password (divisible by 11 per group: 000000-000000-...)
    // concurrently from two tasks: exactly ONE must succeed (200) and the second must get 409 `expired_request`!
    let valid_pw = "000000-111111-222222-333333-444444-555555-666666-777777";
    let url = format!(
        "{}/api/sessions/{session_id}/bitlocker/{request_id}",
        server.base_url()
    );
    let c1 = client.clone();
    let c2 = client.clone();
    let u1 = url.clone();
    let u2 = url.clone();
    let h1 = host_header.clone();
    let h2 = host_header.clone();
    let o1 = origin_header.clone();
    let o2 = origin_header.clone();

    let (r1, r2) = tokio::join!(
        c1.post(u1)
            .header("Host", h1)
            .header("Origin", o1)
            .header("X-CST-Web-Request", "1")
            .json(&json!({ "password": valid_pw }))
            .send(),
        c2.post(u2)
            .header("Host", h2)
            .header("Origin", o2)
            .header("X-CST-Web-Request", "1")
            .json(&json!({ "password": valid_pw }))
            .send()
    );
    let statuses = [r1.unwrap().status().as_u16(), r2.unwrap().status().as_u16()];
    assert!(
        statuses == [200, 409] || statuses == [409, 200],
        "expected one 200 and one 409, got {statuses:?}"
    );

    let answer = wait_handle.await.unwrap();
    assert!(matches!(
        answer,
        Some(cst_kit::bitlocker::BitLockerAnswer::Password(_))
    ));

    // 7. Verify `GET /api/sessions/:id` redacts any 48-digit recovery password in messages
    let snap: Value = client
        .get(format!("{}/api/sessions/{session_id}", server.base_url()))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let snap_str = snap.to_string();
    assert!(!snap_str.contains(valid_pw));

    server.shutdown().await;
}

#[tokio::test]
async fn runbook_open_validates_delivered_artifact_and_launches_opener() {
    let fixture = ContractFixture::new();
    let server = fixture.start_server(true).await;
    let port = server.port();
    let host_header = format!("127.0.0.1:{port}");
    let origin_header = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();

    // Create a delivered runbook file under `artifacts/2026-11-09/runbook/01-fix.txt`
    let rb_dir = fixture.root.0.join("artifacts/2026-11-09/runbook");
    fs::create_dir_all(&rb_dir).unwrap();
    let rb_file = rb_dir.join("01-fix.txt");
    fs::write(
        &rb_file,
        "\u{feff}Title\r\nSummary\r\npwsh\r\nsfc /scannow\r\n",
    )
    .unwrap();

    let create_res: Value = client
        .post(format!("{}/api/sessions", server.base_url()))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "create-rb-sess")
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let session_id = create_res["id"].as_str().unwrap().to_owned();
    let slot = server.state.pool.open_saved(&session_id).await.unwrap();

    let entry_id = slot
        .session()
        .with_session_manager_mut(|sm| {
            let msg = faux_assistant_message(
                vec![faux_tool_call(
                    "runbook",
                    json!({"version": 1}).as_object().unwrap().clone(),
                    Some("tc-rb-1".to_owned()),
                )],
                Some(StopReason::ToolUse),
            );
            let eid = sm.append_message(AgentMessage::Assistant(msg)).unwrap();
            sm.append_message(AgentMessage::ToolResult(ToolResultMessage {
                tool_call_id: "tc-rb-1".to_owned(),
                tool_name: "runbook".to_owned(),
                content: vec![UserContentBlock::Text(TextContent::new("{}"))],
                details: Some(json!({
                    "runbook": {
                        "file": rb_file.to_string_lossy(),
                    }
                })),
                is_error: false,
                timestamp: now_ms(),
                usage: None,
                nested_calls: None,
                duration_ms: Some(5),
            }))
            .unwrap();
            Ok(eid)
        })
        .unwrap();

    let open_res = client
        .post(format!(
            "{}/api/sessions/{session_id}/runbook/open",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "open-rb-1")
        .json(&json!({
            "entryId": entry_id,
            "toolCallId": "tc-rb-1"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(open_res.status(), 200);
    assert_eq!(fixture.opened_runbooks.lock().unwrap().len(), 1);

    // Also verify `POST /api/sessions/:id/runbook/export` exports a planned runbook to `.txt` and opens it!
    let store = cst_kit::runbook::RunbookStore::new(&fixture.root.0).unwrap();
    let planned = store
        .plan(
            cst_kit::runbook::model::PlanInput {
                title: "导出接口测试".into(),
                level: cst_kit::runbook::model::Level::Safe,
                items: vec![cst_kit::runbook::model::RunbookItem {
                    summary: "刷新 DNS 缓存".into(),
                    command: "ipconfig /flushdns".into(),
                    shell: cst_kit::runbook::model::Shell::Powershell,
                    admin: false,
                }],
                export: false,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let runbook_id = planned["runbook"]["runbookId"].as_str().unwrap().to_owned();
    let export_entry_id = slot
        .session()
        .with_session_manager_mut(|sm| {
            let msg = faux_assistant_message(
                vec![faux_tool_call(
                    "runbook",
                    json!({"title": "导出接口测试"})
                        .as_object()
                        .unwrap()
                        .clone(),
                    Some("tc-rb-export".to_owned()),
                )],
                Some(StopReason::ToolUse),
            );
            let eid = sm.append_message(AgentMessage::Assistant(msg)).unwrap();
            sm.append_message(AgentMessage::ToolResult(ToolResultMessage {
                tool_call_id: "tc-rb-export".to_owned(),
                tool_name: "runbook".to_owned(),
                content: vec![UserContentBlock::Text(TextContent::new("{}"))],
                details: Some(planned.clone()),
                is_error: false,
                timestamp: now_ms(),
                usage: None,
                nested_calls: None,
                duration_ms: Some(4),
            }))
            .unwrap();
            Ok(eid)
        })
        .unwrap();
    let export_res = client
        .post(format!(
            "{}/api/sessions/{session_id}/runbook/export",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "export-rb-1")
        .json(&json!({
            "entryId": export_entry_id,
            "toolCallId": "tc-rb-export",
            "open": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(export_res.status(), 200);
    let exported: Value = export_res.json().await.unwrap();
    assert_eq!(exported["runbook"]["runbookId"], runbook_id);
    assert_eq!(exported["runbook"]["action"], "exported");
    assert_eq!(exported["launched"], true);
    let exported_file = exported["runbook"]["file"].as_str().unwrap();
    assert!(exported_file.ends_with("-v1.txt"));
    assert!(std::path::Path::new(exported_file).is_file());
    assert_eq!(fixture.opened_runbooks.lock().unwrap().len(), 2);

    let (origin, sibling) = slot
        .session()
        .with_session_manager_mut(|sm| {
            let shared = sm.get_leaf_id().unwrap().to_owned();
            let origin = sm.append_custom_entry("test-origin", None)?;
            sm.branch(&shared)?;
            let sibling = sm.append_custom_entry("test-sibling", None)?;
            Ok((origin, sibling))
        })
        .unwrap();
    let receipt = cst_kit::runbook::exec::build_blocked_details(
        "receipt-on-origin".into(),
        runbook_id.clone(),
        1,
        0,
        Some(export_entry_id.clone()),
        Some("tc-rb-export".into()),
        "powershell".into(),
        "Write-Output ok".into(),
        "测试记录".into(),
    );
    cst_server::session::runbook_exec::finish_and_record_execution(
        &slot,
        server.state.host.collection_hub(),
        &origin,
        &receipt,
    )
    .await;
    slot.session().with_session_manager_mut(|sm| {
        assert_eq!(sm.get_leaf_id(), Some(sibling.as_str()));
        let kind = cst_kit::runbook::exec::RUNBOOK_EXEC_CUSTOM_TYPE;
        let is_receipt = |entry: &pi_session::SessionEntry| {
            matches!(entry, pi_session::SessionEntry::CustomMessage(record) if record.custom_type == kind)
        };
        assert!(!sm.get_branch(None).iter().any(is_receipt));
        let children = sm.get_children(&origin);
        let receipt_entry = children.iter().find(|entry| is_receipt(entry)).unwrap();
        let fork = sm.fork_branch_to_new_manager(receipt_entry.id())?;
        assert!(fork.get_branch(None).iter().any(is_receipt));
        sm.branch(receipt_entry.id())?;
        sm.append_message(AgentMessage::Assistant(faux_assistant_message(
            vec![faux_tool_call("runbook", json!({"action":"deprecate", "runbookId":runbook_id}).as_object().unwrap().clone(), Some("deprecate-export".into()))],
            Some(StopReason::ToolUse),
        )))?;
        sm.append_message(AgentMessage::ToolResult(ToolResultMessage {
            tool_call_id: "deprecate-export".into(), tool_name: "runbook".into(), content: vec![],
            details: Some(json!({ "runbook": { "action": "deprecated", "runbookId": runbook_id } })),
            is_error: false, timestamp: now_ms(), usage: None, nested_calls: None, duration_ms: None,
        }))?;
        Ok(())
    }).unwrap();
    for (action, body) in [
        (
            "run",
            json!({ "entryId": export_entry_id, "toolCallId": "tc-rb-export", "stepIndex": 0 }),
        ),
        (
            "export",
            json!({ "entryId": export_entry_id, "toolCallId": "tc-rb-export", "open": false }),
        ),
        (
            "open",
            json!({ "entryId": export_entry_id, "toolCallId": "tc-rb-export" }),
        ),
    ] {
        let res = client
            .post(format!(
                "{}/api/sessions/{session_id}/runbook/{action}",
                server.base_url()
            ))
            .header("Host", &host_header)
            .header("Origin", &origin_header)
            .header("X-CST-Web-Request", "1")
            .header("Idempotency-Key", format!("deprecated-{action}"))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 409, "{action}");
        assert_eq!(
            res.json::<Value>().await.unwrap()["error"]["code"],
            "runbook_deprecated"
        );
    }
    slot.session()
        .with_session_manager_mut(|sm| sm.branch(&sibling))
        .unwrap();
    let reopened = client
        .post(format!(
            "{}/api/sessions/{session_id}/runbook/open",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "reopen-sibling")
        .json(&json!({"entryId": export_entry_id, "toolCallId": "tc-rb-export"}))
        .send()
        .await
        .unwrap();
    assert_eq!(reopened.status(), 200);
    assert!(!fixture.root.0.join("data/plans").exists());

    // Verify `GET/PATCH /api/settings/web-search` returns v2 defaults and masks secrets on patch.
    let ws_get: Value = client
        .get(format!("{}/api/settings/web-search", server.base_url()))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ws_get["version"], 2);
    assert_eq!(ws_get["defaultProvider"], "exa");

    let ws_patch = client
        .patch(format!("{}/api/settings/web-search", server.base_url()))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "patch-ws-1")
        .json(&json!({
            "defaultProvider": "deepseek",
            "providers": {
                "deepseek": { "apiKey": "sk-secret-deepseek-9876", "reuseModelApiKey": false }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ws_patch.status(), 200);
    let ws_patched: Value = ws_patch.json().await.unwrap();
    assert_eq!(ws_patched["defaultProvider"], "deepseek");
    assert_eq!(ws_patched["providers"]["deepseek"]["hasApiKey"], true);
    assert_eq!(ws_patched["providers"]["deepseek"]["apiKeyTail"], "9876");
    assert!(!ws_patched.to_string().contains("sk-secret-deepseek-9876"));

    // Model provider auth & endpoint changes propagate directly into `/api/settings/web-search`.
    let ws_reuse_on = client
        .patch(format!("{}/api/settings/web-search", server.base_url()))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "patch-ws-2")
        .json(&json!({
            "providers": {
                "deepseek": { "clearApiKey": true, "reuseModelApiKey": true }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ws_reuse_on.status(), 200);

    let save_ds_key = client
        .put(format!("{}/api/auth/deepseek/api-key", server.base_url()))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "put-ds-for-ws")
        .json(&json!({ "key": "sk-model-shared-key-1234" }))
        .send()
        .await
        .unwrap();
    assert_eq!(save_ds_key.status(), 200);

    let ws_after_auth: Value = client
        .get(format!("{}/api/settings/web-search", server.base_url()))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        ws_after_auth["providers"]["deepseek"]["resolvedModelApiKey"],
        true
    );

    let set_proxy_endpoint = client
        .patch(format!("{}/api/auth/deepseek/endpoint", server.base_url()))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "patch-ds-ep-proxy")
        .json(&json!({ "baseUrl": "https://relay.example.com/v1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(set_proxy_endpoint.status(), 200);

    let ws_after_proxy: Value = client
        .get(format!("{}/api/settings/web-search", server.base_url()))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        ws_after_proxy["providers"]["deepseek"]["resolvedModelApiKey"],
        false
    );

    // Invalid `clearApiKey` type on `/api/settings/web-search/test` returns 400.
    let bad_clear = client
        .post(format!(
            "{}/api/settings/web-search/test",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .json(&json!({ "provider": "deepseek", "clearApiKey": "yes" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_clear.status(), 400);

    server.shutdown().await;
}

#[tokio::test]
async fn slow_tcp_sse_client_exceeding_8mib_budget_is_forcibly_disconnected_via_conn_cancel() {
    let fixture = ContractFixture::new();
    let server = fixture.start_server(true).await;
    let port = server.port();

    // Open a raw TCP connection to `/api/events` and NEVER read from the socket after sending the HTTP request!
    let mut tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let req_bytes = format!(
        "GET /api/events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: text/event-stream\r\nCookie: cst-web-session={}\r\n\r\n",
        server.state.mode.issue_cookie_for_current_epoch().await
    );
    tcp.write_all(req_bytes.as_bytes()).await.unwrap();

    // Wait until the subscriber is registered on `global_events`
    for _ in 0..50 {
        if server.state.pool.global_events.active_subscriber_count() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(server.state.pool.global_events.active_subscriber_count(), 1);

    // Publish large events (~512 KiB each) without reading from `tcp`.
    // Once kernel + HTTP write buffer + 8 MiB application queue fills (~24 frames),
    // `enqueue` synchronously removes the subscriber, clears the queue, and cancels `conn_cancel`!
    let chunk = "x".repeat(512 * 1024);
    for i in 0..32 {
        server.state.pool.global_events.publish(
            "state",
            &json!({
                "type": "sessions_changed",
                "seq": i,
                "pad": chunk,
            }),
        );
        if server.state.pool.global_events.active_subscriber_count() == 0 {
            break;
        }
    }

    assert_eq!(
        server.state.pool.global_events.active_subscriber_count(),
        0,
        "slow subscriber exceeding 8 MiB budget must be immediately evicted and its outer connection cancelled"
    );

    drop(tcp);
    server.shutdown().await;
}

#[tokio::test]
async fn multiplex_sse_vector_cursor_interleaved_replay_and_subscription_recovery() {
    let global_events = SessionEvents::new();
    let hub = cst_server::session::events::MultiplexHub::new(global_events.clone());

    let sess_a = SessionEvents::new();
    let sess_b = SessionEvents::new();
    let sess_a_clone = sess_a.clone();
    let sess_b_clone = sess_b.clone();

    let resolver: cst_server::session::events::SessionEventsResolver =
        Arc::new(move |sid: &str| match sid {
            "sess-a" => Some(sess_a_clone.clone()),
            "sess-b" => Some(sess_b_clone.clone()),
            _ => None,
        });

    let caller = CallerIdentity::Web { cookie_epoch: 1 };
    let client_id = "worker-client-1";

    // 1. Subscribe to `["sess-a", "sess-b"]`
    let sub_list = hub
        .update_subscriptions(
            caller,
            client_id,
            cst_server::session::events::MultiplexSubscriptionUpdate {
                sessions: vec!["sess-a".to_owned(), "sess-b".to_owned()],
                last_event_ids: Default::default(),
            },
            &resolver,
        )
        .unwrap();
    assert_eq!(sub_list, vec!["sess-a".to_owned(), "sess-b".to_owned()]);
    assert_eq!(sess_a.active_subscriber_count(), 1);
    assert_eq!(sess_b.active_subscriber_count(), 1);

    // 2. Connect multiplex stream and emit interleaved events across global, sess-a, and sess-b
    let mut body = hub.connect(caller, client_id, None, CancellationToken::new());
    let g_seq = global_events.publish("state", &json!({"type": "settings_changed"}));
    let a_seq1 = sess_a.publish("session", &json!({"type": "agent_start"}));
    let b_seq1 = sess_b.publish(
        "queue",
        &json!({"version": 1, "paused": false, "items": []}),
    );

    // Read the emitted frames from `body` and capture the last frame's `id:` vector cursor
    use http_body_util::BodyExt;
    let mut frames_text = String::new();
    for _ in 0..4 {
        if let Some(Ok(frame)) = body.frame().await
            && let Ok(bytes) = frame.into_data()
        {
            frames_text.push_str(&String::from_utf8_lossy(&bytes));
        }
    }
    assert!(frames_text.contains("\"type\":\"stream_ready\""));

    let last_vector_id = frames_text
        .lines()
        .filter_map(|line| line.strip_prefix("id: "))
        .next_back()
        .expect("vector cursor id line")
        .to_owned();

    // Verify the single `id:` line contains accurate cursors for global, sess-a, and sess-b!
    let parsed_cursors =
        cst_server::session::events::MultiplexHub::parse_vector_cursor(&last_vector_id);
    assert_eq!(
        parsed_cursors.get("global"),
        Some(&(global_events.epoch().to_owned(), g_seq))
    );
    assert_eq!(
        parsed_cursors.get("sess-a"),
        Some(&(sess_a.epoch().to_owned(), a_seq1))
    );
    assert_eq!(
        parsed_cursors.get("sess-b"),
        Some(&(sess_b.epoch().to_owned(), b_seq1))
    );

    // 3. Dynamically change subscriptions from `[sess-a, sess-b]` to `[sess-b]` only,
    // verify `sess-a`'s LRU subscriber count drops to 0 while `sess-b` stays 1.
    let updated = hub
        .update_subscriptions(
            caller,
            client_id,
            cst_server::session::events::MultiplexSubscriptionUpdate {
                sessions: vec!["sess-b".to_owned()],
                last_event_ids: Default::default(),
            },
            &resolver,
        )
        .unwrap();
    assert_eq!(updated, vec!["sess-b".to_owned()]);
    assert_eq!(sess_a.active_subscriber_count(), 0);
    assert_eq!(sess_b.active_subscriber_count(), 1);

    let missing = hub.update_subscriptions(
        caller,
        client_id,
        cst_server::session::events::MultiplexSubscriptionUpdate {
            sessions: vec!["missing-session".to_owned()],
            ..Default::default()
        },
        &resolver,
    );
    assert!(missing.is_err());
    assert_eq!(sess_b.active_subscriber_count(), 1);

    // 4. Disconnect `body`, publish a new event on `sess-b` while disconnected,
    // then reconnect with `Last-Event-ID = last_vector_id`!
    drop(body);
    let b_seq2 = sess_b.publish("session", &json!({"type": "agent_end"}));

    let mut reconnected = hub.connect(
        caller,
        client_id,
        Some(&last_vector_id),
        CancellationToken::new(),
    );
    let mut replay_text = String::new();
    for _ in 0..2 {
        if let Some(Ok(frame)) = reconnected.frame().await
            && let Ok(bytes) = frame.into_data()
        {
            replay_text.push_str(&String::from_utf8_lossy(&bytes));
        }
    }
    // Reconnected stream must replay `b_seq2` AND report `subscribedSessions: ["sess-b"]` (not reverting to `[sess-a, sess-b]`)!
    assert!(replay_text.contains("\"sessionId\":\"sess-b\""));
    assert!(replay_text.contains("\"type\":\"agent_end\""));
    assert!(replay_text.contains("\"subscribedSessions\":[\"sess-b\"]"));
    assert_eq!(b_seq2, 2);
    assert_eq!(sess_a.active_subscriber_count(), 0);
    assert_eq!(sess_b.active_subscriber_count(), 1);

    // 5. Simulate server restart (fresh `MultiplexHub` with no prior `clientId` record):
    // Reconnecting returns `subscribedSessions: []` and targeted `reset` so client re-pushes `PUT .../subscriptions`.
    let fresh_hub = cst_server::session::events::MultiplexHub::new(SessionEvents::new());
    let mut after_restart = fresh_hub.connect(
        caller,
        client_id,
        Some(&last_vector_id),
        CancellationToken::new(),
    );
    let mut restart_text = String::new();
    for _ in 0..2 {
        if let Some(Ok(frame)) = after_restart.frame().await
            && let Ok(bytes) = frame.into_data()
        {
            restart_text.push_str(&String::from_utf8_lossy(&bytes));
        }
    }
    assert!(restart_text.contains("event: reset"));
    assert!(restart_text.contains("\"subscribedSessions\":[]"));
}

#[tokio::test]
async fn multiplex_subscriptions_pin_all_32_sessions_and_reject_missing_sources_atomically() {
    let fixture = ContractFixture::new();
    let server = fixture.start_server(true).await;
    let mut ids = Vec::new();
    for i in 0..32 {
        ids.push(
            server
                .state
                .pool
                .create_with_key(&format!("bulk-{i}"), None, None)
                .await
                .unwrap()
                .id
                .clone(),
        );
    }
    let client = authorized_browser(&server).await;
    let url = format!(
        "{}/api/events/stream/bulk-client/subscriptions",
        server.base_url()
    );
    let response = client
        .put(&url)
        .header("Origin", server.base_url())
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "bulk-subscribe")
        .json(&json!({ "sessions": ids }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), http::StatusCode::OK);
    let accepted: Value = response.json().await.unwrap();
    assert_eq!(accepted["subscribedSessions"].as_array().unwrap().len(), 32);
    for id in &ids {
        assert_eq!(
            server
                .state
                .pool
                .get_loaded(id)
                .await
                .unwrap()
                .events
                .active_subscriber_count(),
            1
        );
    }

    let state_resp: Value = client
        .get(format!("{}/api/state", server.base_url()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(state_resp["multiplexStream"], json!(true));
    let caps: Value = client
        .get(format!("{}/api/events/capabilities", server.base_url()))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(caps["multiplexStream"], json!(true));
    assert_eq!(caps["channelMode"], state_resp["channelMode"]);
    assert!(caps.get("sessions").is_none());

    let response = client
        .put(&url)
        .header("Origin", server.base_url())
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "missing-source")
        .json(&json!({ "sessions": [&ids[0], "missing-session"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), http::StatusCode::NOT_FOUND);
    let err_body: Value = response.json().await.unwrap();
    assert_eq!(err_body["error"]["code"], json!("session_not_found"));
    assert_eq!(err_body["error"]["sessionId"], json!("missing-session"));
    for id in &ids {
        assert_eq!(
            server
                .state
                .pool
                .get_loaded(id)
                .await
                .unwrap()
                .events
                .active_subscriber_count(),
            1
        );
    }
    let response = client
        .put(&url)
        .header("Origin", server.base_url())
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "bulk-unsubscribe")
        .json(&json!({ "sessions": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), http::StatusCode::OK);
    assert_eq!(server.state.pool.active_slot_count().await, 10);
    server.shutdown().await;
}

#[tokio::test]
async fn web_ticket_redemption_redirects_to_a_refreshable_url() {
    let fixture = ContractFixture::new();
    let server = fixture.start_server(false).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let opened: Value = client
        .post(format!("{}/api/app/web/open", server.base_url()))
        .bearer_auth(server.app_token())
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let url = opened["url"].as_str().unwrap();
    let response = client.get(url).send().await.unwrap();
    assert_eq!(response.status(), http::StatusCode::SEE_OTHER);
    let location = response
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(location, "/");
    let cookie = response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    for _ in 0..2 {
        let page = client
            .get(format!("{}{location}", server.base_url()))
            .header("Cookie", &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(page.status(), http::StatusCode::OK);
    }
    assert_eq!(
        client
            .get(url)
            .header("Cookie", cookie)
            .send()
            .await
            .unwrap()
            .status(),
        http::StatusCode::FORBIDDEN
    );
    server.shutdown().await;
}

async fn read_http_response_head(stream: &mut TcpStream) -> String {
    tokio::time::timeout(Duration::from_secs(2), async {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stream.read_u8().await.unwrap());
            assert!(head.len() < 16_384);
        }
        String::from_utf8(head).unwrap()
    })
    .await
    .expect("HTTP response headers must arrive")
}

#[tokio::test]
async fn revoked_web_requests_cannot_register_any_sse_stream_after_body_collection() {
    let fixture = ContractFixture::new();
    let server = fixture.start_server(false).await;
    let id = server
        .state
        .pool
        .create_with_key("late-sse-source", None, None)
        .await
        .unwrap()
        .id
        .clone();
    let client = reqwest::Client::new();
    for path in [
        "/api/events".to_owned(),
        format!("/api/sessions/{id}/events"),
        "/api/events/stream?clientId=late-client".to_owned(),
    ] {
        for reopen in [false, true] {
            let (_, ticket) = server.state.mode.open_web(server.port()).await.unwrap();
            let cookie = server.state.mode.redeem_ticket(&ticket).await.unwrap();
            let mut stream = TcpStream::connect(server.addr).await.unwrap();
            stream.write_all(format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nCookie: cst-web-session={cookie}\r\nExpect: 100-continue\r\nContent-Length: 1\r\n\r\n", server.port()).as_bytes()).await.unwrap();
            assert!(
                read_http_response_head(&mut stream)
                    .await
                    .starts_with("HTTP/1.1 100 Continue")
            );
            let response = client
                .post(format!("{}/api/app/web/close", server.base_url()))
                .bearer_auth(server.app_token())
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), http::StatusCode::OK);
            if reopen {
                server.state.mode.open_web(server.port()).await.unwrap();
            }
            stream.write_all(b"x").await.unwrap();
            let head = read_http_response_head(&mut stream).await;
            assert!(
                head.starts_with("HTTP/1.1 403 Forbidden"),
                "{path}, reopen={reopen}: {head}"
            );
        }
    }
    server.shutdown().await;
}

#[tokio::test]
async fn web_return_desktop_switches_mode_and_blocks_hosted_web_exit() {
    let fixture = ContractFixture::new();
    let server = fixture.start_server(false).await;
    let client = reqwest::Client::new();
    let (_, ticket) = server.state.mode.open_web(server.port()).await.unwrap();
    let cookie = server.state.mode.redeem_ticket(&ticket).await.unwrap();
    let origin = server.base_url();

    let state_body: Value = client
        .get(format!("{origin}/api/state"))
        .header(http::header::COOKIE, format!("cst-web-session={cookie}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(state_body["desktopAttached"], json!(true));
    assert_eq!(state_body["channelMode"], json!("web_active"));

    let exit_resp = client
        .post(format!("{origin}/api/lifecycle/exit"))
        .header(http::header::ORIGIN, &origin)
        .header("x-cst-web-request", "1")
        .header(http::header::COOKIE, format!("cst-web-session={cookie}"))
        .json(&json!({ "confirm": "stop" }))
        .send()
        .await
        .unwrap();
    assert_eq!(exit_resp.status(), http::StatusCode::CONFLICT);
    let exit_body: Value = exit_resp.json().await.unwrap();
    assert_eq!(exit_body["error"]["code"], json!("desktop_attached"));
    assert!(!server.state.mode.is_stopping());

    let return_resp = client
        .post(format!("{origin}/api/lifecycle/return-desktop"))
        .header(http::header::ORIGIN, &origin)
        .header("x-cst-web-request", "1")
        .header(http::header::COOKIE, format!("cst-web-session={cookie}"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(return_resp.status(), http::StatusCode::OK);
    let return_body: Value = return_resp.json().await.unwrap();
    assert_eq!(return_body["mode"], json!("app_active"));
    assert_eq!(return_body["returned"], json!(true));
    assert!(!server.state.mode.is_stopping());

    let after_state: Value = client
        .get(format!("{origin}/api/state"))
        .header(http::header::COOKIE, format!("cst-web-session={cookie}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after_state["stage"], json!("app_active"));
    assert_eq!(after_state["channelMode"], json!("app_active"));
    server.shutdown().await;

    let standalone_fixture = ContractFixture::new();
    let standalone = standalone_fixture.start_server(true).await;
    let standalone_origin = standalone.base_url();
    let standalone_state: Value = client
        .get(format!("{standalone_origin}/api/state"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(standalone_state["desktopAttached"], json!(false));

    let standalone_return = client
        .post(format!("{standalone_origin}/api/lifecycle/return-desktop"))
        .header(http::header::ORIGIN, &standalone_origin)
        .header("x-cst-web-request", "1")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(standalone_return.status(), http::StatusCode::CONFLICT);
    let standalone_err: Value = standalone_return.json().await.unwrap();
    assert_eq!(standalone_err["error"]["code"], json!("standalone_web"));
    standalone.shutdown().await;
}

#[tokio::test]
async fn accepted_mutations_and_duplicate_waiters_do_not_hold_channel_admission() {
    let fixture = ContractFixture::new();
    let server = fixture.start_server(false).await;
    let state = server.state.clone();
    let (started, started_rx) = tokio::sync::oneshot::channel();
    let (complete, complete_rx) = tokio::sync::oneshot::channel();
    let task_state = state.clone();
    let owner = tokio::spawn(async move {
        let mut headers = http::HeaderMap::new();
        headers.insert(
            "idempotency-key",
            "accepted-long-operation".parse().unwrap(),
        );
        task_state
            .write_once::<String, _, _>(
                CallerIdentity::App,
                "POST",
                "/api/models/refresh",
                &json!({}),
                Some(&headers),
                || async {
                    started.send(()).unwrap();
                    complete_rx.await.unwrap();
                    Ok(json!({"finished":true}))
                },
            )
            .await
    });
    started_rx.await.unwrap();
    let mut headers = http::HeaderMap::new();
    headers.insert(
        "idempotency-key",
        "accepted-long-operation".parse().unwrap(),
    );
    let body = json!({});
    let mut duplicate = Box::pin(state.write_once::<String, _, _>(
        CallerIdentity::App,
        "POST",
        "/api/models/refresh",
        &body,
        Some(&headers),
        || async { panic!("duplicate action must not run") },
    ));
    assert!(futures_util::poll!(duplicate.as_mut()).is_pending());
    tokio::time::timeout(Duration::from_secs(1), state.mode.open_web(server.port()))
        .await
        .expect("durably accepted work must not block a channel switch")
        .unwrap();
    assert!(!owner.is_finished());
    complete.send(()).unwrap();
    assert_eq!(owner.await.unwrap().unwrap(), json!({"finished":true}));
    assert_eq!(duplicate.await.unwrap(), json!({"finished":true}));
    server.shutdown().await;
}

#[tokio::test]
async fn mutation_failures_keep_typed_action_errors_and_settle_duplicate_waiters() {
    use cst_server::error::MutationError;
    use cst_server::session::receipts::ReceiptError;

    let fixture = ContractFixture::new();
    let server = fixture.start_server(false).await;
    let state = server.state.clone();
    let (started, started_rx) = tokio::sync::oneshot::channel();
    let (complete, complete_rx) = tokio::sync::oneshot::channel();
    let task_state = state.clone();
    let mut headers = http::HeaderMap::new();
    headers.insert("idempotency-key", "typed-action-error".parse().unwrap());
    let owner_headers = headers.clone();
    let owner = tokio::spawn(async move {
        task_state
            .write_once::<String, _, _>(
                CallerIdentity::App,
                "POST",
                "/api/test",
                &json!({}),
                Some(&owner_headers),
                || async {
                    started.send(()).unwrap();
                    complete_rx.await.unwrap();
                    Err("业务操作失败".to_owned())
                },
            )
            .await
    });
    started_rx.await.unwrap();
    let body = json!({});
    let mut duplicate = Box::pin(state.write_once::<String, _, _>(
        CallerIdentity::App,
        "POST",
        "/api/test",
        &body,
        Some(&headers),
        || async { panic!("failed actions must not run twice") },
    ));
    assert!(futures_util::poll!(duplicate.as_mut()).is_pending());
    complete.send(()).unwrap();
    assert!(
        matches!(owner.await.unwrap(), Err(MutationError::Action(error)) if error == "业务操作失败")
    );
    assert!(
        matches!(duplicate.await, Err(MutationError::Receipt(ReceiptError::Action(message))) if message == "操作执行失败")
    );
    server.shutdown().await;
}

#[tokio::test]
async fn mode_switch_does_not_wait_for_a_mutation_queued_on_the_session_lock() {
    let fixture = ContractFixture::new();
    let server = fixture.start_server(false).await;
    let state = &server.state;
    let held = state.locks.lock("session:queued-session").await;
    let mut headers = http::HeaderMap::new();
    headers.insert("idempotency-key", "queued-mutation".parse().unwrap());
    let body = json!({});
    let mut mutation = Box::pin(state.write_once_for_session::<String, _, _>(
        CallerIdentity::App,
        "PATCH",
        "/api/sessions/queued-session",
        &body,
        &headers,
        "queued-session",
        || async { panic!("mutation from the inactive channel must be rejected") },
    ));
    assert!(futures_util::poll!(mutation.as_mut()).is_pending());

    tokio::time::timeout(Duration::from_secs(1), state.mode.open_web(server.port()))
        .await
        .expect("queued mutation must not retain channel admission")
        .unwrap();
    drop(held);
    let error = tokio::time::timeout(Duration::from_secs(1), mutation)
        .await
        .expect("queued mutation must settle after the channel switch")
        .unwrap_err();
    assert!(matches!(
        error,
        cst_server::error::MutationError::Admission(cst_server::mode::ModeRejection::WebModeActive)
    ));
    assert!(
        state
            .pool
            .receipts
            .lookup::<Value>("queued-mutation")
            .await
            .unwrap()
            .is_none()
    );
    server.shutdown().await;
}

#[tokio::test]
async fn oversized_sse_replays_cancel_without_blocking_single_or_multiplex_streams() {
    use cst_server::session::events::{MultiplexHub, MultiplexSubscriptionUpdate};

    for scenario in ["single", "single-large", "multiplex", "subscriptions"] {
        let runtime = tokio::runtime::Handle::current();
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let _runtime = runtime.enter();
            let large = scenario == "single-large";
            let budget = if large { 8 * 1024 * 1024 } else { 1024 };
            let events = SessionEvents::with_limits(budget, Duration::from_secs(20));
            let text = "x".repeat(if large { 1024 * 1024 } else { 512 });
            for _ in 0..if large { 10 } else { 4 } {
                events.publish("session", &json!({ "text": text }));
            }
            let cancel = CancellationToken::new();
            let hub = MultiplexHub::with_limits(
                if scenario == "subscriptions" {
                    SessionEvents::new()
                } else {
                    events.clone()
                },
                budget,
                Duration::from_secs(20),
                Duration::from_millis(10),
            );
            let body = match scenario {
                "single" | "single-large" => events.subscribe_single(
                    CallerIdentity::App,
                    Some(&format!("{}:0", events.epoch())),
                    cancel.clone(),
                    None,
                ),
                "multiplex" => hub.connect(
                    CallerIdentity::App,
                    "replay-client",
                    Some(&format!("global:{}:0", events.epoch())),
                    cancel.clone(),
                ),
                _ => {
                    let body =
                        hub.connect(CallerIdentity::App, "replay-client", None, cancel.clone());
                    let source = events.clone();
                    let resolver: cst_server::session::events::SessionEventsResolver =
                        Arc::new(move |_| Some(source.clone()));
                    hub.update_subscriptions(
                        CallerIdentity::App,
                        "replay-client",
                        MultiplexSubscriptionUpdate {
                            sessions: vec!["replay-session".to_owned()],
                            last_event_ids: [(
                                "replay-session".to_owned(),
                                format!("{}:0", events.epoch()),
                            )]
                            .into(),
                        },
                        &resolver,
                    )
                    .unwrap();
                    body
                }
            };
            let result = (
                cancel.is_cancelled(),
                body.subscriber().is_overflowed(),
                body.subscriber().current_queued_bytes(),
            );
            drop(body);
            sender.send((result, events)).unwrap();
        });
        let (result, events) = receiver
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|_| panic!("{scenario} replay blocked on overflow"));
        assert_eq!(result, (true, true, 0), "{scenario}");
        worker.join().unwrap();
        tokio::time::timeout(Duration::from_secs(1), async {
            while events.active_subscriber_count() != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("overflowed multiplex slots must release their retained session pins");
    }
}

#[tokio::test]
async fn unconnected_multiplex_slot_expires_and_releases_session_pins() {
    use cst_server::session::events::{MultiplexHub, MultiplexSubscriptionUpdate};

    let global_events = SessionEvents::new();
    let session_events = SessionEvents::new();
    let hub = MultiplexHub::with_limits(
        global_events,
        8 * 1024 * 1024,
        Duration::from_secs(20),
        Duration::from_millis(40),
    );
    let source = session_events.clone();
    let resolver: cst_server::session::events::SessionEventsResolver =
        Arc::new(move |_| Some(source.clone()));

    hub.update_subscriptions(
        CallerIdentity::App,
        "never-connected-client",
        MultiplexSubscriptionUpdate {
            sessions: vec!["s1".to_owned()],
            last_event_ids: Default::default(),
        },
        &resolver,
    )
    .unwrap();
    assert_eq!(session_events.active_subscriber_count(), 1);

    tokio::time::timeout(Duration::from_secs(2), async {
        while session_events.active_subscriber_count() != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("unconnected multiplex slot must expire and release session pins");
}

#[tokio::test]
async fn session_snapshots_exports_and_fork_omit_system_messages_while_preserving_jsonl_and_tree() {
    use pi_ai::{SystemContent, SystemMessage, UserMessage};

    let fixture = ContractFixture::new();
    let server = fixture.start_server(true).await;
    let port = server.port();
    let host_header = format!("127.0.0.1:{port}");
    let origin_header = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();

    let create_res: Value = client
        .post(format!("{}/api/sessions", server.base_url()))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "create-sys-role-sess")
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let session_id = create_res["id"].as_str().unwrap().to_owned();
    let slot = server.state.pool.open_saved(&session_id).await.unwrap();

    // Populate initial system metadata, user + assistant + toolResult, mid-conversation system metadata,
    // second user + branch summary + orphan assistant.
    let (sys_init_id, u1_id, sys_mid_id, u2_id, session_file) = slot
        .session()
        .with_session_manager_mut(|sm| {
            let sys_init_id = sm.append_message(AgentMessage::System(SystemMessage {
                content: SystemContent::Text(String::new()),
                sections: Some(std::collections::BTreeMap::from([(
                    "append".to_owned(),
                    Some("INTERNAL_SYSTEM_PROMPT_PATCH".to_owned()),
                )])),
                tools_added: None,
                tools_removed: None,
                timestamp: 1_000,
            }))?;
            let mut u1 = UserMessage::new("首轮排障提问");
            u1.timestamp = 1_010;
            let u1_id = sm.append_message(AgentMessage::User(u1))?;

            let mut a1 = faux_assistant_message(
                vec![faux_tool_call(
                    "ls",
                    json!({"path": "."}).as_object().unwrap().clone(),
                    Some("tc-sys-1".to_owned()),
                )],
                Some(StopReason::ToolUse),
            );
            a1.timestamp = 1_020;
            sm.append_message(AgentMessage::Assistant(a1))?;

            sm.append_message(AgentMessage::ToolResult(ToolResultMessage {
                tool_call_id: "tc-sys-1".to_owned(),
                tool_name: "ls".to_owned(),
                content: vec![UserContentBlock::Text(TextContent {
                    text: "ok".to_owned(),
                    text_signature: None,
                })],
                details: None,
                is_error: false,
                timestamp: 1_030,
                usage: None,
                nested_calls: None,
                duration_ms: Some(5),
            }))?;

            let sys_mid_id = sm.append_message(AgentMessage::System(SystemMessage {
                content: SystemContent::Text(String::new()),
                sections: Some(std::collections::BTreeMap::from([(
                    "tools".to_owned(),
                    Some("MID_CONVO_TOOL_LOADOUT".to_owned()),
                )])),
                tools_added: None,
                tools_removed: None,
                timestamp: 1_040,
            }))?;

            let mut u2 = UserMessage::new("次轮排障提问");
            u2.timestamp = 1_050;
            let u2_id = sm.append_message(AgentMessage::User(u2))?;

            let _bs_id = sm.branch_with_summary(Some(&u2_id), "分支总结正文", None, None, None)?;

            let mut orphan_asst = faux_assistant_message(Vec::new(), Some(StopReason::Aborted));
            orphan_asst.timestamp = 1_070;
            sm.append_message(AgentMessage::Assistant(orphan_asst))?;

            let file = sm
                .get_session_file()
                .expect("flushed session file")
                .to_path_buf();
            Ok((sys_init_id, u1_id, sys_mid_id, u2_id, file))
        })
        .unwrap();

    // Close and reload the session from disk so `session.state().messages` is hydrated from the
    // persisted JSONL projection (which contains `AgentMessage::System`), verifying `messages` filtering too.
    drop(slot);
    server.shutdown().await;
    let server = fixture.start_server(true).await;
    let port = server.port();
    let host_header = format!("127.0.0.1:{port}");
    let origin_header = format!("http://127.0.0.1:{port}");
    let raw_jsonl = fs::read_to_string(&session_file).unwrap();
    assert_eq!(
        raw_jsonl.matches("\"role\":\"system\"").count(),
        2,
        "JSONL persistence must retain both initial and mid-conversation system entries"
    );

    let snap_res: Value = client
        .get(format!("{}/api/sessions/{session_id}", server.base_url()))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let snap_messages = snap_res["messages"].as_array().unwrap();
    let message_roles: Vec<&str> = snap_messages
        .iter()
        .map(|m| m["role"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(
        message_roles,
        vec![
            "user",
            "assistant",
            "toolResult",
            "user",
            "branchSummary",
            "assistant",
        ],
        "GET /api/sessions/:id messages must exclude system while preserving branchSummary and visible messages"
    );

    let snap_entries = snap_res["entries"].as_array().unwrap();
    let entry_roles: Vec<&str> = snap_entries
        .iter()
        .map(|e| e["message"]["role"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(
        entry_roles,
        vec![
            "user",
            "assistant",
            "toolResult",
            "user",
            "branchSummary",
            "assistant",
        ],
        "GET /api/sessions/:id entries must exclude system messages while keeping user, assistant, toolResult, branchSummary, and orphan assistant"
    );
    assert_eq!(snap_entries[0]["id"].as_str(), Some(u1_id.as_str()));
    assert_eq!(
        snap_entries[0]["parentId"].as_str(),
        Some(sys_init_id.as_str())
    );
    assert_eq!(snap_entries[3]["id"].as_str(), Some(u2_id.as_str()));
    assert_eq!(
        snap_entries[3]["parentId"].as_str(),
        Some(sys_mid_id.as_str())
    );

    // Export preview snapshot must likewise exclude system entries and internal system prompt strings.
    let preview_res: Value = client
        .post(format!(
            "{}/api/sessions/{session_id}/exports/preview",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "preview-sys-role")
        .json(&json!({
            "format": "html",
            "theme": "light",
            "includeThinking": true,
            "includeTools": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let preview_str = serde_json::to_string(&preview_res).unwrap();
    assert!(!preview_str.contains("\"role\":\"system\""));
    assert!(!preview_str.contains("INTERNAL_SYSTEM_PROMPT_PATCH"));
    assert!(!preview_str.contains("MID_CONVO_TOOL_LOADOUT"));

    // Tree endpoint must retain raw SessionEntry nodes so parentId chains and fork targets never break.
    let tree_res: Value = client
        .get(format!(
            "{}/api/sessions/{session_id}/tree",
            server.base_url()
        ))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(tree_res["tree"].is_array());
    assert!(tree_res.get("entries").is_none());
    let tree_str = serde_json::to_string(&tree_res).unwrap();
    assert!(tree_str.contains(&sys_init_id));
    assert!(tree_str.contains(&sys_mid_id));

    let flat_tree: Value = client
        .get(format!(
            "{}/api/sessions/{session_id}/tree?format=flat",
            server.base_url()
        ))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(flat_tree.get("tree").is_none());
    assert_eq!(flat_tree["leafId"], tree_res["leafId"]);
    let entries = flat_tree["entries"].as_array().unwrap();
    assert!(
        entries
            .iter()
            .any(|node| node["entry"]["id"] == sys_init_id)
    );
    assert!(entries.iter().any(|node| node["entry"]["id"] == sys_mid_id));
    assert!(entries.iter().all(|node| node.get("children").is_none()));

    // Forking at u2's parentId (`sys_mid_id`) and u1's parentId (`sys_init_id`) must both succeed cleanly!
    for (idx, fork_target) in [(&sys_mid_id, 1usize), (&sys_init_id, 0usize)]
        .into_iter()
        .enumerate()
    {
        let fork_resp = client
            .post(format!(
                "{}/api/sessions/{session_id}/fork",
                server.base_url()
            ))
            .header("Host", &host_header)
            .header("Origin", &origin_header)
            .header("X-CST-Web-Request", "1")
            .header("Idempotency-Key", format!("fork-sys-{idx}"))
            .json(&json!({ "entryId": fork_target.0 }))
            .send()
            .await
            .unwrap();
        assert_eq!(fork_resp.status(), 201);
        let fork_json: Value = fork_resp.json().await.unwrap();
        let forked_id = fork_json["id"].as_str().unwrap();
        let forked_snap: Value = client
            .get(format!("{}/api/sessions/{forked_id}", server.base_url()))
            .header("Host", &host_header)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let user_count = forked_snap["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["message"]["role"].as_str() == Some("user"))
            .count();
        assert_eq!(user_count, fork_target.1);
        assert!(
            forked_snap["entries"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e["message"]["role"].as_str() != Some("system"))
        );
    }

    server.shutdown().await;
}

#[tokio::test]
async fn browser_sse_single_and_multiplex_streams_filter_system_messages_across_all_event_types() {
    use futures_util::StreamExt;
    use pi_ai::{SystemContent, SystemMessage};
    use tokio::net::TcpListener;

    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_port = mock_listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = mock_listener.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let _ = socket.readable().await;
                let _ = socket.read(&mut buf).await;
                let sse_body = concat!(
                    "data: {\"id\":\"cmpl-1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"已完成核查。\"},\"finish_reason\":null}]}\n\n",
                    "data: {\"id\":\"cmpl-1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":6,\"total_tokens\":18}}\n\n",
                    "data: [DONE]\n\n"
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                    sse_body.len(),
                    sse_body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            });
        }
    });

    let fixture = ContractFixture::new();
    let config_dir = fixture.root.0.join("data/config");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(
        config_dir.join("models.json"),
        serde_json::to_string_pretty(&json!({
            "providers": {
                "mock-sse": {
                    "baseUrl": format!("http://127.0.0.1:{mock_port}/v1"),
                    "apiKey": "sk-mock-sse",
                    "api": "openai-completions",
                    "models": [{
                        "id": "mock-chat",
                        "name": "Mock Chat",
                        "reasoning": false,
                        "input": ["text"],
                        "contextWindow": 128000,
                        "maxTokens": 4096
                    }]
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let server = fixture.start_server(true).await;
    let port = server.port();
    let host_header = format!("127.0.0.1:{port}");
    let origin_header = format!("http://127.0.0.1:{port}");
    let client = authorized_browser(&server).await;

    let create_res: Value = client
        .post(format!("{}/api/sessions", server.base_url()))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "create-sse-sys-filter")
        .json(&json!({ "provider": "mock-sse", "modelId": "mock-chat" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let session_id = create_res["id"].as_str().unwrap().to_owned();

    // Open single-session SSE stream
    let single_resp = client
        .get(format!(
            "{}/api/sessions/{session_id}/events",
            server.base_url()
        ))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap();
    assert_eq!(single_resp.status(), 200);
    let mut single_stream = single_resp.bytes_stream();

    // Open multiplex SSE stream and wait for stream_ready before subscribing
    let mux_resp = client
        .get(format!(
            "{}/api/events/stream?clientId=mux-sys-filter",
            server.base_url()
        ))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap();
    assert_eq!(mux_resp.status(), 200);
    let mut mux_stream = mux_resp.bytes_stream();

    let mut mux_raw = String::new();
    while !mux_raw.contains("\"stream_ready\"") {
        let chunk = tokio::time::timeout(Duration::from_secs(3), mux_stream.next())
            .await
            .expect("multiplex stream_ready timeout")
            .unwrap()
            .unwrap();
        mux_raw.push_str(&String::from_utf8_lossy(&chunk));
    }

    let sub_resp = client
        .put(format!(
            "{}/api/events/stream/mux-sys-filter/subscriptions",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "sub-mux-sys-filter")
        .json(&json!({
            "sessions": [&session_id],
            "lastEventIds": {}
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(sub_resp.status(), 200);

    // Turn 1: triggers initial SystemMessage append + EntryAppended + AgentEnd on a fresh session
    let send1 = client
        .post(format!(
            "{}/api/sessions/{session_id}/messages",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "send-sse-sys-1")
        .json(&json!({
            "id": "msg-sse-1",
            "text": "首轮排障消息",
            "delivery": "queue"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(send1.status(), 202);

    let mut single_raw = String::new();
    while !single_raw.contains("\"type\":\"agent_end\"") {
        let chunk = tokio::time::timeout(Duration::from_secs(5), single_stream.next())
            .await
            .expect("single stream turn 1 agent_end timeout")
            .unwrap()
            .unwrap();
        single_raw.push_str(&String::from_utf8_lossy(&chunk));
    }
    while !mux_raw.contains("\"type\":\"agent_end\"") {
        let chunk = tokio::time::timeout(Duration::from_secs(5), mux_stream.next())
            .await
            .expect("multiplex stream turn 1 agent_end timeout")
            .unwrap()
            .unwrap();
        mux_raw.push_str(&String::from_utf8_lossy(&chunk));
    }

    // Simulate mid-session system metadata patch + Turn 2
    let slot = server.state.pool.open_saved(&session_id).await.unwrap();
    let session_file = slot
        .session()
        .with_session_manager_mut(|sm| {
            sm.append_message(AgentMessage::System(SystemMessage {
                content: SystemContent::Text(String::new()),
                sections: Some(std::collections::BTreeMap::from([(
                    "tools".to_owned(),
                    Some("MID_SESSION_TOOL_PATCH_SECRET".to_owned()),
                )])),
                tools_added: Some(vec![pi_ai::Tool {
                    name: "sys".to_owned(),
                    description: "MID_SESSION_TOOL_DESC_SECRET".to_owned(),
                    parameters: json!({"type": "object"}),
                    constrained_sampling: None,
                }]),
                tools_removed: None,
                timestamp: now_ms(),
            }))?;
            Ok(sm.get_session_file().unwrap().to_path_buf())
        })
        .unwrap();

    let send2 = client
        .post(format!(
            "{}/api/sessions/{session_id}/messages",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "send-sse-sys-2")
        .json(&json!({
            "id": "msg-sse-2",
            "text": "次轮排障消息",
            "delivery": "queue"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(send2.status(), 202);

    while single_raw.matches("\"type\":\"agent_end\"").count() < 2 {
        let chunk = tokio::time::timeout(Duration::from_secs(5), single_stream.next())
            .await
            .expect("single stream turn 2 agent_end timeout")
            .unwrap()
            .unwrap();
        single_raw.push_str(&String::from_utf8_lossy(&chunk));
    }
    while mux_raw.matches("\"type\":\"agent_end\"").count() < 2 {
        let chunk = tokio::time::timeout(Duration::from_secs(5), mux_stream.next())
            .await
            .expect("multiplex stream turn 2 agent_end timeout")
            .unwrap()
            .unwrap();
        mux_raw.push_str(&String::from_utf8_lossy(&chunk));
    }

    let disk_jsonl = fs::read_to_string(&session_file).unwrap();
    assert!(
        disk_jsonl.matches("\"role\":\"system\"").count() >= 2,
        "disk JSONL must retain initial and mid-session system entries"
    );

    for (label, raw) in [("single", &single_raw), ("multiplex", &mux_raw)] {
        assert!(
            !raw.contains("\"role\":\"system\""),
            "{label} SSE stream must never leak role=system in any event payload"
        );
        assert!(
            !raw.contains("CST Pilot 固定诊断规则"),
            "{label} SSE stream must never leak system prompt sections"
        );
        assert!(
            !raw.contains("MID_SESSION_TOOL_PATCH_SECRET")
                && !raw.contains("MID_SESSION_TOOL_DESC_SECRET"),
            "{label} SSE stream must never leak mid-session system patch sections or tool definitions"
        );
        assert!(
            raw.contains("\"clientMessageId\":\"msg-sse-1\"")
                && raw.contains("\"clientMessageId\":\"msg-sse-2\""),
            "{label} SSE stream must deliver decorated user messages for both turns"
        );

        let mut saw_entry_appended_user = false;
        let mut saw_entry_appended_assistant = false;
        let mut agent_end_count = 0usize;

        for line in raw.lines() {
            let Some(json_str) = line.strip_prefix("data: ") else {
                continue;
            };
            let Ok(val) = serde_json::from_str::<Value>(json_str) else {
                continue;
            };
            let payload = val.get("event").unwrap_or(&val);
            match payload.get("type").and_then(Value::as_str) {
                Some("entry_appended") => {
                    let role = payload
                        .pointer("/entry/message/role")
                        .and_then(Value::as_str);
                    assert_ne!(
                        role,
                        Some("system"),
                        "{label} entry_appended must omit system messages"
                    );
                    if role == Some("user") {
                        saw_entry_appended_user = true;
                        assert!(
                            payload
                                .pointer("/entry/message/clientMessageId")
                                .and_then(Value::as_str)
                                .is_some(),
                            "{label} entry_appended user message must carry clientMessageId"
                        );
                    }
                    if role == Some("assistant") {
                        saw_entry_appended_assistant = true;
                    }
                }
                Some("agent_end") => {
                    agent_end_count += 1;
                    let msgs = payload
                        .get("messages")
                        .and_then(Value::as_array)
                        .expect("agent_end must include messages array");
                    assert!(
                        !msgs.is_empty(),
                        "{label} agent_end messages must retain visible turn messages"
                    );
                    for m in msgs {
                        let role = m.get("role").and_then(Value::as_str).unwrap_or("");
                        assert!(
                            matches!(role, "user" | "assistant" | "toolResult" | "branchSummary"),
                            "{label} agent_end message had unexpected role: {role}"
                        );
                    }
                }
                _ => {}
            }
        }

        assert!(
            saw_entry_appended_user,
            "{label} must emit user entry_appended"
        );
        assert!(
            saw_entry_appended_assistant,
            "{label} must emit assistant entry_appended"
        );
        assert_eq!(
            agent_end_count, 2,
            "{label} must emit both agent_end events"
        );
    }

    drop(slot);
    server.shutdown().await;
}

#[tokio::test]
async fn state_commands_hide_pwsh_on_disabled_or_invalid_config() {
    let fixture = ContractFixture::new();
    let server = fixture.start_server(true).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let config_dir = Kit::new(&fixture.root.0).unwrap().config_dir();
    fs::create_dir_all(&config_dir).unwrap();
    let settings = config_dir.join("settings.json");
    for config in [r#"{"pwsh":{"enabled":false}}"#, r#"{"pwsh":"invalid"}"#] {
        std::fs::write(&settings, config).unwrap();
        let state: Value = client
            .get(format!("{}/api/state", server.base_url()))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let commands = state["commands"].as_array().unwrap();
        assert!(!commands.contains(&json!("/skill:pwsh")));
        assert!(commands.contains(&json!("/skill:sys")));
    }
    server.shutdown().await;
}

#[tokio::test]
async fn create_session_distinguishes_omitted_fields_from_explicit_null_and_state_commands_match_skills()
 {
    let fixture = ContractFixture::new();
    let server = fixture.start_server(true).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let host_header = format!("127.0.0.1:{}", server.port());
    let origin_header = format!("http://127.0.0.1:{}", server.port());

    // 1. `/api/state` commands are dynamically derived from `cst_kit::SKILL_NAMES`.
    let state_json: Value = client
        .get(format!("{}/api/state", server.base_url()))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        state_json["commands"],
        json!([
            "/shell",
            "/compact",
            "/fork",
            "/tree",
            "/skill:bitlocker",
            "/skill:codemode",
            "/skill:disk",
            "/skill:driver",
            "/skill:eventlog",
            "/skill:files",
            "/skill:ls",
            "/skill:pwsh",
            "/skill:runbook",
            "/skill:startup",
            "/skill:sys",
            "/skill:web-search",
        ])
    );

    // 2. Explicit `null` fields, non-object bodies, and mismatched pairs are strictly rejected with `400 invalid_request`.
    for (idx, bad_body) in [
        json!([]),
        json!({ "provider": null }),
        json!({ "provider": null, "modelId": null }),
        json!({ "thinkingLevel": null }),
        json!({ "provider": "deepseek" }),
        json!({ "modelId": "deepseek-flash" }),
        json!({ "unexpected": true }),
    ]
    .into_iter()
    .enumerate()
    {
        let resp = client
            .post(format!("{}/api/sessions", server.base_url()))
            .header("Host", &host_header)
            .header("Origin", &origin_header)
            .header("X-CST-Web-Request", "1")
            .header("Idempotency-Key", format!("bad-create-{idx}"))
            .json(&bad_body)
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status().as_u16(),
            400,
            "body {bad_body} should be rejected"
        );
        let err_json: Value = resp.json().await.unwrap();
        assert_eq!(err_json["error"]["code"], "invalid_request");
        assert_eq!(err_json["error"]["message"], "请求的新会话配置无效");
    }

    // 3. Omitted optional fields (`{}`) succeed with `201 Created`.
    let ok_resp = client
        .post(format!("{}/api/sessions", server.base_url()))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "ok-create-omitted")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_resp.status().as_u16(), 201);
    let ok_json: Value = ok_resp.json().await.unwrap();
    assert!(ok_json["id"].as_str().is_some());

    // 4. Interactive `api-key/start` with `baseUrl` waits for secret without blocking custom provider config writes.
    let start_resp = client
        .post(format!(
            "{}/api/auth/deepseek/api-key/start",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "deepseek-interactive-start")
        .json(&json!({ "baseUrl": "https://api.deepseek.com/v1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(start_resp.status().as_u16(), 202);
    let start_json: Value = start_resp.json().await.unwrap();
    assert_eq!(start_json["state"], "pending");
    assert!(start_json["prompt"]["id"].as_str().is_some());

    let custom_resp = tokio::time::timeout(
        Duration::from_secs(3),
        client
            .post(format!("{}/api/auth/custom", server.base_url()))
            .header("Host", &host_header)
            .header("Origin", &origin_header)
            .header("X-CST-Web-Request", "1")
            .header("Idempotency-Key", "custom-save-while-prompt-open")
            .json(&json!({
                "id": "team-gw",
                "name": "Team Gateway",
                "baseUrl": "https://gw.example.com/v1",
                "api": "openai-completions",
                "apiKey": "sk-team-secret",
                "models": [{
                    "id": "m1",
                    "name": "Model 1",
                    "contextWindow": 64000,
                    "maxTokens": 8192,
                    "reasoning": false,
                    "image": false
                }]
            }))
            .send(),
    )
    .await
    .expect("custom provider save must not block on interactive api-key prompt")
    .unwrap();
    assert_eq!(custom_resp.status().as_u16(), 200);

    // 5. Even after answering the interactive prompt so the background login task enters the
    //    `auth-config:all` wait queue, a concurrent `PUT /api/auth/deepseek/api-key` with `baseUrl`
    //    cancels the waiting flow immediately without deadlocking behind `auth-config:all`.
    let held_cfg = server.state.locks.lock("auth-config:all").await;
    let flow_id = start_json["flowId"].as_str().unwrap().to_owned();
    let prompt_id = start_json["prompt"]["id"].as_str().unwrap().to_owned();
    let respond_resp = client
        .post(format!(
            "{}/api/auth/deepseek/api-key/respond",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "deepseek-interactive-respond")
        .json(&json!({
            "flowId": flow_id,
            "promptId": prompt_id,
            "value": "sk-old-interactive-key"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(respond_resp.status().as_u16(), 200);
    // Give the spawned task a moment to park on `st.locks.lock("auth-config:all")`.
    tokio::time::sleep(Duration::from_millis(40)).await;

    let put_client = client.clone();
    let put_url = format!("{}/api/auth/deepseek/api-key", server.base_url());
    let put_host = host_header.clone();
    let put_origin = origin_header.clone();
    let put_handle = tokio::spawn(async move {
        put_client
            .put(put_url)
            .header("Host", put_host)
            .header("Origin", put_origin)
            .header("X-CST-Web-Request", "1")
            .header("Idempotency-Key", "deepseek-put-override")
            .json(&json!({
                "key": "sk-new-override-key",
                "baseUrl": "https://api.deepseek.com/v1"
            }))
            .send()
            .await
            .unwrap()
    });

    // While `held_cfg` is STILL held, `PUT` must cancel the parked flow via `cancel_and_wait` without deadlocking!
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let st_json: Value = client
                .get(format!(
                    "{}/api/auth/deepseek/api-key/status",
                    server.base_url()
                ))
                .header("Host", &host_header)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            if st_json["state"] == "cancelled" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("PUT must cancel interactive flow waiting on auth-config:all before acquiring auth-config:all");

    drop(held_cfg);
    let put_resp = tokio::time::timeout(Duration::from_secs(3), put_handle)
        .await
        .expect("PUT must finish promptly once auth-config:all is released")
        .unwrap();
    assert_eq!(put_resp.status().as_u16(), 200);

    // 6. Pi 1.6.0 服务商契约校验：隐藏 typesafe、禁止 Codex/Copilot 交互式密钥登录、支持 Cloudflare 多字段 PUT 与密钥轮换
    let list_json: Value = client
        .get(format!("{}/api/auth", server.base_url()))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let provs = list_json["providers"].as_array().unwrap();
    assert!(!provs.iter().any(|p| p["id"] == "typesafe"));
    let codex_row = provs.iter().find(|p| p["id"] == "openai-codex").unwrap();
    assert_eq!(codex_row["supportsApiKey"], false);
    assert_eq!(codex_row["supportsOAuth"], true);
    let copilot_row = provs.iter().find(|p| p["id"] == "github-copilot").unwrap();
    assert_eq!(copilot_row["supportsApiKey"], false);
    assert_eq!(copilot_row["supportsOAuth"], true);

    for blocked in ["openai-codex", "github-copilot"] {
        let resp = client
            .put(format!("{}/api/auth/{blocked}/api-key", server.base_url()))
            .header("Host", &host_header)
            .header("Origin", &origin_header)
            .header("X-CST-Web-Request", "1")
            .header("Idempotency-Key", format!("blocked-{blocked}"))
            .json(&json!({ "key": "should-fail" }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 400);
    }

    let missing_acc = client
        .put(format!(
            "{}/api/auth/cloudflare-workers-ai/api-key",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "cf-workers-missing-acc")
        .json(&json!({ "key": "cf-tok-1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_acc.status().as_u16(), 400);

    let ok_workers = client
        .put(format!(
            "{}/api/auth/cloudflare-workers-ai/api-key",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "cf-workers-ok")
        .json(&json!({ "key": "cf-tok-1", "accountId": "acc_srv_01" }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_workers.status().as_u16(), 200);

    let rotate_workers = client
        .put(format!(
            "{}/api/auth/cloudflare-workers-ai/api-key",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "cf-workers-rotate")
        .json(&json!({ "key": "cf-tok-2" }))
        .send()
        .await
        .unwrap();
    assert_eq!(rotate_workers.status().as_u16(), 200);

    let ok_gateway = client
        .put(format!(
            "{}/api/auth/cloudflare-ai-gateway/api-key",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "cf-gateway-ok")
        .json(&json!({
            "key": "cf-gw-tok",
            "accountId": "acc_gw_01",
            "gatewayId": "gw_main_01"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_gateway.status().as_u16(), 200);

    let list_after: Value = client
        .get(format!("{}/api/auth", server.base_url()))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let provs_after = list_after["providers"].as_array().unwrap();
    for cf_id in ["cloudflare-workers-ai", "cloudflare-ai-gateway"] {
        let row = provs_after.iter().find(|p| p["id"] == cf_id).unwrap();
        assert_eq!(row["configured"], true, "{cf_id} must report configured");
        assert_eq!(row["endpointMode"], "cloudflare_template");
        assert_eq!(row["credentialSource"], "stored");
    }
    let gw_row = provs_after
        .iter()
        .find(|p| p["id"] == "cloudflare-ai-gateway")
        .unwrap();
    assert_eq!(gw_row["cloudflareAccountId"], "acc_gw_01");
    assert_eq!(gw_row["cloudflareGatewayId"], "gw_main_01");
    assert_eq!(
        gw_row["endpointSummary"],
        "gateway.ai.cloudflare.com/v1/acc_gw_01/gw_main_01/*"
    );

    // 7. 五类服务地址分型契约与 PATCH /api/auth/<provider>/endpoint 独立地址保存/恢复默认
    let ds_row = provs_after.iter().find(|p| p["id"] == "deepseek").unwrap();
    assert_eq!(ds_row["endpointMode"], "single");
    assert_eq!(ds_row["defaultBaseUrl"], "https://api.deepseek.com");
    let oc_go_row = provs_after
        .iter()
        .find(|p| p["id"] == "opencode-go")
        .unwrap();
    assert_eq!(oc_go_row["endpointMode"], "multi_endpoint");
    assert_eq!(oc_go_row["endpointSummary"], "opencode.ai/inference/go/*");
    assert_eq!(codex_row["endpointMode"], "managed_oauth");
    assert_eq!(codex_row["endpointSummary"], "chatgpt.com/backend-api");
    let copilot_after = provs_after
        .iter()
        .find(|p| p["id"] == "github-copilot")
        .unwrap();
    assert_eq!(copilot_after["endpointMode"], "managed_oauth");
    assert_eq!(copilot_after["defaultBaseUrl"], Value::Null);
    assert_eq!(
        copilot_after["endpointSummary"],
        "api.individual.githubcopilot.com"
    );
    let cstoa_after = provs_after.iter().find(|p| p["id"] == "cstoa").unwrap();
    assert_eq!(cstoa_after["endpointMode"], "managed_oauth");

    // 多协议、模板与托管授权服务禁止写入单地址覆写
    for reject_ep in [
        "opencode-go",
        "openrouter",
        "cloudflare-workers-ai",
        "openai-codex",
        "github-copilot",
        "cstoa",
    ] {
        let bad_patch = client
            .patch(format!(
                "{}/api/auth/{reject_ep}/endpoint",
                server.base_url()
            ))
            .header("Host", &host_header)
            .header("Origin", &origin_header)
            .header("X-CST-Web-Request", "1")
            .header("Idempotency-Key", format!("bad-ep-{reject_ep}"))
            .json(&json!({ "baseUrl": "https://proxy.example.com/v1" }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_patch.status().as_u16(), 400);
    }

    // 单地址服务配置默认地址（带尾斜杠）时归一化为 Null，保存自定义地址与恢复默认同时清理 models[*].baseUrl
    fs::create_dir_all(fixture.root.0.join("data/config")).unwrap();
    fs::write(
        fixture.root.0.join("data/config/models.json"),
        serde_json::to_vec(&json!({
            "providers": {
                "deepseek": {
                    "baseUrl": "https://api.deepseek.com/",
                    "models": [
                        {
                            "id": "deepseek-chat",
                            "baseUrl": "https://stale-model-proxy.example.com/v1"
                        }
                    ]
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let refresh_ep = client
        .post(format!("{}/api/models/refresh", server.base_url()))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "refresh-ep-models")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(refresh_ep.status().as_u16(), 200);

    let list_ep: Value = client
        .get(format!("{}/api/auth", server.base_url()))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ds_ep = list_ep["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "deepseek")
        .unwrap();
    assert_eq!(ds_ep["configuredBaseUrl"], Value::Null);

    let set_ds_ep = client
        .patch(format!("{}/api/auth/deepseek/endpoint", server.base_url()))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "set-ds-ep")
        .json(&json!({ "baseUrl": "https://ds-proxy.example.com/v1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(set_ds_ep.status().as_u16(), 200);
    let set_ds_json: Value = set_ds_ep.json().await.unwrap();
    assert_eq!(
        set_ds_json["configuredBaseUrl"],
        "https://ds-proxy.example.com/v1"
    );

    let reset_ds_ep = client
        .patch(format!("{}/api/auth/deepseek/endpoint", server.base_url()))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "reset-ds-ep")
        .json(&json!({ "baseUrl": "https://api.deepseek.com/" }))
        .send()
        .await
        .unwrap();
    assert_eq!(reset_ds_ep.status().as_u16(), 200);
    let reset_ds_json: Value = reset_ds_ep.json().await.unwrap();
    assert_eq!(reset_ds_json["configuredBaseUrl"], Value::Null);

    server.shutdown().await;
}

#[cfg(windows)]
#[tokio::test]
async fn interactive_runbook_run_cancel_confirm_blocked_concurrency_and_hook() {
    let fixture = ContractFixture::new();
    crate::common::stage_pwsh_runtime(&fixture.root.0);
    let server = fixture.start_server(true).await;
    let client = reqwest::Client::new();
    let host_header = format!("127.0.0.1:{}", server.addr.port());
    let origin_header = format!("http://{host_header}");

    let created: Value = client
        .post(format!("{}/api/sessions", server.base_url()))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "rb-run-create-session")
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let session_id = created["id"].as_str().unwrap().to_owned();

    let store = cst_kit::runbook::RunbookStore::new(&fixture.root.0).unwrap();
    let planned = store
        .plan(
            cst_kit::runbook::model::PlanInput {
                title: "交互执行测试清单".into(),
                level: cst_kit::runbook::model::Level::Safe,
                items: vec![
                    cst_kit::runbook::model::RunbookItem {
                        summary: "输出中文测试".into(),
                        command: r#"Write-Output "中文交互运行成功""#.into(),
                        shell: cst_kit::runbook::model::Shell::Powershell,
                        admin: false,
                    },
                    cst_kit::runbook::model::RunbookItem {
                        summary: "清理临时目录（需确认）".into(),
                        command: r#"Remove-Item -Path "$env:TEMP\__cst_nonexistent_test_file__" -Force -ErrorAction Ignore"#.into(),
                        shell: cst_kit::runbook::model::Shell::Powershell,
                        admin: false,
                    },
                    cst_kit::runbook::model::RunbookItem {
                        summary: "长时等待用于取消与并发测试".into(),
                        command: "Start-Sleep -Seconds 25".into(),
                        shell: cst_kit::runbook::model::Shell::Powershell,
                        admin: false,
                    },
                ],
                export: false,
            },
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
    let mut planned = planned;
    // Append a legacy historical `cmd` step directly into the stored session snapshot
    // to verify historical copy-only replay still rejects card execution.
    planned["runbook"]["commands"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "summary": "cmd 仅复制步骤",
            "command": "ipconfig /flushdns",
            "shell": "cmd",
            "admin": false,
        }));

    let slot = server.state.pool.open_saved(&session_id).await.unwrap();
    let entry_id = slot
        .session()
        .with_session_manager_mut(|sm| {
            sm.append_message(AgentMessage::User(pi_ai::UserMessage {
                content: pi_ai::UserContent::Text("生成测试用命令清单".into()),
                timestamp: now_ms(),
            }))?;
            let msg = faux_assistant_message(
                vec![faux_tool_call(
                    "runbook",
                    json!({"title": "交互执行测试清单"})
                        .as_object()
                        .unwrap()
                        .clone(),
                    Some("tc-rb-exec".to_owned()),
                )],
                Some(StopReason::ToolUse),
            );
            let eid = sm.append_message(AgentMessage::Assistant(msg)).unwrap();
            sm.append_message(AgentMessage::ToolResult(ToolResultMessage {
                tool_call_id: "tc-rb-exec".to_owned(),
                tool_name: "runbook".to_owned(),
                content: vec![UserContentBlock::Text(TextContent::new("{}"))],
                details: Some(planned.clone()),
                is_error: false,
                timestamp: now_ms(),
                usage: None,
                nested_calls: None,
                duration_ms: Some(4),
            }))
            .unwrap();
            Ok(eid)
        })
        .unwrap();

    let snap0: Value = client
        .get(format!("{}/api/sessions/{session_id}", server.base_url()))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(snap0["runbookExecAvailable"], true);
    let rb_tr = snap0["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|e| {
            let m = &e["message"];
            (m["role"] == "toolResult" && m["toolCallId"] == "tc-rb-exec")
                .then(|| &m["details"]["runbook"])
        })
        .expect("runbook tool result in snapshot");
    assert_eq!(rb_tr["machineMatched"], true);
    let policies = rb_tr["stepPolicies"].as_array().unwrap();
    assert_eq!(policies.len(), 4);
    assert_eq!(policies[0]["executable"], true);
    assert_eq!(policies[0]["requiresConfirm"], false);
    assert_eq!(policies[1]["executable"], true);
    assert_eq!(policies[1]["requiresConfirm"], true);
    assert_eq!(policies[3]["executable"], false);

    // Option A: cmd step rejected
    let cmd_res = client
        .post(format!(
            "{}/api/sessions/{session_id}/runbook/run",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "rb-run-cmd")
        .json(&json!({ "entryId": entry_id, "toolCallId": "tc-rb-exec", "stepIndex": 3 }))
        .send()
        .await
        .unwrap();
    assert_eq!(cmd_res.status().as_u16(), 400);

    // High-risk step requires confirmed=true
    let unconfirmed_res = client
        .post(format!(
            "{}/api/sessions/{session_id}/runbook/run",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "rb-run-unconfirmed")
        .json(&json!({ "entryId": entry_id, "toolCallId": "tc-rb-exec", "stepIndex": 1 }))
        .send()
        .await
        .unwrap();
    assert_eq!(unconfirmed_res.status().as_u16(), 409);
    let unconfirmed_json: Value = unconfirmed_res.json().await.unwrap();
    assert_eq!(unconfirmed_json["requiresConfirm"], true);

    // Start long step 2 -> single-flight 409 on same step -> free concurrent step 0 -> lifecycle & compact 409 -> cancel
    let run_path = format!(
        "{}/api/sessions/{session_id}/runbook/run",
        server.base_url()
    );
    let long_body = json!({ "entryId": entry_id, "toolCallId": "tc-rb-exec", "stepIndex": 2 });
    let request_long = || {
        client
            .post(&run_path)
            .header("Host", &host_header)
            .header("Origin", &origin_header)
            .header("X-CST-Web-Request", "1")
            .json(&long_body)
    };
    let no_key = request_long().send().await.unwrap();
    assert_eq!(no_key.status().as_u16(), 400);
    let no_csrf = client
        .post(&run_path)
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("Idempotency-Key", "rb-run-no-csrf")
        .json(&long_body)
        .send()
        .await
        .unwrap();
    assert_eq!(no_csrf.status().as_u16(), 403);
    let start_long: Value = client
        .post(format!(
            "{}/api/sessions/{session_id}/runbook/run",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "rb-run-long")
        .json(&long_body)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(start_long["status"], "running");
    let long_run_id = start_long["runId"].as_str().unwrap().to_owned();

    let replay = request_long()
        .header("Idempotency-Key", "rb-run-long")
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status().as_u16(), 200);
    assert_eq!(replay.json::<Value>().await.unwrap()["runId"], long_run_id);

    let dup_res = request_long()
        .header("Idempotency-Key", "rb-run-long-duplicate")
        .send()
        .await
        .unwrap();
    assert_eq!(dup_res.status().as_u16(), 409);

    let start_fast = client
        .post(format!(
            "{}/api/sessions/{session_id}/runbook/run",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "rb-run-fast")
        .json(&json!({ "entryId": entry_id, "toolCallId": "tc-rb-exec", "stepIndex": 0 }))
        .send()
        .await
        .unwrap();
    assert_eq!(start_fast.status().as_u16(), 200);
    let fast_json: Value = start_fast.json().await.unwrap();
    let fast_run_id = fast_json["runId"].as_str().unwrap().to_owned();

    let lifecycle: Value = client
        .get(format!("{}/api/lifecycle", server.base_url()))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(lifecycle["activeRunbookRuns"].as_u64().unwrap_or(0) >= 1);

    let compact_res = client
        .post(format!(
            "{}/api/sessions/{session_id}/compact",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "compact-while-rb-run")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(compact_res.status().as_u16(), 409);

    let delete_res = client
        .delete(format!("{}/api/sessions/{session_id}", server.base_url()))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "delete-while-rb-run")
        .send()
        .await
        .unwrap();
    assert_eq!(delete_res.status().as_u16(), 409);

    let cancel_res: Value = client
        .post(format!(
            "{}/api/sessions/{session_id}/runbook/cancel",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "rb-run-cancel")
        .json(&json!({ "runId": long_run_id }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cancel_res["cancelled"], true);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut final_execs = Vec::new();
    let mut settled = false;
    while std::time::Instant::now() < deadline {
        let snap: Value = client
            .get(format!("{}/api/sessions/{session_id}", server.base_url()))
            .header("Host", &host_header)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let execs = snap["runbookExecutions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let fast_done = execs
            .iter()
            .any(|e| e["runId"] == fast_run_id && e["status"] == "succeeded");
        let long_done = execs
            .iter()
            .any(|e| e["runId"] == long_run_id && e["status"] == "cancelled");
        final_execs = execs;
        if fast_done && long_done && !slot.runbook_execs.has_active() {
            settled = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(
        settled,
        "runbook executions did not settle before timeout (has_active={}): {final_execs:?}",
        slot.runbook_execs.has_active()
    );
    let fast_rec = final_execs
        .iter()
        .find(|e| e["runId"] == fast_run_id)
        .expect("step 0 execution persisted");
    assert_eq!(fast_rec["exitCode"], 0);
    assert!(
        fast_rec["output"]
            .as_str()
            .unwrap()
            .contains("中文交互运行成功")
    );
    let long_rec = final_execs
        .iter()
        .find(|e| e["runId"] == long_run_id)
        .expect("step 2 cancelled execution persisted");
    assert_eq!(long_rec["status"], "cancelled");

    assert!(slot.session().is_idle());
    let custom_count = slot.session().with_session_manager(|sm| {
        sm.get_branch(None)
            .into_iter()
            .filter(|e| matches!(e, pi_session::SessionEntry::CustomMessage(cm) if cm.custom_type == cst_kit::runbook::exec::RUNBOOK_EXEC_CUSTOM_TYPE && !cm.display))
            .count()
    });
    assert_eq!(custom_count, 2);

    let replay = request_long()
        .header("Idempotency-Key", "rb-run-long")
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status().as_u16(), 200);
    assert_eq!(replay.json::<Value>().await.unwrap()["runId"], long_run_id);
    assert!(!slot.runbook_execs.has_active());

    for include_tools in [false, true] {
        let options =
            cst_server::exports::parse_export_options(&json!({ "includeTools": include_tools }))
                .unwrap();
        let export =
            cst_server::exports::build_export_preview_snapshot(&slot, "命令清单", &options)
                .unwrap();
        assert_eq!(export.get("runbookExecutions").is_some(), include_tools);
        if include_tools {
            let records = export["runbookExecutions"].as_array().unwrap();
            assert_eq!(records.len(), 2);
            assert!(
                records
                    .iter()
                    .any(|record| record["runId"] == fast_run_id && record["entryId"] == entry_id)
            );
        }
    }

    // Verify no `data/plans/` artifacts are created by default runbook plans/runs.
    assert!(!fixture.root.0.join("data/plans").exists());

    // Branch rewind clears hidden `cst-runbook-exec` entries on the rewound branch.
    let (tr_entry_id, first_exec_entry_id) = slot.session().with_session_manager(|sm| {
        let branch = sm.get_branch(None);
        let tr_id = branch
            .iter()
            .find_map(|e| match e {
                pi_session::SessionEntry::Message(m)
                    if matches!(&m.message, pi_agent::AgentMessage::ToolResult(tr) if tr.tool_call_id == "tc-rb-exec") =>
                {
                    Some(m.id.clone())
                }
                _ => None,
            })
            .expect("toolResult entry id");
        let exec_id = branch
            .iter()
            .find_map(|e| match e {
                pi_session::SessionEntry::CustomMessage(cm)
                    if cm.custom_type == cst_kit::runbook::exec::RUNBOOK_EXEC_CUSTOM_TYPE =>
                {
                    Some(cm.id.clone())
                }
                _ => None,
            })
            .expect("first cst-runbook-exec entry id");
        (tr_id, exec_id)
    });
    let hidden_nav = slot
        .session()
        .navigate_tree(
            &first_exec_entry_id,
            pi_session::NavigateTreeOptions::default(),
        )
        .await
        .unwrap();
    assert!(
        hidden_nav.editor_text.is_none(),
        "navigating hidden cst-runbook-exec must not rewind into editor"
    );
    let _ = slot
        .session()
        .navigate_tree(&tr_entry_id, pi_session::NavigateTreeOptions::default())
        .await
        .unwrap();
    let rewound_branch = slot
        .session()
        .with_session_manager(|sm| sm.get_branch(None));
    assert_eq!(
        rewound_branch
            .iter()
            .filter(|e| matches!(e, pi_session::SessionEntry::CustomMessage(cm) if cm.custom_type == cst_kit::runbook::exec::RUNBOOK_EXEC_CUSTOM_TYPE))
            .count(),
        0
    );

    // Deprecating a runbook on the active branch annotates snapshot cards and blocks `POST /runbook/run` with 409 `runbook_deprecated`.
    let rb_id = planned["runbook"]["runbookId"].as_str().unwrap().to_owned();
    let dep_res = store
        .execute_in_branch(
            serde_json::from_value(json!({
                "action": "deprecate",
                "runbookId": rb_id,
                "reason": "目录权限已变更，请改用新清单"
            }))
            .unwrap(),
            &rewound_branch,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    slot.session()
        .with_session_manager_mut(|sm| {
            let msg = faux_assistant_message(
                vec![faux_tool_call(
                    "runbook",
                    json!({ "action": "deprecate", "runbookId": rb_id })
                        .as_object()
                        .unwrap()
                        .clone(),
                    Some("tc-rb-dep".to_owned()),
                )],
                Some(StopReason::ToolUse),
            );
            sm.append_message(AgentMessage::Assistant(msg))?;
            sm.append_message(AgentMessage::ToolResult(ToolResultMessage {
                tool_call_id: "tc-rb-dep".to_owned(),
                tool_name: "runbook".to_owned(),
                content: vec![UserContentBlock::Text(TextContent::new("{}"))],
                details: Some(dep_res),
                is_error: false,
                timestamp: now_ms(),
                usage: None,
                nested_calls: None,
                duration_ms: Some(2),
            }))?;
            Ok(())
        })
        .unwrap();

    let snap_dep: Value = client
        .get(format!("{}/api/sessions/{session_id}", server.base_url()))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        snap_dep["deprecatedRunbooks"][&rb_id],
        "目录权限已变更，请改用新清单"
    );
    let dep_card = snap_dep["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|e| {
            let m = &e["message"];
            (m["role"] == "toolResult" && m["toolCallId"] == "tc-rb-exec")
                .then(|| &m["details"]["runbook"])
        })
        .expect("annotated runbook card in snapshot");
    assert_eq!(dep_card["deprecated"], true);
    assert_eq!(dep_card["deprecatedReason"], "目录权限已变更，请改用新清单");

    let rejected_dep = client
        .post(&run_path)
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "rb-run-deprecated")
        .json(&json!({ "entryId": entry_id, "toolCallId": "tc-rb-exec", "stepIndex": 0, "confirmed": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(rejected_dep.status().as_u16(), 409);
    assert_eq!(
        rejected_dep.json::<Value>().await.unwrap()["error"]["code"],
        "runbook_deprecated"
    );
    assert!(!slot.runbook_execs.has_active());
    assert!(!fixture.root.0.join("data/plans").exists());

    server.shutdown().await;
}

#[tokio::test]
async fn p1_07_raw_overlay_submit_handles_oversized_lossless_and_12_mib_boundary() {
    use base64::Engine as _;
    use sha2::{Digest as _, Sha256};

    let fixture = ContractFixture::new();
    let server = fixture.start_server(false).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let base = server.base_url();
    let host_header = format!("127.0.0.1:{}", server.port());

    // Keep an App keepalive SSE stream connected so POST /api/capture/trigger delegates to desktop
    // instead of launching a live overlay subprocess.
    let app_sse = client
        .get(format!("{base}/api/app/events"))
        .header("Host", &host_header)
        .header("X-CST-Client", "app")
        .bearer_auth(server.app_token())
        .send()
        .await
        .expect("open app SSE");
    assert_eq!(app_sse.status(), http::StatusCode::OK);
    for _ in 0..40 {
        if server.state.mode.active_app_connections() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(server.state.mode.active_app_connections() > 0);

    let global_events = &server.state.pool.global_events;
    let before_capture = format!(
        "{}:{}",
        global_events.epoch(),
        global_events.current_sequence()
    );

    // 1) App channel: submit 24 MiB lossless capture via /api/capture/submit-raw -> capture_oversized.
    let req_app = "req-app-24m".to_owned();
    server
        .state
        .capture
        .register_delegated_overlay_request(req_app.clone())
        .expect("register app overlay request");

    let big_bytes: Vec<u8> = (0..(24 * 1024 * 1024))
        .map(|i| ((i * 31 + 17) % 251) as u8)
        .collect();
    let big_sha = format!("{:x}", Sha256::digest(&big_bytes));
    let meta_app = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&json!({
            "requestId": req_app,
            "id": "cap-24m-app",
            "trigger": "region",
            "mimeType": "image/png",
            "width": 3840,
            "height": 2160,
            "originalBytes": big_bytes.len(),
            "sha256": big_sha,
            "focusApp": true,
            "notify": false,
        }))
        .unwrap(),
    );
    let submit_big = client
        .post(format!("{base}/api/capture/submit-raw"))
        .header("Host", &host_header)
        .header("X-CST-Client", "app")
        .header("Content-Type", "application/octet-stream")
        .header("X-CST-Capture-Meta", meta_app)
        .bearer_auth(server.app_token())
        .body(big_bytes.clone())
        .send()
        .await
        .expect("submit 24 MiB raw capture");
    assert_eq!(submit_big.status(), http::StatusCode::OK);
    let big_res: Value = submit_big.json().await.unwrap();
    assert_eq!(big_res["type"], "capture_oversized");
    assert_eq!(big_res["target"], "app");
    assert_eq!(big_res["bytes"], big_bytes.len());
    assert_eq!(big_res["maxBytes"], cst_capture::MAX_COMPOSER_CAPTURE_BYTES);
    assert!(
        big_res["savedPath"].as_str().is_some_and(|p| !p.is_empty()),
        "App channel should receive savedPath"
    );
    let app_cap_id = big_res["captureId"].as_str().unwrap().to_owned();
    let app_download_url = big_res["downloadUrl"].as_str().unwrap().to_owned();

    // Must NOT enter composer staging slot.
    let not_staged = client
        .get(format!("{base}/api/capture/{app_cap_id}"))
        .header("Host", &host_header)
        .header("X-CST-Client", "app")
        .bearer_auth(server.app_token())
        .send()
        .await
        .unwrap();
    assert_eq!(not_staged.status(), http::StatusCode::NOT_FOUND);

    // App downloads exact 24 MiB original bytes and opens directory targeting exact saved file.
    let dl_app = client
        .get(format!("{base}{app_download_url}"))
        .header("Host", &host_header)
        .header("X-CST-Client", "app")
        .bearer_auth(server.app_token())
        .send()
        .await
        .unwrap();
    assert_eq!(dl_app.status(), http::StatusCode::OK);
    assert!(
        dl_app
            .headers()
            .get(http::header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("attachment;"))
    );
    assert_eq!(
        dl_app
            .headers()
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok()),
        Some("default-src 'none'; sandbox")
    );
    let dl_head = client
        .head(format!("{base}{app_download_url}"))
        .header("Host", &host_header)
        .header("X-CST-Client", "app")
        .bearer_auth(server.app_token())
        .send()
        .await
        .unwrap();
    assert_eq!(dl_head.status(), http::StatusCode::OK);
    let expected_length = big_bytes.len().to_string();
    assert_eq!(
        dl_head.headers()[http::header::CONTENT_LENGTH],
        expected_length
    );
    assert_eq!(
        dl_head.headers()[http::header::CONTENT_LENGTH],
        dl_app.headers()[http::header::CONTENT_LENGTH]
    );
    assert!(dl_head.bytes().await.unwrap().is_empty());
    assert_eq!(dl_app.bytes().await.unwrap().as_ref(), big_bytes.as_slice());

    let open_app = client
        .post(format!(
            "{base}/api/capture/saved/{app_cap_id}/open-directory"
        ))
        .header("Host", &host_header)
        .header("X-CST-Client", "app")
        .bearer_auth(server.app_token())
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(open_app.status(), http::StatusCode::OK);
    assert_eq!(fixture.opened_exports.lock().unwrap().len(), 1);
    assert!(fixture.opened_exports.lock().unwrap()[0].is_file());

    // 2) Exact 12 MiB payload via /api/capture/submit-raw -> capture_ready and staged cleanly.
    let req_12m = "req-app-12m".to_owned();
    server
        .state
        .capture
        .register_delegated_overlay_request(req_12m.clone())
        .expect("register 12m overlay request");
    let exact_12m = vec![0x77u8; cst_capture::MAX_COMPOSER_CAPTURE_BYTES];
    let exact_sha = format!("{:x}", Sha256::digest(&exact_12m));
    let meta_12m = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&json!({
            "requestId": req_12m,
            "id": "cap-12m-exact",
            "trigger": "region",
            "mimeType": "image/png",
            "width": 2560,
            "height": 1440,
            "originalBytes": exact_12m.len(),
            "sha256": exact_sha,
            "focusApp": true,
            "notify": false,
        }))
        .unwrap(),
    );
    let submit_12m = client
        .post(format!("{base}/api/capture/submit-raw"))
        .header("Host", &host_header)
        .header("X-CST-Client", "app")
        .header("Content-Type", "application/octet-stream")
        .header("X-CST-Capture-Meta", meta_12m)
        .bearer_auth(server.app_token())
        .body(exact_12m)
        .send()
        .await
        .unwrap();
    assert_eq!(submit_12m.status(), http::StatusCode::OK);
    let res_12m: Value = submit_12m.json().await.unwrap();
    assert_eq!(res_12m["type"], "capture_ready");
    assert_eq!(res_12m["bytes"], cst_capture::MAX_COMPOSER_CAPTURE_BYTES);
    let head_12m = client
        .head(format!("{base}/api/capture/cap-12m-exact"))
        .header("Host", &host_header)
        .header("X-CST-Client", "app")
        .bearer_auth(server.app_token())
        .send()
        .await
        .unwrap();
    assert_eq!(head_12m.status(), http::StatusCode::OK);

    // 3) Switch to Web mode: Web cannot access App's saved capture; Web's own oversized capture omits savedPath and downloads with Web cookie only.
    let (_, ticket) = server.state.mode.open_web(server.port()).await.unwrap();
    let web_cookie = server.state.mode.redeem_ticket(&ticket).await.unwrap();
    let web_cookie_hdr = format!("cst-web-session={web_cookie}");

    for (endpoint, cursor) in [
        ("/api/events", before_capture.clone()),
        (
            "/api/events/stream?clientId=oversized-replay",
            format!("global:{before_capture}"),
        ),
    ] {
        let mut web_replay = client
            .get(format!("{base}{endpoint}"))
            .header("Host", &host_header)
            .header("Cookie", &web_cookie_hdr)
            .header("Last-Event-ID", cursor)
            .send()
            .await
            .unwrap();
        assert_eq!(web_replay.status(), http::StatusCode::OK);
        let replayed = tokio::time::timeout(Duration::from_secs(2), async {
            let mut buf = Vec::new();
            loop {
                buf.extend(web_replay.chunk().await.unwrap().expect("Web SSE replay"));
                while let Some(end) = buf.windows(2).position(|w| w == b"\n\n") {
                    let frame: Vec<_> = buf.drain(..end + 2).collect();
                    let frame = std::str::from_utf8(&frame).unwrap();
                    if let Some(data) = frame.lines().find_map(|line| line.strip_prefix("data: ")) {
                        let event: Value = serde_json::from_str(data).unwrap();
                        if event["type"] == "capture_oversized" && event["captureId"] == app_cap_id
                        {
                            return event;
                        }
                    }
                }
            }
        })
        .await
        .expect("replay oversized App capture to Web");
        assert!(replayed.get("savedPath").is_none());
    }

    let cross_channel_dl = client
        .get(format!("{base}{app_download_url}"))
        .header("Host", &host_header)
        .header("Cookie", &web_cookie_hdr)
        .send()
        .await
        .unwrap();
    assert_eq!(cross_channel_dl.status(), http::StatusCode::FORBIDDEN);

    let req_web = "req-web-oversized".to_owned();
    server
        .state
        .capture
        .register_delegated_overlay_request(req_web.clone())
        .expect("register web overlay request");

    let web_big = vec![0x33u8; cst_capture::MAX_COMPOSER_CAPTURE_BYTES + 4096];
    let web_sha = format!("{:x}", Sha256::digest(&web_big));
    let meta_web = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&json!({
            "requestId": req_web,
            "id": "cap-web-oversized",
            "trigger": "region",
            "mimeType": "image/png",
            "width": 3840,
            "height": 2160,
            "originalBytes": web_big.len(),
            "sha256": web_sha,
            "focusApp": true,
            "notify": false,
        }))
        .unwrap(),
    );
    let submit_web = client
        .post(format!("{base}/api/capture/submit-raw"))
        .header("Host", &host_header)
        .header("X-CST-Client", "app")
        .header("Content-Type", "application/octet-stream")
        .header("X-CST-Capture-Meta", meta_web)
        .bearer_auth(server.app_token())
        .body(web_big.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(submit_web.status(), http::StatusCode::OK);
    let web_res: Value = submit_web.json().await.unwrap();
    assert_eq!(web_res["type"], "capture_oversized");
    assert_eq!(web_res["target"], "web");
    assert!(
        web_res.get("savedPath").is_none(),
        "Web channel must not receive local filesystem savedPath"
    );
    let web_dl_url = web_res["downloadUrl"].as_str().unwrap().to_owned();

    // Missing cookie -> 403; valid Web cookie -> 200 with exact bytes.
    let unauth_dl = client
        .get(format!("{base}{web_dl_url}"))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap();
    assert_eq!(unauth_dl.status(), http::StatusCode::FORBIDDEN);

    let auth_dl = client
        .get(format!("{base}{web_dl_url}"))
        .header("Host", &host_header)
        .header("Cookie", &web_cookie_hdr)
        .send()
        .await
        .unwrap();
    assert_eq!(auth_dl.status(), http::StatusCode::OK);
    assert_eq!(auth_dl.bytes().await.unwrap().as_ref(), web_big.as_slice());

    drop(app_sse);
    server.shutdown().await;
}

#[tokio::test]
async fn disable_runbook_exec_config_hides_availability_and_blocks_run_route() {
    let fixture = ContractFixture::new();
    let server = fixture
        .start_server_with(true, |cfg| {
            cfg.disable_runbook_exec = true;
        })
        .await;
    let client = reqwest::Client::new();
    let host_header = format!("127.0.0.1:{}", server.addr.port());
    let origin_header = format!("http://{host_header}");

    let health: Value = client
        .get(format!("{}/api/health", server.base_url()))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["runbookExecAvailable"], false);

    let created: Value = client
        .post(format!("{}/api/sessions", server.base_url()))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "rb-disabled-create")
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let session_id = created["id"].as_str().unwrap().to_owned();

    let store = cst_kit::runbook::RunbookStore::new(&fixture.root.0).unwrap();
    let planned = store
        .plan(
            cst_kit::runbook::model::PlanInput {
                title: "禁用执行校验清单".into(),
                level: cst_kit::runbook::model::Level::Safe,
                items: vec![cst_kit::runbook::model::RunbookItem {
                    summary: "安全输出命令".into(),
                    command: r#"Write-Output "should-never-run""#.into(),
                    shell: cst_kit::runbook::model::Shell::Powershell,
                    admin: false,
                }],
                export: false,
            },
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();

    let slot = server.state.pool.open_saved(&session_id).await.unwrap();
    let entry_id = slot
        .session()
        .with_session_manager_mut(|sm| {
            sm.append_message(AgentMessage::User(pi_ai::UserMessage {
                content: pi_ai::UserContent::Text("生成命令清单".into()),
                timestamp: now_ms(),
            }))?;
            let msg = faux_assistant_message(
                vec![faux_tool_call(
                    "runbook",
                    json!({"title": "禁用执行校验清单"})
                        .as_object()
                        .unwrap()
                        .clone(),
                    Some("tc-rb-disabled".to_owned()),
                )],
                Some(StopReason::ToolUse),
            );
            let eid = sm.append_message(AgentMessage::Assistant(msg)).unwrap();
            sm.append_message(AgentMessage::ToolResult(ToolResultMessage {
                tool_call_id: "tc-rb-disabled".to_owned(),
                tool_name: "runbook".to_owned(),
                content: vec![UserContentBlock::Text(TextContent::new("{}"))],
                details: Some(planned.clone()),
                is_error: false,
                timestamp: now_ms(),
                usage: None,
                nested_calls: None,
                duration_ms: Some(2),
            }))
            .unwrap();
            Ok(eid)
        })
        .unwrap();

    let snap: Value = client
        .get(format!("{}/api/sessions/{session_id}", server.base_url()))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(snap["runbookExecAvailable"], false);
    let rb = snap["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|e| {
            let m = &e["message"];
            (m["role"] == "toolResult" && m["toolCallId"] == "tc-rb-disabled")
                .then(|| &m["details"]["runbook"])
        })
        .expect("runbook tool result");
    assert_eq!(rb["execAvailable"], false);
    assert_eq!(rb["execDisabled"], true);
    assert_eq!(rb["stepPolicies"][0]["executable"], false);

    let run_res = client
        .post(format!(
            "{}/api/sessions/{session_id}/runbook/run",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "rb-disabled-run")
        .json(&json!({ "entryId": entry_id, "toolCallId": "tc-rb-disabled", "stepIndex": 0 }))
        .send()
        .await
        .unwrap();
    assert_eq!(run_res.status().as_u16(), 403);
    let err_body: Value = run_res.json().await.unwrap();
    assert_eq!(err_body["error"]["code"], "runbook_exec_disabled");

    server.shutdown().await;
}

#[tokio::test]
async fn pwsh_shell_routes_enforce_empty_request_strict_web_cookie_and_concurrency_limit() {
    use std::sync::atomic::{AtomicU32, Ordering};

    let fixture = ContractFixture::new();
    let next_pid = Arc::new(AtomicU32::new(40_000));
    let next_pid_clone = next_pid.clone();
    let server = fixture
        .start_server_with(true, move |cfg| {
            cfg.pwsh_shell_launcher = Some(Arc::new(move |_root| {
                Ok(next_pid_clone.fetch_add(1, Ordering::SeqCst))
            }));
        })
        .await;
    let base = server.base_url();
    let host_header = format!("127.0.0.1:{}", server.addr.port());
    let origin_header = format!("http://{host_header}");
    let guest = reqwest::Client::builder().no_proxy().build().unwrap();
    let browser = authorized_browser(&server).await;

    // 1. Standalone Web mode still requires strict web session cookie for `/api/pwsh/shell`
    let unauth = guest
        .post(format!("{base}/api/pwsh/shell"))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .send()
        .await
        .unwrap();
    assert_eq!(
        unauth.status().as_u16(),
        403,
        "unauthenticated browser must be rejected from /api/pwsh/shell"
    );

    // 2. Reject non-empty query string and non-empty body (including `{}`)
    let bad_query = browser
        .post(format!("{base}/api/pwsh/shell?cmd=calc"))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_query.status().as_u16(), 400);

    let bad_body = browser
        .post(format!("{base}/api/pwsh/shell"))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Content-Type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_body.status().as_u16(), 400);

    let bad_close_body = browser
        .post(format!("{base}/api/pwsh/shell/close-all"))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .body("x")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_close_body.status().as_u16(), 400);

    for route in ["shell", "shell/close-all"] {
        let url = format!("{base}/api/pwsh/{route}");
        let whitespace = browser
            .post(&url)
            .header("Host", &host_header)
            .header("Origin", &origin_header)
            .header("X-CST-Web-Request", "1")
            .body(" \r\n")
            .send()
            .await
            .unwrap();
        assert_eq!(whitespace.status().as_u16(), 400);
        let no_cookie = guest
            .post(&url)
            .header("Host", &host_header)
            .header("Origin", &origin_header)
            .header("X-CST-Web-Request", "1")
            .send()
            .await
            .unwrap();
        assert_eq!(no_cookie.status().as_u16(), 403);
    }
    assert_eq!(next_pid.load(Ordering::SeqCst), 40_000);

    // 3. Health, state, and lifecycle expose elevated / activeShells / pwshCapabilities
    let health_before: Value = browser
        .get(format!("{base}/api/health"))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health_before["activeShells"], 0);
    assert!(health_before["elevated"].is_boolean());
    assert!(health_before["pwshCapabilities"]["runtime"].is_object());

    let state_before: Value = browser
        .get(format!("{base}/api/state"))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(state_before["activeShells"], 0);
    assert!(state_before["elevated"].is_boolean());
    assert!(state_before["pwshCapabilities"]["runtime"].is_object());
    for snapshot in [&health_before, &state_before] {
        assert_eq!(
            snapshot["runbookExecAvailable"],
            snapshot["pwshCapabilities"]["runbook"]["state"] == "ready"
        );
        assert_eq!(
            snapshot["elevated"],
            snapshot["pwshCapabilities"]["isAdmin"]
        );
    }

    // 4. Launch up to MAX_CONCURRENT_SHELLS (8), then hit 429
    for expected in 1..=cst_server::pwsh_shell::MAX_CONCURRENT_SHELLS {
        let res = browser
            .post(format!("{base}/api/pwsh/shell"))
            .header("Host", &host_header)
            .header("Origin", &origin_header)
            .header("X-CST-Web-Request", "1")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        let body: Value = res.json().await.unwrap();
        assert_eq!(body["activeShells"], expected);
        assert!(body["pid"].as_u64().unwrap() >= 40_000);
    }

    let over_limit = browser
        .post(format!("{base}/api/pwsh/shell"))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .send()
        .await
        .unwrap();
    assert_eq!(over_limit.status().as_u16(), 429);
    let over_body: Value = over_limit.json().await.unwrap();
    assert_eq!(over_body["error"]["code"], "shell_limit_reached");

    // 5. `/api/lifecycle` reflects activeShells == 8
    let lifecycle: Value = browser
        .get(format!("{base}/api/lifecycle"))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        lifecycle["activeShells"],
        cst_server::pwsh_shell::MAX_CONCURRENT_SHELLS
    );

    // 6. `/api/pwsh/shell/close-all` resets activeShells to 0
    let close_res = browser
        .post(format!("{base}/api/pwsh/shell/close-all"))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .send()
        .await
        .unwrap();
    assert_eq!(close_res.status().as_u16(), 200);
    let close_body: Value = close_res.json().await.unwrap();
    assert_eq!(
        close_body["closed"],
        cst_server::pwsh_shell::MAX_CONCURRENT_SHELLS
    );
    assert_eq!(close_body["activeShells"], 0);

    server.shutdown().await;
}

#[tokio::test]
async fn legacy_pwsh51_runbook_plan_is_marked_legacy_and_rejected_with_regenerate_hint() {
    let fixture = ContractFixture::new();
    let server = fixture
        .start_server_with(true, |cfg| {
            cfg.runbook_executor = Some(Arc::new(|_req, _on_chunk| {
                Box::pin(async { panic!("legacy plan must never invoke executor") })
            }));
        })
        .await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let host_header = format!("127.0.0.1:{}", server.addr.port());
    let origin_header = format!("http://{host_header}");

    let created: Value = client
        .post(format!("{}/api/sessions", server.base_url()))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "rb-legacy-create")
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let session_id = created["id"].as_str().unwrap().to_owned();

    let store = cst_kit::runbook::RunbookStore::new(&fixture.root.0).unwrap();
    let mut planned = store
        .plan(
            cst_kit::runbook::model::PlanInput {
                title: "历史 5.1 清单".into(),
                level: cst_kit::runbook::model::Level::Safe,
                items: vec![cst_kit::runbook::model::RunbookItem {
                    summary: "输出".into(),
                    command: r#"Write-Output "legacy""#.into(),
                    shell: cst_kit::runbook::model::Shell::Powershell,
                    admin: false,
                }],
                export: false,
            },
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
    // Simulate a historical pre-PS7 session plan with `engine` absent (`None`).
    planned["runbook"].as_object_mut().unwrap().remove("engine");

    let slot = server.state.pool.open_saved(&session_id).await.unwrap();
    let entry_id = slot
        .session()
        .with_session_manager_mut(|sm| {
            sm.append_message(AgentMessage::User(pi_ai::UserMessage {
                content: pi_ai::UserContent::Text("历史清单".into()),
                timestamp: now_ms(),
            }))?;
            let msg = faux_assistant_message(
                vec![faux_tool_call(
                    "runbook",
                    json!({"title": "历史 5.1 清单"})
                        .as_object()
                        .unwrap()
                        .clone(),
                    Some("tc-rb-legacy".to_owned()),
                )],
                Some(StopReason::ToolUse),
            );
            let eid = sm.append_message(AgentMessage::Assistant(msg)).unwrap();
            sm.append_message(AgentMessage::ToolResult(ToolResultMessage {
                tool_call_id: "tc-rb-legacy".to_owned(),
                tool_name: "runbook".to_owned(),
                content: vec![UserContentBlock::Text(TextContent::new("{}"))],
                details: Some(planned),
                is_error: false,
                timestamp: now_ms(),
                usage: None,
                nested_calls: None,
                duration_ms: Some(2),
            }))
            .unwrap();
            Ok(eid)
        })
        .unwrap();

    let snap: Value = client
        .get(format!("{}/api/sessions/{session_id}", server.base_url()))
        .header("Host", &host_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rb = snap["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|e| {
            let m = &e["message"];
            (m["role"] == "toolResult" && m["toolCallId"] == "tc-rb-legacy")
                .then(|| &m["details"]["runbook"])
        })
        .expect("legacy runbook tool result");
    assert_eq!(rb["legacyEngine"], true);
    assert!(rb["elevated"].is_boolean());
    assert_eq!(rb["stepPolicies"][0]["executable"], false);

    let run_res = client
        .post(format!(
            "{}/api/sessions/{session_id}/runbook/run",
            server.base_url()
        ))
        .header("Host", &host_header)
        .header("Origin", &origin_header)
        .header("X-CST-Web-Request", "1")
        .header("Idempotency-Key", "rb-legacy-run")
        .json(&json!({ "entryId": entry_id, "toolCallId": "tc-rb-legacy", "stepIndex": 0 }))
        .send()
        .await
        .unwrap();
    assert_eq!(run_res.status().as_u16(), 409);
    let err_body: Value = run_res.json().await.unwrap();
    assert_eq!(err_body["error"]["code"], "runbook_legacy_engine");

    server.shutdown().await;
}
