use super::{DesktopHarness, UI};
use cst_client::{ChannelModeDto, DraftKey};
use cst_desktop::shell::sidebar::ShellRoute;
use cst_e2e::fixture::KitFixture;
use cst_e2e::mock_llm::MockTurn;
use cst_e2e::server_harness::ServerHarnessOptions;
use gpui::AppContext as _;
use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt;
use std::time::Duration;

#[gpui_kit::test]
async fn sidebar_breakpoint_drawer_and_manual_override(cx: &mut TestAppContext) {
    let mut app = DesktopHarness::launch(cx, "desktop_sidebar_breakpoint").unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        app.wait_for_element(cx, "sidebar-l081m1", UI).await;
        app.resize(cx, 1119.0, 700.0);
        app.wait_for_element(cx, "topbar-mklbe", UI).await;
        app.click(cx, "topbar-recent-drawer-btn");
        app.wait_for_element(cx, "recent-sessions-drawer", UI).await;
        app.press(cx, "escape");
        app.frame(cx, |window, _| {
            assert!(window.try_find("recent-sessions-drawer").is_none());
            assert_eq!(
                window.find("topbar-recent-drawer-btn").focused(),
                Some(true)
            );
        });

        app.press(cx, "ctrl-b");
        app.wait_for_element(cx, "sidebar-l081m1", UI).await;
        for width in [1100.0, 1108.0, 1120.0] {
            app.resize(cx, width, 700.0);
            app.wait_for_element(cx, "sidebar-l081m1", UI).await;
        }
        app.press(cx, "ctrl-b");
        app.resize(cx, 1280.0, 820.0);
        app.wait_for_element(cx, "topbar-mklbe", UI).await;
        let client = app.client.clone();
        app.wait_for(cx, UI, |_, _| {
            client.snapshot().desktop_settings.sidebar_collapsed
        })
        .await;
    })
    .await;
}

#[gpui_kit::test]
async fn window_modals_channel_lock_and_cancel_exit_preserve_draft(cx: &mut TestAppContext) {
    let static_assets = KitFixture::new("desktop_web_handoff_static").unwrap();
    std::fs::write(
        static_assets.root().join("index.html"),
        "<!doctype html><title>E2E</title>",
    )
    .unwrap();
    let mut app = DesktopHarness::launch_with_options(
        cx,
        "desktop_window_modals",
        ServerHarnessOptions {
            custom_static_dir: Some(static_assets.root().to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        for shortcut in ["ctrl-p", "ctrl-o"] {
            app.press(cx, shortcut);
            app.wait_for_element(cx, "command-palette-modal-i70mz", UI)
                .await;
            app.press(cx, "escape");
        }
        app.press(cx, "alt-m");
        app.wait_for_element(cx, "composer-model-picker-d8zzg", UI)
            .await;
        app.press(cx, "escape");

        app.set_draft(cx, "切换时保留草稿");
        assert!(app.client.check_web_switch().requires_confirmation());
        app.click(cx, "topbar-open-web-btn");
        app.wait_for_element(cx, "web-switch-cancel-btn", UI).await;
        app.click(cx, "web-switch-cancel-btn");

        // Use the real HTTP action instead of the desktop action that launches a browser.
        app.rt().block_on(app.client.open_web()).unwrap();
        app.wait_for_element(cx, "web-active-card-wo6nq", UI).await;
        assert_eq!(
            app.client.snapshot().channel_mode,
            ChannelModeDto::WebActive
        );
        app.click(cx, "web-active-switch-back-btn");
        let client = app.client.clone();
        app.wait_for(cx, UI, |win, _| {
            client.snapshot().channel_mode == ChannelModeDto::AppActive
                && win.try_find("web-active-card-wo6nq").is_none()
        })
        .await;

        app.frame(cx, |win, cx| {
            app.shell
                .update(cx, |shell, cx| shell.open_update_dialog(win, cx))
        });
        app.wait_for_element(cx, "update-available-dialog-kom7j", UI)
            .await;
        app.press(cx, "escape");
        app.frame(cx, |win, cx| {
            app.shell
                .update(cx, |shell, cx| shell.request_close_flow(win, cx))
        });
        app.wait_for_element(cx, "exit-dialog-cancel-btn", UI).await;
        app.click(cx, "exit-dialog-cancel-btn");
        assert_eq!(
            app.client
                .with_workspace(|ws| ws.draft(&DraftKey::NewSession).unwrap().text.clone()),
            "切换时保留草稿"
        );
    })
    .await;
}

#[gpui_kit::test]
async fn missing_key_settings_login_and_account_render_without_credentials(
    cx: &mut TestAppContext,
) {
    let mut app = DesktopHarness::launch_with_options(
        cx,
        "desktop_unconfigured",
        ServerHarnessOptions {
            configure_mock_llm: false,
            ..Default::default()
        },
    )
    .unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        let snapshot = app.client.snapshot();
        let ready: Vec<_> = snapshot
            .models
            .as_ref()
            .unwrap()
            .catalog
            .iter()
            .filter(|model| model.credential_ready)
            .map(|model| model.provider.as_str())
            .collect();
        assert!(
            ready.is_empty(),
            "unexpected configured providers: {ready:?}"
        );
        app.wait_for_element(cx, "missing-key-configure-btn", UI)
            .await;
        app.click(cx, "missing-key-configure-btn");
        app.wait_for_element(cx, "settings-providers-tab", UI).await;
        for (route, id) in [
            (ShellRoute::Login, "login-view-tm7yq"),
            (ShellRoute::Account, "account-view"),
        ] {
            app.frame(cx, |_, cx| {
                app.shell.update(cx, |shell, cx| shell.set_route(route, cx))
            });
            app.wait_for_element(cx, id, UI).await;
        }
        assert!(app.backend.fixture.session_jsonl_files().is_empty());
    })
    .await;
}

