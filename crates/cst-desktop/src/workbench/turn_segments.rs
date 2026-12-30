use std::collections::BTreeMap;
use std::ops::Range;
use std::time::Instant;

use gpui::{HighlightStyle, StyledText};
use gpui_kit::{Hsla, IntoElement, ParentElement, SharedString, Styled, Window, div};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;

use crate::theme::{DesktopPalette, TypographyScale, apply_scale, scale};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecialToolKind {
    SysOverview,
    Runbook,
    WebSearch,
    BitLocker,
    Codemode,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCallPart {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    pub execution: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ThinkingPart {
    pub thinking: String,
    pub redacted: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImageContentPart {
    pub mime_type: String,
    pub data_base64: Option<String>,
    pub attachment_id: Option<String>,
    pub env_context: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConversationPart {
    Thinking(ThinkingPart),
    Text(String),
    Tools(Vec<ToolCallPart>),
    Special {
        kind: SpecialToolKind,
        call: ToolCallPart,
    },
    Image(ImageContentPart),
}

#[derive(Debug, Clone)]
pub struct TurnEntry {
    pub id: Option<String>,
    pub role: String,
    pub timestamp_ms: u64,
    pub duration_ms: Option<u64>,
    pub work_started_ms: Option<u64>,
    pub work_ended_ms: Option<u64>,
    pub stop_reason: Option<String>,
    pub steered: bool,
    pub error_message: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub raw: Value,
}

impl TurnEntry {
    pub fn from_json(val: &Value, fallback_idx: usize) -> Self {
        let msg = val.get("message").unwrap_or(val);
        let id = val
            .get("id")
            .or_else(|| msg.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| Some(format!("entry-{fallback_idx}")));
        let role = msg
            .get("role")
            .or_else(|| val.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let timestamp_ms = msg
            .get("timestamp")
            .or_else(|| val.get("timestamp"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let duration_ms = msg
            .get("durationMs")
            .or_else(|| val.get("durationMs"))
            .and_then(Value::as_u64);
        let work = msg.get("work").or_else(|| val.get("work"));
        let work_started_ms = work
            .and_then(|w| w.get("startedAt"))
            .and_then(Value::as_u64);
        let work_ended_ms = work.and_then(|w| w.get("endedAt")).and_then(Value::as_u64);
        let stop_reason = msg
            .get("stopReason")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let steered = msg.get("steered").and_then(Value::as_bool).unwrap_or(false);
        let error_message = msg
            .get("errorMessage")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let provider = msg
            .get("provider")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let model = msg.get("model").and_then(Value::as_str).map(str::to_owned);
        Self {
            id,
            role,
            timestamp_ms,
            duration_ms,
            work_started_ms,
            work_ended_ms,
            stop_reason,
            steered,
            error_message,
            provider,
            model,
            raw: msg.clone(),
        }
    }

    pub fn stable_key(&self) -> String {
        self.id
            .clone()
            .unwrap_or_else(|| format!("stamp:{}", self.timestamp_ms))
    }
}

/// Classifies the 5 standalone special diagnostic tools (`sys(overview)`, `runbook*`, `web_search`, `bitlocker(unlock/decrypt)`, `codemode`).
pub fn special_tool_kind(call: &ToolCallPart) -> Option<SpecialToolKind> {
    let scope = call
        .arguments
        .get("scope")
        .or_else(|| call.arguments.get("action"))
        .and_then(Value::as_str);
    if call.name == "sys" && scope.unwrap_or("overview") == "overview" {
        return Some(SpecialToolKind::SysOverview);
    }
    if is_runbook_tool(&call.name) {
        if call.name == "runbook"
            && call
                .arguments
                .get("action")
                .is_some_and(|action| action != "plan")
        {
            return None;
        }
        return Some(SpecialToolKind::Runbook);
    }
    if call.name == "web_search" {
        return Some(SpecialToolKind::WebSearch);
    }
    if call.name == "bitlocker" && matches!(scope, Some("unlock" | "decrypt")) {
        return Some(SpecialToolKind::BitLocker);
    }
    if call.name == "codemode" {
        return Some(SpecialToolKind::Codemode);
    }
    None
}

fn is_runbook_tool(name: &str) -> bool {
    name == "runbook"
}

pub fn is_standalone_tool(call: &ToolCallPart, result: Option<&Value>) -> bool {
    if special_tool_kind(call).is_some() {
        return true;
    }
    if call.name == "read"
        && let Some(res) = result
    {
        let content = res
            .get("message")
            .unwrap_or(res)
            .get("content")
            .and_then(Value::as_array);
        if content.is_some_and(|arr| {
            arr.iter().any(|p| {
                p.get("type").and_then(Value::as_str) == Some("image")
                    && p.get("data")
                        .and_then(Value::as_str)
                        .is_some_and(|data| !data.trim().is_empty())
            })
        }) {
            return true;
        }
    }
    false
}

/// Extracts plain text of a message (`string` or concatenated `text` blocks).
pub fn extract_message_text(msg: &Value) -> String {
    let content = msg.get("content").unwrap_or(&Value::Null);
    if let Some(s) = content.as_str() {
        return s.to_owned();
    }
    if let Some(arr) = content.as_array() {
        let mut lines = Vec::new();
        for item in arr {
            if item.get("type").and_then(Value::as_str) == Some("text")
                && let Some(t) = item.get("text").and_then(Value::as_str)
            {
                lines.push(t);
            }
        }
        return lines.join("\n");
    }
    if let Some(summary) = msg.get("summary").and_then(Value::as_str) {
        return summary.to_owned();
    }
    String::new()
}

pub fn extract_user_images(msg: &Value) -> Vec<ImageContentPart> {
    let mut out = Vec::new();
    if let Some(arr) = msg.get("content").and_then(Value::as_array) {
        for item in arr {
            if item.get("type").and_then(Value::as_str) == Some("image") {
                out.push(ImageContentPart {
                    mime_type: item
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .unwrap_or("image/png")
                        .to_owned(),
                    data_base64: item.get("data").and_then(Value::as_str).map(str::to_owned),
                    attachment_id: item
                        .get("attachmentId")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    env_context: item.get("envContext").cloned(),
                });
            }
        }
    }
    out
}

pub fn ordered_parts(msg: &Value) -> Vec<ConversationPart> {
    let mut parts: Vec<ConversationPart> = Vec::new();
    let content = msg.get("content").unwrap_or(&Value::Null);
    if let Some(s) = content.as_str() {
        if !s.is_empty() {
            parts.push(ConversationPart::Text(s.to_owned()));
        }
        return parts;
    }
    let Some(arr) = content.as_array() else {
        return parts;
    };

    for item in arr {
        let ptype = item.get("type").and_then(Value::as_str).unwrap_or("");
        match ptype {
            "image" => {
                parts.push(ConversationPart::Image(ImageContentPart {
                    mime_type: item
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .unwrap_or("image/png")
                        .to_owned(),
                    data_base64: item.get("data").and_then(Value::as_str).map(str::to_owned),
                    attachment_id: item
                        .get("attachmentId")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    env_context: item.get("envContext").cloned(),
                }));
            }
            "thinking" => {
                let thinking = item
                    .get("thinking")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let redacted = item
                    .get("redacted")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                parts.push(ConversationPart::Thinking(ThinkingPart {
                    thinking,
                    redacted,
                }));
            }
            "toolCall" => {
                let call = ToolCallPart {
                    id: item
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    name: item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    arguments: item
                        .get("arguments")
                        .cloned()
                        .unwrap_or_else(|| Value::Object(serde_json::Map::new())),
                    execution: item.get("execution").cloned(),
                };
                if let Some(kind) = special_tool_kind(&call) {
                    parts.push(ConversationPart::Special { kind, call });
                } else if let Some(ConversationPart::Tools(calls)) = parts.last_mut() {
                    calls.push(call);
                } else {
                    parts.push(ConversationPart::Tools(vec![call]));
                }
            }
            "text" => {
                let text = item.get("text").and_then(Value::as_str).unwrap_or("");
                if let Some(ConversationPart::Text(prev)) = parts.last_mut() {
                    prev.push('\n');
                    prev.push_str(text);
                } else {
                    parts.push(ConversationPart::Text(text.to_owned()));
                }
            }
            _ => {}
        }
    }
    parts
}

#[derive(Debug, Clone)]
pub struct Turn {
    pub user: Option<TurnEntry>,
    pub assistants: Vec<TurnEntry>,
    pub summary: Option<TurnEntry>,
    pub compaction: Option<TurnEntry>,
}

pub fn is_conversation_role(role: &str) -> bool {
    matches!(
        role,
        "user" | "assistant" | "branchSummary" | "compactionSummary"
    )
}

#[derive(Clone, Default)]
pub struct ToolResults {
    by_call_id: BTreeMap<String, Value>,
    runbooks_by_entry: BTreeMap<String, BTreeMap<String, Value>>,
    deprecated_runbooks: BTreeMap<String, Option<String>>,
}

impl ToolResults {
    pub fn by_call_id(&self) -> &BTreeMap<String, Value> {
        &self.by_call_id
    }

    pub fn deprecated_runbooks(&self) -> &BTreeMap<String, Option<String>> {
        &self.deprecated_runbooks
    }

    pub fn for_normal(&self, entry_id: &str, call: &ToolCallPart) -> Option<&Value> {
        if is_runbook_tool(&call.name) {
            return self.runbooks_by_entry.get(entry_id)?.get(&call.id);
        }
        self.by_call_id.get(&call.id)
    }

    pub fn for_special(
        &self,
        kind: SpecialToolKind,
        entry_id: &str,
        call_id: &str,
    ) -> Option<&Value> {
        if kind == SpecialToolKind::Runbook {
            return self.runbooks_by_entry.get(entry_id)?.get(call_id);
        }
        self.by_call_id.get(call_id)
    }
}

/// Groups visible session entries into turns and pairs Runbook results with their assistant entry.
pub fn group_turns_and_results(raw_entries: &[Value]) -> (Vec<Turn>, ToolResults) {
    let mut turns: Vec<Turn> = Vec::new();
    let mut tool_results = ToolResults::default();
    let mut assistant_key: Option<String> = None;
    let mut runbook_calls = BTreeMap::new();

    for (idx, raw) in raw_entries.iter().enumerate() {
        let entry = TurnEntry::from_json(raw, idx);
        if entry.role == "toolResult" {
            if let Some(call_id) = entry.raw["toolCallId"].as_str().filter(|s| !s.is_empty()) {
                if let Some(key) = &assistant_key
                    && let Some(&(name, deprecate)) = runbook_calls.get(call_id)
                    && entry.raw["toolName"].as_str() == Some(name)
                {
                    runbook_calls.remove(call_id);
                    if deprecate
                        && entry.raw.get("isError").and_then(Value::as_bool) != Some(true)
                        && let Some(rb) = entry
                            .raw
                            .get("details")
                            .and_then(|d| d.get("runbook"))
                            .and_then(Value::as_object)
                        && rb.get("action").and_then(Value::as_str) == Some("deprecated")
                        && let Some(rid) = rb.get("runbookId").and_then(Value::as_str)
                    {
                        let reason = rb
                            .get("deprecatedReason")
                            .or_else(|| rb.get("reason"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                        tool_results
                            .deprecated_runbooks
                            .insert(rid.to_owned(), reason);
                    }
                    tool_results
                        .runbooks_by_entry
                        .entry(key.clone())
                        .or_default()
                        .insert(call_id.to_owned(), entry.raw.clone());
                }
                tool_results
                    .by_call_id
                    .insert(call_id.to_owned(), entry.raw);
            }
            continue;
        }
        if matches!(entry.role.as_str(), "user" | "assistant") {
            assistant_key = None;
            runbook_calls.clear();
        }
        if entry.role == "assistant" {
            assistant_key = Some(entry.stable_key());
            let message = raw.get("message").unwrap_or(raw);
            for part in message["content"].as_array().into_iter().flatten() {
                if part["type"].as_str() == Some("toolCall")
                    && let Some(name) = part["name"].as_str().filter(|name| is_runbook_tool(name))
                    && let Some(call_id) = part["id"].as_str()
                {
                    let deprecate = name == "runbook"
                        && part.pointer("/arguments/action").and_then(Value::as_str)
                            == Some("deprecate");
                    runbook_calls.insert(call_id, (name, deprecate));
                }
            }
        }
        if !is_conversation_role(&entry.role) {
            continue;
        }
        match entry.role.as_str() {
            "user" => turns.push(Turn {
                user: Some(entry),
                assistants: Vec::new(),
                summary: None,
                compaction: None,
            }),
            "branchSummary" => turns.push(Turn {
                user: None,
                assistants: Vec::new(),
                summary: Some(entry),
                compaction: None,
            }),
            "compactionSummary" => turns.push(Turn {
                user: None,
                assistants: Vec::new(),
                summary: None,
                compaction: Some(entry),
            }),
            "assistant" => {
                if let Some(last) = turns.last_mut()
                    && last.summary.is_none()
                    && last.compaction.is_none()
                {
                    last.assistants.push(entry);
                } else {
                    turns.push(Turn {
                        user: None,
                        assistants: vec![entry],
                        summary: None,
                        compaction: None,
                    });
                }
            }
            _ => {}
        }
    }

    (turns, tool_results)
}

#[cfg(test)]
mod runbook_result_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reused_runbook_call_id_is_paired_only_with_its_own_assistant_entry() {
        let card = |id| {
            json!({"id": id, "message": {"role": "assistant", "content": [
                {"type": "toolCall", "id": "reused", "name": "runbook"}
            ]}})
        };
        let result = |name, plan| {
            json!({"role": "toolResult", "toolCallId": "reused",
            "toolName": name, "details": {"runbook": {"runbookId": plan}}})
        };
        let (turns, results) = group_turns_and_results(&[
            card("first"),
            result("runbook", "plan-a"),
            json!({"role": "user", "content": "next"}),
            card("second"),
            result("disk", "wrong-tool"),
            result("runbook", "plan-b"),
            card("pending"),
        ]);
        let plans: Vec<_> = turns
            .iter()
            .flat_map(|turn| split_turn(&turn.assistants).process)
            .filter_map(|part| match part.part {
                ConversationPart::Special { kind, call } => Some(
                    results
                        .for_special(kind, &part.entry_key, &call.id)
                        .and_then(|res| res["details"]["runbook"]["runbookId"].as_str()),
                ),
                _ => None,
            })
            .collect();
        assert_eq!(plans, [Some("plan-a"), Some("plan-b"), None]);
    }
}

pub fn active_turn_index(turns: &[Turn], running: bool) -> Option<usize> {
    if !running || turns.is_empty() {
        return None;
    }
    let mut idx = turns.len();
    while idx > 0 {
        idx -= 1;
        if turns[idx].summary.is_none() && turns[idx].compaction.is_none() {
            return Some(idx);
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct TurnPart {
    pub entry_key: String,
    pub timestamp_ms: u64,
    pub is_final_entry: bool,
    pub part: ConversationPart,
}

#[derive(Debug, Clone)]
pub struct SplitTurnOutput {
    pub process: Vec<TurnPart>,
    pub final_text: String,
    pub final_entry_id: Option<String>,
    pub total_duration_ms: u64,
    pub was_aborted: bool,
    pub was_steered: bool,
    pub assistant_error: Option<AssistantErrorPresentation>,
}

pub use cst_client::conversation::{
    AssistantErrorPresentation, AutoRetryState, format_assistant_error,
    format_assistant_error_with_retry,
};

/// Splits an assistant chain into collapsible `process` items + standalone items vs trailing `final_text`.
pub fn split_turn(assistants: &[TurnEntry]) -> SplitTurnOutput {
    let mut process = Vec::new();
    let mut final_text = String::new();
    let mut final_entry_id = None;
    let mut total_duration_ms = 0u64;
    let mut earliest_work_start: Option<u64> = None;
    let mut latest_work_end: Option<u64> = None;
    let mut was_aborted = false;
    let mut was_steered = false;
    let mut assistant_error = None;

    for (index, entry) in assistants.iter().enumerate() {
        total_duration_ms = total_duration_ms.saturating_add(entry.duration_ms.unwrap_or(0));
        if let Some(ws) = entry.work_started_ms {
            earliest_work_start = Some(earliest_work_start.map_or(ws, |cur| cur.min(ws)));
        }
        if let Some(we) = entry.work_ended_ms {
            latest_work_end = Some(latest_work_end.map_or(we, |cur| cur.max(we)));
        }
        let is_final = index + 1 == assistants.len();
        if is_final {
            final_entry_id = entry.id.clone();
            if entry.stop_reason.as_deref() == Some("aborted") {
                was_aborted = true;
            } else {
                if entry.steered {
                    was_steered = true;
                }
                if let Some(ref err_msg) = entry.error_message
                    && !err_msg.trim().is_empty()
                {
                    assistant_error =
                        Some(format_assistant_error(entry.provider.as_deref(), err_msg));
                } else if entry.stop_reason.as_deref() == Some("error") {
                    assistant_error = Some(format_assistant_error(entry.provider.as_deref(), ""));
                }
            }
        }

        let parts = ordered_parts(&entry.raw);
        let mut final_part_idx: Option<usize> = None;
        for (pi, p) in parts.iter().enumerate().rev() {
            match p {
                ConversationPart::Thinking(_) => continue,
                ConversationPart::Text(t) if t.trim().is_empty() => continue,
                _ => {
                    final_part_idx = Some(pi);
                    break;
                }
            }
        }

        for (pi, p) in parts.into_iter().enumerate() {
            if is_final
                && Some(pi) == final_part_idx
                && let ConversationPart::Text(t) = p
            {
                final_text = t;
                continue;
            }
            if let ConversationPart::Text(ref t) = p
                && t.trim().is_empty()
            {
                continue;
            }
            process.push(TurnPart {
                entry_key: entry.stable_key(),
                timestamp_ms: entry.timestamp_ms,
                is_final_entry: is_final,
                part: p,
            });
        }
    }

    if total_duration_ms == 0
        && let (Some(ws), Some(we)) = (earliest_work_start, latest_work_end)
    {
        total_duration_ms = we.saturating_sub(ws);
    }

    SplitTurnOutput {
        process,
        final_text,
        final_entry_id,
        total_duration_ms,
        was_aborted,
        was_steered,
        assistant_error,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnSegmentKind {
    Process,
    Visible,
}

#[derive(Debug, Clone)]
pub struct TurnSegment {
    pub kind: TurnSegmentKind,
    pub key: String,
    pub parts: Vec<TurnPart>,
    expansion_anchor: Option<(usize, usize)>,
}

impl TurnSegment {
    /// Source part / call offsets before result-dependent splitting.
    pub fn expansion_anchor(&self) -> Option<(usize, usize)> {
        self.expansion_anchor
    }
}

fn push_turn_segment_item(
    segments: &mut Vec<TurnSegment>,
    kind: TurnSegmentKind,
    item: TurnPart,
    anchor: (usize, usize),
) {
    if let Some(prev) = segments.last_mut()
        && prev.kind == kind
    {
        if kind == TurnSegmentKind::Process
            && matches!(item.part, ConversationPart::Tools(_))
            && matches!(
                prev.parts.last(),
                Some(last_part)
                    if matches!(last_part.part, ConversationPart::Tools(_))
                        && (last_part.entry_key == item.entry_key
                            || !matches!(
                                &item.part,
                                ConversationPart::Tools(calls)
                                    if calls.iter().any(|c| is_runbook_tool(&c.name))
                            ))
            )
        {
            if let ConversationPart::Tools(new_calls) = item.part
                && let Some(last_part) = prev.parts.last_mut()
                && let ConversationPart::Tools(prev_calls) = &mut last_part.part
            {
                prev_calls.extend(new_calls);
                last_part.is_final_entry |= item.is_final_entry;
            }
            return;
        }
        prev.parts.push(item);
        return;
    }
    let key = format!(
        "{}-{}-{}",
        if kind == TurnSegmentKind::Visible {
            "visible"
        } else {
            "process"
        },
        item.timestamp_ms,
        segments.len()
    );
    segments.push(TurnSegment {
        kind,
        key,
        parts: vec![item],
        expansion_anchor: (kind == TurnSegmentKind::Process).then_some(anchor),
    });
}

/// Groups `process` parts into alternating `Process` and `Visible` (special tools / standalone images) segments,
/// always preserving `process-start` at index `0` for the turn working-duration header.
pub fn build_turn_segments(process: Vec<TurnPart>) -> Vec<TurnSegment> {
    build_turn_segments_with_results(process, &BTreeMap::new())
}

/// Splits `process` parts with `tool_results` awareness so standalone `read`+image calls render outside
/// the collapsible `Process` header just like web `splitToolCalls`.
pub fn build_turn_segments_with_results(
    process: Vec<TurnPart>,
    tool_results: &BTreeMap<String, Value>,
) -> Vec<TurnSegment> {
    let mut segments: Vec<TurnSegment> = Vec::new();
    for (part_idx, item) in process.into_iter().enumerate() {
        match item.part {
            ConversationPart::Special { .. } | ConversationPart::Image(_) => {
                push_turn_segment_item(
                    &mut segments,
                    TurnSegmentKind::Visible,
                    item,
                    (part_idx, 0),
                );
            }
            ConversationPart::Text(ref text) => {
                if !text.trim().is_empty() {
                    push_turn_segment_item(
                        &mut segments,
                        TurnSegmentKind::Visible,
                        item,
                        (part_idx, 0),
                    );
                }
            }
            ConversationPart::Tools(calls) => {
                let mut calls = calls.into_iter().enumerate().peekable();
                let kind_for = |call: &ToolCallPart| {
                    if is_standalone_tool(call, tool_results.get(&call.id)) {
                        TurnSegmentKind::Visible
                    } else {
                        TurnSegmentKind::Process
                    }
                };
                while let Some((first_idx, first)) = calls.next() {
                    let kind = kind_for(&first);
                    let mut run = vec![first];
                    // Keep standalone calls as separate parts, preserving subsequent element IDs.
                    while let Some((_, call)) = calls.next_if(|(_, call)| {
                        kind == TurnSegmentKind::Process && kind_for(call) == kind
                    }) {
                        run.push(call);
                    }
                    let part = TurnPart {
                        entry_key: item.entry_key.clone(),
                        timestamp_ms: item.timestamp_ms,
                        is_final_entry: item.is_final_entry,
                        part: ConversationPart::Tools(run),
                    };
                    push_turn_segment_item(&mut segments, kind, part, (part_idx, first_idx));
                }
            }
            _ => {
                push_turn_segment_item(&mut segments, TurnSegmentKind::Process, item, (part_idx, 0))
            }
        }
    }
    if segments
        .first()
        .is_none_or(|s| s.kind != TurnSegmentKind::Process)
    {
        segments.insert(
            0,
            TurnSegment {
                kind: TurnSegmentKind::Process,
                key: "process-start".to_owned(),
                parts: Vec::new(),
                expansion_anchor: None,
            },
        );
    } else if let Some(first) = segments.first_mut() {
        first.key = "process-start".to_owned();
    }

    // Merge consecutive `codemode` visible segments separated only by a collapsible `Process`
    // segment (thinking and/or ordinary collapsible tools such as `pwsh` / `read`), relocating
    // those process items into the nearest preceding `Process` segment so zero reasoning text or
    // tool records are dropped while multi-script turns stay folded into one paged card.
    let mut merged: Vec<TurnSegment> = Vec::with_capacity(segments.len());
    let mut i = 0;
    while i < segments.len() {
        let is_collapsible_process =
            segments[i].kind == TurnSegmentKind::Process && !segments[i].parts.is_empty();
        let prev_ends_codemode = merged.last().is_some_and(|seg| {
            seg.kind == TurnSegmentKind::Visible
                && matches!(
                    seg.parts.last().map(|tp| &tp.part),
                    Some(ConversationPart::Special {
                        kind: SpecialToolKind::Codemode,
                        ..
                    })
                )
        });
        let next_starts_codemode = segments.get(i + 1).is_some_and(|seg| {
            seg.kind == TurnSegmentKind::Visible
                && matches!(
                    seg.parts.first().map(|tp| &tp.part),
                    Some(ConversationPart::Special {
                        kind: SpecialToolKind::Codemode,
                        ..
                    })
                )
        });
        if is_collapsible_process
            && prev_ends_codemode
            && next_starts_codemode
            && let Some(target_proc) = merged
                .iter_mut()
                .rev()
                .find(|s| s.kind == TurnSegmentKind::Process)
        {
            if target_proc.expansion_anchor.is_none() {
                target_proc.expansion_anchor = segments[i].expansion_anchor;
            }
            let proc_parts = std::mem::take(&mut segments[i].parts);
            target_proc.parts.extend(proc_parts);
            let next_parts = std::mem::take(&mut segments[i + 1].parts);
            if let Some(prev_vis) = merged.last_mut() {
                prev_vis.parts.extend(next_parts);
            }
            i += 2;
            continue;
        }
        merged.push(segments[i].clone());
        i += 1;
    }
    merged
}

pub enum VisibleRenderPart<'a> {
    Part {
        part_idx: usize,
        part: &'a TurnPart,
    },
    CodemodeGroup {
        group_key: String,
        items: Vec<(&'a TurnPart, &'a ToolCallPart)>,
    },
}

/// Groups contiguous `SpecialToolKind::Codemode` items inside a `Visible` segment into one paged card.
pub fn group_visible_parts(parts: &[TurnPart]) -> Vec<VisibleRenderPart<'_>> {
    let mut out: Vec<VisibleRenderPart<'_>> = Vec::new();
    for (part_idx, tp) in parts.iter().enumerate() {
        if let ConversationPart::Special {
            kind: SpecialToolKind::Codemode,
            call,
        } = &tp.part
        {
            if let Some(VisibleRenderPart::CodemodeGroup { items, .. }) = out.last_mut() {
                items.push((tp, call));
            } else {
                out.push(VisibleRenderPart::CodemodeGroup {
                    group_key: format!("cm-grp-{}-{}", tp.timestamp_ms, call.id),
                    items: vec![(tp, call)],
                });
            }
        } else {
            out.push(VisibleRenderPart::Part { part_idx, part: tp });
        }
    }
    out
}

/// Computes the exact Chinese header label for a collapsible `Process` segment (`turn-segments.ts` parity).
pub fn process_segment_label(
    parts: &[TurnPart],
    tool_results: &BTreeMap<String, Value>,
    live: bool,
) -> Option<String> {
    let mut ordinary_total = 0usize;
    let mut ordinary_completed = 0usize;
    for tp in parts {
        if let ConversationPart::Tools(ref calls) = tp.part {
            for call in calls {
                let res = tool_results.get(&call.id);
                if !is_standalone_tool(call, res) {
                    ordinary_total += 1;
                    if res.is_some() {
                        ordinary_completed += 1;
                    }
                }
            }
        }
    }
    if ordinary_total > 0 {
        if ordinary_completed == 0 {
            return Some(if live {
                format!("正在调用 {ordinary_total} 个工具")
            } else {
                "检查未完成".to_owned()
            });
        }
        return Some(if ordinary_completed == ordinary_total {
            format!("已完成 {ordinary_completed} 次工具调用")
        } else {
            format!("已完成 {ordinary_completed} / {ordinary_total} 次工具调用")
        });
    }

    let meaningful: Vec<&TurnPart> = parts
        .iter()
        .filter(|tp| match &tp.part {
            ConversationPart::Thinking(t) => t.redacted || !t.thinking.trim().is_empty(),
            ConversationPart::Tools(c) => !c.is_empty(),
            _ => false,
        })
        .collect();
    if meaningful.is_empty() {
        return None;
    }
    if meaningful
        .iter()
        .all(|tp| matches!(tp.part, ConversationPart::Thinking(_)))
    {
        Some("思考过程".to_owned())
    } else {
        Some("处理过程".to_owned())
    }
}

/// Returns true when a `Process` segment (`seg_idx > 0`) is actively running and should carry
/// the `RunningLight` sweep highlight (e.g. `正在调用 1 个工具`, `已完成 1 / 2 次工具调用`, or active tail processing).
pub fn segment_is_running(
    parts: &[TurnPart],
    tool_results: &BTreeMap<String, Value>,
    live: bool,
    is_last_segment: bool,
    has_final_text: bool,
) -> bool {
    if !live {
        return false;
    }
    let mut has_pending_tool = false;
    let mut has_any_tool = false;
    for tp in parts {
        if let ConversationPart::Tools(ref calls) = tp.part {
            for call in calls {
                let res = tool_results.get(&call.id);
                if !is_standalone_tool(call, res) {
                    has_any_tool = true;
                    if res.is_none() {
                        has_pending_tool = true;
                    }
                }
            }
        }
    }
    if has_pending_tool {
        return true;
    }
    !has_any_tool && is_last_segment && !has_final_text && !parts.is_empty()
}

pub fn format_duration_zh(ms: u64) -> String {
    let tenths = ms / 100 + u64::from(ms % 100 >= 50);
    format!("{}.{:01}s", tenths / 10, tenths % 10)
}

/// Formats live elapsed turn duration on a whole-second cadence (`1s`, `2s`, ...) so each
/// elapsed second (`0..999ms -> 1s`, `1000..1999ms -> 2s`, ...) ticks immediately without
/// stalling on `1s` for two seconds.
pub fn format_live_duration_zh(ms: u64) -> String {
    let secs = (ms / 1000).saturating_add(1);
    format!("{secs}s")
}

/// Segments `text` into extended Unicode grapheme clusters (`RunningLight` `lightGlyphs` parity).
pub fn light_glyphs(text: &str) -> Vec<&str> {
    text.graphemes(true).collect()
}

/// Returns UTF-8 byte ranges for every extended Unicode grapheme cluster in `text` so callers
/// can apply per-grapheme `RunningLight` color highlights inside a single DirectWrite text run.
pub fn light_glyph_ranges(text: &str) -> Vec<Range<usize>> {
    text.grapheme_indices(true)
        .map(|(start, g)| start..(start + g.len()))
        .collect()
}

/// Computes the 5-glyph sweep highlight strength `[0.0, 0.48]` for grapheme `index` out of `count`
/// at normalized linear cycle `phase` (`0.0..1.0`, `2000ms` period).
/// Matches `glyphLightFrames` in `design/storybook.html` & `running-light-timing.ts`.
pub fn glyph_light_strength(index: usize, count: usize, phase: f32) -> f32 {
    if count == 0 {
        return 0.0;
    }
    let cycle = (count + 5) as f32;
    let weights: [f32; 7] = [0.0, 0.08, 0.24, 0.48, 0.24, 0.08, 0.0];
    let p = phase.rem_euclid(1.0);
    let pos = p * cycle - (index as f32);
    if pos <= 0.0 || pos >= 6.0 {
        return 0.0;
    }
    let step = (pos.floor() as usize).min(5);
    let frac = pos - (step as f32);
    weights[step] + (weights[step + 1] - weights[step]) * frac
}

/// Blends `base` toward `hi` using the 5-glyph `RunningLight` strength curve.
pub fn glyph_blend_color(base: Hsla, hi: Hsla, index: usize, count: usize, phase: f32) -> Hsla {
    let strength = glyph_light_strength(index, count, phase);
    // Strength peaks at 0.48 -> normalize to [0, 1] blend toward primary highlight
    let t = (strength / 0.48).clamp(0.0, 1.0);
    Hsla {
        h: base.h + (hi.h - base.h) * t,
        s: base.s + (hi.s - base.s) * t,
        l: base.l + (hi.l - base.l) * t,
        a: base.a + (hi.a - base.a) * t,
    }
}

/// Renders a `RunningLight` per-grapheme sweep label (`2000ms` linear cycle, 5-glyph window).
/// Immediately stops requesting animation frames (`0 FPS`) when `!active`, window unfocused, minimized, or `reduce_motion`.
pub fn render_running_light_label(
    text: &str,
    sweep_allowed: bool,
    started_at: Instant,
    palette: &DesktopPalette,
    window: &mut Window,
    cx: &gpui_kit::App,
) -> impl IntoElement {
    render_running_light_label_with_scale(
        text,
        sweep_allowed,
        started_at,
        palette.text_secondary,
        palette.text_primary,
        scale::BODY,
        window,
        cx,
    )
}

/// Renders a `RunningLight` per-grapheme sweep label with explicit typography scale and base/highlight colors.
#[allow(clippy::too_many_arguments)]
pub fn render_running_light_label_with_scale(
    text: &str,
    sweep_allowed: bool,
    started_at: Instant,
    base: Hsla,
    hi: Hsla,
    typography: TypographyScale,
    window: &mut Window,
    cx: &gpui_kit::App,
) -> impl IntoElement {
    let vp = window.viewport_size();
    let minimized = f32::from(vp.width) <= 1.0 || f32::from(vp.height) <= 1.0;
    let should_sweep =
        sweep_allowed && window.is_window_active() && window.is_visible() && !minimized;

    let tabular = crate::theme::motion::tabular_nums_features();
    if !should_sweep {
        return apply_scale(div(), typography)
            .font_features(tabular)
            .pb(crate::theme::space::MICRO)
            .relative()
            .min_w_0()
            .truncate()
            .text_color(base)
            .child(SharedString::from(text.to_owned()));
    }

    let cycle_ms = crate::theme::motion::RUNNING_LIGHT_CYCLE.as_millis();
    let elapsed_ms = cx
        .background_executor()
        .now()
        .saturating_duration_since(started_at)
        .as_millis();
    let phase = (elapsed_ms % cycle_ms) as f32 / cycle_ms as f32;
    let ranges = light_glyph_ranges(text);
    let count = ranges.len();
    let highlights: Vec<(Range<usize>, HighlightStyle)> = ranges
        .into_iter()
        .enumerate()
        .map(|(idx, range)| {
            let color = glyph_blend_color(base, hi, idx, count, phase);
            (
                range,
                HighlightStyle {
                    color: Some(color),
                    ..Default::default()
                },
            )
        })
        .collect();

    apply_scale(div(), typography)
        .font_features(tabular)
        .pb(crate::theme::space::MICRO)
        .relative()
        .min_w_0()
        .truncate()
        .text_color(base)
        .child(
            gpui_kit::canvas(
                |bounds, window, _| {
                    if bounds.intersects(&window.content_mask().bounds) {
                        #[cfg(feature = "test-support")]
                        crate::ux_probe::record_running_light_frame();
                        window.request_animation_frame();
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .size_full(),
        )
        .child(StyledText::new(SharedString::from(text.to_owned())).with_highlights(highlights))
}

const STREAMING_TITLE_FADE_MS: f32 = 260.0;

/// Segments `text` into UTF-8 byte ranges for word-by-word title streaming reveal
/// using [`crate::workbench::markdown_view::word_boundary_at_or_before`].
/// Whitespace runs are attached to the adjacent word so every step reveals visible ink.
pub fn streaming_title_word_ranges(text: &str) -> Vec<Range<usize>> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut raw: Vec<Range<usize>> = Vec::new();
    let mut offset = 0usize;
    while offset < text.len() {
        let rest = &text[offset..];
        let rest_chars = rest.chars().count();
        let mut next_end = 0usize;
        for target in 1..=rest_chars {
            let end = crate::workbench::markdown_view::word_boundary_at_or_before(rest, target);
            if end > 0 {
                next_end = end;
                break;
            }
        }
        if next_end == 0 {
            next_end = rest.len();
        }
        raw.push(offset..(offset + next_end));
        offset += next_end;
    }

    let mut merged: Vec<Range<usize>> = Vec::with_capacity(raw.len());
    let mut pending_ws_start: Option<usize> = None;
    for range in raw {
        let slice = &text[range.clone()];
        if slice.chars().all(char::is_whitespace) {
            if let Some(prev) = merged.last_mut() {
                prev.end = range.end;
            } else {
                pending_ws_start.get_or_insert(range.start);
            }
        } else if let Some(ws_start) = pending_ws_start.take() {
            merged.push(ws_start..range.end);
        } else {
            merged.push(range);
        }
    }
    if let Some(ws_start) = pending_ws_start {
        merged.push(ws_start..text.len());
    }
    merged
}

pub fn streaming_title_step_ms(word_count: usize) -> f32 {
    (420.0 / word_count.max(1) as f32).clamp(26.0, 48.0)
}

/// Returns total streaming reveal duration in milliseconds (`0.0` when `word_count == 0`).
pub fn streaming_title_duration_ms(word_count: usize) -> f32 {
    if word_count == 0 {
        return 0.0;
    }
    let step_ms = streaming_title_step_ms(word_count);
    word_count.saturating_sub(1) as f32 * step_ms + STREAMING_TITLE_FADE_MS
}

/// Renders a newly generated session title with a word-by-word cubic `ease_out` streaming fade-in.
/// Stops requesting animation frames (`0 FPS`) once `elapsed_ms >= finish_ms`, on `reduce_motion`,
/// or when the window is inactive/hidden/minimized.
#[allow(clippy::too_many_arguments)]
pub fn render_streaming_title_label(
    text: &str,
    animate_allowed: bool,
    started_at: Instant,
    base_color: Hsla,
    typography: TypographyScale,
    window: &mut Window,
    cx: &gpui_kit::App,
) -> impl IntoElement {
    let vp = window.viewport_size();
    let minimized = f32::from(vp.width) <= 1.0 || f32::from(vp.height) <= 1.0;
    let should_animate =
        animate_allowed && window.is_window_active() && window.is_visible() && !minimized;

    let ranges = streaming_title_word_ranges(text);
    let word_count = ranges.len();
    let finish_ms = streaming_title_duration_ms(word_count);
    let elapsed_ms = cx
        .background_executor()
        .now()
        .saturating_duration_since(started_at)
        .as_secs_f32()
        * 1000.0;

    let tabular = crate::theme::motion::tabular_nums_features();
    if !should_animate || word_count == 0 || elapsed_ms >= finish_ms {
        return apply_scale(div(), typography)
            .font_features(tabular)
            .pb(crate::theme::space::MICRO)
            .relative()
            .min_w_0()
            .truncate()
            .text_color(base_color)
            .child(SharedString::from(text.to_owned()));
    }

    let step_ms = streaming_title_step_ms(word_count);
    let born = ((elapsed_ms / step_ms).floor() as usize + 1).min(word_count);
    let visible_end = ranges[born - 1].end;
    let highlights: Vec<(Range<usize>, HighlightStyle)> = ranges[..born]
        .iter()
        .enumerate()
        .map(|(idx, range)| {
            let born_at_ms = idx as f32 * step_ms;
            let t = ((elapsed_ms - born_at_ms) / STREAMING_TITLE_FADE_MS).clamp(0.0, 1.0);
            let inv = 1.0 - t;
            let alpha = (1.0 - inv * inv * inv).clamp(0.0, 1.0);
            (
                range.clone(),
                HighlightStyle {
                    color: Some(base_color.opacity(alpha)),
                    ..Default::default()
                },
            )
        })
        .collect();

    apply_scale(div(), typography)
        .font_features(tabular)
        .pb(crate::theme::space::MICRO)
        .relative()
        .min_w_0()
        .truncate()
        .text_color(base_color)
        .child(
            gpui_kit::canvas(
                |bounds, window, _| {
                    if bounds.intersects(&window.content_mask().bounds) {
                        window.request_animation_frame();
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .size_full(),
        )
        .child(
            StyledText::new(SharedString::from(text[..visible_end].to_owned()))
                .with_highlights(highlights),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn codemode_is_special_and_merges_across_thinking_only_segments() {
        let entry = TurnEntry::from_json(
            &json!({
                "id": "e1",
                "role": "assistant",
                "timestamp": 100,
                "content": [
                    { "type": "thinking", "thinking": "step 1" },
                    { "type": "toolCall", "id": "cm-1", "name": "codemode", "arguments": { "code": "return 1;" } },
                    { "type": "thinking", "thinking": "step 2" },
                    { "type": "toolCall", "id": "cm-2", "name": "codemode", "arguments": { "code": "return 2;" } },
                    { "type": "text", "text": "中间说明" },
                    { "type": "toolCall", "id": "cm-3", "name": "codemode", "arguments": { "code": "return 3;" } },
                    { "type": "text", "text": "最终结论" }
                ]
            }),
            0,
        );
        let split = split_turn(&[entry]);
        assert_eq!(split.final_text, "最终结论");
        let segments = build_turn_segments(split.process);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].kind, TurnSegmentKind::Process);
        assert_eq!(segments[0].parts.len(), 2);
        assert_eq!(segments[1].kind, TurnSegmentKind::Visible);

        let grouped = group_visible_parts(&segments[1].parts);
        assert_eq!(grouped.len(), 3);
        match &grouped[0] {
            VisibleRenderPart::CodemodeGroup { items, .. } => {
                let ids: Vec<&str> = items.iter().map(|(_, c)| c.id.as_str()).collect();
                assert_eq!(ids, vec!["cm-1", "cm-2"]);
            }
            _ => panic!("expected merged CodemodeGroup"),
        }
        assert!(matches!(grouped[1], VisibleRenderPart::Part { .. }));
        assert!(matches!(
            grouped[2],
            VisibleRenderPart::CodemodeGroup { .. }
        ));
    }

    #[test]
    fn codemode_merges_across_interleaved_ordinary_tools_and_keeps_process_expandable() {
        let raw_entries = vec![
            json!({
                "id": "u1",
                "message": { "role": "user", "content": "检查 C 盘", "timestamp": 100 }
            }),
            json!({
                "id": "a1",
                "message": {
                    "role": "assistant",
                    "timestamp": 101,
                    "content": [
                        { "type": "toolCall", "id": "cm-1", "name": "codemode", "arguments": { "code": "return 1;" } },
                        { "type": "toolCall", "id": "pwsh-1", "name": "pwsh", "arguments": { "code": "Get-Process" } }
                    ]
                }
            }),
            json!({
                "id": "a2",
                "message": {
                    "role": "assistant",
                    "timestamp": 102,
                    "content": [
                        { "type": "thinking", "thinking": "继续排查" },
                        { "type": "toolCall", "id": "cm-2", "name": "codemode", "arguments": { "code": "return 2;" } },
                        { "type": "toolCall", "id": "pwsh-2", "name": "pwsh", "arguments": { "code": "Get-Service" } }
                    ]
                }
            }),
            json!({
                "id": "a3",
                "message": {
                    "role": "assistant",
                    "timestamp": 103,
                    "content": [
                        { "type": "thinking", "thinking": "最后复核" },
                        { "type": "toolCall", "id": "cm-3", "name": "codemode", "arguments": { "code": "return 3;" } }
                    ]
                }
            }),
            json!({
                "id": "a4",
                "message": {
                    "role": "assistant",
                    "timestamp": 104,
                    "content": [{ "type": "text", "text": "完成" }]
                }
            }),
        ];
        let (turns, results) = group_turns_and_results(&raw_entries);
        let split = split_turn(&turns[0].assistants);
        let segments = build_turn_segments_with_results(split.process, results.by_call_id());
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].kind, TurnSegmentKind::Process);
        assert!(
            segments[0].expansion_anchor().is_some(),
            "relocated process items must make an initially empty process-start expandable"
        );
        let relocated_tools: Vec<&str> = segments[0]
            .parts
            .iter()
            .filter_map(|tp| match &tp.part {
                ConversationPart::Tools(calls) => Some(calls.iter().map(|c| c.id.as_str())),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(relocated_tools, vec!["pwsh-1", "pwsh-2"]);

        let grouped = group_visible_parts(&segments[1].parts);
        assert_eq!(grouped.len(), 1);
        match &grouped[0] {
            VisibleRenderPart::CodemodeGroup { items, .. } => {
                let ids: Vec<&str> = items.iter().map(|(_, c)| c.id.as_str()).collect();
                assert_eq!(ids, vec!["cm-1", "cm-2", "cm-3"]);
            }
            _ => panic!("expected all interleaved codemode calls merged into one group"),
        }
    }

    #[test]
    fn live_duration_advances_every_second_and_glyph_ranges_slice_utf8_cleanly() {
        assert_eq!(format_live_duration_zh(0), "1s");
        assert_eq!(format_live_duration_zh(999), "1s");
        assert_eq!(format_live_duration_zh(1_000), "2s");
        assert_eq!(format_live_duration_zh(1_999), "2s");
        assert_eq!(format_live_duration_zh(2_000), "3s");
        assert_eq!(format_live_duration_zh(10_500), "11s");

        let label = "工作中 10s";
        let ranges = light_glyph_ranges(label);
        let reconstructed: Vec<&str> = ranges.iter().map(|r| &label[r.clone()]).collect();
        assert_eq!(reconstructed, vec!["工", "作", "中", " ", "1", "0", "s"]);
    }

    #[test]
    fn adjacent_normal_tool_and_runbook_management_call_keep_entry_keys() {
        let raw_entries = vec![
            json!({
                "id": "u1",
                "message": { "role": "user", "content": "整理清单", "timestamp": 100 }
            }),
            json!({
                "id": "a1",
                "message": {
                    "role": "assistant",
                    "timestamp": 101,
                    "content": [
                        { "type": "toolCall", "id": "call-ls", "name": "ls", "arguments": { "path": "." } }
                    ]
                }
            }),
            json!({
                "id": "r1",
                "message": {
                    "role": "toolResult",
                    "toolCallId": "call-ls",
                    "toolName": "ls",
                    "content": [{ "type": "text", "text": "ok" }],
                    "isError": false
                }
            }),
            json!({
                "id": "a2",
                "message": {
                    "role": "assistant",
                    "timestamp": 102,
                    "content": [
                        { "type": "toolCall", "id": "call-rb-list", "name": "runbook", "arguments": { "action": "list" } }
                    ]
                }
            }),
            json!({
                "id": "r2",
                "message": {
                    "role": "toolResult",
                    "toolCallId": "call-rb-list",
                    "toolName": "runbook",
                    "content": [{ "type": "text", "text": "{\"runbook\":{\"action\":\"listed\"}}" }],
                    "details": { "runbook": { "action": "listed", "count": 0, "items": [] } },
                    "isError": false
                }
            }),
            json!({
                "id": "a3",
                "message": {
                    "role": "assistant",
                    "timestamp": 103,
                    "content": [{ "type": "text", "text": "完成" }]
                }
            }),
        ];
        let (turns, results) = group_turns_and_results(&raw_entries);
        assert_eq!(turns.len(), 1);
        let split = split_turn(&turns[0].assistants);
        let segments = build_turn_segments_with_results(split.process, results.by_call_id());
        let process_seg = segments
            .iter()
            .find(|s| s.kind == TurnSegmentKind::Process)
            .expect("process segment");
        let mut matched_runbook = false;
        for part in &process_seg.parts {
            if let ConversationPart::Tools(calls) = &part.part {
                for call in calls {
                    if call.id == "call-rb-list" {
                        assert_eq!(part.entry_key, "a2");
                        assert!(results.for_normal(&part.entry_key, call).is_some());
                        matched_runbook = true;
                    }
                }
            }
        }
        assert!(matched_runbook);
    }

    #[test]
    fn aborted_assistant_turn_is_never_classified_as_error() {
        let raw_entries = vec![
            json!({
                "id": "u1",
                "message": { "role": "user", "content": "测试中断", "timestamp": 100 }
            }),
            json!({
                "id": "a1",
                "message": {
                    "role": "assistant",
                    "timestamp": 101,
                    "stopReason": "aborted",
                    "errorMessage": "Request was aborted",
                    "content": [{ "type": "text", "text": "半截输出" }]
                }
            }),
        ];
        let (turns, _) = group_turns_and_results(&raw_entries);
        assert_eq!(turns.len(), 1);
        let split = split_turn(&turns[0].assistants);
        assert!(split.was_aborted);
        assert!(!split.was_steered);
        assert!(split.assistant_error.is_none());
    }

    #[test]
    fn steered_assistant_turn_preserves_text_and_is_not_aborted_or_error() {
        let raw_entries = vec![
            json!({
                "id": "u1",
                "message": { "role": "user", "content": "检查 C 盘", "timestamp": 100 }
            }),
            json!({
                "id": "a1",
                "message": {
                    "role": "assistant",
                    "timestamp": 101,
                    "stopReason": "stop",
                    "steered": true,
                    "content": [{ "type": "text", "text": "已开始扫描" }]
                }
            }),
        ];
        let (turns, _) = group_turns_and_results(&raw_entries);
        assert_eq!(turns.len(), 1);
        let split = split_turn(&turns[0].assistants);
        assert!(split.was_steered);
        assert!(!split.was_aborted);
        assert!(split.assistant_error.is_none());
        assert_eq!(split.final_text, "已开始扫描");
    }

    #[test]
    fn streaming_title_word_ranges_split_utf8_cjk_english_and_emoji_cleanly() {
        assert!(streaming_title_word_ranges("").is_empty());

        let cjk = "你好，世界";
        let cjk_words: Vec<&str> = streaming_title_word_ranges(cjk)
            .into_iter()
            .map(|r| &cjk[r])
            .collect();
        assert_eq!(cjk_words, vec!["你", "好，", "世", "界"]);

        let mixed = "AI 重命名 Rust async 排障：v1.2";
        let mixed_words: Vec<&str> = streaming_title_word_ranges(mixed)
            .into_iter()
            .map(|r| &mixed[r])
            .collect();
        assert_eq!(
            mixed_words,
            vec![
                "AI ", "重", "命", "名 ", "Rust ", "async ", "排", "障：", "v1.2"
            ]
        );

        let emoji_leading = "  🚀 启动服务";
        let emoji_words: Vec<&str> = streaming_title_word_ranges(emoji_leading)
            .into_iter()
            .map(|r| &emoji_leading[r])
            .collect();
        assert_eq!(emoji_words, vec!["  🚀 ", "启", "动", "服", "务"]);

        let ws_only = "   ";
        let ws_words: Vec<&str> = streaming_title_word_ranges(ws_only)
            .into_iter()
            .map(|r| &ws_only[r])
            .collect();
        assert_eq!(ws_words, vec!["   "]);
    }

    #[test]
    fn streaming_title_duration_ms_clamps_step_and_matches_web_cadence() {
        assert_eq!(streaming_title_duration_ms(0), 0.0);
        // 1 word: 0 * 48 + 260 = 260ms
        assert_eq!(streaming_title_duration_ms(1), 260.0);
        // 2 words: step = (420 / 2).clamp(26, 48) = 48 -> 1 * 48 + 260 = 308ms
        assert_eq!(streaming_title_duration_ms(2), 308.0);
        // 10 words: step = 420 / 10 = 42 -> 9 * 42 + 260 = 638ms
        assert_eq!(streaming_title_duration_ms(10), 638.0);
        // 20 words: step = (420 / 20).clamp(26, 48) = 26 -> 19 * 26 + 260 = 754ms
        assert_eq!(streaming_title_duration_ms(20), 754.0);
    }
}
