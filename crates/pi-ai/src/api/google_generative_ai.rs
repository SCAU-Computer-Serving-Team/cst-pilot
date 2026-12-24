use futures_util::StreamExt;
use serde_json::{Map, Value, json};

use crate::api::constrained_sampling::{
    get_json_schema_tool_parameters, resolve_json_schema_strict_sampling,
};
use crate::api::{
    SseEvent, SseParser, build_base_options, build_header_map, calculate_cost,
    clamp_thinking_level, invoke_on_payload, invoke_on_provider_stream_event,
    require_client_api_key, send_with_retry_observed, thinking_budget_for_level,
};
use crate::transform_messages::{
    collapse_system_messages, get_current_tools, get_initial_system_message,
    get_system_message_text, transform_messages, without_initial_system_message,
};
use crate::types::{
    AssistantMessage, AssistantMessageEvent, AssistantMessageEventStream, ContentBlock,
    GoogleThinkingConfig, Message, Model, ModelThinkingLevel, SimpleStreamOptions, StopReason,
    StreamOptions, TextContent, ThinkingContent, Tool, ToolCall, ToolChoice, TranscriptContext,
    Usage, UsageCost, UserContent, UserContentBlock, create_assistant_message_event_stream,
};

fn is_valid_base64_signature(sig: Option<&str>) -> bool {
    let Some(s) = sig else {
        return false;
    };
    if s.is_empty() || !s.len().is_multiple_of(4) {
        return false;
    }
    let trimmed = s
        .strip_suffix("==")
        .or_else(|| s.strip_suffix('='))
        .unwrap_or(s);
    !trimmed.is_empty()
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'-' | b'_'))
}

fn supports_google_strict_tool_sampling(model: &Model) -> bool {
    model
        .compat
        .as_ref()
        .and_then(|c| c.supports_strict_mode)
        .unwrap_or_else(|| get_gemini_major_version(&model.id).is_some_and(|v| v >= 3))
}

fn uses_google_thinking_level_by_id(model_id: &str) -> bool {
    let lower = model_id.to_ascii_lowercase();
    let is_gemini3_pro_or_flash = lower.match_indices("gemini-3").any(|(idx, _)| {
        let rest = &lower[idx + "gemini-3".len()..];
        let after_minor = if let Some(after_dot) = rest.strip_prefix('.') {
            let digits = after_dot.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 {
                return false;
            }
            &after_dot[digits..]
        } else {
            rest
        };
        after_minor.starts_with("-pro") || after_minor.starts_with("-flash")
    });
    is_gemini3_pro_or_flash
        || get_gemini_major_version(model_id).is_some_and(|v| v >= 4)
        || lower == "gemini-flash-latest"
        || lower == "gemini-flash-lite-latest"
        || lower.contains("gemma-4")
        || lower.contains("gemma4")
}

fn uses_google_thinking_level(model: &Model) -> bool {
    match model.compat.as_ref().and_then(|c| c.thinking_config) {
        Some(GoogleThinkingConfig::Level) => true,
        Some(GoogleThinkingConfig::Budget) => false,
        None => uses_google_thinking_level_by_id(&model.id),
    }
}

fn get_gemini_major_version(model_id: &str) -> Option<u32> {
    let lower = model_id.to_ascii_lowercase();
    for (idx, _) in lower.match_indices("gemini") {
        let rest = &lower[idx + "gemini".len()..];
        let Some(after_dash) = rest
            .strip_prefix("-live-")
            .or_else(|| rest.strip_prefix('-'))
        else {
            continue;
        };
        let digits: String = after_dash
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(v) = digits.parse::<u32>() {
            return Some(v);
        }
    }
    None
}

fn supports_multimodal_function_response(model_id: &str) -> bool {
    match get_gemini_major_version(model_id) {
        Some(v) => v >= 3,
        None => true,
    }
}

fn requires_google_tool_call_id(model: &Model) -> bool {
    if let Some(flag) = model.compat.as_ref().and_then(|c| c.requires_tool_call_id) {
        return flag;
    }
    let lower = model.id.to_ascii_lowercase();
    lower.starts_with("claude-")
        || lower.starts_with("gpt-oss-")
        || get_gemini_major_version(&model.id).is_some_and(|v| v >= 3)
}

