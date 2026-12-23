use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use pi_ai::api::{
    SseParser, anthropic_messages, clamp_max_tokens_to_context, google_generative_ai,
    openai_completions, openai_responses,
};
use pi_ai::*;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn read_http_request(socket: &mut tokio::net::TcpStream) -> String {
    let mut request = Vec::new();
    loop {
        let mut buf = [0u8; 4096];
        let n = socket.read(&mut buf).await.unwrap();
        if n == 0 {
            break;
        }
        request.extend_from_slice(&buf[..n]);
        if let Some(i) = request.windows(4).position(|s| s == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&request[..i]);
            let size: usize = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse().unwrap())
                })
                .unwrap_or(0);
            if request.len() >= i + 4 + size {
                break;
            }
        }
    }
    String::from_utf8(request).unwrap()
}

async fn spawn_scripted_server(
    responses: Vec<(u16, &'static str, String)>,
) -> (String, tokio::task::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for (status, content_type, body) in responses {
            let (mut socket, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut socket).await;
            requests.push(req);
            let status_text = match status {
                200 => "OK",
                400 => "Bad Request",
                503 => "Service Unavailable",
                _ => "Status",
            };
            let wire = format!(
                "HTTP/1.1 {status} {status_text}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(wire.as_bytes()).await.unwrap();
        }
        requests
    });
    (url, server)
}

fn base_model(provider: &str, api_name: &str, base_url: String) -> Model {
    let models = Models::default();
    let mut model = faux::register_faux_provider(&models).model;
    model.provider = provider.into();
    model.api = api_name.into();
    model.base_url = base_url;
    model.context_window = 200_000;
    model.max_tokens = 16_384;
    model
}

#[test]
fn s1_1_max_tokens_clamp_uses_15pct_margin_and_32k_cap() {
    let mut model = base_model(
        "anthropic",
        known_api::ANTHROPIC_MESSAGES,
        "http://127.0.0.1".into(),
    );
    model.context_window = 100_000;
    model.max_tokens = 64_000;
    // Empty context: margin = 100_000 * 0.15 = 15_000, available = 85_000 >= 64_000.
    let empty = TranscriptContext::default();
    assert_eq!(clamp_max_tokens_to_context(&model, &empty, 64_000), 64_000);

    // Huge context window (2M): 1,900,000 reported input tokens makes 15% ratio margin exceed
    // remaining space, so clamping uses min(32,768, fixed_room) = 32,768.
    model.context_window = 2_000_000;
    let mut prev = AssistantMessage::new_pending(&model);
    prev.stop_reason = StopReason::Stop;
    prev.usage.total_tokens = 1_900_000;
    let ctx = normalize_context(&Context {
        system_prompt: None,
        messages: vec![Message::Assistant(prev)],
        tools: None,
    });
    let clamped = clamp_max_tokens_to_context(&model, &ctx, 64_000);
    assert_eq!(clamped, 32_768);

    // Mid-sized context (200K) with 120K input: 15% ratio margin = 18K -> room = 62K (< 64K).
    model.context_window = 200_000;
    let mut mid = AssistantMessage::new_pending(&model);
    mid.stop_reason = StopReason::Stop;
    mid.usage.total_tokens = 120_000;
    let mid_ctx = normalize_context(&Context {
        system_prompt: None,
        messages: vec![Message::Assistant(mid)],
        tools: None,
    });
    assert_eq!(
        clamp_max_tokens_to_context(&model, &mid_ctx, 64_000),
        62_000
    );
}

#[test]
fn s1_2_s1_3_overflow_and_retry_boundaries() {
    let mut msg = AssistantMessage::new_pending(&base_model(
        "openai",
        known_api::OPENAI_RESPONSES,
        "http://127.0.0.1".into(),
    ));
    msg.stop_reason = StopReason::Error;

    // Word boundary excludes plugin_request_too_large.
    msg.error_message = Some("plugin_request_too_large: upload rejected".into());
    assert!(!is_context_overflow(&msg, None));

    msg.error_message = Some("request_too_large: context limit exceeded".into());
    assert!(is_context_overflow(&msg, None));

    msg.error_message = Some("decoded body exceeds 33554432 bytes".into());
    assert!(is_context_overflow(&msg, None));

    // Retry rules: 525, socket codes (word boundary), schema_enforcement_failed, MALFORMED_RESPONSE.
    let retryable = |err: &str| {
        let mut m = msg.clone();
        m.error_message = Some(err.to_owned());
        is_retryable_assistant_error(&m)
    };
    assert!(retryable("HTTP 525 SSL Handshake Failed"));
    assert!(retryable("read ECONNRESET on upstream socket"));
    assert!(!retryable("MY_ECONNRESET_CUSTOM_TOKEN"));
    assert!(retryable("schema_enforcement_failed"));
    assert!(retryable("Provider stopped with: MALFORMED_RESPONSE"));
}

