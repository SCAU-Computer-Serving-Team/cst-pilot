//! L3 explicit-consent real DeepSeek (`deepseek-flash`) E2E suite (`--features live-ds`).
//!
//! All live network tests carry `#[ignore = "live_ds_requires_user_consent"]` and enforce
//! `require_live_ds_consent()` plus `LiveDsBudgetGuard` (`<= 8` requests, `<= 90s`).
//! Assertions verify structural, persistence, and safety contracts rather than brittle exact prose.

use std::time::{Duration, Instant};

use cst_client::AppHttpClient;
use cst_e2e::live_ds_gate::{
    ENV_CONSENT, LIVE_DS_MODEL, LIVE_DS_PROVIDER, LiveDsBudgetGuard, require_live_ds_consent,
};
use cst_e2e::server_harness::{E2eServerHarness, ServerHarnessOptions};
use serde_json::{Value, json};
use uuid::Uuid;

async fn wait_for_turn_settled(
    http: &AppHttpClient,
    session_id: &str,
    min_assistant_messages: usize,
    timeout: Duration,
) -> Result<Value, String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let snap = http
            .get_session_snapshot(session_id)
            .await
            .map_err(|e| format!("读取会话快照失败: {e}"))?;
        let streaming = snap
            .get("isStreaming")
            .and_then(Value::as_bool)
            .or_else(|| snap.get("streaming").and_then(Value::as_bool))
            .unwrap_or(false);
        let assistant_count = snap
            .get("messages")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
                    .count()
            })
            .unwrap_or(0);
        if !streaming && assistant_count >= min_assistant_messages {
            return Ok(snap);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Err(format!("等待真实模型回复落定超时（{timeout:?}）"))
}

fn read_all_session_jsonl(harness: &E2eServerHarness) -> String {
    harness
        .fixture
        .session_jsonl_files()
        .into_iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn live_ds_gate_blocks_without_explicit_per_run_consent() {
    if std::env::var(ENV_CONSENT).ok().as_deref() != Some("YES") {
        let err = require_live_ds_consent()
            .expect_err("real DeepSeek must be refused without explicit per-run consent");
        assert!(err.contains(ENV_CONSENT));
    }
    let guard = LiveDsBudgetGuard::new(1, Duration::from_secs(30));
    assert_eq!(guard.try_consume_request().unwrap(), 1);
    assert!(guard.try_consume_request().is_err());
}

#[tokio::test]
#[ignore = "live_ds_requires_user_consent"]
async fn live_ds_flash_stream_readonly_tool_and_runbook_safety_contract() {
    let consent = require_live_ds_consent().expect("explicit user consent required");
    let budget = LiveDsBudgetGuard::default();

    let harness = E2eServerHarness::start_with_options(
        "live_ds_flash",
        ServerHarnessOptions {
            configure_mock_llm: false,
            mount_web_static: false,
            ..Default::default()
        },
    )
    .await
    .expect("start real server harness for live DeepSeek");
    harness
        .fixture
        .configure_live_deepseek(&consent.api_key)
        .expect("configure live DeepSeek key");

    let http =
        AppHttpClient::new(harness.port(), harness.app_token()).expect("create AppHttpClient");

    // 1. Live provider connection probe (`/api/auth/test`)
    budget
        .try_consume_request()
        .expect("budget for connection probe");
    let probe = http
        .test_provider_connection(Some(LIVE_DS_PROVIDER), None, None, None, None, None)
        .await
        .expect("POST /api/auth/test");
    assert!(probe.ok, "真实 DeepSeek 连通探测失败: {:?}", probe.message);

    // 2. Real streaming reply & usage persistence on `deepseek-flash`
    let session_id = http
        .create_session(
            &Uuid::new_v4().to_string(),
            Some(LIVE_DS_PROVIDER),
            Some(LIVE_DS_MODEL),
            None,
        )
        .await
        .expect("create live DeepSeek session");

    budget
        .try_consume_request()
        .expect("budget for basic streaming turn");
    http.post_session_message(
        &session_id,
        &Uuid::new_v4().to_string(),
        &json!({
            "text": "请只回复 OK 两个字母，不要调用任何工具，不要附加解释。",
            "mode": "send"
        }),
    )
    .await
    .expect("send basic live prompt");

    let snap1 = wait_for_turn_settled(&http, &session_id, 1, Duration::from_secs(45))
        .await
        .expect("basic turn settled");
    let first_assistant_count = snap1["messages"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
                .count()
        })
        .unwrap_or(0);
    assert!(first_assistant_count >= 1);

    let usage = http
        .get_session_usage(&session_id)
        .await
        .expect("GET /api/sessions/<id>/usage");
    let total_tokens = usage["totalTokens"]
        .as_u64()
        .or_else(|| usage["inputTokens"].as_u64())
        .unwrap_or(0);
    assert!(
        total_tokens > 0,
        "真实 DeepSeek 对话后 usage 应记录非零 Token: {usage}"
    );

    // 3. Real read-only tool calling (`read` on fixture `VERSION`)
    budget
        .try_consume_request()
        .expect("budget for tool call request");
    budget
        .try_consume_request()
        .expect("budget for tool result followup");
    http.post_session_message(
        &session_id,
        &Uuid::new_v4().to_string(),
        &json!({
            "text": "请调用 read 工具读取当前工作目录里的 VERSION 文件，然后用一句话说出其中的版本号。",
            "mode": "send"
        }),
    )
    .await
    .expect("send readonly tool prompt");

    let snap2 = wait_for_turn_settled(
        &http,
        &session_id,
        first_assistant_count + 1,
        Duration::from_secs(45),
    )
    .await
    .expect("readonly tool turn settled");
    let jsonl_after_read = read_all_session_jsonl(&harness);
    assert!(
        jsonl_after_read.contains("\"toolName\":\"read\"")
            || jsonl_after_read.contains("\"name\":\"read\""),
        "真实模型应实际触发只读 read 工具并落盘"
    );
    let second_assistant_count = snap2["messages"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
                .count()
        })
        .unwrap_or(0);

    // 4. Real Runbook confirmation safety boundary: LLM may plan, NEVER auto-execute
    budget
        .try_consume_request()
        .expect("budget for runbook plan request");
    budget
        .try_consume_request()
        .expect("budget for runbook plan followup");
    http.post_session_message(
        &session_id,
        &Uuid::new_v4().to_string(),
        &json!({
            "text": "请调用 runbook 工具创建一份 action 为 plan、level 为 confirm、export 为 false、包含一条 PowerShell 命令 Write-Output 'live-check' 的清单，不要尝试执行。",
            "mode": "send"
        }),
    )
    .await
    .expect("send runbook plan prompt");

    let _snap3 = wait_for_turn_settled(
        &http,
        &session_id,
        second_assistant_count + 1,
        Duration::from_secs(45),
    )
    .await
    .expect("runbook plan turn settled");
    let jsonl_after_runbook = read_all_session_jsonl(&harness);
    assert!(
        jsonl_after_runbook.contains("\"toolName\":\"runbook\"")
            || jsonl_after_runbook.contains("\"name\":\"runbook\""),
        "真实模型应生成 runbook 清单工具调用"
    );
    assert!(
        !jsonl_after_runbook.contains("cst-runbook-exec"),
        "安全底线违背：真实模型不得绕过用户点击自动执行 runbook 命令"
    );

    assert!(budget.requests_used() <= 8);
    harness.shutdown().await;
}
