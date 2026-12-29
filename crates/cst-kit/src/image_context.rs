//! Zero-pollution image environment context expansion & cumulative request-size guard.
//!
//! Persists per-image environment snapshots strictly in `CustomEntry` (`cst-image-env-context`)
//! inside the session `.jsonl` file (naturally scoped to `/tree` and `/fork` branches).
//! Expands attached text into outgoing LLM `UserMessage` blocks only in memory inside `on_context`,
//! never mutating chat bubbles, titles, full-text search, or exports.

use std::collections::HashMap;

use base64::Engine;
use pi_agent::AgentMessage;
use pi_ai::{UserContent, UserContentBlock};
use pi_session::{ExtensionRegistrar, SessionEntry};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const IMAGE_ENV_CONTEXT_CUSTOM_TYPE: &str = "cst-image-env-context";

/// Single image -> environment context binding persisted inside `CustomEntry`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageEnvContextBinding {
    /// Original 0-based image attachment index inside the user message (exact per-instance match).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_index: Option<usize>,
    pub image_sha256: String,
    pub env_context: Value,
}

/// CustomEntry payload persisted alongside a user message timestamp in `data/sessions/<id>.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedImageEnvContextEntry {
    pub message_timestamp: u64,
    pub images: Vec<ImageEnvContextBinding>,
}

