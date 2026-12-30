use std::collections::{BTreeMap, BTreeSet};

use cst_client::bitlocker::{BitLockerRequestKind, pending_bitlocker_requests};
use cst_client::tool_presenter::{
    RunbookDeliveryView, SpecialStatus, SpecialToolView, ToolExecutionMeta, map_special_tool,
};
use cst_client::{
    CardStatus, OutboxItem, OutboxItemState, SessionViewSnapshot, ToolBlock, ToolCallInput,
    ToolResultInput, map_tool,
};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;
use unicode_width::UnicodeWidthStr;

use crate::branding::{
    BrandingArtRow, BrandingHeaderInput, branding_art_span, render_branding_header,
    truncate_to_width_ellipsis,
};
use crate::commands::{ContextBarSegment, ContextReadout, ContextSegmentKind};
use crate::editor::TuiSecretBuffer;
use crate::engine::{CardBorderRow, ContextBarMeta, ContextBarPaintSeg};
use crate::layout_cache::BlockLayoutCache;
use crate::markdown::{CopySlice, render_markdown_lines, wrap_mapped, wrap_plain_text};
use crate::selection::HitAction;
use crate::theme::{Rgb, TuiPalette, icons};

pub const BRAILLE_SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

fn copy_icon_for(
    active_copied_key: Option<&str>,
    key: &str,
    idle_fg: Rgb,
    palette: TuiPalette,
) -> (&'static str, Rgb) {
    if active_copied_key == Some(key) {
        (icons::COD_CHECK, palette.text_primary)
    } else {
        (icons::COD_COPY, idle_fg)
    }
}

fn icon_hit_cols(col: usize, min_col: usize, max_col: usize) -> (u16, u16) {
    let start = col.saturating_sub(1).max(min_col);
    let end = (col + 2).min(max_col).max(start + 1);
    (start as u16, end as u16)
}

fn content_inset(width: usize) -> usize {
    if width >= 36 { 2 } else { 0 }
}

fn prepend_indent(line: Line<'static>, inset: usize) -> Line<'static> {
    if inset == 0 {
        return line;
    }
    let mut spans = Vec::with_capacity(line.spans.len() + 1);
    spans.push(Span::raw(" ".repeat(inset)));
    spans.extend(line.spans);
    Line::from(spans)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrollAnchor {
    pub block_id: String,
    pub line_offset: usize,
}

#[derive(Debug, Clone)]
pub struct LineHit {
    pub col_start: u16,
    pub col_end: u16,
    pub action: HitAction,
}

fn markdown_line_height_units(
    heading_level: Option<u8>,
    is_blank_separator: bool,
    is_compact_rule: bool,
) -> u8 {
    if is_blank_separator || is_compact_rule {
        // Reserve 0.5x base cell height (`12px` at 16px font) for blank paragraph separators,
        // Markdown thematic breaks (`---`, `T-26`), and table border rows (`┌─`/`├─`/`└─`, `T-25`)
        // so horizontal rules stay compact and table cells gain exact 6px top/bottom padding.
        1
    } else if matches!(heading_level, Some(1..=3)) {
        // Reserve 1.5x base cell height (`36px` at 16px font) so H1 (24px * 1.35 = 32.4px),
        // H2 (20px * 1.4 = 28px), and H3 (18px * 1.45 = 26.1px) never clip or crowd neighbors.
        3
    } else {
        2
    }
}

#[derive(Debug, Clone)]
pub struct ConvLine {
    pub block_id: String,
    pub block_line_idx: usize,
    pub line: Line<'static>,
    pub hits: Vec<LineHit>,
    pub copy_slice: Option<CopySlice>,
    pub logical_offset: usize,
    pub heading_level: Option<u8>,
    pub table_header: bool,
    pub compact_text: bool,
    pub compact_spacer: bool,
    pub height_units: u8,
    pub quote_rail_col: Option<u16>,
    pub guide_rail_col: Option<u16>,
    pub bottom_rule: Option<(u16, u16, Rgb)>,
    pub card_border: Option<CardBorderRow>,
    pub context_bar: Option<ContextBarMeta>,
    pub branding_art: Option<BrandingArtRow>,
    spinner_span: Option<usize>,
    active_elapsed: Option<(u64, String)>,
}

impl ConvLine {
    pub fn plain(block_id: impl Into<String>, block_line_idx: usize, line: Line<'static>) -> Self {
        Self {
            block_id: block_id.into(),
            block_line_idx,
            line,
            hits: Vec::new(),
            copy_slice: None,
            logical_offset: block_line_idx,
            heading_level: None,
            table_header: false,
            compact_text: false,
            compact_spacer: false,
            height_units: 2,
            quote_rail_col: None,
            guide_rail_col: None,
            bottom_rule: None,
            card_border: None,
            context_bar: None,
            branding_art: None,
            spinner_span: None,
            active_elapsed: None,
        }
    }

    pub fn spacer(block_id: impl Into<String>, block_line_idx: usize) -> Self {
        let mut cl = Self::plain(block_id, block_line_idx, Line::default());
        cl.compact_spacer = true;
        cl.height_units = 1;
        cl
    }

    /// Full-row (`24px` at `16px` base font = `2` half-row units) blank breathing spacer
    /// aligned with `$space-group` (`IoYJe > gtr7w > PfoGK`).
    pub fn full_spacer(block_id: impl Into<String>, block_line_idx: usize) -> Self {
        let mut cl = Self::plain(block_id, block_line_idx, Line::default());
        cl.compact_spacer = true;
        cl.height_units = 2;
        cl
    }

    pub(crate) fn is_dynamic(&self) -> bool {
        self.spinner_span.is_some() || self.active_elapsed.is_some()
    }

    pub(crate) fn line_for_spinner(&self, frame: usize, width: usize) -> Line<'static> {
        let mut line = self.line.clone();
        if let Some(index) = self.spinner_span {
            line.spans[index].content =
                format!("{} ", BRAILLE_SPINNER[frame % BRAILLE_SPINNER.len()]).into();
        }
        if let Some((start_ms, label)) = &self.active_elapsed
            && let Some((last, prefix)) = line.spans.split_last_mut()
        {
            let available = width.saturating_sub(
                prefix
                    .iter()
                    .map(|span| span.content.width())
                    .sum::<usize>()
                    + self.bottom_rule.map_or(0, |(left, _, _)| usize::from(left)),
            );
            last.content = truncate_to_width_ellipsis(
                &format!(
                    "工作中 {}s · {label}",
                    elapsed_secs(*start_ms).round() as u64
                ),
                available,
            )
            .into();
        }
        line
    }
}

fn elapsed_secs(start_ms: u64) -> f64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    (now.as_millis() as u64).saturating_sub(start_ms) as f64 / 1000.0
}

pub use cst_client::bitlocker::PendingBitLockerPrompt as PendingBitlockerInfo;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingUserEcho {
    pub text: String,
    pub accepted: bool,
}

pub struct ConversationBuildInput<'a> {
    pub width: usize,
    pub palette: TuiPalette,
    pub branding: BrandingHeaderInput<'a>,
    pub session: Option<&'a SessionViewSnapshot>,
    pub outbox_items: &'a [OutboxItem],
    pub pending_echo: Option<&'a PendingUserEcho>,
    pub exported_runbooks: &'a BTreeMap<String, RunbookDeliveryView>,
    pub active_copied_key: Option<&'a str>,
    pub expanded_folds: &'a BTreeSet<String>,
    pub collapsed_active_folds: &'a BTreeSet<String>,
    pub local_notices: &'a [String],
    pub secret_buffer: Option<&'a TuiSecretBuffer>,
    pub secret_focused: bool,
    pub spinner_frame: usize,
}

pub struct ConversationBuildOutput {
    pub lines: Vec<ConvLine>,
    pub pending_bitlocker: Option<PendingBitlockerInfo>,
    pub has_history_messages: bool,
}

enum ProcessEntry {
    Thinking {
        block_id: String,
        text: String,
    },
    Tool {
        call: Box<ToolCallInput>,
        result: Option<Box<ToolResultInput>>,
        entry_id: Option<String>,
        live: bool,
        pending_bitlocker: Option<BitLockerRequestKind>,
    },
}

/// Builds the full logical-to-wrapped conversation line list with stable block anchors
/// and hit targets for mouse clicks, single-layer Process folding, runbook export, and BitLocker.
pub fn build_conversation_lines(input: &ConversationBuildInput<'_>) -> ConversationBuildOutput {
    let empty_ctx = BTreeMap::new();
    build_with_cache(input, None, &empty_ctx)
}

