use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::branding::truncate_to_width_ellipsis;
use crate::theme::TuiPalette;

#[derive(Debug, Clone, Default)]
pub struct StatusBarData {
    pub cwd: String,
    pub running: bool,
    pub compacting: bool,
    pub aborted: bool,
    pub status_elapsed_label: Option<String>,
    pub context_used_tokens: Option<u64>,
    pub context_window_tokens: Option<u64>,
    pub model_provider: String,
    pub model_id: String,
    pub thinking_level: String,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_hit_rate: Option<f64>,
    pub font_size: u16,
}

fn format_compact_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", (n as f64) / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", (n as f64) / 1_000.0)
    } else {
        n.to_string()
    }
}

fn render_ctx_bar(used: u64, window: u64, bar_cells: usize) -> String {
    let ratio = if window == 0 {
        0.0
    } else {
        ((used as f64) / (window as f64)).clamp(0.0, 1.0)
    };
    let filled = ((ratio * (bar_cells as f64)).round() as usize).min(bar_cells);
    let empty = bar_cells.saturating_sub(filled);
    format!(
        "ctx [{}{}] {:.1}% · {}/{}",
        "█".repeat(filled),
        "─".repeat(empty),
        ratio * 100.0,
        format_compact_tokens(used),
        format_compact_tokens(window)
    )
}

/// Renders the adaptive 2-line footer bar aligned with `Ed7xS` (`O823Ea`),
/// gracefully collapsing secondary stats on narrow viewports (`cols < 88`).
pub fn render_status_bar(
    width: usize,
    data: &StatusBarData,
    palette: TuiPalette,
) -> [Line<'static>; 2] {
    let narrow = width < 88;

    // Row 1: cwd + run status (left) | context progress bar (right)
    let status_text = if data.compacting {
        "● compacting".to_owned()
    } else if data.running {
        match &data.status_elapsed_label {
            Some(el) => format!("● running {el}"),
            None => "● running".to_owned(),
        }
    } else if data.aborted {
        match &data.status_elapsed_label {
            Some(el) => format!("✕ aborted {el}"),
            None => "✕ aborted".to_owned(),
        }
    } else {
        match &data.status_elapsed_label {
            Some(el) => format!("✓ done {el}"),
            None => "✓ ready".to_owned(),
        }
    };
    let status_color = if data.running || data.compacting {
        palette.accent_ink
    } else if data.aborted {
        palette.status_warning
    } else {
        palette.status_success
    };

    let right1 = match (data.context_used_tokens, data.context_window_tokens) {
        (Some(used), Some(win)) if win > 0 => {
            if narrow {
                format!(
                    "ctx {:.0}% · {}/{}",
                    ((used as f64) / (win as f64) * 100.0).clamp(0.0, 100.0),
                    format_compact_tokens(used),
                    format_compact_tokens(win)
                )
            } else {
                render_ctx_bar(used, win, 14)
            }
        }
        _ => String::new(),
    };

    let right1_w = right1.width();
    let status_w = status_text.width();
    let cwd_budget = width
        .saturating_sub(right1_w)
        .saturating_sub(status_w)
        .saturating_sub(4);
    let cwd_shown = if cwd_budget >= 6 {
        shorten_head(&data.cwd, cwd_budget)
    } else {
        String::new()
    };

    let mut row1_spans = Vec::new();
    let mut left1_w = 0usize;
    if !cwd_shown.is_empty() {
        left1_w += cwd_shown.width() + 2;
        row1_spans.push(Span::styled(
            cwd_shown,
            Style::default().fg(palette.accent_ink.to_ratatui()),
        ));
        row1_spans.push(Span::raw("  "));
    }
    left1_w += status_w;
    row1_spans.push(Span::styled(
        status_text,
        Style::default().fg(status_color.to_ratatui()),
    ));
    if !right1.is_empty() && left1_w + 2 + right1_w <= width {
        let pad = width - left1_w - right1_w;
        row1_spans.push(Span::raw(" ".repeat(pad)));
        row1_spans.push(Span::styled(
            right1,
            Style::default().fg(palette.text_secondary.to_ratatui()),
        ));
    }

    // Row 2: model + thinking (left) | branch token + cache hit stats (right)
    let left2_raw = if data.model_id.is_empty() {
        "</> 未选择模型".to_owned()
    } else if data.model_provider.is_empty() {
        format!("</> {} · {}", data.model_id, data.thinking_level)
    } else {
        format!(
            "</> {} · {} · {}",
            data.model_provider, data.model_id, data.thinking_level
        )
    };

    let right2 = if narrow {
        format!("{}px", data.font_size)
    } else {
        let mut parts = Vec::new();
        if let Some(inp) = data.input_tokens {
            parts.push(format!("↑ {}", format_compact_tokens(inp)));
        }
        if let Some(out) = data.output_tokens {
            parts.push(format!("↓ {}", format_compact_tokens(out)));
        }
        if let Some(rate) = data.cache_hit_rate {
            parts.push(format!("cache {:.0}%", (rate * 100.0).clamp(0.0, 100.0)));
        } else if let Some(cr) = data.cache_read_tokens
            && cr > 0
        {
            parts.push(format!("R {}", format_compact_tokens(cr)));
        }
        parts.push(format!("{}px", data.font_size));
        parts.join("  |  ")
    };

    let right2_w = right2.width();
    let left2_budget = width.saturating_sub(right2_w + 2).max(8);
    let left2 = truncate_to_width_ellipsis(&left2_raw, left2_budget);
    let left2_w = left2.width();
    let mut row2_spans = vec![Span::styled(
        left2,
        Style::default().fg(palette.text_secondary.to_ratatui()),
    )];
    if left2_w + 2 + right2_w <= width {
        row2_spans.push(Span::raw(" ".repeat(width - left2_w - right2_w)));
        row2_spans.push(Span::styled(
            right2,
            Style::default().fg(palette.text_muted.to_ratatui()),
        ));
    }

    [Line::from(row1_spans), Line::from(row2_spans)]
}

fn shorten_head(text: &str, max_width: usize) -> String {
    if text.width() <= max_width {
        return text.to_owned();
    }
    if max_width <= 2 {
        return truncate_to_width_ellipsis(text, max_width);
    }
    let chars: Vec<char> = text.chars().collect();
    let mut keep = Vec::new();
    let mut used = 1usize; // leading '…'
    for &ch in chars.iter().rev() {
        let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > max_width {
            break;
        }
        keep.push(ch);
        used += w;
    }
    keep.reverse();
    let mut out = String::from("…");
    for ch in keep {
        out.push(ch);
    }
    out
}
