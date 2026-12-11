use super::{DesktopHarness, UI};
use chrono::Local;
use cst_client::ThemeModeDto;
use cst_desktop::settings::SettingsCategory;
use gpui::AppContext as _;
use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

fn config(app: &DesktopHarness, file: &str) -> Value {
    let path = app.backend.fixture.config_dir().join(file);
    serde_json::from_slice(&fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())))
        .unwrap()
}

#[gpui_kit::test]
async fn settings_keyboard_tabs_and_desktop_theme_commit(cx: &mut TestAppContext) {
    let mut app = DesktopHarness::launch(cx, "desktop_settings_keyboard").unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        app.press(cx, "ctrl-,");
        for (category, node) in [
            (SettingsCategory::General, "settings-general-tab-q8tgb"),
            (SettingsCategory::Providers, "settings-providers-tab"),
            (SettingsCategory::Preferences, "settings-preferences-tab"),
            (SettingsCategory::Tools, "settings-tools-tab"),
            (SettingsCategory::Shortcuts, "settings-shortcuts-tab"),
        ] {
            app.wait_for_element(cx, node, UI).await;
            app.frame(cx, |_, cx| {
                assert_eq!(
                    app.shell.read(cx).settings_view().read(cx).category(),
                    category
                );
            });
            if category != SettingsCategory::Shortcuts {
                app.press(cx, "right");
            }
        }
        app.press(cx, "ctrl-j");
        app.press(cx, "left");
        app.wait_for_element(cx, "settings-tools-tab", UI).await;
        app.click(cx, "settings-tab-General");
        app.click(cx, "settings-theme-dark");
        let client = app.client.clone();
        app.wait_for(cx, UI, |_, _| {
            client.snapshot().desktop_settings.theme == ThemeModeDto::Dark
        })
        .await;
        assert_eq!(config(app, "desktop.json")["theme"], "dark");
        let second = app.backend.connect_app_client(app.rt().handle()).unwrap();
        app.rt().block_on(second.refresh_globals()).unwrap();
        assert_eq!(second.snapshot().desktop_settings.theme, ThemeModeDto::Dark);
        second.stop();
    })
    .await;
}

#[gpui_kit::test]
async fn built_in_provider_uses_saved_loopback_endpoint_for_probe(cx: &mut TestAppContext) {
    let mut app = DesktopHarness::launch(cx, "desktop_provider_connection").unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        app.press(cx, "ctrl-,");
        app.click(cx, "settings-tab-Providers");
        app.wait_for_element(cx, "provider-manage-btn-deepseek", UI)
            .await;
        app.click(cx, "provider-manage-btn-deepseek");
        app.wait_for_element(cx, "providers-builtin-test-key-btn", UI)
            .await;
        app.click(cx, "providers-builtin-masked-key");
        app.frame(cx, |win, cx| {
            win.input("stage2-loopback-key-123456", cx);
        });
        app.click(cx, "providers-builtin-save-key-btn");
        app.wait_for(cx, UI, |win, _| {
            win.try_find("providers-builtin-masked-key").is_some()
        })
        .await;
        assert_eq!(
            config(app, "auth.json")["deepseek"]["key"],
            "stage2-loopback-key-123456"
        );
        let endpoint = app.mock_llm().base_url();
        assert_eq!(
            config(app, "models.json")["providers"]["deepseek"]["baseUrl"],
            endpoint
        );
        let previous = app.mock_llm().model_list_request_count();
        app.click(cx, "providers-builtin-test-key-btn");
        app.wait_for(cx, UI, |_, _| {
            app.mock_llm().model_list_request_count() > previous
        })
        .await;
        app.wait_for(cx, UI, |_, _| {
            app.backend
                .recent_events(128)
                .iter()
                .any(|event| event.message.contains("提供方连接测试：通过"))
        })
        .await;
        assert_eq!(app.mock_llm().request_count(), 0);
    })
    .await;
}

