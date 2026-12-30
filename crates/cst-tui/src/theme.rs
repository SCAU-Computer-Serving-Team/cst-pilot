use ratatui::style::Color;

/// RGB color triplet used across `cst-tui` and translated to GPUI `Hsla` during painting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub const fn from_hex(hex: u32) -> Self {
        Self {
            r: ((hex >> 16) & 0xFF) as u8,
            g: ((hex >> 8) & 0xFF) as u8,
            b: (hex & 0xFF) as u8,
        }
    }

    pub const fn to_ratatui(self) -> Color {
        Color::Rgb(self.r, self.g, self.b)
    }

    pub fn mix(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let lerp = |a: u8, b: u8| -> u8 {
            ((a as f32) + ((b as f32) - (a as f32)) * t)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Self {
            r: lerp(self.r, other.r),
            g: lerp(self.g, other.g),
            b: lerp(self.b, other.b),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResolvedTuiTheme {
    Light,
    Dark,
}

impl ResolvedTuiTheme {
    pub fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }
}

/// Single-column Nerd Font Codicons bundled in `JetBrainsMonoNLNerdFontMono-{Regular,Medium}.ttf`
/// (verified present in TTF `cmap`, `adv=600`, aligned with `cst-pilot-desktop.pen` `IoYJe`).
pub mod icons {
    pub const COD_FILE: &str = "\u{EA7B}";
    pub const COD_COPY: &str = "\u{EBCC}";
    pub const COD_CHECK: &str = "\u{EAB2}";
    pub const COD_WARN: &str = "\u{EA6C}";
    pub const COD_CLOSE: &str = "\u{EA76}";
    pub const COD_DOWNLOAD: &str = "\u{EC74}";
    pub const COD_EXTERNAL_LINK: &str = "\u{EB14}";
    pub const COD_CHEVRON_DOWN: &str = "\u{EAB4}";
    pub const COD_CHEVRON_RIGHT: &str = "\u{EAB6}";
}

/// Named dual-theme gradient and starfield color ramp for the `CST-PILOT` ASCII startup banner
/// (`branding.rs`), centralized here so `branding.rs` holds zero raw hex literals (`T-30`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BrandingBannerPalette {
    pub solid_stops: [(f32, Rgb); 4],
    pub shadow_start: Rgb,
    pub shadow_end: Rgb,
    pub wave_peak: Rgb,
    pub wave_crest: Rgb,
    pub wave_trough: Rgb,
    pub wave_abyss: Rgb,
    pub speckle_glint: Rgb,
    pub speckle_deep: Rgb,
    pub speckle_teal: Rgb,
    pub speckle_bright: Rgb,
    pub shadow_speckle: Rgb,
    pub sweep_spark_bright: Rgb,
    pub sweep_spark_mid: Rgb,
    pub sweep_spark_soft: Rgb,
    pub sweep_ramp: [Rgb; 6],
    pub twinkle_block: Rgb,
    pub twinkle_dot: Rgb,
    pub art_star: Rgb,
    pub art_dot: Rgb,
    pub starfield_star: Rgb,
    pub starfield_dot: Rgb,
    pub night_tint: Rgb,
}

impl BrandingBannerPalette {
    pub const fn light() -> Self {
        Self {
            solid_stops: [
                (0.0, Rgb::from_hex(0x0C3378)),
                (0.25, Rgb::from_hex(0x1E40AF)),
                (0.65, Rgb::from_hex(0x1E40AF)),
                (1.0, Rgb::from_hex(0x2563EB)),
            ],
            shadow_start: Rgb::from_hex(0x1E3A8A),
            shadow_end: Rgb::from_hex(0x2563EB),
            wave_peak: Rgb::from_hex(0x2563EB),
            wave_crest: Rgb::from_hex(0x1E40AF),
            wave_trough: Rgb::from_hex(0x1565C0),
            wave_abyss: Rgb::from_hex(0x0C2F63),
            speckle_glint: Rgb::from_hex(0x2563EB),
            speckle_deep: Rgb::from_hex(0x0C2F63),
            speckle_teal: Rgb::from_hex(0x1E40AF),
            speckle_bright: Rgb::from_hex(0x2563EB),
            shadow_speckle: Rgb::from_hex(0x0C4A6E),
            sweep_spark_bright: Rgb::from_hex(0x93C5FA),
            sweep_spark_mid: Rgb::from_hex(0x7DD3FC),
            sweep_spark_soft: Rgb::from_hex(0x60A5FA),
            sweep_ramp: [
                Rgb::from_hex(0x38BDF8),
                Rgb::from_hex(0xBAE6FD),
                Rgb::from_hex(0x7DD3FC),
                Rgb::from_hex(0x0EA5E9),
                Rgb::from_hex(0x1976D2),
                Rgb::from_hex(0x0D47A1),
            ],
            twinkle_block: Rgb::from_hex(0x60A5FA),
            twinkle_dot: Rgb::from_hex(0x7DD3FC),
            art_star: Rgb::from_hex(0x0284C7),
            art_dot: Rgb::from_hex(0x0284C7),
            starfield_star: Rgb::from_hex(0x0284C7),
            starfield_dot: Rgb::from_hex(0x0284C7),
            night_tint: Rgb::from_hex(0x0F172A),
        }
    }

    pub const fn dark() -> Self {
        Self {
            solid_stops: [
                (0.0, Rgb::from_hex(0x0D47A1)),
                (0.2, Rgb::from_hex(0x1976D2)),
                (0.6, Rgb::from_hex(0x38BDF8)),
                (1.0, Rgb::from_hex(0xF8FBFF)),
            ],
            shadow_start: Rgb::from_hex(0x0D47A1),
            shadow_end: Rgb::from_hex(0xBAE6FD),
            wave_peak: Rgb::from_hex(0x93C5FA),
            wave_crest: Rgb::from_hex(0x60A5FA),
            wave_trough: Rgb::from_hex(0x1565C0),
            wave_abyss: Rgb::from_hex(0x0C2F63),
            speckle_glint: Rgb::from_hex(0xBAE6FD),
            speckle_deep: Rgb::from_hex(0x0C2F63),
            speckle_teal: Rgb::from_hex(0x0D9488),
            speckle_bright: Rgb::from_hex(0x93C5FA),
            shadow_speckle: Rgb::from_hex(0x0C4A6E),
            sweep_spark_bright: Rgb::from_hex(0x93C5FA),
            sweep_spark_mid: Rgb::from_hex(0x7DD3FC),
            sweep_spark_soft: Rgb::from_hex(0x60A5FA),
            sweep_ramp: [
                Rgb::from_hex(0xF8FBFF),
                Rgb::from_hex(0xBAE6FD),
                Rgb::from_hex(0x7DD3FC),
                Rgb::from_hex(0x0EA5E9),
                Rgb::from_hex(0x1976D2),
                Rgb::from_hex(0x0D47A1),
            ],
            twinkle_block: Rgb::from_hex(0x60A5FA),
            twinkle_dot: Rgb::from_hex(0x7DD3FC),
            art_star: Rgb::from_hex(0x22D3EE),
            art_dot: Rgb::from_hex(0x0EA5E9),
            starfield_star: Rgb::from_hex(0x155E75),
            starfield_dot: Rgb::from_hex(0x155E75),
            night_tint: Rgb::from_hex(0x0F172A),
        }
    }

    pub const fn for_mode(mode: ResolvedTuiTheme) -> Self {
        match mode {
            ResolvedTuiTheme::Light => Self::light(),
            ResolvedTuiTheme::Dark => Self::dark(),
        }
    }
}

/// Semantic color palette strictly aligned with `cst-pilot-desktop.pen` (`LKIQI` / `AyvAS` / `IoYJe`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TuiPalette {
    pub mode: ResolvedTuiTheme,
    pub bg_workspace: Rgb,
    pub bg_shell: Rgb,
    pub bg_special: Rgb,
    pub bg_surface: Rgb,
    pub bg_hover: Rgb,
    pub bg_selection: Rgb,
    pub border_subtle: Rgb,
    pub border_strong: Rgb,
    pub text_primary: Rgb,
    pub text_secondary: Rgb,
    pub text_muted: Rgb,
    pub text_on_accent: Rgb,
    pub accent_solid: Rgb,
    pub accent_ink: Rgb,
    pub user_msg_bg: Rgb,
    pub user_msg_fg: Rgb,
    pub steering_tag_fg: Rgb,
    pub status_success: Rgb,
    pub status_warning: Rgb,
    pub status_danger: Rgb,
    pub runbook_border_safe: Rgb,
    pub runbook_border_low: Rgb,
    pub runbook_border_confirm: Rgb,
    pub runbook_border_error: Rgb,
}

