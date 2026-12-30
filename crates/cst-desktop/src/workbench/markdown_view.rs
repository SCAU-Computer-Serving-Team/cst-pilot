use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use gpui::{FontWeight, HighlightStyle, Overflow, StyleRefinement, rems};
use gpui_kit::base::Easing;
use gpui_kit::base::text::{
    CodeBlock, MarkdownExtensions, MarkdownNode, SelectionFormat, TextView, TextViewMotion,
    TextViewState, TextViewStyle, markdown_ast,
};
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, CursorStyle, Entity, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, TestSupportExt,
    Window, div, px,
};

use crate::accessibility::A11yElementExt as _;
use crate::shell::open_url_in_trusted_browser;
use crate::theme::{
    DesktopPalette, ResolvedTheme, apply_scale, height, motion, radius, scale, space, typography,
};

mod cjk_bold;
use cjk_bold::CjkBold;

pub type CodeCopiedCallback = Arc<dyn Fn(&mut App) + Send + Sync>;

#[derive(Clone)]
struct FencedCodeData {
    code: SharedString,
    lang: Option<SharedString>,
    span_start: usize,
}

struct CodeBodyCache {
    fenced_source: String,
    state: Entity<TextViewState>,
    highlighter_lang: Option<SharedString>,
    highlighter_mode: ResolvedTheme,
    highlighter: SharedHighlighter,
}

fn build_lang_highlighter(
    lang: Option<SharedString>,
    palette: DesktopPalette,
) -> SharedHighlighter {
    Arc::new(move |block: &CodeBlock| {
        highlight_code_block(block.code().as_ref(), lang.as_deref(), &palette)
    })
}

/// Wraps raw code in a CommonMark fence strictly longer than any backtick run in `code`.
fn wrap_fenced_code_markdown(code: &str) -> String {
    let mut max_run = 0usize;
    let mut cur_run = 0usize;
    for b in code.bytes() {
        if b == b'`' {
            cur_run += 1;
            max_run = max_run.max(cur_run);
        } else {
            cur_run = 0;
        }
    }
    let fence = "`".repeat(max_run.max(2) + 1);
    if code.is_empty() {
        format!("{fence}\n{fence}")
    } else {
        format!("{fence}\n{code}\n{fence}")
    }
}

fn build_code_body_style(palette: &DesktopPalette, mono_family: &SharedString) -> TextViewStyle {
    let code_block_style = StyleRefinement::default()
        .px(px(14.0))
        .py(px(12.0))
        .rounded(px(0.0))
        .border_0()
        .border_color(gpui::transparent_black())
        .font_family(mono_family.clone())
        .text_size(scale::UI.font_size)
        .line_height(scale::UI.line_height);

    TextViewStyle::default()
        .with_foreground(palette.text_primary)
        .with_muted_foreground(palette.text_secondary)
        .with_code_background(gpui::transparent_black())
        .with_border(gpui::transparent_black())
        .with_paragraph_gap(rems(0.0))
        .with_code_block(code_block_style)
        .with_dark(palette.mode.is_dark())
}

type SharedHighlighter =
    Arc<dyn Fn(&CodeBlock) -> Vec<(Range<usize>, HighlightStyle)> + Send + Sync>;

fn shared_markdown_code_highlighter(mode: ResolvedTheme) -> SharedHighlighter {
    static LIGHT: OnceLock<SharedHighlighter> = OnceLock::new();
    static DARK: OnceLock<SharedHighlighter> = OnceLock::new();
    let slot = match mode {
        ResolvedTheme::Light => &LIGHT,
        ResolvedTheme::Dark => &DARK,
    };
    Arc::clone(slot.get_or_init(|| {
        let palette = DesktopPalette::for_mode(mode);
        Arc::new(move |block: &CodeBlock| {
            highlight_code_block(block.code().as_ref(), block.lang().as_deref(), &palette)
        })
    }))
}

/// Three-tone restrained syntax highlighter matching `00H · Markdown 富文本` (`HmEJM`), backed by
/// the dedicated language-aware tokenizer in `cst_tui::code_syntax`:
/// - Unlabeled / plain / `text` / `tree` / `markdown` blocks: zero highlights (strictly plain text)
/// - Comments: `$text-muted`
/// - Keywords / commands / PowerShell cmdlets: `$accent-ink`
/// - Strings / CLI flags / literals / numbers: `$status-success`
/// - Pipes & logical operators: `$text-secondary`
pub fn highlight_code_block(
    code: &str,
    lang: Option<&str>,
    palette: &DesktopPalette,
) -> Vec<(Range<usize>, HighlightStyle)> {
    use cst_tui::code_syntax::{CodeTokenKind, tokenize_code_block};

    let tokens = tokenize_code_block(code, lang);
    if tokens.is_empty() {
        return Vec::new();
    }

    let comment_style = HighlightStyle {
        color: Some(palette.text_muted),
        ..Default::default()
    };
    let cmd_style = HighlightStyle {
        color: Some(palette.accent_ink),
        ..Default::default()
    };
    let value_style = HighlightStyle {
        color: Some(palette.status_success),
        ..Default::default()
    };
    let op_style = HighlightStyle {
        color: Some(palette.text_secondary),
        ..Default::default()
    };

    tokens
        .into_iter()
        .filter_map(|(range, kind)| {
            let style = match kind {
                CodeTokenKind::Comment => comment_style,
                CodeTokenKind::Keyword => cmd_style,
                CodeTokenKind::StringLiteral
                | CodeTokenKind::NumberLiteral
                | CodeTokenKind::LiteralValue
                | CodeTokenKind::HyphenFlag
                | CodeTokenKind::SlashSwitch => value_style,
                CodeTokenKind::Pipe | CodeTokenKind::Operator => op_style,
                CodeTokenKind::Path => return None,
            };
            Some((range, style))
        })
        .collect()
}

/// Kubai 030 continuous float pace buffer parameters (`110 ch/s`, `0.4s` backlog window, `0.3s` drain).
const STREAM_DEFAULT_CPS: f64 = 110.0;
const STREAM_LAG_SECS: f64 = 0.4;
const STREAM_DRAIN_SECS: f64 = 0.3;
/// Keep `TextViewMotion` active past the final `push_str` so trailing words finish their `500ms`
/// Rise fade naturally instead of snapping to 100% opacity when `is_streaming` flips to `false`.
const STREAM_FADE_TAIL: Duration = Duration::from_millis(700);

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3000..=0x303F | 0x3400..=0x9FFF | 0xFF00..=0xFFEF
    )
}

fn is_cjk_closing_punct(ch: char) -> bool {
    matches!(
        ch,
        '，' | '。' | '、' | '；' | '：' | '！' | '？' | '”' | '’' | '）' | '》'
    )
}

