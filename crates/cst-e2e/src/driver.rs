//! Surface-agnostic E2E driver contracts and capability declarations across Desktop, TUI, and Web.
//!
//! Shared user-mental-model journeys (J1-J7) depend on these semantic types rather than CSS classes,
//! pixel coordinates, or raw GPUI widgets so visual refactors do not cause false E2E failures.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceKind {
    Desktop,
    Tui,
    Web,
}

impl SurfaceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Tui => "tui",
            Self::Web => "web",
        }
    }
}

/// Explicit surface capability matrix so cross-surface journeys never silently skip an unsupported feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceCapabilities {
    pub surface: SurfaceKind,
    pub supports_settings_tabs: bool,
    pub supports_command_palette: bool,
    pub supports_inline_bitlocker: bool,
    pub supports_runbook_inline_confirm: bool,
    pub supports_shared_worker_multitab: bool,
    pub supports_narrow_viewport_drawer: bool,
    pub supports_tui_local_theme_font: bool,
}

impl SurfaceCapabilities {
    pub const DESKTOP: Self = Self {
        surface: SurfaceKind::Desktop,
        supports_settings_tabs: true,
        supports_command_palette: true,
        supports_inline_bitlocker: true,
        supports_runbook_inline_confirm: true,
        supports_shared_worker_multitab: false,
        supports_narrow_viewport_drawer: true,
        supports_tui_local_theme_font: false,
    };

    pub const TUI: Self = Self {
        surface: SurfaceKind::Tui,
        supports_settings_tabs: false,
        supports_command_palette: false,
        supports_inline_bitlocker: true,
        supports_runbook_inline_confirm: false,
        supports_shared_worker_multitab: false,
        supports_narrow_viewport_drawer: false,
        supports_tui_local_theme_font: true,
    };

    pub const WEB: Self = Self {
        surface: SurfaceKind::Web,
        supports_settings_tabs: true,
        supports_command_palette: true,
        supports_inline_bitlocker: true,
        supports_runbook_inline_confirm: true,
        supports_shared_worker_multitab: true,
        supports_narrow_viewport_drawer: true,
        supports_tui_local_theme_font: false,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    Approve,
    Cancel,
    Reject,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCardSummary {
    pub tool_name: String,
    pub status: String,
    pub detail: String,
}

/// Pruned, machine-readable snapshot of the currently visible UI tree for assertions and `FailureBundle`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UiSnapshot {
    pub surface: String,
    pub route: String,
    pub active_session_id: Option<String>,
    pub visible_nodes: Vec<String>,
    pub active_modals: Vec<String>,
    pub visible_texts: Vec<String>,
    pub console_errors: Vec<String>,
}

impl UiSnapshot {
    pub fn has_node(&self, id: &str) -> bool {
        self.visible_nodes.iter().any(|n| n == id)
    }

    pub fn contains_text(&self, needle: &str) -> bool {
        self.visible_texts.iter().any(|t| t.contains(needle))
    }
}

/// Minimal semantic actions shared by Desktop, TUI, and Web drivers.
pub trait SurfaceDriver {
    fn surface(&self) -> SurfaceKind;
    fn capabilities(&self) -> SurfaceCapabilities;
    fn snapshot(&self) -> UiSnapshot;
}
