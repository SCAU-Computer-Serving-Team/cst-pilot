use std::time::Duration;

use cst_desktop::tools::bitlocker_card::{MAX_RECOVERY_PASSWORD_BYTES, SecretInput};
use gpui::{AppContext as _, ClipboardItem, Role};
use gpui_kit::test::TestWindowExt;
use serde_json::json;

#[gpui_kit::test]
async fn secret_input_55_byte_zeroize_accessibility_copy_block_and_paste_validation(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);

    let win = cx.add_window(|_, cx| SecretInput::new(cx));
    let secret = win.root(cx).unwrap();

    // The standalone field keeps its default ID and never exposes its value.
    cx.update(|cx| {
        let s = secret.read(cx);
        assert_eq!(s.accessibility().role(), Some(Role::PasswordInput));
        assert_eq!(
            s.accessibility().accessibility_id().map(|id| id.as_ref()),
            Some("bitlocker-secret-input"),
        );
        assert!(
            !s.accessibility().value_exposed(),
            "SecretInput must strictly suppress accessibility value exposure"
        );
    });

    // 2. Auto-hyphenation across 48 digits -> 55 bytes & byte-by-byte zeroize on Backspace
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("bitlocker-secret-input-box", cx);

        // Type 7 digits `"1234567"` -> auto-inserts hyphen at index 6 (`"123456-7"`, len = 8)
        for b in b"1234567" {
            secret.update(cx, |s, cx| {
                assert!(s.push_ascii_byte(*b, cx));
            });
        }
        let (snap_after_7, len_after_7) = secret.read(cx).snapshot_zeroizing_payload();
        assert_eq!(len_after_7, 8);
        assert_eq!(&snap_after_7[..8], b"123456-7");
        assert!(secret.read(cx).is_tail_zeroed());

        // Backspace deletes `'7'` AND trailing auto-hyphen `'-'`, zeroizing BOTH slots (`[6] == 0, [7] == 0`)!
        window.press("backspace", cx);
        let (snap_after_bs, len_after_bs) = secret.read(cx).snapshot_zeroizing_payload();
        assert_eq!(len_after_bs, 6);
        assert_eq!(&snap_after_bs[..6], b"123456");
        assert!(
            secret.read(cx).is_tail_zeroed(),
            "deleted hyphen & digit bytes in internal buffer must be zeroed immediately"
        );

        // 3. Copy & Cut (`Ctrl+C` / `Ctrl+X`) must NEVER export secret bytes to clipboard!
        cx.write_to_clipboard(ClipboardItem::new_string("SAFE_CLIPBOARD_MARKER".into()));
        window.press("ctrl-c", cx);
        window.press("ctrl-x", cx);
        let clip_after = cx
            .read_from_clipboard()
            .and_then(|c| c.text())
            .unwrap_or_default();
        assert_eq!(clip_after, "SAFE_CLIPBOARD_MARKER");
        assert_eq!(secret.read(cx).len(), 6);

        // 4. Invalid paste rejected with inline red error without overwriting existing buffer
        cx.write_to_clipboard(ClipboardItem::new_string("123456-BAD-CHARS".into()));
        window.press("ctrl-v", cx);
        assert!(window.find("bitlocker-secret-input-error").visible());
        assert_eq!(secret.read(cx).len(), 6);

        // 5. Valid 48-digit paste accepted and expanded to exact 55-byte capacity
        let valid_48 = "111111222222333333444444555555666666777777888888";
        cx.write_to_clipboard(ClipboardItem::new_string(valid_48.into()));
        window.press("ctrl-v", cx);
        assert!(window.try_find("bitlocker-secret-input-error").is_none());
        assert_eq!(secret.read(cx).len(), MAX_RECOVERY_PASSWORD_BYTES);
        let (snap_full, len_full) = secret.read(cx).snapshot_zeroizing_payload();
        assert_eq!(len_full, MAX_RECOVERY_PASSWORD_BYTES);
        assert_eq!(
            &snap_full[..],
            b"111111-222222-333333-444444-555555-666666-777777-888888"
        );

        // 56th digit rejected at capacity
        let accepted_extra = secret.update(cx, |s, cx| s.push_ascii_byte(b'9', cx));
        assert!(!accepted_extra);

        // 6. Clear zeroes all 55 bytes
        secret.update(cx, |s, cx| s.clear(cx));
        assert!(secret.read(cx).is_empty());
        assert!(secret.read(cx).is_tail_zeroed());
    })
    .unwrap();
}

