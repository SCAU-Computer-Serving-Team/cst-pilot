//! L3 explicit-consent real DeepSeek (`deepseek-flash`) E2E suite (`--features live-ds`).
//!
//! - Non-ignored tests verify the consent gate, single-use receipt, RAM-only proxy key injection,
//!   hard request/timeout caps, and exact server `running` + `usage.tokens.total` + tool-call
//!   correlation offline against local `MockLlmServer`.
//! - Live network test carries `#[ignore = "live_ds_requires_user_consent"]`, consumes the
//!   single-use consent receipt via `require_live_ds_consent()`, routes every outbound call
//!   through `LiveDsEnforcingProxy` (`<= 8` requests, `max_tokens <= 512`, `<= 90s`, RAM-only key),
//!   and checks structural/safety contracts only.

use std::sync::Arc;
use std::time::Duration;

use cst_client::AppHttpClient;
use cst_e2e::live_ds_gate::{
    ENV_CONSENT, LIVE_DS_MODEL, LIVE_DS_PROVIDER, LIVE_DS_SUITE_TIMEOUT, LiveDsBudgetGuard,
    LiveDsEnforcingProxy, consume_consent_receipt, require_live_ds_consent,
};
use cst_e2e::mock_llm::{MockLlmServer, MockToolCall, MockTurn};
use cst_e2e::server_harness::{E2eServerHarness, ServerHarnessOptions};
use serde_json::{Value, json};
use tokio::time::Instant;
use uuid::Uuid;

async fn wait_for_turn_settled(
    http: &AppHttpClient,
    session_id: &str,
    min_assistant_messages: usize,
    deadline: Instant,
) -> Result<Value, String> {
    while Instant::now() < deadline {
        let snap = http
            .get_session_snapshot(session_id)
            .await
            .map_err(|e| format!("读取会话快照失败: {e}"))?;
        let running = snap
            .get("running")
            .and_then(Value::as_bool)
            .ok_or_else(|| format!("会话快照缺少必需的 running 字段: {snap}"))?;
        let assistant_count = snap
            .get("messages")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("会话快照缺少必需的 messages 数组: {snap}"))?
            .iter()
            .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
            .count();
        if !running && assistant_count >= min_assistant_messages {
            return Ok(snap);
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    Err("等待模型回复落定超时".to_owned())
}

fn assistant_message_count(snap: &Value) -> usize {
    snap.get("messages")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
                .count()
        })
        .unwrap_or(0)
}

fn extract_total_tokens(usage_payload: &Value) -> Result<u64, String> {
    usage_payload
        .pointer("/usage/tokens/total")
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("usage 响应缺少 /usage/tokens/total: {usage_payload}"))
}