#[gpui_kit::test]
async fn session_sidebar_rename_tree_and_batch_selection(cx: &mut TestAppContext) {
    let mut app = DesktopHarness::launch(cx, "desktop_session_navigation").unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        app.enqueue_llm_turn(MockTurn::text("测试会话已建立"));
        app.send_prompt(cx, "请检查队列").await;
        let id = app.wait_for_assistant_text(cx, "测试会话已建立", UI).await;
        let menu = format!("sidebar-row-menu-btn-{id}");
        app.wait_for_element(cx, &menu, UI).await;
        app.click(cx, &menu);
        app.wait_for_element(cx, "sidebar-ctx-manage", UI).await;
        app.click(cx, "sidebar-ctx-rename");
        app.wait_for_element(cx, "rename-session-confirm-btn", UI)
            .await;
        app.frame(cx, |win, cx| {
            win.press("ctrl-a", cx);
            win.input("系统状态巡检", cx);
        });
        app.click(cx, "rename-session-confirm-btn");
        let client = app.client.clone();
        app.wait_for(cx, UI, |_, _| {
            client
                .snapshot()
                .sessions
                .iter()
                .any(|s| s.id == id && s.title == "系统状态巡检")
        })
        .await;

        app.press(cx, "ctrl-b");
        app.click(cx, "session-header-more-btn");
        app.wait_for_element(cx, "session-header-more-menu", UI)
            .await;
        app.click(cx, "session-header-tree-btn");
        app.wait_for_element(cx, "branch-tree-view", UI).await;
        app.click(cx, "tree-filter-dropdown-btn");
        app.wait_for_element(cx, "tree-filter-dropdown-menu", UI)
            .await;
        app.click(cx, "tree-filter-UserOnly");
        app.press(cx, "escape");
        app.click(cx, "topbar-expand-sidebar-btn");
        app.click(cx, "sidebar-new-session-btn");
        app.wait_for_element(cx, "workspace-home-view", UI).await;
        app.click(cx, "sidebar-all-sessions-btn");
        app.wait_for_element(cx, "all-sessions-view", UI).await;
        app.wait_for_element(cx, &format!("all-sessions-row-{id}"), UI)
            .await;
        app.click(cx, "all-sessions-manage-btn");
        app.wait_for_element(cx, "all-sessions-select-all-btn", UI)
            .await;
        app.click(cx, "all-sessions-select-all-btn");
        app.frame(cx, |win, _| {
            assert_eq!(
                win.find(gpui::SharedString::from(format!("all-sessions-row-{id}")))
                    .checked(),
                Some(true)
            );
        });
        app.wait_for_element(cx, "all-sessions-batch-delete-btn", UI)
            .await;
        app.press(cx, "escape");
    })
    .await;
}

