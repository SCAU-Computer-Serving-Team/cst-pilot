use std::sync::{Arc, LazyLock};

use gpui::{
    Font, FontFallbacks, FontFeatures, FontStyle, FontWeight, Pixels, SharedString, TextRun,
    Window, px,
};
use unicode_width::UnicodeWidthStr;

use crate::theme::typography::{
    FALLBACK_MONO_FONT_FAMILY, FALLBACK_UI_FONT_FAMILY, MONO_FONT_FAMILY, UI_FONT_FAMILY,
};

/// Physical-pixel-aligned cell metrics for the built-in TUI viewport.
/// Rounding cell dimensions in physical pixels before converting back to logical pixels
/// eliminates 1px subpixel gaps between adjacent quads and box lines at 125%/150%/175% DPI.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellMetrics {
    pub font_size_px: f32,
    pub scale_factor: f32,
    pub cell_w: Pixels,
    pub cell_h: Pixels,
    pub line_height: Pixels,
}

impl CellMetrics {
    pub fn measure(font_size_px: f32, mono_family: &SharedString, window: &Window) -> Self {
        let scale = window.scale_factor().max(1.0);
        let font_size = px(font_size_px);
        let run = TextRun {
            len: 1,
            font: build_mono_font(mono_family.clone(), FontWeight::NORMAL, FontStyle::Normal),
            color: gpui::white(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shaped = window.text_system().shape_line(
            SharedString::from("0"),
            font_size,
            std::slice::from_ref(&run),
            None,
        );
        let raw_w = f32::from(shaped.width()).max(font_size_px * 0.55);
        let font_id = window.text_system().resolve_font(&run.font);
        let ascent = window.text_system().ascent(font_id, font_size);
        let descent = window.text_system().descent(font_id, font_size);
        let raw_h = f32::from(ascent + descent.abs()).max(font_size_px * 1.5);

        let cell_w_logical = (raw_w * scale).round().max(6.0) / scale;
        let cell_h_logical = (raw_h * scale).round().max(12.0) / scale;

        Self {
            font_size_px,
            scale_factor: scale,
            cell_w: px(cell_w_logical),
            cell_h: px(cell_h_logical),
            line_height: px(cell_h_logical),
        }
    }

    pub fn matches(&self, font_size_px: f32, scale_factor: f32) -> bool {
        self.font_size_px.to_bits() == font_size_px.to_bits()
            && self.scale_factor.to_bits() == scale_factor.max(1.0).to_bits()
    }

    pub fn pixel_stroke(&self) -> Pixels {
        px((1.0 * self.scale_factor).round().max(1.0) / self.scale_factor)
    }
}

static TUI_FONT_FEATURES: LazyLock<FontFeatures> = LazyLock::new(|| {
    FontFeatures(Arc::new(
        ["calt", "liga", "clig"]
            .into_iter()
            .map(|tag| (tag.to_owned(), 0))
            .collect(),
    ))
});

pub fn build_mono_font(family: SharedString, weight: FontWeight, style: FontStyle) -> Font {
    Font {
        family,
        // Preserve column alignment even for fonts with contextual ligatures.
        features: TUI_FONT_FEATURES.clone(),
        fallbacks: Some(FontFallbacks::from_fonts(vec![
            FALLBACK_MONO_FONT_FAMILY.to_owned(),
            UI_FONT_FAMILY.to_owned(),
            FALLBACK_UI_FONT_FAMILY.to_owned(),
        ])),
        weight,
        style,
    }
}

pub fn build_cjk_font(ui_family: SharedString, weight: FontWeight, style: FontStyle) -> Font {
    Font {
        family: ui_family,
        features: TUI_FONT_FEATURES.clone(),
        fallbacks: Some(FontFallbacks::from_fonts(vec![
            FALLBACK_UI_FONT_FAMILY.to_owned(),
            MONO_FONT_FAMILY.to_owned(),
            FALLBACK_MONO_FONT_FAMILY.to_owned(),
        ])),
        weight,
        style,
    }
}

/// Four-way cell drawing classification per `10.tui.md` §2.2:
/// 1. Straight box-drawing & solid/half blocks -> direct physical-pixel `paint_quad`
/// 2. Rounded box corners (`╭╮╰╯`) & stipple shades (`░▒▓`) -> single-cell anchored mono glyph
/// 3. Double-width CJK / fullwidth / emoji -> centered inside `2 * cell_w` slot using UI CJK font
/// 4. Regular single-width ASCII / symbols -> merged into contiguous styled `TextRun` segments
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellDrawClass {
    QuadBoxOrBlock(char),
    AnchoredMonoSymbol,
    WideChar,
    SingleWidthRun,
}

pub fn classify_cell_symbol(sym: &str) -> CellDrawClass {
    let mut chars = sym.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        if is_quad_box_or_block(ch) {
            return CellDrawClass::QuadBoxOrBlock(ch);
        }
        if is_anchored_mono_symbol(ch) {
            return CellDrawClass::AnchoredMonoSymbol;
        }
    }
    if sym.width() >= 2 {
        CellDrawClass::WideChar
    } else {
        CellDrawClass::SingleWidthRun
    }
}

fn is_quad_box_or_block(ch: char) -> bool {
    matches!(
        ch,
        '─' | '━'
            | '│'
            | '┌'
            | '┐'
            | '└'
            | '┘'
            | '├'
            | '┤'
            | '┬'
            | '┴'
            | '┼'
            | '═'
            | '║'
            | '╔'
            | '╗'
            | '╚'
            | '╝'
            | '╦'
            | '╩'
            | '╠'
            | '╣'
            | '⊟'
            | '⊞'
            | '█'
            | '▀'
            | '▄'
            | '▌'
            | '▐'
    )
}

fn is_anchored_mono_symbol(ch: char) -> bool {
    matches!(
        ch,
        '╭' | '╮'
            | '╰'
            | '╯'
            | '░'
            | '▒'
            | '▓'
            | '●'
            | '▸'
            | '▾'
            | '⠋'
            | '⠙'
            | '⠹'
            | '⠸'
            | '⠼'
            | '⠴'
            | '⠦'
            | '⠧'
            | '⠇'
            | '⠏'
            | '\u{E000}'..='\u{F8FF}'
            | '\u{F0000}'..='\u{F0FFF}'
    )
}
