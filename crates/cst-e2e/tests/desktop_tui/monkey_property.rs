use std::time::Duration;

use cst_client::{ChannelModeDto, WorkspaceView};
use cst_e2e::desktop_driver::DesktopHarness;
use cst_e2e::driver::{SurfaceDriver, SurfaceKind};
use cst_e2e::monkey::sandbox::{fake_monkey_server_options, seed_fake_monkey_llm};
use cst_e2e::monkey::{MonkeyRng, MonkeyTrace, monkey_seeds, monkey_steps};
use gpui::{Role, SharedString, px};
use gpui_kit::TestAppContext;
use gpui_kit::base::test_support::{snapshots, texts};
use gpui_kit::test::TestWindowExt;
use serde_json::json;

use super::UI;

#[derive(Clone)]
struct DesktopTarget {
    id: String,
    is_runbook_confirm: bool,
}

fn is_interactive_node(id: &str, role: Option<Role>) -> bool {
    if id.contains("capture")
        || id.contains("exit-dialog-confirm")
        || id == "account-menu-exit-btn"
        || id.contains("quit-app")
        || id.contains("reset-all")
        || id.starts_with("window-btn-")
        || id.starts_with("runbook-open-shell-btn-")
    {
        return false;
    }
    if matches!(
        role,
        Some(
            Role::Button
                | Role::Tab
                | Role::MenuItem
                | Role::MenuItemCheckBox
                | Role::MenuItemRadio
                | Role::Switch
                | Role::CheckBox
                | Role::RadioButton
                | Role::Link
                | Role::DisclosureTriangle
        )
    ) {
        return true;
    }
    id.ends_with("-btn")
        || id.contains("-tab-")
        || id.starts_with("runbook-cmd-")
        || id.starts_with("provider-manage-btn-")
        || id.starts_with("tool-group-hdr-")
        || id.starts_with("normal-tool-hdr-")
        || id.starts_with("process-hdr-")
}

fn collect_desktop_targets(win: &gpui::Window) -> Vec<DesktopTarget> {
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let vp = win.viewport_size();
    for node in snapshots(win) {
        if !node.visible() || node.disabled() == Some(true) {
            continue;
        }
        let bounds = node.bounds();
        if bounds.size.width <= px(2.0)
            || bounds.size.height <= px(2.0)
            || bounds.origin.x < px(0.0)
            || bounds.origin.y < px(0.0)
            || bounds.bottom_right().x > vp.width
            || bounds.bottom_right().y > vp.height
        {
            continue;
        }
        let Some(last) = node.path().last() else {
            continue;
        };
        let id = last.to_string();
        if !is_interactive_node(&id, node.role()) || !seen.insert(id.clone()) {
            continue;
        }
        if win
            .try_find(SharedString::from(id.clone()))
            .is_some_and(|found| found.visible())
        {
            let is_runbook_confirm = id.starts_with("runbook-cmd-confirm-");
            out.push(DesktopTarget {
                id,
                is_runbook_confirm,
            });
        }
    }
    out
}

