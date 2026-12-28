//! Exhaustive UI-tree registry for Desktop GPUI, built-in TUI, and local React 19 Web.
//!
//! Enforced at two layers:
//! 1. L0 (`src/test/e2e-ui-tree-contract.test.mjs`): verifies `WEB_ROUTES`, `DESKTOP_SHELL_ROUTES`,
//!    `DESKTOP_SETTINGS_TABS`, and `TUI_POPUPS` stay 1:1 synchronized with source code in < 3s.
//! 2. Compile-time (under `desktop` feature): exhaustive `match` witnesses without `_` wildcards
//!    break compilation immediately whenever a new enum variant is added without E2E registration.

pub const DESKTOP_SHELL_ROUTES: &[&str] = &[
    "Home",
    "Session",
    "Insights",
    "AllSessions",
    "Settings",
    "Login",
    "Account",
];

pub const DESKTOP_SESSION_SUBVIEWS: &[&str] = &["Chat", "Tree", "Export"];

pub const DESKTOP_SETTINGS_TABS: &[&str] = &[
    "General",
    "Providers",
    "Preferences",
    "Tools",
    "Capture",
    "Voice",
    "Shortcuts",
];

pub const DESKTOP_MODALS: &[&str] = &[
    "command_palette",
    "quick_open_palette",
    "model_picker",
    "rename_session_modal",
    "sidebar_session_menu",
    "topbar_more_menu",
    "recent_exports_drawer",
    "missing_key_dialog",
    "missing_voice_pack_dialog",
    "web_switch_confirm",
    "update_dialog",
    "exit_confirm_dialog",
];

pub const TOOL_CARD_CATEGORIES: &[&str] = &[
    "generic_and_group",
    "sys_overview",
    "web_search",
    "codemode",
    "runbook",
    "bitlocker",
];

pub const TUI_POPUPS: &[&str] = &[
    "SlashCompletion",
    "FileCompletion",
    "ResumeSession",
    "SelectModel",
    "SelectThinking",
    "LogoutProvider",
    "RenameSession",
    "ConfirmOutboxDestructive",
];

pub const TUI_SPECIAL_SURFACES: &[&str] = &[
    "branding_header_three_tiers",
    "conversation_half_row_scroll",
    "scroll_to_bottom_badge",
    "multiline_ime_editor",
    "status_bar_seven_thinking_levels",
    "bottom_tree_panel_and_modal",
    "native_runbook_block",
    "inline_bitlocker_secret_input",
];

/// Canonical routes matching `src/web/frontend/app/routes.ts`.
pub const WEB_ROUTES: &[&str] = &[
    "/",
    "/_export",
    "/account",
    "/insights",
    "/login",
    "/s/:sessionId",
    "/s/:sessionId/export",
    "/s/:sessionId/tree",
    "/sessions",
    "/settings",
    "/settings/add",
    "/settings/capture",
    "/settings/custom",
    "/settings/general",
    "/settings/models",
    "/settings/provider",
    "/settings/shortcuts",
    "/settings/tools",
    "/settings/voice",
];

#[cfg(feature = "desktop")]
pub fn desktop_route_key(route: cst_desktop::shell::sidebar::ShellRoute) -> &'static str {
    use cst_desktop::shell::sidebar::ShellRoute;
    match route {
        ShellRoute::Home => "Home",
        ShellRoute::Session => "Session",
        ShellRoute::Insights => "Insights",
        ShellRoute::AllSessions => "AllSessions",
        ShellRoute::Settings => "Settings",
        ShellRoute::Login => "Login",
        ShellRoute::Account => "Account",
    }
}

#[cfg(feature = "desktop")]
pub fn desktop_session_subview_key(subview: cst_desktop::shell::SessionSubView) -> &'static str {
    use cst_desktop::shell::SessionSubView;
    match subview {
        SessionSubView::Chat => "Chat",
        SessionSubView::Tree => "Tree",
        SessionSubView::Export => "Export",
    }
}

#[cfg(feature = "desktop")]
pub fn desktop_settings_tab_key(tab: cst_desktop::settings::SettingsCategory) -> &'static str {
    use cst_desktop::settings::SettingsCategory;
    match tab {
        SettingsCategory::General => "General",
        SettingsCategory::Providers => "Providers",
        SettingsCategory::Preferences => "Preferences",
        SettingsCategory::Tools => "Tools",
        SettingsCategory::Capture => "Capture",
        SettingsCategory::Voice => "Voice",
        SettingsCategory::Shortcuts => "Shortcuts",
    }
}

#[cfg(feature = "desktop")]
pub fn tui_popup_key(popup: &cst_tui::TuiPopup) -> &'static str {
    use cst_tui::TuiPopup;
    match popup {
        TuiPopup::SlashCompletion { .. } => "SlashCompletion",
        TuiPopup::FileCompletion { .. } => "FileCompletion",
        TuiPopup::ResumeSession { .. } => "ResumeSession",
        TuiPopup::SelectModel { .. } => "SelectModel",
        TuiPopup::SelectThinking { .. } => "SelectThinking",
        TuiPopup::LogoutProvider { .. } => "LogoutProvider",
        TuiPopup::RenameSession { .. } => "RenameSession",
        TuiPopup::ConfirmOutboxDestructive { .. } => "ConfirmOutboxDestructive",
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn assert_unique(label: &str, items: &[&str]) {
        let unique: BTreeSet<&str> = items.iter().copied().collect();
        assert_eq!(unique.len(), items.len(), "{label} 存在重复登记项");
    }

    #[test]
    fn ui_tree_registries_have_no_duplicates() {
        assert_unique("DESKTOP_SHELL_ROUTES", DESKTOP_SHELL_ROUTES);
        assert_unique("DESKTOP_SESSION_SUBVIEWS", DESKTOP_SESSION_SUBVIEWS);
        assert_unique("DESKTOP_SETTINGS_TABS", DESKTOP_SETTINGS_TABS);
        assert_unique("DESKTOP_MODALS", DESKTOP_MODALS);
        assert_unique("TOOL_CARD_CATEGORIES", TOOL_CARD_CATEGORIES);
        assert_unique("TUI_POPUPS", TUI_POPUPS);
        assert_unique("TUI_SPECIAL_SURFACES", TUI_SPECIAL_SURFACES);
        assert_unique("WEB_ROUTES", WEB_ROUTES);
    }
}
