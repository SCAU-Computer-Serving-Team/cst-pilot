use std::collections::BTreeMap;

use pi_ai::{ImageContent, JsonValue, Model, ModelInputModality, TextContent, UserContentBlock};
use pi_runtime::codemode::{
    CodemodeError, CodemodeErrorKind, CodemodeOutputItem, CodemodeStoreWrites,
};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::bitlocker::credentials::{HIDDEN, redact as redact_recovery_password};
use crate::codemode::{
    CodemodeNestedCallRecord, MAX_IMAGES, MAX_NESTED_DETAIL_BYTES, MAX_TOTAL_IMAGE_BASE64_BYTES,
};
use crate::tools::MAX_OUTPUT_BYTES;

const CHARS_PER_TOKEN: usize = 4;
const MAX_CONSOLE_LINES_IN_DETAILS: usize = 64;
const MAX_CONSOLE_LINE_BYTES: usize = 512;
const MAX_TITLE_CHARS: usize = 64;
const MAX_ARGS_PREVIEW_CHARS: usize = 160;

pub fn redact_text(input: &str) -> String {
    let stage1 = redact_recovery_password(input);
    cst_collect::redact_hard_credentials(&stage1)
}

pub fn redact_json_value(value: &Value) -> Value {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
        Value::String(s) => Value::String(redact_text(s)),
        Value::Array(items) => Value::Array(items.iter().map(redact_json_value).collect()),
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                if k.eq_ignore_ascii_case("recoveryPassword") {
                    out.insert(k.clone(), Value::String(HIDDEN.to_owned()));
                } else if cst_collect::is_sensitive_object_key(k) {
                    out.insert(k.clone(), Value::String("[REDACTED]".to_owned()));
                } else {
                    out.insert(redact_text(k), redact_json_value(v));
                }
            }
            Value::Object(out)
        }
    }
}

pub fn redact_store_writes(writes: &CodemodeStoreWrites) -> CodemodeStoreWrites {
    let mut set = BTreeMap::new();
    for (k, v) in &writes.set {
        set.insert(redact_text(k), redact_json_value(v));
    }
    let delete = writes.delete.iter().map(|k| redact_text(k)).collect();
    CodemodeStoreWrites { set, delete }
}

pub fn clip_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

pub fn clip_utf8_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let suffix = "…";
    if max_bytes < suffix.len() {
        return text[..text.floor_char_boundary(max_bytes)].to_owned();
    }
    let budget = max_bytes.saturating_sub(suffix.len());
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        if idx + ch.len_utf8() > budget {
            break;
        }
        end = idx + ch.len_utf8();
    }
    let mut out = text[..end].to_owned();
    out.push_str(suffix);
    out
}

pub fn hash_base64_image(data: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data.as_bytes());
    hasher.finalize().into()
}