pub(crate) fn build_with_cache(
    input: &ConversationBuildInput<'_>,
    mut cache: Option<&mut BlockLayoutCache>,
    context_readouts: &BTreeMap<usize, ContextReadout>,
) -> ConversationBuildOutput {
    let width = input.width.max(20);
    let inset = content_inset(width);
    let inner_w = width.saturating_sub(inset * 2).max(12);
    let palette = input.palette;
    let mut lines: Vec<ConvLine> = Vec::new();
    let mut pending_bitlocker: Option<PendingBitlockerInfo> = None;

    let has_messages = !input.outbox_items.is_empty()
        || input.pending_echo.is_some()
        || input.session.is_some_and(|s| {
            !s.entries.is_empty()
                || !s.messages.is_empty()
                || s.streaming_assistant.is_some()
                || !s.active_tools.is_empty()
                || s.compacting
        });

    // 1. Branding header
    let mut branding_in = input.branding.clone();
    if has_messages {
        branding_in.elapsed_secs = None;
    }
    let header_lines = render_branding_header(width, &branding_in, palette);
    let art_span = branding_art_span(width);
    for (idx, l) in header_lines.into_iter().enumerate() {
        let mut cl = ConvLine::plain("branding-header", idx, l);
        if let Some(span) = art_span
            && idx >= span.first_line_idx
            && idx < span.first_line_idx + span.line_count
        {
            cl.branding_art = Some(BrandingArtRow {
                index: (idx - span.first_line_idx) as u8,
                total: span.line_count as u8,
                col_start: span.col_start,
                col_end: span.col_end,
            });
        }
        lines.push(cl);
    }
    lines.push(ConvLine::plain("branding-gap", 0, Line::default()));

    // 2. Session entries/messages + streaming assistant + unified Process & Compaction tool folds (`ADR-039`)
    if let Some(snap) = input.session {
        let pending: Vec<_> = pending_bitlocker_requests(snap.bitlocker.as_ref()).collect();

        let mut persisted_ids = BTreeMap::new();
        for entry in snap.entries.iter() {
            if let Some((message, id)) = entry
                .get("message")
                .zip(entry.get("id").and_then(Value::as_str))
                && let Some((role, timestamp)) = message
                    .get("role")
                    .and_then(Value::as_str)
                    .zip(message.get("timestamp").and_then(Value::as_u64))
            {
                persisted_ids.insert((role, timestamp), id);
            }
        }

        // Prefer full chronological `entries` (preserves pre-compaction history and `compactionSummary`)
        // while falling back to `messages` when `entries` is empty.
        let mut all_msgs: Vec<(Option<&str>, &Value)> = if !snap.entries.is_empty() {
            snap.entries
                .iter()
                .filter_map(|entry| {
                    let msg = entry.get("message")?;
                    Some((entry.get("id").and_then(Value::as_str), msg))
                })
                .collect()
        } else {
            snap.messages
                .iter()
                .map(|msg| {
                    let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
                    let eid = msg
                        .get("timestamp")
                        .and_then(Value::as_u64)
                        .and_then(|t| persisted_ids.get(&(role, t)).copied());
                    (eid, msg)
                })
                .collect()
        };

        if let Some(ref streaming) = snap.streaming_assistant {
            let stream_id = streaming
                .get("id")
                .or_else(|| streaming.get("message").and_then(|m| m.get("id")))
                .and_then(Value::as_str);
            let replaced = stream_id.is_some_and(|sid| {
                if let Some((eid, slot)) = all_msgs.last_mut()
                    && *eid == Some(sid)
                {
                    *slot = streaming;
                    true
                } else {
                    false
                }
            });
            if !replaced {
                all_msgs.push((stream_id, streaming));
            }
        }

        let mut tool_results: BTreeMap<String, ToolResultInput> = BTreeMap::new();
        for (_, msg) in &all_msgs {
            if msg.get("role").and_then(Value::as_str) == Some("toolResult") {
                let tr = ToolResultInput::from_message_json(msg);
                if let Some(id) = tr.tool_call_id.clone() {
                    tool_results.insert(id, tr);
                }
            }
        }

        let mut ends_of_turn = BTreeSet::new();
        let mut last_assistant = None;
        for (index, (_, message)) in all_msgs.iter().enumerate() {
            match message.get("role").and_then(Value::as_str) {
                Some("assistant") => last_assistant = Some(index),
                Some("user") | Some("compactionSummary") | Some("branchSummary") => {
                    ends_of_turn.extend(last_assistant.take())
                }
                _ => {}
            }
        }
        if !snap.running {
            ends_of_turn.extend(last_assistant);
        }

        let mut pending_process: Vec<ProcessEntry> = Vec::new();
        let mut user_turn_idx = 0usize;
        let mut turn_group_idx = 0usize;
        let mut rendered_active_retry_error = false;
        let now_ms_val = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let tool_owners: BTreeMap<_, _> =
            snap.entries.iter().flat_map(assistant_tool_calls).collect();

        let flush_process = |entries: &mut Vec<ProcessEntry>,
                             turn_ordinal: usize,
                             turn_idx: &mut usize,
                             is_turn_running: bool,
                             cache: &mut Option<&mut BlockLayoutCache>,
                             lines: &mut Vec<ConvLine>| {
            if entries.is_empty() {
                return;
            }
            *turn_idx += 1;
            let batch = std::mem::take(entries);
            render_process_group(
                batch,
                &snap.id,
                turn_ordinal,
                *turn_idx,
                is_turn_running,
                snap.active_turn_started_ms,
                width,
                inset,
                palette,
                input,
                cache.as_deref_mut(),
                lines,
            );
        };

        for (msg_idx, (entry_id, msg)) in all_msgs.iter().enumerate() {
            let entry_id = *entry_id;
            let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
            let fallback_id = format!("partial-{msg_idx}");
            let block_message_id = entry_id.unwrap_or(&fallback_id);

            match role {
                "user" => {
                    flush_process(
                        &mut pending_process,
                        user_turn_idx,
                        &mut turn_group_idx,
                        false,
                        &mut cache,
                        &mut lines,
                    );
                    user_turn_idx += 1;
                    turn_group_idx = 0;
                    render_user_message(
                        &format!("user-{block_message_id}"),
                        msg,
                        width,
                        inset,
                        palette,
                        input.active_copied_key,
                        &mut lines,
                    );
                }
                "compactionSummary" => {
                    flush_process(
                        &mut pending_process,
                        user_turn_idx,
                        &mut turn_group_idx,
                        false,
                        &mut cache,
                        &mut lines,
                    );
                    user_turn_idx += 1;
                    turn_group_idx = 0;
                    let raw_summary = msg
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    let summary_text = if raw_summary.is_empty() {
                        "已完成上下文压缩，较早对话已整理为摘要。"
                    } else {
                        raw_summary
                    };
                    let tokens_before =
                        msg.get("tokensBefore").and_then(Value::as_u64).unwrap_or(0);
                    render_compaction_summary_fold(
                        &format!("compact-{block_message_id}"),
                        &snap.id,
                        summary_text,
                        tokens_before,
                        width,
                        inset,
                        palette,
                        input.active_copied_key,
                        input.expanded_folds,
                        cache.as_deref_mut(),
                        &mut lines,
                    );
                }
                "assistant" => {
                    let parts = msg
                        .get("content")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let mut assistant_plain_text = String::new();
                    let is_latest_msg = msg_idx + 1 == all_msgs.len();
                    let turn_live = is_latest_msg && snap.running;

                    for (part_idx, part) in parts.iter().enumerate() {
                        let ptype = part.get("type").and_then(Value::as_str).unwrap_or("");
                        match ptype {
                            "thinking" => {
                                let thinking = part
                                    .get("thinking")
                                    .or_else(|| part.get("text"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .trim();
                                if !thinking.is_empty() {
                                    pending_process.push(ProcessEntry::Thinking {
                                        block_id: format!("think-{block_message_id}-{part_idx}"),
                                        text: thinking.to_owned(),
                                    });
                                }
                            }
                            "toolCall" => {
                                let call = parse_tool_call(part, &snap.active_tools);
                                let res = tool_results.get(&call.id).cloned();
                                let owner_entry =
                                    tool_owners.get(call.id.as_str()).map(|&id| id.to_owned());
                                let live = snap.active_tools.contains_key(&call.id)
                                    || (turn_live && res.is_none());
                                if is_runbook_tool_name(&call.name) {
                                    flush_process(
                                        &mut pending_process,
                                        user_turn_idx,
                                        &mut turn_group_idx,
                                        false,
                                        &mut cache,
                                        &mut lines,
                                    );
                                    render_standalone_runbook_block(
                                        &call,
                                        res.as_ref(),
                                        owner_entry.as_deref().or(entry_id),
                                        live,
                                        input.exported_runbooks.get(&call.id),
                                        input.active_copied_key,
                                        width,
                                        inset,
                                        palette,
                                        input.spinner_frame,
                                        &mut lines,
                                    );
                                } else {
                                    let request = if res.is_none() {
                                        pending
                                            .iter()
                                            .find(|request| request.tool_call_id == call.id)
                                    } else {
                                        None
                                    };
                                    let pending_bl_kind =
                                        request.filter(|r| !r.is_expired()).map(|r| r.kind);
                                    if pending_bitlocker.is_none()
                                        && let Some(request) = request.filter(|r| {
                                            r.kind == BitLockerRequestKind::Password
                                                && !r.is_expired()
                                        })
                                    {
                                        pending_bitlocker = Some(request.clone());
                                    }
                                    pending_process.push(ProcessEntry::Tool {
                                        call: Box::new(call),
                                        result: res.map(Box::new),
                                        entry_id: owner_entry,
                                        live,
                                        pending_bitlocker: pending_bl_kind,
                                    });
                                }
                            }
                            "text" => {
                                let text = part.get("text").and_then(Value::as_str).unwrap_or("");
                                if !text.trim().is_empty() {
                                    flush_process(
                                        &mut pending_process,
                                        user_turn_idx,
                                        &mut turn_group_idx,
                                        false,
                                        &mut cache,
                                        &mut lines,
                                    );
                                    if !assistant_plain_text.is_empty() {
                                        assistant_plain_text.push('\n');
                                    }
                                    assistant_plain_text.push_str(text);
                                    let bid = format!("asst-{block_message_id}-{part_idx}");
                                    let md_lines = match cache.as_deref_mut() {
                                        Some(cache) => {
                                            cache.markdown(&snap.id, &bid, text, inner_w, palette)
                                        }
                                        None => {
                                            render_markdown_lines(text, inner_w, palette).into()
                                        }
                                    };
                                    let mut logical_offset = 0usize;
                                    for (li, mdl) in md_lines.iter().cloned().enumerate() {
                                        let is_blank_separator = mdl.heading_level.is_none()
                                            && !mdl.compact_rule
                                            && mdl.quote_rail_col.is_none()
                                            && mdl.copy_tag.is_none()
                                            && mdl.copy_slice.is_none()
                                            && mdl.line.spans.iter().all(|s| {
                                                s.content.trim().is_empty() && s.style.bg.is_none()
                                            });
                                        let mut cl = ConvLine::plain(
                                            bid.clone(),
                                            li,
                                            if is_blank_separator {
                                                Line::default()
                                            } else {
                                                prepend_indent(mdl.line, inset)
                                            },
                                        );
                                        cl.heading_level = mdl.heading_level;
                                        cl.table_header = mdl.table_header;
                                        cl.compact_spacer = is_blank_separator;
                                        cl.height_units = markdown_line_height_units(
                                            mdl.heading_level,
                                            is_blank_separator,
                                            mdl.compact_rule,
                                        );
                                        cl.quote_rail_col =
                                            mdl.quote_rail_col.map(|c| c + inset as u16);
                                        cl.logical_offset = logical_offset;
                                        if let Some(mut copy) = mdl.copy_slice {
                                            copy.start_col += inset;
                                            logical_offset += copy.text.chars().count().max(1)
                                                + usize::from(!copy.soft_continuation);
                                            cl.copy_slice = Some(copy);
                                        } else {
                                            logical_offset += 1;
                                        }
                                        if let Some((cs, _ce, code_body)) = mdl.copy_tag {
                                            let copy_key = format!("md-code-{bid}-{li}");
                                            if input.active_copied_key == Some(copy_key.as_str())
                                                && let Some(last) = cl.line.spans.last_mut()
                                            {
                                                last.content = icons::COD_CHECK.into();
                                                last.style = Style::default()
                                                    .fg(palette.text_primary.to_ratatui());
                                            }
                                            let (col_start, col_end) = icon_hit_cols(
                                                usize::from(cs) + inset,
                                                inset,
                                                width,
                                            );
                                            cl.hits.push(LineHit {
                                                col_start,
                                                col_end,
                                                action: HitAction::CopyText {
                                                    key: copy_key,
                                                    text: code_body,
                                                },
                                            });
                                        }
                                        lines.push(cl);
                                    }
                                    lines.push(ConvLine::spacer(format!("{bid}-gap"), 0));
                                }
                            }
                            _ => {}
                        }
                    }

                    // 3A-level server/gateway error stored on assistant message (never on user abort)
                    let is_user_aborted =
                        msg.get("stopReason").and_then(Value::as_str) == Some("aborted");
                    if !is_user_aborted
                        && let Some(err_msg) = msg
                            .get("errorMessage")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                    {
                        let is_tail_retry =
                            msg_idx + 1 == all_msgs.len() && snap.auto_retry.is_some();
                        flush_process(
                            &mut pending_process,
                            user_turn_idx,
                            &mut turn_group_idx,
                            is_tail_retry && snap.running,
                            &mut cache,
                            &mut lines,
                        );
                        let bid = format!("asst-err-{block_message_id}");
                        let provider = msg.get("provider").and_then(Value::as_str);
                        let error = if is_tail_retry {
                            rendered_active_retry_error = true;
                            cst_client::conversation::format_assistant_error_with_retry(
                                provider,
                                err_msg,
                                snap.auto_retry.as_ref(),
                                now_ms_val,
                            )
                        } else {
                            cst_client::conversation::format_assistant_error(provider, err_msg)
                        };
                        let st = Style::default().fg(palette.status_danger.to_ratatui());
                        let mut err_idx = 0usize;
                        for (line, mut copy) in wrap_mapped(
                            &[Span::styled(error.headline.clone(), st)],
                            inner_w,
                            "",
                            "",
                        ) {
                            let mut cl =
                                ConvLine::plain(bid.clone(), err_idx, prepend_indent(line, inset));
                            copy.start_col += inset;
                            cl.copy_slice = Some(copy);
                            lines.push(cl);
                            err_idx += 1;
                        }
                        if let Some(detail) = error.raw_detail {
                            let expanded = input.expanded_folds.contains(&bid);
                            let glyph = if expanded {
                                icons::COD_CHEVRON_DOWN
                            } else {
                                icons::COD_CHEVRON_RIGHT
                            };
                            let label = format!("{glyph} 详情");
                            let mut row = ConvLine::plain(
                                bid.clone(),
                                err_idx,
                                prepend_indent(
                                    Line::from(Span::styled(
                                        label.clone(),
                                        Style::default().fg(palette.text_secondary.to_ratatui()),
                                    )),
                                    inset,
                                ),
                            );
                            err_idx += 1;
                            row.guide_rail_col = expanded.then_some(inset as u16);
                            row.hits.push(LineHit {
                                col_start: inset as u16,
                                col_end: (inset + label.width()) as u16,
                                action: HitAction::ToggleFold(bid.clone()),
                            });
                            lines.push(row);
                            if expanded {
                                let detail_prefix = format!("{}  ", " ".repeat(inset));
                                for (line, copy) in wrap_mapped(
                                    &[Span::styled(detail.clone(), st)],
                                    inner_w.saturating_sub(2).max(8),
                                    &detail_prefix,
                                    &detail_prefix,
                                ) {
                                    let mut dl = ConvLine::plain(bid.clone(), err_idx, line);
                                    err_idx += 1;
                                    dl.guide_rail_col = Some(inset as u16);
                                    dl.copy_slice = Some(copy);
                                    lines.push(dl);
                                }
                            }
                        }
                    }

                    // Turn summary line on the final assistant message
                    if ends_of_turn.contains(&msg_idx) {
                        flush_process(
                            &mut pending_process,
                            user_turn_idx,
                            &mut turn_group_idx,
                            false,
                            &mut cache,
                            &mut lines,
                        );
                        if let Some(summary_line) = build_real_turn_summary(
                            block_message_id,
                            msg,
                            snap.usage.as_ref().filter(|usage| {
                                entry_id.is_some()
                                    && usage.get("sourceEntryId").and_then(Value::as_str)
                                        == entry_id
                            }),
                            inner_w,
                            inset,
                            palette,
                            input.active_copied_key,
                            &assistant_plain_text,
                        ) {
                            // Replace trailing blank spacer with a crisp 1px `$border-subtle`
                            // hairline separator (`l92MsD` / `UtE9n`), avoiding a chunky 24px text row.
                            if lines
                                .last()
                                .is_some_and(|l| l.line.spans.is_empty() && l.hits.is_empty())
                            {
                                lines.pop();
                            }
                            let mut rule_spacer =
                                ConvLine::spacer(format!("turn-rule-{block_message_id}"), 0);
                            rule_spacer.bottom_rule = Some((
                                inset as u16,
                                (inset + inner_w).min(width) as u16,
                                palette.border_subtle,
                            ));
                            lines.push(rule_spacer);
                            let mut sl = summary_line;
                            sl.height_units = 3;
                            lines.push(sl);
                        }
                        lines.push(ConvLine::spacer(format!("turn-gap-{block_message_id}"), 0));
                    }
                }
                _ => {}
            }
        }
        flush_process(
            &mut pending_process,
            user_turn_idx,
            &mut turn_group_idx,
            snap.running,
            &mut cache,
            &mut lines,
        );

        if !rendered_active_retry_error && let Some(ref retry) = snap.auto_retry {
            let error = cst_client::conversation::format_assistant_error_with_retry(
                None,
                &retry.error_message,
                Some(retry),
                now_ms_val,
            );
            let st = Style::default().fg(palette.text_secondary.to_ratatui());
            let bid = format!("asst-retry-{}", retry.attempt);
            for (err_idx, (line, mut copy)) in
                wrap_mapped(&[Span::styled(error.headline.clone(), st)], inner_w, "", "")
                    .into_iter()
                    .enumerate()
            {
                let mut cl = ConvLine::plain(bid.clone(), err_idx, prepend_indent(line, inset));
                copy.start_col += inset;
                cl.copy_slice = Some(copy);
                lines.push(cl);
            }
        }

        if snap.compacting {
            render_active_compacting_fold(
                width,
                inset,
                palette,
                input.collapsed_active_folds,
                input.spinner_frame,
                &mut lines,
            );
        }

        // Detect any non-password BitLocker confirmations too
        if pending_bitlocker.is_none()
            && let Some(req) = pending.into_iter().find(|r| !r.is_expired())
        {
            pending_bitlocker = Some(req);
        }

        // Pending BitLocker interactive prompt (decrypt/parameter inline confirmation,
        // or password prompt rendered cleanly for both headless assertions & interactive focus)
        if let Some(ref bl) = pending_bitlocker {
            render_pending_bitlocker_prompt(
                bl,
                input.secret_buffer,
                input.secret_focused,
                width,
                palette,
                &mut lines,
            );
        }
    }

    // 3. Optimistic SessionOutbox items (`Sending` / `PausedStorageFull` / `Recovered`; `ADR-041`)
    for item in input.outbox_items {
        render_outbox_item(
            item,
            width,
            inset,
            palette,
            input.active_copied_key,
            input.spinner_frame,
            &mut lines,
        );
    }
    if input.outbox_items.is_empty()
        && let Some(echo) = input.pending_echo
    {
        render_pending_echo(
            echo,
            width,
            inset,
            palette,
            input.active_copied_key,
            input.spinner_frame,
            &mut lines,
        );
    }

    // 4. Local ephemeral notices (e.g. `/help` quick reference, `/context` `FJvL8` 2-row card)
    for (idx, note) in input.local_notices.iter().enumerate() {
        let bid = format!("local-notice-{idx}");
        if let Some(readout) = context_readouts.get(&idx) {
            push_context_card_lines(&bid, readout, width, inset, palette, &mut lines);
            continue;
        }
        if note.starts_with("当前上下文 ") && note.lines().count() == 2 {
            let parsed = parse_plain_context_notice(note);
            push_context_card_lines(&bid, &parsed, width, inset, palette, &mut lines);
            continue;
        }
        for (li, mdl) in render_markdown_lines(note, width, palette)
            .into_iter()
            .enumerate()
        {
            let is_blank_separator = mdl.heading_level.is_none()
                && !mdl.compact_rule
                && mdl.quote_rail_col.is_none()
                && mdl.copy_tag.is_none()
                && mdl.copy_slice.is_none()
                && mdl
                    .line
                    .spans
                    .iter()
                    .all(|s| s.content.trim().is_empty() && s.style.bg.is_none());
            let mut cl = ConvLine::plain(
                bid.clone(),
                li,
                if is_blank_separator {
                    Line::default()
                } else {
                    mdl.line
                },
            );
            cl.heading_level = mdl.heading_level;
            cl.table_header = mdl.table_header;
            cl.compact_spacer = is_blank_separator;
            cl.height_units =
                markdown_line_height_units(mdl.heading_level, is_blank_separator, mdl.compact_rule);
            cl.quote_rail_col = mdl.quote_rail_col;
            cl.copy_slice = mdl.copy_slice;
            lines.push(cl);
        }
    }

    ConversationBuildOutput {
        lines,
        pending_bitlocker,
        has_history_messages: has_messages,
    }
}

fn parse_plain_context_notice(note: &str) -> ContextReadout {
    let mut it = note.lines();
    let raw0 = it.next().unwrap_or("");
    let raw1 = it.next().unwrap_or("");
    let prefix = "当前上下文 ";
    let rest = raw0.strip_prefix(prefix).unwrap_or(raw0);
    let bar_end_byte = rest
        .char_indices()
        .find(|&(_, ch)| ch != '█' && ch != '░')
        .map(|(i, _)| i)
        .unwrap_or(rest.len());
    let bar_str = &rest[..bar_end_byte];
    let suffix = rest[bar_end_byte..].to_owned();
    let occ_cnt = bar_str.chars().filter(|&c| c == '█').count() as u64;
    let free_cnt = bar_str.chars().filter(|&c| c == '░').count() as u64;
    let segments = if occ_cnt == 0 && free_cnt == 0 {
        vec![ContextBarSegment {
            kind: ContextSegmentKind::Free,
            cols: 0,
            tokens: 1,
        }]
    } else {
        vec![
            ContextBarSegment {
                kind: ContextSegmentKind::Tools,
                cols: 0,
                tokens: occ_cnt,
            },
            ContextBarSegment {
                kind: ContextSegmentKind::Free,
                cols: 0,
                tokens: free_cnt,
            },
        ]
    };
    ContextReadout {
        prefix_label: prefix.to_owned(),
        suffix_label: suffix,
        segments,
        total_bar_cols: 0,
        line2_full: raw1.to_owned(),
        line2_compact: raw1.to_owned(),
        line2: raw1.to_owned(),
    }
}

fn push_context_card_lines(
    bid: &str,
    readout: &ContextReadout,
    width: usize,
    inset: usize,
    palette: TuiPalette,
    lines: &mut Vec<ConvLine>,
) {
    let card_left = inset.min(width.saturating_sub(1));
    let card_w = width.saturating_sub(card_left * 2).max(20).min(width);
    let card_right = (card_left + card_w).min(width);
    let pad_x = if card_w >= 40 { 2 } else { 1 };
    let content_start = card_left + pad_x;
    let content_w = card_w.saturating_sub(pad_x * 2).max(16);
    let fitted = readout.fit_to_width(content_w);

    let secondary = Style::default().fg(palette.text_secondary.to_ratatui());
    let primary = Style::default().fg(palette.text_primary.to_ratatui());

    let mut row0_spans = Vec::new();
    if content_start > 0 {
        row0_spans.push(Span::raw(" ".repeat(content_start)));
    }
    row0_spans.push(Span::styled(fitted.prefix_label.clone(), secondary));
    let bar_start_col = (content_start + fitted.prefix_label.width()) as u16;
    let mut paint_segs = [ContextBarPaintSeg::default(); 8];
    let mut paint_count = 0u8;
    for seg in &fitted.segments {
        let color = seg.kind.color(palette);
        if seg.cols > 0 {
            row0_spans.push(Span::styled(
                "█".repeat(seg.cols),
                Style::default().fg(color.to_ratatui()),
            ));
        }
        if seg.tokens > 0 && (paint_count as usize) < 8 {
            paint_segs[paint_count as usize] = ContextBarPaintSeg {
                color,
                weight: seg.tokens,
            };
            paint_count += 1;
        }
    }
    let bar_end_col = bar_start_col.saturating_add(fitted.total_bar_cols as u16);
    row0_spans.push(Span::styled(fitted.suffix_label.clone(), primary));

    let mut row0 = ConvLine::plain(bid.to_owned(), 0, Line::from(row0_spans));
    row0.compact_text = true;
    row0.height_units = 3;
    row0.card_border = Some(CardBorderRow {
        left_col: card_left as u16,
        right_col: card_right as u16,
        color: palette.border_strong,
        fill: Some(palette.bg_shell),
        corner_radius_px: 8,
        top: true,
        bottom: false,
    });
    if bar_end_col > bar_start_col && paint_count > 0 {
        row0.context_bar = Some(ContextBarMeta {
            start_col: bar_start_col,
            end_col: bar_end_col,
            count: paint_count,
            segments: paint_segs,
        });
    }
    lines.push(row0);

    let mut row1_spans = Vec::new();
    if content_start > 0 {
        row1_spans.push(Span::raw(" ".repeat(content_start)));
    }
    row1_spans.push(Span::styled(fitted.line2, secondary));
    let mut row1 = ConvLine::plain(bid.to_owned(), 1, Line::from(row1_spans));
    row1.compact_text = true;
    row1.height_units = 3;
    row1.card_border = Some(CardBorderRow {
        left_col: card_left as u16,
        right_col: card_right as u16,
        color: palette.border_strong,
        fill: Some(palette.bg_shell),
        corner_radius_px: 8,
        top: false,
        bottom: true,
    });
    lines.push(row1);
}

#[allow(clippy::too_many_arguments)]
fn render_process_group(
    batch: Vec<ProcessEntry>,
    session_id: &str,
    user_turn_idx: usize,
    turn_group_idx: usize,
    turn_live: bool,
    active_turn_started_ms: Option<u64>,
    width: usize,
    inset: usize,
    palette: TuiPalette,
    input: &ConversationBuildInput<'_>,
    mut cache: Option<&mut BlockLayoutCache>,
    lines: &mut Vec<ConvLine>,
) {
    if batch.is_empty() {
        return;
    }
    // Turn-invariant fold ID: never mutates across streaming -> persisted `entry_id` transitions
    // or when tool calls append after an initial thinking block.
    let first_id = format!("proc-t{user_turn_idx}-g{turn_group_idx}");
    let is_first_in_turn = turn_group_idx == 1;
    let inner_w = width.saturating_sub(inset * 2).max(12);

    let tool_entries: Vec<&ProcessEntry> = batch
        .iter()
        .filter(|e| matches!(e, ProcessEntry::Tool { .. }))
        .collect();
    let total_tools = tool_entries.len();
    let done_tools = tool_entries
        .iter()
        .filter(|e| {
            matches!(
                e,
                ProcessEntry::Tool {
                    result: Some(_),
                    ..
                }
            )
        })
        .count();
    let any_live_tool = tool_entries.iter().any(|e| {
        matches!(
            e,
            ProcessEntry::Tool {
                result: None,
                live: true,
                ..
            }
        )
    });
    // Stay continuously active throughout a live turn (even during the gap between one tool's
    // result and the next tool call) so the group header never flickers between running and done.
    let is_active = any_live_tool || turn_live;

    // Default collapsed during both AI output and completion to keep the TUI viewport stable;
    // manual expansion uses the same fold ID across the running -> completed transition.
    let expanded = input.expanded_folds.contains(&first_id);
    let toggle_glyph = if expanded {
        icons::COD_CHEVRON_DOWN
    } else {
        icons::COD_CHEVRON_RIGHT
    };
    let glyph_color = if is_active && expanded {
        palette.accent_ink
    } else {
        palette.text_secondary
    };

    let spinner_ch = BRAILLE_SPINNER[input.spinner_frame % BRAILLE_SPINNER.len()];
    let total_elapsed_secs = compute_group_elapsed_secs(&batch);

    let mut active_elapsed = None;
    let summary_label = if is_active {
        let spin_prefix = format!("{spinner_ch} ");
        let mut count_label = if total_tools > 0 && done_tools > 0 && done_tools < total_tools {
            format!("已完成 {done_tools} / {total_tools} 次工具调用")
        } else if total_tools > 0 && done_tools == total_tools {
            format!("已完成 {done_tools} 次工具调用 · 分析中")
        } else if total_tools > 0 {
            format!("正在调用 {total_tools} 个工具")
        } else {
            "思考过程".to_owned()
        };
        if is_first_in_turn && let Some(retry) = input.session.and_then(|s| s.auto_retry.as_ref()) {
            count_label = format!("{count_label} · {}", retry.progress_badge());
        }
        let elapsed_part = if is_first_in_turn {
            active_elapsed = active_turn_started_ms.map(|start| (start, count_label.clone()));
            active_turn_started_ms
                .map(elapsed_secs)
                .or(total_elapsed_secs)
                .map(|s| format!("工作中 {}s · ", s.round().max(0.0) as u64))
                .unwrap_or_default()
        } else {
            String::new()
        };
        (Some(spin_prefix), format!("{elapsed_part}{count_label}"))
    } else if total_tools > 0 {
        let elapsed_part = if is_first_in_turn {
            total_elapsed_secs
                .map(|s| format!("已工作 {s:.1}s · "))
                .unwrap_or_default()
        } else {
            String::new()
        };
        (
            None,
            format!("{elapsed_part}已完成 {total_tools} 次工具调用"),
        )
    } else {
        let elapsed_part = if is_first_in_turn {
            total_elapsed_secs
                .map(|s| format!("已工作 {s:.1}s · "))
                .unwrap_or_default()
        } else {
            String::new()
        };
        (None, format!("{elapsed_part}已思考"))
    };

    let mut head_spans = Vec::new();
    if inset > 0 {
        head_spans.push(Span::raw(" ".repeat(inset)));
    }
    head_spans.push(Span::styled(
        format!("{toggle_glyph} "),
        Style::default().fg(glyph_color.to_ratatui()),
    ));
    if let Some(spin) = summary_label.0 {
        head_spans.push(Span::styled(
            spin,
            Style::default().fg(palette.accent_ink.to_ratatui()),
        ));
    }
    let used_inner_w: usize = head_spans
        .iter()
        .map(|s| s.content.width())
        .sum::<usize>()
        .saturating_sub(inset);
    let label_cut =
        truncate_to_width_ellipsis(&summary_label.1, inner_w.saturating_sub(used_inner_w));
    let label_style = if is_active {
        Style::default()
            .fg(palette.text_primary.to_ratatui())
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(palette.text_secondary.to_ratatui())
    };
    head_spans.push(Span::styled(label_cut, label_style));

    let mut head_line = ConvLine::plain(first_id.clone(), 0, Line::from(head_spans));
    head_line.spinner_span = is_active.then_some(1 + usize::from(inset > 0));
    head_line.active_elapsed = active_elapsed;
    head_line.bottom_rule = Some((
        inset as u16,
        (inset + inner_w).min(width) as u16,
        palette.border_subtle,
    ));
    head_line.hits.push(LineHit {
        col_start: inset as u16,
        col_end: (inset + inner_w).min(u16::MAX as usize) as u16,
        action: HitAction::ToggleFold(first_id.clone()),
    });
    lines.push(head_line);

    if !expanded {
        lines.push(ConvLine::spacer(format!("{first_id}-gap"), 0));
        return;
    }

    lines.push(ConvLine::full_spacer(format!("{first_id}-head-gap"), 0));

    let entry_count = batch.len();
    for (entry_idx, entry) in batch.into_iter().enumerate() {
        match entry {
            ProcessEntry::Thinking { block_id, text } => {
                let st = Style::default()
                    .fg(palette.text_muted.to_ratatui())
                    .add_modifier(Modifier::ITALIC);
                let think_prefix = format!("{}  ", " ".repeat(inset));
                for (li, (l, copy)) in wrap_mapped(
                    &[Span::styled(text, st)],
                    inner_w.saturating_sub(2).max(8),
                    &think_prefix,
                    &think_prefix,
                )
                .into_iter()
                .enumerate()
                {
                    let mut tl = ConvLine::plain(block_id.clone(), li, l);
                    tl.guide_rail_col = Some(inset as u16);
                    tl.copy_slice = Some(copy);
                    lines.push(tl);
                }
            }
            ProcessEntry::Tool {
                call,
                result,
                entry_id,
                live,
                pending_bitlocker,
            } => {
                let tool_block_id = if call.id.is_empty() {
                    format!("{first_id}-tool-{entry_idx}")
                } else {
                    format!("tool-{}", call.id)
                };
                render_flat_tool_entry(
                    &tool_block_id,
                    session_id,
                    &call,
                    result.as_deref(),
                    entry_id.as_deref(),
                    live,
                    pending_bitlocker,
                    width,
                    inset,
                    palette,
                    input.expanded_folds,
                    input.spinner_frame,
                    cache.as_deref_mut(),
                    lines,
                );
            }
        }
        if entry_idx + 1 < entry_count {
            lines.push(ConvLine::full_spacer(
                format!("{first_id}-entry-gap-{entry_idx}"),
                0,
            ));
        }
    }
    lines.push(ConvLine::spacer(format!("{first_id}-end-gap"), 0));
}

fn compute_group_elapsed_secs(batch: &[ProcessEntry]) -> Option<f64> {
    let mut sum_ms = 0u64;
    let mut any = false;
    for entry in batch {
        if let ProcessEntry::Tool {
            result: Some(res), ..
        } = entry
            && let Some(ms) = res
                .details
                .as_ref()
                .and_then(|d| d.get("elapsedMs"))
                .and_then(Value::as_u64)
        {
            sum_ms = sum_ms.saturating_add(ms);
            any = true;
        }
    }
    any.then_some((sum_ms as f64) / 1000.0)
}

/// Renders an active in-progress compaction as a running tool fold with 10-frame Braille spinner (`Ld6j9`).
fn render_active_compacting_fold(
    width: usize,
    inset: usize,
    palette: TuiPalette,
    collapsed_active_folds: &BTreeSet<String>,
    spinner_frame: usize,
    lines: &mut Vec<ConvLine>,
) {
    let fold_id = "compact-active";
    let inner_w = width.saturating_sub(inset * 2).max(12);
    let expanded = !collapsed_active_folds.contains(fold_id);
    let toggle_glyph = if expanded {
        icons::COD_CHEVRON_DOWN
    } else {
        icons::COD_CHEVRON_RIGHT
    };
    let spin_ch = BRAILLE_SPINNER[spinner_frame % BRAILLE_SPINNER.len()];

    let mut head_spans = Vec::new();
    if inset > 0 {
        head_spans.push(Span::raw(" ".repeat(inset)));
    }
    head_spans.push(Span::styled(
        format!("{toggle_glyph} "),
        Style::default().fg(palette.status_warning.to_ratatui()),
    ));
    head_spans.push(Span::styled(
        format!("{spin_ch} "),
        Style::default().fg(palette.status_warning.to_ratatui()),
    ));
    head_spans.push(Span::styled(
        truncate_to_width_ellipsis("正在压缩上下文", inner_w.saturating_sub(4)),
        Style::default()
            .fg(palette.text_primary.to_ratatui())
            .add_modifier(Modifier::BOLD),
    ));

    let mut head = ConvLine::plain(fold_id, 0, Line::from(head_spans));
    head.spinner_span = Some(1 + usize::from(inset > 0));
    head.bottom_rule = Some((
        inset as u16,
        (inset + inner_w).min(width) as u16,
        palette.border_subtle,
    ));
    head.hits.push(LineHit {
        col_start: inset as u16,
        col_end: (inset + inner_w).min(u16::MAX as usize) as u16,
        action: HitAction::ToggleFold(format!("active:{fold_id}")),
    });
    lines.push(head);

    if !expanded {
        lines.push(ConvLine::spacer(format!("{fold_id}-gap"), 0));
        return;
    }

    lines.push(ConvLine::full_spacer(format!("{fold_id}-head-gap"), 0));

    let sig_spans = vec![
        Span::raw(format!("{}  ", " ".repeat(inset))),
        Span::styled(
            format!("{spin_ch} "),
            Style::default().fg(palette.status_warning.to_ratatui()),
        ),
        Span::styled(
            "compact()".to_owned(),
            Style::default().fg(palette.accent_ink.to_ratatui()),
        ),
    ];
    let mut sig_line = ConvLine::plain(format!("{fold_id}-tool"), 0, Line::from(sig_spans));
    sig_line.spinner_span = Some(1);
    sig_line.guide_rail_col = Some(inset as u16);
    lines.push(sig_line);

    push_connected_tree_siblings(
        &format!("{fold_id}-tool"),
        1,
        inner_w,
        inset,
        palette,
        &[(
            "运行中 · 正在将较早对话整理为摘要…".to_owned(),
            Style::default().fg(palette.text_secondary.to_ratatui()),
        )],
        lines,
    );

    lines.push(ConvLine::spacer(format!("{fold_id}-end-gap"), 0));
}

/// Renders a completed `compactionSummary` entry directly as a single-layer collapsible tool fold (`Ld6j9`).
#[allow(clippy::too_many_arguments)]
fn render_compaction_summary_fold(
    fold_id: &str,
    session_id: &str,
    summary_text: &str,
    tokens_before: u64,
    width: usize,
    inset: usize,
    palette: TuiPalette,
    active_copied_key: Option<&str>,
    expanded_folds: &BTreeSet<String>,
    cache: Option<&mut BlockLayoutCache>,
    lines: &mut Vec<ConvLine>,
) {
    let inner_w = width.saturating_sub(inset * 2).max(12);
    let expanded = expanded_folds.contains(fold_id);
    let toggle_glyph = if expanded {
        icons::COD_CHEVRON_DOWN
    } else {
        icons::COD_CHEVRON_RIGHT
    };
    let tok_label = (tokens_before > 0).then(|| format_summary_tokens(tokens_before));
    let header_title = match &tok_label {
        Some(tok) => format!("已完成上下文压缩 · 压缩前 {tok}"),
        None => "已完成上下文压缩".to_owned(),
    };

    let mut head_spans = Vec::new();
    if inset > 0 {
        head_spans.push(Span::raw(" ".repeat(inset)));
    }
    head_spans.push(Span::styled(
        format!("{toggle_glyph} "),
        Style::default().fg(palette.text_secondary.to_ratatui()),
    ));
    head_spans.push(Span::styled(
        truncate_to_width_ellipsis(&header_title, inner_w.saturating_sub(2)),
        Style::default().fg(palette.text_secondary.to_ratatui()),
    ));

    let mut head = ConvLine::plain(fold_id.to_owned(), 0, Line::from(head_spans));
    head.bottom_rule = Some((
        inset as u16,
        (inset + inner_w).min(width) as u16,
        palette.border_subtle,
    ));
    head.hits.push(LineHit {
        col_start: inset as u16,
        col_end: (inset + inner_w).min(u16::MAX as usize) as u16,
        action: HitAction::ToggleFold(fold_id.to_owned()),
    });
    lines.push(head);

    if !expanded {
        lines.push(ConvLine::spacer(format!("{fold_id}-gap"), 0));
        return;
    }

    lines.push(ConvLine::full_spacer(format!("{fold_id}-head-gap"), 0));

    let tool_bid = format!("{fold_id}-tool");
    let sig_raw = match &tok_label {
        Some(tok) => format!("compact(tokensBefore: \"{tok}\")"),
        None => "compact()".to_owned(),
    };
    let copy_key = format!("compact-copy-{fold_id}");
    let (copy_glyph, copy_fg) =
        copy_icon_for(active_copied_key, &copy_key, palette.text_muted, palette);
    let tag_reserve = copy_glyph.width() + 2;
    let sig_avail = inner_w.saturating_sub(4 + tag_reserve).max(8);
    let sig = truncate_to_width_ellipsis(&sig_raw, sig_avail);
    let used_inner = 4 + sig.width();
    let pad = inner_w
        .saturating_sub(used_inner + copy_glyph.width())
        .max(1);
    let copy_col = inset + used_inner + pad;
    let (copy_col_start, copy_col_end) = icon_hit_cols(copy_col, inset, inset + inner_w);

    let sig_spans = vec![
        Span::raw(format!("{}  ", " ".repeat(inset))),
        Span::styled(
            format!("{} ", icons::COD_CHECK),
            Style::default().fg(palette.status_success.to_ratatui()),
        ),
        Span::styled(sig, Style::default().fg(palette.accent_ink.to_ratatui())),
        Span::raw(" ".repeat(pad)),
        Span::styled(
            copy_glyph.to_owned(),
            Style::default().fg(copy_fg.to_ratatui()),
        ),
    ];
    let mut sig_line = ConvLine::plain(tool_bid.clone(), 0, Line::from(sig_spans));
    sig_line.guide_rail_col = Some(inset as u16);
    sig_line.hits.push(LineHit {
        col_start: copy_col_start,
        col_end: copy_col_end,
        action: HitAction::CopyText {
            key: copy_key,
            text: summary_text.to_owned(),
        },
    });
    lines.push(sig_line);

    push_connected_tree_siblings(
        &tool_bid,
        1,
        inner_w,
        inset,
        palette,
        &[(
            "已完成 · 较早对话已整理为摘要".to_owned(),
            Style::default().fg(palette.text_secondary.to_ratatui()),
        )],
        lines,
    );

    let body_indent = inset + 4;
    let body_w = inner_w.saturating_sub(4).max(12);
    let body_bid = format!("{fold_id}-body");
    let md_lines = match cache {
        Some(c) => c.markdown(session_id, &body_bid, summary_text, body_w, palette),
        None => render_markdown_lines(summary_text, body_w, palette).into(),
    };
    if !md_lines.is_empty() {
        let mut detail_gap = ConvLine::spacer(format!("{fold_id}-detail-gap"), 0);
        detail_gap.guide_rail_col = Some(inset as u16);
        lines.push(detail_gap);
    }
    let mut logical_offset = 0usize;
    for (li, mdl) in md_lines.iter().cloned().enumerate() {
        let is_blank_separator = mdl.heading_level.is_none()
            && !mdl.compact_rule
            && mdl.quote_rail_col.is_none()
            && mdl.copy_tag.is_none()
            && mdl.copy_slice.is_none()
            && mdl
                .line
                .spans
                .iter()
                .all(|s| s.content.trim().is_empty() && s.style.bg.is_none());
        let mut cl = ConvLine::plain(
            body_bid.clone(),
            li,
            if is_blank_separator {
                Line::default()
            } else {
                prepend_indent(mdl.line, body_indent)
            },
        );
        cl.heading_level = mdl.heading_level;
        cl.table_header = mdl.table_header;
        cl.compact_spacer = is_blank_separator;
        cl.height_units =
            markdown_line_height_units(mdl.heading_level, is_blank_separator, mdl.compact_rule);
        cl.quote_rail_col = mdl.quote_rail_col.map(|c| c + body_indent as u16);
        cl.guide_rail_col = Some(inset as u16);
        cl.logical_offset = logical_offset;
        if let Some(mut copy) = mdl.copy_slice {
            copy.start_col += body_indent;
            logical_offset +=
                copy.text.chars().count().max(1) + usize::from(!copy.soft_continuation);
            cl.copy_slice = Some(copy);
        } else {
            logical_offset += 1;
        }
        if let Some((cs, _ce, code_body)) = mdl.copy_tag {
            let copy_key = format!("md-code-{body_bid}-{li}");
            if active_copied_key == Some(copy_key.as_str())
                && let Some(last) = cl.line.spans.last_mut()
            {
                last.content = icons::COD_CHECK.into();
                last.style = Style::default().fg(palette.text_primary.to_ratatui());
            }
            let (col_start, col_end) =
                icon_hit_cols(usize::from(cs) + body_indent, body_indent, width);
            cl.hits.push(LineHit {
                col_start,
                col_end,
                action: HitAction::CopyText {
                    key: copy_key,
                    text: code_body,
                },
            });
        }
        lines.push(cl);
    }

    lines.push(ConvLine::spacer(format!("{fold_id}-end-gap"), 0));
}

/// Renders one flat tool item under a `Process` header with `1px` left guide rail,
/// seamless cross-line `├` / `│` / `└` tree connectors, and aligned key-value details (`W9FAp`).
#[allow(clippy::too_many_arguments)]
fn render_flat_tool_entry(
    block_id: &str,
    session_id: &str,
    call: &ToolCallInput,
    result: Option<&ToolResultInput>,
    entry_id: Option<&str>,
    live: bool,
    pending_bitlocker: Option<BitLockerRequestKind>,
    width: usize,
    inset: usize,
    palette: TuiPalette,
    expanded_folds: &BTreeSet<String>,
    spinner_frame: usize,
    cache: Option<&mut BlockLayoutCache>,
    lines: &mut Vec<ConvLine>,
) {
    let inner_w = width.saturating_sub(inset * 2).max(12);
    if call.name == "codemode" {
        render_codemode_flat_tool_entry(
            block_id,
            call,
            result,
            live,
            inner_w,
            inset,
            palette,
            expanded_folds,
            spinner_frame,
            lines,
        );
        return;
    }
    let card = result.map(|r| match cache {
        Some(c) => c.tool_card(session_id, call, r),
        None => std::sync::Arc::new(map_tool(call, r)),
    });
    let (status_glyph, status_color, status_label) =
        if pending_bitlocker.is_some() && result.is_none() {
            ("●", palette.accent_ink, "待确认")
        } else {
            match (&card, result) {
                (Some(c), _) => match c.status {
                    CardStatus::Success => (icons::COD_CHECK, palette.status_success, "已完成"),
                    CardStatus::Degraded => (icons::COD_WARN, palette.status_warning, "已降级"),
                    CardStatus::Error => (icons::COD_CLOSE, palette.status_danger, "失败"),
                },
                (None, Some(r)) if r.is_error => (icons::COD_CLOSE, palette.status_danger, "失败"),
                (None, Some(_)) => (icons::COD_CHECK, palette.status_success, "已完成"),
                (None, None) => ("", palette.accent_ink, "运行中"),
            }
        };
    let icon_owned = if status_glyph.is_empty() {
        format!(
            "{} ",
            BRAILLE_SPINNER[spinner_frame % BRAILLE_SPINNER.len()]
        )
    } else {
        format!("{status_glyph} ")
    };

    let _ = entry_id;
    let detail_expanded = expanded_folds.contains(block_id);
    let has_expandable_detail = result.is_some() || !call.arguments.is_empty();
    let right_tag: Option<(&str, Rgb, HitAction)> = if has_expandable_detail && detail_expanded {
        Some((
            "收起",
            palette.text_secondary,
            HitAction::ToggleFold(block_id.to_owned()),
        ))
    } else {
        None
    };

    let tag_reserve = right_tag.as_ref().map_or(0, |(lbl, _, _)| lbl.width() + 2);
    let sig_avail = inner_w.saturating_sub(4 + tag_reserve).max(8);
    let sig = truncate_to_width_ellipsis(&format_tool_call_sig(call), sig_avail);
    let mut head_spans = vec![
        Span::raw(format!("{}  ", " ".repeat(inset))),
        Span::styled(icon_owned, Style::default().fg(status_color.to_ratatui())),
        Span::styled(
            sig.clone(),
            Style::default().fg(palette.accent_ink.to_ratatui()),
        ),
    ];

    let full_row_start = inset as u16;
    let full_row_end = (inset + inner_w).min(u16::MAX as usize) as u16;
    let mut head = ConvLine::plain(block_id.to_owned(), 0, Line::default());
    head.spinner_span = status_glyph.is_empty().then_some(1);
    head.guide_rail_col = Some(inset as u16);
    if has_expandable_detail {
        head.hits.push(LineHit {
            col_start: full_row_start,
            col_end: full_row_end,
            action: HitAction::ToggleFold(block_id.to_owned()),
        });
    }
    if let Some((tag_lbl, tag_color, tag_action)) = right_tag {
        let used_inner = 4 + sig.width();
        let pad = inner_w.saturating_sub(used_inner + tag_lbl.width()).max(1);
        let col_start = (inset + used_inner + pad) as u16;
        let col_end = (col_start + tag_lbl.width() as u16).min((inset + inner_w) as u16);
        head_spans.push(Span::raw(" ".repeat(pad)));
        head_spans.push(Span::styled(
            tag_lbl.to_owned(),
            Style::default().fg(tag_color.to_ratatui()),
        ));
        if !matches!(tag_action, HitAction::ToggleFold(_)) {
            head.hits.push(LineHit {
                col_start,
                col_end,
                action: tag_action,
            });
        }
    }
    head.line = Line::from(head_spans);
    lines.push(head);

    let elapsed = result
        .and_then(|r| r.details.as_ref())
        .and_then(|d| d.get("elapsedMs"))
        .and_then(Value::as_u64)
        .map(|ms| format!(" · {:.1}s", (ms as f64) / 1000.0))
        .unwrap_or_default();

    let summary_snippet = if let Some(kind) = pending_bitlocker.filter(|_| result.is_none()) {
        match kind {
            BitLockerRequestKind::Password => "等待在安全窗口输入 48 位恢复密码".to_owned(),
            BitLockerRequestKind::Parameter => "等待在确认窗口核对已提供参数并解锁".to_owned(),
            BitLockerRequestKind::Decrypt => "等待在确认窗口确认完整解密".to_owned(),
        }
    } else if let Some(img_note) = extract_image_read_notice(call, result, card.as_deref()) {
        img_note
    } else {
        card.as_deref()
            .and_then(|c| c.blocks.first())
            .map(|b| match b {
                ToolBlock::Fields { rows, .. } => rows
                    .iter()
                    .take(2)
                    .map(|r| format!("{} {}", r.label, r.value))
                    .collect::<Vec<_>>()
                    .join(" · "),
                ToolBlock::Listing { items, .. } => format!("{} 项", items.len()),
                ToolBlock::Text { text, .. } => text.lines().next().unwrap_or("").to_owned(),
                ToolBlock::Commands { items, .. } => format!("共 {} 条命令", items.len()),
                _ => String::new(),
            })
            .unwrap_or_default()
    };

    let sub_text = if pending_bitlocker.is_some() && result.is_none() {
        format!("{status_label} · {summary_snippet}")
    } else if live && result.is_none() {
        if summary_snippet.is_empty() {
            "运行中…".to_owned()
        } else {
            format!("运行中 · {summary_snippet}")
        }
    } else if summary_snippet.is_empty() {
        format!("{status_label}{elapsed}")
    } else {
        format!("{status_label} · {summary_snippet}{elapsed}")
    };

    // Always render summary line with `└` connector inside the left guide rail (`jYuqn`/`W9FAp`).
    let summary_start = lines.len();
    let mut line_idx = push_connected_tree_siblings(
        block_id,
        1,
        inner_w,
        inset,
        palette,
        &[(
            sub_text,
            Style::default().fg(palette.text_secondary.to_ratatui()),
        )],
        lines,
    );
    if has_expandable_detail {
        for line in &mut lines[summary_start..] {
            line.hits.push(LineHit {
                col_start: full_row_start,
                col_end: full_row_end,
                action: HitAction::ToggleFold(block_id.to_owned()),
            });
        }
    }

    if detail_expanded {
        let detail_start = lines.len();
        if let Some(ref c) = card {
            let before = lines.len();
            push_aligned_tool_details(block_id, &mut line_idx, inner_w, inset, palette, c, lines);
            if lines.len() == before
                && let Some(res) = result
            {
                push_raw_tool_fallback(
                    block_id,
                    &mut line_idx,
                    inner_w,
                    inset,
                    palette,
                    res,
                    lines,
                );
            }
        } else if let Some(res) = result {
            push_raw_tool_fallback(block_id, &mut line_idx, inner_w, inset, palette, res, lines);
        } else if !call.arguments.is_empty() {
            push_tool_arguments_detail(
                block_id,
                &mut line_idx,
                inner_w,
                inset,
                palette,
                call,
                lines,
            );
        }
        if lines.len() > detail_start {
            let mut detail_gap = ConvLine::spacer(format!("{block_id}-detail-gap"), 0);
            detail_gap.guide_rail_col = Some(inset as u16);
            lines.insert(detail_start, detail_gap);
        }
    }
}

/// Emits sibling rows using geometric `├` / `│` / `└` tree connectors so multi-line wraps
/// never leave broken stems or trailing vertical bars after the final sibling (`10.tui.md` §2.2).
fn push_connected_tree_siblings(
    block_id: &str,
    start_line_idx: usize,
    inner_w: usize,
    inset: usize,
    palette: TuiPalette,
    siblings: &[(String, Style)],
    lines: &mut Vec<ConvLine>,
) -> usize {
    let conn_style = Style::default().fg(palette.text_muted.to_ratatui());
    let content_w = inner_w.saturating_sub(4).max(8);
    let mut line_idx = start_line_idx;
    let total = siblings.len();
    let pad_inset = " ".repeat(inset);

    for (idx, (text, style)) in siblings.iter().enumerate() {
        let is_last = idx + 1 == total;
        let first_conn = if is_last { "  └ " } else { "  ├ " };
        let cont_conn = if is_last { "    " } else { "  │ " };
        let wrapped = wrap_plain_text(text, content_w, *style);
        for (wi, wl) in wrapped.into_iter().enumerate() {
            let conn = if wi == 0 { first_conn } else { cont_conn };
            let mut spans = Vec::new();
            if inset > 0 {
                spans.push(Span::raw(pad_inset.clone()));
            }
            spans.push(Span::styled(conn.to_owned(), conn_style));
            spans.extend(wl.spans);
            let mut cl = ConvLine::plain(block_id.to_owned(), line_idx, Line::from(spans));
            cl.guide_rail_col = Some(inset as u16);
            lines.push(cl);
            line_idx += 1;
        }
    }
    line_idx
}

/// Fixed key column width (`6 cols ≈ 57.6px` at `16px` monospace, matching `.pen` `svQJd` `56px`
/// key slot + `1` col gap `≈ 67.2px` vs `56 + 12 = 68px`) so expanded tool details never drift.
const TOOL_DETAIL_KEY_COLS: usize = 6;
const TOOL_DETAIL_KEY_GAP_COLS: usize = 1;

/// Renders aligned key-value and structured details under an expanded tool entry (`W9FAp` `svQJd`).
fn push_aligned_tool_details(
    block_id: &str,
    line_idx: &mut usize,
    inner_w: usize,
    inset: usize,
    palette: TuiPalette,
    card: &cst_client::ToolCardView,
    lines: &mut Vec<ConvLine>,
) {
    let key_st = Style::default().fg(palette.text_muted.to_ratatui());
    let val_st = Style::default().fg(palette.text_primary.to_ratatui());
    let sec_st = Style::default()
        .fg(palette.text_secondary.to_ratatui())
        .add_modifier(Modifier::BOLD);
    let warn_st = Style::default().fg(palette.status_warning.to_ratatui());
    let detail_indent = format!("{}    ", " ".repeat(inset));
    let avail = inner_w.saturating_sub(4).max(8);
    let fixed_key_cols = TOOL_DETAIL_KEY_COLS.min(avail / 2);

    for b in &card.blocks {
        match b {
            ToolBlock::Fields { title, rows, .. } => {
                if let Some(sec_title) = title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    let cut = truncate_to_width_ellipsis(sec_title, avail);
                    let mut cl = ConvLine::plain(
                        block_id.to_owned(),
                        *line_idx,
                        Line::from(vec![
                            Span::raw(detail_indent.clone()),
                            Span::styled(cut, sec_st),
                        ]),
                    );
                    cl.guide_rail_col = Some(inset as u16);
                    lines.push(cl);
                    *line_idx += 1;
                }
                for row in rows.iter().take(12) {
                    let key_cut = truncate_to_width_ellipsis(&row.label, fixed_key_cols);
                    let key_pad =
                        fixed_key_cols.saturating_sub(key_cut.width()) + TOOL_DETAIL_KEY_GAP_COLS;
                    let val_avail = avail.saturating_sub(key_cut.width() + key_pad).max(6);
                    let wrapped = wrap_plain_text(&row.value, val_avail, val_st);
                    let cont_pad = " ".repeat(key_cut.width() + key_pad);
                    for (wi, wl) in wrapped.into_iter().enumerate() {
                        let mut spans = vec![Span::raw(detail_indent.clone())];
                        if wi == 0 {
                            spans.push(Span::styled(key_cut.clone(), key_st));
                            spans.push(Span::raw(" ".repeat(key_pad)));
                        } else {
                            spans.push(Span::raw(cont_pad.clone()));
                        }
                        spans.extend(wl.spans);
                        let mut cl =
                            ConvLine::plain(block_id.to_owned(), *line_idx, Line::from(spans));
                        cl.guide_rail_col = Some(inset as u16);
                        lines.push(cl);
                        *line_idx += 1;
                    }
                }
            }
            ToolBlock::Listing { items, .. } => {
                let siblings: Vec<(String, Style)> = items
                    .iter()
                    .take(10)
                    .map(|item| {
                        let m: Vec<String> = item
                            .metrics
                            .iter()
                            .map(|r| format!("{} {}", r.label, r.value))
                            .collect();
                        let s = if m.is_empty() {
                            item.name.clone()
                        } else {
                            format!("{}  {}", item.name, m.join(" · "))
                        };
                        (s, val_st)
                    })
                    .collect();
                *line_idx = push_connected_tree_siblings(
                    block_id, *line_idx, inner_w, inset, palette, &siblings, lines,
                );
            }
            ToolBlock::Text { text, .. } => {
                for tl in text.lines().filter(|l| !l.trim().is_empty()).take(12) {
                    for wl in wrap_plain_text(tl, avail, val_st) {
                        let mut spans = vec![Span::raw(detail_indent.clone())];
                        spans.extend(wl.spans);
                        let mut cl =
                            ConvLine::plain(block_id.to_owned(), *line_idx, Line::from(spans));
                        cl.guide_rail_col = Some(inset as u16);
                        lines.push(cl);
                        *line_idx += 1;
                    }
                }
            }
            ToolBlock::Notice { text, .. } => {
                for wl in wrap_plain_text(text, avail, warn_st) {
                    let mut spans = vec![Span::raw(detail_indent.clone())];
                    spans.extend(wl.spans);
                    let mut cl = ConvLine::plain(block_id.to_owned(), *line_idx, Line::from(spans));
                    cl.guide_rail_col = Some(inset as u16);
                    lines.push(cl);
                    *line_idx += 1;
                }
            }
            ToolBlock::Commands { items, .. } => {
                let siblings: Vec<(String, Style)> = items
                    .iter()
                    .take(6)
                    .map(|item| {
                        (
                            format!("{} · {}：{}", item.shell, item.summary, item.command),
                            val_st,
                        )
                    })
                    .collect();
                *line_idx = push_connected_tree_siblings(
                    block_id, *line_idx, inner_w, inset, palette, &siblings, lines,
                );
            }
            ToolBlock::Image { mime_type, .. } => {
                let mut cl = ConvLine::plain(
                    block_id.to_owned(),
                    *line_idx,
                    Line::from(vec![
                        Span::raw(detail_indent.clone()),
                        Span::styled(format!("[附图 · {mime_type} · 切回图形可预览]"), val_st),
                    ]),
                );
                cl.guide_rail_col = Some(inset as u16);
                lines.push(cl);
                *line_idx += 1;
            }
        }
    }
}

fn push_raw_tool_fallback(
    block_id: &str,
    line_idx: &mut usize,
    inner_w: usize,
    inset: usize,
    palette: TuiPalette,
    result: &ToolResultInput,
    lines: &mut Vec<ConvLine>,
) {
    let body = if !result.raw_text.trim().is_empty() {
        result.raw_text.clone()
    } else if let Some(details) = &result.details {
        serde_json::to_string_pretty(details).unwrap_or_default()
    } else {
        String::new()
    };
    if body.trim().is_empty() {
        return;
    }
    let val_st = Style::default().fg(palette.text_primary.to_ratatui());
    let detail_indent = format!("{}    ", " ".repeat(inset));
    let avail = inner_w.saturating_sub(4).max(8);
    for raw_line in body.lines().filter(|l| !l.trim().is_empty()).take(16) {
        for wl in wrap_plain_text(raw_line, avail, val_st) {
            let mut spans = vec![Span::raw(detail_indent.clone())];
            spans.extend(wl.spans);
            let mut cl = ConvLine::plain(block_id.to_owned(), *line_idx, Line::from(spans));
            cl.guide_rail_col = Some(inset as u16);
            lines.push(cl);
            *line_idx += 1;
        }
    }
}

fn push_tool_arguments_detail(
    block_id: &str,
    line_idx: &mut usize,
    inner_w: usize,
    inset: usize,
    palette: TuiPalette,
    call: &ToolCallInput,
    lines: &mut Vec<ConvLine>,
) {
    let key_st = Style::default().fg(palette.text_muted.to_ratatui());
    let val_st = Style::default().fg(palette.text_primary.to_ratatui());
    let detail_indent = format!("{}    ", " ".repeat(inset));
    let avail = inner_w.saturating_sub(4).max(8);
    let fixed_key_cols = TOOL_DETAIL_KEY_COLS.min(avail / 2);
    for (k, v) in call.arguments.iter().take(12) {
        let val_str = match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let key_cut = truncate_to_width_ellipsis(k, fixed_key_cols);
        let key_pad = fixed_key_cols.saturating_sub(key_cut.width()) + TOOL_DETAIL_KEY_GAP_COLS;
        let val_avail = avail.saturating_sub(key_cut.width() + key_pad).max(6);
        let wrapped = wrap_plain_text(&val_str, val_avail, val_st);
        let cont_pad = " ".repeat(key_cut.width() + key_pad);
        for (wi, wl) in wrapped.into_iter().enumerate() {
            let mut spans = vec![Span::raw(detail_indent.clone())];
            if wi == 0 {
                spans.push(Span::styled(key_cut.clone(), key_st));
                spans.push(Span::raw(" ".repeat(key_pad)));
            } else {
                spans.push(Span::raw(cont_pad.clone()));
            }
            spans.extend(wl.spans);
            let mut cl = ConvLine::plain(block_id.to_owned(), *line_idx, Line::from(spans));
            cl.guide_rail_col = Some(inset as u16);
            lines.push(cl);
            *line_idx += 1;
        }
    }
}

fn extract_image_read_notice(
    call: &ToolCallInput,
    result: Option<&ToolResultInput>,
    card: Option<&cst_client::ToolCardView>,
) -> Option<String> {
    let res = result?;
    let has_img_block = card.is_some_and(|c| {
        c.blocks
            .iter()
            .any(|b| matches!(b, ToolBlock::Image { .. }))
    });
    if !has_img_block && call.name != "read" {
        return None;
    }
    let details = res.details.as_ref();
    let w = details.and_then(|d| d.get("width")).and_then(Value::as_u64);
    let h = details
        .and_then(|d| d.get("height"))
        .and_then(Value::as_u64);
    if let (Some(w), Some(h)) = (w, h) {
        return Some(format!("[附图 · {w}×{h} · 切回图形可预览]"));
    }
    has_img_block.then(|| "[附图 · 切回图形可预览]".to_owned())
}

fn render_user_message(
    block_id: &str,
    msg: &Value,
    width: usize,
    inset: usize,
    palette: TuiPalette,
    active_copied_key: Option<&str>,
    lines: &mut Vec<ConvLine>,
) {
    let mut text_parts = Vec::new();
    let mut img_paths = Vec::new();
    if let Some(content) = msg.get("content") {
        if let Some(s) = content.as_str() {
            text_parts.push(s.to_owned());
        } else if let Some(arr) = content.as_array() {
            for p in arr {
                match p.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(t) = p.get("text").and_then(Value::as_str) {
                            text_parts.push(t.to_owned());
                        }
                    }
                    Some("image") => {
                        if let Some(path) = p.get("path").and_then(Value::as_str) {
                            img_paths.push(path.to_owned());
                        } else {
                            img_paths.push("[图片附件]".to_owned());
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if !img_paths.is_empty() {
        text_parts.push(img_paths.join(" "));
    }
    let body = cst_client::conversation::format_skill_user_message(&text_parts.join("\n"));

    let bg = palette.user_msg_bg.to_ratatui();
    let fg = palette.user_msg_fg.to_ratatui();
    let copy_key = format!("user-copy-{block_id}");
    let (copy_label, copy_fg) = copy_icon_for(
        active_copied_key,
        &copy_key,
        palette.text_secondary,
        palette,
    );
    let inner_w = width.saturating_sub(inset * 2).max(12);
    let content_budget = inner_w.saturating_sub(copy_label.width() + 2).max(8);
    let wrapped = wrap_mapped(
        &[Span::styled(
            body.clone(),
            Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD),
        )],
        content_budget,
        "",
        "",
    );
    let mut logical_offset = 0;
    for (li, (wl, mut copy)) in wrapped.into_iter().enumerate() {
        let used: usize = wl.spans.iter().map(|s| s.content.width()).sum();
        let mut spans = Vec::new();
        if inset > 0 {
            if !palette.mode.is_dark() {
                spans.push(Span::styled(
                    "▌",
                    Style::default()
                        .fg(palette.accent_solid.to_ratatui())
                        .bg(bg),
                ));
                if inset > 1 {
                    spans.push(Span::styled(" ".repeat(inset - 1), Style::default().bg(bg)));
                }
            } else {
                spans.push(Span::styled(" ".repeat(inset), Style::default().bg(bg)));
            }
        }
        spans.extend(wl.spans);
        let mut cl = ConvLine::plain(block_id.to_owned(), li, Line::default());
        copy.start_col += inset;
        cl.logical_offset = logical_offset;
        logical_offset += copy.text.chars().count().max(1) + usize::from(!copy.soft_continuation);
        cl.copy_slice = Some(copy);
        if li == 0 {
            let right_pad = inner_w.saturating_sub(used + copy_label.width());
            spans.push(Span::styled(" ".repeat(right_pad), Style::default().bg(bg)));
            let cs = inset + used + right_pad;
            spans.push(Span::styled(
                copy_label.to_owned(),
                Style::default().fg(copy_fg.to_ratatui()).bg(bg),
            ));
            if inset > 0 {
                spans.push(Span::styled(" ".repeat(inset), Style::default().bg(bg)));
            } else {
                let tail = width.saturating_sub(cs + copy_label.width());
                if tail > 0 {
                    spans.push(Span::styled(" ".repeat(tail), Style::default().bg(bg)));
                }
            }
            let (col_start, col_end) = icon_hit_cols(cs, inset, width);
            cl.hits.push(LineHit {
                col_start,
                col_end,
                action: HitAction::CopyText {
                    key: copy_key.clone(),
                    text: body.clone(),
                },
            });
        } else {
            let right_pad = width.saturating_sub(inset + used);
            spans.push(Span::styled(" ".repeat(right_pad), Style::default().bg(bg)));
        }
        cl.line = Line::from(spans);
        lines.push(cl);
    }
    lines.push(ConvLine::spacer(format!("{block_id}-gap"), 0));
}

fn parse_tool_call(part: &Value, active_tools: &BTreeMap<String, Value>) -> ToolCallInput {
    let id = part
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let name = part
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("tool")
        .to_owned();
    let arguments = part
        .get("arguments")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut meta = ToolExecutionMeta::default();
    let mut has_meta = false;
    if let Some(exec) = part.get("execution").and_then(Value::as_object) {
        meta.started_at = exec.get("startedAt").and_then(Value::as_u64);
        meta.completed_at = exec
            .get("endedAt")
            .or_else(|| exec.get("completedAt"))
            .and_then(Value::as_u64);
        meta.stage = exec.get("stage").and_then(Value::as_str).map(str::to_owned);
        meta.partial_details = exec.get("partialDetails").cloned();
        has_meta = true;
    }
    if let Some(ev) = active_tools.get(&id) {
        if meta.started_at.is_none() {
            meta.started_at = ev.get("startedAt").and_then(Value::as_u64).or(Some(1));
        }
        if let Some(details) = ev
            .get("partialResult")
            .and_then(|pr| pr.get("details"))
            .filter(|v| !v.is_null())
        {
            meta.partial_details = Some(details.clone());
        }
        has_meta = true;
    }
    ToolCallInput {
        id,
        name,
        arguments,
        execution: has_meta.then_some(meta),
    }
}

fn format_tool_call_sig(call: &ToolCallInput) -> String {
    if call.name == "codemode" {
        let code = call
            .arguments
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("");
        let title = code
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .and_then(|l| l.strip_prefix("//"))
            .map(str::trim)
            .filter(|t| !t.is_empty() && !t.starts_with("@options"))
            .unwrap_or("脚本沙箱");
        return format!("codemode · {title}");
    }
    if call.arguments.is_empty() {
        return format!("{}()", call.name);
    }
    let parts: Vec<String> = call
        .arguments
        .iter()
        .take(3)
        .map(|(k, v)| match v {
            Value::String(s) => format!("{k}: \"{s}\""),
            _ => format!("{k}: {v}"),
        })
        .collect();
    format!("{}({})", call.name, parts.join(", "))
}

/// Renders one `codemode` call inside the TUI `Process` group as a higher-level collapsible
/// normal tool (independent per call, no GUI-style multi-card merging). When expanded, displays
/// syntax-highlighted JS source followed by backend-recognized nested tool rows and output summary.
#[allow(clippy::too_many_arguments)]
fn render_codemode_flat_tool_entry(
    block_id: &str,
    call: &ToolCallInput,
    result: Option<&ToolResultInput>,
    live: bool,
    inner_w: usize,
    inset: usize,
    palette: TuiPalette,
    expanded_folds: &BTreeSet<String>,
    spinner_frame: usize,
    lines: &mut Vec<ConvLine>,
) {
    let Some(SpecialToolView::Codemode {
        status,
        title,
        summary,
        raw,
        code,
        line_count,
        calls,
        images,
        errors,
        elapsed_ms,
        streaming_code,
        ..
    }) = map_special_tool(call, result, live)
    else {
        return;
    };
    let image_count = images.len();
    let error_summary = errors.first().map(String::as_str).unwrap_or("");

    let (status_glyph, status_color, status_label) = match status {
        SpecialStatus::Pending | SpecialStatus::Running => {
            ("", palette.accent_ink, summary.as_str())
        }
        SpecialStatus::Success => (icons::COD_CHECK, palette.status_success, "已完成"),
        SpecialStatus::Degraded => (icons::COD_WARN, palette.status_warning, summary.as_str()),
        SpecialStatus::Error => (icons::COD_CLOSE, palette.status_danger, summary.as_str()),
        SpecialStatus::Interrupted | SpecialStatus::Cancelled => {
            (icons::COD_WARN, palette.text_secondary, "已中止")
        }
        SpecialStatus::Unknown => (icons::COD_WARN, palette.status_warning, "未知"),
    };
    let icon_owned = if status_glyph.is_empty() {
        format!(
            "{} ",
            BRAILLE_SPINNER[spinner_frame % BRAILLE_SPINNER.len()]
        )
    } else {
        format!("{status_glyph} ")
    };

    let detail_expanded = expanded_folds.contains(block_id);
    let has_expandable =
        !code.is_empty() || !calls.is_empty() || !raw.is_empty() || result.is_some();
    let right_tag = (has_expandable && detail_expanded).then_some("收起");
    let tag_reserve = right_tag.map_or(0, |lbl| lbl.width() + 2);
    let sig_avail = inner_w.saturating_sub(4 + tag_reserve).max(8);
    let sig_text = if title.trim().is_empty() {
        "codemode · 脚本沙箱".to_owned()
    } else {
        format!("codemode · {title}")
    };
    let sig = truncate_to_width_ellipsis(&sig_text, sig_avail);
    let mut head_spans = vec![
        Span::raw(format!("{}  ", " ".repeat(inset))),
        Span::styled(icon_owned, Style::default().fg(status_color.to_ratatui())),
        Span::styled(
            sig.clone(),
            Style::default().fg(palette.accent_ink.to_ratatui()),
        ),
    ];

    let full_row_start = inset as u16;
    let full_row_end = (inset + inner_w).min(u16::MAX as usize) as u16;
    let mut head = ConvLine::plain(block_id.to_owned(), 0, Line::default());
    head.spinner_span = status_glyph.is_empty().then_some(1);
    head.guide_rail_col = Some(inset as u16);
    if has_expandable {
        head.hits.push(LineHit {
            col_start: full_row_start,
            col_end: full_row_end,
            action: HitAction::ToggleFold(block_id.to_owned()),
        });
    }
    if let Some(tag_lbl) = right_tag {
        let used_inner = 4 + sig.width();
        let pad = inner_w.saturating_sub(used_inner + tag_lbl.width()).max(1);
        head_spans.push(Span::raw(" ".repeat(pad)));
        head_spans.push(Span::styled(
            tag_lbl.to_owned(),
            Style::default().fg(palette.text_secondary.to_ratatui()),
        ));
    }
    head.line = Line::from(head_spans);
    lines.push(head);

    let mut sub_parts = vec![status_label.to_owned()];
    if streaming_code {
        sub_parts.push(format!("{line_count} 行"));
    } else if !calls.is_empty() {
        sub_parts.push(format!("{} 次调用", calls.len()));
    } else if line_count > 0 {
        sub_parts.push(format!("{line_count} 行"));
    }
    if let Some(ms) = elapsed_ms {
        if ms < 1000 {
            sub_parts.push(format!("{ms}ms"));
        } else {
            sub_parts.push(format!("{:.1}s", (ms as f64) / 1000.0));
        }
    }
    if image_count > 0 {
        sub_parts.push(format!("[含 {image_count} 张附图 · /gui 预览]"));
    }
    let summary_start = lines.len();
    let mut line_idx = push_connected_tree_siblings(
        block_id,
        1,
        inner_w,
        inset,
        palette,
        &[(
            sub_parts.join(" · "),
            Style::default().fg(palette.text_secondary.to_ratatui()),
        )],
        lines,
    );
    if has_expandable {
        for line in &mut lines[summary_start..] {
            line.hits.push(LineHit {
                col_start: full_row_start,
                col_end: full_row_end,
                action: HitAction::ToggleFold(block_id.to_owned()),
            });
        }
    }

    if !detail_expanded {
        return;
    }

    let detail_start = lines.len();
    let pad_inset = " ".repeat(inset);
    let body_indent = format!("{pad_inset}    ");
    let body_w = inner_w.saturating_sub(4).max(8);
    let muted_style = Style::default().fg(palette.text_muted.to_ratatui());
    let sec_style = Style::default().fg(palette.text_secondary.to_ratatui());

    // 1. Expanded JS source with 00H 3-tone syntax highlighting
    if !code.is_empty() {
        let mut header_line = ConvLine::plain(
            block_id.to_owned(),
            line_idx,
            Line::from(vec![
                Span::raw(body_indent.clone()),
                Span::styled(format!("源码 (javascript · {line_count} 行)"), muted_style),
            ]),
        );
        header_line.guide_rail_col = Some(inset as u16);
        lines.push(header_line);
        line_idx += 1;

        let tokenized = crate::code_syntax::tokenize_code_lines(&code, Some("javascript"));
        const MAX_TUI_CODE_LINES: usize = 80;
        let total_code_lines = tokenized.len();
        for (raw_line, line_tokens) in tokenized.into_iter().take(MAX_TUI_CODE_LINES) {
            let styled_spans = style_codemode_js_line(&raw_line, &line_tokens, palette);
            let mut spans = vec![Span::raw(format!("{body_indent}  "))];
            spans.extend(styled_spans);
            let mut cl = ConvLine::plain(block_id.to_owned(), line_idx, Line::from(spans));
            cl.guide_rail_col = Some(inset as u16);
            lines.push(cl);
            line_idx += 1;
        }
        if total_code_lines > MAX_TUI_CODE_LINES {
            let mut more = ConvLine::plain(
                block_id.to_owned(),
                line_idx,
                Line::from(vec![
                    Span::raw(format!("{body_indent}  ")),
                    Span::styled(
                        format!("… 其余 {} 行已省略", total_code_lines - MAX_TUI_CODE_LINES),
                        muted_style,
                    ),
                ]),
            );
            more.guide_rail_col = Some(inset as u16);
            lines.push(more);
            line_idx += 1;
        }
    }

    // 2. Expanded backend-recognized nested tool rows
    if !calls.is_empty() {
        let mut calls_hdr = ConvLine::plain(
            block_id.to_owned(),
            line_idx,
            Line::from(vec![
                Span::raw(body_indent.clone()),
                Span::styled(format!("调用工具 ({} 次)", calls.len()), muted_style),
            ]),
        );
        calls_hdr.guide_rail_col = Some(inset as u16);
        lines.push(calls_hdr);
        line_idx += 1;

        for nested in &calls {
            let (nglyph, ncolor) = match nested.status.as_str() {
                "running" => (
                    BRAILLE_SPINNER[spinner_frame % BRAILLE_SPINNER.len()].to_string(),
                    palette.accent_ink,
                ),
                "error" => (icons::COD_CLOSE.to_owned(), palette.status_danger),
                "cancelled" => (icons::COD_WARN.to_owned(), palette.text_muted),
                _ => (icons::COD_CHECK.to_owned(), palette.status_success),
            };
            let dur = if nested.status == "running" {
                "执行中".to_owned()
            } else if let Some(ms) = nested.duration_ms {
                if ms < 1000 {
                    format!("{ms}ms")
                } else {
                    format!("{:.1}s", (ms as f64) / 1000.0)
                }
            } else {
                String::new()
            };
            let args_budget = body_w
                .saturating_sub(nested.name.width() + dur.width() + 8)
                .max(6);
            let args_str = truncate_to_width_ellipsis(&nested.args_preview, args_budget);
            let mut row_spans = vec![
                Span::raw(format!("{body_indent}  ")),
                Span::styled(
                    format!("{nglyph} "),
                    Style::default().fg(ncolor.to_ratatui()),
                ),
                Span::styled(
                    nested.name.clone(),
                    Style::default().fg(palette.text_primary.to_ratatui()),
                ),
            ];
            if !args_str.is_empty() {
                row_spans.push(Span::styled(format!(" {args_str}"), sec_style));
            }
            if !dur.is_empty() {
                row_spans.push(Span::styled(format!("  {dur}"), muted_style));
            }
            let mut cl = ConvLine::plain(block_id.to_owned(), line_idx, Line::from(row_spans));
            cl.guide_rail_col = Some(inset as u16);
            lines.push(cl);
            line_idx += 1;

            if !nested.image_indices.is_empty() {
                let mut img_cl = ConvLine::plain(
                    block_id.to_owned(),
                    line_idx,
                    Line::from(vec![
                        Span::raw(format!("{body_indent}    └ ")),
                        Span::styled(
                            format!(
                                "[附图 ×{} · 输入 /gui 切回图形预览]",
                                nested.image_indices.len()
                            ),
                            sec_style,
                        ),
                    ]),
                );
                img_cl.guide_rail_col = Some(inset as u16);
                lines.push(img_cl);
                line_idx += 1;
            }
            if let Some(detail_str) = nested.detail.as_deref().filter(|s| !s.is_empty()) {
                let detail_style = if nested.status == "error" {
                    Style::default().fg(palette.status_danger.to_ratatui())
                } else {
                    sec_style
                };
                for snippet in detail_str.lines().take(2) {
                    let trimmed =
                        truncate_to_width_ellipsis(snippet.trim(), body_w.saturating_sub(8).max(8));
                    if trimmed.is_empty() {
                        continue;
                    }
                    let mut d_cl = ConvLine::plain(
                        block_id.to_owned(),
                        line_idx,
                        Line::from(vec![
                            Span::raw(format!("{body_indent}    └ ")),
                            Span::styled(trimmed, detail_style),
                        ]),
                    );
                    d_cl.guide_rail_col = Some(inset as u16);
                    lines.push(d_cl);
                    line_idx += 1;
                }
            }
        }
    }

    // 3. Output / error summary
    let footer_text = if !error_summary.is_empty() {
        Some((
            error_summary,
            Style::default().fg(palette.status_danger.to_ratatui()),
        ))
    } else if !raw.trim().is_empty() {
        Some((raw.trim(), sec_style))
    } else {
        None
    };
    if let Some((text, style)) = footer_text {
        for wrapped in wrap_plain_text(text, body_w.saturating_sub(2).max(8), style)
            .into_iter()
            .take(10)
        {
            let mut spans = vec![Span::raw(format!("{body_indent}  "))];
            spans.extend(wrapped.spans);
            let mut out_cl = ConvLine::plain(block_id.to_owned(), line_idx, Line::from(spans));
            out_cl.guide_rail_col = Some(inset as u16);
            lines.push(out_cl);
            line_idx += 1;
        }
    }
    if lines.len() > detail_start {
        let mut detail_gap = ConvLine::spacer(format!("{block_id}-detail-gap"), 0);
        detail_gap.guide_rail_col = Some(inset as u16);
        lines.insert(detail_start, detail_gap);
    }
}

fn style_codemode_js_line(
    line: &str,
    tokens: &[(std::ops::Range<usize>, crate::code_syntax::CodeTokenKind)],
    palette: TuiPalette,
) -> Vec<Span<'static>> {
    use crate::code_syntax::CodeTokenKind;
    let normal = Style::default().fg(palette.text_primary.to_ratatui());
    if line.is_empty() || tokens.is_empty() {
        return vec![Span::styled(line.to_owned(), normal)];
    }
    let comment_st = Style::default().fg(palette.text_muted.to_ratatui());
    let kw_st = Style::default().fg(palette.accent_ink.to_ratatui());
    let val_st = Style::default().fg(palette.status_success.to_ratatui());
    let op_st = Style::default().fg(palette.text_secondary.to_ratatui());

    let mut spans = Vec::new();
    let mut cursor = 0usize;
    for (range, kind) in tokens {
        if range.start > cursor && range.start <= line.len() {
            spans.push(Span::styled(line[cursor..range.start].to_owned(), normal));
        }
        let end = range.end.min(line.len());
        if range.start < end {
            let st = match kind {
                CodeTokenKind::Comment => comment_st,
                CodeTokenKind::Keyword => kw_st,
                CodeTokenKind::StringLiteral
                | CodeTokenKind::NumberLiteral
                | CodeTokenKind::LiteralValue
                | CodeTokenKind::HyphenFlag
                | CodeTokenKind::SlashSwitch => val_st,
                CodeTokenKind::Pipe | CodeTokenKind::Operator => op_st,
                CodeTokenKind::Path => normal,
            };
            spans.push(Span::styled(line[range.start..end].to_owned(), st));
            cursor = end;
        }
    }
    if cursor < line.len() {
        spans.push(Span::styled(line[cursor..].to_owned(), normal));
    }
    spans
}

/// Select the assistant entry that owns the call. Tool-result entries only refer to it.
pub fn tool_call_entry_id<'a>(entries: &'a [Value], call_id: &str) -> Option<&'a str> {
    entries
        .iter()
        .rev()
        .flat_map(assistant_tool_calls)
        .find_map(|(call, owner)| (call == call_id).then_some(owner))
}

fn assistant_tool_calls(entry: &Value) -> impl Iterator<Item = (&str, &str)> {
    let parts = (|| {
        let owner = entry.get("id")?.as_str()?;
        let message = entry.get("message")?;
        (message.get("role")?.as_str()? == "assistant").then_some(())?;
        Some((owner, message.get("content")?.as_array()?))
    })();
    parts.into_iter().flat_map(|(owner, parts)| {
        parts.iter().filter_map(move |part| {
            (part.get("type")?.as_str()? == "toolCall").then_some(())?;
            Some((part.get("id")?.as_str()?, owner))
        })
    })
}

fn render_pending_bitlocker_prompt(
    bl: &PendingBitlockerInfo,
    secret_buffer: Option<&TuiSecretBuffer>,
    secret_focused: bool,
    width: usize,
    palette: TuiPalette,
    lines: &mut Vec<ConvLine>,
) {
    let bid = format!("bitlocker-pending-{}", bl.request_id);
    if bl.is_expired() {
        lines.push(ConvLine::plain(
            bid,
            0,
            Line::raw("  BitLocker 确认已过期。"),
        ));
        return;
    }
    if bl.kind == BitLockerRequestKind::Password {
        let drive = if bl.drive.is_empty() {
            "目标卷"
        } else {
            &bl.drive
        };
        let prot = bl
            .recovery_key_id
            .as_deref()
            .map(|p| format!(" · 保护器 {p}"))
            .unwrap_or_default();
        lines.push(ConvLine::plain(
            bid.clone(),
            0,
            Line::from(Span::styled(
                truncate_to_width_ellipsis(
                    &format!("  [BitLocker 解锁] 卷 {drive}{prot}（按 Tab 聚焦输入恢复密码）"),
                    width,
                ),
                Style::default()
                    .fg(palette.accent_ink.to_ratatui())
                    .add_modifier(Modifier::BOLD),
            )),
        ));

        let mask = secret_buffer
            .filter(|s| s.request_id == bl.request_id)
            .map(TuiSecretBuffer::masked_display)
            .unwrap_or_default();
        let placeholder = if mask.is_empty() {
            " ".repeat(12)
        } else {
            mask
        };
        let box_style = if secret_focused {
            Style::default()
                .fg(palette.accent_ink.to_ratatui())
                .bg(palette.bg_surface.to_ratatui())
        } else {
            Style::default()
                .fg(palette.text_secondary.to_ratatui())
                .bg(palette.bg_surface.to_ratatui())
        };
        let line_text = truncate_to_width_ellipsis(&format!("  密码：{placeholder}"), width);
        let cells = line_text.width() as u16;
        let mut input_line = ConvLine::plain(bid.clone(), 1, Line::styled(line_text, box_style));
        input_line.hits.push(LineHit {
            col_start: 0,
            col_end: cells,
            action: HitAction::FocusBitlockerInput {
                request_id: bl.request_id.clone(),
            },
        });
        lines.push(input_line);
        push_action_rows(
            &bid,
            2,
            width,
            palette,
            lines,
            [(
                "[取消]",
                HitAction::CancelBitlocker {
                    request_id: bl.request_id.clone(),
                },
            )],
        );

        if let Some(err) = secret_buffer
            .filter(|s| s.request_id == bl.request_id)
            .and_then(|s| s.error_message.as_deref())
        {
            lines.push(ConvLine::plain(
                bid,
                3,
                Line::from(Span::styled(
                    truncate_to_width_ellipsis(&format!("  {err}"), width),
                    Style::default().fg(palette.status_danger.to_ratatui()),
                )),
            ));
        }
    } else {
        let vols = if bl.volumes.is_empty() {
            "全部可枚举加密卷".to_owned()
        } else {
            bl.volumes.join(", ")
        };
        let operation = match bl.kind {
            BitLockerRequestKind::Parameter => "使用已提供参数解锁",
            _ => "完整解密",
        };
        let desc = format!("  [BitLocker {operation}] 目标：{vols}（按 Tab 或点击打开确认窗口）");
        for (count, line) in wrap_plain_text(
            &desc,
            width,
            Style::default()
                .fg(palette.status_warning.to_ratatui())
                .add_modifier(Modifier::BOLD),
        )
        .into_iter()
        .enumerate()
        {
            let line_w = line.width().min(width).max(1) as u16;
            let mut cl = ConvLine::plain(bid.clone(), count, line);
            cl.hits.push(LineHit {
                col_start: 0,
                col_end: line_w,
                action: HitAction::FocusBitlockerInput {
                    request_id: bl.request_id.clone(),
                },
            });
            lines.push(cl);
        }
    }
}

fn render_optimistic_user_body(
    block_id: &str,
    body: &str,
    width: usize,
    inset: usize,
    palette: TuiPalette,
    active_copied_key: Option<&str>,
    lines: &mut Vec<ConvLine>,
) -> usize {
    let bg = palette.user_msg_bg.to_ratatui();
    let fg = palette.user_msg_fg.to_ratatui();
    let copy_key = format!("user-copy-{block_id}");
    let (copy_label, copy_fg) = copy_icon_for(
        active_copied_key,
        &copy_key,
        palette.text_secondary,
        palette,
    );
    let inner_w = width.saturating_sub(inset * 2).max(12);
    let content_budget = inner_w.saturating_sub(copy_label.width() + 2).max(8);
    let wrapped = wrap_mapped(
        &[Span::styled(
            body.to_owned(),
            Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD),
        )],
        content_budget,
        "",
        "",
    );
    let mut logical_offset = 0;
    let count = wrapped.len();
    for (li, (wl, mut copy)) in wrapped.into_iter().enumerate() {
        let used: usize = wl.spans.iter().map(|s| s.content.width()).sum();
        let mut spans = Vec::new();
        if inset > 0 {
            if !palette.mode.is_dark() {
                spans.push(Span::styled(
                    "▌",
                    Style::default()
                        .fg(palette.accent_solid.to_ratatui())
                        .bg(bg),
                ));
                if inset > 1 {
                    spans.push(Span::styled(" ".repeat(inset - 1), Style::default().bg(bg)));
                }
            } else {
                spans.push(Span::styled(" ".repeat(inset), Style::default().bg(bg)));
            }
        }
        spans.extend(wl.spans);
        let mut cl = ConvLine::plain(block_id.to_owned(), li, Line::default());
        copy.start_col += inset;
        cl.logical_offset = logical_offset;
        logical_offset += copy.text.chars().count().max(1) + usize::from(!copy.soft_continuation);
        cl.copy_slice = Some(copy);
        if li == 0 {
            let right_pad = inner_w.saturating_sub(used + copy_label.width());
            spans.push(Span::styled(" ".repeat(right_pad), Style::default().bg(bg)));
            let cs = inset + used + right_pad;
            spans.push(Span::styled(
                copy_label.to_owned(),
                Style::default().fg(copy_fg.to_ratatui()).bg(bg),
            ));
            if inset > 0 {
                spans.push(Span::styled(" ".repeat(inset), Style::default().bg(bg)));
            } else {
                let tail = width.saturating_sub(cs + copy_label.width());
                if tail > 0 {
                    spans.push(Span::styled(" ".repeat(tail), Style::default().bg(bg)));
                }
            }
            let (col_start, col_end) = icon_hit_cols(cs, inset, width);
            cl.hits.push(LineHit {
                col_start,
                col_end,
                action: HitAction::CopyText {
                    key: copy_key.clone(),
                    text: body.to_owned(),
                },
            });
        } else {
            let right_pad = width.saturating_sub(inset + used);
            spans.push(Span::styled(" ".repeat(right_pad), Style::default().bg(bg)));
        }
        cl.line = Line::from(spans);
        lines.push(cl);
    }
    count
}

