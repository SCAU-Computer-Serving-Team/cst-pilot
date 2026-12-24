use super::{DesktopHarness, UI};
use cst_e2e::invariants::{assert_no_bitlocker_secret_leak, assert_runbook_confirm_gate};
use cst_e2e::mock_llm::{MockToolCall, MockTurn};
use cst_e2e::server_harness::ServerHarnessOptions;
use cst_kit::bitlocker::{
    core::{BitLockerSource, Executor},
    model::{Protector, Scope, Snapshot, Volume},
};
use cst_kit::diagnostics::win_native::{Control, NativeError};
use gpui::{ClipboardItem, EntityInputHandler};
use gpui_kit::TestAppContext;
use gpui_kit::base::test_support::{snapshots, texts};
use gpui_kit::test::TestWindowExt;
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const RECOVERY_PASSWORD: &str = "111111-222222-333333-444444-555555-666666-777777-000000";

#[derive(Default)]
struct TestVolumes {
    unlocks: AtomicUsize,
}

impl BitLockerSource for TestVolumes {
    fn snapshot(&self, _: &Control) -> Result<Snapshot, NativeError> {
        Ok(Snapshot {
            collected_at: "2026-12-10T00:00:00.000Z".into(),
            admin: true,
            volumes: vec![Volume {
                volume_id: r"\\?\Volume{11111111-2222-3333-4444-555555555555}\".into(),
                drive: Some("D:".into()),
                volume_type: Some(1),
                conversion_status: Some(1),
                encryption_percentage: Some(100),
                encryption_method: Some(6),
                protection_status: Some(1),
                lock_status: Some(if self.unlocks.load(Ordering::SeqCst) == 0 {
                    1
                } else {
                    0
                }),
                auto_unlock_enabled: Some(false),
                auto_unlock_keys_stored: None,
                key_protectors: vec![Protector {
                    id: "{AAAA-BBBB}".into(),
                    r#type: Some(3),
                }],
                collection_errors: vec![],
                operation: None,
            }],
            collection_errors: vec![],
        })
    }

    fn mutate(
        &self,
        target: &Volume,
        scope: Scope,
        password: Option<&str>,
        _: &Control,
    ) -> Result<u32, NativeError> {
        assert_eq!(target.drive.as_deref(), Some("D:"));
        assert!(matches!(scope, Scope::Unlock));
        assert!(
            password == Some(RECOVERY_PASSWORD),
            "backend did not receive the fixture password"
        );
        self.unlocks.fetch_add(1, Ordering::SeqCst);
        Ok(0)
    }
}

fn assert_no_secret(app: &DesktopHarness, cx: &mut TestAppContext) {
    let ui_text = app.frame(cx, |win, cx| {
        let mut ui: Vec<_> = texts(win)
            .into_iter()
            .filter(|s| s.visible())
            .map(|s| s.text().to_owned())
            .collect();
        ui.extend(
            snapshots(win)
                .into_iter()
                .filter(|el| el.visible())
                .filter_map(|el| el.value().map(str::to_owned)),
        );
        ui.extend(
            app.shell
                .read(cx)
                .tui_view()
                .read(cx)
                .rendered_plain_lines(),
        );
        ui
    });
    let fixture = &app.backend.fixture;
    assert_no_bitlocker_secret_leak(
        RECOVERY_PASSWORD,
        &fixture.sessions_dir(),
        &fixture.logs_dir(),
        &ui_text,
        &app.backend.recent_events(128),
    )
    .unwrap();
}