#[gpui_kit::test]
async fn welcome_and_overlapping_hover_notices(cx: &mut TestAppContext) {
    let mut app = DesktopHarness::launch(cx, "desktop_notice_hover").unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        // Bottom-right gear button opens the desktop settings/account popover menu (matching Web),
        // and clicking "设置" navigates away from Home (marking welcomeStagger as done).
        cx.update_window(app.window, |_, window, cx| {
            window.click("sidebar-settings-btn", cx);
            assert!(window.find("account-popover-menu").visible());
            assert!(window.find("account-menu-feedback-btn").visible());
            window.click("account-menu-settings-btn", cx);
            assert!(window.find("settings-view-vpwaf").visible());
            window.click("sidebar-new-session-btn", cx);
            assert!(window.find("workspace-home-view").visible());
        })
        .unwrap();
        cx.update(|cx| {
            assert!(app.shell.read(cx).workbench_welcome_stagger_done(cx));
        });

        // Banner hover pauses 2600ms auto-dismiss and unhover completes countdown
        app.shell.update(cx, |this, cx| {
            this.show_top_notice("已自动保存配置", cx);
        });
        cx.update_window(app.window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("top-notice-banner").visible());
            window.hover("top-notice-banner", cx);
        })
        .unwrap();

        cx.executor().advance_clock(Duration::from_millis(3200));
        cx.executor().run_until_parked();
        cx.update_window(app.window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("top-notice-banner").is_some(),
                "hovered banner must pause auto-dismiss"
            );
            window.hover("topbar-gels8", cx);
        })
        .unwrap();

        cx.executor().advance_clock(Duration::from_millis(2800));
        cx.executor().run_until_parked();
        cx.update_window(app.window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("top-notice-banner").is_none(),
                "unhovered banner must auto-dismiss after remaining duration"
            );
        })
        .unwrap();

        // A notice unmounted under the pointer does not receive a hover-leave.
        // It must not get stuck paused when a higher-priority error replaces it.
        app.shell
            .update(cx, |this, cx| this.show_top_notice("后台操作已完成", cx));
        cx.update_window(app.window, |_, window, cx| {
            window.render_frame(cx);
            window.hover("top-notice-banner", cx);
        })
        .unwrap();
        app.shell
            .update(cx, |this, cx| this.show_workspace_error("未能保存设置", cx));
        cx.update_window(app.window, |_, window, cx| {
            window.hover("topbar-gels8", cx);
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_millis(2700));
        cx.executor().run_until_parked();
        cx.update_window(app.window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("workspace-top-error-bar").is_none());
            assert!(window.try_find("top-notice-banner").is_none());
        })
        .unwrap();
    })
    .await;
}

#[gpui_kit::test]
async fn sidebar_searches_pinyin_and_content_then_forks_active_session(cx: &mut TestAppContext) {
    let mut app = DesktopHarness::launch(cx, "desktop_search_and_fork").unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        app.enqueue_llm_turn(MockTurn::text("识别磁盘用量异常"));
        app.send_prompt(cx, "系统巡检").await;
        let id = app
            .wait_for_assistant_text(cx, "识别磁盘用量异常", UI)
            .await;
        let search = |app: &DesktopHarness, cx: &mut TestAppContext, query: &str| {
            app.frame(cx, |win, cx| {
                let field = app.shell.read(cx).sidebar_search_input().clone();
                field.update(cx, |state, cx| state.focus(win, cx));
                win.press("ctrl-a", cx);
                win.input(query, cx);
            });
        };
        search(app, cx, "xtxj");
        app.wait_for_element(cx, &format!("sidebar-search-title-{id}"), UI)
            .await;
        search(app, cx, "磁盘用量异常");
        app.wait_for_element(cx, &format!("sidebar-search-content-{id}"), UI)
            .await;
        app.click(cx, "sidebar-search-clear-btn");
        app.click(cx, "topbar-view-tui-btn");
        app.wait_for_element(cx, "tui-editor-region", UI).await;
        super::tui::command(app, cx, "/fork");
        let client = app.client.clone();
        app.wait_for(cx, UI, |_, _| {
            client.snapshot().sessions.len() == 2
                && client
                    .with_workspace(|ws| ws.active_session_id().is_some_and(|active| active != id))
        })
        .await;
        assert_eq!(app.mock_llm().request_count(), 1);
    })
    .await;
}