fn render_pending_echo(
    echo: &PendingUserEcho,
    width: usize,
    inset: usize,
    palette: TuiPalette,
    active_copied_key: Option<&str>,
    spinner_frame: usize,
    lines: &mut Vec<ConvLine>,
) {
    let bid = "outbox-echo";
    let body_lines = render_optimistic_user_body(
        bid,
        &echo.text,
        width,
        inset,
        palette,
        active_copied_key,
        lines,
    );
    lines.push(ConvLine::spacer(format!("{bid}-gap"), 0));
    let spin_ch = BRAILLE_SPINNER[spinner_frame % BRAILLE_SPINNER.len()];
    let status_text = if echo.accepted {
        "思考中…"
    } else {
        "发送中…"
    };
    let mut spans = Vec::new();
    if inset > 0 {
        spans.push(Span::raw(" ".repeat(inset)));
    }
    let spin_idx = spans.len();
    spans.push(Span::styled(
        format!("{spin_ch} "),
        Style::default().fg(palette.accent_ink.to_ratatui()),
    ));
    spans.push(Span::styled(
        status_text.to_owned(),
        Style::default().fg(palette.text_muted.to_ratatui()),
    ));
    let mut line = ConvLine::plain(bid, body_lines, Line::from(spans));
    line.spinner_span = Some(spin_idx);
    lines.push(line);
}

