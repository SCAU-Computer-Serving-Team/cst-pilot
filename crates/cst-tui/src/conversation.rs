use std::collections::{BTreeMap, BTreeSet};

use cst_client::{
    CardStatus, OutboxItem, OutboxItemState, SessionViewSnapshot, SpecialStatus, SpecialToolView,
    ToolBlock, ToolCallInput, ToolResultInput, is_standalone_tool, map_special_tool, map_tool,
};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;
use unicode_width::UnicodeWidthStr;

use crate::branding::{BrandingHeaderInput, render_branding_header, truncate_to_width_ellipsis};
use crate::editor::TuiSecretBuffer;
use crate::markdown::{render_markdown_lines, wrap_plain_text};
use crate::selection::HitAction;
use crate::theme::{Rgb, TuiPalette};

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
}

impl ConvLine {
    pub fn plain(block_id: impl Into<String>, block_line_idx: usize, line: Line<'static>) -> Self {
        Self {
            block_id: block_id.into(),
            block_line_idx,
            line,
            hits: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct PendingBitlockerInfo {
    pub request_id: String,
    pub kind: String, // "unlock" | "decrypt"
    pub drive_letter: Option<String>,
    pub protector_id: Option<String>,
    pub volumes: Vec<String>,
}

pub struct ConversationBuildInput<'a> {
    pub width: usize,
    pub palette: TuiPalette,
    pub branding: BrandingHeaderInput<'a>,
    pub session: Option<&'a SessionViewSnapshot>,
    pub outbox_items: &'a [OutboxItem],
    pub expanded_folds: &'a BTreeSet<String>,
    pub local_notices: &'a [String],
    pub secret_buffer: Option<&'a TuiSecretBuffer>,
    pub secret_focused: bool,
}

pub struct ConversationBuildOutput {
    pub lines: Vec<ConvLine>,
    pub pending_bitlocker: Option<PendingBitlockerInfo>,
    pub has_history_messages: bool,
}

/// Builds the full logical-to-wrapped conversation line list with stable block anchors
/// and hit targets for mouse clicks, folding, runbook export, BitLocker, and Outbox recovery.
pub fn build_conversation_lines(input: &ConversationBuildInput<'_>) -> ConversationBuildOutput {
    let width = input.width.max(20);
    let palette = input.palette;
    let mut lines: Vec<ConvLine> = Vec::new();
    let mut pending_bitlocker: Option<PendingBitlockerInfo> = None;

    let has_messages = input.session.is_some_and(|s| {
        !s.messages.is_empty() || s.streaming_assistant.is_some() || !s.active_tools.is_empty()
    });

    // 1. Branding header (always shown at top of empty/new session, frozen for history)
    let mut branding_in = input.branding.clone();
    if has_messages {
        branding_in.elapsed_secs = None;
    }
    let header_lines = render_branding_header(width, &branding_in, palette);
    for (idx, l) in header_lines.into_iter().enumerate() {
        lines.push(ConvLine::plain("branding-header", idx, l));
    }
    lines.push(ConvLine::plain("branding-gap", 0, Line::default()));

    // 2. Session messages + streaming assistant + pending BitLocker interactive requests
    if let Some(snap) = input.session {
        pending_bitlocker = extract_pending_bitlocker(snap.bitlocker.as_ref());

        // Index tool results by toolCallId
        let mut tool_results: BTreeMap<String, ToolResultInput> = BTreeMap::new();
        for msg in snap.messages.iter() {
            if msg.get("role").and_then(Value::as_str) == Some("toolResult") {
                let tr = ToolResultInput::from_message_json(msg);
                if let Some(id) = tr.tool_call_id.clone() {
                    tool_results.insert(id, tr);
                }
            }
        }

        // Collect rendered messages including live streaming assistant if present
        let mut all_msgs: Vec<&Value> = snap.messages.iter().collect();
        if let Some(ref streaming) = snap.streaming_assistant {
            all_msgs.push(streaming);
        }

        // Pending consecutive normal tool calls across adjacent assistant messages (ADR-032)
        let mut pending_normal_tools: Vec<(ToolCallInput, Option<ToolResultInput>)> = Vec::new();
        let mut group_counter = 0usize;

        let flush_normal_tools = |tools: &mut Vec<(ToolCallInput, Option<ToolResultInput>)>,
                                  group_idx: &mut usize,
                                  lines: &mut Vec<ConvLine>| {
            if tools.is_empty() {
                return;
            }
            let batch = std::mem::take(tools);
            if batch.len() >= 2 {
                *group_idx += 1;
                let fold_id = format!("tool-group-{group_idx}");
                let expanded = input.expanded_folds.contains(&fold_id);
                let marker = if expanded { "▾" } else { "▸" };
                let done_cnt = batch.iter().filter(|(_, r)| r.is_some()).count();
                let header_text = if done_cnt < batch.len() {
                    format!("{marker} 正在检查 · {done_cnt}/{} 次工具调用", batch.len())
                } else {
                    format!("{marker} 已完成检查 · {} 次工具调用", batch.len())
                };
                let mut cl = ConvLine::plain(
                    fold_id.clone(),
                    0,
                    Line::from(Span::styled(
                        truncate_to_width_ellipsis(&header_text, width),
                        Style::default().fg(palette.text_secondary.to_ratatui()),
                    )),
                );
                cl.hits.push(LineHit {
                    col_start: 0,
                    col_end: width.min(u16::MAX as usize) as u16,
                    action: HitAction::ToggleFold(fold_id.clone()),
                });
                lines.push(cl);

                if expanded {
                    for (t_idx, (call, res)) in batch.iter().enumerate() {
                        render_normal_tool_lines(
                            &format!("{fold_id}-{t_idx}"),
                            call,
                            res.as_ref(),
                            2,
                            width,
                            palette,
                            input.expanded_folds,
                            lines,
                        );
                    }
                }
            } else if let Some((call, res)) = batch.into_iter().next() {
                render_normal_tool_lines(
                    &format!("tool-{}", call.id),
                    &call,
                    res.as_ref(),
                    0,
                    width,
                    palette,
                    input.expanded_folds,
                    lines,
                );
            }
        };

        let last_assistant_idx = all_msgs
            .iter()
            .rposition(|m| m.get("role").and_then(Value::as_str) == Some("assistant"));

        for (msg_idx, msg) in all_msgs.iter().enumerate() {
            let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
            match role {
                "user" => {
                    flush_normal_tools(&mut pending_normal_tools, &mut group_counter, &mut lines);
                    render_user_message(
                        &format!("user-{msg_idx}"),
                        msg,
                        width,
                        palette,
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
                                    let fold_id = format!("think-{msg_idx}-{part_idx}");
                                    let expanded = input.expanded_folds.contains(&fold_id);
                                    let label = if expanded {
                                        "▾ 已思考"
                                    } else {
                                        "▸ Thinking..."
                                    };
                                    let mut cl = ConvLine::plain(
                                        fold_id.clone(),
                                        0,
                                        Line::from(Span::styled(
                                            label.to_owned(),
                                            Style::default()
                                                .fg(palette.text_muted.to_ratatui())
                                                .add_modifier(Modifier::ITALIC),
                                        )),
                                    );
                                    cl.hits.push(LineHit {
                                        col_start: 0,
                                        col_end: label.width() as u16,
                                        action: HitAction::ToggleFold(fold_id.clone()),
                                    });
                                    lines.push(cl);
                                    if expanded {
                                        let st =
                                            Style::default().fg(palette.text_muted.to_ratatui());
                                        for (li, l) in
                                            wrap_plain_text(thinking, width.saturating_sub(2), st)
                                                .into_iter()
                                                .enumerate()
                                        {
                                            let mut spans = vec![Span::raw("  ")];
                                            spans.extend(l.spans);
                                            lines.push(ConvLine::plain(
                                                fold_id.clone(),
                                                li + 1,
                                                Line::from(spans),
                                            ));
                                        }
                                    }
                                }
                            }
                            "toolCall" => {
                                let call = parse_tool_call(part);
                                let res = tool_results.get(&call.id).cloned();
                                if is_standalone_tool(&call, res.as_ref()) {
                                    flush_normal_tools(
                                        &mut pending_normal_tools,
                                        &mut group_counter,
                                        &mut lines,
                                    );
                                    render_special_tool_lines(
                                        &format!("special-{}", call.id),
                                        &call,
                                        res.as_ref(),
                                        snap.running,
                                        width,
                                        palette,
                                        input.expanded_folds,
                                        pending_bitlocker.as_ref(),
                                        input.secret_buffer,
                                        input.secret_focused,
                                        &mut lines,
                                    );
                                } else {
                                    pending_normal_tools.push((call, res));
                                }
                            }
                            "text" => {
                                let text = part.get("text").and_then(Value::as_str).unwrap_or("");
                                if !text.trim().is_empty() {
                                    flush_normal_tools(
                                        &mut pending_normal_tools,
                                        &mut group_counter,
                                        &mut lines,
                                    );
                                    if !assistant_plain_text.is_empty() {
                                        assistant_plain_text.push('\n');
                                    }
                                    assistant_plain_text.push_str(text);
                                    let md_lines = render_markdown_lines(text, width, palette);
                                    let bid = format!("asst-{msg_idx}-{part_idx}");
                                    for (li, mdl) in md_lines.into_iter().enumerate() {
                                        let mut cl = ConvLine::plain(bid.clone(), li, mdl.line);
                                        if let Some((cs, ce, code_body)) = mdl.copy_tag {
                                            cl.hits.push(LineHit {
                                                col_start: cs,
                                                col_end: ce,
                                                action: HitAction::CopyText(code_body),
                                            });
                                        }
                                        lines.push(cl);
                                    }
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
                        flush_normal_tools(
                            &mut pending_normal_tools,
                            &mut group_counter,
                            &mut lines,
                        );
                        let bid = format!("asst-err-{msg_idx}");
                        let st = Style::default().fg(palette.status_danger.to_ratatui());
                        for (li, l) in wrap_plain_text(err_msg, width, st).into_iter().enumerate() {
                            lines.push(ConvLine::plain(bid.clone(), li, l));
                        }
                    }

                    // Turn summary line on the final assistant message (real backend fields only)
                    if Some(msg_idx) == last_assistant_idx && !snap.running {
                        flush_normal_tools(
                            &mut pending_normal_tools,
                            &mut group_counter,
                            &mut lines,
                        );
                        if let Some(summary_line) = build_real_turn_summary(
                            msg,
                            snap.usage.as_ref(),
                            width,
                            palette,
                            &assistant_plain_text,
                        ) {
                            lines.push(summary_line);
                        }
                        lines.push(ConvLine::plain(
                            format!("turn-gap-{msg_idx}"),
                            0,
                            Line::default(),
                        ));
                    }
                }
                _ => {}
            }
        }
        flush_normal_tools(&mut pending_normal_tools, &mut group_counter, &mut lines);

        // If a pending BitLocker interactive request exists without a rendered card yet, render an inline prompt
        if let Some(ref bl) = pending_bitlocker
            && !lines.iter().any(|l| l.block_id.contains(&bl.request_id))
        {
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

    // 3. Optimistic SessionOutbox items (both active session items & home_pending)
    for item in input.outbox_items {
        render_outbox_item(item, width, palette, &mut lines);
    }

    // 4. Local ephemeral notices (e.g. `/help` quick reference, never written to JSONL)
    for (idx, note) in input.local_notices.iter().enumerate() {
        let bid = format!("local-notice-{idx}");
        for (li, mdl) in render_markdown_lines(note, width, palette)
            .into_iter()
            .enumerate()
        {
            lines.push(ConvLine::plain(bid.clone(), li, mdl.line));
        }
    }

    ConversationBuildOutput {
        lines,
        pending_bitlocker,
        has_history_messages: has_messages,
    }
}

fn render_user_message(
    block_id: &str,
    msg: &Value,
    width: usize,
    palette: TuiPalette,
    lines: &mut Vec<ConvLine>,
) {
    let mut text_parts = Vec::new();
    let mut img_count = 0usize;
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
                    Some("image") => img_count += 1,
                    _ => {}
                }
            }
        }
    }
    let body = text_parts.join("\n");
    let display = if img_count > 0 && body.trim().is_empty() {
        format!("[附图 × {img_count}]")
    } else if img_count > 0 {
        format!("{body}  [附图 × {img_count}]")
    } else {
        body.clone()
    };

