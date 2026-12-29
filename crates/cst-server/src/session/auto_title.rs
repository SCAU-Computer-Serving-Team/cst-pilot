//! Session automatic naming & manual `AI 重命名` title generator.
//!
//! Responsibilities:
//! - Extracts clean plain-text conversation context from the active branch (Turn 1 for automatic
//!   trigger; recent 4 turns for manual `AI 重命名`), stripping thinking blocks, tool call arguments,
//!   tool results, bash/runbook custom entries, `<skill>` wrappers, and `[附图环境信息]` snapshots.
//! - Redacts sensitive credentials via `crate::aux_llm::redact_sensitive_text`.
//! - Computes CJK/fullwidth=2, ASCII/narrow=1 display width weights, validates `<= 24` units with
//!   at most 1 corrective retry, and safely truncates to `<= 21` units + `"..."` if retry still
//!   exceeds the limit.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pi_agent::AgentMessage;
use pi_ai::{ContentBlock, Model, StopReason, UserContent, UserContentBlock};
use pi_session::SessionEntry;
use tokio_util::sync::CancellationToken;

use crate::aux_llm::{
    AuxLlmError, AuxLlmExecutor, AuxLlmRequest, AuxModelTarget, collect_unavailable_providers,
    format_provider_display_name, map_thinking_for_aux, redact_sensitive_text, resolve_aux_model,
    resolve_provider_display_name, sanitize_error_text,
};
use crate::session::default_model_reference;
use crate::settings::AutoNamingSettingsStore;

/// Prompt guidance target: <= 10 CJK chars or <= 20 Latin chars proportionally.
pub const PROMPT_TARGET_WEIGHT: usize = 20;
/// Hard code validation ceiling: <= 12 CJK chars or <= 24 Latin chars proportionally.
pub const MAX_TITLE_WEIGHT: usize = 24;
/// Truncated body budget before appending `"..."` (3 width units), guaranteeing `<= 24`.
pub const TRUNCATED_BODY_MAX_WEIGHT: usize = 21;
/// Number of recent turns included for manual `AI 重命名`.
pub const MANUAL_RECENT_TURNS: usize = 4;
/// Total wall-clock budget for title generation (including at most 1 retry).
pub const AUTO_TITLE_TIMEOUT: Duration = Duration::from_secs(20);

const IMAGE_ENV_CONTEXT_FENCE_PREFIX: &str = "[附图环境信息]\n";
const MAX_USER_TURN_CHARS: usize = 500;
const MAX_ASSISTANT_TURN_CHARS: usize = 600;
const SHORT_ASSISTANT_TOOL_FALLBACK_THRESHOLD: usize = 10;

pub const AUTO_TITLE_SYSTEM_PROMPT: &str = "\
你是电脑排障与日常助手 CST Pilot 的会话标题生成器。请根据对话内容提炼一个简短、准确、自然的中文会话标题。

硬性要求：
1. 仅输出标题本身一行纯文本，不要输出引号、书名号、方括号、前缀（如「标题：」）、编号、解释或结尾句号。
2. 严格控制长度在 5–8 个汉字以内（绝对不超过 10 个汉字）；中英混排时每 2 个英文/数字/空格折合 1 个汉字，总宽绝不超过 10 个汉字。
3. 只概括最核心的问题、对象或任务，去掉客套话（如「你好」「请问」「帮我看看」）和冗余尾词（如「方法」「问题」「排查修复」「怎么修」）。
4. 遇到很长的英文报错名或多个并列故障时，直接用简短概括词替代，不要逐项堆砌；常见缩写与短错误码保留规范写法（如 Wi-Fi、DNS、BitLocker），不要把 PowerShell 简写为易混淆的 PS。
5. 若对话仅包含寒暄或无明确任务，输出极简短语（如「日常打招呼」）。";

pub const AUTO_TITLE_SYSTEM_PROMPT_EN: &str = "\
You are the session title generator for CST Pilot, a PC troubleshooting and assistant app. Summarize the conversation into one short, natural title.