/// Returns the UTF-8 byte boundary of the last complete word token (CJK char + optional closing
/// punctuation, Latin/numeric word, or whitespace run) whose char end is `<= target_chars`.
pub(crate) fn word_boundary_at_or_before(text: &str, target_chars: usize) -> usize {
    if target_chars == 0 || text.is_empty() {
        return 0;
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let total = chars.len();
    if target_chars >= total {
        return text.len();
    }

    let mut i = 0usize;
    let mut best_end_byte = 0usize;
    while i < total {
        let (_, ch) = chars[i];
        let mut next = i + 1;
        if ch.is_whitespace() {
            while next < total
                && ch != '\n'
                && chars[next].1 != '\n'
                && chars[next].1.is_whitespace()
            {
                next += 1;
            }
        } else if is_cjk_char(ch) {
            while next < total && is_cjk_closing_punct(chars[next].1) {
                next += 1;
            }
        } else {
            while next < total
                && next - i < 24
                && !chars[next].1.is_whitespace()
                && !is_cjk_char(chars[next].1)
            {
                next += 1;
            }
            while next < total && is_cjk_closing_punct(chars[next].1) {
                next += 1;
            }
        }
        let end_byte = if next < total {
            chars[next].0
        } else {
            text.len()
        };
        if next <= target_chars {
            best_end_byte = end_byte;
            i = next;
        } else {
            // If the very first token exceeds `target_chars` (e.g. a long URL), reveal once we pass it
            // or fall back smoothly on the next frame without ever splitting mid-codepoint.
            break;
        }
    }
    best_end_byte
}

struct StreamPaceEntry {
    committed_text: String,
    entity: Entity<TextViewState>,
    shown_chars: f64,
    rate_cps: f64,
    last_tick: Instant,
    last_push_at: Option<Instant>,
    pending_drain: bool,
}

/// Result of [`MarkdownStreamStore::sync_entry_paced`].
pub struct PacedMarkdownSync {
    pub entity: Entity<TextViewState>,
    /// True while streaming, draining buffered text, or letting the final `500ms` word fade settle.
    pub keep_stream_motion: bool,
    /// True only on the first render of a freshly started live stream block (`<= 24` chars),
    /// preventing whole-block opacity flashes on handoff, reconnect, or history hydration.
    pub freshly_started: bool,
}

/// Maintains stable `Entity<TextViewState>` instances keyed by message/entry ID so streaming
/// incremental deltas (`push_str`) and snapshot replacements (`set_text`) never recreate the view
/// or drop active user text selections, with Kubai 030 continuous word-granular pace buffering.
#[derive(Default)]
pub struct MarkdownStreamStore {
    states: BTreeMap<String, StreamPaceEntry>,
}

impl MarkdownStreamStore {
    /// Synchronizes `key` immediately with `markdown_source` (non-streaming / settled / test path).
    pub fn sync_entry(
        &mut self,
        key: &str,
        markdown_source: &str,
        cx: &mut App,
    ) -> Entity<TextViewState> {
        let now = cx.background_executor().now();
        let total_chars = markdown_source.chars().count() as f64;
        if let Some(entry) = self.states.get_mut(key) {
            Self::commit_source(entry, markdown_source, cx);
            entry.shown_chars = total_chars;
            entry.last_tick = now;
            entry.pending_drain = false;
            return entry.entity.clone();
        }
        let initial = markdown_source.to_owned();
        let entity = cx.new(|cx| {
            TextViewState::markdown(&initial, cx)
                .selectable(true)
                .selection_format(SelectionFormat::SourceAcrossStyles)
        });
        self.states.insert(
            key.to_owned(),
            StreamPaceEntry {
                committed_text: initial,
                entity: entity.clone(),
                shown_chars: total_chars,
                rate_cps: STREAM_DEFAULT_CPS * 0.4,
                last_tick: now,
                last_push_at: None,
                pending_drain: false,
            },
        );
        entity
    }

    /// Synchronizes `key` with Kubai 030 continuous float pace buffering (`110 ch/s`, `0.4s` catch-up
    /// window, `0.3s` end drain) snapped to word boundaries.
    pub fn sync_entry_paced(
        &mut self,
        key: &str,
        full_source: &str,
        is_streaming: bool,
        reduce_motion: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> PacedMarkdownSync {
        if reduce_motion {
            return PacedMarkdownSync {
                entity: self.sync_entry(key, full_source, cx),
                keep_stream_motion: false,
                freshly_started: false,
            };
        }
        let now = cx.background_executor().now();
        let total_chars = full_source.chars().count();

        if !self.states.contains_key(key) {
            // Reconnect / switching into an already-populated entry: never replay existing history.
            let should_pace_initial = is_streaming && total_chars <= 24;
            let initial_slice = if should_pace_initial {
                let first_end = word_boundary_at_or_before(full_source, 1.max(total_chars.min(2)));
                &full_source[..first_end]
            } else {
                full_source
            };
            let initial_chars = initial_slice.chars().count() as f64;
            let entity = cx.new(|cx| {
                TextViewState::markdown(initial_slice, cx)
                    .selectable(true)
                    .selection_format(SelectionFormat::SourceAcrossStyles)
            });
            let still_behind = initial_slice.len() < full_source.len();
            if still_behind {
                window.request_animation_frame();
            }
            self.states.insert(
                key.to_owned(),
                StreamPaceEntry {
                    committed_text: initial_slice.to_owned(),
                    entity: entity.clone(),
                    shown_chars: initial_chars,
                    rate_cps: STREAM_DEFAULT_CPS * 0.4,
                    last_tick: now,
                    last_push_at: should_pace_initial.then_some(now),
                    pending_drain: still_behind,
                },
            );
            return PacedMarkdownSync {
                entity,
                keep_stream_motion: is_streaming || still_behind,
                freshly_started: should_pace_initial,
            };
        }

        let entry = self.states.get_mut(key).expect("entry exists");
        if !full_source.starts_with(entry.committed_text.as_str()) {
            Self::commit_source(entry, full_source, cx);
            entry.shown_chars = total_chars as f64;
            entry.last_tick = now;
            entry.pending_drain = false;
            let fade_tail = entry
                .last_push_at
                .is_some_and(|t| now.saturating_duration_since(t) < STREAM_FADE_TAIL);
            return PacedMarkdownSync {
                entity: entry.entity.clone(),
                keep_stream_motion: is_streaming || fade_tail,
                freshly_started: false,
            };
        }

        if entry.committed_text.len() >= full_source.len() {
            entry.shown_chars = total_chars as f64;
            entry.last_tick = now;
            entry.pending_drain = false;
            let fade_tail = entry
                .last_push_at
                .is_some_and(|t| now.saturating_duration_since(t) < STREAM_FADE_TAIL);
            return PacedMarkdownSync {
                entity: entry.entity.clone(),
                keep_stream_motion: is_streaming || fade_tail,
                freshly_started: false,
            };
        }

        let dt = now
            .saturating_duration_since(entry.last_tick)
            .as_secs_f64()
            .clamp(0.001, 0.05);
        entry.last_tick = now;
        let window_secs = if is_streaming {
            STREAM_LAG_SECS
        } else {
            STREAM_DRAIN_SECS
        };
        let remaining = (total_chars as f64 - entry.shown_chars).max(0.0);
        let target_rate = (STREAM_DEFAULT_CPS * 0.4).max(remaining / window_secs);
        entry.rate_cps += (target_rate - entry.rate_cps) * (dt * 5.0).min(1.0);
        entry.shown_chars = (entry.shown_chars + entry.rate_cps * dt).min(total_chars as f64);
        if (total_chars as f64) - entry.shown_chars < 0.5 {
            entry.shown_chars = total_chars as f64;
        }

        let target_char_count = entry.shown_chars.floor() as usize;
        let mut target_byte = word_boundary_at_or_before(full_source, target_char_count);
        if target_byte < entry.committed_text.len() {
            target_byte = entry.committed_text.len();
        }
        if target_char_count >= total_chars {
            target_byte = full_source.len();
        }
        if target_byte > entry.committed_text.len() {
            Self::commit_source(entry, &full_source[..target_byte], cx);
            entry.last_push_at = Some(now);
        }

        let still_behind = entry.committed_text.len() < full_source.len();
        entry.pending_drain = still_behind;
        if still_behind {
            window.request_animation_frame();
        }
        let fade_tail = entry
            .last_push_at
            .is_some_and(|t| now.saturating_duration_since(t) < STREAM_FADE_TAIL);
        PacedMarkdownSync {
            entity: entry.entity.clone(),
            keep_stream_motion: is_streaming || still_behind || fade_tail,
            freshly_started: false,
        }
    }

    pub fn committed_len(&self, key: &str) -> usize {
        self.states
            .get(key)
            .map_or(0, |entry| entry.committed_text.len())
    }

    pub fn has_pending_drain(&self) -> bool {
        self.states.values().any(|entry| entry.pending_drain)
    }

    fn commit_source(entry: &mut StreamPaceEntry, next_source: &str, cx: &mut App) {
        if entry.committed_text == next_source {
            return;
        }
        if !entry.committed_text.is_empty()
            && let Some(delta) = next_source.strip_prefix(entry.committed_text.as_str())
        {
            let delta_owned = delta.to_owned();
            entry.entity.update(cx, |st, cx| {
                st.push_str(&delta_owned, cx);
            });
        } else {
            let full = next_source.to_owned();
            entry.entity.update(cx, |st, cx| {
                st.set_text(&full, cx);
            });
        }
        entry.committed_text.clear();
        entry.committed_text.push_str(next_source);
    }

    pub fn retain_keys(&mut self, live_keys: &BTreeSet<String>) {
        self.states.retain(|k, _| live_keys.contains(k));
    }

    pub fn clear(&mut self) {
        self.states.clear();
    }

    pub fn len(&self) -> usize {
        self.states.len()
    }

    pub fn is_empty(&self) -> bool {
        self.states.is_empty()
    }
}

pub fn build_markdown_style(palette: &DesktopPalette) -> TextViewStyle {
    build_markdown_style_with_scroll(palette, true)
}

/// Visual-only Markdown style for `150ms` inert collapse snapshots: disables horizontal table
/// scrolling and hover highlights while keeping identical typography, borders, and spacing.
pub fn build_markdown_style_inert(palette: &DesktopPalette) -> TextViewStyle {
    build_markdown_style_with_scroll(palette, false)
}

fn build_markdown_style_with_scroll(palette: &DesktopPalette, interactive: bool) -> TextViewStyle {
    let mut table_style = StyleRefinement::default().rounded(radius::ROW);
    table_style.overflow.x = Some(if interactive {
        Overflow::Scroll
    } else {
        Overflow::Hidden
    });

    let table_head_style = StyleRefinement::default()
        .font_weight(FontWeight::MEDIUM)
        .text_size(scale::UI.font_size)
        .line_height(scale::UI.line_height)
        .text_color(palette.text_secondary);
    let table_cell_style = StyleRefinement::default()
        .text_size(scale::UI.font_size)
        .line_height(scale::UI.line_height)
        .px(px(14.0))
        .py(px(12.0))
        // Hide inner vertical column dividers while keeping the outer frame and horizontal row rules.
        .border_color(gpui::transparent_black());

    let code_block_style = StyleRefinement::default()
        .px(px(14.0))
        .py(px(12.0))
        .rounded(radius::ROW)
        .border_1()
        .border_color(palette.border_subtle)
        .text_size(scale::UI.font_size)
        .line_height(px(22.0));

    let blockquote_style = StyleRefinement::default()
        .border_l(px(3.0))
        .border_color(palette.border_strong)
        .bg(palette.bg_surface)
        .rounded_tr(radius::CONTROL)
        .rounded_br(radius::CONTROL)
        .px(px(14.0))
        .py(px(10.0))
        .text_size(scale::BODY.font_size)
        .line_height(scale::BODY.line_height)
        .text_color(palette.text_secondary);

    let list_style = StyleRefinement::default().text_color(palette.text_muted);

    let border_subtle = palette.border_subtle;
    let text_secondary = palette.text_secondary;

    TextViewStyle::default()
        .with_foreground(palette.text_primary)
        .with_muted_foreground(palette.text_secondary)
        .with_link(palette.accent_ink)
        .with_code_background(palette.bg_surface)
        .with_inline_code(HighlightStyle {
            background_color: Some(palette.bg_surface),
            color: Some(palette.text_primary),
            ..Default::default()
        })
        .with_inline_code_style(
            StyleRefinement::default()
                .text_size(scale::UI.font_size)
                .px(px(5.0))
                .py(px(1.0))
                .rounded(radius::CONTROL)
                .bg(palette.bg_surface)
                .border_1()
                .border_color(palette.border_subtle),
        )
        .with_list_style(list_style)
        .with_blockquote_style(blockquote_style)
        .with_border(palette.border_subtle)
        .with_paragraph_gap(rems(1.0))
        .with_heading(move |level| match level {
            1 => StyleRefinement::default()
                .text_size(scale::DISPLAY.font_size)
                .line_height(scale::DISPLAY.line_height)
                .font_weight(FontWeight::SEMIBOLD)
                .pb(px(10.0))
                .border_b_1()
                .border_color(border_subtle),
            2 => StyleRefinement::default()
                .text_size(scale::TITLE.font_size)
                .line_height(scale::TITLE.line_height)
                .font_weight(FontWeight::SEMIBOLD)
                .pt(px(6.0)),
            3 => StyleRefinement::default()
                .text_size(scale::HEADING.font_size)
                .line_height(scale::HEADING.line_height)
                .font_weight(FontWeight::SEMIBOLD)
                .pt(px(2.0)),
            4 | 5 => StyleRefinement::default()
                .text_size(scale::UI.font_size)
                .line_height(scale::UI.line_height)
                .font_weight(FontWeight::SEMIBOLD),
            _ => StyleRefinement::default()
                .text_size(scale::UI.font_size)
                .line_height(scale::UI.line_height)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(text_secondary),
        })
        .with_table(table_style)
        .with_table_head(table_head_style)
        .with_table_cell(table_cell_style)
        .with_table_row_hover(if interactive {
            palette.bg_item_hover
        } else {
            gpui::transparent_black()
        })
        .with_code_block(code_block_style)
        .with_dark(palette.mode.is_dark())
}

/// Compact desktop Markdown style for modal/card surfaces (e.g. Software Update release notes):
/// reuses the same semantic `DesktopPalette` tokens as [`build_markdown_style`] while scaling
/// typography to `$font-ui` (`14/22`) so headings remain subordinate to a `16px` modal title.
pub fn build_compact_markdown_style(palette: &DesktopPalette) -> TextViewStyle {
    build_compact_markdown_style_with_scroll(palette, true)
}

/// Visual-only compact Markdown style for `150ms` inert modal fade-out snapshots.
pub fn build_compact_markdown_style_inert(palette: &DesktopPalette) -> TextViewStyle {
    build_compact_markdown_style_with_scroll(palette, false)
}

fn build_compact_markdown_style_with_scroll(
    palette: &DesktopPalette,
    interactive: bool,
) -> TextViewStyle {
    let mut table_style = StyleRefinement::default().rounded(radius::ROW);
    table_style.overflow.x = Some(if interactive {
        Overflow::Scroll
    } else {
        Overflow::Hidden
    });

    let table_head_style = StyleRefinement::default()
        .font_weight(FontWeight::MEDIUM)
        .text_size(scale::CAPTION.font_size)
        .line_height(px(18.0))
        .text_color(palette.text_secondary);
    let table_cell_style = StyleRefinement::default()
        .text_size(scale::CAPTION.font_size)
        .line_height(px(18.0))
        .px(px(8.0))
        .py(px(6.0))
        .border_color(gpui::transparent_black());

    let code_block_style = StyleRefinement::default()
        .px(px(10.0))
        .py(px(8.0))
        .rounded(radius::ROW)
        .border_1()
        .border_color(palette.border_subtle)
        .text_size(scale::CAPTION.font_size)
        .line_height(px(18.0));

    let blockquote_style = StyleRefinement::default()
        .border_l(px(3.0))
        .border_color(palette.border_strong)
        .bg(palette.bg_surface)
        .rounded_tr(radius::CONTROL)
        .rounded_br(radius::CONTROL)
        .px(px(10.0))
        .py(px(6.0))
        .text_size(scale::UI.font_size)
        .line_height(scale::UI.line_height)
        .text_color(palette.text_secondary);

    let list_style = StyleRefinement::default().text_color(palette.text_muted);

    let border_subtle = palette.border_subtle;
    let text_secondary = palette.text_secondary;

    TextViewStyle::default()
        .with_foreground(palette.text_primary)
        .with_muted_foreground(palette.text_secondary)
        .with_link(palette.accent_ink)
        .with_code_background(palette.bg_surface)
        .with_inline_code(HighlightStyle {
            background_color: Some(palette.bg_surface),
            color: Some(palette.text_primary),
            ..Default::default()
        })
        .with_inline_code_style(
            StyleRefinement::default()
                .text_size(scale::CAPTION.font_size)
                .px(px(4.0))
                .py(px(0.5))
                .rounded(radius::CONTROL)
                .bg(palette.bg_surface)
                .border_1()
                .border_color(palette.border_subtle),
        )
        .with_list_style(list_style)
        .with_blockquote_style(blockquote_style)
        .with_border(palette.border_subtle)
        .with_paragraph_gap(rems(0.55))
        .with_heading(move |level| match level {
            1 => StyleRefinement::default()
                .text_size(scale::BODY.font_size)
                .line_height(scale::BODY.line_height)
                .font_weight(FontWeight::SEMIBOLD)
                .pb(px(6.0))
                .border_b_1()
                .border_color(border_subtle),
            2 => StyleRefinement::default()
                .text_size(scale::UI.font_size)
                .line_height(scale::UI.line_height)
                .font_weight(FontWeight::SEMIBOLD)
                .pt(px(4.0)),
            3..=5 => StyleRefinement::default()
                .text_size(scale::UI.font_size)
                .line_height(scale::UI.line_height)
                .font_weight(FontWeight::SEMIBOLD),
            _ => StyleRefinement::default()
                .text_size(scale::CAPTION.font_size)
                .line_height(scale::CAPTION.line_height)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(text_secondary),
        })
        .with_table(table_style)
        .with_table_head(table_head_style)
        .with_table_cell(table_cell_style)
        .with_table_row_hover(if interactive {
            palette.bg_item_hover
        } else {
            gpui::transparent_black()
        })
        .with_code_block(code_block_style)
        .with_dark(palette.mode.is_dark())
}

/// Renders a streaming or finalized assistant Markdown block backed by a stable `Entity<TextViewState>`.
pub fn render_assistant_markdown(
    state: &Entity<TextViewState>,
    is_streaming: bool,
    reduce_motion: bool,
    palette: &DesktopPalette,
) -> impl IntoElement {
    let style = build_markdown_style(palette);
    render_assistant_markdown_with_style(state, is_streaming, reduce_motion, palette, style)
}

/// Renders an assistant Markdown block reusing a pre-built `TextViewStyle` so multi-turn frames
/// avoid rebuilding identical `StyleRefinement` allocations on every block.
pub fn render_assistant_markdown_with_style(
    state: &Entity<TextViewState>,
    is_streaming: bool,
    reduce_motion: bool,
    palette: &DesktopPalette,
    style: TextViewStyle,
) -> impl IntoElement {
    render_assistant_markdown_with_copy_notice(
        state,
        is_streaming,
        reduce_motion,
        palette,
        style,
        None,
    )
}

/// Renders an assistant Markdown block with a standard header-bar fenced code block layout
/// (`language` on left, `28×28` copy button on right, `1px` bottom border, symmetric body padding)
/// and persistent `1.6s` icon-swap + optional toast callback on copy.
pub fn render_assistant_markdown_with_copy_notice(
    state: &Entity<TextViewState>,
    is_streaming: bool,
    reduce_motion: bool,
    palette: &DesktopPalette,
    style: TextViewStyle,
    on_code_copied: Option<CodeCopiedCallback>,
) -> impl IntoElement {
    render_markdown_surface(
        state,
        is_streaming,
        reduce_motion,
        palette,
        style,
        scale::BODY.font_size,
        px(26.0),
        scale::BODY.weight,
        on_code_copied,
    )
}

/// Renders a compact desktop Markdown block (e.g. Software Update release notes) reusing the full
/// desktop Markdown pipeline (`CjkBold`, syntax-highlighted fenced code blocks, copy buttons,
/// inline code pills, links via trusted browser) at `$font-ui` (`14/22`) scale.
pub fn render_compact_markdown(
    state: &Entity<TextViewState>,
    palette: &DesktopPalette,
    style: TextViewStyle,
) -> impl IntoElement {
    render_markdown_surface(
        state,
        false,
        true,
        palette,
        style,
        scale::UI.font_size,
        px(22.0),
        scale::UI.weight,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_markdown_surface(
    state: &Entity<TextViewState>,
    is_streaming: bool,
    reduce_motion: bool,
    palette: &DesktopPalette,
    style: TextViewStyle,
    font_size: gpui::Pixels,
    line_height: gpui::Pixels,
    font_weight: FontWeight,
    on_code_copied: Option<CodeCopiedCallback>,
) -> impl IntoElement {
    let palette_copy = *palette;
    let state_entity_id = state.entity_id();
    let state_weak = state.downgrade();
    let text_motion = if is_streaming && !reduce_motion {
        let rise_easing = Easing::cubic_bezier(0.0, 0.0, 0.2, 1.0).unwrap_or(Easing::EaseOut);
        TextViewMotion::default()
            .with_stream_fade(motion::STREAM_RISE)
            .with_stream_fade_stagger(Duration::from_millis(12))
            .with_stream_fade_easing(rise_easing)
    } else {
        TextViewMotion::default()
    };

    let extensions = MarkdownExtensions::default()
        .parser_revision(1)
        .plugin(CjkBold)
        .block_parser(|node, parse_cx| {
            let markdown_ast::Node::Code(code) = node else {
                return None;
            };
            let span_start = node
                .position()
                .map(|p| parse_cx.offset() + p.start.offset)
                .unwrap_or(0);
            let lang = code
                .lang
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| SharedString::from(s.to_owned()));
            let code_text = SharedString::from(code.value.clone());
            let raw_md = parse_cx
                .node_source(node)
                .map(str::to_owned)
                .unwrap_or_else(|| wrap_fenced_code_markdown(&code.value));
            Some(
                MarkdownNode::new(
                    "cst-code-block",
                    FencedCodeData {
                        code: code_text.clone(),
                        lang,
                        span_start,
                    },
                )
                .text(code_text)
                .markdown(raw_md),
            )
        })
        .block_renderer("cst-code-block", move |node, window, cx| {
            let Some(data) = node.data::<FencedCodeData>() else {
                return div().into_any_element();
            };
            let span_start = node
                .source_range()
                .map(|r| r.start)
                .unwrap_or(data.span_start);
            let code_str = data.code.clone();
            let lang_label = data.lang.clone();
            let mono_family = cx
                .try_global::<crate::theme::DesktopThemeGlobal>()
                .map(|g| g.mono_font_family.clone())
                .unwrap_or_else(|| SharedString::from(typography::MONO_FONT_FAMILY));
            let fenced_source = wrap_fenced_code_markdown(code_str.as_ref());

            let body_cache = window.use_keyed_state(
                SharedString::from(format!("md-code-body-{state_entity_id:?}-{span_start}")),
                cx,
                |_, cx| {
                    let initial = fenced_source.clone();
                    let body_state = cx.new(|cx| {
                        TextViewState::markdown(&initial, cx)
                            .selectable(true)
                            .selection_format(SelectionFormat::Plain)
                    });
                    CodeBodyCache {
                        fenced_source: initial,
                        state: body_state,
                        highlighter_lang: lang_label.clone(),
                        highlighter_mode: palette_copy.mode,
                        highlighter: build_lang_highlighter(lang_label.clone(), palette_copy),
                    }
                },
            );
            let (body_state, body_highlighter) = {
                let (needs_text, needs_hl) = {
                    let c = body_cache.read(cx);
                    (
                        c.fenced_source != fenced_source,
                        c.highlighter_lang != lang_label || c.highlighter_mode != palette_copy.mode,
                    )
                };
                if needs_text || needs_hl {
                    let next_src = fenced_source.clone();
                    let next_lang = lang_label.clone();
                    body_cache.update(cx, |cache, cx| {
                        if needs_text {
                            cache.fenced_source = next_src.clone();
                            cache.state.update(cx, |st, cx| {
                                st.set_text(&next_src, cx);
                            });
                        }
                        if needs_hl {
                            cache.highlighter_lang = next_lang.clone();
                            cache.highlighter_mode = palette_copy.mode;
                            cache.highlighter = build_lang_highlighter(next_lang, palette_copy);
                        }
                    });
                }
                let c = body_cache.read(cx);
                (c.state.clone(), Arc::clone(&c.highlighter))
            };

            let copied_state = window.use_keyed_state(
                SharedString::from(format!("md-code-copied-{state_entity_id:?}-{span_start}")),
                cx,
                |_, _| Option::<gpui::Task<()>>::None,
            );
            let copied_recently = copied_state.read(cx).is_some();
            let copied_state_click = copied_state.clone();
            let weak_notify = state_weak.clone();
            let on_copied_cb = on_code_copied.clone();

            let code_copy_id = SharedString::from(format!("md-code-copy-{span_start}"));
            let motion_copy_id =
                SharedString::from(format!("md-code-copy-{state_entity_id:?}-{span_start}"));
            let copy_btn = div()
                .id(code_copy_id.clone())
                .test_support()
                .a11y_button(code_copy_id, "复制代码块")
                .w(height::COMPACT)
                .h(height::COMPACT)
                .rounded(radius::CONTROL)
                .flex()
                .items_center()
                .justify_center()
                .hover(move |s| s.bg(palette_copy.bg_item_hover))
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(code_str.to_string()));
                    let weak_exp = weak_notify.clone();
                    copied_state_click.update(cx, |slot, cx| {
                        let timer = cx.background_executor().timer(motion::ICON_SWAP_RESTORE);
                        // Replacing the task cancels the previous click's restore.
                        *slot = Some(cx.spawn(async move |weak, cx| {
                            timer.await;
                            if weak
                                .update(cx, |slot, cx| {
                                    *slot = None;
                                    cx.notify();
                                })
                                .is_ok()
                                && let Some(ent) = weak_exp.upgrade()
                            {
                                ent.update(cx, |_, cx| cx.notify());
                            }
                        }));
                        cx.notify();
                    });
                    if let Some(ent) = weak_notify.upgrade() {
                        ent.update(cx, |_, cx| cx.notify());
                    }
                    if let Some(ref cb) = on_copied_cb {
                        cb(cx);
                    }
                })
                .child(motion::animated_copy_icon(
                    motion_copy_id,
                    copied_recently,
                    px(14.0),
                    if copied_recently {
                        palette_copy.status_success
                    } else {
                        palette_copy.text_secondary
                    },
                    window,
                    cx,
                ));

            let header = div()
                .id(SharedString::from(format!("md-code-header-{span_start}")))
                .test_support()
                .w_full()
                .h(px(36.0))
                .pl(px(14.0))
                .pr(space::INLINE)
                .border_b_1()
                .border_color(palette_copy.border_subtle)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::INLINE)
                .child(
                    div()
                        .font_family(mono_family.clone())
                        .text_size(scale::CAPTION.font_size)
                        .line_height(scale::CAPTION.line_height)
                        .text_color(palette_copy.text_muted)
                        .child(lang_label.unwrap_or_default()),
                )
                .child(copy_btn);

            div()
                .id(SharedString::from(format!("md-code-block-{span_start}")))
                .test_support()
                .w_full()
                .min_w_0()
                .rounded(radius::ROW)
                .border_1()
                .border_color(palette_copy.border_subtle)
                .bg(palette_copy.bg_surface)
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(header)
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .font_family(mono_family.clone())
                        .child(
                            TextView::new(&body_state)
                                .style(build_code_body_style(&palette_copy, &mono_family))
                                .selectable(true)
                                .scrollable(false)
                                .shared_code_block_highlighter(body_highlighter),
                        ),
                )
                .into_any_element()
        });

    div()
        .text_size(font_size)
        .line_height(line_height)
        .font_weight(font_weight)
        .w_full()
        .min_w_0()
        .text_color(palette.text_primary)
        .child(
            TextView::new(state)
                .style(style)
                .selectable(true)
                .selection_format(SelectionFormat::SourceAcrossStyles)
                .scrollable(false)
                .motion(text_motion)
                .markdown_extensions(extensions)
                .shared_code_block_highlighter(shared_markdown_code_highlighter(palette.mode))
                .on_link_click(|url, _event, _window, _cx| {
                    open_url_in_trusted_browser(url.as_ref());
                }),
        )
}

