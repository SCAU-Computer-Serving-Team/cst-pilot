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

/// Semantic color palette strictly aligned with `cst-pilot-desktop.pen` (`LKIQI` / `AyvAS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TuiPalette {
    pub mode: ResolvedTuiTheme,
    pub bg_workspace: Rgb,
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
    pub status_success: Rgb,
    pub status_warning: Rgb,
    pub status_danger: Rgb,
}

impl TuiPalette {
    pub const fn light() -> Self {
        Self {
            mode: ResolvedTuiTheme::Light,
            bg_workspace: Rgb::from_hex(0xFFFFFF),
            bg_surface: Rgb::from_hex(0xF4F4F5),
            bg_hover: Rgb::from_hex(0xECECEF),
            bg_selection: Rgb::from_hex(0xDBEAFE),
            border_subtle: Rgb::from_hex(0xE6E6EA),
            border_strong: Rgb::from_hex(0xCFCFD6),
            text_primary: Rgb::from_hex(0x141416),
            text_secondary: Rgb::from_hex(0x52525B),
            text_muted: Rgb::from_hex(0x71717A),
            text_on_accent: Rgb::from_hex(0xFFFFFF),
            accent_solid: Rgb::from_hex(0x1D4ED8),
            accent_ink: Rgb::from_hex(0x1D4ED8),
            status_success: Rgb::from_hex(0x15803D),
            status_warning: Rgb::from_hex(0xB45309),
            status_danger: Rgb::from_hex(0xDC2626),
        }
    }

    pub const fn dark() -> Self {
        Self {
            mode: ResolvedTuiTheme::Dark,
            bg_workspace: Rgb::from_hex(0x0D0D0F),
            bg_surface: Rgb::from_hex(0x1A1B1F),
            bg_hover: Rgb::from_hex(0x25272D),
            bg_selection: Rgb::from_hex(0x1E3A5F),
            border_subtle: Rgb::from_hex(0x27282E),
            border_strong: Rgb::from_hex(0x3B3D47),
            text_primary: Rgb::from_hex(0xEDEDEF),
            text_secondary: Rgb::from_hex(0xA1A1AA),
            text_muted: Rgb::from_hex(0x71717A),
            text_on_accent: Rgb::from_hex(0x0D0D0F),
            accent_solid: Rgb::from_hex(0x3B82F6),
            accent_ink: Rgb::from_hex(0x60A5FA),
            status_success: Rgb::from_hex(0x22C55E),
            status_warning: Rgb::from_hex(0xF59E0B),
            status_danger: Rgb::from_hex(0xEF4444),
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
}
