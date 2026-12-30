use super::*;
use crate::theme::icon;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModalWidth {
    /// `384px` (`$modal-width-compact`): confirm dialogs & single-input modals.
    Standard,
    /// `440px` (`$modal-width-wide`): multi-field forms & choice lists.
    Wide,
}

impl ModalWidth {
    pub(crate) fn px(self) -> gpui::Pixels {
        match self {
            Self::Standard => layout::MODAL_STANDARD_WIDTH,
            Self::Wide => layout::MODAL_WIDE_WIDTH,
        }
    }
}

/// Shared modal shell primitive enforcing the two canonical widths (`384px` / `440px`),
/// `20px` padding, `12px` vertical gap, `8px` radius, and full-window or workspace scrim.
pub(crate) struct ModalShell;

impl ModalShell {
    pub(crate) fn surface(
        id: impl Into<SharedString>,
        width: ModalWidth,
        scrim_progress: f32,
        palette: &DesktopPalette,
        transparency_enabled: bool,
        scale_factor: f32,
    ) -> gpui::Stateful<gpui::Div> {
        let id = id.into();
        let corner_r = f32::from(radius::ROW);
        render_frosted_surface(
            id,
            FrostedGlassSpec::modal(palette, corner_r).with_opacity(scrim_progress),
            palette.bg_modal,
            transparency_enabled,
            scale_factor,
        )
        .w(width.px())
        .p(layout::MODAL_PADDING)
        .rounded(radius::ROW)
        .border_1()
        .border_color(palette.border_subtle)
        .flex()
        .flex_col()
        .gap(layout::MODAL_GAP)
    }