/// Visual-only inert Markdown snapshot used during `150ms` process-drawer collapse exit:
/// non-selectable, no-op link click handler (suppressing gpui-base's default `cx.open_url`),
/// non-scrolling tables, syntax-highlighted code bodies without copy buttons, and no a11y/test hooks.
pub fn render_assistant_markdown_inert(
    state: &Entity<TextViewState>,
    palette: &DesktopPalette,
    style: TextViewStyle,
) -> impl IntoElement {
    render_markdown_surface_inert(
        state,
        palette,
        style,
        scale::BODY.font_size,
        px(26.0),
        scale::BODY.weight,
    )
}

/// Visual-only inert compact Markdown snapshot for `150ms` modal close fade-out.
pub fn render_compact_markdown_inert(
    state: &Entity<TextViewState>,
    palette: &DesktopPalette,
    style: TextViewStyle,
) -> impl IntoElement {
    render_markdown_surface_inert(
        state,
        palette,
        style,
        scale::UI.font_size,
        px(22.0),
        scale::UI.weight,
    )
}

fn render_markdown_surface_inert(
    state: &Entity<TextViewState>,
    palette: &DesktopPalette,
    style: TextViewStyle,
    font_size: gpui::Pixels,
    line_height: gpui::Pixels,
    font_weight: FontWeight,
) -> impl IntoElement {
    let palette_copy = *palette;
    let state_entity_id = state.entity_id();
    let extensions = MarkdownExtensions::default()
        .parser_revision(1)
        .plugin(CjkBold)
        .block_parser(|node, parse_cx| {
            let markdown_ast::Node::Code(code) = node else {
                return None;
            };
            let span_start = node
                .position()
                .map(|p| parse_cx.offset() + p.start.offset)
                .unwrap_or(0);
            let lang = code
                .lang
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| SharedString::from(s.to_owned()));
            let code_text = SharedString::from(code.value.clone());
            let raw_md = parse_cx
                .node_source(node)
                .map(str::to_owned)
                .unwrap_or_else(|| wrap_fenced_code_markdown(&code.value));
            Some(
                MarkdownNode::new(
                    "cst-code-block",
                    FencedCodeData {
                        code: code_text.clone(),
                        lang,
                        span_start,
                    },
                )
                .text(code_text)
                .markdown(raw_md),
            )
        })
        .block_renderer("cst-code-block", move |node, window, cx| {
            let Some(data) = node.data::<FencedCodeData>() else {
                return div().into_any_element();
            };
            let span_start = node
                .source_range()
                .map(|r| r.start)
                .unwrap_or(data.span_start);
            let code_str = data.code.clone();
            let lang_label = data.lang.clone();
            let mono_family = cx
                .try_global::<crate::theme::DesktopThemeGlobal>()
                .map(|g| g.mono_font_family.clone())
                .unwrap_or_else(|| SharedString::from(typography::MONO_FONT_FAMILY));
            let fenced_source = wrap_fenced_code_markdown(code_str.as_ref());

            let body_cache = window.use_keyed_state(
                SharedString::from(format!("md-code-body-{state_entity_id:?}-{span_start}")),
                cx,
                |_, cx| {
                    let initial = fenced_source.clone();
                    let body_state = cx.new(|cx| {
                        TextViewState::markdown(&initial, cx)
                            .selectable(false)
                            .selection_format(SelectionFormat::Plain)
                    });
                    CodeBodyCache {
                        fenced_source: initial,
                        state: body_state,
                        highlighter_lang: lang_label.clone(),
                        highlighter_mode: palette_copy.mode,
                        highlighter: build_lang_highlighter(lang_label.clone(), palette_copy),
                    }
                },
            );
            let (body_state, body_highlighter) = {
                let needs_hl = {
                    let c = body_cache.read(cx);
                    c.highlighter_lang != lang_label || c.highlighter_mode != palette_copy.mode
                };
                if needs_hl {
                    let next_lang = lang_label.clone();
                    body_cache.update(cx, |cache, _| {
                        cache.highlighter_lang = next_lang.clone();
                        cache.highlighter_mode = palette_copy.mode;
                        cache.highlighter = build_lang_highlighter(next_lang, palette_copy);
                    });
                }
                let c = body_cache.read(cx);
                (c.state.clone(), Arc::clone(&c.highlighter))
            };

            let header = div()
                .w_full()
                .h(px(36.0))
                .pl(px(14.0))
                .pr(space::INLINE)
                .border_b_1()
                .border_color(palette_copy.border_subtle)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::INLINE)
                .child(
                    div()
                        .font_family(mono_family.clone())
                        .text_size(scale::CAPTION.font_size)
                        .line_height(scale::CAPTION.line_height)
                        .text_color(palette_copy.text_muted)
                        .child(lang_label.unwrap_or_default()),
                );
            div()
                .w_full()
                .min_w_0()
                .rounded(radius::ROW)
                .border_1()
                .border_color(palette_copy.border_subtle)
                .bg(palette_copy.bg_surface)
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(header)
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .font_family(mono_family.clone())
                        .child(
                            TextView::new(&body_state)
                                .style(build_code_body_style(&palette_copy, &mono_family))
                                .selectable(false)
                                .scrollable(false)
                                .shared_code_block_highlighter(body_highlighter)
                                .on_link_click(|_, _, _, _| {}),
                        ),
                )
                .into_any_element()
        });

    div()
        .text_size(font_size)
        .line_height(line_height)
        .font_weight(font_weight)
        .w_full()
        .min_w_0()
        .text_color(palette.text_primary)
        .child(
            TextView::new(state)
                .style(style)
                .selectable(false)
                .scrollable(false)
                .motion(TextViewMotion::default())
                .markdown_extensions(extensions)
                .shared_code_block_highlighter(shared_markdown_code_highlighter(palette.mode))
                .on_link_click(|_, _, _, _| {}),
        )
}

