use ratatui::style::Color;

/// RGB color triplet used across `cst-tui` and translated to GPUI `Hsla` during painting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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

/// Semantic color palette strictly aligned with `cst-pilot-desktop.pen` (`LKIQI` / `AyvAS` / `IoYJe`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TuiPalette {
    pub mode: ResolvedTuiTheme,
    pub bg_workspace: Rgb,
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
            bg_special: Rgb::from_hex(0xFCFCFC),
            bg_surface: Rgb::from_hex(0xF4F4F5),
            bg_hover: Rgb::from_hex(0xEAEAEB),
            bg_selection: Rgb::from_hex(0xDBEAFE),
            border_subtle: Rgb::from_hex(0xE4E4E7),
            border_strong: Rgb::from_hex(0xD4D4D8),
            text_primary: Rgb::from_hex(0x111111),
            text_secondary: Rgb::from_hex(0x6B6B6B),
            text_muted: Rgb::from_hex(0x6B6B6B),
            text_on_accent: Rgb::from_hex(0xFFFFFF),
            accent_solid: Rgb::from_hex(0x1A4BE0),
            accent_ink: Rgb::from_hex(0x1A4BE0),
            user_msg_bg: Rgb::from_hex(0xF4F4F5),
            user_msg_fg: Rgb::from_hex(0x111111),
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
            bg_workspace: Rgb::from_hex(0x0D0D0F),
            bg_special: Rgb::from_hex(0x121215),
            bg_surface: Rgb::from_hex(0x1C1C20),
            bg_hover: Rgb::from_hex(0x242429),
            bg_selection: Rgb::from_hex(0x1E3A5F),
            border_subtle: Rgb::from_hex(0x26262B),
            border_strong: Rgb::from_hex(0x34343A),
            text_primary: Rgb::from_hex(0xF2F2F4),
            text_secondary: Rgb::from_hex(0x85858B),
            text_muted: Rgb::from_hex(0x636369),
            text_on_accent: Rgb::from_hex(0xFFFFFF),
            accent_solid: Rgb::from_hex(0x3B6BF5),
            accent_ink: Rgb::from_hex(0x688FF8),
            user_msg_bg: Rgb::from_hex(0x252630),
            user_msg_fg: Rgb::from_hex(0xFFED8A),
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