#[gpui_kit::test]
async fn batch_deletes_new_sessions_without_model_requests(cx: &mut TestAppContext) {
    let mut app = DesktopHarness::launch(cx, "desktop_batch_delete").unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        let client = app.client.clone();
        let http =
            cst_client::AppHttpClient::new(app.backend.port(), app.backend.app_token()).unwrap();
        let (id, second) = app.rt().block_on(async {
            let first = http
                .create_session(
                    "batch-fixture-a",
                    Some("deepseek"),
                    Some("deepseek-flash"),
                    None,
                )
                .await
                .unwrap();
            let second = http
                .create_session(
                    "batch-fixture-b",
                    Some("deepseek"),
                    Some("deepseek-flash"),
                    None,
                )
                .await
                .unwrap();
            (first, second)
        });
        app.wait_for(cx, UI, |_, _| client.snapshot().sessions.len() == 2)
            .await;
        app.wait_for_element(cx, "workspace-home-view", UI).await;
        app.click(cx, "sidebar-all-sessions-btn");
        app.wait_for_element(cx, "all-sessions-view", UI).await;
        app.wait_for_element(cx, &format!("all-sessions-row-{id}"), UI)
            .await;
        app.wait_for_element(cx, &format!("all-sessions-row-{second}"), UI)
            .await;
        app.click(cx, "all-sessions-manage-btn");
        app.wait_for_element(cx, "all-sessions-select-all-btn", UI)
            .await;
        app.click(cx, "all-sessions-select-all-btn");
        app.frame(cx, |win, _| {
            assert_eq!(
                win.find(gpui::SharedString::from(format!("all-sessions-row-{id}")))
                    .checked(),
                Some(true)
            );
        });
        app.wait_for_element(cx, "all-sessions-batch-delete-btn", UI)
            .await;
        app.click(cx, "all-sessions-batch-delete-btn");
        app.wait_for_element(cx, "all-sessions-confirm-batch-delete-btn", UI)
            .await;
        app.click(cx, "all-sessions-confirm-batch-delete-btn");
        app.wait_for(cx, UI, |_, cx| {
            !app.shell
                .read(cx)
                .all_sessions_view()
                .read(cx)
                .is_batch_mode()
        })
        .await;
        app.wait_for(cx, UI, |_, _| client.snapshot().sessions.is_empty())
            .await;
        assert_eq!(app.mock_llm().request_count(), 0);
    })
    .await;
}