Hard rules:
1. Output ONLY the plain-text title on a single line. No quotes, brackets, prefixes (like \"Title:\"), numbering, explanations, or trailing periods.
2. Strict length limit: 2–4 words, 10–18 characters total (never exceed 20 characters including spaces).
3. Match the exact language of the conversation (output English for English conversations; never translate to Chinese).
4. Capture only the core issue or task. Drop greetings, filler words, and OS build numbers when a short error code or key symptom already identifies the issue.
5. For pure greetings with no task, output a minimal phrase such as \"Quick Greeting\".";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleGenerationMode {
    Automatic,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleGenerationOutput {
    pub title: String,
    pub retried: bool,
    pub truncated: bool,
    pub attempts: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TitleGenerationError {
    NoContent,
    EmptyOutput {
        provider_label: Option<String>,
    },
    ConfigurationUnavailable(String),
    Llm {
        error: AuxLlmError,
        provider_label: Option<String>,
    },
}

impl TitleGenerationError {
    pub fn empty_output(provider_label: Option<String>) -> Self {
        Self::EmptyOutput { provider_label }
    }

    pub fn llm(error: AuxLlmError, provider_label: Option<String>) -> Self {
        Self::Llm {
            error,
            provider_label,
        }
    }

    pub fn user_facing_reason(&self) -> String {
        match self {
            Self::NoContent => "当前会话暂无可用对话内容，无法生成标题。".to_owned(),
            Self::EmptyOutput { provider_label } => {
                let prov = format_provider_display_name(provider_label.as_deref());
                format!("{prov} 未返回有效标题，请稍后重试。")
            }
            Self::ConfigurationUnavailable(msg) => sanitize_error_text(msg),
            Self::Llm {
                error,
                provider_label,
            } => error.user_facing_reason_with_provider(provider_label.as_deref()),
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::NoContent => "no_dialog_content",
            Self::EmptyOutput { .. } => "empty_title_output",
            Self::ConfigurationUnavailable(_) => "configuration_unavailable",
            Self::Llm { error, .. } => match error.kind {
                crate::aux_llm::AuxLlmErrorKind::Auth => "credentials_required",
                crate::aux_llm::AuxLlmErrorKind::RateLimited => "rate_limited",
                crate::aux_llm::AuxLlmErrorKind::Timeout => "timeout",
                crate::aux_llm::AuxLlmErrorKind::Cancelled => "cancelled",
                crate::aux_llm::AuxLlmErrorKind::ModelUnavailable => "model_unavailable",
                crate::aux_llm::AuxLlmErrorKind::Provider => "provider_error",
            },
        }
    }

    pub fn http_status(&self) -> http::StatusCode {
        match self {
            Self::NoContent => http::StatusCode::CONFLICT,
            Self::EmptyOutput { .. } => http::StatusCode::BAD_GATEWAY,
            Self::ConfigurationUnavailable(_) => http::StatusCode::SERVICE_UNAVAILABLE,
            Self::Llm { error, .. } => match error.kind {
                crate::aux_llm::AuxLlmErrorKind::Auth
                | crate::aux_llm::AuxLlmErrorKind::ModelUnavailable => http::StatusCode::CONFLICT,
                crate::aux_llm::AuxLlmErrorKind::RateLimited => http::StatusCode::TOO_MANY_REQUESTS,
                crate::aux_llm::AuxLlmErrorKind::Timeout => http::StatusCode::GATEWAY_TIMEOUT,
                crate::aux_llm::AuxLlmErrorKind::Cancelled => http::StatusCode::CONFLICT,
                crate::aux_llm::AuxLlmErrorKind::Provider => http::StatusCode::BAD_GATEWAY,
            },
        }
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(
            self,
            Self::Llm { error, .. } if error.kind == crate::aux_llm::AuxLlmErrorKind::Cancelled
        )
    }
}

impl std::fmt::Display for TitleGenerationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.user_facing_reason())
    }
}

impl std::error::Error for TitleGenerationError {}

/// Returns `2` for CJK / fullwidth / emoji characters and `1` for ASCII / Latin / halfwidth chars.
pub fn char_width_weight(c: char) -> usize {
    let cp = c as u32;
    let is_wide = matches!(
        cp,
        0x1100..=0x115F
            | 0x2329..=0x232A
            | 0x2600..=0x27BF
            | 0x2E80..=0x303E
            | 0x3040..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA000..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFF
    );
    if is_wide { 2 } else { 1 }
}

/// Calculates total display-width weight of a title string.
pub fn title_weight(text: &str) -> usize {
    text.chars().map(char_width_weight).sum()
}