struct ToolStateFixture {
    live: bool,
    result: Option<cst_client::tool_presenter::ToolCardView>,
    expanded: bool,
}

impl gpui::Render for ToolStateFixture {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{InteractiveElement as _, ParentElement as _, Styled as _};
        use gpui_kit::TestSupportExt as _;
        let palette = cst_desktop::theme::DesktopThemeGlobal::current(cx).palette;
        let entity = cx.entity();
        gpui::div()
            .flex()
            .flex_col()
            .child(
                cst_desktop::tools::normal_card::render_normal_tool_card_with_args(
                    "changing",
                    "read",
                    Some(&json!({"path": "test.txt"})),
                    None,
                    self.result.is_some(),
                    false,
                    self.live,
                    false,
                    None,
                    self.result.as_ref(),
                    self.expanded,
                    false,
                    "monospace".into(),
                    &palette,
                    &|_| false,
                    std::rc::Rc::new(move |_, _, cx| {
                        entity.update(cx, |this, cx| {
                            this.expanded = !this.expanded;
                            cx.notify();
                        })
                    }),
                    std::rc::Rc::new(|_, _, _| {}),
                    std::rc::Rc::new(|_, _, _| {}),
                    |_, _, _, _| {},
                    window,
                    cx,
                ),
            )
            .child(
                gpui::div()
                    .id("after-changing-tool")
                    .h(gpui::px(8.0))
                    .test_support(),
            )
    }
}