#[gpui_kit::test]
async fn bitlocker_reject_then_unlock_without_secret_leak(cx: &mut TestAppContext) {
    let volumes = Arc::new(TestVolumes::default());
    let mut app = DesktopHarness::launch_with_options(
        cx,
        "desktop_bitlocker_approval",
        ServerHarnessOptions {
            bitlocker_executor: Some(Executor::new(volumes.clone())),
            ..Default::default()
        },
    )
    .unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        for (call, decision) in [("reject-drive", false), ("unlock-drive", true)] {
            app.enqueue_llm_turn(MockTurn::tool_calls(
                None,
                vec![MockToolCall::new(
                    call,
                    "bitlocker",
                    json!({"scope":"unlock", "drive":"D:"}),
                )],
            ));
            let reply = format!("{call} 已完成");
            app.enqueue_llm_turn(MockTurn::text(&reply));
            app.send_prompt(cx, "请检查测试卷").await;
            app.wait_for_element(cx, &format!("bitlocker-unlock-submit-btn-{call}"), UI)
                .await;
            assert_eq!(
                volumes.unlocks.load(Ordering::SeqCst),
                0,
                "approval must precede disk mutation"
            );
            if decision {
                app.click(cx, "bitlocker-secret-input-box");
                app.frame(cx, |win, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string("clipboard sentinel".into()));
                    let list = app
                        .shell
                        .read(cx)
                        .workbench()
                        .read(cx)
                        .message_list()
                        .read(cx);
                    let secret = list.secret_input_for_call(call).unwrap().clone();
                    secret.update(cx, |secret, cx| {
                        assert!(!EntityInputHandler::accepts_text_input(secret, win, cx));
                        assert!(!secret.try_paste_str("111111", cx));
                        assert!(secret.try_paste_str(RECOVERY_PASSWORD, cx));
                    });
                    win.press("ctrl-a", cx);
                    win.press("ctrl-c", cx);
                    assert_eq!(
                        cx.read_from_clipboard()
                            .and_then(|item| item.text())
                            .as_deref(),
                        Some("clipboard sentinel")
                    );
                });
                assert_eq!(RECOVERY_PASSWORD.len(), 55);
                assert_no_secret(app, cx);
                app.click(cx, &format!("bitlocker-unlock-submit-btn-{call}"));
            } else {
                app.click(cx, "topbar-view-tui-btn");
                app.wait_for_element(cx, "tui-editor-region", UI).await;
                app.wait_for(cx, UI, |_, cx| {
                    app.shell
                        .read(cx)
                        .tui_view()
                        .read(cx)
                        .rendered_plain_lines()
                        .iter()
                        .any(|line| line.contains("Tab 聚焦"))
                })
                .await;
                app.press(cx, "tab");
                app.frame(cx, |_, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(RECOVERY_PASSWORD.to_owned()))
                });
                app.press(cx, "ctrl-v");
                let mask = |app: &DesktopHarness, cx: &mut TestAppContext| {
                    app.frame(cx, |_, cx| {
                        app.shell
                            .read(cx)
                            .tui_view()
                            .read(cx)
                            .rendered_plain_lines()
                            .iter()
                            .any(|line| line.contains("••••••-••••••"))
                    })
                };
                assert!(
                    mask(app, cx),
                    "TUI must display a mask while the password is present"
                );
                assert_no_secret(app, cx);
                app.frame(cx, |_, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string("clipboard sentinel".into()))
                });
                app.click(cx, "topbar-view-gui-btn");
                app.wait_for_element(cx, &format!("bitlocker-cancel-btn-{call}"), UI)
                    .await;
                app.click(cx, "topbar-view-tui-btn");
                app.wait_for_element(cx, "tui-editor-region", UI).await;
                assert!(
                    !mask(app, cx),
                    "switching views must clear the secret input"
                );
                assert_no_secret(app, cx);
                app.click(cx, "topbar-view-gui-btn");
                app.wait_for_element(cx, &format!("bitlocker-cancel-btn-{call}"), UI)
                    .await;
                app.click(cx, &format!("bitlocker-cancel-btn-{call}"));
            }
            app.wait_for_assistant_text(cx, &reply, UI).await;
            assert_eq!(
                volumes.unlocks.load(Ordering::SeqCst),
                usize::from(decision)
            );
            assert_no_secret(app, cx);
        }
    })
    .await;
}

