use std::collections::{BTreeMap, BTreeSet};

use cst_client::bitlocker::{BitLockerRequestKind, pending_bitlocker_requests};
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
use crate::editor::TuiSecretBuffer;
use crate::layout_cache::BlockLayoutCache;
use crate::markdown::{CopySlice, render_markdown_lines, wrap_mapped, wrap_plain_text};
use crate::selection::HitAction;
use crate::theme::{Rgb, TuiPalette};

pub const BRAILLE_SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
const ICON_COD_CHECK: &str = "\u{EAB2}";
const ICON_COD_WARN: &str = "\u{EA6C}";
const ICON_COD_CLOSE: &str = "\u{EA76}";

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

#[derive(Debug, Clone)]
pub struct ConvLine {
    pub block_id: String,
    pub block_line_idx: usize,
    pub line: Line<'static>,
    pub hits: Vec<LineHit>,
    pub copy_slice: Option<CopySlice>,
    pub logical_offset: usize,
    pub heading_level: Option<u8>,
    pub quote_rail_col: Option<u16>,
    pub guide_rail_col: Option<u16>,
    pub bottom_rule: Option<(u16, u16, Rgb)>,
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
            quote_rail_col: None,
            guide_rail_col: None,
            bottom_rule: None,
            branding_art: None,
            spinner_span: None,
            active_elapsed: None,
        }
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

pub struct ConversationBuildInput<'a> {
    pub width: usize,
    pub palette: TuiPalette,
    pub branding: BrandingHeaderInput<'a>,
    pub session: Option<&'a SessionViewSnapshot>,
    pub outbox_items: &'a [OutboxItem],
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
        pending_bitlocker: bool,
    },
}

/// Builds the full logical-to-wrapped conversation line list with stable block anchors
/// and hit targets for mouse clicks, single-layer Process folding, runbook export, and BitLocker.
pub fn build_conversation_lines(input: &ConversationBuildInput<'_>) -> ConversationBuildOutput {
    build_with_cache(input, None)
}