#[gpui_kit::test]
async fn tool_settings_persist_and_provider_subpages_open(cx: &mut TestAppContext) {
    let mut app = DesktopHarness::launch(cx, "desktop_tool_settings").unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        app.resize(cx, 1280.0, 1024.0);
        app.press(cx, "ctrl-,");
        app.click(cx, "settings-tab-Tools");
        app.wait_for_element(cx, "tools-provider-cfg-exa", UI).await;
        for provider in ["exa", "deepseek"] {
            app.click(cx, &format!("tools-provider-cfg-{provider}"));
            app.wait_for_element(cx, "settings-tools-subpage", UI).await;
            app.click(cx, "tools-subpage-back-btn");
        }
        let shell = app.shell.clone();
        let saving = |cx: &gpui::App| {
            shell
                .read(cx)
                .settings_view()
                .read(cx)
                .tools_tab()
                .read(cx)
                .has_pending_settings_request()
        };
        app.click(cx, "tools-provider-down-exa");
        app.wait_for(cx, UI, |_, cx| {
            !saving(cx)
                && fs::read(app.backend.fixture.config_dir().join("web-search.json"))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                    .is_some_and(|value| value["providerOrder"][0] == "deepseek")
        })
        .await;
        let ranges = config(app, "web-search.json")["ssrf"]["allowRanges"]
            .as_array()
            .unwrap()
            .len();
        app.click(
            cx,
            if ranges == 0 {
                "tools-tun-on"
            } else {
                "tools-tun-off"
            },
        );
        app.wait_for(cx, UI, |_, cx| {
            !saving(cx)
                && config(app, "web-search.json")["ssrf"]["allowRanges"]
                    .as_array()
                    .is_some_and(|ranges_after| ranges_after.is_empty() != (ranges == 0))
        })
        .await;
        app.click(cx, "tools-enabled-off");
        app.wait_for(cx, UI, |_, cx| {
            !saving(cx) && config(app, "web-search.json")["enabled"] == false
        })
        .await;
        let before = app
            .rt()
            .block_on(app.client.get_codemode_settings())
            .unwrap()
            .enabled;
        app.frame(cx, |win, cx| {
            let tools = app
                .shell
                .read(cx)
                .settings_view()
                .read(cx)
                .tools_tab()
                .clone();
            tools.update(cx, |tools, cx| tools.focus_from_tabbar(win, cx));
        });
        app.press(cx, "end");
        app.wait_for(cx, UI, |_, cx| !saving(cx)).await;
        app.press(cx, "enter");
        app.wait_for(cx, UI, |_, _| {
            app.backend
                .recent_events(128)
                .iter()
                .any(|event| event.message == "PATCH /api/settings/codemode -> 200")
        })
        .await;
        assert_eq!(
            app.rt()
                .block_on(app.client.get_codemode_settings())
                .unwrap()
                .enabled,
            !before
        );
        assert_eq!(config(app, "settings.json")["codemode"]["enabled"], !before);
    })
    .await;
}