#[test]
fn s1_4_strict_schema_rejects_untyped_nodes_and_preserves_non_strict_defs() {
    let mut untyped_tool = Tool {
        name: "search".into(),
        description: "search".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "items": { "type": "array", "items": {} }
            }
        }),
        constrained_sampling: Some(ToolConstrainedSampling::Config(
            ConstrainedSamplingConfig::JsonSchema {
                strict: "prefer".into(),
            },
        )),
    };

    // OpenAI Completions & Responses fall back cleanly when strict: "prefer" hits untyped items: {}.
    let comp_tools = openai_completions::convert_completions_tools(&[untyped_tool.clone()], true);
    assert_eq!(comp_tools[0]["function"]["strict"], json!(false));

    let resp_tools = openai_responses::convert_responses_tools(&[untyped_tool.clone()], true);
    assert_eq!(resp_tools[0]["strict"], json!(false));

    // Anthropic non-strict tools preserve $defs, $schema, and additionalProperties while dropping root anyOf.
    untyped_tool.parameters = json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "$defs": { "Item": { "type": "string" } },
        "type": "object",
        "properties": { "a": { "$ref": "#/$defs/Item" } },
        "additionalProperties": false,
        "anyOf": [{ "required": ["a"] }]
    });
    let mut model = base_model(
        "anthropic",
        known_api::ANTHROPIC_MESSAGES,
        "http://127.0.0.1".into(),
    );
    model.compat = Some(ProviderCompat {
        supports_strict_tools: Some(true),
        ..Default::default()
    });
    let ctx = normalize_context(&Context {
        system_prompt: None,
        messages: vec![Message::User(UserMessage::new("hi"))],
        tools: Some(vec![untyped_tool]),
    });
    let payload = anthropic_messages::build_anthropic_params(&model, &ctx, None);
    let schema = &payload["tools"][0]["input_schema"];
    assert_eq!(
        schema["$schema"],
        json!("http://json-schema.org/draft-07/schema#")
    );
    assert!(schema.get("$defs").is_some());
    assert_eq!(schema["additionalProperties"], json!(false));
    assert!(schema.get("anyOf").is_none());
    assert!(payload["tools"][0].get("strict").is_none());
}

