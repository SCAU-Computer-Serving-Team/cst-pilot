use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::branding::truncate_to_width_ellipsis;
use crate::conversation::BRAILLE_SPINNER;
use crate::theme::TuiPalette;

const ICON_FOLDER: &str = "\u{EA83}";
const ICON_CHECK: &str = "\u{EAB2}";
const ICON_CLOSE: &str = "\u{EA76}";
const ICON_SPARKLE: &str = "\u{EC10}";
const ICON_DATABASE: &str = "\u{EACE}";
const CTX_SLICES: [char; 8] = [
    '\u{F0A9E}',
    '\u{F0A9F}',
    '\u{F0AA0}',
    '\u{F0AA1}',
    '\u{F0AA2}',
    '\u{F0AA3}',
    '\u{F0AA4}',
    '\u{F0AA5}',
];

/// Column spans for the right-aligned context-capacity widget on status bar Row 1
/// (`IoYJe > ojg3K > zO4PQ` / `B5HI9p > HUjFF`, `T-27`) so GPU painting renders the slice icon
/// and 8-cell rail at `15px` and the percentage/token readout at `13px` (scaled with base font)
/// without disturbing the 5-tier scale of the main terminal grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusCapacityMeta {
    pub icon_col: u16,
    pub rail_start_col: u16,
    pub rail_end_col: u16,
    pub metrics_start_col: u16,
    pub metrics_end_col: u16,
}

#[derive(Debug, Clone, Default)]
pub struct StatusBarData {
    pub cwd: String,
    pub running: bool,
    pub compacting: bool,
    pub aborted: bool,
    pub status_elapsed_label: Option<String>,
    pub context_used_tokens: Option<u64>,
    pub context_window_tokens: Option<u64>,
    pub context_estimated: bool,
    pub model_provider: String,
    pub model_id: String,
    pub thinking_level: String,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_hit_rate: Option<f64>,
    pub font_size: u16,
    pub spinner_frame: usize,
}

fn format_compact_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        let s = format!("{:.1}", (n as f64) / 1_000_000.0);
        format!("{}M", s.trim_end_matches(".0"))
    } else if n >= 1_000 {
        let s = format!("{:.1}", (n as f64) / 1_000.0);
        format!("{}k", s.trim_end_matches(".0"))
    } else {
        n.to_string()
    }
}

/// Renders the 2-line Nerd Font status bar aligned with `IoYJe` (`TwRDh` / `B5HI9p`).
pub fn render_status_bar(
    width: usize,
    data: &StatusBarData,
    palette: TuiPalette,
) -> [Line<'static>; 2] {
    render_status_bar_with_meta(width, data, palette).0
}