fn rewrite_google_schema(schema: &Value, name_map: bool) -> Value {
    match schema {
        Value::Array(values) => Value::Array(
            values
                .iter()
                .map(|v| rewrite_google_schema(v, false))
                .collect(),
        ),
        Value::Object(object) => {
            let mut result: Map<String, Value> = object
                .iter()
                .map(|(key, value)| {
                    let map = matches!(
                        key.as_str(),
                        "properties"
                            | "patternProperties"
                            | "$defs"
                            | "definitions"
                            | "dependentSchemas"
                            | "dependencies"
                    );
                    let subschema = matches!(
                        key.as_str(),
                        "additionalProperties"
                            | "unevaluatedProperties"
                            | "propertyNames"
                            | "items"
                            | "prefixItems"
                            | "additionalItems"
                            | "unevaluatedItems"
                            | "contains"
                            | "allOf"
                            | "anyOf"
                            | "oneOf"
                            | "not"
                            | "if"
                            | "then"
                            | "else"
                            | "contentSchema"
                    );
                    (
                        key.clone(),
                        if name_map || subschema {
                            rewrite_google_schema(value, false)
                        } else if map {
                            rewrite_google_schema(value, true)
                        } else {
                            value.clone()
                        },
                    )
                })
                .collect();
            if !name_map
                && !result.contains_key("enum")
                && let Some(value @ (Value::String(_) | Value::Number(_))) =
                    result.get("const").cloned()
            {
                result.remove("const");
                result.insert("enum".to_owned(), json!([value]));
            }
            Value::Object(result)
        }
        _ => schema.clone(),
    }
}

pub fn convert_google_tools(tools: &[Tool]) -> Vec<Value> {
    convert_google_tools_checked(tools, true)
        .map(|(tools, _)| tools)
        .unwrap_or_default()
}

fn convert_google_tools_checked(
    tools: &[Tool],
    supports_strict: bool,
) -> Result<(Vec<Value>, bool), String> {
    if tools.is_empty() {
        return Ok((Vec::new(), false));
    }
    let mut use_strict = false;
    let mut decls = Vec::with_capacity(tools.len());
    for tool in tools {
        let strict = resolve_json_schema_strict_sampling(tool, supports_strict)? == Some(true);
        use_strict |= strict;
        let parameters = get_json_schema_tool_parameters(tool, strict)?;
        decls.push(json!({
            "name": tool.name,
            "description": tool.description,
            "parametersJsonSchema": rewrite_google_schema(&parameters, false),
        }));
    }
    Ok((vec![json!({ "functionDeclarations": decls })], use_strict))
}