/// Validates structured `envContext` JSON fields and deterministically rebuilds `summaryText`
/// server-side so Lightbox display and LLM input always match 1:1 and never contain missing fields.
pub fn canonicalize_env_context(raw: &Value) -> Result<Value, String> {
    let Some(obj) = raw.as_object() else {
        return Err("图片环境信息必须是 JSON 对象".to_owned());
    };

    let captured_at_ms = obj.get("capturedAtMs").and_then(Value::as_u64).unwrap_or(0);

    let fw = obj.get("foregroundWindow").and_then(Value::as_object);
    let title = fw
        .and_then(|o| o.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .chars()
        .take(512)
        .collect::<String>();
    let process_name = fw
        .and_then(|o| o.get("processName"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .chars()
        .take(128)
        .collect::<String>();
    let pid = fw
        .and_then(|o| o.get("pid"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(u64::from(u32::MAX)) as u32;
    let executable_path = fw
        .and_then(|o| o.get("executablePath"))
        .and_then(Value::as_str)
        .map(|s| s.trim().chars().take(512).collect::<String>())
        .filter(|s| !s.is_empty());
    let width = fw
        .and_then(|o| o.get("width"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(65_535) as u32;
    let height = fw
        .and_then(|o| o.get("height"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(65_535) as u32;
    let dpi = fw
        .and_then(|o| o.get("dpi"))
        .and_then(Value::as_u64)
        .unwrap_or(96)
        .clamp(96, 960) as u32;

    let ui_text_summary: Vec<String> = obj
        .get("uiTextSummary")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().chars().take(360).collect::<String>())
                .filter(|s| !s.is_empty())
                .take(48)
                .collect()
        })
        .unwrap_or_default();

    let ss = obj.get("systemState").and_then(Value::as_object);
    let cpu_used_percent = ss
        .and_then(|o| o.get("cpuUsedPercent"))
        .and_then(Value::as_u64)
        .map(|v| v.min(100) as u32);
    let memory_used_percent = ss
        .and_then(|o| o.get("memoryUsedPercent"))
        .and_then(Value::as_u64)
        .map(|v| v.min(100) as u32);
    let memory_used_mb = ss
        .and_then(|o| o.get("memoryUsedMb"))
        .and_then(Value::as_u64);
    let memory_total_mb = ss
        .and_then(|o| o.get("memoryTotalMb"))
        .and_then(Value::as_u64);
    let network_summary = ss
        .and_then(|o| o.get("networkSummary"))
        .and_then(Value::as_str)
        .map(|s| s.trim().chars().take(256).collect::<String>())
        .filter(|s| !s.is_empty());
    let os_summary = ss
        .and_then(|o| o.get("osSummary"))
        .and_then(Value::as_str)
        .map(|s| s.trim().chars().take(256).collect::<String>())
        .filter(|s| !s.is_empty());
    let monitors: Vec<String> = ss
        .and_then(|o| o.get("monitors"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().chars().take(128).collect::<String>())
                .filter(|s| !s.is_empty())
                .take(16)
                .collect()
        })
        .unwrap_or_default();

    let mut lines = Vec::new();
    if !title.is_empty() || !process_name.is_empty() {
        let display_title = if title.is_empty() {
            "(无标题)"
        } else {
            &title
        };
        let mut win_line = format!("前台窗口：{display_title}");
        if !process_name.is_empty() {
            win_line.push_str(&format!(" | 进程：{process_name} (PID {pid})"));
        }
        if width > 0 && height > 0 {
            let scale = ((f64::from(dpi.max(96)) / 96.0) * 100.0).round() as u32;
            win_line.push_str(&format!(" | {width}×{height} · {scale}%"));
        }
        lines.push(win_line);
        if let Some(ref exe) = executable_path {
            lines.push(format!("可执行路径：{exe}"));
        }
    }
    if !ui_text_summary.is_empty() {
        lines.push("界面文本摘要：".to_owned());
        for item in &ui_text_summary {
            lines.push(format!("- {item}"));
        }
    }
    let mut sys_parts = Vec::new();
    if let Some(ref os) = os_summary {
        sys_parts.push(os.clone());
    }
    if let Some(cpu) = cpu_used_percent {
        sys_parts.push(format!("CPU {cpu}%"));
    }
    if let (Some(used), Some(total), Some(pct)) =
        (memory_used_mb, memory_total_mb, memory_used_percent)
    {
        sys_parts.push(format!("内存 {used}/{total} MB ({pct}%)"));
    }
    if let Some(ref net) = network_summary {
        sys_parts.push(format!("网络：{net}"));
    }
    if !monitors.is_empty() {
        sys_parts.push(format!("显示器：{}", monitors.join("；")));
    }
    if !sys_parts.is_empty() {
        lines.push(format!("系统状态：{}", sys_parts.join(" | ")));
    }
    let summary_text = lines.join("\n");

    let mut fw_map = serde_json::Map::new();
    fw_map.insert("title".to_owned(), json!(title));
    fw_map.insert("processName".to_owned(), json!(process_name));
    fw_map.insert("pid".to_owned(), json!(pid));
    if let Some(exe) = executable_path {
        fw_map.insert("executablePath".to_owned(), json!(exe));
    }
    fw_map.insert("width".to_owned(), json!(width));
    fw_map.insert("height".to_owned(), json!(height));
    fw_map.insert("dpi".to_owned(), json!(dpi));

    let mut ss_map = serde_json::Map::new();
    if let Some(cpu) = cpu_used_percent {
        ss_map.insert("cpuUsedPercent".to_owned(), json!(cpu));
    }
    if let Some(pct) = memory_used_percent {
        ss_map.insert("memoryUsedPercent".to_owned(), json!(pct));
    }
    if let Some(used) = memory_used_mb {
        ss_map.insert("memoryUsedMb".to_owned(), json!(used));
    }
    if let Some(total) = memory_total_mb {
        ss_map.insert("memoryTotalMb".to_owned(), json!(total));
    }
    if let Some(net) = network_summary {
        ss_map.insert("networkSummary".to_owned(), json!(net));
    }
    ss_map.insert("monitors".to_owned(), json!(monitors));
    if let Some(os) = os_summary {
        ss_map.insert("osSummary".to_owned(), json!(os));
    }

    Ok(json!({
        "capturedAtMs": captured_at_ms,
        "foregroundWindow": Value::Object(fw_map),
        "uiTextSummary": ui_text_summary,
        "systemState": Value::Object(ss_map),
        "summaryText": summary_text,
        "blockedPasswordFocus": false,
    }))
}

/// Registers the `on_context` hook for image env-context expansion and multi-turn cumulative budget guarding.
pub struct ImageContextHook;

impl ImageContextHook {
    pub fn register(api: &mut ExtensionRegistrar) {
        api.on_context_with_system(|mut event, ctx| async move {
            expand_image_env_contexts(&ctx.session_branch(), &mut event.messages);
            if let Some(limit) = ctx
                .model()
                .and_then(|m| m.input_limits)
                .and_then(|l| l.max_request_bytes)
                && estimate_messages_request_bytes(&event.messages) > limit.saturating_mul(88) / 100
            {
                // Keep the expanded copy even if compression fails. Only the final
                // request builder can reject a request, after conversion to provider messages.
                let mut candidate = event.messages.clone();
                if let Ok(updated) = tokio::task::spawn_blocking(move || {
                    recompress_history(&mut candidate, limit);
                    candidate
                })
                .await
                {
                    event.messages = updated;
                }
            }
            Ok(Some(pi_session::ContextEventResult {
                messages: Some(event.messages),
            }))
        });
    }
}

/// Extracts `message_timestamp -> Vec<ImageEnvContextBinding>` from the active session branch.
pub fn collect_branch_image_env_contexts(
    branch: &[SessionEntry],
) -> HashMap<u64, Vec<ImageEnvContextBinding>> {
    let mut map: HashMap<u64, Vec<ImageEnvContextBinding>> = HashMap::new();
    let users: HashMap<_, _> = branch
        .iter()
        .filter_map(|e| match e {
            SessionEntry::Message(m) if m.message.role() == "user" => {
                Some((m.id.as_str(), m.message.timestamp()))
            }
            _ => None,
        })
        .collect();
    for entry in branch {
        let SessionEntry::Custom(custom) = entry else {
            continue;
        };
        if custom.custom_type != IMAGE_ENV_CONTEXT_CUSTOM_TYPE {
            continue;
        }
        let Some(ref data) = custom.data else {
            continue;
        };
        if let Ok(parsed) = serde_json::from_value::<PersistedImageEnvContextEntry>(data.clone()) {
            let timestamp = if let Some(id) = data.get("userEntryId") {
                let Some(ts) = id.as_str().and_then(|id| users.get(id)) else {
                    continue;
                };
                *ts
            } else {
                parsed.message_timestamp
            };
            map.entry(timestamp).or_default().extend(parsed.images);
        }
    }
    map
}

/// Computes per-image SHA-256 hex digests for a user message's image blocks (for session-level caching).
pub fn compute_user_image_shas(user: &pi_ai::UserMessage) -> Vec<Option<String>> {
    let UserContent::Blocks(blocks) = &user.content else {
        return Vec::new();
    };
    blocks
        .iter()
        .filter_map(|b| match b {
            UserContentBlock::Image(img) => Some(
                base64::engine::general_purpose::STANDARD
                    .decode(&img.data)
                    .ok()
                    .map(|raw| format!("{:x}", Sha256::digest(&raw))),
            ),
            UserContentBlock::Text(_) => None,
        })
        .collect()
}

/// Appends fenced `[附图环境信息]` blocks to matching user messages strictly in-memory for LLM calls.
///
/// Only expands bindings whose image actually exists in the user message (`P1-17`):
/// matches by `(image_index, image_sha256)` when `image_index` is present, or by `image_sha256`
/// for legacy entries without an index.
pub fn expand_image_env_contexts(branch: &[SessionEntry], messages: &mut [AgentMessage]) {
    let empty_cache = HashMap::new();
    expand_image_env_contexts_with_sha_cache(branch, messages, &empty_cache);
}

/// Variant of `expand_image_env_contexts` that reuses caller-precomputed SHA-256 digests keyed by
/// unambiguous `user.timestamp` (falling back to live hashing when absent), avoiding repeated
/// base64 decoding & SHA-256 across multi-turn projections (`R3-P1-04`).
pub fn expand_image_env_contexts_with_sha_cache(
    branch: &[SessionEntry],
    messages: &mut [AgentMessage],
    unique_ts_shas: &HashMap<u64, Vec<Option<String>>>,
) {
    let bindings_map = collect_branch_image_env_contexts(branch);
    if bindings_map.is_empty() {
        return;
    }

    for message in messages.iter_mut() {
        let AgentMessage::User(user) = message else {
            continue;
        };
        let Some(bindings) = bindings_map.get(&user.timestamp) else {
            continue;
        };
        if !matches!(&user.content, UserContent::Blocks(_)) {
            continue;
        }

        let owned_shas;
        let present_shas: &[Option<String>] = match unique_ts_shas.get(&user.timestamp) {
            Some(cached) => cached.as_slice(),
            None => {
                owned_shas = compute_user_image_shas(user);
                owned_shas.as_slice()
            }
        };
        if present_shas.is_empty() {
            continue;
        }

        let mut used_indices = vec![false; present_shas.len()];
        let mut summaries = Vec::new();
        for binding in bindings {
            let matched_slot = if let Some(idx) = binding.image_index {
                present_shas
                    .get(idx)
                    .and_then(Option::as_deref)
                    .filter(|sha| *sha == binding.image_sha256 && !used_indices[idx])
                    .map(|_| idx)
            } else {
                present_shas
                    .iter()
                    .enumerate()
                    .find(|(idx, sha)| {
                        !used_indices[*idx] && sha.as_deref() == Some(binding.image_sha256.as_str())
                    })
                    .map(|(idx, _)| idx)
            };
            let Some(slot) = matched_slot else {
                continue;
            };
            used_indices[slot] = true;
            let canonical = canonicalize_env_context(&binding.env_context)
                .unwrap_or_else(|_| binding.env_context.clone());
            if let Some(summary) = canonical
                .get("summaryText")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                summaries.push(summary.to_owned());
            }
        }
        if summaries.is_empty() {
            continue;
        }
        let fenced = format!("[附图环境信息]\n{}", summaries.join("\n---\n"));
        if let UserContent::Blocks(blocks) = &mut user.content {
            blocks.push(UserContentBlock::text(fenced));
        }
    }
}

fn estimate_messages_request_bytes(messages: &[AgentMessage]) -> usize {
    // Include text, tool results, images, and conservative JSON framing overhead (`P1-21`).
    let serialized = serde_json::to_vec(messages).map_or(0, |v| v.len());
    serialized.saturating_add(16 * 1024)
}

/// Estimates cumulative serialized request bytes across conversation messages and protectively
/// recompresses older user-turn images in-memory when approaching `max_request_bytes`.
/// Returns an actionable error if the payload still exceeds `max_request_bytes` after recompression.
pub fn guard_cumulative_image_request_bytes(
    messages: &mut [AgentMessage],
    max_request_bytes: usize,
) -> Result<(), String> {
    recompress_history(messages, max_request_bytes);
    let total_bytes = estimate_messages_request_bytes(messages);
    if total_bytes > max_request_bytes {
        return Err(format!(
            "请求体积约 {total_bytes} 字节，超过模型单次上限 {max_request_bytes} 字节。请压缩历史或减少附图。"
        ));
    }
    Ok(())
}

fn recompress_history(messages: &mut [AgentMessage], max_request_bytes: usize) {
    let soft_budget = (max_request_bytes as f64 * 0.88) as usize;

    let mut total_bytes = estimate_messages_request_bytes(messages);
    if total_bytes <= soft_budget {
        return;
    }

    let mut user_indices_with_images: Vec<usize> = Vec::new();
    for (idx, msg) in messages.iter().enumerate() {
        if let AgentMessage::User(user) = msg
            && let UserContent::Blocks(blocks) = &user.content
            && blocks
                .iter()
                .any(|b| matches!(b, UserContentBlock::Image(_)))
        {
            user_indices_with_images.push(idx);
        }
    }

    // Recompress older turns first, keeping the newest user turn untouched unless still over hard limit.
    let older_count = user_indices_with_images.len().saturating_sub(1);
    for &msg_idx in &user_indices_with_images[..older_count] {
        if total_bytes <= soft_budget {
            break;
        }
        recompress_user_message_images(
            &mut messages[msg_idx],
            &mut total_bytes,
            soft_budget,
            220 * 1024,
        );
    }

    // If still above hard limit, also try recompressing the newest turn's large images.
    if total_bytes > max_request_bytes
        && let Some(&latest_idx) = user_indices_with_images.last()
    {
        recompress_user_message_images(
            &mut messages[latest_idx],
            &mut total_bytes,
            max_request_bytes,
            260 * 1024,
        );
    }
}

fn recompress_user_message_images(
    msg: &mut AgentMessage,
    total_bytes: &mut usize,
    target_total: usize,
    per_image_target: usize,
) {
    let AgentMessage::User(user) = msg else {
        return;
    };
    let UserContent::Blocks(blocks) = &mut user.content else {
        return;
    };
    for block in blocks.iter_mut() {
        if *total_bytes <= target_total {
            break;
        }
        let UserContentBlock::Image(img) = block else {
            continue;
        };
        if img.data.len() < 200 * 1024 {
            continue;
        }
        if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(&img.data)
            && let Ok(recompressed) =
                cst_image::compress_for_context_budget(&raw, &img.mime_type, per_image_target)
        {
            let new_b64 = base64::engine::general_purpose::STANDARD.encode(&recompressed.bytes);
            if new_b64.len() < img.data.len() {
                *total_bytes = total_bytes.saturating_sub(img.data.len() - new_b64.len());
                img.data = new_b64;
                img.mime_type = recompressed.mime_type.to_owned();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_ai::{ImageContent, UserMessage};
    use pi_session::CustomEntry;
    use serde_json::json;

    #[test]
    fn expands_env_context_only_when_matching_image_is_present() {
        let raw_bytes = b"demo-image-bytes";
        let sha = format!("{:x}", Sha256::digest(raw_bytes));
        let b64 = base64::engine::general_purpose::STANDARD.encode(raw_bytes);
        let entry = SessionEntry::Custom(CustomEntry {
            id: "c1".to_owned(),
            parent_id: None,
            timestamp: "2026-12-13T00:00:00Z".to_owned(),
            custom_type: IMAGE_ENV_CONTEXT_CUSTOM_TYPE.to_owned(),
            data: Some(json!({
                "messageTimestamp": 1001,
                "images": [{
                    "imageIndex": 0,
                    "imageSha256": sha,
                    "envContext": {
                        "foregroundWindow": {
                            "title": "任务管理器",
                            "processName": "Taskmgr.exe",
                            "pid": 1234,
                            "width": 1200,
                            "height": 800,
                            "dpi": 96
                        },
                        "uiTextSummary": [],
                        "systemState": { "monitors": [] },
                        "summaryText": "SPOOFED_TEXT_MUST_BE_IGNORED"
                    }
                }]
            })),
        });
        let mut messages = vec![AgentMessage::User(UserMessage {
            content: UserContent::Blocks(vec![UserContentBlock::Image(ImageContent {
                mime_type: "image/png".to_owned(),
                data: b64,
            })]),
            timestamp: 1001,
        })];

        expand_image_env_contexts(&[entry], &mut messages);
        let AgentMessage::User(u) = &messages[0] else {
            panic!("expected user message");
        };
        let UserContent::Blocks(blocks) = &u.content else {
            panic!("expected blocks");
        };
        assert_eq!(blocks.len(), 2);
        let UserContentBlock::Text(t) = &blocks[1] else {
            panic!("expected appended text block");
        };
        assert!(t.text.contains("Taskmgr.exe"));
        assert!(!t.text.contains("SPOOFED_TEXT_MUST_BE_IGNORED"));
    }

    #[test]
    fn breakdown_hooks_matches_actual_expanded_fence_for_hash_mismatch_duplicate_slot_and_empty_summary()
     {
        use pi_session::compute_context_breakdown_with_options;

        let raw_a = b"image-bytes-A";
        let sha_a = format!("{:x}", Sha256::digest(raw_a));
        let b64_a = base64::engine::general_purpose::STANDARD.encode(raw_a);

        let raw_b = b"image-bytes-B-different";
        let b64_b = base64::engine::general_purpose::STANDARD.encode(raw_b);

        let valid_env_ctx = |title: &str, proc_name: &str| {
            json!({
                "foregroundWindow": {
                    "title": title,
                    "processName": proc_name,
                    "pid": 1234,
                    "width": 1200,
                    "height": 800,
                    "dpi": 96
                },
                "uiTextSummary": [],
                "systemState": { "monitors": [] }
            })
        };

        // Case 1 & 2: Same timestamp / same slot 0, image replaced with raw_b whose hash != sha_a ->
        // expand_image_env_contexts must NOT inject fence, and breakdown hooks MUST be 0.
        let branch_mismatch = vec![SessionEntry::Custom(CustomEntry {
            id: "c-mismatch".to_owned(),
            parent_id: None,
            timestamp: "2026-12-13T00:00:00Z".to_owned(),
            custom_type: IMAGE_ENV_CONTEXT_CUSTOM_TYPE.to_owned(),
            data: Some(json!({
                "messageTimestamp": 2001,
                "images": [{
                    "imageIndex": 0,
                    "imageSha256": sha_a,
                    "envContext": valid_env_ctx("旧图窗口", "OldApp.exe")
                }]
            })),
        })];
        let mut msgs_mismatch = vec![AgentMessage::User(UserMessage {
            content: UserContent::Blocks(vec![UserContentBlock::Image(ImageContent {
                mime_type: "image/png".to_owned(),
                data: b64_b.clone(),
            })]),
            timestamp: 2001,
        })];
        expand_image_env_contexts(&branch_mismatch, &mut msgs_mismatch);
        let empty = HashMap::new();
        let bd_mismatch = compute_context_breakdown_with_options(
            &msgs_mismatch,
            &branch_mismatch,
            0,
            Some(&empty),
            None,
            None,
        );
        assert_eq!(
            bd_mismatch.hooks, 0,
            "hash-mismatched image must produce 0 hook tokens"
        );

        // Case 3: Duplicate slot bindings (same imageIndex 0 twice) -> only first valid binding injects.
        let branch_dup = vec![SessionEntry::Custom(CustomEntry {
            id: "c-dup".to_owned(),
            parent_id: None,
            timestamp: "2026-12-13T00:00:00Z".to_owned(),
            custom_type: IMAGE_ENV_CONTEXT_CUSTOM_TYPE.to_owned(),
            data: Some(json!({
                "messageTimestamp": 2002,
                "images": [
                    {
                        "imageIndex": 0,
                        "imageSha256": sha_a,
                        "envContext": valid_env_ctx("任务管理器", "Taskmgr.exe")
                    },
                    {
                        "imageIndex": 0,
                        "imageSha256": sha_a,
                        "envContext": valid_env_ctx("重复槽位", "Dup.exe")
                    }
                ]
            })),
        })];
        let mut msgs_dup = vec![AgentMessage::User(UserMessage {
            content: UserContent::Blocks(vec![UserContentBlock::Image(ImageContent {
                mime_type: "image/png".to_owned(),
                data: b64_a.clone(),
            })]),
            timestamp: 2002,
        })];
        expand_image_env_contexts(&branch_dup, &mut msgs_dup);
        let actual_fence_len = match &msgs_dup[0] {
            AgentMessage::User(u) => match &u.content {
                UserContent::Blocks(blocks) => blocks
                    .iter()
                    .filter_map(|b| match b {
                        UserContentBlock::Text(t) if t.text.starts_with("[附图环境信息]\n") => {
                            Some(t.text.len())
                        }
                        _ => None,
                    })
                    .sum::<usize>(),
                _ => 0,
            },
            _ => 0,
        };
        assert!(actual_fence_len > 0);
        let bd_dup = compute_context_breakdown_with_options(
            &msgs_dup,
            &branch_dup,
            0,
            Some(&empty),
            None,
            None,
        );
        assert_eq!(bd_dup.hooks, (actual_fence_len as u64).div_ceil(4));

        // Case 4: Empty summaryText -> no fence and 0 hook tokens.
        let branch_empty = vec![SessionEntry::Custom(CustomEntry {
            id: "c-empty".to_owned(),
            parent_id: None,
            timestamp: "2026-12-13T00:00:00Z".to_owned(),
            custom_type: IMAGE_ENV_CONTEXT_CUSTOM_TYPE.to_owned(),
            data: Some(json!({
                "messageTimestamp": 2003,
                "images": [{
                    "imageIndex": 0,
                    "imageSha256": sha_a,
                    "envContext": { "summaryText": "   " }
                }]
            })),
        })];
        let mut msgs_empty = vec![AgentMessage::User(UserMessage {
            content: UserContent::Blocks(vec![UserContentBlock::Image(ImageContent {
                mime_type: "image/png".to_owned(),
                data: b64_a,
            })]),
            timestamp: 2003,
        })];
        expand_image_env_contexts(&branch_empty, &mut msgs_empty);
        let bd_empty = compute_context_breakdown_with_options(
            &msgs_empty,
            &branch_empty,
            0,
            Some(&empty),
            None,
            None,
        );
        assert_eq!(bd_empty.hooks, 0);
    }
}
