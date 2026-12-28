use cst_desktop::settings::SettingsCategory;
use cst_desktop::shell::SessionSubView;
use cst_desktop::shell::sidebar::ShellRoute;
use cst_e2e::ui_tree::{
    DESKTOP_SESSION_SUBVIEWS, DESKTOP_SETTINGS_TABS, DESKTOP_SHELL_ROUTES, TUI_POPUPS,
    desktop_route_key, desktop_session_subview_key, desktop_settings_tab_key, tui_popup_key,
};
use cst_tui::TuiPopup;

#[test]
fn desktop_and_tui_ui_tree_exhaustive_witnesses_match_registry() {
    for route in [
        ShellRoute::Home,
        ShellRoute::Session,
        ShellRoute::Insights,
        ShellRoute::AllSessions,
        ShellRoute::Settings,
        ShellRoute::Login,
        ShellRoute::Account,
    ] {
        assert!(DESKTOP_SHELL_ROUTES.contains(&desktop_route_key(route)));
    }
    for subview in [
        SessionSubView::Chat,
        SessionSubView::Tree,
        SessionSubView::Export,
    ] {
        assert!(DESKTOP_SESSION_SUBVIEWS.contains(&desktop_session_subview_key(subview)));
    }
    for tab in SettingsCategory::ALL {
        assert!(DESKTOP_SETTINGS_TABS.contains(&desktop_settings_tab_key(tab)));
    }
    let sample_popups = [
        TuiPopup::SlashCompletion {
            replace_start: 0,
            replace_end: 1,
            items: Vec::new(),
            selected: 0,
        },
        TuiPopup::FileCompletion {
            request_id: 1,
            replace_start: 0,
            replace_end: 1,
            query: String::new(),
            items: Vec::new(),
            selected: 0,
        },
        TuiPopup::ResumeSession {
            query: String::new(),
            items: Vec::new(),
            selected: 0,
        },
        TuiPopup::SelectModel {
            query: String::new(),
            items: Vec::new(),
            selected: 0,
        },
        TuiPopup::SelectThinking {
            levels: Vec::new(),
            selected: 0,
        },
        TuiPopup::LogoutProvider {
            items: Vec::new(),
            selected: 0,
            confirming: None,
        },
        TuiPopup::RenameSession {
            draft_title: String::new(),
        },
        TuiPopup::ConfirmOutboxDestructive {
            session_id: None,
            client_message_id: String::new(),
            is_edit: false,
            expected_draft_revision: None,
            message: String::new(),
        },
    ];
    for popup in &sample_popups {
        assert!(TUI_POPUPS.contains(&tui_popup_key(popup)));
    }
}
