use super::{DesktopHarness, UI};
use cst_client::{DraftKey, ThemeModeDto};
use cst_e2e::mock_llm::MockTurn;
use gpui::EntityInputHandler;
use gpui_kit::TestAppContext;
use serde_json::Value;
use std::fs;

fn tui_text(app: &DesktopHarness, cx: &mut TestAppContext) -> String {
    app.frame(cx, |_, cx| {
        app.shell
            .read(cx)
            .tui_view()
            .read(cx)
            .rendered_plain_lines()
            .join("\n")
    })
}

fn tui_input(app: &mut DesktopHarness, cx: &mut TestAppContext, text: &str) {
    app.press(cx, "ctrl-a");
    app.frame(cx, |win, cx| {
        app.shell.read(cx).tui_view().clone().update(cx, |tui, cx| {
            EntityInputHandler::replace_text_in_range(tui, None, text, win, cx);
        });
    });
}

pub(super) fn command(app: &mut DesktopHarness, cx: &mut TestAppContext, text: &str) {
    app.record_step(format!("tui_command:{text}"));
    tui_input(app, cx, text);
    app.press(cx, "enter");
}

#[gpui_kit::test]
async fn tui_resize_and_local_settings_persist_separately(cx: &mut TestAppContext) {
    let mut app = DesktopHarness::launch(cx, "tui_resize_and_config").unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        app.set_draft(cx, "未发送的共用草稿");
        app.click(cx, "topbar-view-tui-btn");
        app.wait_for_element(cx, "tui-editor-region", UI).await;
        let grid = |app: &DesktopHarness, cx: &mut TestAppContext| {
            app.frame(cx, |_, cx| {
                app.shell.read(cx).tui_view().read(cx).grid_dimensions()
            })
        };
        let wide = grid(app, cx);
        assert!(tui_text(app, cx).contains("未发送的共用草稿"));
        app.resize(cx, 825.0, 635.0);
        let medium = grid(app, cx);
        assert!(
            medium.0 < wide.0 && medium.1 < wide.1,
            "{wide:?} -> {medium:?}"
        );
        app.resize(cx, 415.0, 570.0);
        let narrow = grid(app, cx);
        assert!(
            narrow.0 < medium.0 && narrow.1 < medium.1,
            "{medium:?} -> {narrow:?}"
        );
        let branding = tui_text(app, cx);
        assert!(branding.contains("cst-pilot"), "{branding}");
        assert!(!branding.contains('█'), "{branding}");

        app.resize(cx, 1280.0, 820.0);
        let client = app.client.clone();
        let desktop_theme = client.snapshot().desktop_settings.theme;
        command(app, cx, "/theme light");
        app.wait_for(cx, UI, |_, _| {
            client.snapshot().tui_settings.theme == ThemeModeDto::Light
        })
        .await;
        command(app, cx, "/font 19");
        app.wait_for(cx, UI, |_, _| {
            client.snapshot().tui_settings.font_size == 19
        })
        .await;
        let value: Value = serde_json::from_slice(
            &fs::read(app.backend.fixture.config_dir().join("tui.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(value["theme"], "light");
        assert_eq!(value["fontSize"], 19);
        assert_eq!(client.snapshot().desktop_settings.theme, desktop_theme);
        assert!(grid(app, cx).0 < wide.0);
    })
    .await;
}

#[gpui_kit::test]
async fn tui_command_overlays_render_against_real_session_and_model_catalog(
    cx: &mut TestAppContext,
) {
    let mut app = DesktopHarness::launch(cx, "tui_command_overlays").unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        app.enqueue_llm_turn(MockTurn::text("终端会话已建立"));
        app.send_prompt(cx, "准备测试终端").await;
        let id = app.wait_for_assistant_text(cx, "终端会话已建立", UI).await;
        app.click(cx, "topbar-view-tui-btn");
        app.wait_for_element(cx, "tui-editor-region", UI).await;

        for (typed, title) in [("/", "Tab / Enter 确认"), ("@VERSION", "VERSION")] {
            tui_input(app, cx, typed);
            app.wait_for(cx, UI, |_, cx| {
                app.shell
                    .read(cx)
                    .tui_view()
                    .read(cx)
                    .rendered_plain_lines()
                    .iter()
                    .any(|line| line.contains(title) && !line.contains("@VERSION"))
            })
            .await;
            app.press(cx, "escape");
        }
        for (cmd, title) in [
            ("/resume", "切换历史会话"),
            ("/model", "选择当前会话模型"),
            ("/thinking", "选择思考强度"),
            ("/logout", "选择要退出的服务商"),
            ("/name", "重命名当前会话"),
        ] {
            command(app, cx, cmd);
            app.wait_for(cx, UI, |_, cx| {
                app.shell
                    .read(cx)
                    .tui_view()
                    .read(cx)
                    .rendered_plain_lines()
                    .iter()
                    .any(|line| line.contains(title))
            })
            .await;
            if cmd == "/thinking" {
                let lines = tui_text(app, cx);
                let rendered: Vec<_> = cst_tui::commands::ALL_THINKING_LEVELS
                    .into_iter()
                    .filter(|level| {
                        lines.lines().any(|line| {
                            line.starts_with('│')
                                && line.split_whitespace().any(|word| word == *level)
                                && !line.contains(" · ")
                        })
                    })
                    .collect();
                assert_eq!(rendered, ["off", "low", "high", "max"]);
            }
            if cmd == "/logout" {
                app.press(cx, "enter");
                assert!(tui_text(app, cx).contains("确认退出服务商"));
                app.press(cx, "escape");
            }
            app.press(cx, "escape");
        }
        command(app, cx, "/tree");
        app.wait_for(cx, UI, |_, cx| {
            app.shell
                .read(cx)
                .tui_view()
                .read(cx)
                .rendered_plain_lines()
                .iter()
                .any(|line| line.contains("分支树"))
        })
        .await;
        app.press(cx, "escape");
        assert_eq!(app.active_session_id(), id);
        assert_eq!(app.mock_llm().request_count(), 1);
        assert!(app.client.with_workspace(|ws| {
            ws.draft(&DraftKey::Session(id))
                .is_none_or(|d| d.text.is_empty())
        }));
    })
    .await;
}