#[gpui_kit::test]
#[cfg(windows)]
async fn runbook_confirmation_feedback_and_export_use_real_server(cx: &mut TestAppContext) {
    let opened = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let capture = opened.clone();
    let mut app = DesktopHarness::launch_with_options(
        cx,
        "desktop_runbook_approval",
        ServerHarnessOptions {
            open_runbook: Some(Arc::new(move |path| {
                capture.lock().unwrap().push(path);
                Box::pin(async { Ok(()) })
            })),
            ..Default::default()
        },
    )
    .unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        app.enqueue_llm_turn(MockTurn::tool_calls(None, vec![MockToolCall::new("confirm-plan", "runbook", json!({
            "action": "plan", "title": "测试审批", "level": "confirm", "export": true,
            "items": [
                {"summary": "输出测试标记", "command": "Write-Output 'stage2-confirmed'", "shell": "powershell"}
            ]
        }))]));
        app.enqueue_llm_turn(MockTurn::text("命令清单完成"));
        app.send_prompt(cx, "生成测试清单").await;
        let id = app.wait_for_assistant_text(cx, "命令清单完成", UI).await;
        let client = app.client.clone();
        let button = "runbook-cmd-play-confirm-plan-0";
        app.wait_for_element(cx, button, UI).await;
        let requests = app.mock_llm().request_count();
        app.click(cx, button);
        app.wait_for_element(cx, "runbook-confirm-notice-confirm-plan-0", UI).await;
        app.press(cx, "escape");
        app.wait_for_element(cx, button, UI).await;
        assert!(client.snapshot().loaded_sessions[&id].runbook_executions.is_empty());
        app.click(cx, button);
        app.wait_for_element(cx, "runbook-cmd-cancel-confirm-confirm-plan-0", UI).await;
        app.click(cx, "runbook-cmd-cancel-confirm-confirm-plan-0");
        app.wait_for_element(cx, button, UI).await;
        app.click(cx, button);
        app.wait_for_element(cx, "runbook-confirm-notice-confirm-plan-0", UI).await;
        let executed_early = !client.snapshot().loaded_sessions[&id].runbook_executions.is_empty();
        let exec_timeout = std::time::Duration::from_secs(90);
        app.click(cx, "runbook-cmd-confirm-confirm-plan-0");
        app.wait_for(cx, exec_timeout, |_, _| app.backend.fixture.session_jsonl_files().iter()
            .any(|path| std::fs::read_to_string(path).is_ok_and(|text| text.contains("cst-runbook-exec")))).await;
        app.wait_for(cx, exec_timeout, |_, _| {
            client.snapshot().loaded_sessions[&id].runbook_executions.iter().any(|step| step.status != "running")
        }).await;
        assert_runbook_confirm_gate(executed_early, requests, app.mock_llm().request_count()).unwrap();
        assert!(client.snapshot().loaded_sessions[&id].runbook_executions.iter()
            .any(|execution| execution.output.contains("stage2-confirmed") && execution.exit_code == Some(0)));

        app.click(cx, "runbook-open-file-btn-confirm-plan");
        app.wait_for(cx, UI, |_, _| !opened.lock().unwrap().is_empty()).await;
        let file = opened.lock().unwrap()[0].clone();
        assert!(file.starts_with(app.backend.fixture.artifacts_dir()));
        assert_eq!(file.extension().and_then(|ext| ext.to_str()), Some("txt"));
        let text = std::fs::read_to_string(file).unwrap();
        assert!(text.contains("测试审批") && text.contains("stage2-confirmed"), "{text}");

        app.click(cx, "topbar-view-tui-btn");
        app.wait_for_element(cx, "tui-editor-region", UI).await;
        app.wait_for(cx, UI, |_, cx| app.shell.read(cx).tui_view().read(cx)
            .rendered_plain_lines().iter().any(|line| line.contains("测试审批"))).await;
        app.click(cx, "topbar-view-gui-btn");
        app.wait_for_element(cx, "workspace-session-view", UI).await;

        let runbook_id = client.snapshot().loaded_sessions[&id].runbook_executions[0].runbook_id.clone();
        app.enqueue_llm_turn(MockTurn::tool_calls(None, vec![MockToolCall::new(
            "deprecate-plan", "runbook",
            json!({"action": "deprecate", "runbookId": runbook_id, "reason": "测试完成"}),
        )]));
        app.enqueue_llm_turn(MockTurn::text("测试清单已废弃"));
        app.send_prompt(cx, "废弃刚才的测试清单").await;
        app.wait_for_assistant_text(cx, "测试清单已废弃", UI).await;
        app.wait_for_element(cx, "runbook-deprecated-reason-confirm-plan", UI).await;
        app.frame(cx, |win, _| assert!(win.try_find(button).is_none()));
        assert_eq!(app.mock_llm().request_count(), requests + 2);
    }).await;
}