fn check_desktop_invariants(
    app: &DesktopHarness,
    cx: &mut TestAppContext,
    confirm_clicks: usize,
    fake_runbook_count: usize,
    trace: &MonkeyTrace,
) -> (usize, bool) {
    let (visible_node_count, dialog_count, visible_text_count, tui_non_empty) =
        app.frame(cx, |win, cx| {
            let nodes = snapshots(win);
            let vis_nodes: Vec<_> = nodes.into_iter().filter(|n| n.visible()).collect();
            let dialogs = vis_nodes
                .iter()
                .filter(|n| n.role() == Some(Role::Dialog))
                .count();
            let vis_texts = texts(win).into_iter().filter(|t| t.visible()).count();
            let tui_ok = if app.surface() == SurfaceKind::Tui {
                app.shell
                    .read(cx)
                    .tui_view()
                    .read(cx)
                    .rendered_plain_lines()
                    .iter()
                    .any(|line| !line.trim().is_empty())
            } else {
                true
            };
            (vis_nodes.len(), dialogs, vis_texts, tui_ok)
        });

    assert!(
        visible_node_count > 0 && (visible_text_count > 0 || tui_non_empty),
        "[Desktop Monkey] 窗口渲染为空白 (nodes={visible_node_count}, texts={visible_text_count}, tui_ok={tui_non_empty})\n{}",
        trace.replay_hint()
    );
    assert!(
        dialog_count <= 3,
        "[Desktop Monkey] 弹窗异常堆叠 (dialog_count={dialog_count})\n{}",
        trace.replay_hint()
    );
    let snap = app.client.snapshot();
    assert!(
        snap.connected,
        "[Desktop Monkey] 客户端与本地服务断开连接\n{}",
        trace.replay_hint()
    );
    if fake_runbook_count > 0 {
        assert!(
            fake_runbook_count <= confirm_clicks,
            "[Desktop Monkey] confirm 级模拟 Runbook 在未点击确认按钮前已被执行！\n{}",
            trace.replay_hint()
        );
    }

    (dialog_count, snap.channel_mode == ChannelModeDto::WebActive)
}

