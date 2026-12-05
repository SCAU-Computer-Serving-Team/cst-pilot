use std::f32::consts::TAU;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::theme::{Rgb, TuiPalette};

const BRAND: &str = "cst-pilot";
const TAGLINE: &str = "用心服务，真诚为您";
const ASK_LINE: &str = "CST-pilot on your side";
const TIP_COMMANDS: [&str; 5] = ["/login", "/scoped-models", "/model", "/resume", "/tree"];

pub const BRANDING_FREEZE_AT_SECS: f32 = 21.0;
const LOOP_SECS: f32 = 12.0;

const SWEEP_MARGIN: usize = 3;
const SWEEP_PATCH: f32 = 38.0;
const SWEEP_SPEED: f32 = 24.0;
const SWEEP_DELAY: f32 = 0.2;
const SWEEP_SLANT: f32 = 0.55;
const SWEEP_CUT: f32 = 38.0;

const MIN_LEFT_WIDTH: usize = 28;
const MIN_TIPS_WIDTH: usize = 16;
const MAX_TIPS_WIDTH: usize = 28;
const COLUMN_GAP: usize = 3;

const SHADOW_ART_TEXT: &str = "CST-PILOT";
const PILOT_ART_TEXT: &str = "PILOT";

fn glyph_rows(ch: char) -> [&'static str; 6] {
    match ch {
        'C' => [
            " ██████╗",
            "██╔════╝",
            "██║     ",
            "██║     ",
            "╚██████╗",
            " ╚═════╝",
        ],
        'S' => [
            "███████╗",
            "██╔════╝",
            "███████╗",
            "╚════██║",
            "███████║",
            "╚══════╝",
        ],
        'T' => [
            "████████╗",
            "╚══██╔══╝",
            "   ██║   ",
            "   ██║   ",
            "   ██║   ",
            "   ╚═╝   ",
        ],
        '-' => ["      ", "      ", "██████", "      ", "      ", "      "],
        'P' => [
            "██████╗ ",
            "██╔══██╗",
            "██████╔╝",
            "██╔════╝",
            "██║     ",
            "╚═╝     ",
        ],
        'I' => ["██╗", "██║", "██║", "██║", "██║", "╚═╝"],
        'L' => [
            "██╗     ",
            "██║     ",
            "██║     ",
            "██║     ",
            "███████╗",
            "╚══════╝",
        ],
        'O' => [
            " ██████╗ ",
            "██╔═══██╗",
            "██║   ██║",
            "██║   ██║",
            "╚██████╔╝",
            " ╚═════╝ ",
        ],
        _ => [" ", " ", " ", " ", " ", " "],
    }
}

fn build_shadow_art(text: &str) -> Vec<String> {
    let mut rows = vec![String::new(); 6];
    let chars: Vec<char> = text.chars().collect();
    for (idx, ch) in chars.iter().enumerate() {
        let g = glyph_rows(*ch);
        let w = g.iter().map(|r| r.chars().count()).max().unwrap_or(0);
        for (i, row) in rows.iter_mut().enumerate() {
            let line = g[i];
            let pad = w.saturating_sub(line.chars().count());
            row.push_str(line);
            for _ in 0..pad {
                row.push(' ');
            }
            if idx + 1 < chars.len() {
                row.push(' ');
            }
        }
    }
    rows
}

fn is_solid_char(ch: char) -> bool {
    matches!(ch, '█' | '▀' | '▄' | '▌' | '▐')
}

fn is_shadow_char(ch: char) -> bool {
    matches!(
        ch,
        '╗' | '╔' | '╝' | '╚' | '║' | '═' | '╦' | '╩' | '╣' | '╠'
    )
}

fn cell_hash(x: usize, y: usize, salt: u32) -> f32 {
    let mut h = (x as u32).wrapping_add(17).wrapping_mul(374_761_393)
        ^ (y as u32).wrapping_add(129).wrapping_mul(668_265_263)
        ^ salt.wrapping_mul(2_246_822_519);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    let u = h ^ (h >> 16);
    (u as f32) / 4_294_967_296.0
}

