//! L1 real-stack Desktop GPUI + built-in TUI E2E suite.
//!
//! Stage 1 reference journey proves:
//! 1. Zero-copy `KitFixture` + real `RunningServer` + real `KitHost` + local OpenAI-SSE `MockLlmServer`.
//! 2. Headless GPUI `AppShell` connects over real `127.0.0.1` HTTP/SSE, sends a prompt from Home,
//!    receives streamed `reasoning_content` + `content` from `deepseek-flash`, persists `.jsonl`,
//!    navigates Settings tabs, and switches seamlessly to built-in TUI in the same window.
//!
//! Stage 2 will expand this target to exhaustively cover the Desktop/TUI UI trees and J1-J7.

use std::time::Duration;

use cst_client::WorkspaceView;
use cst_desktop::settings::SettingsCategory;
use cst_desktop::shell::SessionSubView;
use cst_desktop::shell::sidebar::ShellRoute;
use cst_e2e::desktop_driver::DesktopHarness;
use cst_e2e::driver::{SurfaceDriver, SurfaceKind};
use cst_e2e::mock_llm::MockTurn;
use cst_e2e::ui_tree::{
    DESKTOP_SESSION_SUBVIEWS, DESKTOP_SETTINGS_TABS, DESKTOP_SHELL_ROUTES, TUI_POPUPS,
    desktop_route_key, desktop_session_subview_key, desktop_settings_tab_key, tui_popup_key,
};
use cst_tui::TuiPopup;
use gpui::AppContext as _;
use gpui_kit::test::TestWindowExt;

#[test]
fn desktop_and_tui_ui_tree_exhaustive_witnesses_match_registry() {
    for route in [
        ShellRoute::Home,
        ShellRoute::Session,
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

#[gpui_kit::test]
async fn reference_real_server_home_chat_settings_and_tui_handoff(
    cx: &mut gpui_kit::TestAppContext,
) {
    let mut app = DesktopHarness::launch(cx, "reference_real_server_desktop_tui")
        .expect("launch desktop harness on real RunningServer");

    app.wait_connected(cx, Duration::from_secs(5)).await;
    assert_eq!(app.surface(), SurfaceKind::Desktop);

    app.enqueue_llm_turn(MockTurn::reasoned_text(
        vec!["正在分析用户的磁盘排查诉求"],
        vec!["系统卷健康状态正常，", "无需进一步修复。"],
    ));

    // 1. Verify Home view is mounted and submit the first message.
    app.wait_for_element(cx, "workspace-home-view", Duration::from_secs(3))
        .await;
    app.send_prompt(cx, "请检查一下 C 盘状态");

    // 2. Seamless Home -> Session transition and streamed reply over real HTTP/SSE.
    app.wait_for_element(cx, "workspace-session-view", Duration::from_secs(5))
        .await;
    let session_id = app
        .wait_for_assistant_text(cx, "系统卷健康状态正常", Duration::from_secs(10))
        .await;
    assert!(!session_id.is_empty());

    // 3. Verify the real MockLlmServer received deepseek-flash with CST Pilot's real tool list.
    let llm_reqs = app.mock_llm().recorded_requests();
    assert_eq!(llm_reqs.len(), 1, "首条消息应触发且仅触发 1 次模型请求");
    assert_eq!(llm_reqs[0].model.as_deref(), Some("deepseek-flash"));
    assert!(
        llm_reqs[0].tool_names.iter().any(|t| t == "sys"),
        "真实 KitHost 应向模型注入诊断工具列表"
    );

    // 4. Verify the session persisted to isolated `data/sessions/`.
    let session_files = app.backend.fixture.session_jsonl_files();
    assert!(
        !session_files.is_empty(),
        "真实会话应落盘为隔离目录下的 .jsonl 文件"
    );

    // 5. Switch seamlessly to built-in TUI in the same window and back to GUI.
    app.switch_view(cx, WorkspaceView::Tui);
    assert_eq!(app.surface(), SurfaceKind::Tui);
    assert_eq!(
        app.client
            .with_workspace(|ws| ws.active_session_id().map(str::to_owned)),
        Some(session_id.clone()),
        "桌面切至内置 TUI 时应保持当前活跃会话"
    );

    app.switch_view(cx, WorkspaceView::Gui);
    assert_eq!(app.surface(), SurfaceKind::Desktop);

    // 6. Open Settings via real shortcut (`ctrl-,`) and verify settings tabs render.
    app.press(cx, "ctrl-,");
    app.wait_for_element(cx, "settings-view-vpwaf", Duration::from_secs(3))
        .await;
    cx.update_window(app.window, |_, win, cx| {
        win.render_frame(cx);
        for tab in SettingsCategory::ALL {
            let tab_id = gpui::SharedString::from(format!("settings-tab-{tab:?}"));
            assert!(
                win.try_find(tab_id.clone()).is_some(),
                "设置标签 {} ({}) 应可见",
                tab.label(),
                tab_id
            );
        }
    })
    .unwrap();
}