fn render_outbox_item(
    item: &OutboxItem,
    width: usize,
    inset: usize,
    palette: TuiPalette,
    active_copied_key: Option<&str>,
    spinner_frame: usize,
    lines: &mut Vec<ConvLine>,
) {
    let bid = format!("outbox-{}", item.client_message_id);
    let preview = if item.text.trim().is_empty() && !item.images.is_empty() {
        item.images
            .iter()
            .map(|i| i.file_name().unwrap_or("[图片]").to_owned())
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        item.text.clone()
    };
    let body_lines = render_optimistic_user_body(
        &bid,
        &preview,
        width,
        inset,
        palette,
        active_copied_key,
        lines,
    );

    match &item.state {
        OutboxItemState::CreatingSession { .. } | OutboxItemState::Sending => {
            lines.push(ConvLine::spacer(format!("{bid}-gap"), 0));
            let spin_ch = BRAILLE_SPINNER[spinner_frame % BRAILLE_SPINNER.len()];
            let mut spans = Vec::new();
            if inset > 0 {
                spans.push(Span::raw(" ".repeat(inset)));
            }
            let spin_idx = spans.len();
            spans.push(Span::styled(
                format!("{spin_ch} "),
                Style::default().fg(palette.accent_ink.to_ratatui()),
            ));
            spans.push(Span::styled(
                "发送中…".to_owned(),
                Style::default().fg(palette.text_muted.to_ratatui()),
            ));
            let mut line = ConvLine::plain(bid, body_lines, Line::from(spans));
            line.spinner_span = Some(spin_idx);
            lines.push(line);
        }
        OutboxItemState::PausedStorageFull { .. } | OutboxItemState::Recovered => {
            let reason = match &item.state {
                OutboxItemState::Recovered => "已取回，待恢复",
                OutboxItemState::PausedStorageFull { message } if !message.is_empty() => message,
                _ => "本机存储空间已满（507），请清理空间后重试",
            };
            let warn = truncate_to_width_ellipsis(&format!("{} {reason}", icons::COD_WARN), width);
            lines.push(ConvLine::plain(
                bid.clone(),
                1,
                Line::styled(
                    warn,
                    Style::default().fg(palette.status_danger.to_ratatui()),
                ),
            ));
            push_action_rows(
                &bid,
                2,
                width,
                palette,
                lines,
                [
                    (
                        "[编辑]",
                        HitAction::OutboxEdit {
                            session_id: item.session_id.clone(),
                            client_message_id: item.client_message_id.clone(),
                            is_uncertain: false,
                        },
                    ),
                    (
                        "[移除]",
                        HitAction::OutboxRemove {
                            session_id: item.session_id.clone(),
                            client_message_id: item.client_message_id.clone(),
                            is_uncertain: false,
                        },
                    ),
                ],
            );
        }
        OutboxItemState::Uncertain { .. } | OutboxItemState::Failed { .. } => {}
    }
}