fn grad_solid(t: f32, dark: bool) -> Rgb {
    let stops: [(f32, Rgb); 4] = if dark {
        [
            (0.0, Rgb::from_hex(0x0D47A1)),
            (0.2, Rgb::from_hex(0x1976D2)),
            (0.6, Rgb::from_hex(0x38BDF8)),
            (1.0, Rgb::from_hex(0xF8FBFF)),
        ]
    } else {
        [
            (0.0, Rgb::from_hex(0x0C3378)),
            (0.25, Rgb::from_hex(0x1E40AF)),
            (0.65, Rgb::from_hex(0x1E40AF)),
            (1.0, Rgb::from_hex(0x2563EB)),
        ]
    };
    let t = t.clamp(0.0, 1.0);
    for pair in stops.windows(2) {
        let (t0, c0) = pair[0];
        let (t1, c1) = pair[1];
        if t <= t1 {
            let local = if (t1 - t0).abs() < f32::EPSILON {
                0.0
            } else {
                (t - t0) / (t1 - t0)
            };
            return c0.mix(c1, local);
        }
    }
    stops[3].1
}

fn grad_shadow(t: f32, dark: bool) -> Rgb {
    if dark {
        Rgb::from_hex(0x0D47A1).mix(Rgb::from_hex(0xBAE6FD), t)
    } else {
        Rgb::from_hex(0x1E3A8A).mix(Rgb::from_hex(0x2563EB), t)
    }
}

fn wave_val(x: usize, y: usize, phase: f32) -> f32 {
    let xf = x as f32;
    let yf = y as f32;
    let w1 = (xf * 0.3 + yf * 0.8 - phase).sin();
    let w2 = (xf * 0.15 - yf * 0.5 + phase + 2.1).sin();
    let w3 = (xf * 0.07 + yf * 1.1 - phase * 2.0 + 4.7).sin();
    w1 * 0.5 + w2 * 0.3 + w3 * 0.2
}

fn wave_overlay(color: Rgb, x: usize, y: usize, phase: f32, dark: bool) -> Rgb {
    if phase == 0.0 {
        return color;
    }
    let v = wave_val(x, y, phase);
    if v > 0.75 {
        color.mix(Rgb::from_hex(if dark { 0x93C5FA } else { 0x2563EB }), 0.4)
    } else if v > 0.35 {
        color.mix(Rgb::from_hex(if dark { 0x60A5FA } else { 0x1E40AF }), 0.22)
    } else if v > -0.35 {
        color
    } else if v > -0.7 {
        color.mix(Rgb::from_hex(0x1565C0), 0.25)
    } else {
        color.mix(Rgb::from_hex(0x0C2F63), 0.3)
    }
}

fn speckled_solid(base: Rgb, x: usize, y: usize, dark: bool) -> Rgb {
    if cell_hash(x, y, 7777) < 0.06 {
        return if dark {
            Rgb::from_hex(0xBAE6FD)
        } else {
            Rgb::from_hex(0x2563EB)
        };
    }
    let r = cell_hash(x, y, 1337);
    if r < 0.07 {
        base.mix(Rgb::from_hex(0x0C2F63), 0.5)
    } else if r < 0.12 {
        base.mix(Rgb::from_hex(if dark { 0x0D9488 } else { 0x1E40AF }), 0.35)
    } else if r < 0.16 {
        base.mix(Rgb::from_hex(if dark { 0x93C5FA } else { 0x2563EB }), 0.35)
    } else {
        base
    }
}

fn speckled_shadow(base: Rgb, x: usize, y: usize) -> Rgb {
    if cell_hash(x, y, 4242) < 0.06 {
        base.mix(Rgb::from_hex(0x0C4A6E), 0.35)
    } else {
        base
    }
}

#[derive(Debug, Clone)]
struct StyledRun {
    text: String,
    color: Option<Rgb>,
    bold: bool,
}

