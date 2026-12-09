use std::sync::Arc;

use pi_agent::{AgentMessage, ConvertToLlmFn, CustomAgentMessage};
use pi_ai::{
    JsonObject, JsonValue, Message, TextContent, UserContent, UserContentBlock, UserMessage,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const COMPACTION_SUMMARY_PREFIX: &str = "The conversation history before this point was compacted into the following summary:\n\n<summary>\n";
pub const COMPACTION_SUMMARY_SUFFIX: &str = "\n</summary>";

pub const BRANCH_SUMMARY_PREFIX: &str =
    "The following is a summary of a branch that this conversation came back from:\n\n<summary>\n";
pub const BRANCH_SUMMARY_SUFFIX: &str = "</summary>";

/// `!` / `!!` 命令执行的会话消息（对照 `BashExecutionMessage`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BashExecutionMessage {
    pub command: String,
    pub output: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub cancelled: bool,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_output_path: Option<String>,
    pub timestamp: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude_from_context: Option<bool>,
}

impl BashExecutionMessage {
    pub fn to_agent_message(&self) -> AgentMessage {
        let mut data = JsonObject::new();
        data.insert("command".to_owned(), Value::String(self.command.clone()));
        data.insert("output".to_owned(), Value::String(self.output.clone()));
        if let Some(code) = self.exit_code {
            data.insert("exitCode".to_owned(), json!(code));
        }
        data.insert("cancelled".to_owned(), Value::Bool(self.cancelled));
        data.insert("truncated".to_owned(), Value::Bool(self.truncated));
        if let Some(path) = &self.full_output_path {
            data.insert("fullOutputPath".to_owned(), Value::String(path.clone()));
        }
        if let Some(excl) = self.exclude_from_context {
            data.insert("excludeFromContext".to_owned(), Value::Bool(excl));
        }
        AgentMessage::Custom(CustomAgentMessage::new(
            "bashExecution",
            data,
            self.timestamp,
        ))
    }

    pub fn from_agent_message(msg: &AgentMessage) -> Option<Self> {
        let AgentMessage::Custom(c) = msg else {
            return None;
        };
        if c.role != "bashExecution" {
            return None;
        }
        Some(Self {
            command: c
                .data
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            output: c
                .data
                .get("output")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            exit_code: c
                .data
                .get("exitCode")
                .and_then(Value::as_i64)
                .map(|n| n as i32),
            cancelled: c
                .data
                .get("cancelled")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            truncated: c
                .data
                .get("truncated")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            full_output_path: c
                .data
                .get("fullOutputPath")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            timestamp: c.timestamp,
            exclude_from_context: c.data.get("excludeFromContext").and_then(Value::as_bool),
        })
    }
}

/// 扩展自定义消息内容（支持纯字符串或文本/图片内容块数组）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CustomMessageContent {
    Text(String),
    Blocks(Vec<UserContentBlock>),
}

impl Default for CustomMessageContent {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

impl From<&str> for CustomMessageContent {
    fn from(s: &str) -> Self {
        Self::Text(s.to_owned())
    }
}

impl From<String> for CustomMessageContent {
    fn from(s: String) -> Self {
        Self::Text(s)
    }
}

impl From<Vec<UserContentBlock>> for CustomMessageContent {
    fn from(blocks: Vec<UserContentBlock>) -> Self {
        Self::Blocks(blocks)
    }
}

impl CustomMessageContent {
    pub fn to_blocks(&self) -> Vec<UserContentBlock> {
        match self {
            CustomMessageContent::Text(s) => vec![UserContentBlock::Text(TextContent::new(s))],
            CustomMessageContent::Blocks(blocks) => blocks.clone(),
        }
    }