fn push_action_rows<const N: usize>(
    block: &str,
    start: usize,
    width: usize,
    palette: TuiPalette,
    lines: &mut Vec<ConvLine>,
    actions: [(&str, HitAction); N],
) {
    let mut line = ConvLine::plain(block.to_owned(), start, Line::default());
    let mut col = 0u16;
    for (label, action) in actions {
        let cells = label.width() as u16;
        if usize::from(col + cells) > width {
            let index = line.block_line_idx + 1;
            lines.push(line);
            line = ConvLine::plain(block.to_owned(), index, Line::default());
            col = 0;
        }
        line.line.spans.push(Span::styled(
            label.to_owned(),
            Style::default().fg(palette.accent_ink.to_ratatui()),
        ));
        line.line.spans.push(Span::raw(" "));
        line.hits.push(LineHit {
            col_start: col,
            col_end: col + cells,
            action,
        });
        col += cells + 1;
    }
    lines.push(line);
}

/// Renders real backend turn summary (`cod-chevron-right 耗时 · Token · 缓存命中率`) with a copy icon (`UtE9n` / `l92MsD`).
#[allow(clippy::too_many_arguments)]
fn build_real_turn_summary(
    block_message_id: &str,
    msg: &Value,
    session_usage: Option<&Value>,
    inner_w: usize,
    inset: usize,
    palette: TuiPalette,
    active_copied_key: Option<&str>,
    assistant_plain_text: &str,
) -> Option<ConvLine> {
    let aborted = msg.get("stopReason").and_then(Value::as_str) == Some("aborted");
    let steered = !aborted && msg.get("steered").and_then(Value::as_bool) == Some(true);
    let elapsed = msg.get("work").and_then(Value::as_object).and_then(|work| {
        let s = work.get("startedAt").and_then(Value::as_u64)?;
        let e = work.get("endedAt").and_then(Value::as_u64)?;
        (e >= s).then_some(format!("{:.1}s", ((e - s) as f64) / 1000.0))
    });

    let mut rest_parts: Vec<String> = Vec::new();
    if !aborted && let Some(ref el) = elapsed {
        rest_parts.push(el.clone());
    }

    let tokens_obj = session_usage
        .and_then(|u| u.get("tokens"))
        .or_else(|| msg.get("usage"))
        .and_then(Value::as_object);
    if let Some(t) = tokens_obj {
        let inp = t.get("input").and_then(Value::as_u64).unwrap_or(0);
        let out = t.get("output").and_then(Value::as_u64).unwrap_or(0);
        if inp > 0 || out > 0 {
            rest_parts.push(format!(
                "↑{} ↓{}",
                format_summary_tokens(inp),
                format_summary_tokens(out)
            ));
        }
    }
    if let Some(hit) = session_usage
        .and_then(|u| u.get("cacheHitRate"))
        .and_then(Value::as_f64)
    {
        rest_parts.push(format!("缓存 {:.0}%", (hit * 100.0).clamp(0.0, 100.0)));
    }
    if steered {
        rest_parts.push("已转向新指令".to_owned());
    }
    if !aborted && !steered && rest_parts.is_empty() && assistant_plain_text.is_empty() {
        return None;
    }

    let copy_key = format!("turn-summary-copy-{block_message_id}");
    let (copy_lbl, copy_fg) =
        copy_icon_for(active_copied_key, &copy_key, palette.text_muted, palette);
    let budget = inner_w.saturating_sub(copy_lbl.width() + 2);
    let muted_st = Style::default().fg(palette.text_muted.to_ratatui());
    let mut spans = Vec::new();
    if inset > 0 {
        spans.push(Span::raw(" ".repeat(inset)));
    }
    let mut used_w = 0usize;

    if aborted {
        let ab = match elapsed {
            Some(el) => format!("{} 已中止 {el}", icons::COD_CLOSE),
            None => format!("{} 已中止", icons::COD_CLOSE),
        };
        let ab_cut = truncate_to_width_ellipsis(&ab, budget);
        used_w += ab_cut.width();
        spans.push(Span::styled(
            ab_cut,
            Style::default().fg(palette.status_danger.to_ratatui()),
        ));
        if !rest_parts.is_empty() && used_w + 3 < budget {
            let tail = truncate_to_width_ellipsis(
                &format!(" · {}", rest_parts.join(" · ")),
                budget.saturating_sub(used_w),
            );
            used_w += tail.width();
            spans.push(Span::styled(tail, muted_st));
        }
    } else {
        let left = if rest_parts.is_empty() {
            format!("{} 完成", icons::COD_CHEVRON_RIGHT)
        } else {
            format!("{} {}", icons::COD_CHEVRON_RIGHT, rest_parts.join(" · "))
        };
        let left_cut = truncate_to_width_ellipsis(&left, budget);
        used_w += left_cut.width();
        spans.push(Span::styled(left_cut, muted_st));
    }

    let mut cl = ConvLine::plain(
        format!("turn-summary-{block_message_id}"),
        0,
        Line::default(),
    );
    if !assistant_plain_text.is_empty() {
        let pad = inner_w.saturating_sub(used_w + copy_lbl.width()).max(1);
        let cs = inset + used_w + pad;
        spans.push(Span::raw(" ".repeat(pad)));
        spans.push(Span::styled(
            copy_lbl.to_owned(),
            Style::default().fg(copy_fg.to_ratatui()),
        ));
        let (col_start, col_end) = icon_hit_cols(cs, inset, inset + inner_w);
        cl.hits.push(LineHit {
            col_start,
            col_end,
            action: HitAction::CopyText {
                key: copy_key,
                text: assistant_plain_text.to_owned(),
            },
        });
    }
    cl.line = Line::from(spans);
    Some(cl)
}