impl TuiPalette {
    pub const fn light() -> Self {
        Self {
            mode: ResolvedTuiTheme::Light,
            bg_workspace: Rgb::from_hex(0xFFFFFF),
            bg_shell: Rgb::from_hex(0xF4F4F4),
            bg_special: Rgb::from_hex(0xFCFCFC),
            bg_surface: Rgb::from_hex(0xF4F4F5),
            bg_hover: Rgb::from_hex(0xEAEAEB),
            bg_selection: Rgb::from_hex(0xDBEAFE),
            border_subtle: Rgb::from_hex(0xE4E4E7),
            border_strong: Rgb::from_hex(0xD4D4D8),
            text_primary: Rgb::from_hex(0x111111),
            text_secondary: Rgb::from_hex(0x6B6B6B),
            text_muted: Rgb::from_hex(0x8A8A8E),
            text_on_accent: Rgb::from_hex(0xFFFFFF),
            accent_solid: Rgb::from_hex(0x1A4BE0),
            accent_ink: Rgb::from_hex(0x1A4BE0),
            user_msg_bg: Rgb::from_hex(0xEEF2FF),
            user_msg_fg: Rgb::from_hex(0x111111),
            steering_tag_fg: Rgb::from_hex(0x8C5A00),
            status_success: Rgb::from_hex(0x15803D),
            status_warning: Rgb::from_hex(0x8C5A00),
            status_danger: Rgb::from_hex(0xDC2626),
            runbook_border_safe: Rgb::from_hex(0x65B582),
            runbook_border_low: Rgb::from_hex(0x6E9FE0),
            runbook_border_confirm: Rgb::from_hex(0xD4A159),
            runbook_border_error: Rgb::from_hex(0xDC7572),
        }
    }