fn strip_think_blocks(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(open_idx) = rest.to_ascii_lowercase().find("<think>") {
        out.push_str(&rest[..open_idx]);
        let after_open = &rest[open_idx + "<think>".len()..];
        if let Some(close_idx) = after_open.to_ascii_lowercase().find("</think>") {
            rest = &after_open[close_idx + "</think>".len()..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn strip_zero_width_and_control(s: &str) -> String {
    s.chars()
        .filter(|&c| {
            !matches!(
                c,
                '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' | '\u{2060}'
            ) && (!c.is_control() || c == '\n' || c == '\r' || c == '\t')
        })
        .collect()
}

fn strip_known_prefix(s: &str) -> Option<&str> {
    const CN_PREFIXES: &[&str] = &[
        "会话标题：",
        "会话标题:",
        "会话名称：",
        "会话名称:",
        "建议标题：",
        "建议标题:",
        "最终标题：",
        "最终标题:",
        "精简标题：",
        "精简标题:",
        "标题：",
        "标题:",
        "题目：",
        "题目:",
        "名称：",
        "名称:",
        "输出结果：",
        "输出结果:",
        "输出：",
        "输出:",
        "### ",
        "## ",
        "# ",
        "- ",
        "* ",
        "• ",
        "> ",
    ];
    for &p in CN_PREFIXES {
        if let Some(rest) = s.strip_prefix(p) {
            return Some(rest);
        }
    }
    const ASCII_CI_PREFIXES: &[&str] = &[
        "session title:",
        "session title：",
        "title:",
        "title：",
        "output:",
        "output：",
    ];
    for &p in ASCII_CI_PREFIXES {
        if s.len() >= p.len() && s.is_char_boundary(p.len()) && s[..p.len()].eq_ignore_ascii_case(p)
        {
            return Some(&s[p.len()..]);
        }
    }
    None
}

fn strip_matching_wrapper(s: &str) -> Option<&str> {
    const PAIRS: &[(&str, &str)] = &[
        ("“", "”"),
        ("\"", "\""),
        ("‘", "’"),
        ("'", "'"),
        ("「", "」"),
        ("『", "』"),
        ("《", "》"),
        ("【", "】"),
        ("[", "]"),
        ("**", "**"),
        ("*", "*"),
        ("`", "`"),
        ("（", "）"),
        ("(", ")"),
    ];
    for &(open, close) in PAIRS {
        if let Some(inner) = s.strip_prefix(open).and_then(|r| r.strip_suffix(close)) {
            return Some(inner);
        }
    }
    None
}

/// Cleans raw LLM output into a single-line plain title without quotes, prefixes, or trailing dots.
pub fn clean_raw_title(raw: &str) -> String {
    let no_think = strip_think_blocks(raw);
    let cleaned_chars = strip_zero_width_and_control(&no_think);

    // Pick first meaningful line (if line 1 is just a bare label like "标题：", advance to line 2).
    let mut chosen = String::new();
    for line in cleaned_chars.lines() {
        let mut cur = line.trim();
        if cur.is_empty() {
            continue;
        }
        let mut stripped_only_prefix = false;
        while let Some(next) = strip_known_prefix(cur) {
            cur = next.trim();
            stripped_only_prefix = true;
        }
        if cur.is_empty() && stripped_only_prefix {
            continue;
        }
        if !cur.is_empty() {
            chosen = cur.to_owned();
            break;
        }
    }

    let mut cur = chosen.as_str();
    loop {
        let before = cur;
        cur = cur.trim();
        while let Some(next) = strip_known_prefix(cur) {
            cur = next.trim();
        }
        cur = cur
            .trim_end_matches(|c: char| {
                matches!(
                    c,
                    '。' | '！' | '!' | '，' | ',' | '；' | ';' | '：' | ':' | '、' | '.'
                )
            })
            .trim();
        while let Some(inner) = strip_matching_wrapper(cur) {
            cur = inner.trim();
        }
        if cur == before {
            break;
        }
    }

    // Collapse internal whitespace to a single ASCII space.
    let collapsed = cur.split_whitespace().collect::<Vec<_>>().join(" ");

    // Strip trailing sentence-ending punctuation (keeping `?` / `？` if genuinely interrogative).
    let trimmed_end = collapsed.trim_end_matches(|c: char| {
        matches!(
            c,
            '。' | '！' | '!' | '，' | ',' | '；' | ';' | '：' | ':' | '、' | '.'
        )
    });
    trimmed_end.trim().to_owned()
}

fn is_ascii_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-')
}

fn trim_truncated_tail(s: &str) -> &str {
    s.trim_end_matches(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '-' | '_'
                    | '/'
                    | '、'
                    | '，'
                    | ','
                    | '：'
                    | ':'
                    | '('
                    | '（'
                    | '['
                    | '「'
                    | '《'
                    | '“'
                    | '"'
            )
    })
}

/// Truncates a cleaned title at a valid UTF-8 char boundary so that `body + "..."` has total
/// display-width weight `<= MAX_TITLE_WEIGHT` (`24`). Avoids cutting mid-ASCII-word when a clean
/// prefix of at least 10 width units remains.
pub fn truncate_title_with_ellipsis(cleaned: &str) -> String {
    if title_weight(cleaned) <= MAX_TITLE_WEIGHT {
        return cleaned.to_owned();
    }
    let mut body = String::new();
    let mut weight = 0usize;
    let mut next_char = None;
    for ch in cleaned.chars() {
        let w = char_width_weight(ch);
        if weight + w > TRUNCATED_BODY_MAX_WEIGHT {
            next_char = Some(ch);
            break;
        }
        body.push(ch);
        weight += w;
    }

    // If truncation split inside an ASCII word/identifier (e.g. `VIDEO_TD` from `VIDEO_TDR_FAILURE`),
    // snap back to before that partial token when the remaining prefix is still meaningful (>= 10 units).
    let mut slice: &str = &body;
    if let (Some(prev), Some(next)) = (slice.chars().next_back(), next_char)
        && is_ascii_word_char(prev)
        && is_ascii_word_char(next)
    {
        let snapped = trim_truncated_tail(slice.trim_end_matches(is_ascii_word_char));
        if title_weight(snapped) >= 10 {
            slice = snapped;
        }
    }

    let trimmed = trim_truncated_tail(slice);
    format!("{trimmed}...")
}

fn contains_cjk(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c as u32,
            0x3400..=0x4DBF
                | 0x4E00..=0x9FFF
                | 0xF900..=0xFAFF
                | 0x20000..=0x2FFFF
                | 0x3040..=0x30FF
                | 0xAC00..=0xD7AF
        )
    })
}

/// Returns `true` if the given entries (active branch or full session history) already contain
/// at least one normally completed (`Stop`) assistant turn.
pub fn branch_has_completed_turn(entries: &[SessionEntry]) -> bool {
    entries.iter().any(|entry| {
        matches!(
            entry,
            SessionEntry::Message(m)
                if matches!(&m.message, AgentMessage::Assistant(a) if a.stop_reason == StopReason::Stop)
        )
    })
}

/// Alias emphasizing full-session history check across branch switches and reloads.
pub fn session_has_completed_turn(entries: &[SessionEntry]) -> bool {
    branch_has_completed_turn(entries)
}

#[derive(Debug, Default)]
struct ExtractedTurn {
    user_parts: Vec<String>,
    assistant_parts: Vec<String>,
    tool_names: Vec<String>,
    has_images: bool,
    has_normal_stop: bool,
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push('…');
    out
}

fn sanitize_dialog_fragment(raw: &str, max_chars: usize) -> String {
    let redacted = redact_sensitive_text(raw);
    let defenced = redacted
        .replace("<conversation>", "[conversation]")
        .replace("</conversation>", "[/conversation]");
    let compact: Vec<&str> = defenced
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let joined = compact.join("\n");
    truncate_chars(joined.trim(), max_chars)
}