    pub(crate) fn scrim(
        id: impl Into<SharedString>,
        scrim_progress: f32,
        palette: &DesktopPalette,
        transparency_enabled: bool,
        scale_factor: f32,
    ) -> gpui::Stateful<gpui::Div> {
        render_frosted_scrim(
            id.into(),
            FrostedGlassSpec::scrim(palette).with_opacity(scrim_progress),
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
    }

    pub(crate) fn workspace_scrim(
        id: impl Into<SharedString>,
        scrim_progress: f32,
        palette: &DesktopPalette,
        transparency_enabled: bool,
        scale_factor: f32,
    ) -> gpui::Stateful<gpui::Div> {
        render_frosted_scrim(
            id.into(),
            FrostedGlassSpec::workspace_scrim(palette).with_opacity(scrim_progress),
            palette.bg_scrim,
            transparency_enabled,
            scale_factor,
        )
        .rounded(radius::ROW)
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .flex()
        .items_center()
        .justify_center()
    }
}

// Focus restoration and Escape give credentials priority; keep the other dialog pending.
fn voice_prompt_visible(has_voice_prompt: bool, has_key_prompt: bool) -> bool {
    has_voice_prompt && !has_key_prompt
}

#[test]
fn credentials_defer_voice_prompt_until_dismissal() {
    assert!(!voice_prompt_visible(true, true));
    assert!(voice_prompt_visible(true, false));
    assert!(!voice_prompt_visible(false, false));
}

impl AppShell {
    pub(super) fn render_modal_stack(
        &mut self,
        mut root: ShellRoot,
        chrome: ShellChrome,
        frame: ModalStackFrame,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ShellRoot {
        let ModalStackFrame {
            kbd_style,
            web_locked,
            mono_family,
        } = frame;
        let ShellChrome {
            palette,
            transparency_enabled,
            scale_factor,
        } = chrome;
        // `384px` Sidebar Batch Delete Confirmation Dialog (`KvvVJ`)
        let sidebar_delete_open = self.sidebar_batch_delete_confirm.is_some();
        if let Some(ref confirm_state) = self.sidebar_batch_delete_confirm {
            self.last_sidebar_batch_delete_count = Some(confirm_state.targets.len().max(1));
        }
        let sidebar_delete_p = motion::surface_presence(
            "sidebar-batch-delete-scrim-p",
            sidebar_delete_open,
            motion::MODAL_OPEN,
            window,
            cx,
        );
        let sidebar_delete_nav = crate::theme::kbd_focus::use_dialog_action_nav(
            "sidebar-batch-delete",
            sidebar_delete_open,
            0,
            window,
            cx,
        );
        if let Some(ref confirm_state) = self.sidebar_batch_delete_confirm {
            let count = confirm_state.targets.len().max(1);
            let ent_cancel = entity.clone();
            let ent_backdrop = entity.clone();
            let ent_confirm = entity.clone();
            let on_cancel_rc: crate::theme::kbd_focus::DialogActionCallback =
                Rc::new(move |w, cx| {
                    ent_cancel.update(cx, |this, cx| {
                        let _ = this.dismiss_topmost_surface(w, cx);
                    });
                });
            let on_confirm_rc: crate::theme::kbd_focus::DialogActionCallback =
                Rc::new(move |w, cx| {
                    ent_confirm.update(cx, |this, cx| {
                        let Some(confirm) = this.sidebar_batch_delete_confirm.take() else {
                            return;
                        };
                        if confirm.clear_batch_mode {
                            this.sidebar_selected_ids.clear();
                            this.sidebar_batch_mode = false;
                        } else {
                            for id in &confirm.targets {
                                this.sidebar_selected_ids.remove(id);
                            }
                        }
                        this.restore_surface_focus(confirm.prior_focus, w, cx);
                        this.all_sessions_view.update(cx, |view, cx| {
                            view.delete_sessions_optimistic(confirm.targets, true, cx);
                        });
                        cx.notify();
                    });
                });
            let confirm_focus = sidebar_delete_nav.fallback_focus(1, cx);
            let focuses = [
                self.sidebar_batch_delete_cancel_focus.clone(),
                confirm_focus.clone(),
            ];
            sidebar_delete_nav.clear_tracker(cx);
            let kbd_active = sidebar_delete_nav.is_keyboard_active(cx);
            let tracker_cancel = sidebar_delete_nav.tracker(cx);
            let tracker_confirm = sidebar_delete_nav.tracker(cx);
            let kbd_overlay = sidebar_delete_nav.render_overlay(
                kbd_style,
                &focuses,
                [
                    crate::theme::kbd_focus::KbdTone::Neutral,
                    crate::theme::kbd_focus::KbdTone::Danger,
                ],
                false,
                &palette,
                window,
                cx,
            );
            let nav_move = sidebar_delete_nav.clone();
            let nav_key = sidebar_delete_nav.clone();
            let nav_click_cancel = sidebar_delete_nav.clone();
            let nav_click_confirm = sidebar_delete_nav.clone();
            let key_cancel = Rc::clone(&on_cancel_rc);
            let key_confirm = Rc::clone(&on_confirm_rc);
            let click_cancel = Rc::clone(&on_cancel_rc);
            let click_confirm = Rc::clone(&on_confirm_rc);

            let card = ModalShell::surface(
                "sidebar-batch-delete-modal",
                ModalWidth::Standard,
                sidebar_delete_p,
                &palette,
                transparency_enabled,
                scale_factor,
            )
            .test_support()
            .a11y_dialog(
                "sidebar-batch-delete-modal",
                format!("确认删除 {count} 个会话"),
            )
            .on_key_down(move |ev: &gpui::KeyDownEvent, w, cx| {
                if nav_key.handle_key_down(
                    ev,
                    &focuses,
                    false,
                    key_cancel.as_ref(),
                    key_confirm.as_ref(),
                    w,
                    cx,
                ) {
                    cx.stop_propagation();
                }
            })
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .child(
                        Icon::new(IconName::Trash)
                            .size(icon::MD)
                            .text_color(palette.status_danger),
                    )
                    .child(
                        apply_scale(div(), scale::BODY_SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child(cjk_inline_label(format!("删除 {count} 个会话？"))),
                    ),
            )
            .child(
                apply_scale(div(), scale::UI)
                    .relative()
                    .text_color(palette.text_secondary)
                    .child("删除后无法恢复。"),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(space::INLINE)
                    .child(
                        apply_scale(div(), scale::UI)
                            .id("sidebar-cancel-batch-delete-btn")
                            .test_support()
                            .track_focus(&self.sidebar_batch_delete_cancel_focus)
                            .tab_index(0)
                            .a11y_button("sidebar-cancel-batch-delete-btn", "取消")
                            .h(height::CONTROL)
                            .px(space::COMPONENT)
                            .rounded(radius::CONTROL)
                            .border_1()
                            .border_color(palette.border_strong)
                            .bg(palette.bg_workspace)
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(!kbd_active, |el| el.hover(|s| s.bg(palette.bg_surface)))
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
                            .id("sidebar-confirm-batch-delete-btn")
                            .test_support()
                            .track_focus(&confirm_focus)
                            .tab_index(0)
                            .a11y_button("sidebar-confirm-batch-delete-btn", "确认删除")
                            .h(height::CONTROL)
                            .px(space::COMPONENT)
                            .rounded(radius::CONTROL)
                            .bg(palette.status_danger_solid)
                            .text_color(palette.text_on_accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(!kbd_active, |el| {
                                el.hover(|s| s.bg(palette.status_danger_hover))
                            })
                            .on_click(move |_, w, cx| {
                                nav_click_confirm.clear_keyboard(w, cx);
                                click_confirm(w, cx);
                            })
                            .child(cjk_inline_label("确认删除"))
                            .on_prepaint(move |bounds, _, _| {
                                tracker_confirm.set(1, bounds);
                            }),
                    )
                    .child(kbd_overlay),
            );
            root = root.child(
                ModalShell::scrim(
                    "sidebar-batch-delete-scrim",
                    sidebar_delete_p,
                    &palette,
                    transparency_enabled,
                    scale_factor,
                )
                .test_support()
                .occlude()
                .on_mouse_move(move |ev, w, cx| nav_move.handle_mouse_move(ev, w, cx))
                .on_mouse_down(gpui::MouseButton::Left, move |_, w, cx| {
                    ent_backdrop.update(cx, |this, cx| {
                        let _ = this.dismiss_topmost_surface(w, cx);
                    });
                })
                .child(
                    div()
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(motion::apply_modal_motion(
                            card.focus_trap(
                                "sidebar-batch-delete-focus-trap",
                                &self.sidebar_batch_delete_trap_focus,
                            ),
                            sidebar_delete_p,
                            scale_factor,
                            Vec::new(),
                        )),
                ),
            );
        } else if sidebar_delete_p > 0.001 {
            let count = self.last_sidebar_batch_delete_count.unwrap_or(1);
            let inert_card = ModalShell::surface(
                "sidebar-batch-delete-modal-exit",
                ModalWidth::Standard,
                sidebar_delete_p,
                &palette,
                transparency_enabled,
                scale_factor,
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .child(
                        Icon::new(IconName::Trash)
                            .size(icon::MD)
                            .text_color(palette.status_danger),
                    )
                    .child(
                        apply_scale(div(), scale::BODY_SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child(cjk_inline_label(format!("删除 {count} 个会话？"))),
                    ),
            )
            .child(
                apply_scale(div(), scale::UI)
                    .relative()
                    .text_color(palette.text_secondary)
                    .child("删除后无法恢复。"),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(space::INLINE)
                    .child(
                        apply_scale(div(), scale::UI)
                            .h(height::CONTROL)
                            .px(space::COMPONENT)
                            .rounded(radius::CONTROL)
                            .border_1()
                            .border_color(palette.border_strong)
                            .bg(palette.bg_workspace)
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(cjk_inline_label("取消")),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .h(height::CONTROL)
                            .px(space::COMPONENT)
                            .rounded(radius::CONTROL)
                            .bg(palette.status_danger_solid)
                            .text_color(palette.text_on_accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(cjk_inline_label("确认删除")),
                    ),
            );
            root = root.child(
                ModalShell::scrim(
                    "sidebar-batch-delete-scrim-exit",
                    sidebar_delete_p,
                    &palette,
                    transparency_enabled,
                    scale_factor,
                )
                .child(motion::apply_modal_motion(
                    inert_card,
                    sidebar_delete_p,
                    scale_factor,
                    Vec::new(),
                )),
            );
        } else {
            self.last_sidebar_batch_delete_count = None;
        }

        // `384px` Title Generation / AI Rename Failure Dialog (`K3x72`)
        if let Some(ref tf_state) = self.title_failure_modal {
            self.last_title_failure = Some(tf_state.clone());
            self.last_title_failure_scroll_y = self.title_failure_list_scroll.offset().y;
        }
        let title_failure_p = motion::surface_presence(
            "title-failure-scrim-p",
            self.title_failure_modal.is_some(),
            motion::MODAL_OPEN,
            window,
            cx,
        );
        if let Some(ref tf_state) = self.title_failure_modal {
            let ent_dismiss = entity.clone();
            root = root.child(render_title_failure_dialog(
                tf_state,
                title_failure_p,
                kbd_style,
                &palette,
                transparency_enabled,
                scale_factor,
                &self.title_failure_trap_focus,
                &self.title_failure_ok_focus,
                &self.title_failure_list_scroll,
                move |w, cx| {
                    ent_dismiss.update(cx, |this, cx| {
                        let _ = this.dismiss_topmost_surface(w, cx);
                    });
                },
                window,
                cx,
            ));
        } else if title_failure_p > 0.001 {
            if let Some(ref tf_state) = self.last_title_failure {
                root = root.child(render_title_failure_dialog_inert(
                    tf_state,
                    title_failure_p,
                    self.last_title_failure_scroll_y,
                    &palette,
                    transparency_enabled,
                    scale_factor,
                ));
            }
        } else {
            self.last_title_failure = None;
            self.last_title_failure_scroll_y = px(0.0);
            self.title_failure_list_scroll
                .set_offset(gpui::point(px(0.0), px(0.0)));
        }

        // `384px` Missing Key Dialog (`e7fEty`)
        if let Some(ref mk_state) = self.missing_key_modal {
            self.last_missing_key = Some(mk_state.clone());
        }
        let missing_key_p = motion::surface_presence(
            "missing-key-scrim-p",
            self.missing_key_modal.is_some(),
            motion::MODAL_OPEN,
            window,
            cx,
        );
        let missing_key_nav = crate::theme::kbd_focus::use_dialog_action_nav(
            "missing-key",
            self.missing_key_modal.is_some(),
            0,
            window,
            cx,
        );
        if let Some(ref mk_state) = self.missing_key_modal {
            let ent_cancel = entity.clone();
            let ent_cfg = entity.clone();
            root = root.child(render_missing_key_dialog(
                mk_state,
                missing_key_p,
                kbd_style,
                missing_key_nav,
                &palette,
                transparency_enabled,
                scale_factor,
                &self.missing_key_trap_focus,
                &self.missing_key_cancel_focus,
                move |w, cx| {
                    ent_cancel.update(cx, |this, cx| {
                        let _ = this.dismiss_topmost_surface(w, cx);
                    });
                },
                move |w, cx| {
                    ent_cfg.update(cx, |this, cx| {
                        let Some(taken) = this.missing_key_modal.take() else {
                            return;
                        };
                        this.pending_return_session_id = Some(taken.return_session_id);
                        this.open_settings_route(Some(SettingsCategory::Providers), true, w, cx);
                    });
                },
                window,
                cx,
            ));
        } else if missing_key_p > 0.001 {
            if let Some(ref mk_state) = self.last_missing_key {
                root = root.child(render_missing_key_dialog_inert(
                    mk_state,
                    missing_key_p,
                    &palette,
                    transparency_enabled,
                    scale_factor,
                ));
            }
        } else {
            self.last_missing_key = None;
        }

        // `440px` Missing Voice Pack Guidance Dialog (`bmY2O`)
        let show_voice_pack = voice_prompt_visible(
            self.missing_voice_pack_modal.is_some(),
            self.missing_key_modal.is_some(),
        );
        if let Some(ref mv_state) = self.missing_voice_pack_modal {
            self.last_missing_voice_pack = Some(mv_state.clone());
        }
        let missing_voice_p = motion::surface_presence(
            "missing-voice-pack-scrim-p",
            show_voice_pack,
            motion::MODAL_OPEN,
            window,
            cx,
        );
        let missing_voice_nav = crate::theme::kbd_focus::use_dialog_action_nav(
            "missing-voice-pack",
            show_voice_pack,
            1,
            window,
            cx,
        );
        if show_voice_pack {
            let ent_cancel = entity.clone();
            let ent_go = entity.clone();
            root = root.child(render_missing_voice_pack_dialog(
                missing_voice_p,
                kbd_style,
                missing_voice_nav,
                &palette,
                transparency_enabled,
                scale_factor,
                &self.missing_voice_pack_trap_focus,
                &self.missing_voice_pack_cancel_focus,
                move |w, cx| {
                    ent_cancel.update(cx, |this, cx| {
                        let _ = this.dismiss_topmost_surface(w, cx);
                    });
                },
                move |w, cx| {
                    ent_go.update(cx, |this, cx| {
                        this.missing_voice_pack_modal = None;
                        this.open_settings_route(Some(SettingsCategory::Voice), true, w, cx);
                    });
                },
                window,
                cx,
            ));
        } else if missing_voice_p > 0.001 && self.missing_key_modal.is_none() {
            if self.last_missing_voice_pack.is_some() {
                root = root.child(render_missing_voice_pack_dialog_inert(
                    missing_voice_p,
                    &palette,
                    transparency_enabled,
                    scale_factor,
                ));
            }
        } else {
            self.last_missing_voice_pack = None;
        }

        // `384px` Software Update Dialog (`kOm7J` / `TqiZo`)
        let update_dialog_open = self.update_dialog.open || self.update_dialog.handoff_locked;
        let update_notes_md = if update_dialog_open {
            let notes_text = effective_release_notes(self.snapshot.update_state.as_deref());
            let notes_md_state =
                self.update_notes_markdown
                    .sync_entry("update-dialog-notes", notes_text, cx);
            self.last_update_dialog = Some(UpdateDialogInertSnapshot::capture(
                &self.update_dialog,
                self.snapshot.update_state.as_deref(),
                notes_md_state.clone(),
            ));
            Some(notes_md_state)
        } else {
            None
        };
        let update_dialog_p = motion::surface_presence(
            "update-dialog-scrim-p",
            update_dialog_open,
            motion::MODAL_OPEN,
            window,
            cx,
        );
        let update_interactive = update_dialog_open
            && !self.update_dialog.handoff_locked
            && !self.update_dialog.launch_pending;
        let update_nav = crate::theme::kbd_focus::use_dialog_action_nav(
            "update-dialog",
            update_interactive,
            0,
            window,
            cx,
        );
        if let Some(ref notes_md_state) = update_notes_md {
            self.update_dialog_render_count
                .set(self.update_dialog_render_count.get() + 1);
            let ent_later = entity.clone();
            let ent_prep = entity.clone();
            let ent_canc = entity.clone();
            let ent_lnch = entity.clone();
            root = root.child(render_update_dialog(
                update_dialog_p,
                &self.update_dialog,
                self.snapshot.update_state.as_deref(),
                notes_md_state,
                mono_family,
                &palette,
                transparency_enabled,
                scale_factor,
                kbd_style,
                update_nav,
                &self.update_trap_focus,
                &self.update_dismiss_focus,
                move |w, cx| {
                    ent_later.update(cx, |this, cx| {
                        let _ = this.dismiss_topmost_surface(w, cx);
                    });
                },
                move |_, cx| {
                    ent_prep.update(cx, |this, cx| this.trigger_update_prepare(cx));
                },
                move |_, cx| {
                    ent_canc.update(cx, |this, cx| this.trigger_update_cancel(cx));
                },
                move |w, cx| {
                    ent_lnch.update(cx, |this, cx| this.trigger_update_launch_handoff(w, cx));
                },
                window,
                cx,
            ));
        } else if update_dialog_p > 0.001 {
            if let Some(ref snap) = self.last_update_dialog {
                root = root.child(render_update_dialog_inert(
                    snap,
                    update_dialog_p,
                    &palette,
                    transparency_enabled,
                    scale_factor,
                ));
            }
        } else {
            self.last_update_dialog = None;
            self.update_notes_markdown.clear();
        }

        // Unsent draft confirmation before switching to Web mode (`384px`, `r: 8px`, `p: 20px`, `gap: 12px`)
        let web_confirm_p = motion::surface_presence(
            "web-switch-confirm-scrim-p",
            self.web_switch_confirm.is_some(),
            motion::MODAL_OPEN,
            window,
            cx,
        );
        let web_switch_nav = crate::theme::kbd_focus::use_dialog_action_nav(
            "web-switch-confirm",
            self.web_switch_confirm.is_some(),
            0,
            window,
            cx,
        );
        if self.web_switch_confirm.is_some() {
            let ent_cancel = entity.clone();
            let ent_proceed = entity.clone();
            let on_cancel_rc: crate::theme::kbd_focus::DialogActionCallback =
                Rc::new(move |w, cx| {
                    ent_cancel.update(cx, |this, cx| {
                        let _ = this.dismiss_topmost_surface(w, cx);
                    });
                });
            let on_proceed_rc: crate::theme::kbd_focus::DialogActionCallback =
                Rc::new(move |w, cx| {
                    ent_proceed.update(cx, |this, cx| {
                        let pen_dev = this.web_switch_confirm.as_ref().is_some_and(|c| c.pen_dev);
                        this.trigger_open_web(true, pen_dev, w, cx);
                    });
                });
            let confirm_focus = web_switch_nav.fallback_focus(1, cx);
            let focuses = [self.web_switch_cancel_focus.clone(), confirm_focus.clone()];
            web_switch_nav.clear_tracker(cx);
            let kbd_active = web_switch_nav.is_keyboard_active(cx);
            let tracker_cancel = web_switch_nav.tracker(cx);
            let tracker_confirm = web_switch_nav.tracker(cx);
            let kbd_overlay = web_switch_nav.render_overlay(
                kbd_style,
                &focuses,
                [
                    crate::theme::kbd_focus::KbdTone::Neutral,
                    crate::theme::kbd_focus::KbdTone::Accent,
                ],
                false,
                &palette,
                window,
                cx,
            );
            let nav_move = web_switch_nav.clone();
            let nav_key = web_switch_nav.clone();
            let nav_click_cancel = web_switch_nav.clone();
            let nav_click_proceed = web_switch_nav.clone();
            let key_cancel = Rc::clone(&on_cancel_rc);
            let key_proceed = Rc::clone(&on_proceed_rc);
            let click_cancel = Rc::clone(&on_cancel_rc);
            let click_proceed = Rc::clone(&on_proceed_rc);

            root = root.child(
                ModalShell::scrim(
                    "web-switch-confirm-scrim",
                    web_confirm_p,
                    &palette,
                    transparency_enabled,
                    scale_factor,
                )
                .occlude()
                .on_mouse_move(move |ev, w, cx| nav_move.handle_mouse_move(ev, w, cx))
                .child(motion::apply_modal_motion(
                    ModalShell::surface(
                        "web-switch-confirm-card",
                        ModalWidth::Standard,
                        web_confirm_p,
                        &palette,
                        transparency_enabled,
                        scale_factor,
                    )
                    .test_support()
                    .a11y_dialog("web-switch-confirm-card", "切换到网页端确认")
                    .on_key_down(move |ev, w, cx| {
                        if nav_key.handle_key_down(
                            ev,
                            &focuses,
                            false,
                            key_cancel.as_ref(),
                            key_proceed.as_ref(),
                            w,
                            cx,
                        ) {
                            cx.stop_propagation();
                        }
                    })
                    .focus_trap("web-switch-confirm-trap", &self.web_switch_trap_focus)
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .gap(space::INLINE)
                            .child(
                                apply_scale(div(), scale::BODY_SEMIBOLD)
                                    .text_color(palette.text_primary)
                                    .child(cjk_inline_label("切换到网页端？")),
                            )
                            .child(
                                apply_scale(div(), scale::UI)
                                    .text_color(palette.text_secondary)
                                    .child("当前存在未发送草稿或待确认消息。切换至网页端期间桌面输入框将暂时锁定。"),
                            ),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .justify_end()
                            .gap(space::INLINE)
                            .child(
                                apply_scale(div(), scale::UI)
                                    .id("web-switch-cancel-btn")
                                    .test_support()
                                    .a11y_button("web-switch-cancel-btn", "取消")
                                    .track_focus(&self.web_switch_cancel_focus)
                                    .tab_index(0)
                                    .h(height::CONTROL)
                                    .px(space::COMPONENT)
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
                                    .id("web-switch-confirm-btn")
                                    .test_support()
                                    .a11y_button("web-switch-confirm-btn", "继续切换")
                                    .track_focus(&confirm_focus)
                                    .tab_index(0)
                                    .h(height::CONTROL)
                                    .px(space::SECTION)
                                    .rounded(radius::CONTROL)
                                    .bg(palette.accent_solid)
                                    .text_color(palette.text_on_accent)
                                    .flex()
                                    .items_center()
                                    .when(!kbd_active, |el| {
                                        el.hover(|s| s.bg(palette.accent_hover))
                                    })
                                    .on_click(move |_, w, cx| {
                                        nav_click_proceed.clear_keyboard(w, cx);
                                        click_proceed(w, cx);
                                    })
                                    .child(cjk_inline_label("继续切换"))
                                    .on_prepaint(move |bounds, _, _| {
                                        tracker_confirm.set(1, bounds);
                                    }),
                            )
                            .child(kbd_overlay),
                    ),
                    web_confirm_p,
                    scale_factor,
                    Vec::new(),
                )),
            );
        } else if web_confirm_p > 0.001 {
            let inert_card = ModalShell::surface(
                "web-switch-confirm-card-exit",
                ModalWidth::Standard,
                web_confirm_p,
                &palette,
                transparency_enabled,
                scale_factor,
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(space::INLINE)
                    .child(
                        apply_scale(div(), scale::BODY_SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child(cjk_inline_label("切换到网页端？")),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .text_color(palette.text_secondary)
                            .child("当前存在未发送草稿或待确认消息。切换至网页端期间桌面输入框将暂时锁定。"),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .justify_end()
                    .gap(space::INLINE)
                    .child(
                        apply_scale(div(), scale::UI)
                            .h(height::CONTROL)
                            .px(space::COMPONENT)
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
                            .px(space::SECTION)
                            .rounded(radius::CONTROL)
                            .bg(palette.accent_solid)
                            .text_color(palette.text_on_accent)
                            .flex()
                            .items_center()
                            .child(cjk_inline_label("继续切换")),
                    ),
            );
            root = root.child(
                ModalShell::scrim(
                    "web-switch-confirm-scrim-exit",
                    web_confirm_p,
                    &palette,
                    transparency_enabled,
                    scale_factor,
                )
                .child(motion::apply_modal_motion(
                    inert_card,
                    web_confirm_p,
                    scale_factor,
                    Vec::new(),
                )),
            );
        }

        // `WebActive` takeover lock (`WO6NQ`)
        let web_lock_p = motion::surface_presence(
            "web-active-scrim-p",
            web_locked,
            motion::MODAL_OPEN,
            window,
            cx,
        );
        let web_lock_nav = crate::theme::kbd_focus::use_dialog_action_nav(
            "web-active-lock",
            web_locked,
            1,
            window,
            cx,
        );
        if web_locked {
            let ent_open = entity.clone();
            let ent_back = entity.clone();
            root = root.child(render_web_active_lock_overlay(
                web_lock_p,
                kbd_style,
                web_lock_nav,
                &palette,
                transparency_enabled,
                scale_factor,
                &self.web_lock_trap_focus,
                &self.web_lock_switch_focus,
                move |w, cx| {
                    ent_open.update(cx, |this, cx| {
                        // Always mint a fresh single-use ticket when re-opening browser in WebActive.
                        let pen_dev = this.web_open_in_pen_dev;
                        this.trigger_open_web(true, pen_dev, w, cx);
                    });
                },
                move |w, cx| {
                    ent_back.update(cx, |this, cx| this.trigger_close_web(w, cx));
                },
                window,
                cx,
            ));
        } else if web_lock_p > 0.001 {
            root = root.child(render_web_active_lock_overlay_inert(
                web_lock_p,
                &palette,
                transparency_enabled,
                scale_factor,
            ));
        }

        // Exit confirmation dialog (`pFooK`) — sits topmost so user can always safely exit even during `WebActive`
        if let Some(ref dialog) = self.exit_dialog {
            self.last_exit_dialog = Some((dialog.report.clone(), dialog.exiting));
        }
        let exit_dialog_p = motion::surface_presence(
            "exit-dialog-scrim-p",
            self.exit_dialog.is_some(),
            motion::MODAL_OPEN,
            window,
            cx,
        );
        let exit_nav = crate::theme::kbd_focus::use_dialog_action_nav(
            "exit-dialog",
            self.exit_dialog.is_some(),
            0,
            window,
            cx,
        );
        if let Some(ref dialog) = self.exit_dialog {
            let ent_cancel = entity.clone();
            let ent_confirm = entity.clone();
            root = root.child(render_exit_confirm_dialog(
                &dialog.report,
                dialog.exiting,
                exit_dialog_p,
                kbd_style,
                exit_nav,
                &palette,
                transparency_enabled,
                scale_factor,
                &self.exit_trap_focus,
                &self.exit_cancel_focus,
                &self.exit_confirm_focus,
                move |w, cx| {
                    ent_cancel.update(cx, |this, cx| {
                        let _ = this.dismiss_topmost_surface(w, cx);
                    });
                },
                move |w, cx| {
                    ent_confirm.update(cx, |this, cx| this.execute_final_shutdown(w, cx));
                },
                window,
                cx,
            ));
        } else if exit_dialog_p > 0.001 {
            if let Some((ref report, exiting)) = self.last_exit_dialog {
                root = root.child(render_exit_confirm_dialog_inert(
                    report,
                    exiting,
                    exit_dialog_p,
                    &palette,
                    transparency_enabled,
                    scale_factor,
                ));
            }
        } else {
            self.last_exit_dialog = None;
        }

        root
    }
}