#[gpui_kit::test]
async fn real_read_only_tools_render_a_collapsed_group_and_structured_cards(
    cx: &mut TestAppContext,
) {
    let mut app = DesktopHarness::launch(cx, "desktop_read_only_tools").unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        let root = app.backend.fixture.root().to_owned();
        app.enqueue_llm_turn(MockTurn::tool_calls(
            None,
            vec![
                MockToolCall::new("list-fixture", "ls", json!({"path": root})),
                MockToolCall::new(
                    "read-fixture",
                    "read",
                    json!({"path": root.join("VERSION")}),
                ),
                MockToolCall::new("system-card", "sys", json!({"scope":"overview"})),
                MockToolCall::new("code-card", "codemode", json!({"code":"return 1 + 2;"})),
            ],
        ));
        app.enqueue_llm_turn(MockTurn::text("只读工具已完成"));
        app.send_prompt(cx, "检查测试工具包").await;
        let id = app
            .wait_for_assistant_text(cx, "只读工具已完成", std::time::Duration::from_secs(45))
            .await;
        let snap = app.client.snapshot();
        let messages = &snap.loaded_sessions[&id].messages;
        for call in ["list-fixture", "read-fixture", "system-card", "code-card"] {
            let result = messages
                .iter()
                .find(|msg| msg["toolCallId"] == call)
                .unwrap_or_else(|| panic!("missing real tool result for {call}"));
            assert_eq!(result["isError"], false, "{call}: {result}");
        }
        app.frame(cx, |win, cx| {
            let ids = snapshots(win);
            if !ids
                .iter()
                .any(|node| format!("{:?}", node.path()).contains("tool-group-hdr-list-fixture"))
                && let Some(node) = ids.iter().find(|node| {
                    node.visible() && format!("{:?}", node.path()).contains("process-hdr-")
                })
            {
                win.click(node.path().last().unwrap().clone(), cx);
            }
        });
        app.wait_for_element(cx, "tool-group-hdr-list-fixture", UI)
            .await;
        app.frame(cx, |win, _| {
            assert!(win.try_find("normal-tool-hdr-list-fixture").is_none())
        });
        app.click(cx, "tool-group-hdr-list-fixture");
        app.wait_for_element(cx, "normal-tool-hdr-list-fixture", UI)
            .await;
        app.wait_for_element(cx, "special-sys-overview-system-card", UI)
            .await;
    })
    .await;
}

#[gpui_kit::test]
async fn pwsh_shell_stays_local_in_the_desktop_composer(cx: &mut TestAppContext) {
    let (options, _) = cst_e2e::monkey::sandbox::fake_monkey_server_options();
    let mut app = DesktopHarness::launch_with_options(cx, "shell_local", options).unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        app.send_prompt(cx, "/shell extra").await;
        assert_eq!(app.backend.server().state.pwsh_shells.active_count(), 0);
        app.send_prompt(cx, "/shell").await;
        app.wait_for(cx, UI, |_, _| {
            app.backend.server().state.pwsh_shells.active_count() == 1
        })
        .await;
        assert_eq!(app.mock_llm().request_count(), 0);
        assert_eq!(app.backend.server().state.pwsh_shells.close_all(), Ok(1));
    })
    .await;
}