pub fn convert_google_messages(model: &Model, context: &TranscriptContext) -> Vec<Value> {
    let collapsed = collapse_system_messages(context);
    let conversation = without_initial_system_message(collapsed.messages());
    let transformed = transform_messages(
        &conversation,
        model,
        Some(|id: &str, m: &Model, _a: &AssistantMessage| {
            if !requires_google_tool_call_id(m) {
                return id.to_owned();
            }
            id.chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                        c
                    } else {
                        '_'
                    }
                })
                .take(64)
                .collect()
        }),
    );

    let mut contents: Vec<Value> = Vec::new();
    let mut i = 0usize;

    while i < transformed.len() {
        match &transformed[i] {
            Message::System(_) => {}
            Message::User(user) => match &user.content {
                UserContent::Text(t) => {
                    contents.push(json!({
                        "role": "user",
                        "parts": [{ "text": t }],
                    }));
                }
                UserContent::Blocks(blocks) => {
                    let parts: Vec<Value> = blocks
                        .iter()
                        .map(|b| match b {
                            UserContentBlock::Text(t) => json!({ "text": t.text }),
                            UserContentBlock::Image(img) => json!({
                                "inlineData": {
                                    "mimeType": img.mime_type,
                                    "data": img.data,
                                }
                            }),
                        })
                        .collect();
                    if !parts.is_empty() {
                        contents.push(json!({
                            "role": "user",
                            "parts": parts,
                        }));
                    }
                }
            },
            Message::Assistant(assistant) => {
                let is_same = assistant.provider == model.provider && assistant.model == model.id;
                let mut parts: Vec<Value> = Vec::new();

                for block in &assistant.content {
                    match block {
                        ContentBlock::Thinking(thinking) => {
                            if !is_same {
                                continue;
                            }
                            let sig = thinking
                                .thinking_signature
                                .as_deref()
                                .filter(|s| is_valid_base64_signature(Some(s)));
                            if thinking.thinking.trim().is_empty() && sig.is_none() {
                                continue;
                            }
                            let mut part = Map::new();
                            part.insert("thought".to_owned(), Value::Bool(true));
                            part.insert(
                                "text".to_owned(),
                                Value::String(thinking.thinking.clone()),
                            );
                            if let Some(s) = sig {
                                part.insert(
                                    "thoughtSignature".to_owned(),
                                    Value::String(s.to_owned()),
                                );
                            }
                            parts.push(Value::Object(part));
                        }
                        ContentBlock::Text(text) => {
                            let sig = text
                                .text_signature
                                .as_deref()
                                .filter(|s| is_same && is_valid_base64_signature(Some(s)));
                            if text.text.trim().is_empty() && sig.is_none() {
                                continue;
                            }
                            let mut part = Map::new();
                            part.insert("text".to_owned(), Value::String(text.text.clone()));
                            if let Some(s) = sig {
                                part.insert(
                                    "thoughtSignature".to_owned(),
                                    Value::String(s.to_owned()),
                                );
                            }
                            parts.push(Value::Object(part));
                        }
                        ContentBlock::ToolCall(tc) => {
                            let sig = tc
                                .thought_signature
                                .as_deref()
                                .filter(|s| is_same && is_valid_base64_signature(Some(s)));
                            let mut fc = Map::new();
                            fc.insert("name".to_owned(), Value::String(tc.name.clone()));
                            fc.insert("args".to_owned(), Value::Object(tc.arguments.clone()));
                            if requires_google_tool_call_id(model) && !tc.id.is_empty() {
                                fc.insert("id".to_owned(), Value::String(tc.id.clone()));
                            }
                            let mut part = Map::new();
                            part.insert("functionCall".to_owned(), Value::Object(fc));
                            if let Some(s) = sig {
                                part.insert(
                                    "thoughtSignature".to_owned(),
                                    Value::String(s.to_owned()),
                                );
                            }
                            parts.push(Value::Object(part));
                        }
                    }
                }

                if !parts.is_empty() {
                    contents.push(json!({
                        "role": "model",
                        "parts": parts,
                    }));
                }
            }
            Message::ToolResult(_) => {
                let mut parts: Vec<Value> = Vec::new();
                let mut legacy_image_parts: Vec<Value> = Vec::new();
                let multimodal_fn_resp = supports_multimodal_function_response(&model.id);
                let mut j = i;
                while j < transformed.len() {
                    let Message::ToolResult(tr) = &transformed[j] else {
                        break;
                    };
                    let text_value = tr
                        .content
                        .iter()
                        .filter_map(|b| match b {
                            UserContentBlock::Text(t) => Some(t.text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    let image_parts: Vec<Value> = if model.supports_image_input() {
                        tr.content
                            .iter()
                            .filter_map(|b| match b {
                                UserContentBlock::Image(img) => Some(json!({
                                    "inlineData": {
                                        "mimeType": img.mime_type,
                                        "data": img.data,
                                    }
                                })),
                                _ => None,
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    let has_text = !text_value.trim().is_empty();
                    let has_images = !image_parts.is_empty();
                    let response_value = if has_text {
                        text_value
                    } else if has_images {
                        "(see attached image)".to_owned()
                    } else if tr.is_error {
                        "Tool execution failed".to_owned()
                    } else {
                        String::new()
                    };
                    let resp_obj = if tr.is_error {
                        json!({ "error": response_value })
                    } else {
                        json!({ "output": response_value })
                    };
                    let mut fr = Map::new();
                    fr.insert("name".to_owned(), Value::String(tr.tool_name.clone()));
                    fr.insert("response".to_owned(), resp_obj);
                    if has_images && multimodal_fn_resp {
                        fr.insert("parts".to_owned(), Value::Array(image_parts));
                    } else if has_images {
                        legacy_image_parts.extend(image_parts);
                    }
                    if requires_google_tool_call_id(model) && !tr.tool_call_id.is_empty() {
                        fr.insert("id".to_owned(), Value::String(tr.tool_call_id.clone()));
                    }
                    parts.push(json!({ "functionResponse": Value::Object(fr) }));
                    j += 1;
                }
                i = j - 1;
                if !parts.is_empty() {
                    contents.push(json!({
                        "role": "user",
                        "parts": parts,
                    }));
                }
                if !legacy_image_parts.is_empty() {
                    let mut user_img_parts = vec![json!({ "text": "Tool result image:" })];
                    user_img_parts.extend(legacy_image_parts);
                    contents.push(json!({
                        "role": "user",
                        "parts": user_img_parts,
                    }));
                }
            }
        }
        i += 1;
    }

    contents
}

pub fn build_google_params(
    model: &Model,
    context: &TranscriptContext,
    options: Option<&StreamOptions>,
) -> Value {
    build_google_params_checked(model, context, options).unwrap_or(Value::Null)
}

pub(super) fn build_google_params_checked(
    model: &Model,
    context: &TranscriptContext,
    options: Option<&StreamOptions>,
) -> Result<Value, String> {
    let collapsed = collapse_system_messages(context);
    let initial_sys = get_initial_system_message(collapsed.messages());
    let sys_text = initial_sys.map(get_system_message_text).unwrap_or_default();
    let contents = convert_google_messages(model, &collapsed);
    let tools = get_current_tools(collapsed.messages());

    let mut params = Map::new();
    params.insert("contents".to_owned(), Value::Array(contents));

    if !sys_text.is_empty() {
        params.insert(
            "systemInstruction".to_owned(),
            json!({
                "parts": [{ "text": sys_text }]
            }),
        );
    }

    if !tools.is_empty() {
        let (decls, use_strict_mode) =
            convert_google_tools_checked(&tools, supports_google_strict_tool_sampling(model))?;
        params.insert("tools".to_owned(), Value::Array(decls));
        let mode = match options.and_then(|o| o.tool_choice) {
            Some(ToolChoice::None) => Some("NONE"),
            Some(ToolChoice::Auto) => Some(if use_strict_mode { "VALIDATED" } else { "AUTO" }),
            None => use_strict_mode.then_some("VALIDATED"),
        };
        if let Some(mode) = mode {
            params.insert(
                "toolConfig".to_owned(),
                json!({
                    "functionCallingConfig": { "mode": mode }
                }),
            );
        }
    }

    let mut gen_config = Map::new();
    if let Some(max_tok) = options.and_then(|o| o.max_tokens)
        && max_tok > 0
    {
        gen_config.insert("maxOutputTokens".to_owned(), Value::from(max_tok));
    }
    if let Some(temp) = options.and_then(|o| o.temperature) {
        gen_config.insert("temperature".to_owned(), json!(temp));
    }

    if model.reasoning {
        if let Some(level) = options.and_then(|o| o.reasoning_effort) {
            if uses_google_thinking_level(model) {
                let lvl_str = match level {
                    crate::types::ThinkingLevel::Minimal => "MINIMAL",
                    crate::types::ThinkingLevel::Low => "LOW",
                    crate::types::ThinkingLevel::Medium => "MEDIUM",
                    crate::types::ThinkingLevel::XHigh => "XHIGH",
                    _ => "HIGH",
                };
                gen_config.insert(
                    "thinkingConfig".to_owned(),
                    json!({
                        "includeThoughts": true,
                        "thinkingLevel": lvl_str,
                    }),
                );
            } else {
                let budget = thinking_budget_for_level(
                    level,
                    options.and_then(|o| o.thinking_budgets.as_ref()),
                );
                gen_config.insert(
                    "thinkingConfig".to_owned(),
                    json!({
                        "includeThoughts": true,
                        "thinkingBudget": budget,
                    }),
                );
            }
        } else if uses_google_thinking_level(model) {
            let fallback = clamp_thinking_level(model, ModelThinkingLevel::Off);
            if fallback == ModelThinkingLevel::Off {
                gen_config.insert("thinkingConfig".to_owned(), json!({ "thinkingBudget": 0 }));
            } else {
                let lvl_str = match fallback {
                    ModelThinkingLevel::Minimal => "MINIMAL",
                    ModelThinkingLevel::Low => "LOW",
                    ModelThinkingLevel::Medium => "MEDIUM",
                    ModelThinkingLevel::XHigh => "XHIGH",
                    _ => "HIGH",
                };
                gen_config.insert(
                    "thinkingConfig".to_owned(),
                    json!({ "thinkingLevel": lvl_str }),
                );
            }
        } else {
            gen_config.insert("thinkingConfig".to_owned(), json!({ "thinkingBudget": 0 }));
        }
    }

    if !gen_config.is_empty() {
        params.insert("generationConfig".to_owned(), Value::Object(gen_config));
    }

    Ok(Value::Object(params))
}

// =============================================================================
// Google Stream Processing
// =============================================================================

fn format_google_prompt_block_error(feedback: &Value) -> Option<String> {
    let reason = feedback.get("blockReason").and_then(|v| v.as_str())?;
    if reason.is_empty() {
        return None;
    }
    let mut details = vec![format!("Google prompt blocked: {reason}")];
    if let Some(msg) = feedback
        .get("blockReasonMessage")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        details.push(msg.to_owned());
    }
    if let Some(ratings) = feedback.get("safetyRatings").and_then(|v| v.as_array()) {
        let formatted: Vec<String> = ratings
            .iter()
            .filter_map(|r| {
                let category = r.get("category").and_then(|v| v.as_str())?;
                match r.get("probability").and_then(|v| v.as_str()) {
                    Some(prob) if !prob.is_empty() => Some(format!("{category} ({prob})")),
                    _ => Some(category.to_owned()),
                }
            })
            .collect();
        if !formatted.is_empty() {
            let plural = if formatted.len() == 1 { "" } else { "s" };
            details.push(format!("Safety rating{plural}: {}", formatted.join(", ")));
        }
    }
    Some(details.join(". "))
}

pub struct GoogleStreamProcessor {
    current_thinking_index: Option<usize>,
    current_text_index: Option<usize>,
    tool_counter: usize,
    received_chunk_count: usize,
    prompt_block_error: Option<String>,
}

impl Default for GoogleStreamProcessor {
    fn default() -> Self {
        Self::new()
    }
}

impl GoogleStreamProcessor {
    pub fn new() -> Self {
        Self {
            current_thinking_index: None,
            current_text_index: None,
            tool_counter: 0,
            received_chunk_count: 0,
            prompt_block_error: None,
        }
    }

    pub fn handle_sse(
        &mut self,
        sse: &SseEvent,
        output: &mut AssistantMessage,
        stream: &AssistantMessageEventStream,
        model: &Model,
    ) -> Result<(), String> {
        let data = sse.data.trim();
        if data.is_empty() || data == "[DONE]" {
            return Ok(());
        }
        let chunk: Value =
            serde_json::from_str(data).map_err(|e| format!("Invalid Google SSE JSON: {e}"))?;
        self.received_chunk_count += 1;

        if let Some(err) = chunk.get("error") {
            let msg = err
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("Google API error");
            return Err(msg.to_owned());
        }

        if self.prompt_block_error.is_none()
            && let Some(feedback) = chunk.get("promptFeedback")
        {
            self.prompt_block_error = format_google_prompt_block_error(feedback);
        }

        if let Some(id) = chunk.get("responseId").and_then(|v| v.as_str()) {
            output.response_id = Some(id.to_owned());
        }
        if let Some(ver) = chunk.get("modelVersion").and_then(|v| v.as_str()) {
            output.response_model = Some(ver.to_owned());
        }

        if let Some(candidates) = chunk.get("candidates").and_then(|v| v.as_array())
            && let Some(candidate) = candidates.first()
        {
            if let Some(parts) = candidate
                .get("content")
                .and_then(|c| c.get("parts"))
                .and_then(|p| p.as_array())
            {
                for part in parts {
                    let is_thought = part.get("thought").and_then(|v| v.as_bool()) == Some(true);
                    let thought_sig = part
                        .get("thoughtSignature")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty());

                    if is_thought {
                        self.close_text_block(output, stream);
                        let delta = part.get("text").and_then(|v| v.as_str()).unwrap_or("");
                        let idx = match self.current_thinking_index {
                            Some(i) => i,
                            None => {
                                output
                                    .content
                                    .push(ContentBlock::Thinking(ThinkingContent::new("")));
                                let new_idx = output.content.len() - 1;
                                self.current_thinking_index = Some(new_idx);
                                stream.push(AssistantMessageEvent::ThinkingStart {
                                    content_index: new_idx,
                                    partial: output.clone(),
                                });
                                new_idx
                            }
                        };
                        if let Some(ContentBlock::Thinking(t)) = output.content.get_mut(idx) {
                            t.thinking.push_str(delta);
                            if let Some(sig) = thought_sig {
                                t.thinking_signature = Some(sig.to_owned());
                            }
                        }
                        if !delta.is_empty() {
                            stream.push(AssistantMessageEvent::ThinkingDelta {
                                content_index: idx,
                                delta: delta.to_owned(),
                                partial: output.clone(),
                            });
                        }
                    } else if let Some(text_delta) = part.get("text").and_then(|v| v.as_str()) {
                        self.close_thinking_block(output, stream);
                        let idx = match self.current_text_index {
                            Some(i) => i,
                            None => {
                                output
                                    .content
                                    .push(ContentBlock::Text(TextContent::new("")));
                                let new_idx = output.content.len() - 1;
                                self.current_text_index = Some(new_idx);
                                stream.push(AssistantMessageEvent::TextStart {
                                    content_index: new_idx,
                                    partial: output.clone(),
                                });
                                new_idx
                            }
                        };
                        if let Some(ContentBlock::Text(t)) = output.content.get_mut(idx) {
                            t.text.push_str(text_delta);
                            if let Some(sig) = thought_sig {
                                t.text_signature = Some(sig.to_owned());
                            }
                        }
                        if !text_delta.is_empty() {
                            stream.push(AssistantMessageEvent::TextDelta {
                                content_index: idx,
                                delta: text_delta.to_owned(),
                                partial: output.clone(),
                            });
                        }
                    } else if let Some(fc) = part.get("functionCall") {
                        self.close_thinking_block(output, stream);
                        self.close_text_block(output, stream);
                        self.tool_counter += 1;

                        let name = fc.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        let provided_id = fc
                            .get("id")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty());
                        let is_duplicate = provided_id.is_some_and(|pid| {
                            output
                                .content
                                .iter()
                                .any(|b| matches!(b, ContentBlock::ToolCall(tc) if tc.id == pid))
                        });
                        let id = match provided_id {
                            Some(pid) if !is_duplicate => pid.to_owned(),
                            _ => format!("{name}_{}_{}", crate::types::now_ms(), self.tool_counter),
                        };
                        let args = fc
                            .get("args")
                            .and_then(|v| v.as_object())
                            .cloned()
                            .unwrap_or_default();

                        let tc = ToolCall {
                            id,
                            name: name.to_owned(),
                            arguments: args.clone(),
                            thought_signature: thought_sig.map(|s| s.to_owned()),
                            namespace: None,
                            arguments_error: None,
                        };
                        output.content.push(ContentBlock::ToolCall(tc.clone()));
                        let c_idx = output.content.len() - 1;
                        let args_json =
                            serde_json::to_string(&args).unwrap_or_else(|_| "{}".to_owned());
                        stream.push(AssistantMessageEvent::ToolCallStart {
                            content_index: c_idx,
                            partial: output.clone(),
                        });
                        stream.push(AssistantMessageEvent::ToolCallDelta {
                            content_index: c_idx,
                            delta: args_json,
                            partial: output.clone(),
                        });
                        stream.push(AssistantMessageEvent::ToolCallEnd {
                            content_index: c_idx,
                            tool_call: tc,
                            partial: output.clone(),
                        });
                    }
                }
            }

            if let Some(fr) = candidate.get("finishReason").and_then(|v| v.as_str()) {
                output.raw_stop_reason = Some(fr.to_owned());
                match fr {
                    "STOP" => {
                        output.stop_reason = StopReason::Stop;
                    }
                    "MAX_TOKENS" => {
                        output.stop_reason = StopReason::Length;
                    }
                    other => {
                        output.stop_reason = StopReason::Error;
                        output.error_message = Some(format!("Google finishReason: {other}"));
                    }
                }
            }
        }

        if let Some(um) = chunk.get("usageMetadata") {
            let prompt_tokens = um
                .get("promptTokenCount")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let cached_tokens = um
                .get("cachedContentTokenCount")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let candidates_tokens = um
                .get("candidatesTokenCount")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let thoughts_tokens = um
                .get("thoughtsTokenCount")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let output_tokens = candidates_tokens.saturating_add(thoughts_tokens);
            let total_tokens = um
                .get("totalTokenCount")
                .and_then(|v| v.as_u64())
                .unwrap_or(prompt_tokens.saturating_add(output_tokens));

            output.usage = Usage {
                input: prompt_tokens.saturating_sub(cached_tokens),
                output: output_tokens,
                cache_read: cached_tokens,
                cache_write: 0,
                cache_write_1h: None,
                reasoning: Some(thoughts_tokens),
                total_tokens,
                cost: UsageCost::default(),
            };
            calculate_cost(&model.cost, &mut output.usage);
        }

        Ok(())
    }

    fn close_thinking_block(
        &mut self,
        output: &AssistantMessage,
        stream: &AssistantMessageEventStream,
    ) {
        if let Some(idx) = self.current_thinking_index.take() {
            let content = output
                .content
                .get(idx)
                .and_then(|b| b.as_thinking())
                .map(|t| t.thinking.clone())
                .unwrap_or_default();
            stream.push(AssistantMessageEvent::ThinkingEnd {
                content_index: idx,
                content,
                partial: output.clone(),
            });
        }
    }

    fn close_text_block(
        &mut self,
        output: &AssistantMessage,
        stream: &AssistantMessageEventStream,
    ) {
        if let Some(idx) = self.current_text_index.take() {
            let content = output
                .content
                .get(idx)
                .and_then(|b| b.as_text())
                .map(|t| t.text.clone())
                .unwrap_or_default();
            stream.push(AssistantMessageEvent::TextEnd {
                content_index: idx,
                content,
                partial: output.clone(),
            });
        }
    }

    pub fn finish(
        &mut self,
        output: &mut AssistantMessage,
        stream: &AssistantMessageEventStream,
    ) -> Result<(), String> {
        self.close_thinking_block(output, stream);
        self.close_text_block(output, stream);

        let has_tools = output
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::ToolCall(_)));
        if has_tools && output.stop_reason == StopReason::Stop {
            output.stop_reason = StopReason::ToolUse;
        }
        if output.stop_reason == StopReason::Pending {
            let err_msg = self.prompt_block_error.clone().unwrap_or_else(|| {
                format!(
                    "Google stream ended without a finish reason (received {} chunk{})",
                    self.received_chunk_count,
                    if self.received_chunk_count == 1 {
                        ""
                    } else {
                        "s"
                    }
                )
            });
            output.stop_reason = StopReason::Error;
            output.error_message = Some(err_msg.clone());
            return Err(err_msg);
        }
        if matches!(output.stop_reason, StopReason::Error | StopReason::Aborted) {
            return Err(output
                .error_message
                .clone()
                .unwrap_or_else(|| "Google stream returned an error finish reason".to_owned()));
        }
        Ok(())
    }
}

