use std::borrow::Cow;
use std::fs;
use std::path::Path;

use gpui_kit::{
    App, Div, FontWeight, IntoElement, ParentElement, Pixels, SharedString, Styled, div, px,
};

pub const UI_FONT_FAMILY: &str = "Source Han Sans CN VF";
pub const FALLBACK_UI_FONT_FAMILY: &str = "Microsoft YaHei UI";
pub const MONO_FONT_FAMILY: &str = "JetBrainsMonoNL Nerd Font Mono";
pub const FALLBACK_MONO_FONT_FAMILY: &str = "Consolas";

/// Optical bottom offset (`$space-micro = 2px`) applied to inline CJK labels aligned alongside icons.
pub const CJK_INLINE_OPTICAL_OFFSET_PX: f32 = 2.0;

#[derive(Debug, Clone, Copy)]
pub struct TypographyScale {
    pub font_size: Pixels,
    pub line_height: Pixels,
    pub weight: FontWeight,
}

/// Seven-step even typography hierarchy (+ 28px KPI) generated from `design/tokens.json` (`ADR-062`).
pub mod scale {
    use super::super::generated_tokens::numbers;
    use super::{FontWeight, TypographyScale, px};

    /// `$font-hero`: `40/48`, weight `600` (Home welcome hero).
    pub const HERO: TypographyScale = TypographyScale {
        font_size: numbers::FONT_HERO,
        line_height: px(48.0),
        weight: FontWeight::SEMIBOLD,
    };

    /// `$font-kpi`: `28/36`, weight `600` (Insights KPI metric values).
    pub const KPI: TypographyScale = TypographyScale {
        font_size: numbers::FONT_KPI,
        line_height: px(36.0),
        weight: FontWeight::SEMIBOLD,
    };

    /// `$font-display`: `24/32`, weight `600` (Markdown H1 and emphasis display headings).
    pub const DISPLAY: TypographyScale = TypographyScale {
        font_size: numbers::FONT_DISPLAY,
        line_height: px(32.0),
        weight: FontWeight::SEMIBOLD,
    };

    /// `$font-title`: `20/28`, weight `600` (Page title and Markdown H2).
    pub const TITLE: TypographyScale = TypographyScale {
        font_size: numbers::FONT_TITLE,
        line_height: px(28.0),
        weight: FontWeight::SEMIBOLD,
    };

    /// `$font-heading`: `18/26`, weight `600` (Markdown H3 and subsection heading).
    pub const HEADING: TypographyScale = TypographyScale {
        font_size: numbers::FONT_HEADING,
        line_height: px(26.0),
        weight: FontWeight::SEMIBOLD,
    };

    /// `$font-body`: `16/24`, weight `400` (Conversation prose).
    pub const BODY: TypographyScale = TypographyScale {
        font_size: numbers::FONT_BODY,
        line_height: px(24.0),
        weight: FontWeight::NORMAL,
    };

    /// `$font-body` medium: `16/24`, weight `500` (Chat header `HUkqs`).
    pub const BODY_MEDIUM: TypographyScale = TypographyScale {
        font_size: numbers::FONT_BODY,
        line_height: px(24.0),
        weight: FontWeight::MEDIUM,
    };

    /// `$font-body` semibold: `16/24`, weight `600` (Subpage header `xWJOf`, section headers, modal titles).
    pub const BODY_SEMIBOLD: TypographyScale = TypographyScale {
        font_size: numbers::FONT_BODY,
        line_height: px(24.0),
        weight: FontWeight::SEMIBOLD,
    };

    /// `$font-ui`: `14/20`, weight `400` (Sidebar rows, tables, menus, tool status rows).
    pub const UI: TypographyScale = TypographyScale {
        font_size: numbers::FONT_UI,
        line_height: px(20.0),
        weight: FontWeight::NORMAL,
    };

    /// `$font-ui` medium: `14/20`, weight `500` (Buttons, active tabs, emphasized UI labels).
    pub const UI_MEDIUM: TypographyScale = TypographyScale {
        font_size: numbers::FONT_UI,
        line_height: px(20.0),
        weight: FontWeight::MEDIUM,
    };