fn is_runbook_tool_name(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case("runbook")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunbookSafetyTier {
    Safe,
    Low,
    Confirm,
    Unknown,
}

impl RunbookSafetyTier {
    fn from_inputs(level: &str, arg_level: Option<&str>) -> Self {
        let parse = |raw: &str| match raw.trim().to_ascii_lowercase().as_str() {
            "safe" | "安全" => Some(Self::Safe),
            "low" | "较安全" | "低风险" => Some(Self::Low),
            "confirm" | "需确认" | "需人工确认" => Some(Self::Confirm),
            _ => None,
        };
        parse(level)
            .or_else(|| arg_level.and_then(parse))
            .unwrap_or(Self::Unknown)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Safe => "安全",
            Self::Low => "较安全",
            Self::Confirm => "需确认",
            Self::Unknown => "待核对",
        }
    }

    fn text_color(self, palette: TuiPalette) -> Rgb {
        match self {
            Self::Safe => palette.status_success,
            Self::Low => palette.accent_ink,
            Self::Confirm => palette.status_warning,
            Self::Unknown => palette.text_secondary,
        }
    }

    fn border_color(self, palette: TuiPalette) -> Rgb {
        match self {
            Self::Safe => palette.runbook_border_safe,
            Self::Low => palette.runbook_border_low,
            Self::Confirm => palette.runbook_border_confirm,
            Self::Unknown => palette.border_strong,
        }
    }
}

