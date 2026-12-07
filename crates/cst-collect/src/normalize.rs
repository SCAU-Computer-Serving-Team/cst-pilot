use std::collections::BTreeMap;

use serde_json::Value;

/// Extracted pure features of a completed tool execution shared identically by `cst-collect` producers and `telemetry`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolResultFeatures {
    pub result_bytes: u64,
    pub is_truncated: bool,
    pub is_degraded: bool,
    pub delivered_item_count: Option<u64>,
    pub public_provider: Option<String>,
    pub public_fetch_mode: Option<String>,
}

/// Resolves canonical `toolScope` with default completion (`sys -> overview`, `driver -> problem`,
/// `eventlog -> recent`, `bitlocker -> status`; `disk` keeps valid enum values; others `None`).
/// Byte-for-byte identical to `telemetry::collect::Collector::tool_start`.
pub fn normalize_tool_scope(tool_name: &str, input: &Value) -> Option<String> {
    let default = match tool_name {
        "sys" => Some("overview"),
        "driver" => Some("problem"),
        "eventlog" => Some("recent"),
        "bitlocker" => Some("status"),
        _ => None,
    };
    if default.is_some() || tool_name == "disk" {
        input
            .get("scope")
            .and_then(Value::as_str)
            .filter(|scope| match tool_name {
                "sys" => matches!(*scope, "overview" | "proc" | "gpu" | "io" | "sensor"),
                "driver" => matches!(*scope, "problem" | "core" | "external" | "find"),
                "eventlog" => matches!(
                    *scope,
                    "recent"
                        | "boot"
                        | "crash"
                        | "service"
                        | "disk"
                        | "security"
                        | "query"
                        | "detail"
                ),
                "bitlocker" => matches!(*scope, "status" | "unlock" | "decrypt"),
                "disk" => matches!(*scope, "space" | "info" | "health" | "all" | "usage"),
                _ => false,
            })
            .or(default)
            .map(str::to_owned)
    } else {
        None
    }
}

/// Validates public enum-like distribution strings (`[A-Za-z0-9_-]{1,64}`).
pub fn sanitize_public_distribution_token(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|v| {
            !v.is_empty()
                && v.len() <= 64
                && v.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        })
        .map(str::to_owned)
}

/// Extracts `resultBytes`, `isTruncated`, `isDegraded`, `deliveredItemCount`, and public web provider/mode
/// from raw concatenated `AgentToolResult` UTF-8 text blocks and `details` JSON.
/// Identical to `telemetry::collect::Collector::tool_end`.
pub fn extract_tool_result_features(
    tool_name: &str,
    tool_scope: Option<&str>,
    is_error: bool,
    concatenated_text: &str,
    details: &Value,
) -> ToolResultFeatures {
    let result_bytes = concatenated_text.len() as u64;

    let text_truncated = (tool_name != "codemode")
        .then(|| serde_json::from_str::<Value>(concatenated_text).ok())
        .flatten()
        .is_some_and(|v| v.get("outputTruncated") == Some(&Value::Bool(true)));
    let is_truncated = text_truncated
        || details.pointer("/truncation/truncated") == Some(&Value::Bool(true))
        || details.get("outputTruncated") == Some(&Value::Bool(true))
        || details.get("truncated") == Some(&Value::Bool(true));

    let scope = tool_scope.unwrap_or("");
    let calls = (tool_name == "codemode")
        .then(|| details.get("calls").and_then(Value::as_array))
        .flatten();
    let is_degraded = calls.is_some_and(|calls| {
        calls.iter().any(|call| {
            matches!(
                call.get("status").and_then(Value::as_str),
                Some("error" | "cancelled")
            )
        })
    }) || details.get("degraded") == Some(&Value::Bool(true))
        || details.get(tool_name).and_then(|v| v.get("degraded")) == Some(&Value::Bool(true))
        || (!scope.is_empty()
            && details.get(scope).and_then(|v| v.get("degraded")) == Some(&Value::Bool(true)))
        || (tool_name == "disk"
            && details
                .pointer("/usage/degradedFrom")
                .and_then(Value::as_str)
                .is_some_and(|v| !v.is_empty()))
        || (tool_name == "ls"
            && details
                .get("degradedFrom")
                .and_then(Value::as_str)
                .is_some_and(|v| !v.is_empty()));

    let delivered_item_count = if !is_error && matches!(tool_name, "runbook" | "runbook_deliver") {
        Some(
            details
                .get("items")
                .or_else(|| details.pointer("/runbook/items"))
                .and_then(|v| v.as_u64().or_else(|| v.as_array().map(|a| a.len() as u64)))
                .unwrap_or(0),
        )
    } else {
        calls.map(|calls| calls.len() as u64)
    };

    let public_provider = if tool_name == "web_search" {
        sanitize_public_distribution_token(details.get("provider"))
    } else {
        None
    };

    let public_fetch_mode = if matches!(tool_name, "web_fetch" | "fetch_content") {
        sanitize_public_distribution_token(details.get("fetchMode").or_else(|| details.get("mode")))
    } else {
        None
    };

    ToolResultFeatures {
        result_bytes,
        is_truncated,
        is_degraded,
        delivered_item_count,
        public_provider,
        public_fetch_mode,
    }
}

/// Maps provider name to billing currency (`"CNY"` / `"USD"` when map present, `""` when map absent).
pub fn resolve_provider_currency<'a>(
    provider: &str,
    currency_map: Option<&'a BTreeMap<String, String>>,
) -> &'a str {
    currency_map
        .map(|map| map.get(provider).map(String::as_str).unwrap_or("USD"))
        .unwrap_or("")
}
