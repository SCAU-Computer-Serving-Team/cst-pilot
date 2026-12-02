use cst_collect::{
    CollectedEvent, ErrorDetail, EventOrigin, ProcessRole, SeverityLevel,
    mask_bitlocker_recovery_passwords,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Maximum encoded JSONL line length including the trailing `\n` (`8 KiB`, matching `ffgrep` `MAX_LINE_BYTES`).
pub const MAX_LOG_LINE_BYTES: usize = 8 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanicDetail {
    pub source_location: String,
    pub thread_name: String,
}

/// Canonical JSONL record written to `<role>-<pid>.<seq>.jsonl` and `web-<pid>.<seq>.jsonl` (`doc/log/API.md`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogRecord {
    pub timestamp: String,
    pub level: SeverityLevel,
    pub domain: String,
    pub process_name: ProcessRole,
    pub process_id: u32,
    pub process_instance_id: String,
    pub event_origin: EventOrigin,
    pub crate_name: String,
    pub module_path: String,
    pub event_name: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gateway_request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_truncated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attributes: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorDetail>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panic: Option<PanicDetail>,
}

impl LogRecord {
    pub fn from_collected(event: &CollectedEvent) -> Self {
        let attributes = event
            .attributes
            .as_ref()
            .and_then(|payload| payload.to_json_object());
        let error = event.error.as_ref().map(|err| ErrorDetail {
            error_kind: err.error_kind.clone(),
            error_code_namespace: err.error_code_namespace.clone(),
            error_code: err.error_code.clone(),
            error_message: scrub_unstructured_hard_secrets(&err.error_message),
        });
        Self {
            timestamp: event.timestamp.clone(),
            level: event.level,
            domain: event.domain.as_str().to_owned(),
            process_name: event.process_name,
            process_id: event.process_id,
            process_instance_id: event.process_instance_id.clone(),
            event_origin: event.event_origin,
            crate_name: non_empty_or(&event.crate_name, "unknown"),
            module_path: non_empty_or(&event.module_path, "unknown"),
            event_name: non_empty_or(&event.event_name, "diagnostic.log"),
            message: scrub_unstructured_hard_secrets(&event.message),
            session_id: event.session_id.clone(),
            gateway_request_id: event.gateway_request_id.clone(),
            http_request_id: event.http_request_id.clone(),
            tool_call_id: event.tool_call_id.clone(),
            duration_ms: event.duration_ms,
            log_truncated: None,
            original_bytes: None,
            attributes,
            error,
            panic: None,
        }
    }
}

fn non_empty_or(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Scrubs accidental hard credentials (`Bearer <token>`, `?ticket=...`, BitLocker 48-digit recovery passwords)
/// from free-form diagnostic or upstream error text while keeping file paths, URLs, queries, and error descriptions intact.
pub fn scrub_unstructured_hard_secrets(raw: &str) -> String {
    let mut text = mask_bitlocker_recovery_passwords(raw);
    for marker in ["Bearer ", "bearer "] {
        while let Some(idx) = text.find(marker) {
            let token_start = idx + marker.len();
            let rest = &text[token_start..];
            let token_len = rest
                .bytes()
                .take_while(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'=' | b'+' | b'/')
                })
                .count();
            if token_len >= 8 && &rest[..token_len] != "[REDACTED]" {
                text.replace_range(token_start..token_start + token_len, "[REDACTED]");
            } else {
                break;
            }
        }
    }
    for ticket_pat in ["ticket=", "Ticket=", "TICKET=", "access_token=", "refresh_token="] {
        let mut search_from = 0;
        while let Some(rel) = text[search_from..].find(ticket_pat) {
            let val_start = search_from + rel + ticket_pat.len();
            let rest = &text[val_start..];
            let val_len = rest
                .bytes()
                .take_while(|b| !b.is_ascii_whitespace() && !matches!(b, b'&' | b'"' | b'\'' | b'#'))
                .count();
            if val_len > 0 && &rest[..val_len] != "[REDACTED]" {
                text.replace_range(val_start..val_start + val_len, "[REDACTED]");
                search_from = val_start + "[REDACTED]".len();
            } else {
                search_from = val_start + val_len.max(1);
            }
            if search_from >= text.len() {
                break;
            }
        }
    }
    text
}