impl StyledRun {
    fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            color: None,
            bold: false,
        }
    }

    fn colored(text: impl Into<String>, color: Rgb, bold: bool) -> Self {
        Self {
            text: text.into(),
            color: Some(color),
            bold,
        }
    }
}

fn push_run(runs: &mut Vec<StyledRun>, ch: char, color: Option<Rgb>, bold: bool) {
    if let Some(last) = runs.last_mut()
        && last.color == color
        && last.bold == bold
    {
        last.text.push(ch);
        return;
    }
    runs.push(StyledRun {
        text: ch.to_string(),
        color,
        bold,
    });
}

fn art_row_runs(
    row: &str,
    row_index: usize,
    grad_row: i32,
    grad_count: usize,
    phase: f32,
    time_opt: Option<f32>,
    palette: TuiPalette,
) -> Vec<StyledRun> {
    let dark = palette.mode.is_dark();
    let grad_n = grad_count.max(2) as f32;
    let grad_t = (grad_row.clamp(0, (grad_count.saturating_sub(1)) as i32) as f32) / (grad_n - 1.0);
    let solid_base = grad_solid(grad_t, dark);
    let shadow_base = grad_shadow(grad_t, dark);
    let chars: Vec<char> = row.chars().collect();
    let padded_w = chars.len() as f32;
    let y_mid = (grad_count as f32 + 2.0) * 0.5;
    let mut runs = Vec::new();

    for (x, &ch) in chars.iter().enumerate() {
        if let Some(time) = time_opt {
            let tt = (time - SWEEP_DELAY).max(0.0);
            let base = -SWEEP_PATCH + SWEEP_SPEED * tt;
            if base - SWEEP_CUT <= padded_w + 2.0 {
                let ri = row_index as f32;
                let front = base
                    + (ri - y_mid) * SWEEP_SLANT
                    + 2.2 * (ri * 1.7 + tt * 1.1).sin()
                    + 1.0 * (ri * 3.9 + tt * 2.3).sin()
                    + 0.6 * (ri * 0.9 + tt * 0.7 + 1.3).sin();
                let u = front - (x as f32);
                if u > -2.2 && u < 3.5 {
                    let fh = cell_hash(x, row_index, 7101);
                    let closeness = 1.0 - (u.abs() / 3.0).min(1.0);
                    if fh < 0.07 {
                        push_run(
                            &mut runs,
                            '█',
                            Some(palette.over_bg(Rgb::from_hex(0x93C5FA), 0.55 + 0.35 * closeness)),
                            false,
                        );
                        continue;
                    }
                    if fh < 0.2 {
                        push_run(
                            &mut runs,
                            '*',
                            Some(palette.over_bg(Rgb::from_hex(0x93C5FA), 0.5 + 0.4 * closeness)),
                            false,
                        );
                        continue;
                    }
                    if fh < 0.38 {
                        push_run(
                            &mut runs,
                            '·',
                            Some(palette.over_bg(Rgb::from_hex(0x7DD3FC), 0.5 + 0.35 * closeness)),
                            false,
                        );
                        continue;
                    }
                    if fh < 0.55 {
                        push_run(
                            &mut runs,
                            '▒',
                            Some(palette.over_bg(Rgb::from_hex(0x60A5FA), 0.35 + 0.35 * closeness)),
                            false,
                        );
                        continue;
                    }
                }
                if u < 0.0 {
                    push_run(&mut runs, ' ', None, false);
                    continue;
                }
                if u < SWEEP_CUT {
                    let amp = ((-((u / 2.5).powi(2))).exp()
                        + 0.85 * (-(((u - 6.0) / 3.5).powi(2))).exp()
                        + 0.62 * (-(((u - 16.0) / 5.5).powi(2))).exp()
                        + 0.42 * (-(((u - 26.0) / 6.5).powi(2))).exp())
                        * (0.8 + 0.45 * cell_hash(x, row_index, 7303));
                    let c = if amp > 0.9 {
                        Some(if dark {
                            Rgb::from_hex(0xF8FBFF)
                        } else {
                            Rgb::from_hex(0x38BDF8)
                        })
                    } else if amp > 0.68 {
                        Some(Rgb::from_hex(0xBAE6FD))
                    } else if amp > 0.46 {
                        Some(Rgb::from_hex(0x7DD3FC))
                    } else if amp > 0.3 {
                        Some(Rgb::from_hex(0x0EA5E9))
                    } else if amp > 0.15 {
                        Some(Rgb::from_hex(0x1976D2))
                    } else if amp > 0.07 {
                        Some(Rgb::from_hex(0x0D47A1))
                    } else {
                        None
                    };
                    if let Some(col) = c {
                        push_run(&mut runs, '█', Some(col), false);
                    } else {
                        push_run(&mut runs, ' ', None, false);
                    }
                    continue;
                }
            }
        }

        if ch == ' ' {
            if phase != 0.0 {
                let fh = cell_hash(x, row_index, 8801);
                if fh < 0.014 {
                    let fph = cell_hash(x, row_index, 8802) * TAU;
                    let pulse = 0.5 + 0.5 * (phase * 2.0 + fph).sin();
                    let a = 0.4 + 0.4 * pulse.powi(3);
                    let sym = if cell_hash(x, row_index, 8803) < 0.25 {
                        '▓'
                    } else {
                        '▒'
                    };
                    push_run(
                        &mut runs,
                        sym,
                        Some(palette.over_bg(Rgb::from_hex(0x60A5FA), a)),
                        false,
                    );
                    continue;
                }
                if fh < 0.026 {
                    push_run(
                        &mut runs,
                        '·',
                        Some(palette.over_bg(Rgb::from_hex(0x7DD3FC), 0.45)),
                        false,
                    );
                    continue;
                }
            }
            let bg = cell_hash(x, row_index, 9001);
            if bg < 0.008 {
                let star = if dark {
                    Rgb::from_hex(0x22D3EE)
                } else {
                    palette.over_bg(Rgb::from_hex(0x0284C7), 0.45)
                };
                push_run(&mut runs, '*', Some(star), false);
                continue;
            }
            if bg < 0.05 {
                let dot = if dark {
                    Rgb::from_hex(0x0EA5E9).mix(Rgb::from_hex(0x0F172A), 0.75)
                } else {
                    palette.over_bg(Rgb::from_hex(0x0284C7), 0.2)
                };
                push_run(&mut runs, '·', Some(dot), false);
                continue;
            }
            push_run(&mut runs, ' ', None, false);
            continue;
        }

        let mut color = if is_solid_char(ch) {
            speckled_solid(solid_base, x, row_index, dark)
        } else if is_shadow_char(ch) {
            speckled_shadow(shadow_base, x, row_index)
        } else {
            speckled_solid(solid_base, x, row_index, dark)
        };
        if phase != 0.0 {
            color = wave_overlay(color, x, grad_row.max(0) as usize, phase, dark);
        }
        push_run(&mut runs, ch, Some(color), false);
    }
    runs
}