    let bg = palette.bg_surface.to_ratatui();
    let fg = palette.text_primary.to_ratatui();
    let copy_label = "[Copy]";
    let content_budget = width.saturating_sub(copy_label.width() + 4).max(8);
    let wrapped = wrap_plain_text(&display, content_budget, Style::default().fg(fg).bg(bg));

    for (li, wl) in wrapped.into_iter().enumerate() {
        let used: usize = wl.spans.iter().map(|s| s.content.width()).sum();
        let mut spans = vec![Span::styled("  ", Style::default().bg(bg))];
        spans.extend(wl.spans);
        let mut cl = ConvLine::plain(block_id.to_owned(), li, Line::default());
        if li == 0 {
            let right_pad = width.saturating_sub(2 + used + copy_label.width() + 1);
            spans.push(Span::styled(" ".repeat(right_pad), Style::default().bg(bg)));
            let cs = (2 + used + right_pad) as u16;
            spans.push(Span::styled(
                copy_label.to_owned(),
                Style::default().fg(palette.text_muted.to_ratatui()).bg(bg),
            ));
            spans.push(Span::styled(" ", Style::default().bg(bg)));
            cl.hits.push(LineHit {
                col_start: cs,
                col_end: cs + copy_label.width() as u16,
                action: HitAction::CopyText(body.clone()),
            });
        } else {
            let right_pad = width.saturating_sub(2 + used);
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

#[allow(clippy::too_many_arguments)]
fn render_normal_tool_lines(
    block_id: &str,
    call: &ToolCallInput,
    result: Option<&ToolResultInput>,
    indent: usize,
    width: usize,
    palette: TuiPalette,
    expanded_folds: &BTreeSet<String>,
    lines: &mut Vec<ConvLine>,
) {
    let pad = " ".repeat(indent);
    let avail = width.saturating_sub(indent).max(12);
    let card = result.map(|r| map_tool(call, r));
    let (dot_color, status_label) = match (&card, result) {
        (Some(c), _) => match c.status {
            CardStatus::Success => (palette.status_success, "Done"),
            CardStatus::Degraded => (palette.status_warning, "Degraded"),
            CardStatus::Error => (palette.status_danger, "Error"),
        },
        (None, None) => (palette.accent_ink, "Running"),
        (None, Some(r)) if r.is_error => (palette.status_danger, "Error"),
        (None, Some(_)) => (palette.status_success, "Done"),
    };

    let sig = truncate_to_width_ellipsis(&format_tool_call_sig(call), avail.saturating_sub(3));
    let expanded = expanded_folds.contains(block_id);
    let mut head = ConvLine::plain(
        block_id.to_owned(),
        0,
        Line::from(vec![
            Span::raw(pad.clone()),
            Span::styled("● ", Style::default().fg(dot_color.to_ratatui())),
            Span::styled(sig, Style::default().fg(palette.accent_ink.to_ratatui())),
        ]),
    );
    head.hits.push(LineHit {
        col_start: indent as u16,
        col_end: width.min(u16::MAX as usize) as u16,
        action: HitAction::ToggleFold(block_id.to_owned()),
    });
    lines.push(head);

    let elapsed = result
        .and_then(|r| r.details.as_ref())
        .and_then(|d| d.get("elapsedMs"))
        .and_then(Value::as_u64)
        .map(|ms| format!(" · {:.1}s", (ms as f64) / 1000.0))
        .unwrap_or_default();

    let summary_snippet = card
        .as_ref()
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
            _ => String::new(),
        })
        .unwrap_or_default();

    let sub = if summary_snippet.is_empty() {
        format!("{pad}  └ {status_label}{elapsed}")
    } else {
        format!("{pad}  └ {status_label} · {summary_snippet}{elapsed}")
    };
    lines.push(ConvLine::plain(
        block_id.to_owned(),
        1,
        Line::from(Span::styled(
            truncate_to_width_ellipsis(&sub, width),
            Style::default().fg(palette.text_secondary.to_ratatui()),
        )),
    ));

    if expanded && let Some(c) = card {
        let mut line_idx = 2usize;
        for b in &c.blocks {
            match b {
                ToolBlock::Fields { rows, .. } => {
                    for row in rows.iter().take(12) {
                        let line = format!("{pad}    {}: {}", row.label, row.value);
                        lines.push(ConvLine::plain(
                            block_id.to_owned(),
                            line_idx,
                            Line::from(Span::styled(
                                truncate_to_width_ellipsis(&line, width),
                                Style::default().fg(palette.text_primary.to_ratatui()),
                            )),
                        ));
                        line_idx += 1;
                    }
                }
                ToolBlock::Listing { items, .. } => {
                    for item in items.iter().take(10) {
                        let m: Vec<String> = item
                            .metrics
                            .iter()
                            .map(|r| format!("{} {}", r.label, r.value))
                            .collect();
                        let line = format!("{pad}    {}  {}", item.name, m.join(" · "));
                        lines.push(ConvLine::plain(
                            block_id.to_owned(),
                            line_idx,
                            Line::from(Span::styled(
                                truncate_to_width_ellipsis(&line, width),
                                Style::default().fg(palette.text_primary.to_ratatui()),
                            )),
                        ));
                        line_idx += 1;
                    }
                }
                ToolBlock::Text { text, .. } => {
                    for tl in text.lines().take(16) {
                        let line = format!("{pad}    {tl}");
                        lines.push(ConvLine::plain(
                            block_id.to_owned(),
                            line_idx,
                            Line::from(Span::styled(
                                truncate_to_width_ellipsis(&line, width),
                                Style::default().fg(palette.text_secondary.to_ratatui()),
                            )),
                        ));
                        line_idx += 1;
                    }
                }
                _ => {}
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_special_tool_lines(
    block_id: &str,
    call: &ToolCallInput,
    result: Option<&ToolResultInput>,
    live: bool,
    width: usize,
    palette: TuiPalette,
    expanded_folds: &BTreeSet<String>,
    pending_bitlocker: Option<&PendingBitlockerInfo>,
    secret_buffer: Option<&TuiSecretBuffer>,
    secret_focused: bool,
    lines: &mut Vec<ConvLine>,
) {
    let Some(view) = map_special_tool(call, result, live) else {
        render_normal_tool_lines(
            block_id,
            call,
            result,
            0,
            width,
            palette,
            expanded_folds,
            lines,
        );
        return;
    };

    let dot_color = special_status_color(view.status(), palette);
    let mut line_idx = 0usize;
    let border_st = Style::default().fg(palette.border_subtle.to_ratatui());

    match view {
        SpecialToolView::SysOverview {
            title,
            machine,
            cpu,
            memory,
            capacity,
            uptime,
            fields,
            ..
        } => {
            let head = format!("● {title}  {machine}");
            lines.push(ConvLine::plain(
                block_id.to_owned(),
                line_idx,
                Line::from(vec![
                    Span::styled("● ", Style::default().fg(dot_color.to_ratatui())),
                    Span::styled(
                        truncate_to_width_ellipsis(head[2..].trim_start(), width.saturating_sub(2)),
                        Style::default()
                            .fg(palette.text_primary.to_ratatui())
                            .add_modifier(Modifier::BOLD),
                    ),
                ]),
            ));
            line_idx += 1;

            let cpu_bar = render_mini_bar("CPU", cpu, 12);
            let mem_bar = render_mini_bar("内存", memory, 12);
            let metric_line = format!("  {cpu_bar}   {mem_bar}   {capacity}   {uptime}");
            lines.push(ConvLine::plain(
                block_id.to_owned(),
                line_idx,
                Line::from(Span::styled(
                    truncate_to_width_ellipsis(&metric_line, width),
                    Style::default().fg(palette.text_secondary.to_ratatui()),
                )),
            ));
            line_idx += 1;

            if !fields.is_empty() {
                let fold_id = format!("{block_id}-details");
                let expanded = expanded_folds.contains(&fold_id);
                let label = if expanded {
                    "  ▾ 详情"
                } else {
                    "  ▸ 详情"
                };
                let mut fl = ConvLine::plain(
                    fold_id.clone(),
                    line_idx,
                    Line::from(Span::styled(
                        label.to_owned(),
                        Style::default().fg(palette.text_muted.to_ratatui()),
                    )),
                );
                fl.hits.push(LineHit {
                    col_start: 2,
                    col_end: 12,
                    action: HitAction::ToggleFold(fold_id.clone()),
                });
                lines.push(fl);
                line_idx += 1;
                if expanded {
                    for f in fields.iter().take(12) {
                        lines.push(ConvLine::plain(
                            fold_id.clone(),
                            line_idx,
                            Line::from(Span::styled(
                                truncate_to_width_ellipsis(
                                    &format!("    {}: {}", f.label, f.value),
                                    width,
                                ),
                                Style::default().fg(palette.text_secondary.to_ratatui()),
                            )),
                        ));
                        line_idx += 1;
                    }
                }
            }
        }
        SpecialToolView::Runbook {
            title,
            summary,
            commands,
            level,
            ..
        } => {
            let runbook_id = (!call.id.is_empty()).then(|| call.id.clone());
            let export_label = "[导出并打开记事本]";
            let header_text = format!("● 命令清单 · {title} ({level})");
            let mut spans = vec![
                Span::styled("● ", Style::default().fg(dot_color.to_ratatui())),
                Span::styled(
                    truncate_to_width_ellipsis(
                        header_text.trim_start_matches("● "),
                        width.saturating_sub(export_label.width() + 4),
                    ),
                    Style::default()
                        .fg(palette.text_primary.to_ratatui())
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            let mut cl = ConvLine::plain(block_id.to_owned(), line_idx, Line::default());
            if let Some(rb_id) = runbook_id {
                let used: usize = spans.iter().map(|s| s.content.width()).sum();
                let pad = width.saturating_sub(used + export_label.width()).max(1);
                spans.push(Span::raw(" ".repeat(pad)));
                let cs = (used + pad) as u16;
                spans.push(Span::styled(
                    export_label.to_owned(),
                    Style::default().fg(palette.accent_ink.to_ratatui()),
                ));
                cl.hits.push(LineHit {
                    col_start: cs,
                    col_end: cs + export_label.width() as u16,
                    action: HitAction::ExportRunbook { runbook_id: rb_id },
                });
            }
            cl.line = Line::from(spans);
            lines.push(cl);
            line_idx += 1;

            if !summary.is_empty() {
                lines.push(ConvLine::plain(
                    block_id.to_owned(),
                    line_idx,
                    Line::from(Span::styled(
                        truncate_to_width_ellipsis(&format!("  {summary}"), width),
                        Style::default().fg(palette.text_secondary.to_ratatui()),
                    )),
                ));
                line_idx += 1;
            }
            for (ci, cmd) in commands.iter().enumerate() {
                let admin_tag = if cmd.admin { "管理员" } else { "普通" };
                let meta = format!(
                    "  {}. [{} · {}] {}",
                    ci + 1,
                    cmd.shell,
                    admin_tag,
                    cmd.summary
                );
                lines.push(ConvLine::plain(
                    block_id.to_owned(),
                    line_idx,
                    Line::from(Span::styled(
                        truncate_to_width_ellipsis(&meta, width),
                        Style::default().fg(palette.text_secondary.to_ratatui()),
                    )),
                ));
                line_idx += 1;

                let copy_lbl = "[Copy]";
                let cmd_text = truncate_to_width_ellipsis(
                    &format!("     {}", cmd.command),
                    width.saturating_sub(copy_lbl.width() + 2),
                );
                let pad = width
                    .saturating_sub(cmd_text.width() + copy_lbl.width())
                    .max(1);
                let cs = (cmd_text.width() + pad) as u16;
                let mut cmd_cl = ConvLine::plain(
                    block_id.to_owned(),
                    line_idx,
                    Line::from(vec![
                        Span::styled(
                            cmd_text,
                            Style::default().fg(palette.accent_ink.to_ratatui()),
                        ),
                        Span::raw(" ".repeat(pad)),
                        Span::styled(
                            copy_lbl.to_owned(),
                            Style::default().fg(palette.text_muted.to_ratatui()),
                        ),
                    ]),
                );
                cmd_cl.hits.push(LineHit {
                    col_start: cs,
                    col_end: cs + copy_lbl.width() as u16,
                    action: HitAction::CopyText(cmd.command.clone()),
                });
                lines.push(cmd_cl);
                line_idx += 1;
            }
        }
        SpecialToolView::WebSearch {
            title,
            summary,
            queries,
            ..
        } => {
            let fold_id = format!("{block_id}-queries");
            let expanded = expanded_folds.contains(&fold_id);
            let marker = if expanded { "▾" } else { "▸" };
            let head = format!("● {title} · {summary}  {marker} {} 个检索词", queries.len());
            let mut cl = ConvLine::plain(
                fold_id.clone(),
                line_idx,
                Line::from(vec![
                    Span::styled("● ", Style::default().fg(dot_color.to_ratatui())),
                    Span::styled(
                        truncate_to_width_ellipsis(
                            head.trim_start_matches("● "),
                            width.saturating_sub(2),
                        ),
                        Style::default().fg(palette.text_secondary.to_ratatui()),
                    ),
                ]),
            );
            cl.hits.push(LineHit {
                col_start: 0,
                col_end: width.min(u16::MAX as usize) as u16,
                action: HitAction::ToggleFold(fold_id.clone()),
            });
            lines.push(cl);
            line_idx += 1;
            if expanded {
                for q in queries {
                    lines.push(ConvLine::plain(
                        fold_id.clone(),
                        line_idx,
                        Line::from(Span::styled(
                            truncate_to_width_ellipsis(&format!("  └ {q}"), width),
                            Style::default().fg(palette.text_muted.to_ratatui()),
                        )),
                    ));
                    line_idx += 1;
                }
            }
        }
        SpecialToolView::BitLocker {
            title,
            summary,
            volumes,
            ..
        } => {
            lines.push(ConvLine::plain(
                block_id.to_owned(),
                line_idx,
                Line::from(vec![
                    Span::styled("● ", Style::default().fg(dot_color.to_ratatui())),
                    Span::styled(
                        truncate_to_width_ellipsis(
                            &format!("{title} · {summary}"),
                            width.saturating_sub(2),
                        ),
                        Style::default()
                            .fg(palette.text_primary.to_ratatui())
                            .add_modifier(Modifier::BOLD),
                    ),
                ]),
            ));
            line_idx += 1;
            for v in volumes {
                let pct = v
                    .percentage
                    .map(|p| format!("  {} {p:.0}%", render_progress_cells(p / 100.0, 10)))
                    .unwrap_or_default();
                let st_label = if !v.operation.is_empty() {
                    format!("{} · {}", v.conversion, v.operation)
                } else if !v.lock.is_empty() {
                    format!("{} · {}", v.conversion, v.lock)
                } else {
                    v.conversion.clone()
                };
                let row = format!("  {}  {}{pct}", v.drive, st_label);
                lines.push(ConvLine::plain(
                    block_id.to_owned(),
                    line_idx,
                    Line::from(Span::styled(
                        truncate_to_width_ellipsis(&row, width),
                        Style::default().fg(palette.text_secondary.to_ratatui()),
                    )),
                ));
                line_idx += 1;
            }
            if let Some(bl) = pending_bitlocker {
                render_pending_bitlocker_prompt(
                    bl,
                    secret_buffer,
                    secret_focused,
                    width,
                    palette,
                    lines,
                );
            }
        }
    }

    lines.push(ConvLine::plain(
        format!("{block_id}-rule"),
        line_idx,
        Line::from(Span::styled("─".repeat(width.min(48)), border_st)),
    ));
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
    if bl.kind == "unlock" {
        let drive = bl.drive_letter.as_deref().unwrap_or("目标卷");
        let prot = bl
            .protector_id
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
            "XXXXXX-XXXXXX-XXXXXX-XXXXXX-XXXXXX-XXXXXX-XXXXXX-XXXXXX".to_owned()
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
        let cancel_lbl = "[取消]";
        let line_text = format!("  密码: {placeholder}");
        let pad = width
            .saturating_sub(line_text.width() + cancel_lbl.width() + 2)
            .max(1);
        let cancel_start = (line_text.width() + pad) as u16;
        let mut input_line = ConvLine::plain(
            bid.clone(),
            1,
            Line::from(vec![
                Span::styled(line_text, box_style),
                Span::styled(" ".repeat(pad), box_style),
                Span::styled(
                    cancel_lbl.to_owned(),
                    Style::default().fg(palette.status_danger.to_ratatui()),
                ),
            ]),
        );
        input_line.hits.push(LineHit {
            col_start: 2,
            col_end: cancel_start.saturating_sub(1),
            action: HitAction::FocusBitlockerInput {
                request_id: bl.request_id.clone(),
            },
        });
        input_line.hits.push(LineHit {
            col_start: cancel_start,
            col_end: cancel_start + cancel_lbl.width() as u16,
            action: HitAction::CancelBitlocker {
                request_id: bl.request_id.clone(),
            },
        });
        lines.push(input_line);

        if let Some(err) = secret_buffer
            .filter(|s| s.request_id == bl.request_id)
            .and_then(|s| s.error_message.as_deref())
        {
            lines.push(ConvLine::plain(
                bid,
                2,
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
        let confirm_lbl = "[确认解密]";
        let cancel_lbl = "[取消]";
        let desc = format!("  [BitLocker 完整解密] 目标：{vols}  ");
        let c_start = desc.width() as u16;
        let x_start = c_start + confirm_lbl.width() as u16 + 2;
        let mut cl = ConvLine::plain(
            bid,
            0,
            Line::from(vec![
                Span::styled(
                    desc,
                    Style::default()
                        .fg(palette.status_warning.to_ratatui())
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    confirm_lbl.to_owned(),
                    Style::default()
                        .fg(palette.accent_ink.to_ratatui())
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(
                    cancel_lbl.to_owned(),
                    Style::default().fg(palette.text_secondary.to_ratatui()),
                ),
            ]),
        );
        cl.hits.push(LineHit {
            col_start: c_start,
            col_end: c_start + confirm_lbl.width() as u16,
            action: HitAction::ConfirmBitlockerDecrypt {
                request_id: bl.request_id.clone(),
            },
        });
        cl.hits.push(LineHit {
            col_start: x_start,
            col_end: x_start + cancel_lbl.width() as u16,
            action: HitAction::CancelBitlocker {
                request_id: bl.request_id.clone(),
            },
        });
        lines.push(cl);
    }
}

fn render_outbox_item(
    item: &OutboxItem,
    width: usize,
    palette: TuiPalette,
    lines: &mut Vec<ConvLine>,
) {
    let bid = format!("outbox-{}", item.client_message_id);
    let bg = palette.bg_surface.to_ratatui();
    let preview = if item.text.trim().is_empty() && !item.images.is_empty() {
        format!("[附图 × {}]", item.images.len())
    } else {
        item.text.clone()
    };
    let head = truncate_to_width_ellipsis(&format!("  {preview}"), width);
    let pad = width.saturating_sub(head.width());
    lines.push(ConvLine::plain(
        bid.clone(),
        0,
        Line::from(vec![
            Span::styled(
                head,
                Style::default()
                    .fg(palette.text_primary.to_ratatui())
                    .bg(bg),
            ),
            Span::styled(" ".repeat(pad), Style::default().bg(bg)),
        ]),
    ));

    match &item.state {
        OutboxItemState::CreatingSession { .. } | OutboxItemState::Sending => {
            lines.push(ConvLine::plain(
                bid,
                1,
                Line::from(Span::styled(
                    "  发送中…".to_owned(),
                    Style::default().fg(palette.text_muted.to_ratatui()),
                )),
            ));
        }
        OutboxItemState::Uncertain { message } => {
            let reason = if message.is_empty() {
                "发送状态待确认，建议先重试核对回执"
            } else {
                message.as_str()
            };
            push_outbox_action_line(
                &bid,
                item,
                true,
                reason,
                palette.status_warning,
                width,
                palette,
                lines,
            );
        }
        OutboxItemState::PausedStorageFull { message } => {
            let reason = if message.is_empty() {
                "本机存储空间已满（507），请清理空间后重试"
            } else {
                message.as_str()
            };
            push_outbox_action_line(
                &bid,
                item,
                false,
                reason,
                palette.status_danger,
                width,
                palette,
                lines,
            );
        }
        OutboxItemState::Failed { message, .. } => {
            let reason = if message.is_empty() {
                "发送失败"
            } else {
                message.as_str()
            };
            push_outbox_action_line(
                &bid,
                item,
                false,
                reason,
                palette.status_danger,
                width,
                palette,
                lines,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn push_outbox_action_line(
    bid: &str,
    item: &OutboxItem,
    is_uncertain: bool,
    reason: &str,
    color: Rgb,
    width: usize,
    palette: TuiPalette,
    lines: &mut Vec<ConvLine>,
) {
    let retry_lbl = if is_uncertain {
        "[重试核对]"
    } else {
        "[重试]"
    };
    let edit_lbl = "[编辑]";
    let rm_lbl = "[移除]";
    let actions_w = retry_lbl.width() + edit_lbl.width() + rm_lbl.width() + 4;
    let prefix = format!(
        "  ⚠ {}  ",
        truncate_to_width_ellipsis(reason, width.saturating_sub(actions_w + 6).max(8))
    );
    let r_start = prefix.width() as u16;
    let e_start = r_start + retry_lbl.width() as u16 + 2;
    let d_start = e_start + edit_lbl.width() as u16 + 2;
    let mut cl = ConvLine::plain(
        bid.to_owned(),
        1,
        Line::from(vec![
            Span::styled(prefix, Style::default().fg(color.to_ratatui())),
            Span::styled(
                retry_lbl.to_owned(),
                Style::default()
                    .fg(palette.accent_ink.to_ratatui())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(
                edit_lbl.to_owned(),
                Style::default().fg(palette.text_secondary.to_ratatui()),
            ),
            Span::raw("  "),
            Span::styled(
                rm_lbl.to_owned(),
                Style::default().fg(palette.text_muted.to_ratatui()),
            ),
        ]),
    );
    cl.hits.push(LineHit {
        col_start: r_start,
        col_end: r_start + retry_lbl.width() as u16,
        action: HitAction::OutboxRetry {
            session_id: item.session_id.clone(),
            client_message_id: item.client_message_id.clone(),
        },
    });
    cl.hits.push(LineHit {
        col_start: e_start,
        col_end: e_start + edit_lbl.width() as u16,
        action: HitAction::OutboxEdit {
            session_id: item.session_id.clone(),
            client_message_id: item.client_message_id.clone(),
            is_uncertain,
        },
    });
    cl.hits.push(LineHit {
        col_start: d_start,
        col_end: d_start + rm_lbl.width() as u16,
        action: HitAction::OutboxRemove {
            session_id: item.session_id.clone(),
            client_message_id: item.client_message_id.clone(),
            is_uncertain,
        },
    });
    lines.push(cl);
}

/// Renders real backend turn summary (`> 耗时 · Token · 缓存命中率`) with a `[Copy]` tag.
fn build_real_turn_summary(
    msg: &Value,
    session_usage: Option<&Value>,
    width: usize,
    palette: TuiPalette,
    assistant_plain_text: &str,
) -> Option<ConvLine> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(work) = msg.get("work").and_then(Value::as_object)
        && let (Some(s), Some(e)) = (
            work.get("startedAt").and_then(Value::as_u64),
            work.get("endedAt").and_then(Value::as_u64),
        )
        && e >= s
    {
        parts.push(format!("{:.1}s", ((e - s) as f64) / 1000.0));
    }

    let tokens_obj = session_usage
        .and_then(|u| u.get("tokens"))
        .or_else(|| msg.get("usage"))
        .and_then(Value::as_object);
    if let Some(t) = tokens_obj {
        let inp = t.get("input").and_then(Value::as_u64).unwrap_or(0);
        let out = t.get("output").and_then(Value::as_u64).unwrap_or(0);
        if inp > 0 || out > 0 {
            parts.push(format!("↑{inp} ↓{out}"));
        }
    }
    if let Some(hit) = session_usage
        .and_then(|u| u.get("cacheHitRate"))
        .and_then(Value::as_f64)
    {
        parts.push(format!("缓存 {:.0}%", (hit * 100.0).clamp(0.0, 100.0)));
    }
    if parts.is_empty() && assistant_plain_text.is_empty() {
        return None;
    }

    let left = if parts.is_empty() {
        "> 完成".to_owned()
    } else {
        format!("> {}", parts.join("  |  "))
    };
    let copy_lbl = "[Copy]";
    let left_cut = truncate_to_width_ellipsis(&left, width.saturating_sub(copy_lbl.width() + 2));
    let mut spans = vec![Span::styled(
        left_cut.clone(),
        Style::default().fg(palette.text_muted.to_ratatui()),
    )];
    let mut cl = ConvLine::plain("turn-summary", 0, Line::default());
    if !assistant_plain_text.is_empty() {
        let pad = width
            .saturating_sub(left_cut.width() + copy_lbl.width())
            .max(1);
        let cs = (left_cut.width() + pad) as u16;
        spans.push(Span::raw(" ".repeat(pad)));
        spans.push(Span::styled(
            copy_lbl.to_owned(),
            Style::default().fg(palette.text_muted.to_ratatui()),
        ));
        cl.hits.push(LineHit {
            col_start: cs,
            col_end: cs + copy_lbl.width() as u16,
            action: HitAction::CopyText(assistant_plain_text.to_owned()),
        });
    }
    cl.line = Line::from(spans);
    Some(cl)
}

fn extract_pending_bitlocker(bitlocker: Option<&Value>) -> Option<PendingBitlockerInfo> {
    let arr = bitlocker?.get("requests")?.as_array()?;
    for req in arr {
        let status = req.get("status").and_then(Value::as_str).unwrap_or("");
        if status != "pending" {
            continue;
        }
        let id = req.get("id").and_then(Value::as_str)?.to_owned();
        let kind = req
            .get("kind")
            .or_else(|| req.get("scope"))
            .and_then(Value::as_str)
            .unwrap_or("unlock")
            .to_owned();
        let drive_letter = req
            .get("drive")
            .or_else(|| req.get("driveLetter"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let protector_id = req
            .get("protectorId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let volumes = req
            .get("volumes")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| {
                        v.as_str()
                            .or_else(|| v.get("drive").and_then(Value::as_str))
                            .map(str::to_owned)
                    })
                    .collect()
            })
            .unwrap_or_default();
        return Some(PendingBitlockerInfo {
            request_id: id,
            kind,
            drive_letter,
            protector_id,
            volumes,
        });
    }
    None
}

fn special_status_color(st: SpecialStatus, palette: TuiPalette) -> Rgb {
    match st {
        SpecialStatus::Success => palette.status_success,
        SpecialStatus::Running | SpecialStatus::Pending => palette.accent_ink,
        SpecialStatus::Degraded | SpecialStatus::Unknown | SpecialStatus::Interrupted => {
            palette.status_warning
        }
        SpecialStatus::Error => palette.status_danger,
        SpecialStatus::Cancelled => palette.text_muted,
    }
}

fn render_progress_cells(ratio: f64, width: usize) -> String {
    let filled = ((ratio.clamp(0.0, 1.0) * (width as f64)).round() as usize).min(width);
    format!("[{}{}]", "█".repeat(filled), "─".repeat(width - filled))
}

fn render_mini_bar(label: &str, pct: Option<f64>, cells: usize) -> String {
    match pct {
        Some(p) => format!(
            "{label} {} {:.0}%",
            render_progress_cells(p / 100.0, cells),
            p
        ),
        None => format!("{label} —"),
    }
}