#[gpui_kit::test]
async fn normal_tool_remeasures_when_result_arrives_and_omits_missing_result(
    cx: &mut gpui_kit::TestAppContext,
) {
    use cst_client::tool_presenter::{ToolCallInput, ToolResultInput, map_tool};
    cx.update(gpui_kit::init);
    let win = cx.add_window(|_, _| ToolStateFixture {
        live: true,
        result: None,
        expanded: false,
    });
    let state = win.root(cx).unwrap();

    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("normal-tool-hdr-changing", cx);
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_millis(260));
    let mut initial_y = gpui::px(0.0);
    cx.update_window(win.into(), |_, window, cx| {
        window.refresh();
        window.render_frame(cx);
        assert!(window.find("normal-tool-capsule-changing").visible());
        assert!(window.try_find("normal-tool-raw-toggle-changing").is_none());
        initial_y = window.find("after-changing-tool").bounds().origin.y;
    })
    .unwrap();

    let call = ToolCallInput {
        id: "changing".into(),
        name: "read".into(),
        arguments: Default::default(),
        execution: None,
    };
    let result = ToolResultInput::from_message_json(&json!({
        "content": [{"type": "text", "text": "line one\nline two\nline three"}]
    }));
    cx.update_window(win.into(), |_, window, cx| {
        state.update(cx, |this, cx| {
            this.result = Some(map_tool(&call, &result));
            this.live = false;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("norm-text-copy-changing-0").visible());
        assert!(window.find("normal-tool-raw-toggle-changing").visible());
        assert!(window.find("after-changing-tool").bounds().origin.y > initial_y);
    })
    .unwrap();

    cx.update_window(win.into(), |_, window, cx| {
        state.update(cx, |this, cx| {
            this.result = None;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("normal-tool-capsule-changing").visible());
        assert!(window.try_find("norm-text-copy-changing-0").is_none());
        assert!(window.try_find("normal-tool-raw-toggle-changing").is_none());
        assert_eq!(
            window.find("after-changing-tool").bounds().origin.y,
            initial_y
        );
    })
    .unwrap();
}

struct RunbookCopyFixture {
    copied: Vec<String>,
}

impl gpui::Render for RunbookCopyFixture {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use cst_client::tool_presenter::{CommandItem, RunbookStepPolicyView, SpecialStatus};
        use cst_desktop::tools::runbook_card::{
            RunbookCardCallbacks, RunbookCardProps, RunbookStepUi, render_runbook_card,
        };
        let palette = cst_desktop::theme::DesktopThemeGlobal::current(cx).palette;
        let commands = vec![
            CommandItem {
                summary: "清空 npm 缓存".into(),
                shell: "cmd".into(),
                admin: false,
                command: "npm cache clean --force".into(),
            },
            CommandItem {
                summary: "清理 pip 缓存".into(),
                shell: "powershell".into(),
                admin: false,
                command: "pip cache purge".into(),
            },
        ];
        let policies = [
            RunbookStepPolicyView {
                executable: false,
                requires_confirm: false,
                blocked_reason: None,
            },
            RunbookStepPolicyView {
                executable: true,
                requires_confirm: false,
                blocked_reason: None,
            },
        ];
        let step_states = [
            RunbookStepUi {
                policy: Some(&policies[0]),
                ..Default::default()
            },
            RunbookStepUi {
                policy: Some(&policies[1]),
                ..Default::default()
            },
        ];
        let copied_list = self.copied.clone();
        render_runbook_card(
            RunbookCardProps {
                call_id: "rb1",
                entry_id: "e1",
                status: SpecialStatus::Success,
                title: "C盘清理-开发缓存",
                summary: "已生成",
                raw: "",
                fields: &[],
                commands: &commands,
                step_states: &step_states,
                level: "low",
                machine_matched: true,
                exec_available: true,
                exec_disabled: false,
                elevated: Some(true),
                legacy_engine: false,
                delivery: None,
                errors: &[],
                details_expanded: false,
                running_light_allowed: false,
                export_mode: false,
                kbd_focus_style: cst_client::KeyboardFocusStyleDto::Brackets,
                scroll_handle: None,
                deprecated: false,
                deprecated_reason: None,
            },
            "monospace".into(),
            &palette,
            &|id| copied_list.iter().any(|c| c == id),
            RunbookCardCallbacks {
                on_toggle_details: std::rc::Rc::new(|_, _| {}),
                on_open_runbook: std::rc::Rc::new(|_, _, _, _| {}),
                on_export_runbook: std::rc::Rc::new(|_, _, _, _| {}),
                on_open_pwsh_shell: std::rc::Rc::new(|_, _| {}),
                on_run_step: std::rc::Rc::new(|_, _, _, _, _, _| {}),
                on_cancel_run: std::rc::Rc::new(|_, _, _| {}),
                on_toggle_confirm: std::rc::Rc::new(|_, _, _, _, _, _| {}),
                on_toggle_output: std::rc::Rc::new(|_, _, _, _, _| {}),
            },
            |this: &mut Self, cid, _, cx| {
                this.copied.push(cid.to_string());
                cx.notify();
            },
            window,
            cx,
        )
    }
}

#[gpui_kit::test]
async fn runbook_copy_buttons_write_clipboard_without_reentrant_panic(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    let win = cx.add_window(|_, _| RunbookCopyFixture { copied: Vec::new() });
    let root = win.root(cx).unwrap();

    // Click copy button on command 0 (cmd, copy-only under Option A)
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("runbook-cmd-copy-rb1-0", cx);
        window.render_frame(cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("npm cache clean --force")
        );
    })
    .unwrap();

    // Click copy button on command 1 (PowerShell)
    cx.update_window(win.into(), |_, window, cx| {
        window.click("runbook-cmd-copy-rb1-1", cx);
        window.render_frame(cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("pip cache purge")
        );
    })
    .unwrap();

    cx.update(|cx| {
        let copied = &root.read(cx).copied;
        assert!(copied.iter().any(|id| id == "runbook-cmd-copy-rb1-0"));
        assert!(copied.iter().any(|id| id == "runbook-cmd-copy-rb1-1"));
    });
}

struct RunbookInteractiveFixture {
    confirming_step: Option<usize>,
    play_focus: gpui::FocusHandle,
    blocked_play_focus: gpui::FocusHandle,
    ran_steps: Vec<(usize, bool)>,
    exported: bool,
}

impl gpui::Render for RunbookInteractiveFixture {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use cst_client::RunbookExecutionDto;
        use cst_client::tool_presenter::{CommandItem, RunbookStepPolicyView, SpecialStatus};
        use cst_desktop::tools::runbook_card::{
            RunbookCardCallbacks, RunbookCardProps, RunbookStepUi, render_runbook_card,
        };