#[gpui_kit::test]
async fn general_tab_runtime_logs_row_opens_existing_date_or_logs_root_and_falls_back_to_copyable_path(
    cx: &mut TestAppContext,
) {
    let mut app = DesktopHarness::launch(cx, "desktop_runtime_logs_row").unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        let opened_targets: Arc<Mutex<Vec<PathBuf>>> = Arc::new(Mutex::new(Vec::new()));
        let force_fallback = Arc::new(AtomicBool::new(false));


        // Inject deterministic opener and hermetic `app.backend.fixture.root()` layout into SettingsView
        let targets_clone = Arc::clone(&opened_targets);
        let fallback_clone = Arc::clone(&force_fallback);
        let fixture_layout = cst_os::KitLayout::new(app.backend.fixture.root()).unwrap();
        cx.update(|cx| {
            let sv_entity = app.shell.read(cx).settings_view().clone();
            sv_entity.update(cx, |sv, _| {
                sv.set_logs_layout_override(fixture_layout.clone());
                sv.set_logs_opener(Arc::new(move |target| {
                    targets_clone.lock().unwrap().push(target.to_path_buf());
                    if fallback_clone.load(Ordering::Relaxed) {
                        Ok(cst_desktop::settings::LogsOpenOutcome::FallbackCopyPath(
                            target.to_path_buf(),
                        ))
                    } else {
                        Ok(cst_desktop::settings::LogsOpenOutcome::OpenedExplorer(
                            target.to_path_buf(),
                        ))
                    }
                }));
            });
        });

        // Verify `resolve_logs_open_target` directly on `app.backend.fixture.root()` first:
        // 1) Without today's folder, creates `data/logs` ONLY (no empty `YYYY-MM-DD`).
        let layout = cst_os::KitLayout::new(app.backend.fixture.root()).unwrap();
        fs::remove_dir_all(layout.logs_dir()).unwrap();
        let today = Local::now().format("%Y-%m-%d").to_string();
        let first_target = cst_desktop::settings::resolve_logs_open_target(&layout).unwrap();
        assert_eq!(
            first_target,
            cst_os::strip_windows_verbatim_prefix(&layout.logs_dir())
        );
        assert!(layout.logs_dir().is_dir());
        assert!(
            !layout.daily_logs_dir(&today).exists(),
            "Opening logs before any slice exists must NOT create an empty date directory"
        );

        // 2) Once today's folder exists, `resolve_logs_open_target` targets `data/logs/<YYYY-MM-DD>`.
        fs::create_dir_all(layout.daily_logs_dir(&today)).unwrap();
        let second_target = cst_desktop::settings::resolve_logs_open_target(&layout).unwrap();
        assert_eq!(
            second_target,
            cst_os::strip_windows_verbatim_prefix(&layout.daily_logs_dir(&today))
        );

        // 3) Navigate to `设置 · 常规`, traverse table-driven rows via keyboard (`Down` to row 3 = RuntimeLogs), and press `Enter`.
        cx.update_window(app.window, |_, window, cx| {
            window.press("ctrl-,", cx);
            window.render_frame(cx);
            assert!(window.try_find("settings-logs-row-lgrw8").is_some());
            assert!(window.try_find("settings-open-logs-btn").is_some());
            assert!(window.try_find("settings-logs-fallback-path").is_none());

            // Enter General content from tab bar -> row 0 (Theme), then Down x3 -> row 3 (RuntimeLogs)
            window.press("down", cx);
            window.press("down", cx);
            window.press("down", cx);
            window.press("down", cx);
        })
        .unwrap();

        cx.update(|cx| {
            assert_eq!(
                app.shell.read(cx).settings_view().read(cx).general_row_index(),
                3
            );
        });

        // Trigger normal Explorer open via Enter
        cx.update_window(app.window, |_, window, cx| {
            window.press("enter", cx);
            window.render_frame(cx);
            assert!(window.try_find("settings-logs-fallback-path").is_none());
        })
        .unwrap();
        assert_eq!(opened_targets.lock().unwrap().len(), 1);

        // 4) Switch opener to elevated/WinPE fallback mode and press Enter -> inline fallback path appears without clobbering clipboard;
        //    then press Down -> Enter on `CopyLogsPath` to copy via keyboard (`P2-02`)!
        cx.update(|cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                "preserve-existing-clipboard".into(),
            ));
        });
        force_fallback.store(true, Ordering::Relaxed);
        cx.update_window(app.window, |_, window, cx| {
            window.press("enter", cx);
            window.render_frame(cx);
            assert!(
                window.try_find("settings-logs-fallback-path").is_some(),
                "Elevated/fallback mode must surface copyable inline path row"
            );
            assert!(window.try_find("settings-copy-logs-path-btn").is_some());
        })
        .unwrap();

        cx.update(|cx| {
            let clip_before_copy = cx.read_from_clipboard().and_then(|item| item.text());
            assert_eq!(
                clip_before_copy.as_deref(),
                Some("preserve-existing-clipboard"),
                "Opening fallback row must not silently overwrite user clipboard before clicking/activating Copy"
            );
        });

        cx.update_window(app.window, |_, window, cx| {
            window.press("down", cx);
            window.press("enter", cx);
            window.render_frame(cx);
        })
        .unwrap();

        cx.update(|cx| {
            assert_eq!(
                app.shell.read(cx).settings_view().read(cx).general_row_index(),
                4
            );
            let fb = app.shell
                .read(cx)
                .settings_view()
                .read(cx)
                .logs_fallback_path()
                .map(str::to_owned);
            assert_eq!(
                fb.as_deref(),
                Some(second_target.to_string_lossy().as_ref())
            );
            let clip = cx.read_from_clipboard().and_then(|item| item.text());
            assert_eq!(clip, fb);
        });

        // 5) Continue downward to `更新通道` (`settings-update-channel-row-l7phkh`) and toggle
        //    between `正式版` (`stable`) and `测试版` (`beta`) via keyboard and pointer.
        cx.update_window(app.window, |_, window, cx| {
            assert!(window.try_find("settings-update-channel-row-l7phkh").is_some());
            assert!(window.try_find("settings-update-channel-stable").is_some());
            assert!(window.try_find("settings-update-channel-beta").is_some());
            window.press("down", cx);
            window.press("right", cx);
            window.render_frame(cx);
        })
        .unwrap();

        let client = app.client.clone();
        app.wait_for(cx, UI, |_, _| {
            client.snapshot().desktop_settings.update_channel
                == cst_client::UpdateChannelDto::Beta
        })
        .await;
        assert_eq!(config(app, "desktop.json")["updateChannel"], "beta");

        app.click(cx, "settings-update-channel-stable");
        app.wait_for(cx, UI, |_, _| {
            client.snapshot().desktop_settings.update_channel
                == cst_client::UpdateChannelDto::Stable
        })
        .await;
        assert_eq!(config(app, "desktop.json")["updateChannel"], "stable");

    }).await;
}

