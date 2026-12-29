use super::*;

impl AppShell {
    pub(super) fn render_rename_modal(
        &mut self,
        mut root: ShellRoot,
        chrome: ShellChrome,
        kbd_style: cst_client::KeyboardFocusStyleDto,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ShellRoot {
        let ShellChrome {
            palette,
            transparency_enabled,
            scale_factor,
        } = chrome;
        // Rename Session Modal (`384px`, `r: 8px`, `p: 20px`, `gap: 12px`)
        let rename_open = self.rename_modal.is_some();
        if let Some(ref rm) = self.rename_modal {
            self.last_rename_title = Some(rm.input.read(cx).value().to_string());
        }
        let rename_scrim_p = motion::surface_presence(
            "rename-session-scrim-p",
            rename_open,
            motion::MODAL_OPEN,
            window,
            cx,
        );
        let rename_nav = crate::theme::kbd_focus::use_dialog_action_nav(
            "rename-session",
            rename_open,
            1,
            window,
            cx,
        );
        if let Some(ref rm) = self.rename_modal {
            let ent_cancel = entity.clone();
            let ent_confirm = entity.clone();
            let on_cancel_rc: crate::theme::kbd_focus::DialogActionCallback =
                Rc::new(move |w, cx| {
                    ent_cancel.update(cx, |this, cx| {
                        this.close_sidebar_rename(w, cx);
                    });
                });
            let on_confirm_rc: crate::theme::kbd_focus::DialogActionCallback =
                Rc::new(move |w, cx| {
                    ent_confirm.update(cx, |this, cx| {
                        this.submit_sidebar_rename(w, cx);
                    });
                });
            let cancel_focus = rename_nav.fallback_focus(0, cx);
            let confirm_focus = rename_nav.fallback_focus(1, cx);
            let focuses = [cancel_focus.clone(), confirm_focus.clone()];
            rename_nav.clear_tracker(cx);
            let kbd_active = rename_nav.is_keyboard_active(cx);
            let tracker_cancel = rename_nav.tracker(cx);
            let tracker_confirm = rename_nav.tracker(cx);
            let kbd_overlay = rename_nav.render_overlay(
                kbd_style,
                &focuses,
                [
                    crate::theme::kbd_focus::KbdTone::Neutral,
                    crate::theme::kbd_focus::KbdTone::Accent,
                ],
                true,
                &palette,
                window,
                cx,
            );
            let nav_move = rename_nav.clone();
            let nav_key = rename_nav.clone();
            let nav_click_cancel = rename_nav.clone();
            let nav_click_confirm = rename_nav.clone();
            let key_cancel = Rc::clone(&on_cancel_rc);
            let key_confirm = Rc::clone(&on_confirm_rc);
            let click_cancel = Rc::clone(&on_cancel_rc);
            let click_confirm = Rc::clone(&on_confirm_rc);

            root = root.child(
                render_frosted_scrim(
                    "rename-session-scrim",
                    FrostedGlassSpec::scrim(&palette).with_opacity(rename_scrim_p),
                    palette.bg_scrim,
                    transparency_enabled,
                    scale_factor,
                )
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom_0()
                .flex()
                .items_center()
                .justify_center()
                .occlude()
                .on_mouse_move(move |ev, w, cx| nav_move.handle_mouse_move(ev, w, cx))
                .child(motion::apply_modal_motion(
                    render_frosted_surface(
                        "rename-session-modal",
                        FrostedGlassSpec::modal(&palette, 8.0).with_opacity(rename_scrim_p),
                        palette.bg_modal,
                        transparency_enabled,
                        scale_factor,
                    )
                    .test_support()
                    .a11y_dialog("rename-session-modal", "重命名对话")
                    .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                        if let Some(modal) = &this.rename_modal {
                            crate::sessions::consume_composing_escape(&modal.input, window, cx);
                        }
                    }))
                    .on_key_down(cx.listener(
                        move |this, event: &gpui::KeyDownEvent, window, cx| {
                            if event.keystroke.key == "enter"
                                && !event.is_held
                                && this.rename_modal.as_ref().is_some_and(|modal| {
                                    modal.input.read(cx).focus_handle(cx).is_focused(window)
                                })
                            {
                                this.submit_sidebar_rename(window, cx);
                                cx.stop_propagation();
                                return;
                            }
                            if nav_key.handle_key_down(
                                event,
                                &focuses,
                                true,
                                key_cancel.as_ref(),
                                key_confirm.as_ref(),
                                window,
                                cx,
                            ) {
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .w(layout::MODAL_STANDARD_WIDTH)
                    .p(px(20.0))
                    .rounded(radius::ROW)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .flex_col()
                    .gap(space::MD)
                    .child(
                        apply_scale(div(), scale::BODY_SEMIBOLD)
                            .relative()
                            .text_color(palette.text_primary)
                            .child(cjk_inline_label("重命名对话")),
                    )
                    .child({
                        let rename_focused = rm.input.read(cx).focus_handle(cx).is_focused(window);
                        let rename_focus_ent = rm.input.clone();
                        let rename_up_ent = rm.input.clone();
                        let rename_down_ent = rm.input.clone();
                        div()
                            .id("rename-session-input-box")
                            .relative()
                            .w_full()
                            .h(height::FIELD)
                            .px(space::LG)
                            .rounded(radius::CONTROL)
                            .border(if rename_focused { px(1.5) } else { px(1.0) })
                            .border_color(if rename_focused {
                                palette.accent_solid
                            } else {
                                palette.border_strong
                            })
                            .bg(palette.bg_workspace)
                            .flex()
                            .items_center()
                            .capture_action(
                                move |_: &gpui_kit::component::input::MoveUp, window, cx| {
                                    if crate::shell::input_nav::handle_input_vertical_boundary(
                                        &rename_up_ent,
                                        false,
                                        window,
                                        cx,
                                    ) {
                                        cx.stop_propagation();
                                    }
                                },
                            )
                            .capture_action(
                                move |_: &gpui_kit::component::input::MoveDown, window, cx| {
                                    if crate::shell::input_nav::handle_input_vertical_boundary(
                                        &rename_down_ent,
                                        true,
                                        window,
                                        cx,
                                    ) {
                                        cx.stop_propagation();
                                    }
                                },
                            )
                            .on_click(move |_, w, cx| {
                                rename_focus_ent.update(cx, |s, cx| s.focus(w, cx));
                            })
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&rm.input)
                                        .accessibility_id("rename-session-input")
                                        .aria_label("新会话标题")
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .p_0(),
                                ),
                            )
                    })
                    .child(
                        div()
                            .relative()
                            .flex()
                            .justify_end()
                            .gap(space::SM)
                            .child(
                                apply_scale(div(), scale::UI)
                                    .id("rename-session-cancel-btn")
                                    .test_support()
                                    .a11y_button("rename-session-cancel-btn", "取消")
                                    .track_focus(&cancel_focus)
                                    .tab_index(0)
                                    .h(height::CONTROL)
                                    .px(space::MD)
                                    .rounded(radius::CONTROL)
                                    .border_1()
                                    .border_color(palette.border_strong)
                                    .bg(palette.bg_workspace)
                                    .text_color(palette.text_primary)
                                    .flex()
                                    .items_center()
                                    .when(!kbd_active, |el| {
                                        el.hover(|s| s.bg(palette.bg_surface))
                                    })
                                    .on_click(move |_, w, cx| {
                                        nav_click_cancel.clear_keyboard(w, cx);
                                        click_cancel(w, cx);
                                    })
                                    .child(cjk_inline_label("取消"))
                                    .on_prepaint(move |bounds, _, _| {
                                        tracker_cancel.set(0, bounds);
                                    }),
                            )
                            .child(
                                apply_scale(div(), scale::UI_MEDIUM)
                                    .id("rename-session-confirm-btn")
                                    .test_support()
                                    .a11y_button("rename-session-confirm-btn", "保存")
                                    .track_focus(&confirm_focus)
                                    .tab_index(0)
                                    .h(height::CONTROL)
                                    .px(space::LG)
                                    .rounded(radius::CONTROL)
                                    .bg(palette.accent_solid)
                                    .text_color(palette.text_on_accent)
                                    .flex()
                                    .items_center()
                                    .when(!kbd_active, |el| {
                                        el.hover(|s| s.bg(palette.accent_hover))
                                    })
                                    .on_click(move |_, w, cx| {
                                        nav_click_confirm.clear_keyboard(w, cx);
                                        click_confirm(w, cx);
                                    })
                                    .child(cjk_inline_label("保存"))
                                    .on_prepaint(move |bounds, _, _| {
                                        tracker_confirm.set(1, bounds);
                                    }),
                            )
                            .child(kbd_overlay),
                    )
                    .tab_stop(false)
                    .focus_trap("sidebar-rename-focus-trap", &self.rename_trap_focus),
                    rename_scrim_p,
                    scale_factor,
                    Vec::new(),
                )),
            );
        } else if rename_scrim_p > 0.001 {
            let title_text = self.last_rename_title.as_deref().unwrap_or("");
            let inert_card = render_frosted_surface(
                "rename-session-modal-exit",
                FrostedGlassSpec::modal(&palette, 8.0).with_opacity(rename_scrim_p),
                palette.bg_modal,
                transparency_enabled,
                scale_factor,
            )
            .w(layout::MODAL_STANDARD_WIDTH)
            .p(px(20.0))
            .rounded(radius::ROW)
            .border_1()
            .border_color(palette.border_subtle)
            .flex()
            .flex_col()
            .gap(space::MD)
            .child(
                apply_scale(div(), scale::BODY_SEMIBOLD)
                    .relative()
                    .text_color(palette.text_primary)
                    .child(cjk_inline_label("重命名对话")),
            )
            .child(
                apply_scale(div(), scale::UI)
                    .relative()
                    .w_full()
                    .h(height::FIELD)
                    .px(space::LG)
                    .rounded(radius::CONTROL)
                    .border_1()
                    .border_color(palette.border_strong)
                    .bg(palette.bg_workspace)
                    .text_color(palette.text_primary)
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(SharedString::from(title_text.to_owned())),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .justify_end()
                    .gap(space::SM)
                    .child(
                        apply_scale(div(), scale::UI)
                            .h(height::CONTROL)
                            .px(space::MD)
                            .rounded(radius::CONTROL)
                            .border_1()
                            .border_color(palette.border_strong)
                            .bg(palette.bg_workspace)
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .child(cjk_inline_label("取消")),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .h(height::CONTROL)
                            .px(space::LG)
                            .rounded(radius::CONTROL)
                            .bg(palette.accent_solid)
                            .text_color(palette.text_on_accent)
                            .flex()
                            .items_center()
                            .child(cjk_inline_label("保存")),
                    ),
            );
            root = root.child(
                render_frosted_scrim(
                    "rename-session-scrim-exit",
                    FrostedGlassSpec::scrim(&palette).with_opacity(rename_scrim_p),
                    palette.bg_scrim,
                    transparency_enabled,
                    scale_factor,
                )
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom_0()
                .flex()
                .items_center()
                .justify_center()
                .child(motion::apply_modal_motion(
                    inert_card,
                    rename_scrim_p,
                    scale_factor,
                    Vec::new(),
                )),
            );
        } else {
            self.last_rename_title = None;
        }

        root
    }
}