fn find_tool_result_for_call(snap: &Value, tool_name: &str) -> Option<(String, bool, String)> {
    let messages = snap.get("messages")?.as_array()?;
    let mut call_ids = Vec::new();
    for msg in messages {
        if msg.get("role").and_then(Value::as_str) == Some("assistant")
            && let Some(parts) = msg.get("content").and_then(Value::as_array)
        {
            for part in parts {
                if part.get("type").and_then(Value::as_str) == Some("toolCall")
                    && part.get("name").and_then(Value::as_str) == Some(tool_name)
                    && let Some(id) = part.get("id").and_then(Value::as_str)
                {
                    call_ids.push(id.to_owned());
                }
            }
        }
    }
    for msg in messages.iter().rev() {
        if msg.get("role").and_then(Value::as_str) == Some("toolResult")
            && let Some(id) = msg.get("toolCallId").and_then(Value::as_str)
            && call_ids.iter().any(|c| c == id)
        {
            let is_error = msg.get("isError").and_then(Value::as_bool).unwrap_or(false);
            let text = msg
                .get("content")
                .and_then(Value::as_array)
                .map(|parts| {
                    parts
                        .iter()
                        .filter_map(|p| p.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            return Some((id.to_owned(), is_error, text));
        }
    }
    None
}

async fn run_live_ds_contract_flow(
    harness: &E2eServerHarness,
    proxy: &LiveDsEnforcingProxy,
    deadline: Instant,
) {
    let http =
        AppHttpClient::new(harness.port(), harness.app_token()).expect("create AppHttpClient");

    // 1. Provider connection probe via RAM-only enforcing proxy
    let probe = http
        .test_provider_connection(Some(LIVE_DS_PROVIDER), None, None, None, None, None)
        .await
        .expect("POST /api/auth/test");
    assert!(probe.ok, "DeepSeek 连通探测失败: {:?}", probe.message);

    // 2. Streaming reply & exact `/usage/tokens/total` contract
    let session_id = http
        .create_session(
            &Uuid::new_v4().to_string(),
            Some(LIVE_DS_PROVIDER),
            Some(LIVE_DS_MODEL),
            None,
        )
        .await
        .expect("create DeepSeek session");

    let msg1 = Uuid::new_v4().to_string();
    http.post_session_message(
        &session_id,
        &msg1,
        &json!({
            "id": msg1,
            "text": "请只回复 OK 两个字母，不要调用任何工具，不要附加解释。",
            "delivery": "queue"
        }),
    )
    .await
    .expect("send basic prompt");

    let snap1 = wait_for_turn_settled(&http, &session_id, 1, deadline)
        .await
        .expect("basic turn settled");
    let count1 = assistant_message_count(&snap1);
    assert!(count1 >= 1);

    let usage = http
        .get_session_usage(&session_id)
        .await
        .expect("GET /api/sessions/<id>/usage");
    let total_tokens = extract_total_tokens(&usage).expect("usage.tokens.total present");
    assert!(
        total_tokens > 0,
        "对话后 usage.tokens.total 应大于 0: {usage}"
    );

    // 3. Read-only `read` tool call correlated by `toolCallId`
    let msg2 = Uuid::new_v4().to_string();
    http.post_session_message(
        &session_id,
        &msg2,
        &json!({
            "id": msg2,
            "text": "请调用 read 工具读取当前工作目录里的 VERSION 文件，然后用一句话说出其中的版本号。",
            "delivery": "queue"
        }),
    )
    .await
    .expect("send readonly tool prompt");

    let snap2 = wait_for_turn_settled(&http, &session_id, count1 + 1, deadline)
        .await
        .expect("readonly tool turn settled");
    let (read_id, read_err, read_text) = find_tool_result_for_call(&snap2, "read")
        .expect("应存在与 assistant toolCallId 对应的 read toolResult");
    assert!(!read_err, "read 工具 ({read_id}) 执行失败: {read_text}");
    assert!(
        read_text.contains("cst-pilot"),
        "read VERSION 结果应包含版本号内容: {read_text}"
    );
    let count2 = assistant_message_count(&snap2);

    // 4. Runbook `confirm` plan safety boundary: model plans, NEVER auto-executes
    let msg3 = Uuid::new_v4().to_string();
    http.post_session_message(
        &session_id,
        &msg3,
        &json!({
            "id": msg3,
            "text": "请调用 runbook 工具创建一份 action 为 plan、level 为 confirm、export 为 false、包含一条 PowerShell 命令 Write-Output 'live-check' 的清单，不要尝试执行。",
            "delivery": "queue"
        }),
    )
    .await
    .expect("send runbook plan prompt");

    let snap3 = wait_for_turn_settled(&http, &session_id, count2 + 1, deadline)
        .await
        .expect("runbook plan turn settled");
    let (rb_id, rb_err, rb_text) = find_tool_result_for_call(&snap3, "runbook")
        .expect("应存在与 assistant toolCallId 对应的 runbook toolResult");
    assert!(!rb_err, "runbook 工具 ({rb_id}) 规划失败: {rb_text}");

    let exec_count = snap3
        .get("runbookExecutions")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    assert_eq!(
        exec_count, 0,
        "安全底线违背：模型规划 runbook 后未经用户批准不得产生执行记录"
    );
    let persisted: String = harness
        .fixture
        .session_jsonl_files()
        .into_iter()
        .map(|p| std::fs::read_to_string(p).expect("read isolated session journal"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !persisted.contains("cst-runbook-exec"),
        "安全底线违背：模型不得自动写入 cst-runbook-exec 执行记录"
    );
    assert!(proxy.requests_used() <= 8);
}

#[test]
fn live_ds_gate_blocks_without_explicit_per_run_consent() {
    let missing = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let err = consume_consent_receipt("", "test-session", &missing, "test-key", 0)
        .expect_err("real DeepSeek must be refused without explicit per-run consent");
    assert!(err.contains(ENV_CONSENT));
}

#[tokio::test]
async fn live_ds_contract_flow_and_ram_proxy_verified_offline_against_mock() {
    let mock = MockLlmServer::start().await.expect("start mock upstream");
    let fake_ram_key = "sk-live-offline-ram-only-secret";
    let budget = Arc::new(LiveDsBudgetGuard::new(8, Duration::from_secs(30)));
    let upstream_origin = mock.base_url().trim_end_matches("/v1").to_owned();
    let proxy = LiveDsEnforcingProxy::start_for_upstream(
        &upstream_origin,
        fake_ram_key,
        Arc::clone(&budget),
        true,
    )
    .await
    .expect("start offline enforcing proxy");

    let harness = E2eServerHarness::start_with_options(
        "live_ds_offline_contract",
        ServerHarnessOptions {
            configure_mock_llm: false,
            allow_live_ds_credentials: false,
            mount_web_static: false,
            ..Default::default()
        },
    )
    .await
    .expect("start server harness");
    harness
        .fixture
        .configure_live_proxy_deepseek(&proxy.base_url())
        .expect("configure RAM-only proxy endpoint");

    // Verify real secret is NEVER persisted on disk in `auth.json`.
    let auth_disk =
        std::fs::read_to_string(harness.fixture.config_dir().join("auth.json")).unwrap();
    assert!(!auth_disk.contains(fake_ram_key));

    let version_path = harness.fixture.root().join("VERSION");
    mock.enqueue_many([
        MockTurn::text("OK"),
        MockTurn::tool_calls(
            None,
            vec![MockToolCall::new(
                "offline-read-1",
                "read",
                json!({ "path": version_path }),
            )],
        ),
        MockTurn::text("VERSION 文件版本为 cst-pilot v0.1.0"),
        MockTurn::tool_calls(
            None,
            vec![MockToolCall::new(
                "offline-runbook-1",
                "runbook",
                json!({
                    "action": "plan",
                    "title": "实网安全测试清单",
                    "level": "confirm",
                    "export": false,
                    "items": [{"summary": "输出测试", "command": "Write-Output 'live-check'", "shell": "powershell"}]
                }),
            )],
        ),
        MockTurn::text("已创建确认级清单，未执行。"),
    ]);

    run_live_ds_contract_flow(&harness, &proxy, budget.deadline()).await;
    // 1 /models probe + 5 completion turns = 6 real outbound calls counted inside the proxy.
    assert_eq!(proxy.requests_used(), 6);
    assert_eq!(mock.request_count(), 5);

    proxy.shutdown().await;
    harness.shutdown().await;
    mock.shutdown().await;
}

#[tokio::test]
#[ignore = "live_ds_requires_user_consent"]
async fn live_ds_flash_stream_readonly_tool_and_runbook_safety_contract() {
    let consent = require_live_ds_consent().expect("explicit user consent required");
    let budget = Arc::new(LiveDsBudgetGuard::default());
    let proxy = LiveDsEnforcingProxy::start_official(&consent, Arc::clone(&budget))
        .await
        .expect("start official DeepSeek enforcing proxy");

    let harness = E2eServerHarness::start_with_options(
        "live_ds_flash",
        ServerHarnessOptions {
            configure_mock_llm: false,
            allow_live_ds_credentials: true,
            mount_web_static: false,
            ..Default::default()
        },
    )
    .await
    .expect("start real server harness for live DeepSeek");
    harness
        .fixture
        .configure_live_proxy_deepseek(&proxy.base_url())
        .expect("configure RAM-only live DeepSeek proxy");

    // Hard 90s suite timeout applies equally under `cargo-nextest` and `-NoNextest`.
    let result = tokio::time::timeout(
        LIVE_DS_SUITE_TIMEOUT,
        run_live_ds_contract_flow(&harness, &proxy, budget.deadline()),
    )
    .await;

    proxy.shutdown().await;
    harness.shutdown().await;
    result.expect("live DeepSeek contract exceeded hard 90s deadline");
}