fn pad_art_rows(rows: &[String]) -> Vec<String> {
    let w = rows.first().map(|r| r.chars().count()).unwrap_or(0) + 2 * SWEEP_MARGIN;
    let blank = " ".repeat(w);
    let margin = " ".repeat(SWEEP_MARGIN);
    let mut out = Vec::with_capacity(rows.len() + 2);
    out.push(blank.clone());
    for r in rows {
        out.push(format!("{margin}{r}{margin}"));
    }
    out.push(blank);
    out
}

fn starfield_runs(
    width: usize,
    seed_row: usize,
    alpha: f32,
    palette: TuiPalette,
) -> Vec<StyledRun> {
    if alpha <= 0.0 {
        return vec![StyledRun::plain(" ".repeat(width))];
    }
    let dark = palette.mode.is_dark();
    let star_c = palette.over_bg(
        if dark {
            Rgb::from_hex(0x155E75)
        } else {
            Rgb::from_hex(0x0284C7)
        },
        if dark { alpha } else { alpha * 0.4 },
    );
    let dot_c = palette.over_bg(
        if dark {
            Rgb::from_hex(0x155E75).mix(Rgb::from_hex(0x0F172A), 0.5)
        } else {
            Rgb::from_hex(0x0284C7)
        },
        if dark { alpha } else { alpha * 0.2 },
    );
    let mut runs = Vec::new();
    for x in 0..width {
        let r = cell_hash(x, seed_row, 9001);
        if r < 0.012 {
            push_run(&mut runs, '*', Some(star_c), false);
        } else if r < 0.05 {
            push_run(&mut runs, '·', Some(dot_c), false);
        } else {
            push_run(&mut runs, ' ', None, false);
        }
    }
    runs
}