    /// `$font-ui` semibold: `14/20`, weight `600` (Markdown H4, compact table headers).
    pub const UI_SEMIBOLD: TypographyScale = TypographyScale {
        font_size: numbers::FONT_UI,
        line_height: px(20.0),
        weight: FontWeight::SEMIBOLD,
    };

    /// `$font-caption`: `12/16`, weight `400` (Shortcut badges, elapsed timers, raw tool output).
    pub const CAPTION: TypographyScale = TypographyScale {
        font_size: numbers::FONT_CAPTION,
        line_height: px(16.0),
        weight: FontWeight::NORMAL,
    };

    /// `$font-caption` medium: `12/16`, weight `500`.
    pub const CAPTION_MEDIUM: TypographyScale = TypographyScale {
        font_size: numbers::FONT_CAPTION,
        line_height: px(16.0),
        weight: FontWeight::MEDIUM,
    };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontLoadReport {
    pub loaded_cjk: bool,
    pub loaded_mono: bool,
    pub warning: Option<String>,
}

impl FontLoadReport {
    pub fn ui_family(&self) -> &'static str {
        if self.loaded_cjk {
            UI_FONT_FAMILY
        } else {
            FALLBACK_UI_FONT_FAMILY
        }
    }

    pub fn mono_family(&self) -> &'static str {
        if self.loaded_mono {
            MONO_FONT_FAMILY
        } else {
            FALLBACK_MONO_FONT_FAMILY
        }
    }
}

pub fn has_valid_sfnt_magic(bytes: &[u8], expected_magic: &[u8; 4]) -> bool {
    if bytes.len() < 12 || &bytes[0..4] != expected_magic {
        return false;
    }
    let num_tables = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
    num_tables > 0 && bytes.len() >= 12 + num_tables * 16
}

/// Raw validated bundled font payloads read on a background thread before GPUI finishes GPU init.
pub struct PreloadedBundledFonts {
    fonts_dir: std::path::PathBuf,
    cjk_bytes: Option<Vec<u8>>,
    mono_bytes: Option<(Vec<u8>, Vec<u8>)>,
}

/// Reads and validates bundled font files from disk without touching GPUI or DirectWrite.
/// Safe to execute on a background thread in parallel with D3D11 device creation.
pub fn preload_bundled_fonts_bytes(kit_root: &Path) -> PreloadedBundledFonts {
    let fonts_dir = cst_os::KitLayout::new(kit_root)
        .map(|l| l.fonts_dir())
        .unwrap_or_else(|_| kit_root.join("app/fonts"));

    let cjk_bytes = fs::read(fonts_dir.join("SourceHanSansCN-VF.otf"))
        .ok()
        .filter(|bytes| has_valid_sfnt_magic(bytes, b"OTTO"));

    let mono_bytes = match (
        fs::read(fonts_dir.join("JetBrainsMonoNLNerdFontMono-Regular.ttf")),
        fs::read(fonts_dir.join("JetBrainsMonoNLNerdFontMono-Medium.ttf")),
    ) {
        (Ok(reg), Ok(med))
            if has_valid_sfnt_magic(&reg, &[0, 1, 0, 0])
                && has_valid_sfnt_magic(&med, &[0, 1, 0, 0]) =>
        {
            Some((reg, med))
        }
        _ => None,
    };

    PreloadedBundledFonts {
        fonts_dir,
        cjk_bytes,
        mono_bytes,
    }
}