pub fn extract_script_title(raw_code: &str) -> String {
    for raw_line in raw_code.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("//") {
            let body = rest.trim();
            if body.to_ascii_lowercase().starts_with("@options:") {
                continue;
            }
            if !body.is_empty() {
                return clip_chars(&redact_text(body), MAX_TITLE_CHARS);
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("/*") {
            let body = rest
                .trim_end_matches("*/")
                .trim()
                .trim_start_matches('*')
                .trim();
            if !body.is_empty() {
                return clip_chars(&redact_text(body), MAX_TITLE_CHARS);
            }
            continue;
        }
        break;
    }
    "执行脚本".to_owned()
}

pub fn count_script_lines(raw_code: &str) -> usize {
    raw_code.lines().count()
}

pub fn format_args_preview(args: &Value) -> String {
    let redacted = redact_json_value(args);
    let rendered = match &redacted {
        Value::Null => String::new(),
        Value::Object(map) => {
            if map.is_empty() {
                String::new()
            } else {
                map.iter()
                    .take(6)
                    .map(|(k, v)| {
                        let val_str = match v {
                            Value::String(s) => serde_json::to_string(&clip_chars(s, 64))
                                .unwrap_or_else(|_| "\"…\"".to_owned()),
                            other => serde_json::to_string(other).unwrap_or_default(),
                        };
                        format!("{k}: {val_str}")
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        }
        other => serde_json::to_string(other).unwrap_or_default(),
    };
    let single_line = rendered.replace(['\r', '\n'], " ");
    clip_chars(single_line.trim(), MAX_ARGS_PREVIEW_CHARS)
}

pub fn format_nested_detail(raw: &str) -> String {
    let raw = raw.trim();
    let safe = match serde_json::from_str::<Value>(raw) {
        Ok(value @ (Value::Object(_) | Value::Array(_))) => redact_json_value(&value).to_string(),
        _ => redact_text(raw),
    };
    clip_utf8_bytes(&safe, MAX_NESTED_DETAIL_BYTES)
}

fn non_vision_note(model: Option<&Model>) -> Option<&'static str> {
    let m = model?;
    if m.input.contains(&ModelInputModality::Image) {
        None
    } else {
        Some("当前模型不支持视觉输入，图片将在发送给模型时省略。")
    }
}

pub fn format_head_tail_bounded(text: &str, max_chars: usize, max_bytes: usize) -> (String, bool) {
    let total_chars = text.chars().count();
    if total_chars <= max_chars && text.len() <= max_bytes {
        return (text.to_owned(), false);
    }
    if max_chars == 0 || max_bytes < 96 {
        return (
            clip_utf8_bytes("[输出已按 0 token 上限截断]", max_bytes),
            true,
        );
    }

    let mut head_char_limit = (max_chars.saturating_mul(65) / 100).max(1);
    let mut tail_char_limit = (max_chars.saturating_mul(25) / 100).max(1);
    let mut head_byte_limit = (max_bytes.saturating_mul(65) / 100).max(32);
    let mut tail_byte_limit = (max_bytes.saturating_mul(25) / 100).max(16);

    for _ in 0..8 {
        let mut head_end = 0usize;
        let mut head_chars = 0usize;
        for (idx, ch) in text.char_indices() {
            if head_chars >= head_char_limit || idx + ch.len_utf8() > head_byte_limit {
                break;
            }
            head_end = idx + ch.len_utf8();
            head_chars += 1;
        }

        let mut tail_start = text.len();
        let mut tail_chars = 0usize;
        let mut tail_bytes = 0usize;
        for (idx, ch) in text.char_indices().rev() {
            if idx < head_end {
                break;
            }
            if tail_chars >= tail_char_limit || tail_bytes + ch.len_utf8() > tail_byte_limit {
                break;
            }
            tail_start = idx;
            tail_chars += 1;
            tail_bytes += ch.len_utf8();
        }

        let omitted_chars = total_chars.saturating_sub(head_chars + tail_chars);
        let omitted_bytes = text
            .len()
            .saturating_sub(head_end + (text.len() - tail_start));
        let marker = format!(
            "\n\n... [输出已截断，省略约 {omitted_chars} 字符 / {omitted_bytes} 字节] ...\n\n"
        );
        let candidate = format!("{}{marker}{}", &text[..head_end], &text[tail_start..]);
        if candidate.len() <= max_bytes && candidate.chars().count() <= max_chars.saturating_add(64)
        {
            return (candidate, true);
        }
        head_char_limit = (head_char_limit * 80 / 100).max(1);
        tail_char_limit = (tail_char_limit * 80 / 100).max(1);
        head_byte_limit = (head_byte_limit * 80 / 100).max(16);
        tail_byte_limit = (tail_byte_limit * 80 / 100).max(8);
    }

    (
        clip_utf8_bytes(text, max_bytes.saturating_sub(48)) + "\n[输出已按字节上限截断]",
        true,
    )
}

#[test]
fn bounded_output_respects_byte_limits_and_extreme_budgets() {
    let text = "文😀".repeat(100);
    for limit in [0, 1, 2, 3, 20, 95, 100, usize::MAX] {
        for chars in [0, 1, usize::MAX] {
            assert!(format_head_tail_bounded(&text, chars, limit).0.len() <= limit);
        }
    }
}

pub struct FormattedCodemodeOutput {
    pub content: Vec<UserContentBlock>,
    pub output_truncated: bool,
    pub image_count: usize,
    pub image_hashes: Vec<(usize, [u8; 32])>,
    pub console_lines: Vec<String>,
}

pub fn format_codemode_output(
    output: &[CodemodeOutputItem],
    return_value: Option<&JsonValue>,
    max_output_tokens: u64,
    model: Option<&Model>,
) -> Result<FormattedCodemodeOutput, String> {
    let mut text_items: Vec<String> = Vec::new();
    let mut console_lines_full: Vec<String> = Vec::new();
    let mut image_blocks: Vec<ImageContent> = Vec::new();
    let mut image_hashes: Vec<(usize, [u8; 32])> = Vec::new();
    let mut total_image_base64_bytes = 0usize;

    for item in output {
        match item {
            CodemodeOutputItem::Text { text, console } => {
                let safe = redact_text(text);
                if *console {
                    console_lines_full.push(safe);
                } else {
                    text_items.push(safe);
                }
            }
            CodemodeOutputItem::Image { data, mime_type } => {
                if image_blocks.len() >= MAX_IMAGES {
                    return Err(format!(
                        "脚本返回图片数量超过上限（最多 {MAX_IMAGES} 张），请减少 image() 调用。"
                    ));
                }
                total_image_base64_bytes = total_image_base64_bytes.saturating_add(data.len());
                if total_image_base64_bytes > MAX_TOTAL_IMAGE_BASE64_BYTES {
                    return Err(
                        "脚本返回图片累计 Base64 体积超过 12 MiB 上限，请减少返回图片数量或缩小尺寸。"
                            .to_owned(),
                    );
                }
                let img_idx = image_blocks.len();
                image_hashes.push((img_idx, hash_base64_image(data)));
                image_blocks.push(ImageContent {
                    data: data.clone(),
                    mime_type: mime_type.clone(),
                });
            }
        }
    }

    if let Some(val) = return_value
        && !val.is_null()
    {
        let rendered = match val {
            Value::String(s) => redact_text(s),
            other => serde_json::to_string(&redact_json_value(other)).unwrap_or_default(),
        };
        if !rendered.is_empty() {
            text_items.push(rendered);
        }
    }

    let mut sections: Vec<String> = Vec::new();
    if text_items.len() == 1 {
        sections.push(text_items.remove(0));
    } else if text_items.len() > 1 {
        let total = text_items.len();
        let combined = text_items
            .into_iter()
            .enumerate()
            .map(|(i, t)| format!("==> text {}/{total} <==\n{t}", i + 1))
            .collect::<Vec<_>>()
            .join("\n\n");
        sections.push(combined);
    }

    if !console_lines_full.is_empty() {
        sections.push(format!(
            "<console_output>\n{}\n</console_output>",
            console_lines_full.join("\n")
        ));
    }

    if !image_blocks.is_empty() {
        let mut note = format!(
            "脚本已附带 {} 张图片（内存中直传，未落盘）。",
            image_blocks.len()
        );
        if let Some(vn) = non_vision_note(model) {
            note.push(' ');
            note.push_str(vn);
        }
        sections.push(note);
    }

    let combined_raw = sections.join("\n\n");
    let max_chars = (max_output_tokens as usize).saturating_mul(CHARS_PER_TOKEN);
    let (bounded_text, output_truncated) =
        format_head_tail_bounded(&combined_raw, max_chars, MAX_OUTPUT_BYTES);

    let mut content: Vec<UserContentBlock> = Vec::with_capacity(image_blocks.len() + 1);
    content.push(UserContentBlock::Text(TextContent::new(
        if bounded_text.is_empty() {
            "(无输出)".to_owned()
        } else {
            bounded_text
        },
    )));
    let image_count = image_blocks.len();
    for img in image_blocks {
        content.push(UserContentBlock::Image(img));
    }

    let console_lines: Vec<String> = console_lines_full
        .into_iter()
        .take(MAX_CONSOLE_LINES_IN_DETAILS)
        .map(|line| clip_utf8_bytes(&line, MAX_CONSOLE_LINE_BYTES))
        .collect();

    Ok(FormattedCodemodeOutput {
        content,
        output_truncated,
        image_count,
        image_hashes,
        console_lines,
    })
}

pub fn collect_redacted_console_lines(output: &[CodemodeOutputItem]) -> Vec<String> {
    output
        .iter()
        .filter_map(|item| match item {
            CodemodeOutputItem::Text {
                text,
                console: true,
            } => Some(clip_utf8_bytes(&redact_text(text), MAX_CONSOLE_LINE_BYTES)),
            _ => None,
        })
        .take(MAX_CONSOLE_LINES_IN_DETAILS)
        .collect()
}

pub fn format_error_for_ui_and_model(
    error: &CodemodeError,
    calls: &[CodemodeNestedCallRecord],
) -> (String, String, String) {
    let interrupted = error.message == "InternalError: interrupted";
    let (kind_str, ui_summary) = match error.kind {
        CodemodeErrorKind::Timeout => (
            "timeout".to_owned(),
            "脚本执行超时，已中止运行。".to_owned(),
        ),
        CodemodeErrorKind::Aborted => ("aborted".to_owned(), "脚本执行已中止。".to_owned()),
        CodemodeErrorKind::Sandbox => {
            if interrupted {
                (
                    "timeout".to_owned(),
                    "脚本超出沙箱执行预算，已中断。".to_owned(),
                )
            } else {
                (
                    "sandbox".to_owned(),
                    "脚本沙箱运行异常，已安全退出。".to_owned(),
                )
            }
        }
        CodemodeErrorKind::Script => {
            let kind = "script".to_owned();
            let summary = if error.message.contains("out of memory") {
                "脚本内存超出 256 MiB 上限。".to_owned()
            } else if error.message.contains("stack overflow") {
                "脚本调用栈超出 512 KiB 上限。".to_owned()
            } else if error.message.contains("never settle") {
                "脚本存在无法完成的异步等待，已中止。".to_owned()
            } else {
                "脚本执行出错，点击对应子调用或查看输出详情定位原因。".to_owned()
            };
            (kind, summary)
        }
    };

    let mut model_text = match error.kind {
        CodemodeErrorKind::Sandbox if interrupted => {
            "脚本超出沙箱执行预算，已中断。请检查循环退出条件，或用检索过滤、分页参数缩小数据量。"
                .to_owned()
        }
        CodemodeErrorKind::Timeout => {
            format!(
                "{}（可在脚本首行 // @options 中将 timeout_ms 最高设至 {}，或拆分耗时子调用）",
                redact_text(&error.message),
                super::MAX_TIMEOUT_MS
            )
        }
        CodemodeErrorKind::Script => redact_text(
            error
                .stack
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&error.message),
        ),
        CodemodeErrorKind::Aborted | CodemodeErrorKind::Sandbox => redact_text(&error.message),
    };
    if !calls.is_empty() {
        let summary = calls
            .iter()
            .map(|c| {
                let ms = c.duration_ms.unwrap_or(0);
                format!("{} ({}, {}ms)", c.name, c.status, ms)
            })
            .collect::<Vec<_>>()
            .join(", ");
        model_text.push_str(&format!("\n失败前已发起的子调用：{summary}"));
    }
    let (bounded_model_text, _) = format_head_tail_bounded(&model_text, 12_000, MAX_OUTPUT_BYTES);
    (kind_str, ui_summary, bounded_model_text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_runtime_interrupt_is_reported_as_budget_exhaustion() {
        let mut error = CodemodeError {
            kind: CodemodeErrorKind::Sandbox,
            name: None,
            message: "InternalError: interrupted".into(),
            stack: None,
        };
        let (kind, ui, model) = format_error_for_ui_and_model(&error, &[]);
        assert_eq!(kind, "timeout");
        assert!(ui.contains("执行预算") && model.contains("执行预算"));

        error.message = "background operation interrupted by host".into();
        let (kind, _, model) = format_error_for_ui_and_model(&error, &[]);
        assert_eq!(kind, "sandbox");
        assert_eq!(model, error.message);
    }
}
