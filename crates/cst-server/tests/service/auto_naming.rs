use std::collections::VecDeque;
use std::fs;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cst_kit::auth::{AuthRuntime, Channel, oa::OaClient};
use cst_kit::telemetry::TelemetryOptions;
use cst_kit::update::service::UpdateOptions;
use cst_kit::{Kit, KitHost};
use cst_server::aux_llm::{AuxLlmError, AuxLlmExecutor, AuxLlmRequest};
use cst_server::{RunningServer, ServerConfig};
use pi_ai::Model;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

use crate::common::{TempDir, write_kit_resources};

struct ScriptedAuxExecutor {
    responses: Mutex<VecDeque<Result<String, AuxLlmError>>>,
    seen_prompts: Mutex<Vec<String>>,
    seen_models: Mutex<Vec<(String, String)>>,
    gate_started: Option<Arc<Notify>>,
    gate_release: Option<Arc<Notify>>,
    gate_done: Option<Arc<Notify>>,
}

impl ScriptedAuxExecutor {
    fn new(responses: Vec<Result<String, AuxLlmError>>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(responses.into()),
            seen_prompts: Mutex::new(Vec::new()),
            seen_models: Mutex::new(Vec::new()),
            gate_started: None,
            gate_release: None,
            gate_done: None,
        })
    }

    fn with_gate(
        responses: Vec<Result<String, AuxLlmError>>,
        gate_started: Arc<Notify>,
        gate_release: Arc<Notify>,
        gate_done: Arc<Notify>,
    ) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(responses.into()),
            seen_prompts: Mutex::new(Vec::new()),
            seen_models: Mutex::new(Vec::new()),
            gate_started: Some(gate_started),
            gate_release: Some(gate_release),
            gate_done: Some(gate_done),
        })
    }
}

impl AuxLlmExecutor for ScriptedAuxExecutor {
    fn complete<'a>(
        &'a self,
        model: &'a Model,
        req: AuxLlmRequest<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<String, AuxLlmError>> + Send + 'a>> {
        self.seen_prompts
            .lock()
            .unwrap()
            .push(req.user_prompt.to_owned());
        self.seen_models
            .lock()
            .unwrap()
            .push((model.provider.clone(), model.id.clone()));
        let next = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Ok("默认标题".to_owned()));
        let started = self.gate_started.clone();
        let release = self.gate_release.clone();
        let done = self.gate_done.clone();
        Box::pin(async move {
            if let Some(s) = started {
                s.notify_one();
            }
            if let Some(r) = release {
                r.notified().await;
            }
            if let Some(d) = done {
                d.notify_one();
            }
            next
        })
    }
}