pub(crate) fn build_with_cache(
    input: &ConversationBuildInput<'_>,
    mut cache: Option<&mut BlockLayoutCache>,
) -> ConversationBuildOutput {
    let width = input.width.max(20);
    let inset = content_inset(width);
    let inner_w = width.saturating_sub(inset * 2).max(12);
    let palette = input.palette;
    let mut lines: Vec<ConvLine> = Vec::new();
    let mut pending_bitlocker: Option<PendingBitlockerInfo> = None;

    let has_messages = input.session.is_some_and(|s| {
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
                                let call = parse_tool_call(part);
                                let res = tool_results.get(&call.id).cloned();
                                let request = if res.is_none() {
                                    pending
                                        .iter()
                                        .find(|request| request.tool_call_id == call.id)
                                } else {
                                    None
                                };
                                let is_pending_bl = request.is_some_and(|r| !r.is_expired());
                                if pending_bitlocker.is_none()
                                    && let Some(request) = request.filter(|r| {
                                        r.kind == BitLockerRequestKind::Password && !r.is_expired()
                                    })
                                {
                                    pending_bitlocker = Some(request.clone());
                                }
                                let owner_entry =
                                    tool_owners.get(call.id.as_str()).map(|&id| id.to_owned());
                                let live = snap.active_tools.contains_key(&call.id)
                                    || (turn_live && res.is_none());
                                pending_process.push(ProcessEntry::Tool {
                                    call: Box::new(call),
                                    result: res.map(Box::new),
                                    entry_id: owner_entry,
                                    live,
                                    pending_bitlocker: is_pending_bl,
                                });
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
                                        let mut cl = ConvLine::plain(
                                            bid.clone(),
                                            li,
                                            prepend_indent(mdl.line, inset),
                                        );
                                        cl.heading_level = mdl.heading_level;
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
                                        if let Some((cs, ce, code_body)) = mdl.copy_tag {
                                            cl.hits.push(LineHit {
                                                col_start: cs + inset as u16,
                                                col_end: ce + inset as u16,
                                                action: HitAction::CopyText(code_body),
                                            });
                                        }
                                        lines.push(cl);
                                    }
                                    lines.push(ConvLine::plain(
                                        format!("{bid}-gap"),
                                        0,
                                        Line::default(),
                                    ));
                                }
                            }
                            _ => {}
                        }
                    }

                    // 3A-level server/gateway error stored on assistant message
                    if let Some(err_msg) = msg
                        .get("errorMessage")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                    {
                        flush_process(
                            &mut pending_process,
                            user_turn_idx,
                            &mut turn_group_idx,
                            false,
                            &mut cache,
                            &mut lines,
                        );
                        let bid = format!("asst-err-{block_message_id}");
                        let provider = msg.get("provider").and_then(Value::as_str);
                        let error =
                            cst_client::conversation::format_assistant_error(provider, err_msg);
                        let st = Style::default().fg(palette.status_danger.to_ratatui());
                        let mut err_idx = 0usize;
                        for line in wrap_plain_text(&error.headline, inner_w, st) {
                            lines.push(ConvLine::plain(
                                bid.clone(),
                                err_idx,
                                prepend_indent(line, inset),
                            ));
                            err_idx += 1;
                        }
                        if let Some(detail) = error.raw_detail {
                            let expanded = input.expanded_folds.contains(&bid);
                            let glyph = if expanded { "v" } else { ">" };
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
                                for line in
                                    wrap_plain_text(&detail, inner_w.saturating_sub(2).max(8), st)
                                {
                                    let mut spans =
                                        vec![Span::raw(format!("{}  ", " ".repeat(inset)))];
                                    spans.extend(line.spans);
                                    let mut dl =
                                        ConvLine::plain(bid.clone(), err_idx, Line::from(spans));
                                    err_idx += 1;
                                    dl.guide_rail_col = Some(inset as u16);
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
                            &assistant_plain_text,
                        ) {
                            // Remove duplicate blank gap right before the hairline rule if present
                            if lines
                                .last()
                                .is_some_and(|l| l.line.spans.is_empty() && l.hits.is_empty())
                            {
                                lines.pop();
                            }
                            lines.push(ConvLine::plain(
                                format!("turn-rule-{block_message_id}"),
                                0,
                                prepend_indent(
                                    Line::from(Span::styled(
                                        "─".repeat(inner_w),
                                        Style::default().fg(palette.border_subtle.to_ratatui()),
                                    )),
                                    inset,
                                ),
                            ));
                            lines.push(summary_line);
                        }
                        lines.push(ConvLine::plain(
                            format!("turn-gap-{block_message_id}"),
                            0,
                            Line::default(),
                        ));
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
        render_outbox_item(item, width, palette, input.spinner_frame, &mut lines);
    }

    // 4. Local ephemeral notices (e.g. `/help` quick reference, never written to JSONL)
    for (idx, note) in input.local_notices.iter().enumerate() {
        let bid = format!("local-notice-{idx}");
        for (li, mdl) in render_markdown_lines(note, width, palette)
            .into_iter()
            .enumerate()
        {
            let mut cl = ConvLine::plain(bid.clone(), li, mdl.line);
            cl.heading_level = mdl.heading_level;
            cl.quote_rail_col = mdl.quote_rail_col;
            lines.push(cl);
        }
    }

    ConversationBuildOutput {
        lines,
        pending_bitlocker,
        has_history_messages: has_messages,
    }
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
    let toggle_glyph = if expanded { "v" } else { ">" };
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
        let count_label = if total_tools > 0 && done_tools > 0 && done_tools < total_tools {
            format!("已完成 {done_tools} / {total_tools} 次工具调用")
        } else if total_tools > 0 && done_tools == total_tools {
            format!("已完成 {done_tools} 次工具调用 · 分析中")
        } else if total_tools > 0 {
            format!("正在调用 {total_tools} 个工具")
        } else {
            "思考过程".to_owned()
        };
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
        lines.push(ConvLine::plain(
            format!("{first_id}-gap"),
            0,
            Line::default(),
        ));
        return;
    }

    lines.push(ConvLine::plain(
        format!("{first_id}-head-gap"),
        0,
        Line::default(),
    ));

    let entry_count = batch.len();
    for (entry_idx, entry) in batch.into_iter().enumerate() {
        match entry {
            ProcessEntry::Thinking { block_id, text } => {
                let st = Style::default()
                    .fg(palette.text_muted.to_ratatui())
                    .add_modifier(Modifier::ITALIC);
                for (li, l) in wrap_plain_text(&text, inner_w.saturating_sub(2).max(8), st)
                    .into_iter()
                    .enumerate()
                {
                    let mut spans = vec![Span::raw(format!("{}  ", " ".repeat(inset)))];
                    spans.extend(l.spans);
                    let mut tl = ConvLine::plain(block_id.clone(), li, Line::from(spans));
                    tl.guide_rail_col = Some(inset as u16);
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
            lines.push(ConvLine::plain(
                format!("{first_id}-entry-gap-{entry_idx}"),
                0,
                Line::default(),
            ));
        }
    }
    lines.push(ConvLine::plain(
        format!("{first_id}-end-gap"),
        0,
        Line::default(),
    ));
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
    let toggle_glyph = if expanded { "v" } else { ">" };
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
        lines.push(ConvLine::plain(
            format!("{fold_id}-gap"),
            0,
            Line::default(),
        ));
        return;
    }

    lines.push(ConvLine::plain(
        format!("{fold_id}-head-gap"),
        0,
        Line::default(),
    ));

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
            "Running · 正在将较早对话整理为摘要…".to_owned(),
            Style::default().fg(palette.text_secondary.to_ratatui()),
        )],
        lines,
    );

    lines.push(ConvLine::plain(
        format!("{fold_id}-end-gap"),
        0,
        Line::default(),
    ));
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
    expanded_folds: &BTreeSet<String>,
    cache: Option<&mut BlockLayoutCache>,
    lines: &mut Vec<ConvLine>,
) {
    let inner_w = width.saturating_sub(inset * 2).max(12);
    let expanded = expanded_folds.contains(fold_id);
    let toggle_glyph = if expanded { "v" } else { ">" };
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
        lines.push(ConvLine::plain(
            format!("{fold_id}-gap"),
            0,
            Line::default(),
        ));
        return;
    }

    lines.push(ConvLine::plain(
        format!("{fold_id}-head-gap"),
        0,
        Line::default(),
    ));

    let tool_bid = format!("{fold_id}-tool");
    let sig_raw = match &tok_label {
        Some(tok) => format!("compact(tokensBefore: \"{tok}\")"),
        None => "compact()".to_owned(),
    };
    let copy_lbl = "[Copy]";
    let tag_reserve = copy_lbl.width() + 2;
    let sig_avail = inner_w.saturating_sub(4 + tag_reserve).max(8);
    let sig = truncate_to_width_ellipsis(&sig_raw, sig_avail);
    let used_inner = 4 + sig.width();
    let pad = inner_w.saturating_sub(used_inner + copy_lbl.width()).max(1);
    let copy_col_start = (inset + used_inner + pad) as u16;
    let copy_col_end = (copy_col_start + copy_lbl.width() as u16).min((inset + inner_w) as u16);

    let sig_spans = vec![
        Span::raw(format!("{}  ", " ".repeat(inset))),
        Span::styled(
            format!("{ICON_COD_CHECK} "),
            Style::default().fg(palette.status_success.to_ratatui()),
        ),
        Span::styled(sig, Style::default().fg(palette.accent_ink.to_ratatui())),
        Span::raw(" ".repeat(pad)),
        Span::styled(
            copy_lbl.to_owned(),
            Style::default().fg(palette.text_muted.to_ratatui()),
        ),
    ];
    let mut sig_line = ConvLine::plain(tool_bid.clone(), 0, Line::from(sig_spans));
    sig_line.guide_rail_col = Some(inset as u16);
    sig_line.hits.push(LineHit {
        col_start: copy_col_start,
        col_end: copy_col_end,
        action: HitAction::CopyText(summary_text.to_owned()),
    });
    lines.push(sig_line);

    push_connected_tree_siblings(
        &tool_bid,
        1,
        inner_w,
        inset,
        palette,
        &[(
            "Done · 较早对话已整理为摘要".to_owned(),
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
    let mut logical_offset = 0usize;
    for (li, mdl) in md_lines.iter().cloned().enumerate() {
        let mut cl = ConvLine::plain(body_bid.clone(), li, prepend_indent(mdl.line, body_indent));
        cl.heading_level = mdl.heading_level;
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
        if let Some((cs, ce, code_body)) = mdl.copy_tag {
            cl.hits.push(LineHit {
                col_start: cs + body_indent as u16,
                col_end: ce + body_indent as u16,
                action: HitAction::CopyText(code_body),
            });
        }
        lines.push(cl);
    }

    lines.push(ConvLine::plain(
        format!("{fold_id}-end-gap"),
        0,
        Line::default(),
    ));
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
    pending_bitlocker: bool,
    width: usize,
    inset: usize,
    palette: TuiPalette,
    expanded_folds: &BTreeSet<String>,
    spinner_frame: usize,
    cache: Option<&mut BlockLayoutCache>,
    lines: &mut Vec<ConvLine>,
) {
    let inner_w = width.saturating_sub(inset * 2).max(12);
    let card = result.map(|r| match cache {
        Some(c) => c.tool_card(session_id, call, r),
        None => std::sync::Arc::new(map_tool(call, r)),
    });
    let (status_glyph, status_color, status_label) = if pending_bitlocker && result.is_none() {
        ("●", palette.accent_ink, "Pending")
    } else {
        match (&card, result) {
            (Some(c), _) => match c.status {
                CardStatus::Success => (ICON_COD_CHECK, palette.status_success, "Done"),
                CardStatus::Degraded => (ICON_COD_WARN, palette.status_warning, "Degraded"),
                CardStatus::Error => (ICON_COD_CLOSE, palette.status_danger, "Error"),
            },
            (None, Some(r)) if r.is_error => (ICON_COD_CLOSE, palette.status_danger, "Error"),
            (None, Some(_)) => (ICON_COD_CHECK, palette.status_success, "Done"),
            (None, None) => ("", palette.accent_ink, "Running"),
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

    let detail_expanded = expanded_folds.contains(block_id);
    let has_expandable_detail = result.is_some() || !call.arguments.is_empty();
    let right_tag: Option<(&str, Rgb, HitAction)> = if call.name == "runbook"
        && let Some(eid) = entry_id
    {
        Some((
            "[导出 .txt]",
            palette.accent_ink,
            HitAction::ExportRunbook {
                entry_id: eid.to_owned(),
                runbook_id: call.id.clone(),
            },
        ))
    } else if has_expandable_detail {
        if detail_expanded {
            Some((
                "[收起]",
                palette.accent_ink,
                HitAction::ToggleFold(block_id.to_owned()),
            ))
        } else {
            Some((
                "[展开]",
                palette.text_muted,
                HitAction::ToggleFold(block_id.to_owned()),
            ))
        }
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

    let summary_snippet = if pending_bitlocker && result.is_none() {
        "等待在安全窗口输入 48 位恢复密码".to_owned()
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

    let sub_text = if pending_bitlocker && result.is_none() {
        format!("Pending · {summary_snippet}")
    } else if live && result.is_none() {
        if summary_snippet.is_empty() {
            "Running…".to_owned()
        } else {
            format!("Running · {summary_snippet}")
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

    let card_max_key = card
        .blocks
        .iter()
        .filter_map(|b| match b {
            ToolBlock::Fields { rows, .. } => Some(rows.iter().take(12)),
            _ => None,
        })
        .flatten()
        .map(|r| r.label.width())
        .max()
        .unwrap_or(0)
        .min(avail / 2);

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
                let max_key = card_max_key;
                for row in rows.iter().take(12) {
                    let key_cut = truncate_to_width_ellipsis(&row.label, max_key);
                    let key_pad = max_key.saturating_sub(key_cut.width()) + 2;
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
    let max_key = call
        .arguments
        .keys()
        .take(12)
        .map(|k| k.width())
        .max()
        .unwrap_or(0)
        .min(avail / 2);
    for (k, v) in call.arguments.iter().take(12) {
        let val_str = match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let key_cut = truncate_to_width_ellipsis(k, max_key);
        let key_pad = max_key.saturating_sub(key_cut.width()) + 2;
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
    let body = text_parts.join("\n");

    let bg = palette.user_msg_bg.to_ratatui();
    let fg = palette.user_msg_fg.to_ratatui();
    let copy_label = "[Copy]";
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
            spans.push(Span::styled(" ".repeat(inset), Style::default().bg(bg)));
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
            let cs = (inset + used + right_pad) as u16;
            spans.push(Span::styled(
                copy_label.to_owned(),
                Style::default()
                    .fg(palette.text_secondary.to_ratatui())
                    .bg(bg),
            ));
            if inset > 0 {
                spans.push(Span::styled(" ".repeat(inset), Style::default().bg(bg)));
            } else {
                let tail = width.saturating_sub(usize::from(cs) + copy_label.width());
                if tail > 0 {
                    spans.push(Span::styled(" ".repeat(tail), Style::default().bg(bg)));
                }
            }
            cl.hits.push(LineHit {
                col_start: cs,
                col_end: (cs + copy_label.width() as u16).min(width as u16),
                action: HitAction::CopyText(body.clone()),
            });
        } else {
            let right_pad = width.saturating_sub(inset + used);
            spans.push(Span::styled(" ".repeat(right_pad), Style::default().bg(bg)));
        }
        cl.line = Line::from(spans);
        lines.push(cl);
    }
    lines.push(ConvLine::plain(
        format!("{block_id}-gap"),
        0,
        Line::default(),
    ));
}

fn parse_tool_call(part: &Value) -> ToolCallInput {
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
    ToolCallInput {
        id,
        name,
        arguments,
        execution: None,
    }
}

fn format_tool_call_sig(call: &ToolCallInput) -> String {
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
        let (operation, confirm_lbl) = match bl.kind {
            BitLockerRequestKind::Parameter => ("使用已提供参数解锁", "[确认解锁]"),
            _ => ("完整解密", "[确认解密]"),
        };
        let desc = format!("[BitLocker {operation}] 目标：{vols}");
        let mut count = 0;
        for line in wrap_plain_text(
            &desc,
            width,
            Style::default().fg(palette.status_warning.to_ratatui()),
        ) {
            lines.push(ConvLine::plain(bid.clone(), count, line));
            count += 1;
        }
        push_action_rows(
            &bid,
            count,
            width,
            palette,
            lines,
            [
                (
                    confirm_lbl,
                    HitAction::ConfirmBitlockerDecrypt {
                        request_id: bl.request_id.clone(),
                    },
                ),
                (
                    "[取消]",
                    HitAction::CancelBitlocker {
                        request_id: bl.request_id.clone(),
                    },
                ),
            ],
        );
    }
}

fn render_outbox_item(
    item: &OutboxItem,
    width: usize,
    palette: TuiPalette,
    spinner_frame: usize,
    lines: &mut Vec<ConvLine>,
) {
    let bid = format!("outbox-{}", item.client_message_id);
    let bg = palette.user_msg_bg.to_ratatui();
    let preview = if item.text.trim().is_empty() && !item.images.is_empty() {
        item.images
            .iter()
            .map(|i| i.file_name().unwrap_or("[图片]").to_owned())
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        item.text.clone()
    };
    let head = truncate_to_width_ellipsis(&preview, width);
    let pad = width.saturating_sub(head.width());
    lines.push(ConvLine::plain(
        bid.clone(),
        0,
        Line::from(vec![
            Span::styled(
                head,
                Style::default().fg(palette.user_msg_fg.to_ratatui()).bg(bg),
            ),
            Span::styled(" ".repeat(pad), Style::default().bg(bg)),
        ]),
    ));

    match &item.state {
        OutboxItemState::CreatingSession { .. } | OutboxItemState::Sending => {
            let spin_ch = BRAILLE_SPINNER[spinner_frame % BRAILLE_SPINNER.len()];
            let mut line = ConvLine::plain(
                bid,
                1,
                Line::from(vec![
                    Span::styled(
                        format!("{spin_ch} "),
                        Style::default().fg(palette.accent_ink.to_ratatui()),
                    ),
                    Span::styled(
                        "发送中…".to_owned(),
                        Style::default().fg(palette.text_muted.to_ratatui()),
                    ),
                ]),
            );
            line.spinner_span = Some(0);
            lines.push(line);
        }
        OutboxItemState::PausedStorageFull { .. } | OutboxItemState::Recovered => {
            let reason = match &item.state {
                OutboxItemState::Recovered => "已取回，待恢复",
                OutboxItemState::PausedStorageFull { message } if !message.is_empty() => message,
                _ => "本机存储空间已满（507），请清理空间后重试",
            };
            let warn = truncate_to_width_ellipsis(&format!("{ICON_COD_WARN} {reason}"), width);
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

/// Renders real backend turn summary (`> 耗时 · Token · 缓存命中率`) with a `[Copy]` tag (`UtE9n`).
fn build_real_turn_summary(
    block_message_id: &str,
    msg: &Value,
    session_usage: Option<&Value>,
    inner_w: usize,
    inset: usize,
    palette: TuiPalette,
    assistant_plain_text: &str,
) -> Option<ConvLine> {
    let aborted = msg.get("stopReason").and_then(Value::as_str) == Some("aborted");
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
    if !aborted && rest_parts.is_empty() && assistant_plain_text.is_empty() {
        return None;
    }

    let copy_lbl = "[Copy]";
    let budget = inner_w.saturating_sub(copy_lbl.width() + 2);
    let muted_st = Style::default().fg(palette.text_muted.to_ratatui());
    let mut spans = Vec::new();
    if inset > 0 {
        spans.push(Span::raw(" ".repeat(inset)));
    }
    let mut used_w = 0usize;

    if aborted {
        let ab = match elapsed {
            Some(el) => format!("{ICON_COD_CLOSE} aborted {el}"),
            None => format!("{ICON_COD_CLOSE} aborted"),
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
            "> 完成".to_owned()
        } else {
            format!("> {}", rest_parts.join(" · "))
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
        let cs = (inset + used_w + pad) as u16;
        spans.push(Span::raw(" ".repeat(pad)));
        spans.push(Span::styled(copy_lbl.to_owned(), muted_st));
        cl.hits.push(LineHit {
            col_start: cs,
            col_end: (cs + copy_lbl.width() as u16).min((inset + inner_w) as u16),
            action: HitAction::CopyText(assistant_plain_text.to_owned()),
        });
    }
    cl.line = Line::from(spans);
    Some(cl)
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