#[gpui_kit::test]
async fn desktop_bombadil_monkey_property_invariants(cx: &mut TestAppContext) {
    for seed in monkey_seeds() {
        let (options, fake_runbooks) = fake_monkey_server_options();
        let case_name = format!("desktop_monkey_{seed:x}");
        let mut app = DesktopHarness::launch_with_options(cx, &case_name, options).unwrap();
        app.run(cx, async |app, cx| {
            app.backend
                .fixture
                .write_config_json("capture.json", &json!({ "enabled": false }))
                .unwrap();
            seed_fake_monkey_llm(app.mock_llm(), app.backend.fixture.root());
            app.wait_connected(cx, UI).await;

            // Seed one active conversation with a confirm-gated fake runbook card on screen.
            app.send_prompt(cx, "生成模拟命令清单").await;
            app.wait_for_assistant_text(cx, "已生成模拟命令清单，可放心乱点测试确认门控。", UI)
                .await;

            let mut rng = MonkeyRng::new(seed);
            let mut trace = MonkeyTrace::new(seed);
            let steps = monkey_steps();
            let mut confirm_clicks = 0;
            let mut consecutive_dialogs = 0_usize;

            for step_idx in 0..steps {
                app.record_step(format!("monkey_step_{step_idx}"));
                let targets = app.frame(cx, |win, _| collect_desktop_targets(win));
                let roll = rng.range(100);

                if roll < 45 && !targets.is_empty() {
                    let t = rng.choose(&targets).unwrap().clone();
                    confirm_clicks += usize::from(t.is_runbook_confirm);
                    trace.push(format!("click {}", t.id));
                    app.click(cx, &t.id);
                } else if roll < 60 && !targets.is_empty() {
                    let t = rng.choose(&targets).unwrap().clone();
                    let bursts = 2 + rng.range(2);
                    trace.push(format!("rapid_click x{bursts} {}", t.id));
                    for _ in 0..bursts {
                        let id = SharedString::from(t.id.clone());
                        let still_there = app.frame(cx, |win, _| {
                            win.try_find(id.clone())
                                .is_some_and(|el| el.visible() && el.disabled() != Some(true))
                        });
                        if still_there {
                            confirm_clicks += usize::from(t.is_runbook_confirm);
                            app.click(cx, &t.id);
                        } else {
                            break;
                        }
                    }
                } else if roll < 78 {
                    let weird = rng.weird_input();
                    let has_composer = app.frame(cx, |win, _| {
                        let any_dialog = snapshots(win)
                            .into_iter()
                            .any(|n| n.visible() && n.role() == Some(Role::Dialog));
                        !any_dialog
                            && win
                                .try_find("composer-input")
                                .is_some_and(|el| el.visible())
                    });
                    if has_composer && app.surface() == SurfaceKind::Desktop {
                        trace.push(format!("draft len={}", weird.chars().count()));
                        app.set_draft(cx, weird);
                        if rng.range(2) == 0 {
                            trace.push("press enter");
                            app.press(cx, "enter");
                        }
                    } else {
                        trace.push("press escape (no composer)");
                        app.press(cx, "escape");
                    }
                } else if roll < 88 {
                    let key = *rng.choose(&["escape", "tab", "ctrl-p", "alt-m"]).unwrap();
                    trace.push(format!("press {key}"));
                    app.press(cx, key);
                } else if roll < 94 {
                    let target = if app.surface() == SurfaceKind::Tui {
                        WorkspaceView::Gui
                    } else {
                        WorkspaceView::Tui
                    };
                    trace.push(format!("switch_view {target:?}"));
                    app.switch_view(cx, target);
                } else {
                    let (w, h) = *rng
                        .choose(&[(1280.0_f32, 820.0_f32), (1024.0, 640.0)])
                        .unwrap();
                    trace.push(format!("resize {w}x{h}"));
                    app.resize(cx, w, h);
                }

                // Pump Tokio runtime & GPUI clock briefly so async HTTP/SSE callbacks advance.
                {
                    let _rt = app.rt().enter();
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                cx.executor().advance_clock(Duration::from_millis(20));

                let (dialog_count, web_active) = check_desktop_invariants(
                    app,
                    cx,
                    confirm_clicks,
                    fake_runbooks.count(),
                    &trace,
                );

                // If WebActive standby card took over, ensure desktop recovers cleanly on click.
                if web_active {
                    let can_switch_back = app.frame(cx, |win, _| {
                        win.try_find("web-active-switch-back-btn")
                            .is_some_and(|el| el.visible())
                    });
                    if can_switch_back {
                        trace.push("recover_channel web-active-switch-back-btn");
                        app.click(cx, "web-active-switch-back-btn");
                    }
                }

                if dialog_count > 0 {
                    consecutive_dialogs += 1;
                    if consecutive_dialogs >= 4 {
                        trace.push("recover_modal escape x2");
                        for _ in 0..2 {
                            app.press(cx, "escape");
                            let (after, _) = check_desktop_invariants(
                                app,
                                cx,
                                confirm_clicks,
                                fake_runbooks.count(),
                                &trace,
                            );
                            if after == 0 {
                                break;
                            }
                        }
                        let (after_dialogs, _) = check_desktop_invariants(
                            app,
                            cx,
                            confirm_clicks,
                            fake_runbooks.count(),
                            &trace,
                        );
                        if after_dialogs > 0 {
                            let cancel_id = app.frame(cx, |win, _| {
                                snapshots(win).into_iter().find_map(|n| {
                                    let id = n.path().last()?.to_string();
                                    (n.visible()
                                        && !id.starts_with("window-btn-")
                                        && (id.contains("cancel") || id.contains("close")))
                                    .then_some(id)
                                })
                            });
                            if let Some(id) = cancel_id {
                                trace.push(format!("recover_modal click {id}"));
                                app.click(cx, &id);
                            }
                        }
                        consecutive_dialogs = 0;
                    }
                } else {
                    consecutive_dialogs = 0;
                }
            }

            // Final sanity check: switch back to GUI, restore viewport, verify client state.
            if app.surface() == SurfaceKind::Tui {
                app.switch_view(cx, WorkspaceView::Gui);
            }
            app.resize(cx, 1280.0, 820.0);
            let _ =
                check_desktop_invariants(app, cx, confirm_clicks, fake_runbooks.count(), &trace);
            for cmd in fake_runbooks.executed_commands.lock().unwrap().iter() {
                assert!(
                    cmd.contains("FAKE-HOST-SAFE-ONLY"),
                    "意外的非模拟 Runbook 命令进入执行器: {cmd}"
                );
            }
        })
        .await;
    }
}