    pub fn text_summary(&self) -> String {
        match self {
            CustomMessageContent::Text(s) => s.clone(),
            CustomMessageContent::Blocks(blocks) => blocks
                .iter()
                .filter_map(|b| match b {
                    UserContentBlock::Text(t) => Some(t.text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }
}

/// 扩展注入的自定义对话消息（对照 `CustomMessage`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomMessage {
    pub custom_type: String,
    pub content: CustomMessageContent,
    pub display: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<JsonValue>,
    pub timestamp: u64,
}

impl CustomMessage {
    pub fn to_agent_message(&self) -> AgentMessage {
        let mut data = JsonObject::new();
        data.insert(
            "customType".to_owned(),
            Value::String(self.custom_type.clone()),
        );
        data.insert(
            "content".to_owned(),
            serde_json::to_value(&self.content).unwrap_or(Value::String(String::new())),
        );
        data.insert("display".to_owned(), Value::Bool(self.display));
        if let Some(details) = &self.details {
            data.insert("details".to_owned(), details.clone());
        }
        AgentMessage::Custom(CustomAgentMessage::new("custom", data, self.timestamp))
    }

    pub fn from_agent_message(msg: &AgentMessage) -> Option<Self> {
        let AgentMessage::Custom(c) = msg else {
            return None;
        };
        if c.role != "custom" {
            return None;
        }
        let content = match c.data.get("content") {
            Some(Value::String(s)) => CustomMessageContent::Text(s.clone()),
            Some(Value::Array(arr)) => serde_json::from_value(Value::Array(arr.clone()))
                .map(CustomMessageContent::Blocks)
                .unwrap_or_else(|_| CustomMessageContent::Text(String::new())),
            _ => CustomMessageContent::Text(String::new()),
        };
        Some(Self {
            custom_type: c
                .data
                .get("customType")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            content,
            display: c
                .data
                .get("display")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            details: c.data.get("details").cloned(),
            timestamp: c.timestamp,
        })
    }
}

/// 分支跳转时生成的分支总结消息（对照 `BranchSummaryMessage`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchSummaryMessage {
    pub summary: String,
    pub from_id: Option<String>,
    pub timestamp: u64,
}

impl BranchSummaryMessage {
    pub fn to_agent_message(&self) -> AgentMessage {
        let mut data = JsonObject::new();
        data.insert("summary".to_owned(), Value::String(self.summary.clone()));
        data.insert(
            "fromId".to_owned(),
            match &self.from_id {
                Some(id) => Value::String(id.clone()),
                None => Value::Null,
            },
        );
        AgentMessage::Custom(CustomAgentMessage::new(
            "branchSummary",
            data,
            self.timestamp,
        ))
    }

    pub fn from_agent_message(msg: &AgentMessage) -> Option<Self> {
        let AgentMessage::Custom(c) = msg else {
            return None;
        };
        if c.role != "branchSummary" {
            return None;
        }
        Some(Self {
            summary: c
                .data
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            from_id: c
                .data
                .get("fromId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            timestamp: c.timestamp,
        })
    }
}

/// 上下文压缩生成的总结消息（对照 `CompactionSummaryMessage`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionSummaryMessage {
    pub summary: String,
    pub tokens_before: u64,
    pub timestamp: u64,
}

impl CompactionSummaryMessage {
    pub fn to_agent_message(&self) -> AgentMessage {
        let mut data = JsonObject::new();
        data.insert("summary".to_owned(), Value::String(self.summary.clone()));
        data.insert("tokensBefore".to_owned(), json!(self.tokens_before));
        AgentMessage::Custom(CustomAgentMessage::new(
            "compactionSummary",
            data,
            self.timestamp,
        ))
    }

    pub fn from_agent_message(msg: &AgentMessage) -> Option<Self> {
        let AgentMessage::Custom(c) = msg else {
            return None;
        };
        if c.role != "compactionSummary" {
            return None;
        }
        Some(Self {
            summary: c
                .data
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            tokens_before: c
                .data
                .get("tokensBefore")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            timestamp: c.timestamp,
        })
    }
}

/// 将 `BashExecutionMessage` 格式化为发往 LLM 的用户消息文本（对照 `bashExecutionToText`）。
pub fn bash_execution_to_text(msg: &BashExecutionMessage) -> String {
    let mut text = format!("Ran `{}`\n", msg.command);
    if !msg.output.is_empty() {
        text.push_str(&format!("```\n{}\n```", msg.output));
    } else {
        text.push_str("(no output)");
    }
    if msg.cancelled {
        text.push_str("\n\n(command cancelled)");
    } else if let Some(code) = msg.exit_code
        && code != 0
    {
        text.push_str(&format!("\n\nCommand exited with code {code}"));
    }
    if msg.truncated
        && let Some(path) = &msg.full_output_path
        && !path.is_empty()
    {
        text.push_str(&format!("\n\n[Output truncated. Full output: {path}]"));
    }
    text
}

const RUNBOOK_EXEC_CUSTOM_TYPE: &str = "cst-runbook-exec";
const MAX_FULL_RUNBOOK_EXEC_CONTEXT: usize = 4;

fn format_single_runbook_summary_obj(obj: &serde_json::Map<String, Value>) -> String {
    let runbook_id = obj
        .get("runbookId")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let version = obj.get("version").and_then(Value::as_u64).unwrap_or(0);
    let step_index = obj.get("stepIndex").and_then(Value::as_u64).unwrap_or(0);
    let status = obj
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let exit_code = obj
        .get("exitCode")
        .and_then(Value::as_i64)
        .map(|c| format!("exit={c}"))
        .unwrap_or_else(|| "无退出码".to_owned());
    let duration_ms = obj.get("durationMs").and_then(Value::as_u64).unwrap_or(0);
    let command = obj.get("command").and_then(Value::as_str).unwrap_or("");
    // Only surface trusted guard/system reasons in un-fenced one-line summaries;
    // for `"failed"`, `errorSummary` may contain untrusted command stdout/stderr.
    let extra_src = if status == "failed" {
        obj.get("statusNote")
    } else {
        obj.get("errorSummary").or_else(|| obj.get("statusNote"))
    };
    let mut extras = Vec::new();
    if obj.get("truncated").and_then(Value::as_bool) == Some(true) {
        extras.push("输出已截断".to_owned());
        if let Some(bytes) = obj.get("rawOverflowBytes").and_then(Value::as_u64) {
            extras.push(format!("抓取阶段丢弃 {bytes} 原始字节"));
        }
        if let Some(bytes) = obj.get("truncatedBytes").and_then(Value::as_u64) {
            extras.push(format!("尾部裁剪省略 {bytes} 字节"));
        }
        if let Some(lines) = obj.get("truncatedLines").and_then(Value::as_u64) {
            extras.push(format!("尾部裁剪省略 {lines} 行"));
        }
    }
    if let Some(text) = extra_src.and_then(Value::as_str).filter(|s| !s.is_empty()) {
        extras.push(text.to_owned());
    }
    let extra = if extras.is_empty() {
        String::new()
    } else {
        format!("；{}", extras.join("；"))
    };
    format!(
        "[历史 Runbook 执行摘要] {runbook_id} v{version} 第 {} 步 | {status} | {exit_code} | {duration_ms}ms | 命令：{command}{extra}",
        step_index.saturating_add(1)
    )
}

#[test]
fn runbook_summary_keeps_capture_and_tail_truncation_separate() {
    let record = json!({
        "runId": "run-1",
        "truncated": true,
        "rawOverflowBytes": 4096,
        "truncatedBytes": 256,
        "truncatedLines": 3,
    });
    let summary = format_single_runbook_summary_obj(record.as_object().unwrap());
    assert!(summary.contains("抓取阶段丢弃 4096 原始字节"));
    assert!(summary.contains("尾部裁剪省略 256 字节"));
    assert!(summary.contains("尾部裁剪省略 3 行"));
}

fn runbook_context_blocks(
    custom_msg: &CustomMessage,
    compact_count: usize,
) -> Vec<UserContentBlock> {
    if compact_count == 0 {
        return custom_msg.content.to_blocks();
    }
    if let Some(records) = custom_msg
        .details
        .as_ref()
        .and_then(|details| details["records"].as_array())
        && let CustomMessageContent::Blocks(blocks) = &custom_msg.content
        && blocks.len() == records.len() + 1
        && compact_count < records.len()
    {
        let mut out = vec![blocks[0].clone()];
        out.extend(
            records[..compact_count]
                .iter()
                .filter_map(Value::as_object)
                .map(|record| {
                    UserContentBlock::Text(TextContent::new(format_single_runbook_summary_obj(
                        record,
                    )))
                }),
        );
        out.extend_from_slice(&blocks[compact_count + 1..]);
        return out;
    }
    vec![UserContentBlock::Text(TextContent::new(
        format_compact_runbook_exec_summary(custom_msg),
    ))]
}

fn format_compact_runbook_exec_summary(custom_msg: &CustomMessage) -> String {
    if let Some(details) = custom_msg.details.as_ref()
        && let Some(obj) = details.as_object()
    {
        if let Some(records) = obj.get("records").and_then(Value::as_array) {
            let lines: Vec<String> = records
                .iter()
                .filter_map(Value::as_object)
                .map(format_single_runbook_summary_obj)
                .collect();
            if !lines.is_empty() {
                return lines.join("\n");
            }
        }
        return format_single_runbook_summary_obj(obj);
    }
    let fallback: String = custom_msg
        .content
        .to_blocks()
        .into_iter()
        .filter_map(|b| match b {
            UserContentBlock::Text(t) => Some(t.text),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let first_line = fallback.lines().next().unwrap_or("[历史 Runbook 执行摘要]");
    first_line.to_owned()
}

fn user_content_into_blocks(content: UserContent) -> Vec<UserContentBlock> {
    match content {
        UserContent::Text(t) => vec![UserContentBlock::Text(TextContent::new(t))],
        UserContent::Blocks(b) => b,
    }
}

fn merge_into_user_message(
    prev: &mut UserMessage,
    next_blocks: Vec<UserContentBlock>,
    next_ts: u64,
) {
    let mut combined = user_content_into_blocks(std::mem::replace(
        &mut prev.content,
        UserContent::Blocks(Vec::new()),
    ));
    combined.extend(next_blocks);
    prev.content = UserContent::Blocks(combined);
    prev.timestamp = next_ts;
}

fn push_context_user(
    out: &mut Vec<Message>,
    segment_contains_runbook: &mut bool,
    user: UserMessage,
    is_runbook: bool,
) {
    if (*segment_contains_runbook || is_runbook)
        && let Some(Message::User(prev)) = out.last_mut()
    {
        merge_into_user_message(prev, user_content_into_blocks(user.content), user.timestamp);
    } else {
        out.push(Message::User(user));
    }
    *segment_contains_runbook |= is_runbook;
}

/// 将包含四类会话专属消息的 `AgentMessage` 序列转换为标准 LLM `Message` 序列（对照 `convertToLlm`）。
pub fn convert_to_llm(messages: &[AgentMessage]) -> Vec<Message> {
    // The budget counts receipts, including each receipt inside a reconciled batch.
    let mut capacity = MAX_FULL_RUNBOOK_EXEC_CONTEXT;
    let mut compact_counts = std::collections::HashMap::new();
    for (idx, message) in messages.iter().enumerate().rev() {
        let AgentMessage::Custom(c) = message else {
            continue;
        };
        if c.role != "custom"
            || c.data.get("customType").and_then(Value::as_str) != Some(RUNBOOK_EXEC_CUSTOM_TYPE)
        {
            continue;
        }
        let count = c
            .data
            .get("details")
            .and_then(|details| details["records"].as_array())
            .map_or(1, |records| records.len().max(1));
        let compact_count = count.saturating_sub(capacity);
        if compact_count > 0 {
            compact_counts.insert(idx, compact_count);
        }
        capacity = capacity.saturating_sub(count);
    }

    let mut out = Vec::with_capacity(messages.len());
    let mut last_was_runbook_exec = false;
    for (idx, m) in messages.iter().enumerate() {
        match m {
            AgentMessage::System(s) => {
                out.push(Message::System(s.clone()));
                last_was_runbook_exec = false;
            }
            AgentMessage::User(u) => {
                push_context_user(&mut out, &mut last_was_runbook_exec, u.clone(), false);
            }
            AgentMessage::Assistant(a) => {
                out.push(Message::Assistant(a.clone()));
                last_was_runbook_exec = false;
            }
            AgentMessage::ToolResult(tr) => {
                out.push(Message::ToolResult(tr.clone()));
                last_was_runbook_exec = false;
            }
            AgentMessage::Custom(c) => match c.role.as_str() {
                "bashExecution" => {
                    if let Some(bash_msg) = BashExecutionMessage::from_agent_message(m) {
                        if bash_msg.exclude_from_context == Some(true) {
                            continue;
                        }
                        push_context_user(
                            &mut out,
                            &mut last_was_runbook_exec,
                            UserMessage {
                                content: UserContent::Blocks(vec![UserContentBlock::Text(
                                    TextContent::new(bash_execution_to_text(&bash_msg)),
                                )]),
                                timestamp: bash_msg.timestamp,
                            },
                            false,
                        );
                    }
                }
                "custom" => {
                    if let Some(custom_msg) = CustomMessage::from_agent_message(m) {
                        let is_runbook_exec = custom_msg.custom_type == RUNBOOK_EXEC_CUSTOM_TYPE;
                        let blocks = runbook_context_blocks(
                            &custom_msg,
                            compact_counts.get(&idx).copied().unwrap_or(0),
                        );
                        push_context_user(
                            &mut out,
                            &mut last_was_runbook_exec,
                            UserMessage {
                                content: UserContent::Blocks(blocks),
                                timestamp: custom_msg.timestamp,
                            },
                            is_runbook_exec,
                        );
                    }
                }
                "branchSummary" => {
                    if let Some(branch_msg) = BranchSummaryMessage::from_agent_message(m) {
                        let text = format!(
                            "{BRANCH_SUMMARY_PREFIX}{}{BRANCH_SUMMARY_SUFFIX}",
                            branch_msg.summary
                        );
                        push_context_user(
                            &mut out,
                            &mut last_was_runbook_exec,
                            UserMessage {
                                content: UserContent::Blocks(vec![UserContentBlock::Text(
                                    TextContent::new(text),
                                )]),
                                timestamp: branch_msg.timestamp,
                            },
                            false,
                        );
                    }
                }
                "compactionSummary" => {
                    if let Some(compact_msg) = CompactionSummaryMessage::from_agent_message(m) {
                        let text = format!(
                            "{COMPACTION_SUMMARY_PREFIX}{}{COMPACTION_SUMMARY_SUFFIX}",
                            compact_msg.summary
                        );
                        push_context_user(
                            &mut out,
                            &mut last_was_runbook_exec,
                            UserMessage {
                                content: UserContent::Blocks(vec![UserContentBlock::Text(
                                    TextContent::new(text),
                                )]),
                                timestamp: compact_msg.timestamp,
                            },
                            false,
                        );
                    }
                }
                _ => {}
            },
        }
    }
    out
}

/// 构造供 `Agent` / `AgentLoopConfig` 使用的异步 `ConvertToLlmFn`。
pub fn session_convert_to_llm_fn() -> ConvertToLlmFn {
    Arc::new(|messages| Box::pin(async move { convert_to_llm(&messages) }))
}

pub const BLOCKED_IMAGE_PLACEHOLDER: &str = "Image reading is disabled.";

fn filter_user_content_blocks(blocks: Vec<UserContentBlock>) -> Vec<UserContentBlock> {
    if !blocks
        .iter()
        .any(|b| matches!(b, UserContentBlock::Image(_)))
    {
        return blocks;
    }
    let mut out: Vec<UserContentBlock> = Vec::with_capacity(blocks.len());
    for block in blocks {
        match block {
            UserContentBlock::Image(_) => {
                let is_dup = matches!(
                    out.last(),
                    Some(UserContentBlock::Text(prev)) if prev.text == BLOCKED_IMAGE_PLACEHOLDER
                );
                if !is_dup {
                    out.push(UserContentBlock::Text(TextContent::new(
                        BLOCKED_IMAGE_PLACEHOLDER,
                    )));
                }
            }
            UserContentBlock::Text(t) => {
                if t.text == BLOCKED_IMAGE_PLACEHOLDER
                    && matches!(
                        out.last(),
                        Some(UserContentBlock::Text(prev)) if prev.text == BLOCKED_IMAGE_PLACEHOLDER
                    )
                {
                    continue;
                }
                out.push(UserContentBlock::Text(t));
            }
        }
    }
    out
}

/// 当开启 `block_images` 时，将所有用户消息与工具结果中的图片块替换为占位文本并折叠连续重复项。
pub fn filter_blocked_images(messages: Vec<Message>) -> Vec<Message> {
    messages
        .into_iter()
        .map(|msg| match msg {
            Message::User(mut u) => {
                if let UserContent::Blocks(blocks) = u.content {
                    u.content = UserContent::Blocks(filter_user_content_blocks(blocks));
                }
                Message::User(u)
            }
            Message::ToolResult(mut tr) => {
                tr.content = filter_user_content_blocks(tr.content);
                Message::ToolResult(tr)
            }
            other => other,
        })
        .collect()
}

/// 支持动态 `block_images` 过滤的会话消息转 LLM 消息入口。
pub fn convert_to_llm_with_options(messages: &[AgentMessage], block_images: bool) -> Vec<Message> {
    let converted = convert_to_llm(messages);
    if block_images {
        filter_blocked_images(converted)
    } else {
        converted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_ai::{AssistantMessage, ImageContent, StopReason};

    fn runbook_exec_msg(step: u64, status: &str, body: &str, ts: u64) -> AgentMessage {
        CustomMessage {
            custom_type: RUNBOOK_EXEC_CUSTOM_TYPE.to_owned(),
            content: CustomMessageContent::Text(body.to_owned()),
            display: false,
            details: Some(json!({
                "runId": format!("run-{step}"),
                "runbookId": "rb-1",
                "version": 1,
                "stepIndex": step,
                "shell": "powershell",
                "command": format!("Write-Output step-{step}"),
                "status": status,
                "exitCode": if status == "blocked" { Value::Null } else { json!(0) },
                "durationMs": 42,
            })),
            timestamp: ts,
        }
        .to_agent_message()
    }

    #[test]
    fn runbook_with_branch_summary_and_following_prompt_stays_one_user_message() {
        let input = [
            runbook_exec_msg(0, "succeeded", "run result", 1),
            BranchSummaryMessage {
                summary: "branch summary".into(),
                from_id: None,
                timestamp: 2,
            }
            .to_agent_message(),
            AgentMessage::User(UserMessage {
                content: UserContent::Text("next question".into()),
                timestamp: 3,
            }),
        ];
        let output = convert_to_llm(&input);
        let [Message::User(user)] = output.as_slice() else {
            panic!("expected one user segment")
        };
        let UserContent::Blocks(blocks) = &user.content else {
            panic!("expected one block per message")
        };
        assert_eq!(blocks.len(), 3);
        assert_eq!(user.timestamp, 3);
    }

    fn assistant_msg(ts: u64) -> AgentMessage {
        let msg: AssistantMessage = serde_json::from_value(json!({
            "role": "assistant",
            "content": [{"type": "text", "text": "ok"}],
            "api": "openai-completions",
            "provider": "deepseek",
            "model": "deepseek-flash",
            "usage": {
                "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
                "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0, "total": 0.0}
            },
            "stopReason": "stop",
            "timestamp": ts
        }))
        .unwrap();
        assert_eq!(msg.stop_reason, StopReason::Stop);
        AgentMessage::Assistant(msg)
    }

    #[test]
    fn coalesces_consecutive_runbook_execs_and_following_user_message() {
        let msgs = vec![
            assistant_msg(1),
            runbook_exec_msg(0, "succeeded", "full output step 0", 2),
            runbook_exec_msg(1, "failed", "full output step 1", 3),
            runbook_exec_msg(2, "blocked", "blocked step 2", 4),
            AgentMessage::User(UserMessage {
                content: UserContent::Blocks(vec![
                    UserContentBlock::Text(TextContent::new("请分析第 2 步报错")),
                    UserContentBlock::Image(ImageContent {
                        mime_type: "image/png".into(),
                        data: "AAAA".into(),
                    }),
                ]),
                timestamp: 5,
            }),
        ];
        let llm = convert_to_llm(&msgs);
        assert_eq!(llm.len(), 2, "must emit Assistant + single merged User");
        assert!(matches!(llm[0], Message::Assistant(_)));
        let Message::User(user) = &llm[1] else {
            panic!("expected merged UserMessage");
        };
        assert_eq!(user.timestamp, 5);
        let UserContent::Blocks(blocks) = &user.content else {
            panic!("expected Blocks");
        };
        assert_eq!(blocks.len(), 5);
        assert!(matches!(&blocks[0], UserContentBlock::Text(t) if t.text == "full output step 0"));
        assert!(matches!(&blocks[1], UserContentBlock::Text(t) if t.text == "full output step 1"));
        assert!(matches!(&blocks[2], UserContentBlock::Text(t) if t.text == "blocked step 2"));
        assert!(matches!(&blocks[3], UserContentBlock::Text(t) if t.text == "请分析第 2 步报错"));
        assert!(matches!(&blocks[4], UserContentBlock::Image(_)));
    }

    #[test]
    fn coalesces_runbook_exec_other_custom_message_and_following_user() {
        let env_snap = CustomMessage {
            custom_type: "cst-env-snapshot".to_owned(),
            content: CustomMessageContent::Text("env info".to_owned()),
            display: false,
            details: None,
            timestamp: 3,
        }
        .to_agent_message();
        let msgs = vec![
            assistant_msg(1),
            runbook_exec_msg(0, "succeeded", "step 0 out", 2),
            env_snap,
            AgentMessage::User(UserMessage {
                content: UserContent::Text("继续".to_owned()),
                timestamp: 4,
            }),
        ];
        let llm = convert_to_llm(&msgs);
        assert_eq!(
            llm.len(),
            2,
            "must not emit consecutive Message::User entries"
        );
        assert!(matches!(llm[0], Message::Assistant(_)));
        let Message::User(user) = &llm[1] else {
            panic!("expected single merged UserMessage");
        };
        let UserContent::Blocks(blocks) = &user.content else {
            panic!("expected Blocks");
        };
        assert_eq!(blocks.len(), 3);
        assert!(matches!(&blocks[0], UserContentBlock::Text(t) if t.text == "step 0 out"));
        assert!(matches!(&blocks[1], UserContentBlock::Text(t) if t.text == "env info"));
        assert!(matches!(&blocks[2], UserContentBlock::Text(t) if t.text == "继续"));
    }

    #[test]
    fn reconciled_batch_shares_the_recent_receipt_budget_with_individual_runs() {
        let records: Vec<_> = (0..6).map(|i| json!({ "stepIndex": i })).collect();
        let blocks = std::iter::once("batch header".to_owned())
            .chain((0..6).map(|i| format!("BODY_{i}")))
            .map(|text| UserContentBlock::Text(TextContent::new(text)))
            .collect();
        let batch = CustomMessage {
            custom_type: RUNBOOK_EXEC_CUSTOM_TYPE.to_owned(),
            content: CustomMessageContent::Blocks(blocks),
            display: false,
            details: Some(json!({ "records": records })),
            timestamp: 2,
        };
        let llm = convert_to_llm(&[
            batch.to_agent_message(),
            runbook_exec_msg(6, "succeeded", "BODY_6", 3),
        ]);
        let [Message::User(user)] = llm.as_slice() else {
            panic!("expected one merged user message")
        };
        let UserContent::Blocks(blocks) = &user.content else {
            panic!("expected blocks")
        };
        let lines: Vec<_> = blocks
            .iter()
            .filter_map(|block| match block {
                UserContentBlock::Text(text) => Some(text.text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(lines[0], "batch header");
        assert!(
            lines[1..4]
                .iter()
                .all(|line| line.starts_with("[历史 Runbook 执行摘要]"))
        );
        assert_eq!(&lines[4..], &["BODY_3", "BODY_4", "BODY_5", "BODY_6"]);
    }

    #[test]
    fn compacts_older_runbook_execs_beyond_recent_budget() {
        let mut msgs = Vec::new();
        for i in 0..6u64 {
            msgs.push(assistant_msg(i * 10 + 1));
            msgs.push(runbook_exec_msg(
                i,
                "succeeded",
                &format!("FULL_BODY_{i}"),
                i * 10 + 2,
            ));
        }
        let llm = convert_to_llm(&msgs);
        assert_eq!(llm.len(), 12);
        // Earliest 2 (step 0 and step 1) compacted to one-line summaries; latest 4 keep FULL_BODY.
        for (i, pair_idx) in (0..6).enumerate() {
            let Message::User(u) = &llm[pair_idx * 2 + 1] else {
                panic!("expected user msg");
            };
            let UserContent::Blocks(blocks) = &u.content else {
                panic!("expected blocks");
            };
            let UserContentBlock::Text(t) = &blocks[0] else {
                panic!("expected text");
            };
            if i < 2 {
                assert!(t.text.starts_with("[历史 Runbook 执行摘要]"));
                assert!(!t.text.contains(&format!("FULL_BODY_{i}")));
            } else {
                assert_eq!(t.text, format!("FULL_BODY_{i}"));
            }
        }
    }
}