        let palette = cst_desktop::theme::DesktopThemeGlobal::current(cx).palette;
        let commands = vec![
            CommandItem {
                summary: "清空回收站".into(),
                shell: "powershell".into(),
                admin: true,
                command: "Clear-RecycleBin -Force".into(),
            },
            CommandItem {
                summary: "高危拦截步骤".into(),
                shell: "powershell".into(),
                admin: true,
                command: "Remove-Item C:\\Windows\\WinSxS\\*".into(),
            },
            CommandItem {
                summary: "查看网络配置".into(),
                shell: "cmd".into(),
                admin: false,
                command: "ipconfig /all".into(),
            },
        ];
        let policies = [
            RunbookStepPolicyView {
                executable: true,
                requires_confirm: true,
                blocked_reason: None,
            },
            RunbookStepPolicyView {
                executable: false,
                requires_confirm: false,
                blocked_reason: Some("该命令命中高危系统破坏红线，已拦截。".into()),
            },
            RunbookStepPolicyView {
                executable: false,
                requires_confirm: false,
                blocked_reason: None,
            },
        ];
        let blocked_exec = RunbookExecutionDto {
            run_id: "rb-blocked-1".into(),
            runbook_id: "rb2".into(),
            version: 1,
            step_index: 1,
            entry_id: Some("e2".into()),
            tool_call_id: Some("rb2".into()),
            shell: "powershell".into(),
            command: commands[1].command.clone(),
            status: "blocked".into(),
            exit_code: None,
            duration_ms: 0,
            started_at: "2026-12-08T10:00:00Z".into(),
            finished_at: "2026-12-08T10:00:00Z".into(),
            output: String::new(),
            truncated: false,
            full_output_path: None,
            error_summary: Some("该命令命中高危系统破坏红线，已拦截。".into()),
            status_note: None,
        };
        let step_states = [
            RunbookStepUi {
                policy: Some(&policies[0]),
                execution: None,
                confirming: self.confirming_step == Some(0),
                pending: false,
                output_expanded: false,
                play_focus: Some(self.play_focus.clone()),
            },
            RunbookStepUi {
                policy: Some(&policies[1]),
                execution: Some(&blocked_exec),
                confirming: false,
                pending: false,
                output_expanded: true,
                play_focus: Some(self.blocked_play_focus.clone()),
            },
            RunbookStepUi {
                policy: Some(&policies[2]),
                execution: None,
                confirming: false,
                pending: false,
                output_expanded: false,
                play_focus: None,
            },
        ];
        let entity = cx.entity();
        let entity_run = entity.clone();
        let entity_exp = entity.clone();
        render_runbook_card(
            RunbookCardProps {
                call_id: "rb2",
                entry_id: "e2",
                status: SpecialStatus::Success,
                title: "系统维护方案",
                summary: "已生成",
                raw: "",
                fields: &[],
                commands: &commands,
                step_states: &step_states,
                level: "confirm",
                machine_matched: true,
                exec_available: true,
                exec_disabled: false,
                elevated: Some(true),
                legacy_engine: false,
                delivery: None,
                errors: &[],
                details_expanded: false,
                running_light_allowed: false,
                export_mode: false,
                kbd_focus_style: cst_client::KeyboardFocusStyleDto::Brackets,
                scroll_handle: None,
                deprecated: false,
                deprecated_reason: None,
            },
            "monospace".into(),
            &palette,
            &|_| false,
            RunbookCardCallbacks {
                on_toggle_details: std::rc::Rc::new(|_, _| {}),
                on_open_runbook: std::rc::Rc::new(|_, _, _, _| {}),
                on_export_runbook: std::rc::Rc::new(move |_, _, _, cx| {
                    entity_exp.update(cx, |this, cx| {
                        this.exported = true;
                        cx.notify();
                    });
                }),
                on_open_pwsh_shell: std::rc::Rc::new(|_, _| {}),
                on_run_step: std::rc::Rc::new(move |_, _, step_idx, confirmed, _, cx| {
                    entity_run.update(cx, |this, cx| {
                        this.ran_steps.push((step_idx, confirmed));
                        cx.notify();
                    });
                }),
                on_cancel_run: std::rc::Rc::new(|_, _, _| {}),
                on_toggle_confirm: std::rc::Rc::new(
                    move |_, step_idx, open, restore_focus, w, cx| {
                        entity.update(cx, |this, cx| {
                            this.confirming_step = if open { Some(step_idx) } else { None };
                            if !open && restore_focus {
                                this.play_focus.focus(w, cx);
                            }
                            cx.notify();
                        });
                    },
                ),
                on_toggle_output: std::rc::Rc::new(|_, _, _, _, _| {}),
            },
            |_, _, _, _| {},
            window,
            cx,
        )
    }
}