#[tokio::test]
async fn s1_4_anthropic_strict_tool_fallback_and_session_cleanup() {
    let ok_sse = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"model\":\"claude-opus-5-6\",\"usage\":{\"input_tokens\":5,\"output_tokens\":0}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    )
    .to_owned();

    let err_400 = json!({
        "type": "error",
        "error": {
            "type": "invalid_request_error",
            "message": "The compiled grammar is too large for strict tools"
        }
    })
    .to_string();

    let (url, server) = spawn_scripted_server(vec![
        (400, "application/json", err_400),
        (200, "text/event-stream", ok_sse.clone()),
        (200, "text/event-stream", ok_sse),
    ])
    .await;

    let mut model = base_model("anthropic", known_api::ANTHROPIC_MESSAGES, url);
    model.id = "claude-opus-5-6".into();
    model.compat = Some(ProviderCompat {
        supports_strict_tools: Some(true),
        ..Default::default()
    });
    let strict_tool = Tool {
        name: "read".into(),
        description: "read".into(),
        parameters: json!({
            "type": "object",
            "properties": { "path": { "type": "string" } },
            "required": ["path"]
        }),
        constrained_sampling: Some(ToolConstrainedSampling::Config(
            ConstrainedSamplingConfig::JsonSchema {
                strict: "prefer".into(),
            },
        )),
    };
    let ctx = normalize_context(&Context {
        system_prompt: None,
        messages: vec![Message::User(UserMessage::new("read a.txt"))],
        tools: Some(vec![strict_tool]),
    });

    let session_id = "strict-fallback-session-test";
    let observed_statuses = Arc::new(Mutex::new(Vec::<u16>::new()));
    let statuses_ref = observed_statuses.clone();
    let opts = StreamOptions {
        api_key: Some("sk-ant-test".into()),
        session_id: Some(session_id.into()),
        on_response: Some(Arc::new(move |resp, _| {
            statuses_ref.lock().unwrap().push(resp.status);
            Box::pin(async {})
        })),
        ..Default::default()
    };

    let msg1 = anthropic_messages::stream(&model, &ctx, Some(&opts))
        .result()
        .await;
    assert_eq!(msg1.stop_reason, StopReason::Stop);
    assert!(
        msg1.diagnostics
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .any(|d| d.kind == "anthropic_strict_tools_fallback")
    );
    // S1-8: on_response must see both the 400 error response and the 200 fallback response.
    assert_eq!(*observed_statuses.lock().unwrap(), vec![400, 200]);

    // Second request in same session starts non-strict immediately.
    let msg2 = anthropic_messages::stream(&model, &ctx, Some(&opts))
        .result()
        .await;
    assert_eq!(msg2.stop_reason, StopReason::Stop);

    let requests = server.await.unwrap();
    assert_eq!(requests.len(), 3);
    let body0: serde_json::Value =
        serde_json::from_str(requests[0].split("\r\n\r\n").nth(1).unwrap()).unwrap();
    let body1: serde_json::Value =
        serde_json::from_str(requests[1].split("\r\n\r\n").nth(1).unwrap()).unwrap();
    let body2: serde_json::Value =
        serde_json::from_str(requests[2].split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(body0["tools"][0]["strict"], json!(true));
    assert!(body1["tools"][0].get("strict").is_none());
    assert!(body2["tools"][0].get("strict").is_none());

    // cleanup_session_resources resets session strict-tool fallback state.
    cleanup_session_resources(Some(session_id));
    assert!(!api::strict_tool_rejections::have_strict_tools_been_rejected(Some(session_id)));
}

fn sampling_tool(name: &str, strict: &str, parameters: serde_json::Value) -> Tool {
    Tool {
        name: name.into(),
        description: name.into(),
        parameters,
        constrained_sampling: Some(ToolConstrainedSampling::Config(
            ConstrainedSamplingConfig::JsonSchema {
                strict: strict.into(),
            },
        )),
    }
}

#[test]
fn strict_tools_preserve_nullable_constraints_and_fallback_per_tool() {
    let model = base_model(
        "openai-codex",
        known_api::OPENAI_CODEX_RESPONSES,
        "http://127.0.0.1".into(),
    );
    let ctx = normalize_context(&Context {
        system_prompt: None,
        messages: vec![Message::User(UserMessage::new("hi"))],
        tools: Some(vec![
            sampling_tool(
                "valid",
                "prefer",
                json!({"type":"object", "properties": {
                    "a":{"type":["string","null"],"enum":["x"]},
                    "b":{"type":["string","null"],"const":"x"},
                    "c":{"type":["string","null"],"enum":[null,"x"]}
                }}),
            ),
            sampling_tool(
                "fallback",
                "prefer",
                json!({"type":"object","additionalProperties":true}),
            ),
        ]),
    });
    let payload = openai_responses::build_responses_params(&model, &ctx, None);
    assert_eq!(payload["tools"][0]["strict"], true);
    assert_eq!(payload["tools"][1]["strict"], false);
    let props = &payload["tools"][0]["parameters"]["properties"];
    for key in ["a", "b"] {
        assert_eq!(props[key]["anyOf"][1], json!({"type":"null"}));
    }
    assert!(props["c"].get("anyOf").is_none());
}

#[tokio::test]
async fn required_strict_error_stops_all_four_transports_before_payload_hook() {
    let ctx = normalize_context(&Context {
        system_prompt: None,
        messages: vec![Message::User(UserMessage::new("hi"))],
        tools: Some(vec![
            sampling_tool("ok", "prefer", json!({"type":"object"})),
            sampling_tool(
                "bad",
                "require",
                json!({"type":"object","additionalProperties":true}),
            ),
        ]),
    });
    let opts = StreamOptions {
        api_key: Some("test".into()),
        on_payload: Some(Arc::new(|_, _| panic!("invalid payload"))),
        ..Default::default()
    };
    let mut model = base_model(
        "test",
        known_api::OPENAI_RESPONSES,
        "http://127.0.0.1".into(),
    );
    model.compat = Some(ProviderCompat {
        supports_strict_mode: Some(true),
        ..Default::default()
    });
    for stream in [
        openai_completions::stream,
        openai_responses::stream,
        google_generative_ai::stream,
        api::google_vertex::stream,
    ] {
        let out = stream(&model, &ctx, Some(&opts)).result().await;
        assert_eq!(out.stop_reason, StopReason::Error);
        assert!(
            out.error_message
                .as_deref()
                .unwrap()
                .contains("Tool \"bad\""),
            "{:?}",
            out.error_message
        );
    }
}

#[tokio::test]
async fn response_hook_can_be_cancelled_on_http_error() {
    let (url, server) = spawn_scripted_server(vec![(400, "application/json", "{}".into())]).await;
    let model = base_model("openai", known_api::OPENAI_RESPONSES, url.clone());
    let token = tokio_util::sync::CancellationToken::new();
    let cancel = token.clone();
    let opts = StreamOptions {
        on_response: Some(Arc::new(move |resp, _| {
            assert_eq!(resp.status, 400);
            cancel.cancel();
            Box::pin(std::future::pending())
        })),
        ..Default::default()
    };
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        api::send_with_retry_observed(
            &reqwest::Client::new(),
            &url,
            Default::default(),
            &json!({}),
            None,
            0,
            None,
            Some(&token),
            Some(&opts),
            Some(&model),
        ),
    )
    .await
    .unwrap();
    assert_eq!(result.unwrap_err().message, "Request was aborted");
    server.await.unwrap();
}