/// Renders a `12px/16px` (`$font-caption`) monospace or plain block (`$bg-surface`) with a
/// persistent top-right `32×32px` copy button (`copy` -> 1.6s `check` swap) and right padding
/// so text is never occluded.
#[allow(clippy::too_many_arguments)]
pub fn render_copyable_text_block<V: 'static>(
    block_id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    monospace: bool,
    mono_family: SharedString,
    copied_recently: bool,
    palette: &DesktopPalette,
    on_copied: impl Fn(&mut V, SharedString, &mut Window, &mut Context<V>) + 'static,
    window: &mut Window,
    cx: &mut Context<V>,
) -> impl IntoElement {
    let block_id = block_id.into();
    let text_shared = text.into();
    let copy_btn_id = SharedString::from(format!("{block_id}-copy-btn"));
    let text_sel_id = SharedString::from(format!("{block_id}-selectable-text"));
    let text_for_copy = text_shared.clone();
    let id_for_cb = block_id.clone();
    let motion_id = copy_btn_id.clone();

    let mut content_div = apply_scale(div(), scale::CAPTION)
        .w_full()
        .min_w_0()
        .cursor_text()
        .text_color(palette.text_secondary);
    if monospace {
        content_div = content_div.font_family(mono_family);
    }

    div()
        .id(block_id)
        .relative()
        .w_full()
        .min_w_0()
        .min_h(px(36.0))
        .pl(space::COMPONENT)
        .pr(px(40.0))
        .py(px(10.0))
        .rounded(radius::CONTROL)
        .bg(palette.bg_surface)
        .child(
            content_div.child(
                gpui_kit::base::SelectableText::new(text_sel_id, text_shared)
                    .selection_color(palette.accent_solid.opacity(0.32)),
            ),
        )
        .child(
            div()
                .id(copy_btn_id.clone())
                .test_support()
                .a11y_button(copy_btn_id, "复制文本内容")
                .absolute()
                .top(space::TIGHT)
                .right(space::INLINE)
                .w(px(28.0))
                .h(px(28.0))
                .rounded(radius::CONTROL)
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(palette.bg_item_hover))
                .on_click(cx.listener(move |view, _, window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text_for_copy.to_string()));
                    on_copied(view, id_for_cb.clone(), window, cx);
                }))
                .child(motion::animated_copy_icon(
                    motion_id,
                    copied_recently,
                    px(16.0),
                    if copied_recently {
                        palette.status_success
                    } else {
                        palette.text_secondary
                    },
                    window,
                    cx,
                )),
        )
}