#[test]
fn runbook_legacy_identity_does_not_recommend_the_bundled_engine() {
    assert!(format_runbook_shell_name("powershell", true).contains("重新生成"));
    assert_eq!(format_runbook_shell_name("cmd", true), "cmd");
    assert_eq!(format_runbook_shell_name("pwsh", false), "内置 Pwsh 7");
}

fn format_runbook_shell_name(shell: &str, legacy: bool) -> String {
    match shell.trim().to_ascii_lowercase().as_str() {
        "" | "powershell" | "pwsh" if legacy => "历史 5.1 清单 · 请重新生成后运行".to_owned(),
        "" | "powershell" | "pwsh" => "内置 Pwsh 7".to_owned(),
        "cmd" => "cmd".to_owned(),
        _ => shell.trim().to_owned(),
    }
}

/// Highlights a runbook command in restrained 2-tone monochrome (`$text-primary` main text +
/// `$text-secondary` flags, slash switches, and shell operators on `$bg-surface`), matching `EWBG7`.
fn highlight_runbook_command_monochrome(cmd: &str, palette: TuiPalette) -> Vec<Span<'static>> {
    let bg = palette.bg_surface.to_ratatui();
    let main_st = Style::default()
        .fg(palette.text_primary.to_ratatui())
        .bg(bg);
    let dim_st = Style::default()
        .fg(palette.text_secondary.to_ratatui())
        .bg(bg);

    let mut spans = Vec::new();
    let bytes = cmd.as_bytes();
    let mut i = 0usize;
    let mut expect_command = true;
    let mut after_slash_switch = false;

    while i < bytes.len() {
        let ch = cmd[i..].chars().next().unwrap();
        if ch == '"' || ch == '\'' {
            let quote = ch;
            let start = i;
            i += ch.len_utf8();
            while i < bytes.len() {
                let c = cmd[i..].chars().next().unwrap();
                i += c.len_utf8();
                if c == '\\' && i < bytes.len() {
                    let next = cmd[i..].chars().next().unwrap();
                    i += next.len_utf8();
                    continue;
                }
                if c == quote {
                    break;
                }
            }
            spans.push(Span::styled(cmd[start..i].to_owned(), main_st));
            expect_command = false;
            after_slash_switch = false;
            continue;
        }
        if ch.is_whitespace() {
            let start = i;
            while i < bytes.len() {
                let c = cmd[i..].chars().next().unwrap();
                if !c.is_whitespace() {
                    break;
                }
                i += c.len_utf8();
            }
            spans.push(Span::styled(cmd[start..i].to_owned(), main_st));
            continue;
        }
        if ch == ';' {
            spans.push(Span::styled(";".to_owned(), dim_st));
            i += 1;
            expect_command = true;
            after_slash_switch = false;
            continue;
        }

        if matches!(ch, '|' | '&') {
            let start = i;
            i += 1;
            if i < bytes.len() && bytes[i] == ch as u8 {
                i += 1;
            }
            spans.push(Span::styled(cmd[start..i].to_owned(), dim_st));
            expect_command = true;
            after_slash_switch = false;
            continue;
        }
        // Hyphen flag (`-Recurse`, `-Force`, `-ErrorAction`)
        if !expect_command && ch == '-' {
            let start = i;
            while i < bytes.len() {
                let c = cmd[i..].chars().next().unwrap();
                if c.is_whitespace() || matches!(c, ';' | '|' | '&') {
                    break;
                }
                i += c.len_utf8();
            }
            spans.push(Span::styled(cmd[start..i].to_owned(), dim_st));
            after_slash_switch = false;
            continue;
        }
        // Slash switch (`/hibernate`, `/h`, `/f`)
        if !expect_command && ch == '/' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_alphabetic()
        {
            let start = i;
            while i < bytes.len() {
                let c = cmd[i..].chars().next().unwrap();
                if c.is_whitespace() || matches!(c, ';' | '|' | '&') {
                    break;
                }
                i += c.len_utf8();
            }
            spans.push(Span::styled(cmd[start..i].to_owned(), dim_st));
            after_slash_switch = true;
            continue;
        }
        let start = i;
        while i < bytes.len() {
            let c = cmd[i..].chars().next().unwrap();
            if c.is_whitespace() || matches!(c, '"' | '\'' | ';' | '|' | '&') {
                break;
            }
            i += c.len_utf8();
        }
        let tok = &cmd[start..i];
        let style =
            if after_slash_switch && matches!(tok.to_ascii_lowercase().as_str(), "on" | "off") {
                dim_st
            } else {
                main_st
            };
        expect_command = false;
        after_slash_switch = false;
        spans.push(Span::styled(tok.to_owned(), style));
    }

    if spans.is_empty() {
        spans.push(Span::styled(String::new(), main_st));
    }
    spans
}

#[test]
fn runbook_operators_include_single_ampersand() {
    let command = "& '中文' & echo 1 && echo 2 | cmd || echo 3 &";
    let spans = highlight_runbook_command_monochrome(command, TuiPalette::light());
    assert_eq!(spans.iter().filter(|s| s.content == "&").count(), 3);
    assert_eq!(
        spans.iter().map(|s| s.content.as_ref()).collect::<String>(),
        command
    );
}

fn split_exported_runbook_path(file_path: &str, fallback_name: &str) -> (String, Option<String>) {
    let trimmed = file_path.trim();
    if trimmed.is_empty() {
        return (
            if fallback_name.trim().is_empty() {
                "命令清单.txt".to_owned()
            } else {
                fallback_name.trim().to_owned()
            },
            None,
        );
    }
    if let Some(pos) = trimmed.rfind(['\\', '/']) {
        let dir = &trimmed[..=pos];
        let name = &trimmed[pos + 1..];
        let display_name = if !name.is_empty() {
            name.to_owned()
        } else if !fallback_name.trim().is_empty() {
            fallback_name.trim().to_owned()
        } else {
            trimmed.to_owned()
        };
        let display_dir = (!dir.is_empty()).then(|| dir.to_owned());
        (display_name, display_dir)
    } else {
        (trimmed.to_owned(), None)
    }
}