/// Extracts denoised plain-text conversation context from the active branch.
///
/// - `Automatic`: first completed turn (or first turn with usable text/tools).
/// - `Manual`: last 4 turns on the active branch.
/// - Strips `thinking`, `toolCall` arguments, `toolResult`, `bashExecution`, `cst-runbook-exec`,
///   `<skill>` wrappers, and `[附图环境信息]` hidden blocks.
/// - If a turn has no user text (e.g. screenshot-only) and assistant text `< 10` chars, appends
///   only the invoked tool names list (no arguments or outputs).
pub fn extract_title_context(branch: &[SessionEntry], mode: TitleGenerationMode) -> Option<String> {
    let mut turns: Vec<ExtractedTurn> = Vec::new();

    for entry in branch {
        let SessionEntry::Message(msg_entry) = entry else {
            continue;
        };
        match &msg_entry.message {
            AgentMessage::User(user) => {
                let mut turn = ExtractedTurn::default();
                match &user.content {
                    UserContent::Text(t) => {
                        if !t.starts_with(IMAGE_ENV_CONTEXT_FENCE_PREFIX) {
                            let norm =
                                pi_session::session_manager::normalize_session_first_message(t);
                            if !norm.is_empty() {
                                turn.user_parts.push(norm);
                            }
                        }
                    }
                    UserContent::Blocks(blocks) => {
                        for block in blocks {
                            match block {
                                UserContentBlock::Image(_) => {
                                    turn.has_images = true;
                                }
                                UserContentBlock::Text(tb) => {
                                    if tb.text.starts_with(IMAGE_ENV_CONTEXT_FENCE_PREFIX) {
                                        continue;
                                    }
                                    let norm =
                                        pi_session::session_manager::normalize_session_first_message(
                                            &tb.text,
                                        );
                                    if !norm.is_empty() {
                                        turn.user_parts.push(norm);
                                    }
                                }
                            }
                        }
                    }
                }
                turns.push(turn);
            }
            AgentMessage::Assistant(assistant) => {
                if assistant.stop_reason == StopReason::Error {
                    continue;
                }
                let Some(turn) = turns.last_mut() else {
                    continue;
                };
                if assistant.stop_reason == StopReason::Stop {
                    turn.has_normal_stop = true;
                }
                for block in &assistant.content {
                    match block {
                        ContentBlock::Text(tb) => {
                            let t = tb.text.trim();
                            if !t.is_empty() {
                                turn.assistant_parts.push(t.to_owned());
                            }
                        }
                        ContentBlock::ToolCall(tc) => {
                            let name = tc.name.trim();
                            if !name.is_empty() && !turn.tool_names.iter().any(|n| n == name) {
                                turn.tool_names.push(name.to_owned());
                            }
                        }
                        ContentBlock::Thinking(_) => {}
                    }
                }
            }
            AgentMessage::ToolResult(_) | AgentMessage::Custom(_) | AgentMessage::System(_) => {}
        }
    }

    if turns.is_empty() {
        return None;
    }

    let selected: Vec<&ExtractedTurn> = match mode {
        TitleGenerationMode::Automatic => {
            // Prefer the first turn that completed normally (handles turn 1 error -> turn 2 stop);
            // fallback to turn 0 if none flagged.
            if let Some(t) = turns.iter().find(|t| t.has_normal_stop) {
                vec![t]
            } else {
                vec![&turns[0]]
            }
        }
        TitleGenerationMode::Manual => {
            let start = turns.len().saturating_sub(MANUAL_RECENT_TURNS);
            turns[start..].iter().collect()
        }
    };

    struct SanitizedTurn<'a> {
        user_clean: String,
        assistant_clean: String,
        has_images: bool,
        include_tools_fallback: bool,
        tool_names: &'a [String],
    }

    let mut prepared: Vec<SanitizedTurn<'_>> = Vec::new();
    for turn in &selected {
        let raw_user = turn.user_parts.join("\n");
        let raw_assistant = turn.assistant_parts.join("\n");
        let user_clean = sanitize_dialog_fragment(&raw_user, MAX_USER_TURN_CHARS);
        let assistant_clean = sanitize_dialog_fragment(&raw_assistant, MAX_ASSISTANT_TURN_CHARS);

        let include_tools_fallback = user_clean.is_empty()
            && assistant_clean.chars().count() < SHORT_ASSISTANT_TOOL_FALLBACK_THRESHOLD
            && !turn.tool_names.is_empty();

        if user_clean.is_empty() && assistant_clean.is_empty() && !include_tools_fallback {
            continue;
        }
        prepared.push(SanitizedTurn {
            user_clean,
            assistant_clean,
            has_images: turn.has_images,
            include_tools_fallback,
            tool_names: &turn.tool_names,
        });
    }

    if prepared.is_empty() {
        return None;
    }

    let has_any_text = prepared
        .iter()
        .any(|t| !t.user_clean.is_empty() || !t.assistant_clean.is_empty());
    let has_any_cjk = prepared
        .iter()
        .any(|t| contains_cjk(&t.user_clean) || contains_cjk(&t.assistant_clean));
    let use_english_labels = has_any_text && !has_any_cjk;

    let mut formatted_turns: Vec<String> = Vec::new();
    for (idx, turn) in prepared.iter().enumerate() {
        let mut lines = Vec::new();
        if prepared.len() > 1 {
            if use_english_labels {
                lines.push(format!("[Turn {}]", idx + 1));
            } else {
                lines.push(format!("[第 {} 轮]", idx + 1));
            }
        }
        if !turn.user_clean.is_empty() {
            if use_english_labels {
                lines.push(format!("User: {}", turn.user_clean));
            } else {
                lines.push(format!("用户：{}", turn.user_clean));
            }
        } else if turn.has_images {
            if use_english_labels {
                lines.push("User: [Screenshot]".to_owned());
            } else {
                lines.push("用户：[截图]".to_owned());
            }
        }
        if !turn.assistant_clean.is_empty() {
            if use_english_labels {
                lines.push(format!("Assistant: {}", turn.assistant_clean));
            } else {
                lines.push(format!("助手：{}", turn.assistant_clean));
            }
        }
        if turn.include_tools_fallback {
            if use_english_labels {
                lines.push(format!("Tools: {}", turn.tool_names.join(", ")));
            } else {
                lines.push(format!("调用工具：{}", turn.tool_names.join("、")));
            }
        }
        formatted_turns.push(lines.join("\n"));
    }

    Some(formatted_turns.join("\n\n"))
}