#[gpui_kit::test]
async fn auto_naming_and_manage_mode_alignment(cx: &mut TestAppContext) {
    use cst_server::aux_llm::{AuxLlmError, AuxLlmExecutor, AuxLlmRequest};
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    struct ScriptedTitleExecutor(Mutex<VecDeque<Result<String, AuxLlmError>>>);

    impl AuxLlmExecutor for ScriptedTitleExecutor {
        fn complete<'a>(
            &'a self,
            _model: &'a pi_ai::Model,
            _req: AuxLlmRequest<'a>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<String, AuxLlmError>> + Send + 'a>,
        > {
            let next = self
                .0
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Ok("兜底标题".to_owned()));
            Box::pin(async move { next })
        }
    }

    let executor = Arc::new(ScriptedTitleExecutor(Mutex::new(VecDeque::from([
        Ok("排查系统盘空间".to_owned()),
        Ok("重命名系统盘排查".to_owned()),
        Err(AuxLlmError::provider("simulated failure")),
    ]))));
    let mut app = DesktopHarness::launch_with_options(
        cx,
        "desktop_auto_naming",
        ServerHarnessOptions {
            auto_title_executor: Some(executor),
            ..Default::default()
        },
    )
    .unwrap();

    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        let client = app.client.clone();

        // 1. First normal turn triggers automatic naming
        app.enqueue_llm_turn(MockTurn::text("已检查 C 盘空间，临时文件占用了 18GB。"));
        app.send_prompt(cx, "帮我看下 C 盘怎么快满了").await;
        let sid = app
            .wait_for_assistant_text(cx, "已检查 C 盘空间，临时文件占用了 18GB。", UI)
            .await;
        app.wait_for(cx, UI, |_, _| {
            client
                .snapshot()
                .sessions
                .iter()
                .any(|s| s.id == sid && s.title == "排查系统盘空间")
        })
        .await;

        // 2. Ctrl+P inside session -> AI 重命名 updates title
        app.press(cx, "ctrl-p");
        app.wait_for_element(cx, "command-palette-modal-i70mz", UI)
            .await;
        app.click(cx, "command-palette-item-4");
        app.wait_for(cx, UI, |_, _| {
            client
                .snapshot()
                .sessions
                .iter()
                .any(|s| s.id == sid && s.title == "重命名系统盘排查")
        })
        .await;

        // 3. Second manual AI 重命名 fails -> non-blocking X2gAh top error bubble appears (no modal)
        app.press(cx, "ctrl-p");
        app.wait_for_element(cx, "command-palette-modal-i70mz", UI)
            .await;
        app.click(cx, "command-palette-item-4");
        app.wait_for(cx, UI, |win, _| {
            win.try_find("title-failure-dialog-k3x72").is_none()
                && win.try_find("workspace-top-error-bar").is_some_and(|el| {
                    el.label().is_some_and(|label| {
                        label.contains("AI 重命名失败") && label.contains("重命名系统盘排查")
                    })
                })
        })
        .await;

        // 4. All Sessions manage mode keeps 0px vertical shift and puts 完成 right of 删除
        app.click(cx, "sidebar-all-sessions-btn");
        app.wait_for_element(cx, "all-sessions-view", UI).await;
        let row_id = gpui::SharedString::from(format!("all-sessions-row-{sid}"));
        app.wait_for_element(cx, &format!("all-sessions-row-{sid}"), UI)
            .await;
        let mut before_y = 0.0f32;
        app.frame(cx, |win, _| {
            before_y = f32::from(win.find(row_id.clone()).bounds().origin.y);
        });
        app.click(cx, "all-sessions-manage-btn");
        app.wait_for_element(cx, "all-sessions-done-btn", UI).await;
        app.frame(cx, |win, _| {
            let after_y = f32::from(win.find(row_id.clone()).bounds().origin.y);
            assert!(
                (after_y - before_y).abs() < 0.5,
                "All Sessions manage mode must keep 0px vertical shift: before={before_y}, after={after_y}"
            );
            let del_x = f32::from(win.find("all-sessions-batch-delete-btn").bounds().origin.x);
            let done_x = f32::from(win.find("all-sessions-done-btn").bounds().origin.x);
            assert!(
                done_x > del_x,
                "完成 must be to the right of 删除: del_x={del_x}, done_x={done_x}"
            );
        });
        app.click(cx, "all-sessions-done-btn");
        app.wait_for_element(cx, "all-sessions-manage-btn", UI)
            .await;

        // 5. Settings -> 常规 shows 自动命名模型 row, opens popover, and Esc dismisses it cleanly
        app.click(cx, "sidebar-settings-btn");
        app.wait_for_element(cx, "account-menu-settings-btn", UI)
            .await;
        app.click(cx, "account-menu-settings-btn");
        app.wait_for_element(cx, "settings-auto-naming-row-jsadc", UI)
            .await;
        app.wait_for(cx, UI, |win, _| {
            win.try_find("settings-auto-naming-model-trigger")
                .is_some_and(|el| el.label().is_some_and(|l| l.contains("跟随默认")))
        })
        .await;
        app.click(cx, "settings-auto-naming-model-trigger");
        app.wait_for_element(cx, "settings-auto-naming-popover", UI)
            .await;
        app.press(cx, "escape");
        app.wait_for(cx, UI, |win, _| {
            win.try_find("settings-auto-naming-popover").is_none()
        })
        .await;
    })
    .await;
}