#[gpui_kit::test]
async fn runbook_interactive_confirm_esc_blocked_and_option_a(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let win = cx.add_window(|_, cx| RunbookInteractiveFixture {
        confirming_step: None,
        play_focus: cx.focus_handle().tab_stop(true),
        blocked_play_focus: cx.focus_handle().tab_stop(true),
        ran_steps: Vec::new(),
        exported: false,
    });
    let root = win.root(cx).unwrap();

    // 1. Option A: cmd step (index 2) has copy button and NO play button;
    //    blocked step (index 1) shows blocked reason and clicking disabled play does not run it.
    cx.update_window(win.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("runbook-cmd-copy-rb2-2").visible());
        assert!(window.try_find("runbook-cmd-play-rb2-2").is_none());
        assert!(window.find("runbook-step-output-toggle-rb2-1").visible());
        assert!(window.find("runbook-step-reason-box-rb2-1").visible());
        assert!(window.find("runbook-export-file-btn-rb2").visible());
        let play_focus = root.read(cx).play_focus.clone();
        let blocked_focus = root.read(cx).blocked_play_focus.clone();
        play_focus.focus(window, cx);
        let mut cycled_to_play = false;
        for _ in 0..12 {
            window.focus_next(cx);
            assert!(!blocked_focus.is_focused(window));
            if play_focus.is_focused(window) {
                cycled_to_play = true;
                break;
            }
        }
        assert!(cycled_to_play);

        // Clicking disabled play on blocked step 1 must NOT trigger execution
        window.click("runbook-cmd-play-rb2-1", cx);
        window.render_frame(cx);
        assert!(root.read(cx).ran_steps.is_empty());

        // Click play on confirm-required step 0 -> enters confirming state without running yet
        window.click("runbook-cmd-play-rb2-0", cx);
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_millis(260));

    // 2. Confirming state shows inline notice + [x] / [check]; pressing Escape cancels and restores focus to play
    cx.update_window(win.into(), |_, window, cx| {
        window.refresh();
        window.render_frame(cx);
        assert!(window.find("runbook-confirm-notice-rb2-0").visible());
        assert!(window.find("runbook-cmd-cancel-confirm-rb2-0").visible());
        assert!(window.find("runbook-cmd-confirm-rb2-0").visible());
        assert!(root.read(cx).ran_steps.is_empty());

        let pf = root.read(cx).play_focus.clone();
        pf.focus(window, cx);
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(root.read(cx).confirming_step.is_none());
        assert!(root.read(cx).play_focus.is_focused(window));
    })
    .unwrap();

    // 3. Re-enter confirming state and click [x] cancel button -> must dismiss without re-entrant entity panic and restore focus
    cx.update_window(win.into(), |_, window, cx| {
        window.click("runbook-cmd-play-rb2-0", cx);
        window.render_frame(cx);
        assert!(root.read(cx).confirming_step == Some(0));
        window.click("runbook-cmd-cancel-confirm-rb2-0", cx);
        window.render_frame(cx);
        assert!(root.read(cx).confirming_step.is_none());
        assert!(root.read(cx).play_focus.is_focused(window));
        assert!(root.read(cx).ran_steps.is_empty());

        // 4. Re-enter confirming state and click [check] -> invokes on_run_step(0, confirmed = true)
        window.click("runbook-cmd-play-rb2-0", cx);
        window.render_frame(cx);
        window.click("runbook-cmd-confirm-rb2-0", cx);
        window.render_frame(cx);
        assert_eq!(root.read(cx).ran_steps, vec![(0, true)]);

        // 5. Unified footer `导出 .txt` triggers export callback
        window.click("runbook-export-file-btn-rb2", cx);
        window.render_frame(cx);
        assert!(root.read(cx).exported);

        // 6. Full shared keyboard focus flow: Enter opens confirming + activates gliding kbd indicator,
        //    Left moves focus to [x], Enter cancels and restores focus to play, Right returns to [check], Enter executes.
        let pf = root.read(cx).play_focus.clone();
        pf.focus(window, cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(root.read(cx).confirming_step, Some(0));
        assert!(window.try_find("kbd-dyn-active-runbook-rb2").is_some());

        window.press("left", cx);
        window.render_frame(cx);
        assert!(!root.read(cx).play_focus.is_focused(window));
        assert!(window.try_find("kbd-dyn-active-runbook-rb2").is_some());

        window.press("enter", cx);
        window.render_frame(cx);
        assert!(root.read(cx).confirming_step.is_none());
        assert!(root.read(cx).play_focus.is_focused(window));

        window.press("enter", cx);
        window.render_frame(cx);
        window.press("left", cx);
        window.render_frame(cx);
        window.press("right", cx);
        window.render_frame(cx);
        assert!(root.read(cx).play_focus.is_focused(window));
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(root.read(cx).ran_steps, vec![(0, true), (0, true)]);
    })
    .unwrap();
}