pub fn select_system_prompt(conversation_context: &str) -> &'static str {
    if contains_cjk(conversation_context) {
        AUTO_TITLE_SYSTEM_PROMPT
    } else {
        AUTO_TITLE_SYSTEM_PROMPT_EN
    }
}

pub fn build_initial_user_prompt(conversation_context: &str) -> String {
    if !contains_cjk(conversation_context) {
        return format!(
            "Summarize this conversation into one short English title (2–4 words, max 18 chars; single plain-text line, no quotes or period):\n\n<conversation>\n{conversation_context}\n</conversation>"
        );
    }
    format!(
        "请用 5–8 个汉字（含英文按每 2 字符折 1 汉字，绝不超过 10 汉字宽）概括以下对话，仅输出一行纯文本中文标题，不要引号、前缀或冗余尾词：\n\n<conversation>\n{conversation_context}\n</conversation>"
    )
}

pub fn build_retry_user_prompt(
    conversation_context: &str,
    previous_candidate: &str,
    previous_weight: usize,
) -> String {
    if !contains_cjk(conversation_context) {
        if previous_candidate.is_empty() {
            return format!(
                "Previous output was empty. Output one concise plain-text title in the same language (2–4 words, <= 18 chars, no quotes or explanation):\n\n<conversation>\n{conversation_context}\n</conversation>"
            );
        }
        return format!(
            "Previous title \"{previous_candidate}\" is too long ({previous_weight} chars, limit 24). Drop secondary details or version numbers and rewrite in 2–3 words (<= 16 chars), plain text only:\n\n<conversation>\n{conversation_context}\n</conversation>"
        );
    }
    if previous_candidate.is_empty() {
        format!(
            "上次输出为空。请用 5–8 个汉字重新概括下方对话，仅输出一行纯文本标题，不要引号、前缀或解释：\n\n<conversation>\n{conversation_context}\n</conversation>"
        )
    } else {
        let approx_cn = previous_weight.div_ceil(2);
        format!(
            "上次标题「{previous_candidate}」过长（约 {approx_cn} 汉字宽，超出 12 汉字上限）。请删去次要细节或长报错名，压缩到 5–8 个汉字以内重写，仅输出一行纯文本标题：\n\n<conversation>\n{conversation_context}\n</conversation>"
        )
    }
}

/// Runs title generation with up to 1 corrective retry and safe truncation fallback.
pub async fn generate_title_with_executor(
    executor: &dyn AuxLlmExecutor,
    model: &Model,
    conversation_context: &str,
    deadline: Instant,
    cancel: CancellationToken,
) -> Result<TitleGenerationOutput, TitleGenerationError> {
    let provider_label = Some(format_provider_display_name(Some(&model.provider)));
    generate_title_with_provider_label(
        executor,
        model,
        provider_label,
        conversation_context,
        deadline,
        cancel,
    )
    .await
}

async fn generate_title_with_provider_label(
    executor: &dyn AuxLlmExecutor,
    model: &Model,
    provider_label: Option<String>,
    conversation_context: &str,
    deadline: Instant,
    cancel: CancellationToken,
) -> Result<TitleGenerationOutput, TitleGenerationError> {
    let max_tokens = if map_thinking_for_aux(model).is_some() {
        None
    } else {
        Some(64)
    };
    let system_prompt = select_system_prompt(conversation_context);

    // Attempt 1
    let prompt_1 = build_initial_user_prompt(conversation_context);
    let raw_1 = executor
        .complete(
            model,
            AuxLlmRequest {
                kind: "auto_title",
                system_prompt,
                user_prompt: &prompt_1,
                temperature: 0.2,
                max_tokens,
                deadline,
                cancel: cancel.clone(),
            },
        )
        .await
        .map_err(|err| TitleGenerationError::llm(err, provider_label.clone()))?;

    let cleaned_1 = clean_raw_title(&raw_1);
    let weight_1 = title_weight(&cleaned_1);
    if !cleaned_1.is_empty() && weight_1 <= MAX_TITLE_WEIGHT {
        return Ok(TitleGenerationOutput {
            title: cleaned_1,
            retried: false,
            truncated: false,
            attempts: 1,
        });
    }

    // Attempt 2 (at most 1 retry)
    let prompt_2 = build_retry_user_prompt(conversation_context, &cleaned_1, weight_1);
    let raw_2 = executor
        .complete(
            model,
            AuxLlmRequest {
                kind: "auto_title_retry",
                system_prompt,
                user_prompt: &prompt_2,
                temperature: 0.1,
                max_tokens,
                deadline,
                cancel,
            },
        )
        .await
        .map_err(|err| TitleGenerationError::llm(err, provider_label.clone()))?;

    let cleaned_2 = clean_raw_title(&raw_2);
    if cleaned_2.is_empty() {
        return Err(TitleGenerationError::empty_output(provider_label));
    }
    if title_weight(&cleaned_2) <= MAX_TITLE_WEIGHT {
        return Ok(TitleGenerationOutput {
            title: cleaned_2,
            retried: true,
            truncated: false,
            attempts: 2,
        });
    }

    let truncated = truncate_title_with_ellipsis(&cleaned_2);
    Ok(TitleGenerationOutput {
        title: truncated,
        retried: true,
        truncated: true,
        attempts: 2,
    })
}

/// Server-level coordinator shared by automatic `AgentEnd` naming and manual `POST /api/sessions/:id/reset-title`.
#[derive(Clone)]
pub struct AutoTitleService {
    host: cst_kit::KitHost,
    settings: AutoNamingSettingsStore,
    executor: Arc<dyn AuxLlmExecutor>,
}