#[gpui_kit::test]
#[cfg(windows)]
async fn pwsh_real_execution_truncation_and_block_render_across_gui_and_tui(
    cx: &mut TestAppContext,
) {
    cst_kit::pwsh::verify_pwsh_runtime(&cst_e2e::fixture::repo_root())
        .expect("PowerShell E2E requires a verified Windows runtime");
    let mut app = DesktopHarness::launch(cx, "desktop_pwsh_e2e").unwrap();
    app.run(cx, async |app, cx| {
        app.wait_connected(cx, UI).await;
        let auth_path = app.backend.fixture.config_dir().join("auth.json");
        let auth_escaped = auth_path.to_string_lossy().replace('\'', "''");
        app.enqueue_llm_turn(MockTurn::tool_calls(
            None,
            vec![
                MockToolCall::new(
                    "pwsh-net",
                    "pwsh",
                    json!({
                        "code": "@(Get-NetIPAddress | Select-Object -First 2 IPAddress) | ConvertTo-Json -Compress",
                        "timeoutSec": 30
                    }),
                ),
                MockToolCall::new(
                    "pwsh-trunc",
                    "pwsh",
                    json!({
                        "code": "1..1200 | ForEach-Object { Write-Output ('ROW-' + $_ + '-' + ('Z' * 45)) }"
                    }),
                ),
                MockToolCall::new(
                    "pwsh-blocked",
                    "pwsh",
                    json!({
                        "code": format!("Get-Content '{auth_escaped}'")
                    }),
                ),
            ],
        ));
        app.enqueue_llm_turn(MockTurn::text("PowerShell 诊断已完成"));
        app.send_prompt(cx, "用 pwsh 排查网卡与截断，并测试只读守卫").await;
        let exec_timeout = std::time::Duration::from_secs(90);
        let id = app
            .wait_for_assistant_text(cx, "PowerShell 诊断已完成", exec_timeout)
            .await;

        let snap = app.client.snapshot();
        let messages = &snap.loaded_sessions[&id].messages;
        let find_result = |call_id: &str| {
            messages
                .iter()
                .find(|msg| msg["toolCallId"] == call_id)
                .unwrap_or_else(|| panic!("missing tool result for {call_id}"))
        };
        let r_net = find_result("pwsh-net");
        assert_eq!(r_net["isError"], false, "pwsh-net: {r_net}");
        assert!(r_net["details"]["data"].is_array() || r_net["details"]["data"].is_object());
        assert!(
            r_net["details"]["loadedModules"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|v| v == "NetTCPIP")),
            "expected NetTCPIP in loadedModules: {r_net}"
        );
        let r_trunc = find_result("pwsh-trunc");
        assert_eq!(r_trunc["isError"], false, "pwsh-trunc: {r_trunc}");
        assert_eq!(r_trunc["details"]["outputTruncated"], true);

        let r_blocked = find_result("pwsh-blocked");
        assert_eq!(r_blocked["isError"], true, "pwsh-blocked: {r_blocked}");
        assert_eq!(r_blocked["details"]["errorKind"], "blocked");
        assert!(
            !r_blocked.to_string().contains(cst_e2e::fixture::DEFAULT_MOCK_API_KEY),
            "blocked pwsh result must never leak auth.json secret"
        );

        // Expand collapsed process group -> tool group -> inspect rendered normal cards
        app.frame(cx, |win, cx| {
            let ids = snapshots(win);
            if !ids
                .iter()
                .any(|node| format!("{:?}", node.path()).contains("tool-group-hdr-pwsh-net"))
                && let Some(node) = ids.iter().find(|node| {
                    node.visible() && format!("{:?}", node.path()).contains("process-hdr-")
                })
            {
                win.click(node.path().last().unwrap().clone(), cx);
            }
        });
        app.wait_for_element(cx, "tool-group-hdr-pwsh-net", UI)
            .await;
        app.click(cx, "tool-group-hdr-pwsh-net");
        app.wait_for_element(cx, "normal-tool-hdr-pwsh-net", UI)
            .await;
        app.wait_for_element(cx, "normal-tool-hdr-pwsh-trunc", UI)
            .await;
        app.wait_for_element(cx, "normal-tool-hdr-pwsh-blocked", UI)
            .await;

        // Open pwsh-net card to verify call capsule, single text copy button, and raw toggle
        app.click(cx, "normal-tool-hdr-pwsh-net");
        app.wait_for_element(cx, "norm-text-copy-pwsh-net-1", UI)
            .await;
        app.wait_for_element(cx, "normal-tool-raw-toggle-pwsh-net", UI)
            .await;
        app.frame(cx, |win, _| {
            assert!(
                win.try_find("norm-text-copy-pwsh-net-2").is_none(),
                "pwsh card must render output text block once, not duplicated"
            );
        });

        // Collapse pwsh-net and open pwsh-blocked card to verify error card renders cleanly
        app.click(cx, "normal-tool-hdr-pwsh-net");
        app.click(cx, "normal-tool-hdr-pwsh-blocked");
        app.wait_for_element(cx, "normal-tool-raw-toggle-pwsh-blocked", UI)
            .await;

        // Switch to embedded TUI and confirm transcript renders cleanly without secret leakage
        app.click(cx, "topbar-view-tui-btn");
        app.wait_for_element(cx, "tui-editor-region", UI).await;
        app.wait_for(cx, UI, |_, cx| {
            let lines = app
                .shell
                .read(cx)
                .tui_view()
                .read(cx)
                .rendered_plain_lines();
            lines.iter().any(|l| l.contains("PowerShell 诊断已完成"))
                && lines
                    .iter()
                    .all(|l| !l.contains(cst_e2e::fixture::DEFAULT_MOCK_API_KEY))
        })
        .await;
        app.click(cx, "topbar-view-gui-btn");
        app.wait_for_element(cx, "workspace-session-view", UI).await;

        // Verify persisted session files contain tool results and zero secret leakage
        let persisted_all: String = app
            .backend
            .fixture
            .session_jsonl_files()
            .into_iter()
            .map(|p| std::fs::read_to_string(p).expect("read isolated session journal"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(persisted_all.contains("pwsh-net"));
        assert!(persisted_all.contains("pwsh-trunc"));
        assert!(persisted_all.contains("pwsh-blocked"));
        assert!(!persisted_all.contains(cst_e2e::fixture::DEFAULT_MOCK_API_KEY));
    })
    .await;
}