struct SelectableToolCardsFixture {
    ls_result: cst_client::tool_presenter::ToolCardView,
}

impl gpui::Render for SelectableToolCardsFixture {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use cst_client::tool_presenter::{CommandItem, SpecialStatus};
        use cst_desktop::tools::normal_card::render_normal_tool_card_with_args;
        use cst_desktop::tools::runbook_card::{
            RunbookCardCallbacks, RunbookCardProps, render_runbook_card,
        };
        use gpui::{InteractiveElement as _, ParentElement as _, Styled as _, px};
        use gpui_kit::TestSupportExt as _;

        let palette = cst_desktop::theme::DesktopThemeGlobal::current(cx).palette;
        let commands = vec![CommandItem {
            summary: "清空 npm 缓存".into(),
            shell: "powershell".into(),
            admin: false,
            command: "Remove-Item -LiteralPath $env:TEMP -Force".into(),
        }];

        gpui::div()
            .size_full()
            .p(px(16.0))
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(gpui_kit::base::TextSelectionLayer)
            .child(
                gpui::div()
                    .id("drag-normal-card-box")
                    .test_support()
                    .w(px(640.0))
                    .child(render_normal_tool_card_with_args(
                        "ls-drag",
                        "ls",
                        Some(&json!({"path": "C:\\", "top": 20})),
                        Some(120),
                        true,
                        false,
                        false,
                        false,
                        None,
                        Some(&self.ls_result),
                        true,
                        false,
                        "monospace".into(),
                        &palette,
                        &|_| false,
                        std::rc::Rc::new(|_, _, _| {}),
                        std::rc::Rc::new(|_, _, _| {}),
                        std::rc::Rc::new(|_, _, _| {}),
                        |_, _, _, _| {},
                        window,
                        cx,
                    )),
            )
            .child(
                gpui::div()
                    .id("drag-runbook-card-box")
                    .test_support()
                    .w(px(640.0))
                    .child(render_runbook_card(
                        RunbookCardProps {
                            call_id: "rb-drag",
                            entry_id: "e-drag",
                            status: SpecialStatus::Success,
                            title: "C盘清理方案",
                            summary: "已生成",
                            raw: "",
                            fields: &[],
                            commands: &commands,
                            step_states: &[],
                            level: "safe",
                            machine_matched: true,
                            exec_available: true,
                            exec_disabled: false,
                            elevated: Some(true),
                            legacy_engine: false,
                            delivery: None,
                            errors: &[],
                            details_expanded: false,
                            running_light_allowed: false,
                            export_mode: false,
                            kbd_focus_style: cst_client::KeyboardFocusStyleDto::Brackets,
                            scroll_handle: None,
                            deprecated: false,
                            deprecated_reason: None,
                        },
                        "monospace".into(),
                        &palette,
                        &|_| false,
                        RunbookCardCallbacks {
                            on_toggle_details: std::rc::Rc::new(|_, _| {}),
                            on_open_runbook: std::rc::Rc::new(|_, _, _, _| {}),
                            on_export_runbook: std::rc::Rc::new(|_, _, _, _| {}),
                            on_open_pwsh_shell: std::rc::Rc::new(|_, _| {}),
                            on_run_step: std::rc::Rc::new(|_, _, _, _, _, _| {}),
                            on_cancel_run: std::rc::Rc::new(|_, _, _| {}),
                            on_toggle_confirm: std::rc::Rc::new(|_, _, _, _, _, _| {}),
                            on_toggle_output: std::rc::Rc::new(|_, _, _, _, _| {}),
                        },
                        |_, _, _, _| {},
                        window,
                        cx,
                    )),
            )
    }
}