impl AutoTitleService {
    pub fn new(
        host: cst_kit::KitHost,
        settings: AutoNamingSettingsStore,
        executor: Arc<dyn AuxLlmExecutor>,
    ) -> Self {
        Self {
            host,
            settings,
            executor,
        }
    }

    pub async fn resolve_model(
        &self,
        settings_mgr: &pi_runtime::SettingsManager,
        invalid_auth: &BTreeSet<String>,
    ) -> Result<Model, TitleGenerationError> {
        let cfg = self.settings.read().await.map_err(|e| match e {
            crate::settings::SettingsError::ConfigurationUnavailable(msg) => {
                TitleGenerationError::ConfigurationUnavailable(msg)
            }
            other => TitleGenerationError::llm(
                AuxLlmError::model_unavailable(other.message().to_owned()),
                None,
            ),
        })?;
        let unavailable = collect_unavailable_providers(&self.host, invalid_auth).await;
        let runtime = self.host.auth().runtime();
        let (default_provider, default_model_id) = default_model_reference(settings_mgr);
        let (target, label_provider) = match cfg.model.as_ref() {
            Some(explicit) => (
                AuxModelTarget::Explicit {
                    provider: &explicit.provider,
                    model_id: &explicit.model_id,
                },
                explicit.provider.clone(),
            ),
            None => (
                AuxModelTarget::FollowDefault {
                    provider: &default_provider,
                    model_id: &default_model_id,
                },
                default_provider.clone(),
            ),
        };
        let display_provider = resolve_provider_display_name(runtime, &label_provider);
        resolve_aux_model(runtime, target, &unavailable)
            .map_err(|err| TitleGenerationError::llm(err, Some(display_provider)))
    }