pub fn floor_utf8_boundary(s: &str, max_bytes: usize) -> usize {
    if max_bytes >= s.len() {
        return s.len();
    }
    let mut idx = max_bytes;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn truncate_str_with_suffix(s: &str, max_bytes: usize) -> String {
    const SUFFIX: &str = "…[truncated]";
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    if max_bytes <= SUFFIX.len() {
        let cut = floor_utf8_boundary(s, max_bytes);
        return s[..cut].to_owned();
    }
    let body_budget = max_bytes - SUFFIX.len();
    let cut = floor_utf8_boundary(s, body_budget);
    let mut out = String::with_capacity(cut + SUFFIX.len());
    out.push_str(&s[..cut]);
    out.push_str(SUFFIX);
    out
}

fn shrink_json_value_strings(value: &mut Value, max_str_bytes: usize, max_items: usize) {
    match value {
        Value::String(s) => {
            if s.len() > max_str_bytes {
                *s = truncate_str_with_suffix(s, max_str_bytes);
            }
        }
        Value::Array(items) => {
            if items.len() > max_items {
                items.truncate(max_items);
            }
            for item in items {
                shrink_json_value_strings(item, max_str_bytes, max_items);
            }
        }
        Value::Object(map) => {
            if map.len() > max_items {
                let keep_keys: Vec<String> = map.keys().take(max_items).cloned().collect();
                map.retain(|k, _| keep_keys.contains(k));
            }
            for val in map.values_mut() {
                shrink_json_value_strings(val, max_str_bytes, max_items);
            }
        }
        _ => {}
    }
}

fn encode_json_line(record: &LogRecord) -> Option<Vec<u8>> {
    let mut buf = serde_json::to_vec(record).ok()?;
    buf.push(b'\n');
    Some(buf)
}

/// Encodes [`LogRecord`] to a single UTF-8 JSONL line guaranteed to end with `\n` and
/// never exceed `MAX_LOG_LINE_BYTES` (`8192` bytes).
/// Truncation priority (`doc/log/API.md`): `error.errorMessage` -> `attributes` -> `message`.
pub fn project_jsonl_line(mut record: LogRecord) -> Vec<u8> {
    if let Some(buf) = encode_json_line(&record)
        && buf.len() <= MAX_LOG_LINE_BYTES
    {
        return buf;
    }

    let full_len = encode_json_line(&record).map_or(MAX_LOG_LINE_BYTES + 1, |b| b.len());
    record.log_truncated = Some(true);
    record.original_bytes = Some(full_len as u64);

    // 1. Shrink `error.errorMessage` first (`2048` -> `512` -> `128` bytes).
    for budget in [2048usize, 512, 128] {
        if let Some(err) = record.error.as_mut()
            && err.error_message.len() > budget
        {
            err.error_message = truncate_str_with_suffix(&err.error_message, budget);
            if let Some(buf) = encode_json_line(&record)
                && buf.len() <= MAX_LOG_LINE_BYTES
            {
                return buf;
            }
        }
    }

    // 2. Shrink `attributes` strings and collection sizes (`512` -> `128` -> `48` -> summary stub).
    if record.attributes.is_some() {
        for (str_budget, item_budget) in [(512usize, 16usize), (128, 8), (48, 4)] {
            if let Some(attrs) = record.attributes.as_mut() {
                let mut as_val = Value::Object(std::mem::take(attrs));
                shrink_json_value_strings(&mut as_val, str_budget, item_budget);
                if let Value::Object(shrunk) = as_val {
                    *attrs = shrunk;
                }
            }
            if let Some(buf) = encode_json_line(&record)
                && buf.len() <= MAX_LOG_LINE_BYTES
            {
                return buf;
            }
        }
        record.attributes = None;
        if let Some(buf) = encode_json_line(&record)
            && buf.len() <= MAX_LOG_LINE_BYTES
        {
            return buf;
        }
    }

    // 3. Bound metadata strings and binary-shrink `message` (accounting for `\uXXXX` JSON escaping).
    if record.module_path.len() > 128 {
        record.module_path = truncate_str_with_suffix(&record.module_path, 128);
    }
    for msg_budget in [2048usize, 1024, 512, 256, 128, 64, 16, 0] {
        record.message = truncate_str_with_suffix(&record.message, msg_budget);
        if let Some(buf) = encode_json_line(&record)
            && buf.len() <= MAX_LOG_LINE_BYTES
        {
            return buf;
        }
    }

    // 4. Ultimate fallback envelope (guaranteed < 512 bytes and valid JSONL).
    let minimal = LogRecord {
        timestamp: truncate_str_with_suffix(&record.timestamp, 40),
        level: record.level,
        domain: truncate_str_with_suffix(&record.domain, 32),
        process_name: record.process_name,
        process_id: record.process_id,
        process_instance_id: truncate_str_with_suffix(&record.process_instance_id, 32),
        event_origin: record.event_origin,
        crate_name: truncate_str_with_suffix(&record.crate_name, 48),
        module_path: "unknown".to_owned(),
        event_name: truncate_str_with_suffix(&record.event_name, 64),
        message: "…[truncated]".to_owned(),
        session_id: None,
        gateway_request_id: None,
        http_request_id: None,
        tool_call_id: None,
        duration_ms: record.duration_ms,
        log_truncated: Some(true),
        original_bytes: Some(full_len as u64),
        attributes: None,
        error: None,
        panic: None,
    };
    encode_json_line(&minimal).unwrap_or_else(|| b"{\"level\":\"error\",\"logTruncated\":true}\n".to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cst_collect::{CollectedPayload, EventDomain, ToolAttributes};
    use serde_json::json;

    #[test]
    fn truncates_oversized_chinese_and_control_records_within_8kib_valid_jsonl() {
        let huge_err = "错误详情🔥\u{0007}".repeat(1200);
        let huge_attr = "路径参数测试C:\\Windows\\System32\\".repeat(400);
        let huge_msg = "消息正文".repeat(1500);
        let event = CollectedEvent {
            timestamp: "2026-12-02T23:10:00.123+08:00".to_owned(),
            domain: EventDomain::Tool,
            level: SeverityLevel::Error,
            process_name: ProcessRole::Server,
            process_id: 9999,
            process_instance_id: "srv_112233".to_owned(),
            event_origin: EventOrigin::NativeProcess,
            crate_name: "cst-kit".into(),
            module_path: "cst_kit::tools".into(),
            event_name: "tool.execution_end".into(),
            message: huge_msg,
            session_id: Some("6bc5458b-d5b5-4266-84ec-d5e3c6e98672".to_owned()),
            gateway_request_id: None,
            http_request_id: Some("req_abc".to_owned()),
            tool_call_id: Some("call_1".to_owned()),
            duration_ms: Some(45),
            attributes: Some(CollectedPayload::tool(ToolAttributes {
                tool_name: "read".to_owned(),
                arguments_summary: Some(json!({ "text": huge_attr })),
                ..Default::default()
            })),
            error: Some(ErrorDetail::new("io_error", huge_err)),
        };

        let line = project_jsonl_line(LogRecord::from_collected(&event));
        assert!(line.len() <= MAX_LOG_LINE_BYTES, "actual len = {}", line.len());
        assert_eq!(line.last(), Some(&b'\n'));
        let parsed: Value = serde_json::from_slice(&line).expect("must remain valid JSON");
        assert_eq!(parsed["logTruncated"], Value::Bool(true));
        assert!(parsed["originalBytes"].as_u64().unwrap() > MAX_LOG_LINE_BYTES as u64);
        assert_eq!(parsed["crateName"], "cst-kit");
    }

    #[test]
    fn scrubs_accidental_bearer_ticket_and_recovery_password_in_message() {
        let raw = "failed GET /?ticket=tok_secret_99 with Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload and key 111111-222222-333333-444444-555555-666666-777777-888888";
        let scrubbed = scrub_unstructured_hard_secrets(raw);
        assert!(!scrubbed.contains("tok_secret_99"));
        assert!(!scrubbed.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(!scrubbed.contains("111111-222222"));
        assert!(scrubbed.contains("[REDACTED]"));
        assert!(scrubbed.contains("[REDACTED_RECOVERY_PASSWORD]"));
    }
}