#[gpui_kit::test]
async fn tool_cards_support_mouse_drag_text_selection(cx: &mut gpui_kit::TestAppContext) {
    use cst_client::tool_presenter::{ToolCallInput, ToolResultInput, map_tool};
    use gpui::{Modifiers, MouseButton, point, px};
    use gpui_kit::base::TextSelection;

    cx.update(gpui_kit::init);
    let call = ToolCallInput {
        id: "ls-drag".into(),
        name: "ls".into(),
        arguments: serde_json::from_value(json!({"path": "C:\\", "top": 20})).unwrap(),
        execution: None,
    };
    let result = ToolResultInput::from_message_json(&json!({
        "details": {
            "path": "C:\\",
            "totalChildren": 2,
            "totalSize": "147.29 GB",
            "method": "native-index",
            "entries": [
                {"name": "Users", "type": "dir", "bytes": 117673748180_u64, "size": "109.59 GB", "pct": 74.4},
                {"name": "Windows", "type": "dir", "bytes": 40478622095_u64, "size": "37.70 GB", "pct": 25.6}
            ]
        }
    }));
    let ls_result = map_tool(&call, &result);

    let (_, vcx) = cx.add_window_view(|_, _| SelectableToolCardsFixture { ls_result });
    vcx.update(|window, cx| {
        window.render_frame(cx);
    });

    // 1. Drag-select across the command box inside runbook_card.
    let cmd_bounds = vcx.update(|window, _| window.find("runbook-cmd-box-rb-drag-0").bounds());
    let start = point(
        cmd_bounds.left() + px(14.0),
        cmd_bounds.top() + cmd_bounds.size.height / 2.0,
    );
    let end = point(
        cmd_bounds.right() - px(44.0),
        cmd_bounds.top() + cmd_bounds.size.height / 2.0,
    );
    vcx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    vcx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    vcx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    let selected_cmd = vcx.update(|window, cx| {
        window.render_frame(cx);
        TextSelection::selected_text(window, cx)
    });
    assert!(
        selected_cmd.contains("Remove-Item"),
        "expected drag-selected runbook command text (cmd_bounds={cmd_bounds:?}), got: {selected_cmd:?}"
    );

    // 2. Drag-select across the ls card body (fields + listing table) inside normal_card.
    let normal_bounds = vcx.update(|window, _| window.find("drag-normal-card-box").bounds());
    let n_start = point(
        normal_bounds.left() + px(36.0),
        normal_bounds.top() + px(38.0),
    );
    let n_end = point(
        normal_bounds.right() - px(16.0),
        normal_bounds.bottom() - px(12.0),
    );
    vcx.simulate_mouse_down(n_start, MouseButton::Left, Modifiers::default());
    vcx.simulate_mouse_move(n_end, Some(MouseButton::Left), Modifiers::default());
    vcx.simulate_mouse_up(n_end, MouseButton::Left, Modifiers::default());
    let selected_ls = vcx.update(|window, cx| {
        window.render_frame(cx);
        TextSelection::selected_text(window, cx)
    });
    assert!(
        selected_ls.contains("Users") && selected_ls.contains("109.59 GB"),
        "expected drag-selected normal tool card listing text (normal_bounds={normal_bounds:?}), got: {selected_ls:?}"
    );
}