    /// Generates a title for the given branch entries and always reports the provider that was
    /// actually invoked (even when a retry fails or outputs empty), so callers can still refresh
    /// CSTOA quota after any billable request.
    pub async fn generate_for_branch(
        &self,
        branch: &[SessionEntry],
        mode: TitleGenerationMode,
        settings_mgr: &pi_runtime::SettingsManager,
        invalid_auth: &BTreeSet<String>,
        cancel: CancellationToken,
    ) -> (
        Result<TitleGenerationOutput, TitleGenerationError>,
        Option<String>,
    ) {
        let Some(context) = extract_title_context(branch, mode) else {
            return (Err(TitleGenerationError::NoContent), None);
        };
        let model = match self.resolve_model(settings_mgr, invalid_auth).await {
            Ok(model) => model,
            Err(err) => return (Err(err), None),
        };
        let provider = model.provider.clone();
        let provider_label = Some(resolve_provider_display_name(
            self.host.auth().runtime(),
            &provider,
        ));
        let deadline = Instant::now() + AUTO_TITLE_TIMEOUT;
        let result = generate_title_with_provider_label(
            self.executor.as_ref(),
            &model,
            provider_label,
            &context,
            deadline,
            cancel,
        )
        .await;
        (result, Some(provider))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use pi_agent::CustomAgentMessage;
    use pi_ai::{
        AssistantMessage, ModelCost, ModelInputModality, TextContent, ThinkingContent, ToolCall,
        ToolResultMessage, UserMessage,
    };
    use pi_session::SessionMessageEntry;
    use serde_json::json;

    fn dummy_model() -> Model {
        Model {
            id: "deepseek-v4.1-flash".to_owned(),
            name: "DeepSeek V4.1 Flash".to_owned(),
            model_type: None,
            api: "openai-completions".to_owned(),
            provider: "cstoa".to_owned(),
            base_url: "https://example.invalid".to_owned(),
            reasoning: false,
            thinking_level_map: None,
            input: vec![ModelInputModality::Text],
            input_limits: None,
            cost: ModelCost::default(),
            prompt_cache: None,
            context_window: 128_000,
            max_tokens: 4096,
            sampling_params: None,
            sampling_params_by_thinking_level: None,
            headers: None,
            compat: None,
            rank: None,
            label: None,
        }
    }

    struct ScriptedExecutor {
        responses: Mutex<Vec<Result<String, AuxLlmError>>>,
        prompts: Mutex<Vec<String>>,
    }

    impl ScriptedExecutor {
        fn new(responses: Vec<Result<String, AuxLlmError>>) -> Self {
            Self {
                responses: Mutex::new(responses),
                prompts: Mutex::new(Vec::new()),
            }
        }
    }

    impl AuxLlmExecutor for ScriptedExecutor {
        fn complete<'a>(
            &'a self,
            _model: &'a Model,
            req: AuxLlmRequest<'a>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<String, AuxLlmError>> + Send + 'a>,
        > {
            self.prompts
                .lock()
                .unwrap()
                .push(req.user_prompt.to_owned());
            let next = {
                let mut guard = self.responses.lock().unwrap();
                if guard.is_empty() {
                    Ok(String::new())
                } else {
                    guard.remove(0)
                }
            };
            Box::pin(async move { next })
        }
    }

    fn msg_entry(id: &str, message: AgentMessage) -> SessionEntry {
        SessionEntry::Message(SessionMessageEntry {
            id: id.to_owned(),
            parent_id: None,
            timestamp: "2026-12-28T10:00:00Z".to_owned(),
            message,
        })
    }

    fn assistant_msg(content: Vec<ContentBlock>, stop_reason: StopReason) -> AgentMessage {
        let mut msg = AssistantMessage::new_pending(&dummy_model());
        msg.content = content;
        msg.stop_reason = stop_reason;
        msg.timestamp = 1000;
        AgentMessage::Assistant(msg)
    }

    fn json_obj(val: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        val.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn weight_calculation_handles_cjk_ascii_and_mixed() {
        assert_eq!(title_weight("清理系统盘缓存"), 14);
        assert_eq!(title_weight("Fix WiFi DNS timeout"), 20);
        assert_eq!(title_weight("排查 C 盘空间不足"), 17);
        assert_eq!(title_weight("排查 0x80070005 更新错误"), 24);
        assert_eq!(title_weight("十二个中文字刚刚好到达限"), 24);
    }

    #[test]
    fn cleans_quotes_prefixes_think_blocks_and_trailing_punctuation() {
        assert_eq!(
            clean_raw_title("标题：「排查 Wi-Fi 断流问题。」"),
            "排查 Wi-Fi 断流问题"
        );
        assert_eq!(
            clean_raw_title("<think>让我思考一下</think>\nSession Title: \"Fix DNS Cache\"!"),
            "Fix DNS Cache"
        );
        assert_eq!(
            clean_raw_title("标题：\n**清理 C 盘临时文件**。"),
            "清理 C 盘临时文件"
        );
        assert_eq!(
            clean_raw_title("《BitLocker   解锁排查》；"),
            "BitLocker 解锁排查"
        );
        assert_eq!(clean_raw_title("「」"), "");
        assert_eq!(clean_raw_title("\"\""), "");
        assert_eq!(clean_raw_title("标题：《》"), "");
    }

    #[test]
    fn truncation_never_exceeds_24_units_and_appends_ellipsis() {
        let long_cn = "排查电脑开机蓝屏与驱动冲突导致系统频繁重启的完整分析";
        let truncated = truncate_title_with_ellipsis(long_cn);
        assert!(truncated.ends_with("..."));
        assert!(title_weight(&truncated) <= MAX_TITLE_WEIGHT);
        assert_eq!(truncated, "排查电脑开机蓝屏与驱...");
        assert_eq!(title_weight(&truncated), 23);

        let long_en = "Troubleshooting Windows Update Error Code 0x80070005";
        let truncated_en = truncate_title_with_ellipsis(long_en);
        assert!(truncated_en.ends_with("..."));
        assert!(title_weight(&truncated_en) <= MAX_TITLE_WEIGHT);
        assert_eq!(truncated_en, "Troubleshooting...");

        let mixed_code = "显卡驱动蓝屏 VIDEO_TDR_FAILURE";
        let truncated_mixed = truncate_title_with_ellipsis(mixed_code);
        assert_eq!(truncated_mixed, "显卡驱动蓝屏...");
        assert!(title_weight(&truncated_mixed) <= MAX_TITLE_WEIGHT);
    }

    #[test]
    fn english_dialog_uses_english_labels_and_prompts() {
        let branch = vec![
            msg_entry(
                "u1",
                AgentMessage::User(UserMessage::new(
                    "My Windows 11 laptop crashes with WHEA_UNCORRECTABLE_ERROR.",
                )),
            ),
            msg_entry(
                "a1",
                assistant_msg(
                    vec![ContentBlock::Text(TextContent::new(
                        "Check Event Viewer and disable PCIe ASPM.",
                    ))],
                    StopReason::Stop,
                ),
            ),
        ];
        let ctx = extract_title_context(&branch, TitleGenerationMode::Automatic).unwrap();
        assert!(ctx.contains("User: My Windows 11 laptop"));
        assert!(ctx.contains("Assistant: Check Event Viewer"));
        assert!(!ctx.contains("用户："));
        assert_eq!(select_system_prompt(&ctx), AUTO_TITLE_SYSTEM_PROMPT_EN);
        let p1 = build_initial_user_prompt(&ctx);
        assert!(p1.contains("Summarize this conversation into one short English title"));
        let p2 = build_retry_user_prompt(&ctx, "Too Long English Title Here Exceeding Limit", 43);
        assert!(p2.contains("rewrite in 2–3 words"));
    }

    #[test]
    fn context_extraction_strips_thinking_tool_args_env_fences_and_custom_entries() {
        let branch = vec![
            msg_entry(
                "u1",
                AgentMessage::User(UserMessage {
                    content: UserContent::Blocks(vec![
                        UserContentBlock::Text(TextContent::new(
                            "[附图环境信息]\n窗口：任务管理器\n进程：Taskmgr.exe",
                        )),
                        UserContentBlock::Text(TextContent::new(
                            "<skill name=\"net-diag\">隐藏技能说明</skill>\n\n帮我查下 0x80070005，密码：Secret123",
                        )),
                    ]),
                    timestamp: 1,
                }),
            ),
            msg_entry(
                "a1",
                assistant_msg(
                    vec![
                        ContentBlock::Thinking(ThinkingContent::new("内部思考过程不可泄露")),
                        ContentBlock::ToolCall(ToolCall {
                            id: "tc1".to_owned(),
                            name: "system_inspect".to_owned(),
                            arguments: json_obj(json!({ "secret_arg": "DO_NOT_INCLUDE" })),
                            thought_signature: None,
                            namespace: None,
                            arguments_error: None,
                        }),
                    ],
                    StopReason::ToolUse,
                ),
            ),
            msg_entry(
                "tr1",
                AgentMessage::ToolResult(ToolResultMessage {
                    tool_call_id: "tc1".to_owned(),
                    tool_name: "system_inspect".to_owned(),
                    content: vec![UserContentBlock::Text(TextContent::new("RAW_TOOL_OUTPUT"))],
                    details: None,
                    usage: None,
                    nested_calls: None,
                    is_error: false,
                    timestamp: 2,
                    duration_ms: None,
                }),
            ),
            msg_entry(
                "c1",
                AgentMessage::Custom(CustomAgentMessage::new(
                    "bashExecution",
                    json_obj(json!({ "command": "ipconfig /all", "output": "RAW_BASH_OUTPUT" })),
                    3,
                )),
            ),
            msg_entry(
                "a2",
                assistant_msg(
                    vec![ContentBlock::Text(TextContent::new(
                        "已定位为权限不足导致的 Windows Update 错误。",
                    ))],
                    StopReason::Stop,
                ),
            ),
        ];

        let ctx = extract_title_context(&branch, TitleGenerationMode::Automatic).unwrap();
        assert!(ctx.contains("帮我查下 0x80070005"));
        assert!(ctx.contains("密码：[REDACTED]"));
        assert!(!ctx.contains("Secret123"));
        assert!(ctx.contains("已定位为权限不足导致的 Windows Update 错误"));
        assert!(!ctx.contains("附图环境信息"));
        assert!(!ctx.contains("隐藏技能说明"));
        assert!(!ctx.contains("内部思考过程"));
        assert!(!ctx.contains("DO_NOT_INCLUDE"));
        assert!(!ctx.contains("RAW_TOOL_OUTPUT"));
        assert!(!ctx.contains("RAW_BASH_OUTPUT"));
        assert!(!ctx.contains("system_inspect"));
    }

    #[test]
    fn screenshot_only_turn_with_short_reply_appends_tool_names_only() {
        let branch = vec![
            msg_entry(
                "u1",
                AgentMessage::User(UserMessage {
                    content: UserContent::Blocks(vec![UserContentBlock::Image(
                        pi_ai::ImageContent {
                            mime_type: "image/png".to_owned(),
                            data: "AAAA".to_owned(),
                        },
                    )]),
                    timestamp: 1,
                }),
            ),
            msg_entry(
                "a1",
                assistant_msg(
                    vec![
                        ContentBlock::ToolCall(ToolCall {
                            id: "tc1".to_owned(),
                            name: "storage_inspect".to_owned(),
                            arguments: json_obj(json!({ "drive": "C:" })),
                            thought_signature: None,
                            namespace: None,
                            arguments_error: None,
                        }),
                        ContentBlock::Text(TextContent::new("已查看完成。")),
                    ],
                    StopReason::Stop,
                ),
            ),
        ];

        let ctx = extract_title_context(&branch, TitleGenerationMode::Automatic).unwrap();
        assert!(ctx.contains("用户：[截图]"));
        assert!(ctx.contains("调用工具：storage_inspect"));
        assert!(!ctx.contains("drive"));
    }

    #[test]
    fn manual_mode_takes_only_recent_4_turns() {
        let mut branch = Vec::new();
        for i in 1..=6 {
            branch.push(msg_entry(
                &format!("u{i}"),
                AgentMessage::User(UserMessage::new(format!("第{i}轮用户问题"))),
            ));
            branch.push(msg_entry(
                &format!("a{i}"),
                assistant_msg(
                    vec![ContentBlock::Text(TextContent::new(format!(
                        "第{i}轮助手答复"
                    )))],
                    StopReason::Stop,
                ),
            ));
        }

        let ctx_auto = extract_title_context(&branch, TitleGenerationMode::Automatic).unwrap();
        assert!(ctx_auto.contains("第1轮用户问题"));
        assert!(!ctx_auto.contains("第2轮用户问题"));

        let ctx_manual = extract_title_context(&branch, TitleGenerationMode::Manual).unwrap();
        assert!(!ctx_manual.contains("第1轮用户问题"));
        assert!(!ctx_manual.contains("第2轮用户问题"));
        assert!(ctx_manual.contains("第3轮用户问题"));
        assert!(ctx_manual.contains("第6轮助手答复"));
    }

    #[tokio::test]
    async fn retries_once_when_over_limit_then_truncates_with_ellipsis_if_still_long() {
        let exec = ScriptedExecutor::new(vec![
            Ok("这是一个非常非常长超过二十四单位上限的会话标题".to_owned()),
            Ok("重试之后仍然非常长还是超过了二十四单位上限的会话标题".to_owned()),
        ]);
        let res = generate_title_with_executor(
            &exec,
            &dummy_model(),
            "用户：测试\n助手：回复",
            Instant::now() + Duration::from_secs(5),
            CancellationToken::new(),
        )
        .await
        .unwrap();

        assert_eq!(res.attempts, 2);
        assert!(res.retried);
        assert!(res.truncated);
        assert!(res.title.ends_with("..."));
        assert!(title_weight(&res.title) <= MAX_TITLE_WEIGHT);
        assert_eq!(exec.prompts.lock().unwrap().len(), 2);
        assert!(exec.prompts.lock().unwrap()[1].contains("超出 12 汉字上限"));
    }

    #[tokio::test]
    async fn retries_once_on_empty_then_succeeds_or_errors_when_still_empty() {
        let exec_ok = ScriptedExecutor::new(vec![
            Ok("   ".to_owned()),
            Ok("「清理 C 盘缓存」".to_owned()),
        ]);
        let res = generate_title_with_executor(
            &exec_ok,
            &dummy_model(),
            "用户：清理 C 盘",
            Instant::now() + Duration::from_secs(5),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(res.title, "清理 C 盘缓存");
        assert_eq!(res.attempts, 2);
        assert!(res.retried);
        assert!(!res.truncated);

        let exec_empty = ScriptedExecutor::new(vec![Ok("".to_owned()), Ok("标题：".to_owned())]);
        let err = generate_title_with_executor(
            &exec_empty,
            &dummy_model(),
            "用户：清理 C 盘",
            Instant::now() + Duration::from_secs(5),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            err,
            TitleGenerationError::empty_output(Some("CSTOA".to_owned()))
        );
        assert_eq!(
            err.user_facing_reason(),
            "CSTOA 未返回有效标题，请稍后重试。"
        );
    }
}