/// Renders `runbook` as a standalone native TUI card
/// strictly aligned with `cst-pilot-desktop.pen` `IoYJe` -> `EWBG7` (`oas44` / `rA6ln` /
/// `hayR9` / `L0rz3` / `i9rmP9` / `k29Ik1` / `JN24s` / `hLKu8`).
#[allow(clippy::too_many_arguments)]
fn render_standalone_runbook_block(
    call: &ToolCallInput,
    result: Option<&ToolResultInput>,
    entry_id: Option<&str>,
    live: bool,
    local_delivery: Option<&RunbookDeliveryView>,
    active_copied_key: Option<&str>,
    width: usize,
    inset: usize,
    palette: TuiPalette,
    spinner_frame: usize,
    lines: &mut Vec<ConvLine>,
) {
    let projected = map_special_tool(call, result, live);
    let Some(SpecialToolView::Runbook {
        status,
        title,
        summary: _,
        commands,
        level,
        version,
        planned: _,
        delivery,
        legacy_engine,
        errors,
        ..
    }) = projected
    else {
        return;
    };

    let effective_delivery = local_delivery.or(delivery.as_ref());
    let is_exported = effective_delivery.is_some();
    let is_running =
        matches!(status, SpecialStatus::Running | SpecialStatus::Pending) && result.is_none();
    let is_interrupted = status == SpecialStatus::Interrupted && result.is_none();
    let is_error = status == SpecialStatus::Error || is_interrupted;
    let tier =
        RunbookSafetyTier::from_inputs(&level, call.arguments.get("level").and_then(Value::as_str));

    let border_color = if is_running {
        palette.border_strong
    } else if is_error {
        palette.runbook_border_error
    } else {
        tier.border_color(palette)
    };

    let block_id = if call.id.is_empty() {
        "runbook-standalone".to_owned()
    } else {
        format!("runbook-{}", call.id)
    };
    let card_left = inset.min(width.saturating_sub(16) / 2);
    let card_right = width.saturating_sub(card_left);
    let card_w = card_right.saturating_sub(card_left).max(16);
    let outer_pad = " ".repeat(card_left);
    let card_pad = if card_w >= 36 { 2 } else { 1 };
    let inner_w = card_w.saturating_sub(card_pad * 2).max(12);
    let pad_str = " ".repeat(card_pad);
    let card_bg = palette.bg_special.to_ratatui();
    let card_bg_st = Style::default().bg(card_bg);

    let make_border = |top: bool, bottom: bool| {
        Some(CardBorderRow {
            left_col: card_left as u16,
            right_col: card_right as u16,
            color: border_color,
            fill: None,
            corner_radius_px: 0,
            top,
            bottom,
        })
    };

    let make_card_spacer = |line_idx: usize, bottom: bool, divider: bool| {
        let mut cl = ConvLine::spacer(block_id.clone(), line_idx);
        let mut spans = Vec::with_capacity(2);
        if card_left > 0 {
            spans.push(Span::raw(outer_pad.clone()));
        }
        spans.push(Span::styled(" ".repeat(card_w), card_bg_st));
        cl.line = Line::from(spans);
        cl.card_border = make_border(false, bottom);
        if divider {
            cl.bottom_rule = Some((card_left as u16, card_right as u16, palette.border_subtle));
        }
        cl
    };

    let has_running_only_body = is_running && commands.is_empty();
    let has_footer = !has_running_only_body
        && (is_error
            || is_exported
            || is_running
            || (!commands.is_empty()
                && (tier == RunbookSafetyTier::Confirm || entry_id.is_some())));
    let has_body_below_header = has_running_only_body || !commands.is_empty() || has_footer;

    // 1. Header row (`清单头区`, 48px = 4 half-row units): cod-file + title | status/risk
    let display_title = if title.trim().is_empty() {
        "命令清单"
    } else {
        title.trim()
    };

    let mut right_spans: Vec<Span<'static>> = Vec::new();
    let mut right_spinner_offset: Option<usize> = None;
    if is_running {
        let spin = format!(
            "{} ",
            BRAILLE_SPINNER[spinner_frame % BRAILLE_SPINNER.len()]
        );
        right_spinner_offset = Some(0);
        right_spans.push(Span::styled(
            spin,
            Style::default()
                .fg(palette.text_secondary.to_ratatui())
                .bg(card_bg),
        ));
        right_spans.push(Span::styled(
            "生成中".to_owned(),
            Style::default()
                .fg(palette.text_secondary.to_ratatui())
                .bg(card_bg),
        ));
    } else if is_error {
        let err_status = if is_interrupted {
            "已中断"
        } else if !commands.is_empty() || errors.iter().any(|e| e.contains("写入")) {
            "写入失败"
        } else {
            "生成失败"
        };
        right_spans.push(Span::styled(
            err_status.to_owned(),
            Style::default()
                .fg(palette.status_danger.to_ratatui())
                .bg(card_bg)
                .add_modifier(Modifier::BOLD),
        ));
    } else if is_exported {
        right_spans.push(Span::styled(
            tier.label().to_owned(),
            Style::default()
                .fg(tier.text_color(palette).to_ratatui())
                .bg(card_bg)
                .add_modifier(Modifier::BOLD),
        ));
        right_spans.push(Span::styled(
            " · 已导出".to_owned(),
            Style::default()
                .fg(palette.text_muted.to_ratatui())
                .bg(card_bg),
        ));
    } else {
        right_spans.push(Span::styled(
            tier.label().to_owned(),
            Style::default()
                .fg(tier.text_color(palette).to_ratatui())
                .bg(card_bg)
                .add_modifier(Modifier::BOLD),
        ));
        if let Some(v) = version.filter(|&v| v >= 2) {
            right_spans.push(Span::styled(
                format!(" · v{v}"),
                Style::default()
                    .fg(palette.text_muted.to_ratatui())
                    .bg(card_bg),
            ));
        }
    }

    let right_w: usize = right_spans.iter().map(|s| s.content.width()).sum();
    let title_budget = inner_w.saturating_sub(2 + right_w + 2).max(6);
    let title_cut = truncate_to_width_ellipsis(display_title, title_budget);
    let left_used = 2 + title_cut.width();
    let head_gap = inner_w.saturating_sub(left_used + right_w).max(1);

    let mut head_spans = Vec::with_capacity(6 + right_spans.len());
    if card_left > 0 {
        head_spans.push(Span::raw(outer_pad.clone()));
    }
    head_spans.push(Span::styled(pad_str.clone(), card_bg_st));
    head_spans.push(Span::styled(
        format!("{} ", icons::COD_FILE),
        Style::default()
            .fg(palette.text_secondary.to_ratatui())
            .bg(card_bg),
    ));
    head_spans.push(Span::styled(
        title_cut,
        Style::default()
            .fg(palette.text_primary.to_ratatui())
            .bg(card_bg)
            .add_modifier(Modifier::BOLD),
    ));
    head_spans.push(Span::styled(" ".repeat(head_gap), card_bg_st));
    let right_base_idx = head_spans.len();
    head_spans.extend(right_spans);
    let total_head_card_w: usize = head_spans
        .iter()
        .map(|s| s.content.width())
        .sum::<usize>()
        .saturating_sub(card_left);
    if card_w > total_head_card_w {
        head_spans.push(Span::styled(
            " ".repeat(card_w - total_head_card_w),
            card_bg_st,
        ));
    }

    let mut head_line = ConvLine::plain(block_id.clone(), 0, Line::from(head_spans));
    head_line.height_units = 4;
    head_line.card_border = make_border(true, !has_body_below_header);
    if has_body_below_header {
        head_line.bottom_rule = Some((card_left as u16, card_right as u16, palette.border_subtle));
    }
    head_line.spinner_span = right_spinner_offset.map(|off| right_base_idx + off);
    lines.push(head_line);

    let mut line_idx = 1usize;

    // 2A. Running skeleton body (`oas44`, 48px = 4 half-row units)
    if has_running_only_body {
        let hint = truncate_to_width_ellipsis("正在整理修复步骤与命令…", inner_w);
        let right_pad = card_w.saturating_sub(card_pad + hint.width());
        let mut body_spans = Vec::with_capacity(4);
        if card_left > 0 {
            body_spans.push(Span::raw(outer_pad.clone()));
        }
        body_spans.push(Span::styled(pad_str, card_bg_st));
        body_spans.push(Span::styled(
            hint,
            Style::default()
                .fg(palette.text_muted.to_ratatui())
                .bg(card_bg),
        ));
        body_spans.push(Span::styled(" ".repeat(right_pad), card_bg_st));
        let mut body_line = ConvLine::plain(block_id.clone(), line_idx, Line::from(body_spans));
        body_line.height_units = 4;
        body_line.card_border = make_border(false, true);
        lines.push(body_line);
        lines.push(ConvLine::spacer(format!("{block_id}-gap"), 0));
        return;
    }

    // 2B. Steps list (`步骤列表区`)
    if !commands.is_empty() {
        lines.push(make_card_spacer(line_idx, false, false));
        line_idx += 1;

        let num_w = if commands.len() >= 10 { 4 } else { 3 };
        let body_indent_cols = card_pad + num_w;
        let body_indent_str = " ".repeat(body_indent_cols);
        let body_avail = inner_w.saturating_sub(num_w).max(8);
        let cmd_inner_w = body_avail.saturating_sub(2).max(6);
        let surface_bg = palette.bg_surface.to_ratatui();
        let surface_bg_st = Style::default().bg(surface_bg);

        for (ci, cmd) in commands.iter().enumerate() {
            // Step number + full wrapped description
            let num_label = format!("{:>w$}. ", ci + 1, w = num_w - 2);
            let summary_text = if cmd.summary.trim().is_empty() {
                format!("步骤 {}", ci + 1)
            } else {
                cmd.summary.trim().to_owned()
            };
            let desc_spans = [Span::styled(
                summary_text,
                Style::default()
                    .fg(palette.text_primary.to_ratatui())
                    .bg(card_bg),
            )];
            for (wi, (wl, mut copy)) in wrap_mapped(&desc_spans, body_avail, "", "")
                .into_iter()
                .enumerate()
            {
                let used: usize = wl.spans.iter().map(|s| s.content.width()).sum();
                let mut row_spans = Vec::new();
                if card_left > 0 {
                    row_spans.push(Span::raw(outer_pad.clone()));
                }
                if wi == 0 {
                    row_spans.push(Span::styled(pad_str.clone(), card_bg_st));
                    row_spans.push(Span::styled(
                        num_label.clone(),
                        Style::default()
                            .fg(palette.text_muted.to_ratatui())
                            .bg(card_bg)
                            .add_modifier(Modifier::BOLD),
                    ));
                } else {
                    row_spans.push(Span::styled(body_indent_str.clone(), card_bg_st));
                }
                row_spans.extend(wl.spans);
                let tail = card_w.saturating_sub(body_indent_cols + used);
                if tail > 0 {
                    row_spans.push(Span::styled(" ".repeat(tail), card_bg_st));
                }
                let mut dl = ConvLine::plain(block_id.clone(), line_idx, Line::from(row_spans));
                dl.card_border = make_border(false, false);
                copy.start_col += card_left + body_indent_cols;
                dl.copy_slice = Some(copy);
                lines.push(dl);
                line_idx += 1;
            }

            // Environment + per-step icon-only copy action (`环境与动作行`, aligned with `LIloj`)
            let shell_name = format_runbook_shell_name(&cmd.shell, legacy_engine);
            let copy_key = format!("{block_id}-cmd-{ci}");
            let (copy_glyph, copy_fg) = copy_icon_for(
                active_copied_key,
                &copy_key,
                palette.text_secondary,
                palette,
            );
            let mut env_spans = Vec::with_capacity(6);
            if card_left > 0 {
                env_spans.push(Span::raw(outer_pad.clone()));
            }
            env_spans.push(Span::styled(body_indent_str.clone(), card_bg_st));
            let env_budget = body_avail.saturating_sub(copy_glyph.width() + 2).max(4);
            let raw_env = if cmd.admin {
                format!("{shell_name} · 管理员")
            } else {
                shell_name
            };
            let env_cut = truncate_to_width_ellipsis(&raw_env, env_budget);
            let env_w = env_cut.width();
            env_spans.push(Span::styled(
                env_cut,
                Style::default()
                    .fg(palette.text_secondary.to_ratatui())
                    .bg(card_bg),
            ));
            let env_gap = body_avail.saturating_sub(env_w + copy_glyph.width()).max(1);
            let copy_col_in_card = body_indent_cols + env_w + env_gap;
            let copy_col_screen = card_left + copy_col_in_card;
            env_spans.push(Span::styled(" ".repeat(env_gap), card_bg_st));
            env_spans.push(Span::styled(
                copy_glyph.to_owned(),
                Style::default().fg(copy_fg.to_ratatui()).bg(card_bg),
            ));
            let env_tail = card_w.saturating_sub(copy_col_in_card + copy_glyph.width());
            if env_tail > 0 {
                env_spans.push(Span::styled(" ".repeat(env_tail), card_bg_st));
            }
            let mut env_line = ConvLine::plain(block_id.clone(), line_idx, Line::from(env_spans));
            env_line.card_border = make_border(false, false);
            let (hit_start, hit_end) =
                icon_hit_cols(copy_col_screen, card_left + body_indent_cols, card_right);
            env_line.hits.push(LineHit {
                col_start: hit_start,
                col_end: hit_end,
                action: HitAction::CopyText {
                    key: copy_key,
                    text: cmd.command.clone(),
                },
            });
            lines.push(env_line);
            line_idx += 1;

            // Monochrome 2-tone command slot (`命令槽`, fill `$bg-surface`)
            let cmd_spans = highlight_runbook_command_monochrome(&cmd.command, palette);
            for (wi, (wl, mut copy)) in wrap_mapped(&cmd_spans, cmd_inner_w, "", "")
                .into_iter()
                .enumerate()
            {
                let used: usize = wl.spans.iter().map(|s| s.content.width()).sum();
                let right_pad = cmd_inner_w.saturating_sub(used);
                let mut row_spans = Vec::with_capacity(wl.spans.len() + 5);
                if card_left > 0 {
                    row_spans.push(Span::raw(outer_pad.clone()));
                }
                row_spans.push(Span::styled(body_indent_str.clone(), card_bg_st));
                row_spans.push(Span::styled(" ".to_owned(), surface_bg_st));
                row_spans.extend(wl.spans);
                row_spans.push(Span::styled(
                    format!("{} ", " ".repeat(right_pad)),
                    surface_bg_st,
                ));
                let trailing_bg = card_w.saturating_sub(body_indent_cols + 2 + cmd_inner_w);
                if trailing_bg > 0 {
                    row_spans.push(Span::styled(" ".repeat(trailing_bg), card_bg_st));
                }
                let mut cl = ConvLine::plain(block_id.clone(), line_idx, Line::from(row_spans));
                if wi == 0 {
                    cl.height_units = 3;
                }
                cl.card_border = make_border(false, false);
                copy.start_col += card_left + body_indent_cols + 1;
                cl.copy_slice = Some(copy);
                lines.push(cl);
                line_idx += 1;
            }

            if ci + 1 < commands.len() {
                lines.push(make_card_spacer(line_idx, false, false));
                line_idx += 1;
            }
        }

        // Bottom padding of steps section (+ `$border-subtle` divider if footer follows)
        lines.push(make_card_spacer(line_idx, !has_footer, has_footer));
        line_idx += 1;
    }

    // 3. Delivery / status footer (`交付底栏`)
    if has_footer {
        if is_error {
            let err_msg = if errors.is_empty() {
                if is_interrupted {
                    "命令清单未生成完成，本次调用已中断。".to_owned()
                } else {
                    "清单写入失败，可直接复制上方命令。".to_owned()
                }
            } else {
                errors.join("；")
            };
            let err_avail = inner_w.saturating_sub(2).max(8);
            let wrapped = wrap_plain_text(
                &err_msg,
                err_avail,
                Style::default()
                    .fg(palette.text_secondary.to_ratatui())
                    .bg(card_bg),
            );
            let single = wrapped.len() <= 1;
            if !single {
                lines.push(make_card_spacer(line_idx, false, false));
                line_idx += 1;
            }
            for (wi, wl) in wrapped.into_iter().enumerate() {
                let used: usize = wl.spans.iter().map(|s| s.content.width()).sum();
                let mut spans = Vec::with_capacity(wl.spans.len() + 4);
                if card_left > 0 {
                    spans.push(Span::raw(outer_pad.clone()));
                }
                spans.push(Span::styled(pad_str.clone(), card_bg_st));
                if wi == 0 {
                    spans.push(Span::styled(
                        format!("{} ", icons::COD_WARN),
                        Style::default()
                            .fg(palette.status_danger.to_ratatui())
                            .bg(card_bg),
                    ));
                } else {
                    spans.push(Span::styled("  ".to_owned(), card_bg_st));
                }
                spans.extend(wl.spans);
                let tail = card_w.saturating_sub(card_pad + 2 + used);
                if tail > 0 {
                    spans.push(Span::styled(" ".repeat(tail), card_bg_st));
                }
                let mut fl = ConvLine::plain(block_id.clone(), line_idx, Line::from(spans));
                if single {
                    fl.height_units = 4;
                    fl.card_border = make_border(false, true);
                } else {
                    fl.card_border = make_border(false, false);
                }
                lines.push(fl);
                line_idx += 1;
            }
            if !single {
                lines.push(make_card_spacer(line_idx, true, false));
            }
        } else if let Some(deliv) = effective_delivery {
            let (file_name, dir_opt) = split_exported_runbook_path(&deliv.file, &deliv.name);
            let open_action = entry_id.map(|eid| HitAction::OpenRunbook {
                entry_id: eid.to_owned(),
                runbook_id: call.id.clone(),
            });
            let action_reserve = if open_action.is_some() { 3 } else { 0 };
            let name_budget = inner_w.saturating_sub(2 + action_reserve).max(8);
            let name_cut = truncate_to_width_ellipsis(&file_name, name_budget);

            if let Some(dir_str) = dir_opt {
                lines.push(make_card_spacer(line_idx, false, false));
                line_idx += 1;

                let mut row1_spans = Vec::with_capacity(7);
                if card_left > 0 {
                    row1_spans.push(Span::raw(outer_pad.clone()));
                }
                row1_spans.push(Span::styled(pad_str.clone(), card_bg_st));
                row1_spans.push(Span::styled(
                    format!("{} ", icons::COD_FILE),
                    Style::default()
                        .fg(palette.text_muted.to_ratatui())
                        .bg(card_bg),
                ));
                row1_spans.push(Span::styled(
                    name_cut.clone(),
                    Style::default()
                        .fg(palette.text_primary.to_ratatui())
                        .bg(card_bg),
                ));
                let used1 = 2 + name_cut.width();
                let mut open_hit_range = None;
                if open_action.is_some() {
                    let icon_w = icons::COD_EXTERNAL_LINK.width();
                    let gap = inner_w.saturating_sub(used1 + icon_w).max(1);
                    let icon_col_in_card = card_pad + used1 + gap;
                    row1_spans.push(Span::styled(" ".repeat(gap), card_bg_st));
                    row1_spans.push(Span::styled(
                        icons::COD_EXTERNAL_LINK.to_owned(),
                        Style::default()
                            .fg(palette.text_secondary.to_ratatui())
                            .bg(card_bg),
                    ));
                    let tail = card_w.saturating_sub(icon_col_in_card + icon_w);
                    if tail > 0 {
                        row1_spans.push(Span::styled(" ".repeat(tail), card_bg_st));
                    }
                    open_hit_range = Some(icon_hit_cols(
                        card_left + icon_col_in_card,
                        card_left + card_pad,
                        card_right,
                    ));
                } else {
                    let tail = card_w.saturating_sub(card_pad + used1);
                    if tail > 0 {
                        row1_spans.push(Span::styled(" ".repeat(tail), card_bg_st));
                    }
                }
                let mut l1 = ConvLine::plain(block_id.clone(), line_idx, Line::from(row1_spans));
                l1.card_border = make_border(false, false);
                if let (Some((hs, he)), Some(act)) = (open_hit_range, open_action.clone()) {
                    l1.hits.push(LineHit {
                        col_start: hs,
                        col_end: he,
                        action: act,
                    });
                }
                lines.push(l1);
                line_idx += 1;

                let dir_cut = truncate_to_width_ellipsis(&dir_str, name_budget);
                let tail2 = card_w.saturating_sub(card_pad + 2 + dir_cut.width());
                let mut row2_spans = Vec::with_capacity(4);
                if card_left > 0 {
                    row2_spans.push(Span::raw(outer_pad.clone()));
                }
                row2_spans.push(Span::styled(format!("{pad_str}  "), card_bg_st));
                row2_spans.push(Span::styled(
                    dir_cut,
                    Style::default()
                        .fg(palette.text_muted.to_ratatui())
                        .bg(card_bg),
                ));
                row2_spans.push(Span::styled(" ".repeat(tail2), card_bg_st));
                let mut l2 = ConvLine::plain(block_id.clone(), line_idx, Line::from(row2_spans));
                l2.card_border = make_border(false, false);
                if let (Some((hs, he)), Some(act)) = (open_hit_range, open_action) {
                    l2.hits.push(LineHit {
                        col_start: hs,
                        col_end: he,
                        action: act,
                    });
                }
                lines.push(l2);
                line_idx += 1;

                lines.push(make_card_spacer(line_idx, true, false));
            } else {
                let mut spans = Vec::with_capacity(7);
                if card_left > 0 {
                    spans.push(Span::raw(outer_pad.clone()));
                }
                spans.push(Span::styled(pad_str.clone(), card_bg_st));
                spans.push(Span::styled(
                    format!("{} ", icons::COD_FILE),
                    Style::default()
                        .fg(palette.text_muted.to_ratatui())
                        .bg(card_bg),
                ));
                spans.push(Span::styled(
                    name_cut.clone(),
                    Style::default()
                        .fg(palette.text_primary.to_ratatui())
                        .bg(card_bg),
                ));
                let used = 2 + name_cut.width();
                let mut open_hit_range = None;
                if open_action.is_some() {
                    let icon_w = icons::COD_EXTERNAL_LINK.width();
                    let gap = inner_w.saturating_sub(used + icon_w).max(1);
                    let icon_col_in_card = card_pad + used + gap;
                    spans.push(Span::styled(" ".repeat(gap), card_bg_st));
                    spans.push(Span::styled(
                        icons::COD_EXTERNAL_LINK.to_owned(),
                        Style::default()
                            .fg(palette.text_secondary.to_ratatui())
                            .bg(card_bg),
                    ));
                    let tail = card_w.saturating_sub(icon_col_in_card + icon_w);
                    if tail > 0 {
                        spans.push(Span::styled(" ".repeat(tail), card_bg_st));
                    }
                    open_hit_range = Some(icon_hit_cols(
                        card_left + icon_col_in_card,
                        card_left + card_pad,
                        card_right,
                    ));
                } else {
                    let tail = card_w.saturating_sub(card_pad + used);
                    if tail > 0 {
                        spans.push(Span::styled(" ".repeat(tail), card_bg_st));
                    }
                }
                let mut fl = ConvLine::plain(block_id.clone(), line_idx, Line::from(spans));
                fl.height_units = 4;
                fl.card_border = make_border(false, true);
                if let (Some((hs, he)), Some(act)) = (open_hit_range, open_action) {
                    fl.hits.push(LineHit {
                        col_start: hs,
                        col_end: he,
                        action: act,
                    });
                }
                lines.push(fl);
            }
        } else if is_running {
            let hint = truncate_to_width_ellipsis("正在整理修复步骤与命令…", inner_w);
            let tail = card_w.saturating_sub(card_pad + hint.width());
            let mut spans = Vec::with_capacity(4);
            if card_left > 0 {
                spans.push(Span::raw(outer_pad.clone()));
            }
            spans.push(Span::styled(pad_str, card_bg_st));
            spans.push(Span::styled(
                hint,
                Style::default()
                    .fg(palette.text_muted.to_ratatui())
                    .bg(card_bg),
            ));
            spans.push(Span::styled(" ".repeat(tail), card_bg_st));
            let mut fl = ConvLine::plain(block_id.clone(), line_idx, Line::from(spans));
            fl.height_units = 4;
            fl.card_border = make_border(false, true);
            lines.push(fl);
        } else if tier == RunbookSafetyTier::Confirm {
            let export_action = entry_id.map(|eid| HitAction::ExportRunbook {
                entry_id: eid.to_owned(),
                runbook_id: call.id.clone(),
            });
            let icon_w = icons::COD_DOWNLOAD.width();
            let notice_budget = inner_w
                .saturating_sub(if export_action.is_some() {
                    icon_w + 2
                } else {
                    0
                })
                .max(6);
            let notice = truncate_to_width_ellipsis(
                &format!("{} 执行前须经机主知情同意", icons::COD_WARN),
                notice_budget,
            );
            let mut spans = Vec::with_capacity(6);
            if card_left > 0 {
                spans.push(Span::raw(outer_pad.clone()));
            }
            spans.push(Span::styled(pad_str.clone(), card_bg_st));
            spans.push(Span::styled(
                notice.clone(),
                Style::default()
                    .fg(palette.text_muted.to_ratatui())
                    .bg(card_bg),
            ));
            let mut hit_range = None;
            if export_action.is_some() {
                let gap = inner_w.saturating_sub(notice.width() + icon_w).max(1);
                let icon_col_in_card = card_pad + notice.width() + gap;
                spans.push(Span::styled(" ".repeat(gap), card_bg_st));
                spans.push(Span::styled(
                    icons::COD_DOWNLOAD.to_owned(),
                    Style::default()
                        .fg(palette.text_secondary.to_ratatui())
                        .bg(card_bg),
                ));
                let tail = card_w.saturating_sub(icon_col_in_card + icon_w);
                if tail > 0 {
                    spans.push(Span::styled(" ".repeat(tail), card_bg_st));
                }
                hit_range = Some(icon_hit_cols(
                    card_left + icon_col_in_card,
                    card_left + card_pad,
                    card_right,
                ));
            } else {
                let tail = card_w.saturating_sub(card_pad + notice.width());
                if tail > 0 {
                    spans.push(Span::styled(" ".repeat(tail), card_bg_st));
                }
            }
            let mut fl = ConvLine::plain(block_id.clone(), line_idx, Line::from(spans));
            fl.height_units = 4;
            fl.card_border = make_border(false, true);
            if let (Some((hs, he)), Some(act)) = (hit_range, export_action) {
                fl.hits.push(LineHit {
                    col_start: hs,
                    col_end: he,
                    action: act,
                });
            }
            lines.push(fl);
        } else if let Some(eid) = entry_id {
            // Safe / Low pending footer: right-aligned download icon only (36px = 3 half-row units, Pen = 35px)
            let icon_w = icons::COD_DOWNLOAD.width();
            let left_pad_in_card = card_pad + inner_w.saturating_sub(icon_w);
            let tail = card_w.saturating_sub(left_pad_in_card + icon_w);
            let mut spans = Vec::with_capacity(4);
            if card_left > 0 {
                spans.push(Span::raw(outer_pad.clone()));
            }
            spans.push(Span::styled(" ".repeat(left_pad_in_card), card_bg_st));
            spans.push(Span::styled(
                icons::COD_DOWNLOAD.to_owned(),
                Style::default()
                    .fg(palette.text_secondary.to_ratatui())
                    .bg(card_bg),
            ));
            if tail > 0 {
                spans.push(Span::styled(" ".repeat(tail), card_bg_st));
            }
            let mut fl = ConvLine::plain(block_id.clone(), line_idx, Line::from(spans));
            fl.height_units = 3;
            fl.card_border = make_border(false, true);
            let (hs, he) = icon_hit_cols(
                card_left + left_pad_in_card,
                card_left + card_pad,
                card_right,
            );
            fl.hits.push(LineHit {
                col_start: hs,
                col_end: he,
                action: HitAction::ExportRunbook {
                    entry_id: eid.to_owned(),
                    runbook_id: call.id.clone(),
                },
            });
            lines.push(fl);
        }
    }

    lines.push(ConvLine::spacer(format!("{block_id}-gap"), 0));
}

fn format_summary_tokens(n: u64) -> String {
    let raw = if n >= 1_000_000 {
        format!("{:.1}", (n as f64) / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}", (n as f64) / 1_000.0)
    } else {
        return n.to_string();
    };
    let clean = raw.trim_end_matches(".0");
    if n >= 1_000_000 {
        format!("{clean}M")
    } else {
        format!("{clean}k")
    }
}