pub fn process_google_sse_events(
    events: &[SseEvent],
    output: &mut AssistantMessage,
    stream: &AssistantMessageEventStream,
    model: &Model,
) -> Result<(), String> {
    let mut processor = GoogleStreamProcessor::new();
    for sse in events {
        processor.handle_sse(sse, output, stream, model)?;
    }
    processor.finish(output, stream)
}

pub fn stream(
    model: &Model,
    context: &TranscriptContext,
    options: Option<&StreamOptions>,
) -> AssistantMessageEventStream {
    let event_stream = create_assistant_message_event_stream();
    let writer = event_stream.clone();
    let model = model.clone();
    let context = context.clone();
    let options = options.cloned();

    super::spawn_stream_task(async move {
        let mut output = AssistantMessage::new_pending(&model);
        let cancel_token = options.as_ref().and_then(|o| o.cancel_token.clone());

        let run: Result<(), String> = async {
            let explicit_key = options
                .as_ref()
                .and_then(|o| o.api_key.as_deref())
                .filter(|k| !k.is_empty())
                .map(str::to_owned);
            let api_key =
                if super::has_model_auth_header(model.headers.as_ref()) && explicit_key.is_none() {
                    "unused".to_owned()
                } else {
                    require_client_api_key(
                        &model.provider,
                        explicit_key.as_deref(),
                        options.as_ref().and_then(|o| o.headers.as_ref()),
                    )?
                };

            let mut default_headers = vec![
                ("content-type", "application/json"),
                ("accept", "text/event-stream"),
            ];
            if explicit_key.is_some() {
                default_headers.insert(0, ("x-goog-api-key", api_key.as_str()));
            }
            let headers = build_header_map(
                (&model.provider, &model.base_url),
                options.as_ref().and_then(|o| o.identity.as_ref()),
                options.as_ref().and_then(|o| o.session_id.as_deref()),
                &default_headers,
                model.headers.as_ref(),
                options.as_ref().and_then(|o| o.headers.as_ref()),
            );

            let headers = super::invoke_on_headers(options.as_ref(), headers, &model).await?;

            let raw_payload = build_google_params_checked(&model, &context, options.as_ref())?;
            let payload = invoke_on_payload(options.as_ref(), raw_payload, &model).await?;
            let base = model.base_url.trim_end_matches('/');
            let url = format!("{base}/models/{}:streamGenerateContent?alt=sse", model.id);
            let client = reqwest::Client::new();

            let resp = send_with_retry_observed(
                &client,
                &url,
                headers,
                &payload,
                options.as_ref().and_then(|o| o.timeout_ms),
                options.as_ref().and_then(|o| o.max_retries).unwrap_or(0),
                options.as_ref().and_then(|o| o.max_retry_delay_ms),
                cancel_token.as_ref(),
                options.as_ref(),
                Some(&model),
            )
            .await
            .map_err(|e| e.message)?;

            writer.push(AssistantMessageEvent::Start {
                partial: output.clone(),
            });

            let mut byte_stream = resp.bytes_stream();
            let mut sse_parser = SseParser::new();
            let mut processor = GoogleStreamProcessor::new();

            loop {
                let next_chunk = if let Some(token) = &cancel_token {
                    tokio::select! {
                        _ = token.cancelled() => return Err("Request was aborted".to_owned()),
                        chunk = byte_stream.next() => chunk,
                    }
                } else {
                    byte_stream.next().await
                };

                let Some(chunk_res) = next_chunk else {
                    break;
                };
                let bytes = chunk_res.map_err(|e| format!("Stream read error: {e}"))?;
                for sse in sse_parser.feed_bytes(&bytes) {
                    invoke_on_provider_stream_event(options.as_ref(), &sse, &model).await?;
                    processor.handle_sse(&sse, &mut output, &writer, &model)?;
                }
            }

            for sse in sse_parser.finish() {
                invoke_on_provider_stream_event(options.as_ref(), &sse, &model).await?;
                processor.handle_sse(&sse, &mut output, &writer, &model)?;
            }
            processor.finish(&mut output, &writer)?;

            Ok(())
        }
        .await;

        match run {
            Ok(()) => {
                writer.push(AssistantMessageEvent::Done {
                    reason: output.stop_reason,
                    message: output,
                });
                writer.end(None);
            }
            Err(err) => {
                let is_aborted = cancel_token.is_some_and(|t| t.is_cancelled());
                output.stop_reason = if is_aborted {
                    StopReason::Aborted
                } else {
                    StopReason::Error
                };
                output.error_message = Some(err);
                writer.push(AssistantMessageEvent::Error {
                    reason: output.stop_reason,
                    error: output,
                });
                writer.end(None);
            }
        }
    });

    event_stream
}

pub fn stream_simple(
    model: &Model,
    context: &TranscriptContext,
    options: Option<&SimpleStreamOptions>,
) -> AssistantMessageEventStream {
    let mut base = build_base_options(model, context, options);
    if let Some(reasoning) = options.and_then(|o| o.reasoning) {
        let clamped = clamp_thinking_level(model, ModelThinkingLevel::from(reasoning));
        base.reasoning_effort = match clamped {
            ModelThinkingLevel::Off => None,
            ModelThinkingLevel::Minimal => Some(crate::types::ThinkingLevel::Minimal),
            ModelThinkingLevel::Low => Some(crate::types::ThinkingLevel::Low),
            ModelThinkingLevel::Medium => Some(crate::types::ThinkingLevel::Medium),
            ModelThinkingLevel::High => Some(crate::types::ThinkingLevel::High),
            ModelThinkingLevel::XHigh => Some(crate::types::ThinkingLevel::XHigh),
            ModelThinkingLevel::Max => Some(crate::types::ThinkingLevel::Max),
        };
    }
    stream(model, context, Some(&base))
}