/// Visual-only non-interactive copyable text block used during `150ms` collapse exits.
pub fn render_copyable_text_block_inert(
    text: impl Into<SharedString>,
    monospace: bool,
    mono_family: SharedString,
    palette: &DesktopPalette,
) -> impl IntoElement {
    let mut content_div = apply_scale(div(), scale::CAPTION)
        .w_full()
        .min_w_0()
        .text_color(palette.text_secondary);
    if monospace {
        content_div = content_div.font_family(mono_family);
    }
    div()
        .relative()
        .w_full()
        .min_w_0()
        .min_h(px(36.0))
        .pl(space::COMPONENT)
        .pr(px(40.0))
        .py(px(10.0))
        .rounded(radius::CONTROL)
        .bg(palette.bg_surface)
        .child(content_div.child(text.into()))
}

/// Helper tracker that remembers recently-copied IDs for 1.6s (`iconSwap` contract).
#[derive(Default)]
pub struct CopyFeedbackTracker {
    restore_tasks: BTreeMap<SharedString, gpui::Task<()>>,
}

impl CopyFeedbackTracker {
    pub fn is_copied(&self, id: &str) -> bool {
        self.restore_tasks.contains_key(id)
    }

    pub fn mark_copied<V: 'static>(
        &mut self,
        id: SharedString,
        get_mut: fn(&mut V) -> &mut Self,
        cx: &mut Context<V>,
    ) {
        let key = id.clone();
        let timer = cx.background_executor().timer(motion::ICON_SWAP_RESTORE);
        let task = cx.spawn(async move |weak, cx| {
            timer.await;
            let _ = weak.update(cx, |view, cx| {
                get_mut(view).restore_tasks.remove(&key);
                cx.notify();
            });
        });
        // Dropping an existing task cancels its restore, including on session change.
        self.restore_tasks.insert(id, task);
        cx.notify();
    }
}