#[test]
fn s1_5_google_urlsafe_signature_validated_mode_and_prompt_feedback() {
    let mut gemini = base_model(
        "google",
        known_api::GOOGLE_GENERATIVE_AI,
        "https://generativelanguage.googleapis.com/v1beta".into(),
    );
    gemini.id = "gemini-3-pro".into();
    gemini.reasoning = true;

    let strict_tool = Tool {
        name: "lookup".into(),
        description: "lookup".into(),
        parameters: json!({
            "type": "object",
            "properties": { "id": { "type": "string" }, "tag": {"type":"string","const":"x"} },
            "required": ["id"]
        }),
        constrained_sampling: Some(ToolConstrainedSampling::Config(
            ConstrainedSamplingConfig::JsonSchema {
                strict: "prefer".into(),
            },
        )),
    };
    let mut prev_assistant = AssistantMessage::new_pending(&gemini);
    prev_assistant.stop_reason = StopReason::Stop;
    prev_assistant
        .content
        .push(ContentBlock::Thinking(ThinkingContent {
            thinking: "plan".into(),
            thinking_signature: Some("abc-_DEF123456==".into()),
            redacted: None,
        }));
    let ctx = normalize_context(&Context {
        system_prompt: None,
        messages: vec![
            Message::User(UserMessage::new("q")),
            Message::Assistant(prev_assistant),
            Message::User(UserMessage::new("next")),
        ],
        tools: Some(vec![strict_tool]),
    });

    let payload = google_generative_ai::build_google_params(&gemini, &ctx, None);
    assert_eq!(
        payload["toolConfig"]["functionCallingConfig"]["mode"],
        json!("VALIDATED")
    );
    let schema = &payload["tools"][0]["functionDeclarations"][0]["parametersJsonSchema"];
    assert_eq!(schema["required"], json!(["id", "tag"]));
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(
        schema["properties"]["tag"]["anyOf"][0]["enum"],
        json!(["x"])
    );
    assert_eq!(schema["properties"]["tag"]["anyOf"][1]["type"], "null");
    let wire_json = serde_json::to_string(&payload["contents"]).unwrap();
    assert!(
        wire_json.contains("abc-_DEF123456=="),
        "URL-safe Base64 thoughtSignature must be preserved"
    );

    let blocked_sse = "data: {\"promptFeedback\":{\"blockReason\":\"SAFETY\",\"blockReasonMessage\":\"Blocked by safety filter\"}}\n\n";
    let mut out = AssistantMessage::new_pending(&gemini);
    let err = google_generative_ai::process_google_sse_events(
        &SseParser::new().feed(blocked_sse),
        &mut out,
        &create_assistant_message_event_stream(),
        &gemini,
    )
    .unwrap_err();
    assert!(err.contains("SAFETY"));
    assert!(err.contains("Blocked by safety filter"));
}