/// Registers preloaded bundled fonts with GPUI/DirectWrite in a single zero-copy batched `add_fonts`
/// call, falling back cleanly to per-group registration only if the combined batch fails.
pub fn register_preloaded_fonts(preloaded: PreloadedBundledFonts, cx: &App) -> FontLoadReport {
    let has_cjk = preloaded.cjk_bytes.is_some();
    let has_mono = preloaded.mono_bytes.is_some();
    let fonts_dir = preloaded.fonts_dir;

    let (add_cjk_ok, add_mono_ok) = match (preloaded.cjk_bytes, preloaded.mono_bytes) {
        (Some(cjk), Some((reg, med))) => {
            if cx
                .text_system()
                .add_fonts(vec![Cow::Owned(cjk), Cow::Owned(reg), Cow::Owned(med)])
                .is_ok()
            {
                (true, true)
            } else {
                // Rare failure fallback: re-read individually so a single corrupt font never blocks the other.
                let cjk_ok = fs::read(fonts_dir.join("SourceHanSansCN-VF.otf"))
                    .ok()
                    .filter(|b| has_valid_sfnt_magic(b, b"OTTO"))
                    .is_some_and(|b| cx.text_system().add_fonts(vec![Cow::Owned(b)]).is_ok());
                let mono_ok = match (
                    fs::read(fonts_dir.join("JetBrainsMonoNLNerdFontMono-Regular.ttf")),
                    fs::read(fonts_dir.join("JetBrainsMonoNLNerdFontMono-Medium.ttf")),
                ) {
                    (Ok(r), Ok(m))
                        if has_valid_sfnt_magic(&r, &[0, 1, 0, 0])
                            && has_valid_sfnt_magic(&m, &[0, 1, 0, 0]) =>
                    {
                        cx.text_system()
                            .add_fonts(vec![Cow::Owned(r), Cow::Owned(m)])
                            .is_ok()
                    }
                    _ => false,
                };
                (cjk_ok, mono_ok)
            }
        }
        (Some(cjk), None) => (
            cx.text_system().add_fonts(vec![Cow::Owned(cjk)]).is_ok(),
            false,
        ),
        (None, Some((reg, med))) => (
            false,
            cx.text_system()
                .add_fonts(vec![Cow::Owned(reg), Cow::Owned(med)])
                .is_ok(),
        ),
        (None, None) => (false, false),
    };

    let registered = if has_cjk || has_mono {
        cx.text_system().all_font_names()
    } else {
        Vec::new()
    };
    let has_registered = |target: &str| {
        registered.is_empty() || registered.iter().any(|n| n.eq_ignore_ascii_case(target))
    };

    let mut warnings = Vec::new();
    let loaded_cjk = add_cjk_ok && has_registered(UI_FONT_FAMILY);
    if !loaded_cjk {
        warnings.push("思源黑体可变字体加载失败，已回退系统默认中文字体");
    }

    let loaded_mono = add_mono_ok && has_registered(MONO_FONT_FAMILY);
    if !loaded_mono {
        warnings.push("JetBrainsMonoNL Nerd Font Mono 等宽字体加载失败，已回退系统默认等宽字体");
    }

    let warning = if warnings.is_empty() {
        None
    } else {
        Some(format!("{}。", warnings.join("；")))
    };

    FontLoadReport {
        loaded_cjk,
        loaded_mono,
        warning,
    }
}

/// Loads bundled `SourceHanSansCN-VF.otf` and `JetBrainsMonoNLNerdFontMono-{Regular,Medium}.ttf` from `<kit_root>/app/fonts/`
/// (or `<repo>/assets/fonts/` in a dev workspace).
/// Falls back cleanly to system DirectWrite fonts with a non-blocking Chinese warning if missing or corrupted.
pub fn load_bundled_fonts(kit_root: &Path, cx: &App) -> FontLoadReport {
    let preloaded = preload_bundled_fonts_bytes(kit_root);
    register_preloaded_fonts(preloaded, cx)
}

/// Applies a [`TypographyScale`] to any GPUI [`Div`].
pub fn apply_scale(el: Div, s: TypographyScale) -> Div {
    el.text_size(s.font_size)
        .line_height(s.line_height)
        .font_weight(s.weight)
}

/// Wraps inline Chinese button/navigation text with a `2px` (`$space-micro`) bottom optical offset
/// so CJK glyphs center visually against `14px–16px` stroke icons.
pub fn cjk_inline_label(text: impl Into<SharedString>) -> impl IntoElement {
    div()
        .pb(px(CJK_INLINE_OPTICAL_OFFSET_PX))
        .child(text.into())
}