/// Renders an external link pill with explicit pointer hand cursor (`CursorStyle::PointingHand`).
pub fn external_link_cursor() -> CursorStyle {
    CursorStyle::PointingHand
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_markdown_style_matches_00h_spec_tokens() {
        let light = DesktopPalette::light();
        let style = build_markdown_style(&light);

        assert_eq!(style.foreground(), light.text_primary);
        assert_eq!(style.muted_foreground(), light.text_secondary);
        assert_eq!(style.link(), light.accent_ink);
        assert_eq!(style.code_background(), light.bg_surface);
        assert_eq!(style.border(), light.border_subtle);
        assert_eq!(style.table_row_hover(), Some(light.bg_item_hover));
        assert_eq!(
            style.table_cell().border_color,
            Some(gpui::transparent_black())
        );
        assert_eq!(style.table_head().text.color, Some(light.text_secondary));
        assert_eq!(style.code_block().border_color, Some(light.border_subtle));
        assert_eq!(
            style.blockquote_style().border_color,
            Some(light.border_strong)
        );
        assert_eq!(style.list_style().text.color, Some(light.text_muted));
        assert_eq!(style.heading(1).border_color, Some(light.border_subtle));
        assert_eq!(style.heading(6).text.color, Some(light.text_secondary));
    }

    #[test]
    fn build_compact_markdown_style_preserves_desktop_tokens_at_modal_scale() {
        let dark = DesktopPalette::dark();
        let style = build_compact_markdown_style(&dark);
        let inert = build_compact_markdown_style_inert(&dark);

        assert_eq!(style.foreground(), dark.text_primary);
        assert_eq!(style.muted_foreground(), dark.text_secondary);
        assert_eq!(style.link(), dark.accent_ink);
        assert_eq!(style.code_background(), dark.bg_surface);
        assert_eq!(style.border(), dark.border_subtle);
        assert_eq!(style.table_row_hover(), Some(dark.bg_item_hover));
        assert_eq!(inert.table_row_hover(), Some(gpui::transparent_black()));
        assert_eq!(style.heading(1).border_color, Some(dark.border_subtle));
        assert_eq!(style.heading(6).text.color, Some(dark.text_secondary));
    }

    #[test]
    fn highlight_code_block_applies_three_tone_semantics_and_valid_utf8_ranges() {
        let palette = DesktopPalette::dark();
        let code = "# 关闭系统休眠并立即释放 hiberfil.sys\npowercfg /h off\nGet-PSDrive C | Select-Object Used, Free";
        let spans = highlight_code_block(code, Some("powershell"), &palette);

        let mut prev_end = 0;
        for (range, _) in &spans {
            assert!(
                range.start >= prev_end,
                "ranges must be sorted and non-overlapping"
            );
            assert!(range.start < range.end && range.end <= code.len());
            assert!(code.is_char_boundary(range.start) && code.is_char_boundary(range.end));
            prev_end = range.end;
        }

        let find_color = |needle: &str| {
            let start = code.find(needle).expect("needle exists");
            let end = start + needle.len();
            spans
                .iter()
                .find(|(r, _)| r.start == start && r.end == end)
                .and_then(|(_, s)| s.color)
        };

        assert_eq!(
            find_color("# 关闭系统休眠并立即释放 hiberfil.sys"),
            Some(palette.text_muted)
        );
        assert_eq!(find_color("powercfg"), Some(palette.accent_ink));
        assert_eq!(find_color("/h"), Some(palette.status_success));
        assert_eq!(find_color("off"), Some(palette.status_success));
        assert_eq!(find_color("Get-PSDrive"), Some(palette.accent_ink));
        assert_eq!(find_color("C"), Some(palette.status_success));
        assert_eq!(find_color("|"), Some(palette.text_secondary));
        assert_eq!(find_color("Select-Object"), Some(palette.accent_ink));
    }

    #[test]
    fn highlight_code_block_keeps_plain_tree_unhighlighted_and_isolates_shell_globs() {
        let palette = DesktopPalette::dark();
        let tree = concat!(
            "├── artifacts/              # 现场交付产物区\n",
            "│   └── <日期>/runbook/*.txt   # UTF-8 BOM + CRLF 命令清单\n",
            "├── design/                 # 109.9 MB\n",
            "└── .git/                   # 72.4 MB\n",
        );
        for lang in [
            None,
            Some(""),
            Some("text"),
            Some("plain"),
            Some("tree"),
            Some("markdown"),
        ] {
            assert!(
                highlight_code_block(tree, lang, &palette).is_empty(),
                "unlabeled/plain code block ({lang:?}) must stay completely plain"
            );
        }

        let ps_with_glob = concat!(
            "Get-ChildItem <日期>/runbook/*.txt # UTF-8 BOM + CRLF 命令清单\n",
            "Get-ChildItem design/cst-pilot-desktop.pen\n",
        );
        let spans = highlight_code_block(ps_with_glob, Some("powershell"), &palette);
        let runbook_start = ps_with_glob.find("/runbook").unwrap();
        assert!(
            !spans
                .iter()
                .any(|(r, _)| r.start <= runbook_start && r.end > runbook_start),
            "`/runbook` inside path must not be highlighted as a CLI flag"
        );
        let design_start = ps_with_glob.find("design/").unwrap();
        assert!(
            !spans.iter().any(|(r, s)| r.start <= design_start
                && r.end > design_start
                && s.color == Some(palette.text_muted)),
            "`/*` glob in powershell must not start a C-style block comment covering later lines"
        );
    }

    #[test]
    fn wrap_fenced_code_markdown_avoids_inner_backtick_collision() {
        assert_eq!(
            wrap_fenced_code_markdown("powercfg /h off"),
            "```\npowercfg /h off\n```"
        );
        assert_eq!(wrap_fenced_code_markdown(""), "```\n```");
        // The parser removes the newline before the closing fence, so keep an extra separator.
        assert_eq!(wrap_fenced_code_markdown("a\n\n"), "```\na\n\n\n```");
        assert_eq!(
            wrap_fenced_code_markdown("echo ```hello```"),
            "````\necho ```hello```\n````"
        );
    }

    #[test]
    fn word_boundary_groups_cjk_closing_punct_and_latin_words() {
        let mixed = "你好，Clash Verge。";
        assert_eq!(&mixed[..word_boundary_at_or_before(mixed, 0)], "");
        assert_eq!(&mixed[..word_boundary_at_or_before(mixed, 1)], "你");
        // Keeps closing punctuation attached to the preceding CJK character.
        assert_eq!(&mixed[..word_boundary_at_or_before(mixed, 2)], "你");
        assert_eq!(&mixed[..word_boundary_at_or_before(mixed, 3)], "你好，");
        // Keeps Latin word intact rather than splitting mid-word.
        assert_eq!(&mixed[..word_boundary_at_or_before(mixed, 5)], "你好，");
        assert_eq!(
            &mixed[..word_boundary_at_or_before(mixed, 8)],
            "你好，Clash"
        );
        assert_eq!(
            &mixed[..word_boundary_at_or_before(mixed, 9)],
            "你好，Clash "
        );
        assert_eq!(&mixed[..word_boundary_at_or_before(mixed, 15)], mixed);
    }
}