#[test]
fn s1_6_openai_completions_reasoning_details_copilot_opaque_and_openrouter_malformed() {
    // Distinct index reasoning_details + signature-only reasoning.text
    let model = base_model(
        "openrouter",
        known_api::OPENAI_COMPLETIONS,
        "https://openrouter.ai/api/v1".into(),
    );
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"reasoning_details\":[{\"type\":\"reasoning.text\",\"index\":0,\"text\":\"step1\"}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"reasoning_details\":[{\"type\":\"reasoning.text\",\"index\":1,\"signature\":\"sig_only\"}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\n",
    );
    let mut out = AssistantMessage::new_pending(&model);
    openai_completions::process_completions_sse_events(
        &SseParser::new().feed(sse),
        &mut out,
        &create_assistant_message_event_stream(),
        &model,
    )
    .unwrap();
    let wire = openai_completions::convert_completions_messages(
        &model,
        &normalize_context(&Context {
            system_prompt: None,
            messages: vec![Message::Assistant(out)],
            tools: None,
        }),
    );
    let details = wire[0]["reasoning_details"].as_array().unwrap();
    assert_eq!(details.len(), 2);
    assert_eq!(details[0]["text"], json!("step1"));
    assert_eq!(details[1]["signature"], json!("sig_only"));

    // OpenRouter native_finish_reason MALFORMED_RESPONSE with empty content -> error
    let malformed_sse = "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\",\"native_finish_reason\":\"MALFORMED_RESPONSE\"}]}\n\n";
    let mut malformed_out = AssistantMessage::new_pending(&model);
    let err = openai_completions::process_completions_sse_events(
        &SseParser::new().feed(malformed_sse),
        &mut malformed_out,
        &create_assistant_message_event_stream(),
        &model,
    )
    .unwrap_err();
    assert!(err.contains("MALFORMED_RESPONSE"));

    // Copilot reasoning_opaque capture and replay
    let copilot = base_model(
        "github-copilot",
        known_api::OPENAI_COMPLETIONS,
        "https://api.githubcopilot.com".into(),
    );
    let copilot_sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"reasoning_text\":\"think\",\"reasoning_opaque\":\"opaque_tok_1\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"answer\"},\"finish_reason\":\"stop\"}]}\n\n",
    );
    let mut copilot_out = AssistantMessage::new_pending(&copilot);
    openai_completions::process_completions_sse_events(
        &SseParser::new().feed(copilot_sse),
        &mut copilot_out,
        &create_assistant_message_event_stream(),
        &copilot,
    )
    .unwrap();
    let copilot_wire = openai_completions::convert_completions_messages(
        &copilot,
        &normalize_context(&Context {
            system_prompt: None,
            messages: vec![Message::Assistant(copilot_out)],
            tools: None,
        }),
    );
    assert_eq!(copilot_wire[0]["reasoning_opaque"], json!("opaque_tok_1"));
}

