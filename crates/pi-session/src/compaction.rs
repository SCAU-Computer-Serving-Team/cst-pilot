use std::collections::{BTreeSet, HashMap};

use pi_agent::{AgentMessage, AgentStreamFn, get_agent_current_system_message};
use pi_ai::{
    AssistantMessage, CacheRetention, ContentBlock, Context, JsonObject, JsonValue, Message, Model,
    ProviderHeaders, RetryCallbacks, RetryPolicy, SimpleStreamOptions, StopReason, StreamOptions,
    SystemContent, SystemTextBlock, TextContent, ThinkingLevel, TranscriptContext, Usage,
    UserContent, UserContentBlock, UserMessage, normalize_context, now_ms, retry_assistant_call,
    uuid_v7,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::extensions::{ContextBreakdown, ContextUsage, ContextUsageSource, LiveContextUsage};
use crate::messages::{
    BashExecutionMessage, BranchSummaryMessage, CompactionSummaryMessage, CustomMessage,
    CustomMessageContent, convert_to_llm_with_options,
};
use crate::session_manager::{
    ProjectedSessionEntry, SessionEntry, SessionProjection, build_session_projection,
    get_latest_compaction_entry, session_entry_to_context_messages,
};
use crate::usage_totals::combine_usage;

pub const ESTIMATED_IMAGE_CHARS: usize = 4800;
pub const TOOL_RESULT_MAX_CHARS: usize = 2000;

pub const SUMMARIZATION_SYSTEM_PROMPT: &str = "You are a context summarization assistant. Your task is to read a conversation between a user and an AI assistant, then produce a structured summary following the exact format specified.\n\nDo NOT continue the conversation. Do NOT respond to any questions in the conversation. ONLY output the structured summary.";

pub const SUMMARIZATION_PROMPT: &str = "The messages above are a conversation to summarize. Create a structured context checkpoint summary that another LLM will use to continue the work.\n\nUse this EXACT format:\n\n## Goal\n[What is the user trying to accomplish? Can be multiple items if the session covers different tasks.]\n\n## Constraints & Preferences\n- [Any constraints, preferences, or requirements mentioned by user]\n- [Or \"(none)\" if none were mentioned]\n\n## Progress\n### Done\n- [x] [Completed tasks/changes]\n\n### In Progress\n- [ ] [Current work]\n\n### Blocked\n- [Issues preventing progress, if any]\n\n## Key Decisions\n- **[Decision]**: [Brief rationale]\n\n## Next Steps\n1. [Ordered list of what should happen next]\n\n## Critical Context\n- [Any data, examples, or references needed to continue]\n- [Or \"(none)\" if not applicable]\n\nKeep each section concise. Preserve exact file paths, function names, and error messages.";

pub const UPDATE_SUMMARIZATION_PROMPT: &str = "The messages above are NEW conversation messages to incorporate into the existing summary provided in <previous-summary> tags.\n\nUpdate the existing structured summary with new information. RULES:\n- PRESERVE all existing information from the previous summary\n- ADD new progress, decisions, and context from the new messages\n- UPDATE the Progress section: move items from \"In Progress\" to \"Done\" when completed\n- UPDATE \"Next Steps\" based on what was accomplished\n- PRESERVE exact file paths, function names, and error messages\n- If something is no longer relevant, you may remove it\n\nUse this EXACT format:\n\n## Goal\n[Preserve existing goals, add new ones if the task expanded]\n\n## Constraints & Preferences\n- [Preserve existing, add new ones discovered]\n\n## Progress\n### Done\n- [x] [Include previously done items AND newly completed items]\n\n### In Progress\n- [ ] [Current work - update based on progress]\n\n### Blocked\n- [Current blockers - remove if resolved]\n\n## Key Decisions\n- **[Decision]**: [Brief rationale] (preserve all previous, add new)\n\n## Next Steps\n1. [Update based on current state]\n\n## Critical Context\n- [Preserve important context, add new if needed]\n\nKeep each section concise. Preserve exact file paths, function names, and error messages.";

pub const TURN_PREFIX_SUMMARIZATION_PROMPT: &str = "The messages above are earlier context from an ongoing conversation. Later messages are stored separately and do not need to be reconstructed.\n\nCreate a concise checkpoint of the user's request and the progress shown above. This checkpoint will be placed before the later messages so the conversation can continue with the necessary context.\n\n## Original Request\n[What did the user ask for?]\n\n## Progress So Far\n- [Key decisions and work completed in these messages]\n\n## Context Needed to Continue\n- [Information from these messages needed to understand the later work]\n\nOnly summarize information explicitly present above. Do not infer or recreate later messages.";

// =============================================================================
// 1. File Operation Tracking & Conversation Serialization
// =============================================================================

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileOperations {
    pub read: BTreeSet<String>,
    pub written: BTreeSet<String>,
    pub edited: BTreeSet<String>,
}

pub fn create_file_ops() -> FileOperations {
    FileOperations::default()
}

fn add_file_op(tool_name: &str, args: Option<&JsonObject>, file_ops: &mut FileOperations) {
    let Some(path) = args
        .and_then(|a| a.get("path"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    match tool_name {
        "read" => {
            file_ops.read.insert(path.to_owned());
        }
        "write" => {
            file_ops.written.insert(path.to_owned());
        }
        "edit" => {
            file_ops.edited.insert(path.to_owned());
        }
        _ => {}
    }
}

/// 从助手工具调用以及 `ToolResultMessage.nested_calls` 中提取文件读写修改记录（对照 `extractFileOpsFromMessage`）。
pub fn extract_file_ops_from_message(message: &AgentMessage, file_ops: &mut FileOperations) {
    match message {
        AgentMessage::ToolResult(tr) => {
            if let Some(nested) = &tr.nested_calls {
                for call in &nested.calls {
                    add_file_op(&call.name, call.arguments.as_ref(), file_ops);
                }
            }
        }
        AgentMessage::Assistant(a) => {
            for block in &a.content {
                if let ContentBlock::ToolCall(tc) = block {
                    add_file_op(&tc.name, Some(&tc.arguments), file_ops);
                }
            }
        }
        _ => {}
    }
}

pub fn compute_file_lists(file_ops: &FileOperations) -> (Vec<String>, Vec<String>) {
    let mut modified: BTreeSet<String> = file_ops.edited.clone();
    modified.extend(file_ops.written.iter().cloned());

    let read_files: Vec<String> = file_ops
        .read
        .iter()
        .filter(|f| !modified.contains(*f))
        .cloned()
        .collect();
    let modified_files: Vec<String> = modified.into_iter().collect();
    (read_files, modified_files)
}

pub fn format_file_operations(read_files: &[String], modified_files: &[String]) -> String {
    let mut sections = Vec::new();
    if !read_files.is_empty() {
        sections.push(format!(
            "<read-files>\n{}\n</read-files>",
            read_files.join("\n")
        ));
    }
    if !modified_files.is_empty() {
        sections.push(format!(
            "<modified-files>\n{}\n</modified-files>",
            modified_files.join("\n")
        ));
    }
    if sections.is_empty() {
        String::new()
    } else {
        format!("\n\n{}", sections.join("\n\n"))
    }
}

fn truncate_for_summary(text: &str, max_chars: usize) -> String {
    let char_count = text.chars().count();
    if char_count <= max_chars {
        return text.to_owned();
    }
    let truncated_chars = char_count - max_chars;
    let prefix: String = text.chars().take(max_chars).collect();
    format!("{prefix}\n\n[... {truncated_chars} more characters truncated]")
}

fn user_content_text(content: &UserContent, sep: &str) -> String {
    match content {
        UserContent::Text(s) => s.clone(),
        UserContent::Blocks(blocks) => blocks
            .iter()
            .filter_map(|b| match b {
                UserContentBlock::Text(t) => Some(t.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(sep),
    }
}

/// 将标准 LLM 消息序列序列化为纯文本对话摘要输入（省略 `thinking` 块并截断过长工具结果，对照 `serializeConversation`）。
pub fn serialize_conversation(messages: &[Message]) -> String {
    let mut parts: Vec<String> = Vec::new();

    for msg in messages {
        match msg {
            Message::User(u) => {
                let text = user_content_text(&u.content, "");
                if !text.is_empty() {
                    parts.push(format!("[User]: {text}"));
                }
            }
            Message::Assistant(a) => {
                let mut tool_calls = Vec::new();
                let mut text_blocks = Vec::new();
                for block in &a.content {
                    match block {
                        ContentBlock::Text(t) => text_blocks.push(t.text.as_str()),
                        ContentBlock::ToolCall(tc) => {
                            let args_str = tc
                                .arguments
                                .iter()
                                .map(|(k, v)| {
                                    format!("{k}={}", serde_json::to_string(v).unwrap_or_default())
                                })
                                .collect::<Vec<_>>()
                                .join(", ");
                            tool_calls.push(format!("{}({args_str})", tc.name));
                        }
                        ContentBlock::Thinking(_) => {}
                    }
                }
                if !text_blocks.is_empty() {
                    parts.push(format!("[Assistant]: {}", text_blocks.join("\n")));
                }
                if !tool_calls.is_empty() {
                    parts.push(format!("[Assistant tool calls]: {}", tool_calls.join("; ")));
                }
            }
            Message::ToolResult(tr) => {
                let text = tr
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        UserContentBlock::Text(t) => Some(t.text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("");
                if !text.is_empty() {
                    parts.push(format!(
                        "[Tool result]: {}",
                        truncate_for_summary(&text, TOOL_RESULT_MAX_CHARS)
                    ));
                }
            }
            Message::System(_) => {}
        }
    }

    parts.join("\n\n")
}

// =============================================================================
// 2. Token Calculation & Projection-Aware Context Estimation
// =============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionDetails {
    pub read_files: Vec<String>,
    pub modified_files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionResult {
    pub summary: String,
    pub first_kept_entry_id: String,
    pub tokens_before: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_tokens_after: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<JsonValue>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionSettings {
    pub enabled: bool,
    pub reserve_tokens: u64,
    pub keep_recent_tokens: u64,
}

pub const DEFAULT_COMPACTION_SETTINGS: CompactionSettings = CompactionSettings {
    enabled: true,
    reserve_tokens: 16_384,
    keep_recent_tokens: 20_000,
};

impl Default for CompactionSettings {
    fn default() -> Self {
        DEFAULT_COMPACTION_SETTINGS
    }
}

pub fn calculate_context_tokens(usage: &Usage) -> u64 {
    if usage.total_tokens > 0 {
        usage.total_tokens
    } else {
        usage
            .input
            .saturating_add(usage.output)
            .saturating_add(usage.cache_read)
            .saturating_add(usage.cache_write)
    }
}

fn get_assistant_usage(msg: &AgentMessage) -> Option<&Usage> {
    let AgentMessage::Assistant(a) = msg else {
        return None;
    };
    if matches!(a.stop_reason, StopReason::Aborted | StopReason::Error) {
        return None;
    }
    (calculate_context_tokens(&a.usage) > 0).then_some(&a.usage)
}

pub fn get_last_assistant_usage(entries: &[SessionEntry]) -> Option<Usage> {
    for entry in entries.iter().rev() {
        if let SessionEntry::Message(m) = entry
            && let Some(u) = get_assistant_usage(&m.message)
        {
            return Some(u.clone());
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsageEstimate {
    pub tokens: u64,
    pub usage_tokens: u64,
    pub trailing_tokens: u64,
    pub last_usage_index: Option<usize>,
}

/// Estimate context capacity from a projection and its branch captured together.
pub fn context_usage_for_branch(
    projection: &SessionProjection,
    branch: &[SessionEntry],
    context_window: u64,
) -> Option<ContextUsage> {
    if context_window == 0 {
        return None;
    }
    if let Some(latest_comp) = get_latest_compaction_entry(branch) {
        let post_compaction_ids: BTreeSet<_> = branch
            .iter()
            .rev()
            .take_while(|e| e.id() != latest_comp.id)
            .map(SessionEntry::id)
            .collect();
        let has_post_compaction_usage = projection.entries.iter().any(|e| {
            post_compaction_ids.contains(e.source_entry.id())
                && e.messages.iter().any(|m| {
                    matches!(m, AgentMessage::Assistant(a)
                        if !matches!(a.stop_reason, StopReason::Aborted | StopReason::Error)
                            && calculate_context_tokens(&a.usage) > 0)
                })
        });
        if !has_post_compaction_usage {
            return Some(ContextUsage {
                tokens: None,
                context_window,
                percent: None,
            });
        }
    }
    let estimate = estimate_projected_context_tokens(projection, branch);
    Some(ContextUsage {
        tokens: Some(estimate.tokens),
        context_window,
        percent: Some((estimate.tokens as f64 / context_window as f64) * 100.0),
    })
}

/// Live context monitor snapshot for the active branch, including post-compaction
/// estimation, in-flight streaming token delta, and category breakdown.
pub fn live_context_usage_for_branch(
    projection: &SessionProjection,
    branch: &[SessionEntry],
    context_window: u64,
    streaming_delta_tokens: u64,
) -> Option<LiveContextUsage> {
    live_context_usage_for_branch_with_options(
        projection,
        branch,
        context_window,
        streaming_delta_tokens,
        None,
        None,
        None,
    )
}

/// Live context monitor snapshot allowing callers to supply exact hash-verified image hook
/// character mappings (or `Some(&HashMap::new())` when `projection.messages` are already expanded),
/// the verified `app/skills` root directory, and the session working directory for relative paths.
pub fn live_context_usage_for_branch_with_options(
    projection: &SessionProjection,
    branch: &[SessionEntry],
    context_window: u64,
    streaming_delta_tokens: u64,
    extra_hook_chars_by_msg_index: Option<&HashMap<usize, usize>>,
    skills_root: Option<&std::path::Path>,
    session_cwd: Option<&std::path::Path>,
) -> Option<LiveContextUsage> {
    if context_window == 0 {
        return None;
    }
    let estimate = estimate_projected_context_tokens(projection, branch);
    let tokens = estimate.tokens.saturating_add(streaming_delta_tokens);
    let source = if estimate.last_usage_index.is_some() {
        if estimate.trailing_tokens > 0 || streaming_delta_tokens > 0 {
            ContextUsageSource::Hybrid
        } else {
            ContextUsageSource::Exact
        }
    } else if tokens == 0 && branch.is_empty() {
        ContextUsageSource::Exact
    } else {
        ContextUsageSource::Estimated
    };

    let breakdown = compute_context_breakdown_with_options(
        &projection.messages,
        branch,
        streaming_delta_tokens,
        extra_hook_chars_by_msg_index,
        skills_root,
        session_cwd,
    );

    Some(LiveContextUsage {
        tokens,
        context_window,
        percent: (tokens as f64 / context_window as f64) * 100.0,
        source,
        streaming_delta_tokens,
        breakdown,
    })
}

const IMAGE_ENV_CONTEXT_CUSTOM_TYPE: &str = "cst-image-env-context";
const IMAGE_ENV_CONTEXT_FENCE_PREFIX: &str = "[附图环境信息]\n";

/// 若 `read` 工具路径指向 `.../app/skills/<name>/SKILL.md`（拒绝 `.`/`..` 等路径穿越段），返回对应技能名。
pub fn extract_skill_name_from_read_path(path: &str) -> Option<String> {
    let normalized = path.trim().replace('\\', "/");
    let parts: Vec<&str> = normalized.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() < 4 || parts.iter().any(|p| *p == "." || *p == "..") {
        return None;
    }
    if !parts[parts.len() - 1].eq_ignore_ascii_case("SKILL.md") {
        return None;
    }
    if !parts[parts.len() - 3].eq_ignore_ascii_case("skills")
        || !parts[parts.len() - 4].eq_ignore_ascii_case("app")
    {
        return None;
    }
    let name = parts[parts.len() - 2].trim();
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    Some(name.to_owned())
}

/// 在已知应用 `app/skills` 根目录时，优先按绝对路径或 `session_cwd` 解析后严格核对路径归属（R1-P2-02）。
/// 无法确认相对路径属于套件技能根时返回 `None`，保留为普通工具结果。
pub fn extract_skill_name_under_root(
    path: &str,
    skills_root: Option<&std::path::Path>,
    session_cwd: Option<&std::path::Path>,
) -> Option<String> {
    let name = extract_skill_name_from_read_path(path)?;
    let Some(root) = skills_root else {
        return Some(name);
    };
    let normalize_for_cmp = |raw: &str| -> String {
        let s = raw.trim().replace('\\', "/");
        let s = s.strip_prefix("//?/").unwrap_or(&s);
        let collapsed: Vec<&str> = s.split('/').filter(|p| !p.is_empty()).collect();
        let leading_slash = s.starts_with('/');
        let mut out = if leading_slash {
            format!("/{}", collapsed.join("/"))
        } else {
            collapsed.join("/")
        };
        out.make_ascii_lowercase();
        out
    };
    let root_norm = normalize_for_cmp(&root.to_string_lossy());
    if root_norm.is_empty() {
        return Some(name);
    }
    let expected = format!("{root_norm}/{}/skill.md", name.to_ascii_lowercase());
    let raw_trimmed = path.trim().replace('\\', "/");
    let is_absolute =
        raw_trimmed.starts_with('/') || raw_trimmed.as_bytes().get(1).is_some_and(|b| *b == b':');
    if is_absolute {
        let path_norm = normalize_for_cmp(path);
        return (path_norm == expected).then_some(name);
    }
    // 相对路径必须通过实际工作目录解析并严格命中套件技能根，未知工作目录时绝不误计（R1-P2-02）。
    let cwd = session_cwd?;
    if cwd.to_string_lossy().trim().is_empty() {
        return None;
    }
    let joined_norm = normalize_for_cmp(&cwd.join(path.trim()).to_string_lossy());
    (joined_norm == expected).then_some(name)
}

/// 优先从 `read` 工具结果 `details.path`（规范化绝对路径）核对技能归属，旧日志缺失时回退调用参数与 `session_cwd`（R1-P2-02）。
pub fn resolve_skill_name_for_read(
    details_path: Option<&str>,
    call_path: Option<&str>,
    skills_root: Option<&std::path::Path>,
    session_cwd: Option<&std::path::Path>,
) -> Option<String> {
    if let Some(dp) = details_path.map(str::trim).filter(|s| !s.is_empty()) {
        return extract_skill_name_under_root(dp, skills_root, session_cwd);
    }
    let cp = call_path.map(str::trim).filter(|s| !s.is_empty())?;
    extract_skill_name_under_root(cp, skills_root, session_cwd)
}

struct ImageEnvBindingLite {
    image_index: Option<usize>,
    summary: String,
}

fn collect_image_env_bindings_by_timestamp(
    branch: &[SessionEntry],
) -> HashMap<u64, Vec<ImageEnvBindingLite>> {
    let user_ts_by_entry_id: HashMap<&str, u64> = branch
        .iter()
        .filter_map(|e| match e {
            SessionEntry::Message(m) if m.message.role() == "user" => {
                Some((m.id.as_str(), m.message.timestamp()))
            }
            _ => None,
        })
        .collect();

    let mut bindings_by_ts: HashMap<u64, Vec<ImageEnvBindingLite>> = HashMap::new();
    for entry in branch {
        let SessionEntry::Custom(custom) = entry else {
            continue;
        };
        if custom.custom_type != IMAGE_ENV_CONTEXT_CUSTOM_TYPE {
            continue;
        }
        let Some(data) = custom.data.as_ref() else {
            continue;
        };
        let ts = if let Some(user_id) = data.get("userEntryId").and_then(Value::as_str) {
            let Some(&resolved) = user_ts_by_entry_id.get(user_id) else {
                continue;
            };
            resolved
        } else if let Some(raw_ts) = data.get("messageTimestamp").and_then(Value::as_u64) {
            raw_ts
        } else {
            continue;
        };
        let Some(images) = data.get("images").and_then(Value::as_array) else {
            continue;
        };
        for item in images {
            let Some(env_ctx) = item.get("envContext") else {
                continue;
            };
            // 仅计入实际会注入模型的非空 summaryText，绝不将原始 JSON 计入 Hooks。
            let Some(summary) = env_ctx
                .get("summaryText")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let image_index = item
                .get("imageIndex")
                .or_else(|| item.get("image_index"))
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok());
            bindings_by_ts
                .entry(ts)
                .or_default()
                .push(ImageEnvBindingLite {
                    image_index,
                    summary: summary.to_owned(),
                });
        }
    }
    bindings_by_ts
}

fn estimate_matched_image_env_chars(image_count: usize, bindings: &[ImageEnvBindingLite]) -> usize {
    if image_count == 0 || bindings.is_empty() {
        return 0;
    }
    let mut used_slots = vec![false; image_count];
    let mut summaries = Vec::new();
    for b in bindings {
        let slot = if let Some(idx) = b.image_index {
            (idx < image_count && !used_slots[idx]).then_some(idx)
        } else {
            used_slots.iter().position(|used| !*used)
        };
        let Some(slot) = slot else {
            continue;
        };
        used_slots[slot] = true;
        summaries.push(b.summary.as_str());
    }
    if summaries.is_empty() {
        0
    } else {
        IMAGE_ENV_CONTEXT_FENCE_PREFIX.len() + summaries.join("\n---\n").len()
    }
}

fn split_user_text_skill_and_dialog_chars(text: &str) -> (usize, usize) {
    if let Some(parsed) = crate::agent_session::parse_skill_block(text) {
        let user_chars = parsed.user_message.as_ref().map_or(0, String::len);
        let skill_chars = text.len().saturating_sub(user_chars);
        (skill_chars, user_chars)
    } else {
        (0, text.len())
    }
}

/// 计算上下文各构成大类 Token 分布（覆盖 8 类原始分项，支持 `cst-image-env-context` 静态与内存展开去重）。
pub fn compute_context_breakdown(
    messages: &[AgentMessage],
    branch: &[SessionEntry],
    streaming_delta_tokens: u64,
) -> ContextBreakdown {
    compute_context_breakdown_with_hooks(messages, branch, streaming_delta_tokens, None)
}

/// 允许业务层传入经真实图片哈希与槽位匹配后的每条消息有效注入字符数（`msg_index -> fenced_len`）。
pub fn compute_context_breakdown_with_hooks(
    messages: &[AgentMessage],
    branch: &[SessionEntry],
    streaming_delta_tokens: u64,
    extra_hook_chars_by_msg_index: Option<&HashMap<usize, usize>>,
) -> ContextBreakdown {
    compute_context_breakdown_with_options(
        messages,
        branch,
        streaming_delta_tokens,
        extra_hook_chars_by_msg_index,
        None,
        None,
    )
}

/// 支持同时传入精确附图注入映射（已展开消息传 `Some(&HashMap::new())`）、校验后的 `app/skills` 根目录与会话工作目录。
pub fn compute_context_breakdown_with_options(
    messages: &[AgentMessage],
    branch: &[SessionEntry],
    streaming_delta_tokens: u64,
    extra_hook_chars_by_msg_index: Option<&HashMap<usize, usize>>,
    skills_root: Option<&std::path::Path>,
    session_cwd: Option<&std::path::Path>,
) -> ContextBreakdown {
    let mut breakdown = ContextBreakdown {
        streaming_delta: streaming_delta_tokens,
        ..ContextBreakdown::default()
    };

    if let Some(sys) = get_agent_current_system_message(messages) {
        breakdown.system = estimate_system_prompt_only_tokens(&sys);
        breakdown.tool_definitions = estimate_tool_definitions_tokens(&sys);
    }

    let image_env_bindings = if extra_hook_chars_by_msg_index.is_none() {
        Some(collect_image_env_bindings_by_timestamp(branch))
    } else {
        None
    };
    let mut read_call_paths: HashMap<String, String> = HashMap::new();

    for (msg_idx, msg) in messages.iter().enumerate() {
        match msg {
            AgentMessage::System(_) => {}
            AgentMessage::User(u) => {
                let mut dialog_chars = 0usize;
                let mut skill_chars = 0usize;
                let mut hook_chars = 0usize;
                let mut image_count = 0usize;
                let mut has_expanded_env_fence = false;
                match &u.content {
                    UserContent::Text(text) => {
                        if text.starts_with(IMAGE_ENV_CONTEXT_FENCE_PREFIX) {
                            hook_chars += text.len();
                            has_expanded_env_fence = true;
                        } else {
                            let (sk, dl) = split_user_text_skill_and_dialog_chars(text);
                            skill_chars += sk;
                            dialog_chars += dl;
                        }
                    }
                    UserContent::Blocks(blocks) => {
                        for block in blocks {
                            match block {
                                UserContentBlock::Text(t) => {
                                    if t.text.starts_with(IMAGE_ENV_CONTEXT_FENCE_PREFIX) {
                                        hook_chars += t.text.len();
                                        has_expanded_env_fence = true;
                                    } else {
                                        let (sk, dl) =
                                            split_user_text_skill_and_dialog_chars(&t.text);
                                        skill_chars += sk;
                                        dialog_chars += dl;
                                    }
                                }
                                UserContentBlock::Image(_) => {
                                    image_count += 1;
                                    dialog_chars += ESTIMATED_IMAGE_CHARS;
                                }
                            }
                        }
                    }
                }
                if image_count > 0 && !has_expanded_env_fence {
                    if let Some(exact_map) = extra_hook_chars_by_msg_index {
                        if let Some(&extra_chars) = exact_map.get(&msg_idx) {
                            hook_chars += extra_chars;
                        }
                    } else if let Some(bindings) = image_env_bindings
                        .as_ref()
                        .and_then(|map| map.get(&u.timestamp))
                    {
                        hook_chars += estimate_matched_image_env_chars(image_count, bindings);
                    }
                }
                if dialog_chars > 0 {
                    breakdown.messages = breakdown
                        .messages
                        .saturating_add((dialog_chars as u64).div_ceil(4));
                }
                if skill_chars > 0 {
                    breakdown.skills = breakdown
                        .skills
                        .saturating_add((skill_chars as u64).div_ceil(4));
                }
                if hook_chars > 0 {
                    breakdown.hooks = breakdown
                        .hooks
                        .saturating_add((hook_chars as u64).div_ceil(4));
                }
            }
            AgentMessage::Assistant(a) => {
                let mut text_chars = 0usize;
                let mut thinking_chars = 0usize;
                let mut tool_call_chars = 0usize;
                for block in &a.content {
                    match block {
                        ContentBlock::Text(t) => text_chars += t.text.len(),
                        ContentBlock::Thinking(th) => thinking_chars += th.thinking.len(),
                        ContentBlock::ToolCall(tc) => {
                            tool_call_chars += tc.name.len()
                                + serde_json::to_string(&tc.arguments).map_or(0, |s| s.len());
                            if tc.name == "read"
                                && let Some(path) = tc
                                    .arguments
                                    .get("path")
                                    .or_else(|| tc.arguments.get("file_path"))
                                    .or_else(|| tc.arguments.get("filePath"))
                                    .and_then(Value::as_str)
                            {
                                read_call_paths.insert(tc.id.clone(), path.to_owned());
                            }
                        }
                    }
                }
                if text_chars > 0 {
                    breakdown.messages = breakdown
                        .messages
                        .saturating_add((text_chars as u64).div_ceil(4));
                }
                if thinking_chars > 0 {
                    breakdown.thinking = breakdown
                        .thinking
                        .saturating_add((thinking_chars as u64).div_ceil(4));
                }
                if tool_call_chars > 0 {
                    breakdown.tool_calls = breakdown
                        .tool_calls
                        .saturating_add((tool_call_chars as u64).div_ceil(4));
                }
            }
            AgentMessage::ToolResult(tr) => {
                let tokens = estimate_tokens(msg);
                let details_path = tr
                    .details
                    .as_ref()
                    .and_then(|d| d.get("path"))
                    .and_then(Value::as_str);
                let call_path = read_call_paths.get(&tr.tool_call_id).map(String::as_str);
                if !tr.is_error
                    && tr.tool_name == "read"
                    && resolve_skill_name_for_read(
                        details_path,
                        call_path,
                        skills_root,
                        session_cwd,
                    )
                    .is_some()
                {
                    breakdown.skills = breakdown.skills.saturating_add(tokens);
                } else {
                    breakdown.tool_results = breakdown.tool_results.saturating_add(tokens);
                }
            }
            AgentMessage::Custom(c) => {
                let tokens = estimate_tokens(msg);
                match c.role.as_str() {
                    "compactionSummary" => {
                        breakdown.compaction_summary =
                            breakdown.compaction_summary.saturating_add(tokens);
                    }
                    "branchSummary" => {
                        breakdown.branch_summary = breakdown.branch_summary.saturating_add(tokens);
                    }
                    "custom" => {
                        breakdown.hooks = breakdown.hooks.saturating_add(tokens);
                    }
                    "bashExecution" => {
                        breakdown.tool_results = breakdown.tool_results.saturating_add(tokens);
                    }
                    _ => {
                        breakdown.messages = breakdown.messages.saturating_add(tokens);
                    }
                }
            }
        }
    }

    breakdown
}

pub fn estimate_system_prompt_only_tokens(sys: &pi_ai::SystemMessage) -> u64 {
    let mut chars = match &sys.content {
        SystemContent::Text(s) => s.len(),
        SystemContent::Blocks(blocks) => blocks
            .iter()
            .map(|SystemTextBlock::Text(t)| t.text.len())
            .sum(),
    };
    if let Some(sections) = &sys.sections {
        for val in sections.values().flatten() {
            chars += val.len();
        }
    }
    (chars as u64).div_ceil(4)
}

pub fn estimate_tool_definitions_tokens(sys: &pi_ai::SystemMessage) -> u64 {
    let chars = sys.tools_added.as_ref().map_or(0, |tools| {
        serde_json::to_string(tools).map_or(0, |s| s.len())
    });
    (chars as u64).div_ceil(4)
}

fn estimate_blocks_chars(blocks: &[UserContentBlock]) -> usize {
    let mut chars = 0usize;
    for b in blocks {
        match b {
            UserContentBlock::Text(t) => chars += t.text.len(),
            UserContentBlock::Image(_) => chars += ESTIMATED_IMAGE_CHARS,
        }
    }
    chars
}

fn estimate_user_content_chars(content: &UserContent) -> usize {
    match content {
        UserContent::Text(s) => s.len(),
        UserContent::Blocks(blocks) => estimate_blocks_chars(blocks),
    }
}

pub fn estimate_system_message_tokens(sys: &pi_ai::SystemMessage) -> u64 {
    let mut chars = match &sys.content {
        SystemContent::Text(s) => s.len(),
        SystemContent::Blocks(blocks) => blocks
            .iter()
            .map(|SystemTextBlock::Text(t)| t.text.len())
            .sum(),
    };
    if let Some(sections) = &sys.sections {
        for val in sections.values().flatten() {
            chars += val.len();
        }
    }
    if let Some(tools_added) = &sys.tools_added {
        chars += serde_json::to_string(tools_added).map_or(0, |s| s.len());
    }
    (chars as u64).div_ceil(4)
}

/// 使用 `ceil(chars / 4)` 启发式估算单条消息的 Token 数量（对照 `estimateTokens`）。
pub fn estimate_tokens(message: &AgentMessage) -> u64 {
    match message {
        AgentMessage::System(sys) => estimate_system_message_tokens(sys),
        AgentMessage::User(u) => (estimate_user_content_chars(&u.content) as u64).div_ceil(4),
        AgentMessage::Assistant(a) => {
            let mut chars = 0usize;
            for block in &a.content {
                match block {
                    ContentBlock::Text(t) => chars += t.text.len(),
                    ContentBlock::Thinking(th) => chars += th.thinking.len(),
                    ContentBlock::ToolCall(tc) => {
                        chars += tc.name.len()
                            + serde_json::to_string(&tc.arguments).map_or(0, |s| s.len());
                    }
                }
            }
            (chars as u64).div_ceil(4)
        }
        AgentMessage::ToolResult(tr) => (estimate_blocks_chars(&tr.content) as u64).div_ceil(4),
        AgentMessage::Custom(c) => match c.role.as_str() {
            "custom" => {
                if let Some(cm) = CustomMessage::from_agent_message(message) {
                    let chars = match &cm.content {
                        CustomMessageContent::Text(s) => s.len(),
                        CustomMessageContent::Blocks(b) => estimate_blocks_chars(b),
                    };
                    (chars as u64).div_ceil(4)
                } else {
                    0
                }
            }
            "bashExecution" => {
                if let Some(bm) = BashExecutionMessage::from_agent_message(message) {
                    ((bm.command.len() + bm.output.len()) as u64).div_ceil(4)
                } else {
                    0
                }
            }
            "branchSummary" => {
                if let Some(bs) = BranchSummaryMessage::from_agent_message(message) {
                    (bs.summary.len() as u64).div_ceil(4)
                } else {
                    0
                }
            }
            "compactionSummary" => {
                if let Some(cs) = CompactionSummaryMessage::from_agent_message(message) {
                    (cs.summary.len() as u64).div_ceil(4)
                } else {
                    0
                }
            }
            _ => 0,
        },
    }
}

pub fn estimate_context_tokens(messages: &[AgentMessage]) -> ContextUsageEstimate {
    let usage_info = messages
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, m)| get_assistant_usage(m).map(|u| (i, u)));

    let Some((usage_idx, usage)) = usage_info else {
        let estimated: u64 = messages.iter().map(estimate_tokens).sum();
        return ContextUsageEstimate {
            tokens: estimated,
            usage_tokens: 0,
            trailing_tokens: estimated,
            last_usage_index: None,
        };
    };

    let usage_tokens = calculate_context_tokens(usage);
    let trailing_tokens: u64 = messages[usage_idx + 1..].iter().map(estimate_tokens).sum();
    ContextUsageEstimate {
        tokens: usage_tokens.saturating_add(trailing_tokens),
        usage_tokens,
        trailing_tokens,
        last_usage_index: Some(usage_idx),
    }
}

/// 估算投影后的上下文 Token 数；若最后一条 `usage` 之前/之后发生了更晚的 `context_edit` 或 `compaction`，
/// 自动作废旧 `usage` 并回退到纯消息估算（对照 `estimateProjectedContextTokens`）。
pub fn estimate_projected_context_tokens(
    projection: &SessionProjection,
    branch_entries: &[SessionEntry],
) -> ContextUsageEstimate {
    let estimate = estimate_context_tokens(&projection.messages);
    if let Some(last_usage_index) = estimate.last_usage_index {
        let mut projected_msg_idx = 0usize;
        let mut usage_entry_id: Option<&str> = None;
        for entry in &projection.entries {
            let next_msg_idx = projected_msg_idx + entry.messages.len();
            if last_usage_index < next_msg_idx {
                usage_entry_id = Some(entry.source_entry.id());
                break;
            }
            projected_msg_idx = next_msg_idx;
        }

        let usage_entry_index =
            usage_entry_id.and_then(|id| branch_entries.iter().position(|e| e.id() == id));
        let latest_invalidating_index = branch_entries.iter().rposition(|e| {
            matches!(
                e,
                SessionEntry::ContextEdit(_) | SessionEntry::Compaction(_)
            )
        });

        let valid = match (usage_entry_index, latest_invalidating_index) {
            (Some(u_idx), Some(inv_idx)) => u_idx > inv_idx,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if valid {
            return estimate;
        }
    }

    let current_system = get_agent_current_system_message(&projection.messages);
    let mut tokens = current_system
        .as_ref()
        .map_or(0, estimate_system_message_tokens);
    for msg in &projection.messages {
        if msg.role() != "system" {
            tokens = tokens.saturating_add(estimate_tokens(msg));
        }
    }
    ContextUsageEstimate {
        tokens,
        usage_tokens: 0,
        trailing_tokens: tokens,
        last_usage_index: None,
    }
}

pub fn should_compact(
    context_tokens: u64,
    context_window: u64,
    settings: &CompactionSettings,
) -> bool {
    if !settings.enabled || context_window == 0 {
        return false;
    }
    context_tokens > context_window.saturating_sub(settings.reserve_tokens)
}

// =============================================================================
// 3. Cut Point Detection & Split-Turn Handling
// =============================================================================

fn is_cut_point_message(message: &AgentMessage) -> bool {
    matches!(
        message.role(),
        "user" | "assistant" | "bashExecution" | "custom" | "branchSummary" | "compactionSummary"
    )
}

fn is_turn_start_message(message: &AgentMessage) -> bool {
    matches!(
        message.role(),
        "user" | "bashExecution" | "custom" | "branchSummary" | "compactionSummary"
    )
}

fn is_turn_start_entry(entry: &SessionEntry) -> bool {
    if matches!(entry, SessionEntry::Compaction(_)) {
        return false;
    }
    session_entry_to_context_messages(entry)
        .iter()
        .any(is_turn_start_message)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CutPointResult {
    pub first_kept_entry_index: usize,
    pub turn_start_index: Option<usize>,
    pub is_split_turn: bool,
}

pub fn find_turn_start_index(
    entries: &[SessionEntry],
    entry_index: usize,
    start_index: usize,
) -> Option<usize> {
    if entry_index < start_index || entries.is_empty() {
        return None;
    }
    let upper = entry_index.min(entries.len() - 1);
    (start_index..=upper)
        .rev()
        .find(|&i| is_turn_start_entry(&entries[i]))
}

pub fn find_cut_point(
    entries: &[SessionEntry],
    start_index: usize,
    end_index: usize,
    keep_recent_tokens: u64,
) -> CutPointResult {
    let end = end_index.min(entries.len());
    let mut cut_points = Vec::new();
    for (i, entry) in entries.iter().enumerate().take(end).skip(start_index) {
        if matches!(entry, SessionEntry::Compaction(_)) {
            continue;
        }
        if session_entry_to_context_messages(entry)
            .iter()
            .any(is_cut_point_message)
        {
            cut_points.push(i);
        }
    }

    if cut_points.is_empty() {
        return CutPointResult {
            first_kept_entry_index: start_index,
            turn_start_index: None,
            is_split_turn: false,
        };
    }

    let mut accumulated_tokens = 0u64;
    let mut cut_index = cut_points[0];

    for i in (start_index..end).rev() {
        let entry = &entries[i];
        let msg_tokens: u64 = session_entry_to_context_messages(entry)
            .iter()
            .map(estimate_tokens)
            .sum();
        if msg_tokens == 0 {
            continue;
        }
        accumulated_tokens = accumulated_tokens.saturating_add(msg_tokens);
        if accumulated_tokens >= keep_recent_tokens {
            cut_index = cut_points
                .iter()
                .copied()
                .find(|&c| c >= i)
                .unwrap_or(*cut_points.last().expect("cut_points non-empty"));
            break;
        }
    }

    while cut_index > start_index {
        let prev = &entries[cut_index - 1];
        if matches!(prev, SessionEntry::Compaction(_))
            || !session_entry_to_context_messages(prev).is_empty()
        {
            break;
        }
        cut_index -= 1;
    }

    let starts_turn = is_turn_start_entry(&entries[cut_index]);
    let turn_start_index = if starts_turn {
        None
    } else {
        find_turn_start_index(entries, cut_index, start_index)
    };

    CutPointResult {
        first_kept_entry_index: cut_index,
        turn_start_index,
        is_split_turn: !starts_turn && turn_start_index.is_some(),
    }
}

fn is_projected_turn_start(entry: &ProjectedSessionEntry) -> bool {
    if matches!(entry.source_entry, SessionEntry::Compaction(_)) {
        return false;
    }
    entry.messages.iter().any(is_turn_start_message)
}

fn find_projected_turn_start_index(
    entries: &[ProjectedSessionEntry],
    entry_index: usize,
    start_index: usize,
) -> Option<usize> {
    if entry_index < start_index || entries.is_empty() {
        return None;
    }
    let upper = entry_index.min(entries.len() - 1);
    (start_index..=upper)
        .rev()
        .find(|&i| is_projected_turn_start(&entries[i]))
}

pub fn find_projected_cut_point(
    entries: &[ProjectedSessionEntry],
    start_index: usize,
    end_index: usize,
    keep_recent_tokens: u64,
) -> CutPointResult {
    let end = end_index.min(entries.len());
    let mut cut_points = Vec::new();
    for (i, entry) in entries.iter().enumerate().take(end).skip(start_index) {
        if !matches!(entry.source_entry, SessionEntry::Compaction(_))
            && entry.messages.iter().any(is_cut_point_message)
        {
            cut_points.push(i);
        }
    }

    if cut_points.is_empty() {
        return CutPointResult {
            first_kept_entry_index: start_index,
            turn_start_index: None,
            is_split_turn: false,
        };
    }

    let mut accumulated_tokens = 0u64;
    let mut exceeded_budget = false;
    let mut cut_index = cut_points[0];

    for i in (start_index..end).rev() {
        let msg_tokens: u64 = entries[i].messages.iter().map(estimate_tokens).sum();
        if msg_tokens == 0 {
            continue;
        }
        accumulated_tokens = accumulated_tokens.saturating_add(msg_tokens);
        if accumulated_tokens >= keep_recent_tokens {
            exceeded_budget = true;
            cut_index = cut_points
                .iter()
                .copied()
                .find(|&c| c >= i)
                .unwrap_or(*cut_points.last().expect("cut_points non-empty"));
            break;
        }
    }

    // 处理被 context_edit(null) 隐去的失败恢复尝试后缀（isRecoveryOmissionSuffix）
    let suffix = if cut_index + 1 < end {
        &entries[cut_index + 1..end]
    } else {
        &[]
    };
    let is_intrinsically_visible = |e: &ProjectedSessionEntry| -> bool {
        !matches!(e.source_entry, SessionEntry::ContextEdit(_))
            && !session_entry_to_context_messages(&e.source_entry).is_empty()
    };
    let is_omitted = |e: &ProjectedSessionEntry| -> bool {
        is_intrinsically_visible(e) && e.messages.is_empty()
    };
    let omitted_suffix_ids: BTreeSet<String> = suffix
        .iter()
        .filter(|e| is_omitted(e))
        .map(|e| e.source_entry.id().to_owned())
        .collect();
    let has_external_replacement = suffix.iter().any(|e| {
        matches!(
            &e.source_entry,
            SessionEntry::ContextEdit(ce)
                if ce.replacement.is_some() && !omitted_suffix_ids.contains(&ce.target_id)
        )
    });
    let is_recovery_omission_suffix = exceeded_budget
        && !has_external_replacement
        && suffix.iter().any(|e| {
            matches!(
                &e.source_entry,
                SessionEntry::Message(m) if m.message.role() == "assistant"
            ) && is_omitted(e)
        })
        && suffix.iter().all(|e| {
            !matches!(e.source_entry, SessionEntry::Compaction(_))
                && (!is_intrinsically_visible(e) || is_omitted(e))
        });

    if is_recovery_omission_suffix && cut_index + 1 < end {
        cut_index += 1;
    }

    while cut_index > start_index {
        let prev = &entries[cut_index - 1];
        if matches!(prev.source_entry, SessionEntry::Compaction(_)) || !prev.messages.is_empty() {
            break;
        }
        cut_index -= 1;
    }

    let starts_turn = is_projected_turn_start(&entries[cut_index]);
    let turn_start_index = if starts_turn {
        None
    } else {
        find_projected_turn_start_index(entries, cut_index, start_index)
    };

    CutPointResult {
        first_kept_entry_index: cut_index,
        turn_start_index,
        is_split_turn: !starts_turn && turn_start_index.is_some(),
    }
}

// =============================================================================
// 4. Compaction Preparation & Summarization Execution
// =============================================================================

#[derive(Debug, Clone)]
pub struct CompactionPreparation {
    pub first_kept_entry_id: String,
    pub messages_to_summarize: Vec<AgentMessage>,
    pub turn_prefix_messages: Vec<AgentMessage>,
    pub is_split_turn: bool,
    pub tokens_before: u64,
    pub previous_summary: Option<String>,
    pub file_ops: FileOperations,
    pub settings: CompactionSettings,
}

fn extract_file_operations(
    messages: &[AgentMessage],
    entries: &[SessionEntry],
    prev_compaction_index: Option<usize>,
) -> FileOperations {
    let mut file_ops = create_file_ops();

    if let Some(idx) = prev_compaction_index
        && let Some(SessionEntry::Compaction(prev_comp)) = entries.get(idx)
        && prev_comp.from_hook != Some(true)
        && let Some(details) = &prev_comp.details
        && let Ok(parsed) = serde_json::from_value::<CompactionDetails>(details.clone())
    {
        for f in parsed.read_files {
            file_ops.read.insert(f);
        }
        for f in parsed.modified_files {
            file_ops.edited.insert(f);
        }
    }

    for msg in messages {
        extract_file_ops_from_message(msg, &mut file_ops);
    }

    file_ops
}

fn get_messages_from_projected_entry_for_compaction(
    entry: &ProjectedSessionEntry,
) -> Vec<AgentMessage> {
    if matches!(entry.source_entry, SessionEntry::Compaction(_)) {
        return Vec::new();
    }
    entry
        .messages
        .iter()
        .filter(|m| m.role() != "system")
        .cloned()
        .collect()
}

/// 根据会话分支路径与压缩设置计算压缩切点与待总结消息（对照 `prepareCompaction`）。
pub fn prepare_compaction(
    path_entries: &[SessionEntry],
    settings: CompactionSettings,
) -> Option<CompactionPreparation> {
    if matches!(path_entries.last(), Some(SessionEntry::Compaction(_))) {
        return None;
    }

    let projection = build_session_projection(path_entries, None, None);
    let projected_entries = &projection.entries;
    let source_entries: Vec<SessionEntry> = projected_entries
        .iter()
        .map(|e| e.source_entry.clone())
        .collect();

    let prev_compaction_index = projected_entries.iter().position(|e| {
        matches!(e.source_entry, SessionEntry::Compaction(_)) && !e.messages.is_empty()
    });

    let mut previous_summary: Option<String> = None;
    let mut boundary_start = 0usize;
    if let Some(idx) = prev_compaction_index
        && let SessionEntry::Compaction(comp) = &projected_entries[idx].source_entry
    {
        previous_summary = Some(comp.summary.clone());
        boundary_start = idx + 1;
    }

    let boundary_end = projected_entries.len();
    let tokens_before = estimate_projected_context_tokens(&projection, path_entries).tokens;
    let cut_point = find_projected_cut_point(
        projected_entries,
        boundary_start,
        boundary_end,
        settings.keep_recent_tokens,
    );

    let first_kept_entry = projected_entries
        .get(cut_point.first_kept_entry_index)
        .map(|e| &e.source_entry)?;
    if first_kept_entry.id().is_empty() {
        return None;
    }
    let first_kept_entry_id = first_kept_entry.id().to_owned();

    let history_end = if cut_point.is_split_turn {
        cut_point
            .turn_start_index
            .unwrap_or(cut_point.first_kept_entry_index)
    } else {
        cut_point.first_kept_entry_index
    };

    let messages_to_summarize: Vec<AgentMessage> = projected_entries[boundary_start..history_end]
        .iter()
        .flat_map(get_messages_from_projected_entry_for_compaction)
        .collect();

    let turn_prefix_messages: Vec<AgentMessage> = if cut_point.is_split_turn {
        let ts_idx = cut_point
            .turn_start_index
            .unwrap_or(cut_point.first_kept_entry_index);
        projected_entries[ts_idx..cut_point.first_kept_entry_index]
            .iter()
            .flat_map(get_messages_from_projected_entry_for_compaction)
            .collect()
    } else {
        Vec::new()
    };

    if messages_to_summarize.is_empty() && turn_prefix_messages.is_empty() {
        return None;
    }

    let mut file_ops = extract_file_operations(
        &messages_to_summarize,
        &source_entries,
        prev_compaction_index,
    );
    if cut_point.is_split_turn {
        for msg in &turn_prefix_messages {
            extract_file_ops_from_message(msg, &mut file_ops);
        }
    }

    Some(CompactionPreparation {
        first_kept_entry_id,
        messages_to_summarize,
        turn_prefix_messages,
        is_split_turn: cut_point.is_split_turn,
        tokens_before,
        previous_summary,
        file_ops,
        settings,
    })
}

/// 面向手动压缩（`/compact`）的自适应预算准备：若默认 `keep_recent_tokens` 覆盖了全部消息导致无需切分，
/// 则在不修改全局设置的前提下从当前非系统消息估算 Token 的一半开始逐步折半尝试切分。
pub fn prepare_compaction_with_adaptive_budget(
    path_entries: &[SessionEntry],
    settings: CompactionSettings,
) -> Option<CompactionPreparation> {
    if let Some(prep) = prepare_compaction(path_entries, settings) {
        return Some(prep);
    }

    let projection = build_session_projection(path_entries, None, None);
    let non_system_tokens: u64 = projection
        .messages
        .iter()
        .filter(|m| m.role() != "system")
        .map(estimate_tokens)
        .sum();
    if non_system_tokens <= 1 {
        return None;
    }

    let mut candidate_keep = settings
        .keep_recent_tokens
        .min(non_system_tokens / 2)
        .max(1);
    loop {
        let mut try_settings = settings;
        try_settings.keep_recent_tokens = candidate_keep;
        if let Some(prep) = prepare_compaction(path_entries, try_settings) {
            return Some(prep);
        }
        if candidate_keep <= 1 {
            break;
        }
        candidate_keep /= 2;
    }
    None
}

/// 校验总结响应是否可安全作为检查点保存（`Error` 或 `Length` 截断均视为失败，对照 `getSummarizationFailure`）。
pub fn get_summarization_failure(response: &AssistantMessage, label: &str) -> Option<String> {
    if response.stop_reason == StopReason::Error {
        let err = response
            .error_message
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown error");
        return Some(format!("{label} failed: {err}"));
    }
    if response.stop_reason == StopReason::Length {
        return Some(format!(
            "{label} failed: generation hit the token cap and the summary is incomplete"
        ));
    }
    None
}

pub fn build_summarization_context(prompt_text: &str) -> TranscriptContext {
    normalize_context(&Context {
        system_prompt: Some(SUMMARIZATION_SYSTEM_PROMPT.to_owned()),
        messages: vec![Message::User(UserMessage {
            content: UserContent::Blocks(vec![UserContentBlock::Text(TextContent::new(
                prompt_text,
            ))]),
            timestamp: now_ms(),
        })],
        tools: None,
    })
}

/// 共享的总结生成入口：强制 `cache_retention: CacheRetention::None`，分配路由 `session_id` 并包裹 `retry_assistant_call`。
pub async fn complete_summarization(
    model: &Model,
    context: TranscriptContext,
    mut options: SimpleStreamOptions,
    stream_fn: Option<&AgentStreamFn>,
    retry: Option<&RetryPolicy>,
    callbacks: Option<&RetryCallbacks>,
) -> AssistantMessage {
    if model.provider == "pi-unconfigured" || model.api == "pi-unconfigured" {
        return pi_agent::create_error_assistant_message(
            model,
            "No models available for summarization",
            false,
        );
    }
    options.base.cache_retention = Some(CacheRetention::None);
    if options.base.session_id.is_none() {
        options.base.session_id = Some(uuid_v7());
    }
    let cancel_token = options.base.cancel_token.clone();

    retry_assistant_call(
        || {
            let model = model.clone();
            let context = context.clone();
            let options = options.clone();
            let s_fn = stream_fn.cloned();
            async move {
                if let Some(f) = s_fn {
                    f(model, context, options).await.result().await
                } else {
                    pi_agent::create_error_assistant_message(
                        &model,
                        "No stream_fn provided for summarization",
                        false,
                    )
                }
            }
        },
        retry,
        cancel_token,
        callbacks,
    )
    .await
}

#[derive(Clone, Default)]
pub struct SummarizationCallOptions {
    pub api_key: Option<String>,
    pub headers: Option<ProviderHeaders>,
    pub cancel_token: Option<CancellationToken>,
    pub custom_instructions: Option<String>,
    pub thinking_level: Option<ThinkingLevel>,
    pub stream_fn: Option<AgentStreamFn>,
    pub retry: Option<RetryPolicy>,
    pub callbacks: Option<RetryCallbacks>,
    pub session_id: Option<String>,
    pub block_images: bool,
}

fn create_simple_stream_options(
    model: &Model,
    opts: &SummarizationCallOptions,
) -> SimpleStreamOptions {
    let reasoning = if model.reasoning {
        opts.thinking_level
    } else {
        None
    };
    SimpleStreamOptions {
        base: StreamOptions {
            cancel_token: opts.cancel_token.clone(),
            api_key: opts.api_key.clone(),
            headers: opts.headers.clone(),
            session_id: opts.session_id.clone(),
            reasoning_effort: reasoning,
            ..StreamOptions::default()
        },
        reasoning,
        ..SimpleStreamOptions::default()
    }
}

pub async fn generate_summary_with_usage(
    current_messages: &[AgentMessage],
    model: &Model,
    previous_summary: Option<&str>,
    opts: &SummarizationCallOptions,
) -> Result<(String, Usage), String> {
    let mut base_prompt = if previous_summary.is_some() {
        UPDATE_SUMMARIZATION_PROMPT.to_owned()
    } else {
        SUMMARIZATION_PROMPT.to_owned()
    };
    if let Some(custom) = opts.custom_instructions.as_deref()
        && !custom.trim().is_empty()
    {
        base_prompt.push_str(&format!("\n\nAdditional focus: {custom}"));
    }

    let llm_messages = convert_to_llm_with_options(current_messages, opts.block_images);
    let conversation_text = serialize_conversation(&llm_messages);

    let mut prompt_text = format!("<conversation>\n{conversation_text}\n</conversation>\n\n");
    if let Some(prev) = previous_summary {
        prompt_text.push_str(&format!(
            "<previous-summary>\n{prev}\n</previous-summary>\n\n"
        ));
    }
    prompt_text.push_str(&base_prompt);

    let stream_opts = create_simple_stream_options(model, opts);
    let response = complete_summarization(
        model,
        build_summarization_context(&prompt_text),
        stream_opts,
        opts.stream_fn.as_ref(),
        opts.retry.as_ref(),
        opts.callbacks.as_ref(),
    )
    .await;

    if response.stop_reason == StopReason::Aborted {
        return Err("Compaction cancelled".to_owned());
    }
    if let Some(failure) = get_summarization_failure(&response, "Summarization") {
        return Err(failure);
    }
    if response
        .content
        .iter()
        .any(|b| matches!(b, ContentBlock::ToolCall(_)))
    {
        return Err("Summarization attempted to call a tool".to_owned());
    }

    Ok((response.text(), response.usage))
}

async fn generate_turn_prefix_summary(
    messages: &[AgentMessage],
    model: &Model,
    opts: &SummarizationCallOptions,
) -> Result<(String, Usage), String> {
    let llm_messages = convert_to_llm_with_options(messages, opts.block_images);
    let conversation_text = serialize_conversation(&llm_messages);
    let mut prompt_text = format!(
        "# Conversation\n{conversation_text}\n\n# Instructions\n{TURN_PREFIX_SUMMARIZATION_PROMPT}"
    );
    if let Some(custom) = opts.custom_instructions.as_deref()
        && !custom.trim().is_empty()
    {
        prompt_text.push_str(&format!("\n\nAdditional focus: {custom}"));
    }

    let stream_opts = create_simple_stream_options(model, opts);
    let response = complete_summarization(
        model,
        build_summarization_context(&prompt_text),
        stream_opts,
        opts.stream_fn.as_ref(),
        opts.retry.as_ref(),
        opts.callbacks.as_ref(),
    )
    .await;

    if response.stop_reason == StopReason::Aborted {
        return Err("Compaction cancelled".to_owned());
    }
    if let Some(failure) = get_summarization_failure(&response, "Turn prefix summarization") {
        return Err(failure);
    }
    if response
        .content
        .iter()
        .any(|b| matches!(b, ContentBlock::ToolCall(_)))
    {
        return Err("Turn prefix summarization attempted to call a tool".to_owned());
    }

    Ok((response.text(), response.usage))
}

/// 根据 `CompactionPreparation` 生成完整的上下文压缩总结（含分裂轮次双总结拼接与累积文件操作列表，对照 `compact`）。
pub async fn compact(
    preparation: &CompactionPreparation,
    model: &Model,
    opts: &SummarizationCallOptions,
) -> Result<CompactionResult, String> {
    if preparation.first_kept_entry_id.is_empty() {
        return Err("First kept entry has no UUID - session may need migration".to_owned());
    }

    let (mut summary, summary_usage) = if preparation.is_split_turn
        && !preparation.turn_prefix_messages.is_empty()
    {
        let mut history_text = preparation
            .previous_summary
            .clone()
            .unwrap_or_else(|| "No prior history.".to_owned());
        let mut history_usage: Option<Usage> = None;

        if !preparation.messages_to_summarize.is_empty() {
            let (h_text, h_usage) = generate_summary_with_usage(
                &preparation.messages_to_summarize,
                model,
                preparation.previous_summary.as_deref(),
                opts,
            )
            .await?;
            history_text = h_text;
            history_usage = Some(h_usage);
        }

        let (tp_text, tp_usage) =
            generate_turn_prefix_summary(&preparation.turn_prefix_messages, model, opts).await?;
        let merged_text =
            format!("{history_text}\n\n---\n\n**Turn Context (split turn):**\n\n{tp_text}");
        let merged_usage = match history_usage {
            Some(hu) => combine_usage(&hu, &tp_usage),
            None => tp_usage,
        };
        (merged_text, merged_usage)
    } else {
        generate_summary_with_usage(
            &preparation.messages_to_summarize,
            model,
            preparation.previous_summary.as_deref(),
            opts,
        )
        .await?
    };

    let (read_files, modified_files) = compute_file_lists(&preparation.file_ops);
    summary.push_str(&format_file_operations(&read_files, &modified_files));

    let details = serde_json::to_value(CompactionDetails {
        read_files,
        modified_files,
    })
    .ok();

    Ok(CompactionResult {
        summary,
        first_kept_entry_id: preparation.first_kept_entry_id.clone(),
        tokens_before: preparation.tokens_before,
        estimated_tokens_after: None,
        usage: Some(summary_usage),
        details,
    })
}

#[cfg(test)]
mod live_context_tests {
    use super::*;
    use crate::session_manager::SessionManager;

    #[test]
    fn live_context_usage_estimates_immediately_after_compaction_and_adds_streaming_delta() {
        let mut manager = SessionManager::in_memory("/tmp".to_owned(), None, None).unwrap();
        let u1 = manager
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Text("a".repeat(400)),
                timestamp: 1,
            }))
            .unwrap();
        let _c1 = manager
            .append_compaction(
                "Summary of previous conversation context for live estimation.".repeat(4),
                Some(u1),
                5_000,
                None,
                None,
                None,
            )
            .unwrap();
        let branch = manager.get_branch(None);
        let projection = manager.build_session_projection();

        // Upstream contract remains None right after compaction.
        let strict = context_usage_for_branch(&projection, &branch, 100_000).unwrap();
        assert!(strict.tokens.is_none());

        // Live monitor reports immediate heuristic estimate + compactionSummary breakdown + streaming delta.
        let live = live_context_usage_for_branch(&projection, &branch, 100_000, 125).unwrap();
        assert_eq!(live.source, ContextUsageSource::Estimated);
        assert!(live.tokens > 125);
        assert!(live.breakdown.compaction_summary > 0);
        assert_eq!(live.streaming_delta_tokens, 125);
        assert_eq!(live.breakdown.streaming_delta, 125);
        assert!((live.percent - (live.tokens as f64 / 100_000.0) * 100.0).abs() < 1e-9);
    }

    #[test]
    fn zero_usage_steered_assistant_preserves_prior_exact_usage_baseline() {
        let mut manager = SessionManager::in_memory("/tmp".to_owned(), None, None).unwrap();
        let _ = manager
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Text("first prompt".into()),
                timestamp: 1,
            }))
            .unwrap();
        let mut completed = AssistantMessage {
            content: vec![ContentBlock::Text(TextContent::new("first answer"))],
            api: "openai-responses".into(),
            provider: "openai".into(),
            model: "gpt-5".into(),
            response_id: None,
            response_model: None,
            usage: Usage {
                input: 19_500,
                output: 500,
                total_tokens: 20_000,
                ..Usage::default()
            },
            stop_reason: StopReason::Stop,
            raw_stop_reason: None,
            error_message: None,
            thinking_level: None,
            deferred: None,
            steered: None,
            timestamp: 2,
            ..AssistantMessage::new_pending(&pi_ai::Model {
                id: "gpt-5".into(),
                name: "gpt-5".into(),
                model_type: None,
                api: "openai-responses".into(),
                provider: "openai".into(),
                base_url: "https://api.openai.com/v1".into(),
                reasoning: false,
                thinking_level_map: None,
                input: vec![],
                input_limits: None,
                cost: pi_ai::ModelCost::default(),
                prompt_cache: None,
                context_window: 200_000,
                max_tokens: 16_384,
                sampling_params: None,
                sampling_params_by_thinking_level: None,
                headers: None,
                compat: None,
                rank: None,
                label: None,
            })
        };
        let _ = manager
            .append_message(AgentMessage::Assistant(completed.clone()))
            .unwrap();
        let _ = manager
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Text("x".repeat(400)),
                timestamp: 3,
            }))
            .unwrap();
        completed.content = vec![ContentBlock::Text(TextContent::new("y".repeat(200)))];
        completed.usage = Usage::default();
        completed.steered = Some(true);
        completed.timestamp = 4;
        let _ = manager
            .append_message(AgentMessage::Assistant(completed))
            .unwrap();
        let _ = manager
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Text("z".repeat(200)),
                timestamp: 5,
            }))
            .unwrap();

        let branch = manager.get_branch(None);
        let projection = manager.build_session_projection();
        let est = estimate_projected_context_tokens(&projection, &branch);
        assert_eq!(
            est.usage_tokens, 20_000,
            "zero-usage steered assistant must keep previous exact usage anchor"
        );
        assert_eq!(est.trailing_tokens, 200);
        assert_eq!(est.tokens, 20_200);

        let live = live_context_usage_for_branch(&projection, &branch, 200_000, 0).unwrap();
        assert_eq!(live.source, ContextUsageSource::Hybrid);
        assert_eq!(live.tokens, 20_200);
    }

    #[test]
    fn compute_context_breakdown_splits_all_eight_categories_and_image_env_context() {
        let mut manager = SessionManager::in_memory("/tmp".to_owned(), None, None).unwrap();
        let mut sections = std::collections::BTreeMap::new();
        sections.insert("preamble".to_owned(), Some("p".repeat(400)));
        sections.insert("skills".to_owned(), Some("<skills>s</skills>".repeat(20)));
        sections.insert("cwd".to_owned(), Some("<cwd>/tmp</cwd>".to_owned()));
        let sys_msg = pi_ai::SystemMessage {
            content: SystemContent::Text(String::new()),
            sections: Some(sections),
            tools_added: Some(vec![pi_ai::Tool {
                name: "disk".to_owned(),
                description: "inspect disks".to_owned(),
                parameters: serde_json::json!({"type":"object"}),
                constrained_sampling: None,
            }]),
            tools_removed: None,
            timestamp: 1,
        };
        let _ = manager
            .append_message(AgentMessage::System(sys_msg))
            .unwrap();
        let _ = manager
            .append_custom_message_entry(
                "cst-env-snapshot",
                "[运行环境快照] Win11 24H2".to_owned(),
                true,
                None,
            )
            .unwrap();
        let _ = manager
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Text(
                    "<skill name=\"disk\" location=\"app/skills/disk/SKILL.md\">\nDisk skill body\n</skill>\n\n帮我看 C 盘".to_owned(),
                ),
                timestamp: 10,
            }))
            .unwrap();
        let img_user_id = manager
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Blocks(vec![
                    UserContentBlock::text("看图"),
                    UserContentBlock::Image(pi_ai::ImageContent {
                        mime_type: "image/png".to_owned(),
                        data: "AAAA".to_owned(),
                    }),
                ]),
                timestamp: 20,
            }))
            .unwrap();
        let _ = manager
            .append_custom_entry(
                "cst-image-env-context",
                Some(serde_json::json!({
                    "userEntryId": img_user_id,
                    "messageTimestamp": 20,
                    "images": [{
                        "imageIndex": 0,
                        "imageSha256": "deadbeef",
                        "envContext": {
                            "summaryText": "前台窗口：任务管理器 | 进程：Taskmgr.exe (PID 1234)"
                        }
                    }]
                })),
            )
            .unwrap();

        let mut args_skill = serde_json::Map::new();
        args_skill.insert(
            "path".to_owned(),
            serde_json::json!("E:\\kit\\app\\skills\\event-log\\SKILL.md"),
        );
        let mut args_disk = serde_json::Map::new();
        args_disk.insert("scope".to_owned(), serde_json::json!("volumes"));
        let assistant = pi_ai::faux::faux_assistant_message(
            vec![
                ContentBlock::Thinking(pi_ai::ThinkingContent::new("t".repeat(120))),
                ContentBlock::Text(TextContent::new("正在读取")),
                ContentBlock::ToolCall(pi_ai::ToolCall {
                    id: "tc-skill".to_owned(),
                    namespace: None,
                    name: "read".to_owned(),
                    arguments: args_skill,
                    arguments_error: None,
                    thought_signature: None,
                }),
                ContentBlock::ToolCall(pi_ai::ToolCall {
                    id: "tc-disk".to_owned(),
                    namespace: None,
                    name: "disk".to_owned(),
                    arguments: args_disk,
                    arguments_error: None,
                    thought_signature: None,
                }),
            ],
            Some(StopReason::ToolUse),
        );
        let _ = manager
            .append_message(AgentMessage::Assistant(assistant))
            .unwrap();
        let _ = manager
            .append_message(AgentMessage::ToolResult(pi_ai::ToolResultMessage {
                tool_call_id: "tc-skill".to_owned(),
                tool_name: "read".to_owned(),
                content: vec![UserContentBlock::text("s".repeat(200))],
                details: None,
                usage: None,
                nested_calls: None,
                is_error: false,
                timestamp: 30,
                duration_ms: Some(4),
            }))
            .unwrap();
        let _ = manager
            .append_message(AgentMessage::ToolResult(pi_ai::ToolResultMessage {
                tool_call_id: "tc-disk".to_owned(),
                tool_name: "disk".to_owned(),
                content: vec![UserContentBlock::text("d".repeat(300))],
                details: None,
                usage: None,
                nested_calls: None,
                is_error: false,
                timestamp: 31,
                duration_ms: Some(12),
            }))
            .unwrap();

        let branch = manager.get_branch(None);
        let projection = manager.build_session_projection();
        let breakdown = compute_context_breakdown(&projection.messages, &branch, 0);
        assert!(breakdown.system > 0);
        assert!(breakdown.tool_definitions > 0);
        assert!(breakdown.messages > 0);
        assert!(breakdown.thinking > 0);
        assert!(breakdown.tool_calls > 0);
        assert!(breakdown.tool_results > 0);
        assert!(
            breakdown.skills > 50,
            "both <skill> and read SKILL.md must enter skills"
        );
        assert!(
            breakdown.hooks > 20,
            "env snapshot + cst-image-env-context must enter hooks"
        );

        // Expanded in-memory fence must not double-count cst-image-env-context.
        let mut expanded_msgs = projection.messages.clone();
        for msg in &mut expanded_msgs {
            if let AgentMessage::User(u) = msg
                && u.timestamp == 20
                && let UserContent::Blocks(blocks) = &mut u.content
            {
                blocks.push(UserContentBlock::text(
                    "[附图环境信息]\n前台窗口：任务管理器 | 进程：Taskmgr.exe (PID 1234)",
                ));
            }
        }
        let breakdown_expanded = compute_context_breakdown(&expanded_msgs, &branch, 0);
        assert_eq!(breakdown.hooks, breakdown_expanded.hooks);
    }

    #[test]
    fn append_compaction_with_metrics_populates_tokens_after_and_duration_ms() {
        let mut manager = SessionManager::in_memory("/tmp".to_owned(), None, None).unwrap();
        let u1 = manager
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Text("x".repeat(800)),
                timestamp: 1,
            }))
            .unwrap();
        let comp_id = manager
            .append_compaction_with_metrics(
                "compressed summary",
                Some(u1),
                12_000,
                None,
                Some(345),
                Some("threshold".to_owned()),
                None,
                Some(false),
                None,
            )
            .unwrap();
        let Some(SessionEntry::Compaction(saved)) = manager.get_entry(&comp_id) else {
            panic!("expected compaction entry");
        };
        assert_eq!(saved.tokens_before, 12_000);
        assert!(saved.tokens_after.is_some_and(|v| v > 0));
        assert_eq!(saved.duration_ms, Some(345));
        assert_eq!(saved.trigger.as_deref(), Some("threshold"));
        // Non-app/skills SKILL.md path must not be classified as a skill read.
        assert_eq!(
            extract_skill_name_from_read_path("E:\\project\\skills\\demo\\SKILL.md"),
            None
        );
        assert_eq!(
            extract_skill_name_from_read_path("E:\\kit\\app\\skills\\disk\\SKILL.md").as_deref(),
            Some("disk")
        );
        // R1-P2-02: reject dot-segments and foreign app/skills directories when root is known.
        assert_eq!(
            extract_skill_name_from_read_path("E:\\kit\\app\\skills\\..\\SKILL.md"),
            None
        );
        assert_eq!(
            extract_skill_name_from_read_path("E:\\kit\\app\\skills\\.\\disk\\SKILL.md"),
            None
        );
        let root = std::path::Path::new("E:\\kit\\app\\skills");
        let kit_cwd = std::path::Path::new("E:\\kit");
        let other_cwd = std::path::Path::new("E:\\other-project");
        assert_eq!(
            extract_skill_name_under_root(
                "E:\\kit\\app\\skills\\disk\\SKILL.md",
                Some(root),
                Some(other_cwd)
            )
            .as_deref(),
            Some("disk")
        );
        // Same 4-segment relative path resolves ONLY when cwd is the kit root, NOT another project or unknown cwd.
        assert_eq!(
            extract_skill_name_under_root("app/skills/disk/SKILL.md", Some(root), Some(kit_cwd))
                .as_deref(),
            Some("disk")
        );
        assert_eq!(
            extract_skill_name_under_root("app/skills/disk/SKILL.md", Some(root), Some(other_cwd)),
            None
        );
        assert_eq!(
            extract_skill_name_under_root("app/skills/disk/SKILL.md", Some(root), None),
            None
        );
        assert_eq!(
            extract_skill_name_under_root(
                "E:\\other\\app\\skills\\disk\\SKILL.md",
                Some(root),
                Some(kit_cwd)
            ),
            None
        );
        // details.path canonical absolute path takes precedence over relative call path.
        assert_eq!(
            resolve_skill_name_for_read(
                Some("E:\\other-project\\app\\skills\\disk\\SKILL.md"),
                Some("app/skills/disk/SKILL.md"),
                Some(root),
                Some(kit_cwd),
            ),
            None
        );
        assert_eq!(
            resolve_skill_name_for_read(
                Some("E:\\kit\\app\\skills\\disk\\SKILL.md"),
                Some("app/skills/disk/SKILL.md"),
                Some(root),
                Some(other_cwd),
            )
            .as_deref(),
            Some("disk")
        );
    }

    #[test]
    fn compute_context_breakdown_with_options_respects_empty_hook_map_and_skills_root() {
        let mut manager = SessionManager::in_memory("/tmp".to_owned(), None, None).unwrap();
        let u_id = manager
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Blocks(vec![
                    UserContentBlock::text("check image"),
                    UserContentBlock::Image(pi_ai::ImageContent {
                        data: "AAAA".to_owned(),
                        mime_type: "image/png".to_owned(),
                    }),
                ]),
                timestamp: 50,
            }))
            .unwrap();
        // Attach an env context entry for slot 0 (e.g. from an earlier replaced image whose hash no longer matches).
        manager
            .append_custom_entry(
                "cst-image-env-context",
                Some(serde_json::json!({
                    "userEntryId": u_id,
                    "images": [{
                        "imageIndex": 0,
                        "imageSha256": "deadbeef",
                        "envContext": { "summaryText": "Stale screenshot summary that was NOT injected" }
                    }]
                })),
            )
            .unwrap();
        // Read a foreign app/skills SKILL.md outside the kit skills root.
        let mut read_args = serde_json::Map::new();
        read_args.insert(
            "path".to_owned(),
            serde_json::Value::String("E:\\other-repo\\app\\skills\\demo\\SKILL.md".to_owned()),
        );
        let assistant_msg: pi_ai::AssistantMessage = serde_json::from_value(serde_json::json!({
            "role": "assistant",
            "content": [{
                "type": "toolCall",
                "id": "tc-foreign",
                "name": "read",
                "arguments": read_args
            }],
            "api": "openai-completions",
            "provider": "cstoa",
            "model": "k3-256k",
            "usage": {
                "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
                "cost": { "input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0, "total": 0.0 }
            },
            "stopReason": "toolUse",
            "timestamp": 51
        }))
        .unwrap();
        manager
            .append_message(AgentMessage::Assistant(assistant_msg))
            .unwrap();
        manager
            .append_message(AgentMessage::ToolResult(pi_ai::ToolResultMessage {
                tool_call_id: "tc-foreign".to_owned(),
                tool_name: "read".to_owned(),
                content: vec![UserContentBlock::text("s".repeat(400))],
                details: None,
                usage: None,
                nested_calls: None,
                is_error: false,
                timestamp: 52,
                duration_ms: Some(5),
            }))
            .unwrap();

        let branch = manager.get_branch(None);
        let projection = manager.build_session_projection();
        let empty_hooks = HashMap::new();
        let skills_root = std::path::Path::new("E:\\kit\\app\\skills");
        let bd = compute_context_breakdown_with_options(
            &projection.messages,
            &branch,
            0,
            Some(&empty_hooks),
            Some(skills_root),
            Some(std::path::Path::new("E:\\other-repo")),
        );
        // With exact hook map empty (because hash did not match during expansion), hooks must be 0.
        assert_eq!(bd.hooks, 0);
        // Foreign app/skills read must go to tool_results, not skills.
        assert_eq!(bd.skills, 0);
        assert!(bd.tool_results >= 100);
    }
}