    pub const fn dark() -> Self {
        Self {
            mode: ResolvedTuiTheme::Dark,
            bg_workspace: Rgb::from_hex(0x16161D),
            bg_shell: Rgb::from_hex(0x101016),
            bg_special: Rgb::from_hex(0x1B1B24),
            bg_surface: Rgb::from_hex(0x21212C),
            bg_hover: Rgb::from_hex(0x292936),
            bg_selection: Rgb::from_hex(0x1E3A5F),
            border_subtle: Rgb::from_hex(0x2A2A36),
            border_strong: Rgb::from_hex(0x393948),
            text_primary: Rgb::from_hex(0xF2F2F6),
            text_secondary: Rgb::from_hex(0x9898A6),
            text_muted: Rgb::from_hex(0x727280),
            text_on_accent: Rgb::from_hex(0xFFFFFF),
            accent_solid: Rgb::from_hex(0x3B6BF5),
            accent_ink: Rgb::from_hex(0x688FF8),
            user_msg_bg: Rgb::from_hex(0x252630),
            user_msg_fg: Rgb::from_hex(0xFFED8A),
            steering_tag_fg: Rgb::from_hex(0xFFED8A),
            status_success: Rgb::from_hex(0x4CC38A),
            status_warning: Rgb::from_hex(0xE4A247),
            status_danger: Rgb::from_hex(0xE5484D),
            runbook_border_safe: Rgb::from_hex(0x30623E),
            runbook_border_low: Rgb::from_hex(0x2E5787),
            runbook_border_confirm: Rgb::from_hex(0x6F4E1F),
            runbook_border_error: Rgb::from_hex(0x8B3531),
        }
    }