fn prepare_kit_with_custom_provider(prefix: &str, mock_base_url: &str) -> TempDir {
    let dir = TempDir::new(prefix);
    let root = &dir.0;
    write_kit_resources(root);
    fs::create_dir_all(root.join("data/config")).unwrap();
    fs::write(
        root.join("data/config/models.json"),
        serde_json::to_vec_pretty(&json!({
            "providers": {
                "mockprov": {
                    "baseUrl": mock_base_url,
                    "api": "openai-completions",
                    "models": [
                        {
                            "id": "mock-fast",
                            "name": "Mock Fast",
                            "reasoning": false,
                            "input": ["text"],
                            "contextWindow": 64000,
                            "maxTokens": 4096
                        },
                        {
                            "id": "mock-alt",
                            "name": "Mock Alt",
                            "reasoning": false,
                            "input": ["text"],
                            "contextWindow": 64000,
                            "maxTokens": 4096
                        }
                    ]
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        root.join("data/config/auth.json"),
        serde_json::to_vec_pretty(&json!({
            "mockprov": {
                "type": "api_key",
                "key": "sk-mock-test-key"
            }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        root.join("data/config/settings.json"),
        serde_json::to_vec_pretty(&json!({
            "defaultProvider": "mockprov",
            "defaultModel": "mock-fast",
            "enableInstallTelemetry": false
        }))
        .unwrap(),
    )
    .unwrap();
    dir
}

async fn start_server_with_executor(
    fixture: &TempDir,
    executor: Arc<dyn AuxLlmExecutor>,
) -> RunningServer {
    let oa = OaClient::new("https://oa.example").unwrap();
    let kit = Kit::new(&fixture.0).unwrap();
    let auth = AuthRuntime::create(&fixture.0, Channel::Gui, oa)
        .await
        .unwrap();
    let host = KitHost::new(
        kit,
        auth,
        TelemetryOptions::default(),
        UpdateOptions::Disabled,
    )
    .await
    .unwrap();
    let mut cfg = ServerConfig::new(&fixture.0);
    cfg.port = Some(0);
    cfg.cwd = Some(fixture.0.clone());
    cfg.acquire_instance_lock = false;
    cfg.auto_title_executor = Some(executor);
    RunningServer::start(host, cfg).await.unwrap()
}

/// Spawns a tiny mock OpenAI SSE chat-completions server that serves scripted turns.
/// Each item in `turns` is `Ok("assistant text")` or `Err(500)`.
async fn spawn_mock_openai_server(turns: Vec<Result<&'static str, u16>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let queue = Arc::new(Mutex::new(VecDeque::from(turns)));
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let next = queue
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Ok("默认测试回复。"));
            tokio::spawn(async move {
                let mut buf = vec![0u8; 32 * 1024];
                let _ = stream.read(&mut buf).await;
                match next {
                    Ok(text) => {
                        let chunk1 = json!({
                            "id": "chatcmpl-mock",
                            "object": "chat.completion.chunk",
                            "created": 1700000000,
                            "model": "mock-fast",
                            "choices": [{
                                "index": 0,
                                "delta": { "role": "assistant", "content": text },
                                "finish_reason": null
                            }]
                        });
                        let chunk2 = json!({
                            "id": "chatcmpl-mock",
                            "object": "chat.completion.chunk",
                            "created": 1700000000,
                            "model": "mock-fast",
                            "choices": [{
                                "index": 0,
                                "delta": {},
                                "finish_reason": "stop"
                            }]
                        });
                        let body =
                            format!("data: {}\n\ndata: {}\n\ndata: [DONE]\n\n", chunk1, chunk2);
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                    }
                    Err(status) => {
                        let body = r#"{"error":{"message":"simulated upstream failure","type":"invalid_request_error"}}"#;
                        let resp = format!(
                            "HTTP/1.1 {status} Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                    }
                }
                let _ = stream.shutdown().await;
            });
        }
    });
    format!("http://127.0.0.1:{port}/v1")
}

fn write_six_turn_session(fixture: &TempDir, session_id: &str) {
    let clean_cwd_str = fixture
        .0
        .to_string_lossy()
        .strip_prefix(r"\\?\")
        .map(str::to_owned)
        .unwrap_or_else(|| fixture.0.to_string_lossy().into_owned());
    let clean_cwd = PathBuf::from(&clean_cwd_str);
    let session_dir =
        pi_runtime::get_default_session_dir_in(&clean_cwd, &clean_cwd.join("data/sessions"));
    fs::create_dir_all(&session_dir).unwrap();
    let session_file = session_dir.join(format!("2026-12-28T10-00-00-000Z_{session_id}.jsonl"));

    let mut lines = vec![
        json!({
            "type": "session",
            "version": 3,
            "id": session_id,
            "timestamp": "2026-12-28T10:00:00.000Z",
            "cwd": clean_cwd_str,
        }),
        json!({
            "type": "model_change",
            "id": "m0",
            "parentId": null,
            "timestamp": "2026-12-28T10:00:00.100Z",
            "provider": "mockprov",
            "modelId": "mock-fast",
        }),
    ];
    let mut parent = "m0".to_owned();
    for i in 1..=6 {
        let uid = format!("u{i}");
        let aid = format!("a{i}");
        lines.push(json!({
            "type": "message",
            "id": uid,
            "parentId": parent,
            "timestamp": format!("2026-12-28T10:00:0{i}.000Z"),
            "message": {
                "role": "user",
                "content": format!("第 {i} 轮排查问题"),
                "timestamp": (i as u64) * 1000
            }
        }));
        lines.push(json!({
            "type": "message",
            "id": aid,
            "parentId": uid,
            "timestamp": format!("2026-12-28T10:00:0{i}.500Z"),
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": format!("第 {i} 轮排查结论")}],
                "api": "openai-completions",
                "provider": "mockprov",
                "model": "mock-fast",
                "usage": {
                    "input": 100, "output": 20, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 120,
                    "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0, "total": 0.0}
                },
                "stopReason": "stop",
                "timestamp": (i as u64) * 1000 + 500
            }
        }));
        parent = aid;
    }
    let content = lines
        .into_iter()
        .map(|v| serde_json::to_string(&v).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(&session_file, content).unwrap();
}

fn subscribe_state_events(
    server: &RunningServer,
) -> (
    u64,
    tokio::sync::mpsc::UnboundedReceiver<(&'static str, String)>,
) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let id = server
        .state
        .pool
        .global_events
        .register_multiplex_forwarder(Arc::new(move |_bus, _seq, event_name, data| {
            let _ = tx.send((event_name, data.to_owned()));
        }));
    (id, rx)
}

#[tokio::test]
async fn auto_naming_settings_endpoint_reads_updates_validates_and_broadcasts_sse() {
    let fixture = prepare_kit_with_custom_provider("cst-auto-naming-cfg", "http://127.0.0.1:9/v1");
    let exec = ScriptedAuxExecutor::new(vec![]);
    let server = start_server_with_executor(&fixture, exec).await;
    let client = reqwest::Client::new();
    let host_hdr = format!("127.0.0.1:{}", server.port());
    let auth_hdr = format!("Bearer {}", server.app_token());

    let (sub_id, mut sub) = subscribe_state_events(&server);

    // 1. Default GET follows global default model
    let resp = client
        .get(format!("{}/api/settings/auto-naming", server.base_url()))
        .header("Host", &host_hdr)
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert!(body["model"].is_null());
    assert_eq!(body["followingDefault"], true);
    assert_eq!(body["effectiveModel"]["provider"], "mockprov");
    assert_eq!(body["effectiveModel"]["modelId"], "mock-fast");
    assert_eq!(body["effectiveModel"]["available"], true);

    // 2. Reject unknown model with 400
    let bad = client
        .patch(format!("{}/api/settings/auto-naming", server.base_url()))
        .header("Host", &host_hdr)
        .header("Authorization", &auth_hdr)
        .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
        .json(&json!({ "model": { "provider": "mockprov", "modelId": "nonexistent" } }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);

    // 3. Explicit override persists & broadcasts settings_changed(scope=auto_naming)
    let ok = client
        .patch(format!("{}/api/settings/auto-naming", server.base_url()))
        .header("Host", &host_hdr)
        .header("Authorization", &auth_hdr)
        .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
        .json(&json!({ "model": { "provider": "mockprov", "modelId": "mock-alt" } }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);
    let saved: Value = ok.json().await.unwrap();
    assert_eq!(saved["followingDefault"], false);
    assert_eq!(saved["model"]["modelId"], "mock-alt");
    assert_eq!(saved["effectiveModel"]["modelId"], "mock-alt");

    let mut saw_scope = false;
    for _ in 0..8 {
        if let Ok(Some((ev_name, data))) =
            tokio::time::timeout(Duration::from_millis(200), sub.recv()).await
            && ev_name == "state"
            && data.contains("\"scope\":\"auto_naming\"")
        {
            saw_scope = true;
            break;
        }
    }
    server
        .state
        .pool
        .global_events
        .unregister_multiplex_forwarder(sub_id);
    assert!(saw_scope, "expected settings_changed(auto_naming) SSE");

    // 4. Reset back to null (follow default)
    let reset = client
        .patch(format!("{}/api/settings/auto-naming", server.base_url()))
        .header("Host", &host_hdr)
        .header("Authorization", &auth_hdr)
        .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
        .json(&json!({ "model": null }))
        .send()
        .await
        .unwrap();
    assert_eq!(reset.status(), 200);
    let reset_body: Value = reset.json().await.unwrap();
    assert_eq!(reset_body["followingDefault"], true);
    assert_eq!(reset_body["effectiveModel"]["modelId"], "mock-fast");

    server.shutdown().await;
}

#[tokio::test]
async fn manual_reset_title_uses_recent_4_turns_retries_truncates_and_handles_errors() {
    let fixture = prepare_kit_with_custom_provider("cst-auto-naming-man", "http://127.0.0.1:9/v1");
    let exec = ScriptedAuxExecutor::new(vec![
        Ok("「排查网络异常」".to_owned()),
        Ok("这是一个非常非常长超过二十四单位上限的会话标题".to_owned()),
        Ok("重试后依然非常长超过二十四单位上限的会话标题".to_owned()),
        Err(AuxLlmError::provider("upstream down")),
    ]);
    let server = start_server_with_executor(&fixture, exec.clone()).await;
    let client = reqwest::Client::new();
    let host_hdr = format!("127.0.0.1:{}", server.port());
    let auth_hdr = format!("Bearer {}", server.app_token());

    let sid = "01a20927-1668-71fb-b50e-f0001f03f991";
    write_six_turn_session(&fixture, sid);

    // 1. Success path uses turns 3..=6 only
    let resp = client
        .post(format!(
            "{}/api/sessions/{sid}/reset-title",
            server.base_url()
        ))
        .header("Host", &host_hdr)
        .header("Authorization", &auth_hdr)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["name"], "排查网络异常");
    assert_eq!(body["retried"], false);
    assert_eq!(body["truncated"], false);
    {
        let prompts = exec.seen_prompts.lock().unwrap();
        assert!(!prompts[0].contains("第 1 轮排查问题"));
        assert!(!prompts[0].contains("第 2 轮排查问题"));
        assert!(prompts[0].contains("第 3 轮排查问题"));
        assert!(prompts[0].contains("第 6 轮排查结论"));
    }

    // 2. Retry + truncation with "..."
    let resp2 = client
        .post(format!(
            "{}/api/sessions/{sid}/reset-title",
            server.base_url()
        ))
        .header("Host", &host_hdr)
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .unwrap();
    assert_eq!(resp2.status(), 200);
    let body2: Value = resp2.json().await.unwrap();
    assert_eq!(body2["retried"], true);
    assert_eq!(body2["truncated"], true);
    let truncated_name = body2["name"].as_str().unwrap();
    assert!(truncated_name.ends_with("..."));
    assert!(
        cst_server::session::auto_title::title_weight(truncated_name)
            <= cst_server::session::auto_title::MAX_TITLE_WEIGHT
    );

    // 3. Provider error returns 502 and preserves previous title
    let resp3 = client
        .post(format!(
            "{}/api/sessions/{sid}/reset-title",
            server.base_url()
        ))
        .header("Host", &host_hdr)
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .unwrap();
    assert_eq!(resp3.status(), 502);
    let err_body: Value = resp3.json().await.unwrap();
    let err_msg = err_body["error"]["message"].as_str().unwrap();
    assert!(
        err_msg.contains("Mockprov")
            && err_msg.contains("服务响应异常")
            && !err_msg.contains('\u{FF01}'),
        "unexpected error message: {err_msg}"
    );

    // 4. Empty brand-new session returns 409 no_dialog_content
    let create_resp = client
        .post(format!("{}/api/sessions", server.base_url()))
        .header("Host", &host_hdr)
        .header("Authorization", &auth_hdr)
        .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(create_resp.status(), 201);
    let empty_id = create_resp.json::<Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let empty_reset = client
        .post(format!(
            "{}/api/sessions/{empty_id}/reset-title",
            server.base_url()
        ))
        .header("Host", &host_hdr)
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .unwrap();
    assert_eq!(empty_reset.status(), 409);

    // 5. Channel write-gate: when server switches to WebActive, App caller is rejected with 409
    let (_open, ticket) = server.state.mode.open_web(server.port()).await.unwrap();
    let cookie = server.state.mode.redeem_ticket(&ticket).await.unwrap();
    let blocked = client
        .post(format!(
            "{}/api/sessions/{sid}/reset-title",
            server.base_url()
        ))
        .header("Host", &host_hdr)
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status(), 409);

    // Web caller with valid cookie + Origin + X-CST-Web-Request succeeds while WebActive
    let web_ok = client
        .post(format!(
            "{}/api/sessions/{sid}/reset-title",
            server.base_url()
        ))
        .header("Host", &host_hdr)
        .header("Origin", server.base_url())
        .header("X-CST-Web-Request", "1")
        .header(
            "Cookie",
            format!(
                "{}={cookie}",
                cst_server::auth_guard::WEB_SESSION_COOKIE_NAME
            ),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(web_ok.status(), 200);

    server.shutdown().await;
}

#[tokio::test]
async fn automatic_first_turn_triggers_once_handles_error_recovery_and_manual_rename_barrier() {
    // Part A: Turn 1 errors (400 non-retryable), Turn 2 succeeds -> triggers auto-title on Turn 2, NOT Turn 3
    let base_url = spawn_mock_openai_server(vec![
        Err(400),
        Ok("已排查完 C 盘空间问题。"),
        Ok("好的，继续。"),
    ])
    .await;
    let fixture = prepare_kit_with_custom_provider("cst-auto-naming-auto", &base_url);
    let exec = ScriptedAuxExecutor::new(vec![Ok("清理 C 盘空间".to_owned())]);
    let server = start_server_with_executor(&fixture, exec.clone()).await;
    let client = reqwest::Client::new();
    let host_hdr = format!("127.0.0.1:{}", server.port());
    let auth_hdr = format!("Bearer {}", server.app_token());

    let sid = client
        .post(format!("{}/api/sessions", server.base_url()))
        .header("Host", &host_hdr)
        .header("Authorization", &auth_hdr)
        .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Send turn 1 (will fail with 500 -> StopReason::Error -> must NOT trigger auto-title)
    let s1 = client
        .post(format!("{}/api/sessions/{sid}/messages", server.base_url()))
        .header("Host", &host_hdr)
        .header("Authorization", &auth_hdr)
        .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
        .json(&json!({ "text": "帮我看看 C 盘怎么满了", "id": "m1", "delivery": "queue" }))
        .send()
        .await
        .unwrap();
    assert_eq!(s1.status(), 202);

    // Wait for turn 1 to settle
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let slot = server.state.pool.open_saved(&sid).await.unwrap();
            let has_err = slot.session().with_session_manager(|sm| {
                sm.get_entries().iter().any(|e| {
                    matches!(
                        e,
                        pi_session::SessionEntry::Message(m)
                            if matches!(&m.message, pi_agent::AgentMessage::Assistant(a) if a.stop_reason == pi_ai::StopReason::Error)
                    )
                })
            });
            if has_err && slot.session().is_idle() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        exec.seen_prompts.lock().unwrap().len(),
        0,
        "failed turn 1 must not trigger auto-naming"
    );

    // Send turn 2 (normal Stop -> must trigger auto-naming once)
    let s2 = client
        .post(format!("{}/api/sessions/{sid}/messages", server.base_url()))
        .header("Host", &host_hdr)
        .header("Authorization", &auth_hdr)
        .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
        .json(&json!({ "text": "重试一次帮我分析 C 盘空间", "id": "m2", "delivery": "queue" }))
        .send()
        .await
        .unwrap();
    assert_eq!(s2.status(), 202);

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let slot = server.state.pool.open_saved(&sid).await.unwrap();
            if slot.session().session_name().as_deref() == Some("清理 C 盘空间") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(exec.seen_prompts.lock().unwrap().len(), 1);

    // Send turn 3 -> already named, must not re-trigger
    let s3 = client
        .post(format!("{}/api/sessions/{sid}/messages", server.base_url()))
        .header("Host", &host_hdr)
        .header("Authorization", &auth_hdr)
        .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
        .json(&json!({ "text": "谢谢", "id": "m3", "delivery": "queue" }))
        .send()
        .await
        .unwrap();
    assert_eq!(s3.status(), 202);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let slot = server.state.pool.open_saved(&sid).await.unwrap();
            let count = slot.session().with_session_manager(|sm| {
                sm.get_entries()
                    .iter()
                    .filter(|e| {
                        matches!(
                            e,
                            pi_session::SessionEntry::Message(m)
                                if matches!(&m.message, pi_agent::AgentMessage::Assistant(a) if a.stop_reason == pi_ai::StopReason::Stop)
                        )
                    })
                    .count()
            });
            if count >= 2 && slot.session().is_idle() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(exec.seen_prompts.lock().unwrap().len(), 1);
    server.shutdown().await;

    // Part B: Manual rename race barrier — late automatic title is silently dropped
    let base_url_b = spawn_mock_openai_server(vec![Ok("蓝牙驱动已排查完毕。")]).await;
    let fixture_b = prepare_kit_with_custom_provider("cst-auto-naming-race", &base_url_b);
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let done = Arc::new(Notify::new());
    let exec_b = ScriptedAuxExecutor::with_gate(
        vec![Ok("迟到的自动标题".to_owned())],
        started.clone(),
        release.clone(),
        done.clone(),
    );
    let server_b = start_server_with_executor(&fixture_b, exec_b).await;
    let host_b = format!("127.0.0.1:{}", server_b.port());
    let auth_b = format!("Bearer {}", server_b.app_token());

    let sid_b = client
        .post(format!("{}/api/sessions", server_b.base_url()))
        .header("Host", &host_b)
        .header("Authorization", &auth_b)
        .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    client
        .post(format!(
            "{}/api/sessions/{sid_b}/messages",
            server_b.base_url()
        ))
        .header("Host", &host_b)
        .header("Authorization", &auth_b)
        .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
        .json(&json!({ "text": "蓝牙老是断连", "id": "mb1", "delivery": "queue" }))
        .send()
        .await
        .unwrap();

    // Wait until auto-title task is inside executor
    tokio::time::timeout(Duration::from_secs(10), started.notified())
        .await
        .unwrap();

    // User manually renames while auto-title is in flight
    let ren = client
        .patch(format!("{}/api/sessions/{sid_b}", server_b.base_url()))
        .header("Host", &host_b)
        .header("Authorization", &auth_b)
        .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
        .json(&json!({ "name": "我手动改的标题" }))
        .send()
        .await
        .unwrap();
    assert_eq!(ren.status(), 200);

    // Release delayed auto-title executor and wait deterministically for executor completion
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), done.notified())
        .await
        .unwrap();
    // Acquire the session lock once to synchronize past the post-executor commit critical section
    let _sync_guard = server_b.state.locks.lock(format!("session:{sid_b}")).await;
    drop(_sync_guard);
    let slot_b = server_b.state.pool.open_saved(&sid_b).await.unwrap();
    assert_eq!(
        slot_b.session().session_name().as_deref(),
        Some("我手动改的标题")
    );
    server_b.shutdown().await;

    // Part C: Automatic failure emits SSE title_generation_failed
    let base_url_c = spawn_mock_openai_server(vec![Ok("网络连接已检查。")]).await;
    let fixture_c = prepare_kit_with_custom_provider("cst-auto-naming-fail", &base_url_c);
    let exec_c = ScriptedAuxExecutor::new(vec![Err(AuxLlmError::auth("401 unauthorized"))]);
    let server_c = start_server_with_executor(&fixture_c, exec_c).await;
    let host_c = format!("127.0.0.1:{}", server_c.port());
    let auth_c = format!("Bearer {}", server_c.app_token());
    let (sub_c_id, mut sub_c) = subscribe_state_events(&server_c);

    let sid_c = client
        .post(format!("{}/api/sessions", server_c.base_url()))
        .header("Host", &host_c)
        .header("Authorization", &auth_c)
        .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    client
        .post(format!(
            "{}/api/sessions/{sid_c}/messages",
            server_c.base_url()
        ))
        .header("Host", &host_c)
        .header("Authorization", &auth_c)
        .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
        .json(&json!({ "text": "断网排查", "id": "mc1", "delivery": "queue" }))
        .send()
        .await
        .unwrap();

    let mut saw_fail_event = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some((ev_name, data))) =
            tokio::time::timeout(Duration::from_millis(500), sub_c.recv()).await
            && ev_name == "state"
            && data.contains("\"type\":\"title_generation_failed\"")
        {
            let parsed: Value = serde_json::from_str(&data).unwrap();
            assert_eq!(parsed["sessionId"], sid_c);
            assert_eq!(parsed["automatic"], true);
            assert!(parsed["reason"].as_str().unwrap().contains("凭据"));
            saw_fail_event = true;
            break;
        }
    }
    server_c
        .state
        .pool
        .global_events
        .unregister_multiplex_forwarder(sub_c_id);
    assert!(saw_fail_event, "expected title_generation_failed SSE event");
    server_c.shutdown().await;
}

#[tokio::test]
async fn hardening_corrupt_config_app_web_app_roundtrip_idempotency_and_real_executor_redaction() {
    // 1. Corrupt auto-naming.json must return 503 configuration_unavailable instead of silently falling back
    let fixture_corrupt =
        prepare_kit_with_custom_provider("cst-auto-naming-corrupt", "http://127.0.0.1:1");
    fs::write(
        fixture_corrupt.0.join("data/config/auto-naming.json"),
        br#"{"model":{"provider":"mockprov"}}"#,
    )
    .unwrap();
    let exec_corrupt = ScriptedAuxExecutor::new(vec![Ok("绝不应生成".to_owned())]);
    let server_corrupt = start_server_with_executor(&fixture_corrupt, exec_corrupt.clone()).await;
    let client = reqwest::Client::new();
    let host_c = format!("127.0.0.1:{}", server_corrupt.port());
    let auth_c = format!("Bearer {}", server_corrupt.app_token());

    let get_corrupt = client
        .get(format!(
            "{}/api/settings/auto-naming",
            server_corrupt.base_url()
        ))
        .header("Host", &host_c)
        .header("Authorization", &auth_c)
        .send()
        .await
        .unwrap();
    assert_eq!(get_corrupt.status(), 503);

    let sid_c = "019c0000-0000-7000-8000-000000000099";
    write_six_turn_session(&fixture_corrupt, sid_c);
    let reset_corrupt = client
        .post(format!(
            "{}/api/sessions/{sid_c}/reset-title",
            server_corrupt.base_url()
        ))
        .header("Host", &host_c)
        .header("Authorization", &auth_c)
        .send()
        .await
        .unwrap();
    assert_eq!(reset_corrupt.status(), 503);
    assert_eq!(exec_corrupt.seen_prompts.lock().unwrap().len(), 0);
    server_corrupt.shutdown().await;

    // 2. App -> Web -> App full roundtrip rejects stale in-flight App reset-title AND Idempotency-Key replays cached result
    let fixture_epoch =
        prepare_kit_with_custom_provider("cst-auto-naming-epoch", "http://127.0.0.1:1");
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let done = Arc::new(Notify::new());
    let exec_epoch = ScriptedAuxExecutor::with_gate(
        vec![Ok("过期桌面标题".to_owned()), Ok("幂等缓存标题".to_owned())],
        started.clone(),
        release.clone(),
        done.clone(),
    );
    let server_epoch = start_server_with_executor(&fixture_epoch, exec_epoch.clone()).await;
    let host_e = format!("127.0.0.1:{}", server_epoch.port());
    let auth_e = format!("Bearer {}", server_epoch.app_token());
    let sid_e = "019c0000-0000-7000-8000-000000000088";
    write_six_turn_session(&fixture_epoch, sid_e);

    let req_client = client.clone();
    let req_url = format!(
        "{}/api/sessions/{sid_e}/reset-title",
        server_epoch.base_url()
    );
    let req_host = host_e.clone();
    let req_auth = auth_e.clone();
    let inflight = tokio::spawn(async move {
        req_client
            .post(req_url)
            .header("Host", req_host)
            .header("Authorization", req_auth)
            .send()
            .await
            .unwrap()
    });
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .unwrap();

    // Perform full App -> Web -> App channel transition while the App request is in-flight
    let (_open, _ticket) = server_epoch
        .state
        .mode
        .open_web(server_epoch.port())
        .await
        .unwrap();
    let _new_epoch = server_epoch.state.mode.close_web().await.unwrap();
    release.notify_one();

    let stale_resp = inflight.await.unwrap();
    assert_eq!(
        stale_resp.status(),
        409,
        "stale App request across App->Web->App must be rejected"
    );

    // Next request with Idempotency-Key succeeds once and replays cached JSON without calling LLM twice
    let idem = uuid::Uuid::new_v4().to_string();
    let first_fut = {
        let c = client.clone();
        let u = format!(
            "{}/api/sessions/{sid_e}/reset-title",
            server_epoch.base_url()
        );
        let h = host_e.clone();
        let a = auth_e.clone();
        let k = idem.clone();
        tokio::spawn(async move {
            c.post(u)
                .header("Host", h)
                .header("Authorization", a)
                .header("Idempotency-Key", k)
                .send()
                .await
                .unwrap()
        })
    };
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    release.notify_one();
    let first_resp = first_fut.await.unwrap();
    assert_eq!(first_resp.status(), 200);
    assert_eq!(
        first_resp.json::<Value>().await.unwrap()["name"],
        "幂等缓存标题"
    );
    assert_eq!(exec_epoch.seen_prompts.lock().unwrap().len(), 2);

    let replay_resp = client
        .post(format!(
            "{}/api/sessions/{sid_e}/reset-title",
            server_epoch.base_url()
        ))
        .header("Host", &host_e)
        .header("Authorization", &auth_e)
        .header("Idempotency-Key", &idem)
        .send()
        .await
        .unwrap();
    assert_eq!(replay_resp.status(), 200);
    assert_eq!(
        replay_resp.json::<Value>().await.unwrap()["name"],
        "幂等缓存标题"
    );
    assert_eq!(
        exec_epoch.seen_prompts.lock().unwrap().len(),
        2,
        "idempotent replay must not invoke LLM a second time"
    );

    // 2b. Concurrent waiters on the same Idempotency-Key receive the leader's structured error,
    // and retrying the same key after a pre-commit error succeeds instead of getting stuck at 409.
    {
        let mut q = exec_epoch.responses.lock().unwrap();
        q.push_back(Err(AuxLlmError::rate_limited("HTTP 429")));
        q.push_back(Ok("重试恢复标题".to_owned()));
    }
    let err_idem = "reset-title-err-retry-key-1".to_owned();
    let leader_fut = {
        let c = client.clone();
        let u = format!(
            "{}/api/sessions/{sid_e}/reset-title",
            server_epoch.base_url()
        );
        let h = host_e.clone();
        let a = auth_e.clone();
        let k = err_idem.clone();
        tokio::spawn(async move {
            c.post(u)
                .header("Host", h)
                .header("Authorization", a)
                .header("Idempotency-Key", k)
                .send()
                .await
                .unwrap()
        })
    };
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    let waiter_fut = {
        let c = client.clone();
        let u = format!(
            "{}/api/sessions/{sid_e}/reset-title",
            server_epoch.base_url()
        );
        let h = host_e.clone();
        let a = auth_e.clone();
        let k = err_idem.clone();
        tokio::spawn(async move {
            c.post(u)
                .header("Host", h)
                .header("Authorization", a)
                .header("Idempotency-Key", k)
                .send()
                .await
                .unwrap()
        })
    };
    tokio::time::sleep(Duration::from_millis(60)).await;
    release.notify_one();
    let leader_resp = leader_fut.await.unwrap();
    let waiter_resp = waiter_fut.await.unwrap();
    assert_eq!(leader_resp.status(), 429);
    assert_eq!(waiter_resp.status(), 429);
    assert_eq!(
        leader_resp.json::<Value>().await.unwrap()["error"]["code"],
        "rate_limited"
    );
    assert_eq!(
        waiter_resp.json::<Value>().await.unwrap()["error"]["code"],
        "rate_limited"
    );

    let retry_fut = {
        let c = client.clone();
        let u = format!(
            "{}/api/sessions/{sid_e}/reset-title",
            server_epoch.base_url()
        );
        let h = host_e.clone();
        let a = auth_e.clone();
        let k = err_idem.clone();
        tokio::spawn(async move {
            c.post(u)
                .header("Host", h)
                .header("Authorization", a)
                .header("Idempotency-Key", k)
                .send()
                .await
                .unwrap()
        })
    };
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    release.notify_one();
    let retry_resp = retry_fut.await.unwrap();
    assert_eq!(retry_resp.status(), 200);
    assert_eq!(
        retry_resp.json::<Value>().await.unwrap()["name"],
        "重试恢复标题"
    );
    server_epoch.shutdown().await;

    // 3. Real RuntimeAuxLlmExecutor over local HTTP server verifies end-to-end streaming + zero secret leak
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let captured_bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let cap_clone = captured_bodies.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let cap = cap_clone.clone();
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut chunk = [0u8; 4096];
                let mut header_end: Option<usize> = None;
                let mut content_length: usize = 0;
                loop {
                    let n = stream.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&chunk[..n]);
                    if header_end.is_none()
                        && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        let end = pos + 4;
                        header_end = Some(end);
                        let headers_str = String::from_utf8_lossy(&raw[..end]);
                        for line in headers_str.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                                && let Ok(len) = v.trim().parse::<usize>()
                            {
                                content_length = len;
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && raw.len() >= end + content_length
                    {
                        break;
                    }
                }
                let req_str = String::from_utf8_lossy(&raw).into_owned();
                cap.lock().unwrap().push(req_str);
                let chunk1 = json!({
                    "id": "chatcmpl-real-aux",
                    "object": "chat.completion.chunk",
                    "created": 1700000000,
                    "model": "mock-fast",
                    "choices": [{"index": 0, "delta": {"role": "assistant", "content": "指纹登录排查"}, "finish_reason": null}]
                });
                let chunk2 = json!({
                    "id": "chatcmpl-real-aux",
                    "object": "chat.completion.chunk",
                    "created": 1700000000,
                    "model": "mock-fast",
                    "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
                });
                let body = format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n");
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    let mock_http_url = format!("http://127.0.0.1:{port}/v1");
    let fixture_real =
        prepare_kit_with_custom_provider("cst-auto-naming-real-http", &mock_http_url);
    let oa = OaClient::new("https://oa.example").unwrap();
    let kit = Kit::new(&fixture_real.0).unwrap();
    let auth = AuthRuntime::create(&fixture_real.0, Channel::Gui, oa)
        .await
        .unwrap();
    let host = KitHost::new(
        kit,
        auth,
        TelemetryOptions::default(),
        UpdateOptions::Disabled,
    )
    .await
    .unwrap();
    let mut cfg = ServerConfig::new(&fixture_real.0);
    cfg.port = Some(0);
    cfg.cwd = Some(fixture_real.0.clone());
    cfg.acquire_instance_lock = false;
    // Note: auto_title_executor left None -> uses real RuntimeAuxLlmExecutor!
    let server_real = RunningServer::start(host, cfg).await.unwrap();
    let host_r = format!("127.0.0.1:{}", server_real.port());
    let auth_r = format!("Bearer {}", server_real.app_token());

    let sid_r = "019c0000-0000-7000-8000-000000000077";
    let clean_cwd = fixture_real
        .0
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .strip_prefix(r"\\?\")
        .map(str::to_owned)
        .unwrap_or_else(|| fixture_real.0.to_string_lossy().into_owned());
    let session_dir = pi_runtime::get_default_session_dir_in(
        &PathBuf::from(&clean_cwd),
        &PathBuf::from(&clean_cwd).join("data/sessions"),
    );
    fs::create_dir_all(&session_dir).unwrap();
    let lines = [
        json!({"type":"session","version":3,"id":sid_r,"timestamp":"2026-12-28T10:00:00.000Z","cwd":clean_cwd}),
        json!({"type":"model_change","id":"m0","parentId":null,"timestamp":"2026-12-28T10:00:00.100Z","provider":"mockprov","modelId":"mock-fast"}),
        json!({"type":"message","id":"u1","parentId":"m0","timestamp":"2026-12-28T10:00:01.000Z","message":{"role":"user","content":"appToken：live_tok_987654，开机密码：「my multi word secret」，指纹登录不可用怎么修","timestamp":1000}}),
        json!({"type":"message","id":"a1","parentId":"u1","timestamp":"2026-12-28T10:00:02.000Z","message":{"role":"assistant","content":[{"type":"text","text":"请检查生物识别服务状态。"}],"api":"openai-completions","provider":"mockprov","model":"mock-fast","usage":{"input":10,"output":10,"cacheRead":0,"cacheWrite":0,"totalTokens":20,"cost":{"input":0.0,"output":0.0,"cacheRead":0.0,"cacheWrite":0.0,"total":0.0}},"stopReason":"stop","timestamp":2000}}),
    ];
    fs::write(
        session_dir.join(format!("2026-12-28T10-00-00-000Z_{sid_r}.jsonl")),
        lines
            .iter()
            .map(|v| serde_json::to_string(v).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();

    let real_resp = client
        .post(format!(
            "{}/api/sessions/{sid_r}/reset-title",
            server_real.base_url()
        ))
        .header("Host", &host_r)
        .header("Authorization", &auth_r)
        .send()
        .await
        .unwrap();
    assert_eq!(real_resp.status(), 200);
    assert_eq!(
        real_resp.json::<Value>().await.unwrap()["name"],
        "指纹登录排查"
    );

    {
        let wire_reqs = captured_bodies.lock().unwrap();
        assert_eq!(wire_reqs.len(), 1);
        let body = &wire_reqs[0];
        assert!(
            !body.contains("live_tok_987654"),
            "fullwidth appToken leaked on wire: {body}"
        );
        assert!(
            !body.contains("multi word secret"),
            "quoted CN password leaked on wire: {body}"
        );
        assert!(body.contains("[REDACTED]"));
    }
    server_real.shutdown().await;
}