/// Renders the 2-line Nerd Font status bar alongside column metadata for the Row 1 capacity
/// rail & metrics readout (`IoYJe > ojg3K`, `T-27`).
pub fn render_status_bar_with_meta(
    width: usize,
    data: &StatusBarData,
    palette: TuiPalette,
) -> ([Line<'static>; 2], Option<StatusCapacityMeta>) {
    let narrow = width < 88;
    let spin_ch = BRAILLE_SPINNER[data.spinner_frame % BRAILLE_SPINNER.len()];

    // Row 1: cod-folder cwd + run status (left) | ring + 8-cell rail + integer % (right)
    let status_text = if data.compacting {
        format!("{spin_ch} compacting")
    } else if data.running {
        match &data.status_elapsed_label {
            Some(el) => format!("{spin_ch} running {el}"),
            None => format!("{spin_ch} running"),
        }
    } else if data.aborted {
        match &data.status_elapsed_label {
            Some(el) => format!("{ICON_CLOSE} aborted {el}"),
            None => format!("{ICON_CLOSE} aborted"),
        }
    } else {
        match &data.status_elapsed_label {
            Some(el) => format!("{ICON_CHECK} done {el}"),
            None => format!("{ICON_CHECK} ready"),
        }
    };
    let status_color = if data.compacting {
        palette.status_warning
    } else if data.running {
        palette.accent_ink
    } else if data.aborted {
        palette.status_danger
    } else {
        palette.status_success
    };

    let ctx_widget: Option<(Vec<Span<'static>>, usize, usize, usize)> =
        match (data.context_used_tokens, data.context_window_tokens) {
            (Some(used), Some(win)) if win > 0 => {
                let ratio = ((used as f64) / (win as f64)).clamp(0.0, 1.0);
                let pct_int = (ratio * 100.0).round().clamp(0.0, 100.0) as u64;
                let slice_idx = ((ratio * 7.0).round() as usize).min(7);
                let slice_ch = CTX_SLICES[slice_idx];
                let active_color = if pct_int > 90 {
                    palette.status_danger
                } else if pct_int >= 70 {
                    palette.status_warning
                } else if data.running {
                    palette.accent_ink
                } else {
                    palette.text_secondary
                };
                let text_color = if pct_int > 90 {
                    palette.status_danger
                } else if pct_int >= 70 {
                    palette.status_warning
                } else {
                    palette.text_secondary
                };
                let prefix = if data.context_estimated { "~" } else { "" };
                let metrics = format!(
                    " {prefix}{pct_int}% · {prefix}{}/{}",
                    format_compact_tokens(used),
                    format_compact_tokens(win)
                );
                let icon_w = slice_ch.to_string().width();
                let mut spans = Vec::new();
                let mut total_w = 0usize;
                let rail_w;
                if narrow {
                    let head = slice_ch.to_string();
                    total_w += head.width();
                    rail_w = 0;
                    spans.push(Span::styled(
                        head,
                        Style::default().fg(active_color.to_ratatui()),
                    ));
                } else {
                    let filled = if used > 0 {
                        ((ratio * 8.0).round() as usize).clamp(1, 8)
                    } else {
                        0
                    };
                    let unfilled = 8 - filled;
                    let head = format!("{slice_ch} {}", "━".repeat(filled));
                    total_w += head.width();
                    rail_w = 8;
                    spans.push(Span::styled(
                        head,
                        Style::default().fg(active_color.to_ratatui()),
                    ));
                    if unfilled > 0 {
                        let tail_rail = "─".repeat(unfilled);
                        total_w += tail_rail.width();
                        spans.push(Span::styled(
                            tail_rail,
                            Style::default().fg(palette.border_strong.to_ratatui()),
                        ));
                    }
                }
                total_w += metrics.width();
                spans.push(Span::styled(
                    metrics,
                    Style::default().fg(text_color.to_ratatui()),
                ));
                Some((spans, total_w, icon_w, rail_w))
            }
            _ => None,
        };

    let right1_w = ctx_widget.as_ref().map_or(0, |(_, w, _, _)| *w);
    let status_w = status_text.width();
    let cwd_prefix = format!("{ICON_FOLDER} ");
    let gap_sep = "  ";
    let cwd_budget = width
        .saturating_sub(right1_w)
        .saturating_sub(status_w)
        .saturating_sub(cwd_prefix.width() + gap_sep.width() + 2);
    let cwd_shown = if cwd_budget >= 6 {
        shorten_head(&data.cwd, cwd_budget)
    } else {
        String::new()
    };

    let mut row1_spans = Vec::new();
    let mut left1_w = 0usize;
    if !cwd_shown.is_empty() {
        left1_w += cwd_prefix.width() + cwd_shown.width() + gap_sep.width();
        row1_spans.push(Span::styled(
            cwd_prefix,
            Style::default().fg(palette.text_muted.to_ratatui()),
        ));
        row1_spans.push(Span::styled(
            cwd_shown,
            Style::default().fg(palette.text_secondary.to_ratatui()),
        ));
        row1_spans.push(Span::raw(gap_sep));
    }
    left1_w += status_w;
    row1_spans.push(Span::styled(
        status_text,
        Style::default().fg(status_color.to_ratatui()),
    ));
    let mut capacity_meta = None;
    if let Some((right_spans, total_w, icon_w, rail_w)) = ctx_widget
        && left1_w + 2 + right1_w <= width
    {
        let pad = width - left1_w - right1_w;
        let start_col = (left1_w + pad) as u16;
        let (rail_start_col, rail_end_col) = if rail_w > 0 {
            let rs = start_col.saturating_add((icon_w + 1) as u16);
            (rs, rs.saturating_add(rail_w as u16))
        } else {
            let rs = start_col.saturating_add(icon_w as u16);
            (rs, rs)
        };
        capacity_meta = Some(StatusCapacityMeta {
            icon_col: start_col,
            rail_start_col,
            rail_end_col,
            metrics_start_col: rail_end_col,
            metrics_end_col: start_col.saturating_add(total_w as u16),
        });
        row1_spans.push(Span::raw(" ".repeat(pad)));
        row1_spans.extend(right_spans);
    }

    // Row 2: cod-sparkle model · thinking (left) | ↑ ↓ · cod-database cache% (right)
    let model_prefix_opt = if data.model_id.is_empty() {
        None
    } else if data.model_provider.is_empty() {
        Some(data.model_id.clone())
    } else {
        Some(format!("{}/{}", data.model_provider, data.model_id))
    };

    let mut right2_parts = Vec::new();
    let mut tok = Vec::new();
    if let Some(inp) = data.input_tokens {
        tok.push(format!("↑{}", format_compact_tokens(inp)));
    }
    if let Some(out) = data.output_tokens {
        tok.push(format!("↓{}", format_compact_tokens(out)));
    }
    if !tok.is_empty() {
        right2_parts.push(tok.join(" "));
    }
    if let Some(rate) = data.cache_hit_rate {
        right2_parts.push(format!(
            "{ICON_DATABASE} {:.0}%",
            (rate * 100.0).clamp(0.0, 100.0)
        ));
    } else if let Some(cr) = data.cache_read_tokens
        && cr > 0
    {
        right2_parts.push(format!("{ICON_DATABASE} {}", format_compact_tokens(cr)));
    }
    let right2 = right2_parts.join(" · ");
    let right2_w = right2.width();

    let spark_prefix = format!("{ICON_SPARKLE} ");
    let left2_budget = width
        .saturating_sub(right2_w + spark_prefix.width() + 2)
        .max(6);

    let mut row2_spans = vec![Span::styled(
        spark_prefix.clone(),
        Style::default().fg(palette.text_muted.to_ratatui()),
    )];
    let left2_body_w = match model_prefix_opt {
        None => {
            let text = truncate_to_width_ellipsis("未选择模型", left2_budget);
            let w = text.width();
            row2_spans.push(Span::styled(
                text,
                Style::default().fg(palette.text_secondary.to_ratatui()),
            ));
            w
        }
        Some(model_part) => {
            let sep = " · ";
            let think = data.thinking_level.as_str();
            let think_w = think.width();
            let sep_w = sep.width();
            if !think.is_empty() && left2_budget > sep_w + think_w + 3 {
                let model_budget = left2_budget - sep_w - think_w;
                let model_cut = truncate_to_width_ellipsis(&model_part, model_budget);
                let w = model_cut.width() + sep_w + think_w;
                row2_spans.push(Span::styled(
                    format!("{model_cut}{sep}"),
                    Style::default().fg(palette.text_secondary.to_ratatui()),
                ));
                row2_spans.push(Span::styled(
                    think.to_owned(),
                    Style::default()
                        .fg(palette.thinking_level_color(think).to_ratatui())
                        .add_modifier(ratatui::style::Modifier::BOLD),
                ));
                w
            } else {
                let full = format!("{model_part}{sep}{think}");
                let cut = truncate_to_width_ellipsis(&full, left2_budget);
                let w = cut.width();
                row2_spans.push(Span::styled(
                    cut,
                    Style::default().fg(palette.text_secondary.to_ratatui()),
                ));
                w
            }
        }
    };
    let left2_w = spark_prefix.width() + left2_body_w;
    if !right2.is_empty() && left2_w + 2 + right2_w <= width {
        row2_spans.push(Span::raw(" ".repeat(width - left2_w - right2_w)));
        row2_spans.push(Span::styled(
            right2,
            Style::default().fg(palette.text_muted.to_ratatui()),
        ));
    }

    (
        [Line::from(row1_spans), Line::from(row2_spans)],
        capacity_meta,
    )
}

fn shorten_head(text: &str, max_width: usize) -> String {
    if text.width() <= max_width {
        return text.to_owned();
    }
    if max_width <= 2 {
        return truncate_to_width_ellipsis(text, max_width);
    }
    let mut kept = String::new();
    let mut w = 0usize;
    let budget = max_width - 1;
    for ch in text.chars().rev() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw > budget {
            break;
        }
        w += cw;
        kept.push(ch);
    }
    let tail: String = kept.chars().rev().collect();
    format!("…{tail}")
}