pub fn header_column_widths(inner_width: usize) -> (usize, usize, bool) {
    if inner_width == 0 {
        return (0, 0, false);
    }
    if inner_width < MIN_LEFT_WIDTH + COLUMN_GAP + MIN_TIPS_WIDTH {
        return (inner_width, 0, false);
    }
    let mut right_width = ((inner_width as f32) * 0.28)
        .round()
        .clamp(MIN_TIPS_WIDTH as f32, MAX_TIPS_WIDTH as f32) as usize;
    let mut left_width = inner_width.saturating_sub(COLUMN_GAP + right_width);
    if left_width < MIN_LEFT_WIDTH {
        left_width = MIN_LEFT_WIDTH;
        right_width = inner_width.saturating_sub(COLUMN_GAP + left_width);
    }
    if left_width <= right_width {
        left_width = (((inner_width - COLUMN_GAP) as f32) * 0.65).ceil() as usize;
        right_width = inner_width.saturating_sub(COLUMN_GAP + left_width);
    }
    if right_width < MIN_TIPS_WIDTH || left_width < MIN_LEFT_WIDTH {
        return (inner_width, 0, false);
    }
    (left_width, right_width, true)
}

pub fn slice_to_width(text: &str, max_width: usize) -> String {
    if text.width() <= max_width {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let cw = ch.width().unwrap_or(0);
        if used + cw > max_width {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out
}

pub fn truncate_to_width_ellipsis(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if text.width() <= max_width {
        return text.to_owned();
    }
    if max_width == 1 {
        return "…".to_owned();
    }
    let mut s = slice_to_width(text, max_width - 1);
    s.push('…');
    s
}

fn pad_runs(runs: &[StyledRun], width: usize) -> Vec<StyledRun> {
    let mut out = Vec::new();
    let mut used = 0usize;
    for r in runs {
        let avail = width.saturating_sub(used);
        if avail == 0 {
            break;
        }
        let w = r.text.width();
        if w <= avail {
            out.push(r.clone());
            used += w;
        } else {
            let cut = slice_to_width(&r.text, avail);
            let cw = cut.width();
            if cw > 0 {
                out.push(StyledRun {
                    text: cut,
                    color: r.color,
                    bold: r.bold,
                });
                used += cw;
            }
            break;
        }
    }
    if used < width {
        out.push(StyledRun::plain(" ".repeat(width - used)));
    }
    out
}

fn center_runs(
    text: &str,
    width: usize,
    color: Rgb,
    bold: bool,
    alpha: f32,
    palette: TuiPalette,
) -> Vec<StyledRun> {
    if width == 0 {
        return Vec::new();
    }
    let w = text.width();
    if alpha <= 0.0 {
        let shown = if w >= width {
            truncate_to_width_ellipsis(text, width)
        } else {
            let pad = (width - w) / 2;
            format!("{}{text}", " ".repeat(pad))
        };
        return vec![StyledRun::plain(" ".repeat(shown.width()))];
    }
    let c = if alpha >= 1.0 {
        color
    } else {
        palette.over_bg(color, alpha)
    };
    if w >= width {
        return vec![StyledRun::colored(
            truncate_to_width_ellipsis(text, width),
            c,
            bold,
        )];
    }
    let pad = (width - w) / 2;
    vec![StyledRun::colored(
        format!("{}{text}", " ".repeat(pad)),
        c,
        bold,
    )]
}

fn border_line(
    left: &str,
    title: &[StyledRun],
    right: &str,
    width: usize,
    border_color: Rgb,
) -> Vec<StyledRun> {
    if width <= 1 {
        return Vec::new();
    }
    if width < 8 || title.is_empty() {
        let inner = "─".repeat(width.saturating_sub(2));
        return vec![StyledRun::colored(
            slice_to_width(&format!("{left}{inner}{right}"), width),
            border_color,
            false,
        )];
    }
    let before = "─── ";
    let after = " ─────";
    let title_w: usize = title.iter().map(|s| s.text.width()).sum();
    let fill = width
        .saturating_sub(2)
        .saturating_sub(before.width() + title_w + after.width());
    let mut out = vec![
        StyledRun::colored(left, border_color, false),
        StyledRun::colored(before, border_color, false),
    ];
    out.extend(title.iter().cloned());
    out.push(StyledRun::colored(after, border_color, false));
    if fill > 0 {
        out.push(StyledRun::colored("─".repeat(fill), border_color, false));
    }
    out.push(StyledRun::colored(right, border_color, false));
    pad_runs(&out, width)
}

fn to_ratatui_line(runs: &[StyledRun], palette: TuiPalette) -> Line<'static> {
    let spans: Vec<Span<'static>> = runs
        .iter()
        .map(|r| {
            let mut style =
                Style::default().fg(r.color.unwrap_or(palette.text_primary).to_ratatui());
            if r.bold {
                style = style.add_modifier(Modifier::BOLD);
            }
            Span::styled(r.text.clone(), style)
        })
        .collect();
    Line::from(spans)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrandingArtRow {
    pub index: u8,
    pub total: u8,
    pub col_start: u16,
    pub col_end: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrandingArtSpan {
    pub first_line_idx: usize,
    pub line_count: usize,
    pub col_start: u16,
    pub col_end: u16,
}

/// Returns the line and column span of the ANSI-Shadow logo art band produced by
/// [`render_branding_header`] at `width`, or `None` when falling back to plain text.
pub fn branding_art_span(width: usize) -> Option<BrandingArtSpan> {
    if width < 24 {
        return None;
    }
    let inner_width = width.saturating_sub(2);
    let (left_width, _, _) = header_column_widths(inner_width);
    let short_w = build_shadow_art(PILOT_ART_TEXT)[0].chars().count();
    if left_width < short_w + 2 * SWEEP_MARGIN {
        return None;
    }
    // `out[0]` = top border, `out[1]` = top starfield, `out[2..10]` = 8 padded art rows (1 + 6 + 1).
    Some(BrandingArtSpan {
        first_line_idx: 2,
        line_count: 8,
        col_start: 1,
        col_end: (1 + left_width).min(width.saturating_sub(1)) as u16,
    })
}

#[derive(Debug, Clone)]
pub struct BrandingHeaderInput<'a> {
    pub version: &'a str,
    pub model_label: &'a str,
    pub thinking_label: &'a str,
    pub cwd: &'a str,
    /// `None` renders frozen final state (history sessions, unfocused, reduce-motion, or `>= 21s`).
    pub elapsed_secs: Option<f32>,
}

/// Renders the ported `CST-PILOT` branding header (`BrandingHeader` from `header.ts`),
/// adapting across three widths (`CST-PILOT` 76×6 -> `PILOT` 41×6 -> plain text) and both themes.
pub fn render_branding_header(
    width: usize,
    input: &BrandingHeaderInput<'_>,
    palette: TuiPalette,
) -> Vec<Line<'static>> {
    let ver_clean = input.version.trim().trim_start_matches(['v', 'V']);
    let ver_tag = if ver_clean.is_empty() {
        "vdev".to_owned()
    } else {
        format!("v{ver_clean}")
    };

    if width < 24 {
        return vec![to_ratatui_line(
            &[StyledRun::colored(
                truncate_to_width_ellipsis(&format!("{BRAND} {ver_tag}"), width),
                palette.accent_ink,
                true,
            )],
            palette,
        )];
    }

    let animated_time = input
        .elapsed_secs
        .filter(|&s| s.is_finite() && (0.0..BRANDING_FREEZE_AT_SECS).contains(&s));
    let phase = match animated_time {
        Some(raw) => (raw % LOOP_SECS) * (TAU / LOOP_SECS),
        None => 0.0,
    };

    let inner_width = width.saturating_sub(2);
    let (left_width, right_width, use_tips) = header_column_widths(inner_width);
    let border_c = palette.border_strong;

    let full_art = build_shadow_art(SHADOW_ART_TEXT);
    let full_w = full_art[0].chars().count();
    let short_art = build_shadow_art(PILOT_ART_TEXT);
    let short_w = short_art[0].chars().count();

    let (art_rows_raw, padded_art_w, is_shadow_mode): (Vec<Vec<StyledRun>>, usize, bool) =
        if left_width >= full_w + 2 * SWEEP_MARGIN {
            let padded = pad_art_rows(&full_art);
            let pw = padded[0].chars().count();
            let rows = padded
                .iter()
                .enumerate()
                .map(|(i, row)| {
                    let pad = left_width.saturating_sub(pw) / 2;
                    let mut runs = Vec::new();
                    if pad > 0 {
                        runs.push(StyledRun::plain(" ".repeat(pad)));
                    }
                    runs.extend(art_row_runs(
                        row,
                        i,
                        (i as i32) - 1,
                        full_art.len(),
                        phase,
                        animated_time,
                        palette,
                    ));
                    runs
                })
                .collect();
            (rows, pw, true)
        } else if left_width >= short_w + 2 * SWEEP_MARGIN {
            let padded = pad_art_rows(&short_art);
            let pw = padded[0].chars().count();
            let rows = padded
                .iter()
                .enumerate()
                .map(|(i, row)| {
                    let pad = left_width.saturating_sub(pw) / 2;
                    let mut runs = Vec::new();
                    if pad > 0 {
                        runs.push(StyledRun::plain(" ".repeat(pad)));
                    }
                    runs.extend(art_row_runs(
                        row,
                        i,
                        (i as i32) - 1,
                        short_art.len(),
                        phase,
                        animated_time,
                        palette,
                    ));
                    runs
                })
                .collect();
            (rows, pw, true)
        } else {
            (Vec::new(), 0, false)
        };

    let fade_dur = 1.8_f32;
    let fade_stagger = 0.1_f32;
    let fade_guard = 6.0_f32;
    let fade_start = if is_shadow_mode {
        SWEEP_DELAY
            + (SWEEP_PATCH + SWEEP_CUT + padded_art_w as f32 + 2.0 + fade_guard) / SWEEP_SPEED
    } else {
        0.6
    };
    let row_alpha = |delay: f32| -> f32 {
        match animated_time {
            None => 1.0,
            Some(now) => {
                let x = ((now - fade_start - delay) / fade_dur).clamp(0.0, 1.0);
                x * x * (3.0 - 2.0 * x)
            }
        }
    };

    let star_a = row_alpha(0.0);
    let tagline_a = row_alpha(0.0);
    let model_a = row_alpha(0.15);
    let cwd_a = row_alpha(0.3);

    let mut left_lines: Vec<Vec<StyledRun>> = Vec::new();
    if is_shadow_mode {
        left_lines.push(starfield_runs(left_width, 101, star_a, palette));
        left_lines.extend(art_rows_raw);
        left_lines.push(starfield_runs(left_width, 202, star_a, palette));
    } else {
        left_lines.push(center_runs(
            "CST-PILOT",
            left_width,
            palette.accent_ink,
            true,
            star_a,
            palette,
        ));
        left_lines.push(starfield_runs(left_width, 303, star_a, palette));
    }
    left_lines.push(center_runs(
        TAGLINE,
        left_width,
        palette.accent_ink,
        true,
        tagline_a,
        palette,
    ));
    let model_prefix = format!("{} · ", input.model_label);
    let full_model_w = model_prefix.width() + input.thinking_label.width();
    let model_runs = if model_a <= 0.0 {
        vec![StyledRun::plain(" ".repeat(full_model_w.min(left_width)))]
    } else if full_model_w >= left_width {
        let trunc = truncate_to_width_ellipsis(
            &format!("{}{}", model_prefix, input.thinking_label),
            left_width,
        );
        let c = if model_a >= 1.0 {
            palette.text_secondary
        } else {
            palette.over_bg(palette.text_secondary, model_a)
        };
        vec![StyledRun::colored(trunc, c, false)]
    } else {
        let pad = (left_width - full_model_w) / 2;
        let base_c = if model_a >= 1.0 {
            palette.text_secondary
        } else {
            palette.over_bg(palette.text_secondary, model_a)
        };
        let think_base = palette.thinking_level_color(input.thinking_label);
        let think_c = if model_a >= 1.0 {
            think_base
        } else {
            palette.over_bg(think_base, model_a)
        };
        vec![
            StyledRun::colored(
                format!("{}{}", " ".repeat(pad), model_prefix),
                base_c,
                false,
            ),
            StyledRun::colored(input.thinking_label, think_c, true),
        ]
    };
    left_lines.push(model_runs);
    left_lines.push(center_runs(
        input.cwd,
        left_width,
        palette.text_muted,
        false,
        cwd_a,
        palette,
    ));

    let tip_div = "─".repeat(right_width.clamp(8, 22));
    let tip_specs: Vec<(&str, Rgb, bool)> = vec![
        ("", palette.text_muted, false),
        ("Welcome", palette.accent_ink, true),
        (ASK_LINE, palette.text_secondary, false),
        (&tip_div, border_c, false),
        ("Commands", palette.accent_ink, true),
        (TIP_COMMANDS[0], palette.text_secondary, false),
        (TIP_COMMANDS[1], palette.text_secondary, false),
        (TIP_COMMANDS[2], palette.text_secondary, false),
        (TIP_COMMANDS[3], palette.text_secondary, false),
        (TIP_COMMANDS[4], palette.text_secondary, false),
        ("", palette.text_muted, false),
    ];
    let tip_lines: Vec<Vec<StyledRun>> = tip_specs
        .iter()
        .enumerate()
        .map(|(i, (text, color, bold))| {
            let a = row_alpha(0.1 + (i as f32) * fade_stagger);
            if a <= 0.0 {
                vec![StyledRun::plain(" ".repeat(text.width()))]
            } else {
                let c = if a >= 1.0 {
                    *color
                } else {
                    palette.over_bg(*color, a)
                };
                vec![StyledRun::colored(*text, c, *bold)]
            }
        })
        .collect();

    let title = vec![
        StyledRun::colored(BRAND, palette.accent_ink, true),
        StyledRun::colored(format!(" {ver_tag}"), palette.text_secondary, false),
    ];

    let mut out = Vec::new();
    out.push(to_ratatui_line(
        &border_line("┌", &title, "┐", width, border_c),
        palette,
    ));

    let row_count = if use_tips {
        left_lines.len().max(tip_lines.len())
    } else {
        left_lines.len()
    };
    let empty_runs: Vec<StyledRun> = Vec::new();
    for i in 0..row_count {
        let l = left_lines.get(i).unwrap_or(&empty_runs);
        let content = if use_tips {
            let r = tip_lines.get(i).unwrap_or(&empty_runs);
            let mut combined = pad_runs(l, left_width);
            combined.push(StyledRun::colored(" │ ", border_c, false));
            combined.extend(r.iter().cloned());
            combined
        } else {
            l.clone()
        };
        let mut framed = vec![StyledRun::colored("│", border_c, false)];
        framed.extend(pad_runs(&content, inner_width));
        framed.push(StyledRun::colored("│", border_c, false));
        out.push(to_ratatui_line(&framed, palette));
    }

    out.push(to_ratatui_line(
        &border_line("└", &[], "┘", width, border_c),
        palette,
    ));
    out
}