#[gpui_kit::test]
async fn custom_provider_changes_flow_to_settings_and_disk(cx: &mut TestAppContext) {
    let mut app = DesktopHarness::launch(cx, "desktop_custom_provider").unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        app.press(cx, "ctrl-,");
        app.click(cx, "settings-tab-Providers");
        app.click(cx, "providers-new-custom-btn");
        app.wait_for_element(cx, "providers-add-custom-row", UI)
            .await;
        app.click(cx, "providers-add-custom-row");
        app.wait_for_element(cx, "providers-inline-save-btn", UI)
            .await;
        app.click(cx, "providers-inline-cancel-btn");

        let payload = serde_json::json!({
            "id": "stage2-local", "name": "Stage 2 local model",
            "baseUrl": app.mock_llm().base_url(), "api": "openai-completions",
            "models": [{"id":"deepseek-flash", "name":"Stage 2 Flash", "contextWindow":65536,
                        "maxTokens":4096, "reasoning":false, "image":false}]
        })
        .as_object()
        .unwrap()
        .clone();
        let saved = app
            .rt()
            .block_on(app.client.save_custom_provider(
                payload,
                Some("stage2-provider-fixture-123456".to_owned().into()),
            ))
            .unwrap();
        let model_file = config(app, "models.json");
        assert_eq!(
            model_file["providers"]["stage2-local"]["baseUrl"],
            app.mock_llm().base_url()
        );
        let client = app.client.clone();
        app.wait_for(cx, UI, |_, _| {
            client
                .snapshot()
                .models
                .as_ref()
                .unwrap()
                .catalog
                .iter()
                .any(|model| model.provider == "stage2-local" && model.credential_ready)
        })
        .await;
        // The client mutation also publishes the update to an already open settings window.
        app.wait_for_element(cx, "provider-manage-btn-stage2-local", UI)
            .await;
        let revision = saved["revision"].as_str().expect("provider revision");
        app.rt()
            .block_on(
                app.client
                    .delete_custom_provider("stage2-local".into(), revision.into()),
            )
            .unwrap();
        app.wait_for(cx, UI, |win, _| {
            win.try_find("provider-manage-btn-stage2-local").is_none()
        })
        .await;
        assert!(
            config(app, "models.json")["providers"]
                .get("stage2-local")
                .is_none()
        );
    })
    .await;
}