#[test]
fn s1_7_openai_responses_function_call_status_configuration_update_and_transformations() {
    let mut model = base_model(
        "openai",
        known_api::OPENAI_RESPONSES,
        "https://api.openai.com/v1".into(),
    );
    model.reasoning = true;
    model.compat = Some(ProviderCompat {
        supports_mid_convo_effort: Some(true),
        ..Default::default()
    });

    let mut prev_assistant = AssistantMessage::new_pending(&model);
    prev_assistant.stop_reason = StopReason::ToolUse;
    prev_assistant.provider_thinking_level = Some("low".into());
    let mut args = serde_json::Map::new();
    args.insert("path".into(), json!("a.txt"));
    prev_assistant
        .content
        .push(ContentBlock::ToolCall(ToolCall {
            id: "call_1|fc_1".into(),
            name: "read".into(),
            arguments: args,
            thought_signature: None,
            namespace: None,
            arguments_error: None,
        }));

    let ctx = normalize_context(&Context {
        system_prompt: None,
        messages: vec![
            Message::User(UserMessage::new("hi")),
            Message::Assistant(prev_assistant),
            Message::ToolResult(ToolResultMessage {
                tool_call_id: "call_1|fc_1".into(),
                tool_name: "read".into(),
                content: vec![UserContentBlock::Text(TextContent::new("contents"))],
                details: None,
                usage: None,
                nested_calls: None,
                is_error: false,
                timestamp: 1,
                duration_ms: None,
            }),
        ],
        tools: None,
    });
    let opts = StreamOptions {
        reasoning_effort: Some(ThinkingLevel::High),
        ..Default::default()
    };
    let payload = openai_responses::build_responses_params(&model, &ctx, Some(&opts));
    let input = payload["input"].as_array().unwrap();

    // Replayed function_call includes status: "completed".
    let fc = input
        .iter()
        .find(|item| item["type"] == json!("function_call"))
        .expect("replayed function_call");
    assert_eq!(fc["status"], json!("completed"));

    // Mid-conversation configuration_update items emitted for historical + active effort.
    let updates: Vec<&serde_json::Value> = input
        .iter()
        .filter(|item| item["type"] == json!("configuration_update"))
        .collect();
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[0]["reasoning"]["effort"], json!("low"));
    assert_eq!(updates[1]["reasoning"]["effort"], json!("high"));

    // input_transformations diagnostic captures removed reasoning items (excluding turn_boundary).
    let sse = "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"input_transformations\":[{\"type\":\"reasoning\",\"id\":\"rs_0\",\"action\":\"removed\",\"reason\":\"turn_boundary\"},{\"type\":\"reasoning\",\"id\":\"rs_1\",\"action\":\"removed\",\"reason\":\"invalid_signature\"}],\"usage\":{\"input_tokens\":2,\"output_tokens\":1,\"total_tokens\":3}}}\n\n";
    let mut out = AssistantMessage::new_pending(&model);
    openai_responses::process_responses_sse_events(
        &SseParser::new().feed(sse),
        &mut out,
        &create_assistant_message_event_stream(),
        &model,
    )
    .unwrap();
    let diag = out
        .diagnostics
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .find(|d| d.kind == "openai_input_transformations")
        .expect("openai_input_transformations diagnostic");
    assert_eq!(
        diag.details.as_ref().unwrap()["transformations"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn s1_8_check_auth_does_not_refresh_expired_oauth_credential() {
    let refresh_calls = Arc::new(AtomicUsize::new(0));
    let refresh_calls_ref = refresh_calls.clone();

    let store = Arc::new(InMemoryCredentialStore::default());
    store
        .set(
            "oauth-test",
            Credential::OAuth(OAuthCredential {
                refresh: "refresh_tok".into(),
                access: "expired_access".into(),
                expires: 1, // already expired
                extra: BTreeMap::new(),
            }),
        )
        .await;

    let models = Models::new(Some(CreateModelsOptions {
        credentials: Some(store),
        models_store: None,
        identity: None,
    }));

    let provider = create_provider(CreateProviderOptions {
        id: "oauth-test".into(),
        name: Some("OAuth Test".into()),
        base_url: None,
        headers: None,
        auth: ProviderAuth {
            api_key: None,
            oauth: Some(OAuthAuth {
                name: "OAuth Test".into(),
                is_subscription: false,
                refresh: Arc::new(move |_cred| {
                    refresh_calls_ref.fetch_add(1, Ordering::SeqCst);
                    Box::pin(async { Err("must not be called during check_auth".into()) })
                }),
                to_auth: Arc::new(|cred| {
                    Ok(ModelAuth {
                        api_key: Some(cred.access.clone()),
                        headers: None,
                        base_url: None,
                    })
                }),
                to_auth_async: None,
                login_fn: None,
            }),
        },
        models: Vec::new(),
        fetch_models: None,
        filter_models: None,
        api: Some(standard_chat_api_config()),
        classifiers: None,
    })
    .unwrap();
    models.set_provider(provider);

    let check = models.check_auth("oauth-test").await.unwrap().unwrap();
    assert_eq!(check.source.as_deref(), Some("OAuth"));
    assert_eq!(check.auth_type, AuthType::OAuth);
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn s3_1_anthropic_message_threads_create_continue_disable_and_fallback() {
    let sse_reply = |id: &str, text: &str| {
        format!(
            concat!(
                "event: message_start\ndata: {{\"type\":\"message_start\",\"message\":{{\"id\":\"{}\",\"model\":\"claude-opus-5-6\",\"usage\":{{\"input_tokens\":5,\"output_tokens\":0}}}}}}\n\n",
                "event: content_block_start\ndata: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"text\",\"text\":\"\"}}}}\n\n",
                "event: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":\"{}\"}}}}\n\n",
                "event: content_block_stop\ndata: {{\"type\":\"content_block_stop\",\"index\":0}}\n\n",
                "event: message_delta\ndata: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"end_turn\"}},\"usage\":{{\"output_tokens\":2}}}}\n\n",
                "event: message_stop\ndata: {{\"type\":\"message_stop\"}}\n\n",
            ),
            id, text
        )
    };

    let err_not_found = json!({
        "type": "error",
        "error": {
            "type": "invalid_request_error",
            "message": "Thread not found",
            "details": { "error_code": "thread_not_found" }
        }
    })
    .to_string();

    let err_unsupported = json!({
        "type": "error",
        "error": {
            "type": "invalid_request_error",
            "message": "Threads unsupported for this request",
            "details": { "error_code": "thread_unsupported_request" }
        }
    })
    .to_string();

    let (url, server) = spawn_scripted_server(vec![
        (200, "text/event-stream", sse_reply("msg_t1", "reply 1")),
        (200, "text/event-stream", sse_reply("msg_t2", "reply 2")),
        (200, "text/event-stream", sse_reply("msg_warm", "ok")),
        // Turn 3: continue rejected with thread_not_found -> recreated as thread.create
        (400, "application/json", err_not_found),
        (200, "text/event-stream", sse_reply("msg_t3", "reply 3")),
        // Turn 4: rejected with thread_unsupported_request -> resent without thread, turns off
        (400, "application/json", err_unsupported),
        (200, "text/event-stream", sse_reply("msg_t4", "reply 4")),
        // Turn 5: stays off (no thread field)
        (200, "text/event-stream", sse_reply("msg_t5", "reply 5")),
    ])
    .await;

    let mut model = base_model("anthropic", known_api::ANTHROPIC_MESSAGES, url);
    model.id = "claude-opus-5-6".into();
    model.compat = Some(ProviderCompat {
        supports_message_threads: Some(true),
        ..Default::default()
    });
    let tool = Tool {
        name: "read".into(),
        description: "read".into(),
        parameters: json!({"type": "object", "properties": {}}),
        constrained_sampling: None,
    };

    let sid = "anthropic-threads-test-session";
    cleanup_session_resources(Some(sid));
    let opts = StreamOptions {
        api_key: Some("sk-ant-test".into()),
        session_id: Some(sid.into()),
        ..Default::default()
    };

    // Turn 1: thread create
    let ctx1 = normalize_context(&Context {
        system_prompt: Some("System prompt".into()),
        messages: vec![Message::User(UserMessage::new("hi 1"))],
        tools: Some(vec![tool.clone()]),
    });
    let m1 = anthropic_messages::stream(&model, &ctx1, Some(&opts))
        .result()
        .await;
    assert_eq!(m1.stop_reason, StopReason::Stop);
    assert_eq!(m1.response_id.as_deref(), Some("msg_t1"));

    // Turn 2: thread continue (only delta message, omits system and tools)
    let ctx2 = normalize_context(&Context {
        system_prompt: Some("System prompt".into()),
        messages: vec![
            Message::User(UserMessage::new("hi 1")),
            Message::Assistant(m1.clone()),
            Message::User(UserMessage::new("hi 2")),
        ],
        tools: Some(vec![tool.clone()]),
    });
    let m2 = anthropic_messages::stream(&model, &ctx2, Some(&opts))
        .result()
        .await;
    assert_eq!(m2.stop_reason, StopReason::Stop);

    // Cache warming probe with disable_continuation: true must NOT consume thread state
    let mut warm_opts = opts.clone();
    warm_opts.disable_continuation = Some(true);
    let m_warm = anthropic_messages::stream(&model, &ctx2, Some(&warm_opts))
        .result()
        .await;
    assert_eq!(m_warm.stop_reason, StopReason::Stop);

    // Turn 3: continue hits thread_not_found -> fallback to thread create with diagnostic
    let ctx3 = normalize_context(&Context {
        system_prompt: Some("System prompt".into()),
        messages: vec![
            Message::User(UserMessage::new("hi 1")),
            Message::Assistant(m1.clone()),
            Message::User(UserMessage::new("hi 2")),
            Message::Assistant(m2.clone()),
            Message::User(UserMessage::new("hi 3")),
        ],
        tools: Some(vec![tool.clone()]),
    });
    let m3 = anthropic_messages::stream(&model, &ctx3, Some(&opts))
        .result()
        .await;
    assert_eq!(m3.stop_reason, StopReason::Stop);
    assert!(
        m3.diagnostics
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .any(|d| d.kind == "anthropic_thread_fallback")
    );

    // Turn 4: thread_unsupported_request -> resend without thread, disable for session
    let ctx4 = normalize_context(&Context {
        system_prompt: Some("System prompt".into()),
        messages: vec![
            Message::User(UserMessage::new("hi 1")),
            Message::Assistant(m1.clone()),
            Message::User(UserMessage::new("hi 2")),
            Message::Assistant(m2.clone()),
            Message::User(UserMessage::new("hi 3")),
            Message::Assistant(m3.clone()),
            Message::User(UserMessage::new("hi 4")),
        ],
        tools: Some(vec![tool.clone()]),
    });
    let m4 = anthropic_messages::stream(&model, &ctx4, Some(&opts))
        .result()
        .await;
    assert_eq!(m4.stop_reason, StopReason::Stop);

    // Turn 5: session threads remain off
    let m5 = anthropic_messages::stream(&model, &ctx4, Some(&opts))
        .result()
        .await;
    assert_eq!(m5.stop_reason, StopReason::Stop);

    let requests = server.await.unwrap();
    assert_eq!(requests.len(), 8);
    let parse_body = |req: &str| -> serde_json::Value {
        serde_json::from_str(req.split("\r\n\r\n").nth(1).unwrap()).unwrap()
    };
    assert!(
        requests[0]
            .to_ascii_lowercase()
            .contains("message-threads-2026-08-12")
    );
    let b0 = parse_body(&requests[0]);
    let b1 = parse_body(&requests[1]);
    let b_warm = parse_body(&requests[2]);
    let b3_try = parse_body(&requests[3]);
    let b3_retry = parse_body(&requests[4]);
    let b4_retry = parse_body(&requests[6]);
    let b5 = parse_body(&requests[7]);

    assert_eq!(b0["thread"], json!({ "type": "create" }));
    assert_eq!(
        b1["thread"],
        json!({ "type": "continue", "previous_message_id": "msg_t1" })
    );
    assert!(b1.get("system").is_none());
    assert!(b1.get("tools").is_none());
    assert_eq!(b1["messages"].as_array().unwrap().len(), 1);
    assert!(b_warm.get("thread").is_none());
    assert_eq!(
        b3_try["thread"],
        json!({ "type": "continue", "previous_message_id": "msg_t2" })
    );
    assert_eq!(b3_retry["thread"], json!({ "type": "create" }));
    assert!(b4_retry.get("thread").is_none());
    assert!(b5.get("thread").is_none());

    cleanup_session_resources(Some(sid));
}

#[tokio::test]
async fn s3_2_anthropic_claude_code_tool_names_toggle() {
    let tool_use_sse = |wire_name: &str| {
        format!(
            concat!(
                "event: message_start\ndata: {{\"type\":\"message_start\",\"message\":{{\"id\":\"msg_tc\",\"model\":\"claude-opus-5-6\",\"usage\":{{\"input_tokens\":5,\"output_tokens\":0}}}}}}\n\n",
                "event: content_block_start\ndata: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"{}\",\"input\":{{}}}}}}\n\n",
                "event: content_block_stop\ndata: {{\"type\":\"content_block_stop\",\"index\":0}}\n\n",
                "event: message_delta\ndata: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"tool_use\"}},\"usage\":{{\"output_tokens\":2}}}}\n\n",
                "event: message_stop\ndata: {{\"type\":\"message_stop\"}}\n\n",
            ),
            wire_name
        )
    };

    let (url, server) = spawn_scripted_server(vec![
        (200, "text/event-stream", tool_use_sse("Read")),
        (200, "text/event-stream", tool_use_sse("read")),
    ])
    .await;

    let mut model = base_model("anthropic", known_api::ANTHROPIC_MESSAGES, url);
    model.id = "claude-opus-5-6".into();
    let ctx = normalize_context(&Context {
        system_prompt: None,
        messages: vec![Message::User(UserMessage::new("read a file"))],
        tools: Some(vec![Tool {
            name: "read".into(),
            description: "read".into(),
            parameters: json!({"type": "object", "properties": {}}),
            constrained_sampling: None,
        }]),
    });

    // Construct OAuth-shaped token without a contiguous literal to keep secret scanners quiet.
    let oauth_token = format!("{}-{}-{}", "sk", "ant-oat01", "testtoken");

    // Default (None -> true): maps "read" -> "Read" on wire and "Read" -> "read" on reply.
    let opts_default = StreamOptions {
        api_key: Some(oauth_token.clone()),
        ..Default::default()
    };
    let m1 = anthropic_messages::stream(&model, &ctx, Some(&opts_default))
        .result()
        .await;
    assert_eq!(m1.stop_reason, StopReason::ToolUse);
    assert_eq!(m1.content[0].as_tool_call().unwrap().name, "read");

    // Disabled (Some(false)): sends "read" verbatim on wire.
    let opts_disabled = StreamOptions {
        api_key: Some(oauth_token),
        claude_code_tool_names: Some(false),
        ..Default::default()
    };
    let m2 = anthropic_messages::stream(&model, &ctx, Some(&opts_disabled))
        .result()
        .await;
    assert_eq!(m2.stop_reason, StopReason::ToolUse);
    assert_eq!(m2.content[0].as_tool_call().unwrap().name, "read");

    let requests = server.await.unwrap();
    let b0: serde_json::Value =
        serde_json::from_str(requests[0].split("\r\n\r\n").nth(1).unwrap()).unwrap();
    let b1: serde_json::Value =
        serde_json::from_str(requests[1].split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(b0["tools"][0]["name"], json!("Read"));
    assert_eq!(b1["tools"][0]["name"], json!("read"));
}