    pub const fn for_mode(mode: ResolvedTuiTheme) -> Self {
        match mode {
            ResolvedTuiTheme::Light => Self::light(),
            ResolvedTuiTheme::Dark => Self::dark(),
        }
    }

    pub fn over_bg(self, fg: Rgb, alpha: f32) -> Rgb {
        self.bg_workspace.mix(fg, alpha)
    }

    /// Dual-theme startup ASCII banner gradient & starfield palette (`T-30`).
    pub const fn branding_banner(self) -> BrandingBannerPalette {
        BrandingBannerPalette::for_mode(self.mode)
    }

    /// 8-segment `/context` bar palette aligned with `design/tokens.json` (`insightsPalette`):
    /// `[tools, dialog, system+defs, skills+inject, summary+other, free, reserve_compact, reserve_output]`.
    pub const fn context_segment_colors(self) -> [Rgb; 8] {
        if matches!(self.mode, ResolvedTuiTheme::Dark) {
            [
                self.accent_solid,       // #3B6BF5 tools (toolResults + toolCalls)
                Rgb::from_hex(0x77B4FF), // #77B4FF dialog (messages + thinking)
                Rgb::from_hex(0x7F888C), // #7F888C system + toolDefinitions
                Rgb::from_hex(0x2DD4BF), // #2DD4BF skills + hooks (cyan-teal)
                Rgb::from_hex(0xE4A247), // #E4A247 compaction/branch summary + streaming (amber)
                Rgb::from_hex(0x21212C), // #21212C free remaining space
                Rgb::from_hex(0x6F4E1F), // #6F4E1F compaction reserve
                Rgb::from_hex(0x393948), // #393948 output reserve
            ]
        } else {
            [
                self.accent_solid,       // #1A4BE0 tools (toolResults + toolCalls)
                Rgb::from_hex(0x4F46E5), // #4F46E5 dialog (messages + thinking)
                Rgb::from_hex(0x6E6E73), // #6E6E73 system + toolDefinitions
                Rgb::from_hex(0x0F766E), // #0F766E skills + hooks (cyan-teal)
                Rgb::from_hex(0xB45309), // #B45309 compaction/branch summary + streaming (amber)
                Rgb::from_hex(0xE4E4E7), // #E4E4E7 free remaining space (contrast on #F4F4F4)
                Rgb::from_hex(0xF1D8BB), // #F1D8BB compaction reserve
                Rgb::from_hex(0xD4D4D8), // #D4D4D8 output reserve
            ]
        }
    }

    /// Thinking-level text color aligned with upstream `pi-TUI` (`dark.json` / readable light ramp).
    pub fn thinking_level_color(self, level: &str) -> Rgb {
        let key = level.trim().to_ascii_lowercase();
        if self.mode.is_dark() {
            match key.as_str() {
                "off" => Rgb::from_hex(0x6C767B),
                "minimal" => Rgb::from_hex(0x68808D),
                "low" => Rgb::from_hex(0x5489A4),
                "medium" => Rgb::from_hex(0x6185CC),
                "high" => Rgb::from_hex(0x9776E5),
                "xhigh" => Rgb::from_hex(0xDE54C1),
                "max" => Rgb::from_hex(0xFE5462),
                _ => self.text_secondary,
            }
        } else {
            match key.as_str() {
                "off" => Rgb::from_hex(0x64748B),
                "minimal" => Rgb::from_hex(0x5B7380),
                "low" => Rgb::from_hex(0x2B6E8F),
                "medium" => Rgb::from_hex(0x3B62B8),
                "high" => Rgb::from_hex(0x6D4DC7),
                "xhigh" => Rgb::from_hex(0xB8329C),
                "max" => Rgb::from_hex(0xDC2638),
                _ => self.text_secondary,
            }
        }
    }
}
