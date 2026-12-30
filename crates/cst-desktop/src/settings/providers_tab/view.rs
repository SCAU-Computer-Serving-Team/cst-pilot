use super::*;

impl ProvidersTabView {
    pub(super) fn render_back_bar(
        &self,
        tracker: Option<KbdDynamicBoundsTracker>,
        kbd_active: bool,
        palette: &DesktopPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let back_focused = self.back_btn_focus.is_focused(window);
        let (hovered, hover_state) =
            motion::hairline_hover_state("providers-back-to-list", window, cx);
        let fg = if back_focused && kbd_active {
            palette.text_primary
        } else {
            motion::hairline_hover_color(
                "providers-back-to-list",
                hovered && !kbd_active,
                palette.text_secondary,
                palette.text_primary,
                window,
                cx,
            )
        };
        let mut btn = apply_scale(div(), scale::UI)
            .id("providers-back-to-list-btn")
            .test_support()
            .a11y_button("providers-back-to-list-btn", "返回提供商列表")
            .track_focus(&self.back_btn_focus)
            .ml(px(-4.0))
            .h(height::INLINE)
            .px(space::TIGHT)
            .rounded(radius::CONTROL)
            .text_color(fg)
            .flex()
            .items_center()
            .gap(space::DETAIL)
            .hover(move |s| {
                if kbd_active {
                    s
                } else {
                    s.bg(palette.bg_item_hover)
                }
            })
            .active(|s| {
                s.bg(palette.bg_active_press)
                    .text_color(palette.text_primary)
            })
            .on_hover(move |&is_hovered, _, cx| {
                motion::PointerFlag::set(&hover_state, is_hovered, cx);
            })
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if !ev.is_held
                    && ev.keystroke.modifiers == gpui::Modifiers::default()
                    && ev.keystroke.key.as_str() == "backspace"
                {
                    cx.stop_propagation();
                    this.return_to_provider_list(true, window, cx);
                }
            }))
            .on_click(cx.listener(|this, ev: &gpui::ClickEvent, window, cx| {
                let from_kbd = matches!(ev, gpui::ClickEvent::Keyboard(_));
                this.return_to_provider_list(from_kbd, window, cx);
            }))
            .child(Icon::new(IconName::ArrowLeft).size(px(14.0)).text_color(fg))
            .child(cjk_inline_label("提供商"));
        if let Some(tr) = tracker {
            btn = btn.on_prepaint(move |bounds, _, _| tr.set("back-btn", bounds));
        }
        div().w_full().flex().items_center().child(btn)
    }
    fn render_editor(
        &mut self,
        frame: ProvidersFrame<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ProvidersTabRoot {
        let ProvidersFrame {
            palette,
            mono_family,
            kbd_style,
            slide_opacity,
            slide_dx,
            ..
        } = frame;
        self.editor_tracker.clear();
        let editor_kbd = self.editor_kbd_active;
        div()
            .id("settings-providers-tab")
            .test_support()
            .a11y_region("settings-providers-tab", "提供商设置")
            .w_full()
            .relative()
            .left(slide_dx)
            .opacity(slide_opacity)
            .track_focus(&self.editor_nav_focus)
            .flex()
            .flex_col()
            .gap(space::GROUP)
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.protocol_dropdown_open = false;
                    this.protocol_kbd_active = false;
                    this.editor_kbd_active = false;
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                if this.editor_kbd_active
                    && pointer_moved_past_threshold(&mut this.editor_last_pointer, ev.position)
                {
                    this.editor_kbd_active = false;
                    cx.notify();
                }
            }))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key.as_str() == "tab"
                    && !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.alt
                    && !ev.keystroke.modifiers.platform
                {
                    this.editor_kbd_active = true;
                    this.editor_last_pointer = Some(window.mouse_position());
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(Self::handle_editor_key_down))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::COMPONENT)
                    .child(self.render_back_bar(
                        Some(self.editor_tracker.clone()),
                        editor_kbd,
                        &palette,
                        window,
                        cx,
                    ))
                    .child(
                        apply_scale(div(), scale::TITLE)
                            .text_color(palette.text_primary)
                            .child("自定义提供商"),
                    ),
            )
            .child(self.render_custom_provider_editor(mono_family, &palette, window, cx))
            .child(render_gliding_dynamic_indicator(
                "providers-custom-editor",
                kbd_style,
                self.active_editor_kbd_spec(window),
                self.editor_tracker.clone(),
                &palette,
                window,
                cx,
            ))
    }
    pub(super) fn render_remove_credentials_section(
        &self,
        parent_tracker: Option<KbdDynamicBoundsTracker>,
        parent_kbd_active: bool,
        palette: &DesktopPalette,
        kbd_style: cst_client::KeyboardFocusStyleDto,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.remove_confirm_tracker.clear();
        let cancel_focused = self.remove_cancel_focus.is_focused(window);
        let confirm_focused = self.remove_confirm_focus.is_focused(window);
        let confirm_kbd_active = self.confirm_remove
            && self.remove_confirm_kbd_active
            && (cancel_focused || confirm_focused);
        let active_spec = confirm_kbd_active.then(|| {
            if confirm_focused {
                KbdDynamicSpec::control("rm-confirm", KbdRailPlacement::BottomCenter)
                    .with_tone(KbdTone::Danger)
            } else {
                KbdDynamicSpec::control("rm-cancel", KbdRailPlacement::BottomCenter)
            }
        });
        let right_el = if self.confirm_remove {
            let tr_cancel = self.remove_confirm_tracker.clone();
            let tr_confirm = self.remove_confirm_tracker.clone();
            div()
                .relative()
                .flex()
                .items_center()
                .gap(space::INLINE)
                .flex_shrink_0()
                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, w, cx| {
                    let cur = usize::from(this.remove_confirm_focus.is_focused(w));
                    match resolve_dialog_nav_key(
                        ev.keystroke.key.as_str(),
                        ev.keystroke.modifiers,
                        ev.is_held,
                        cur,
                        2,
                    ) {
                        DialogNavStep::Move(next) => {
                            this.remove_confirm_kbd_active = true;
                            this.remove_confirm_last_pointer = Some(w.mouse_position());
                            if next == 0 {
                                this.remove_cancel_focus.focus(w, cx);
                            } else {
                                this.remove_confirm_focus.focus(w, cx);
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }
                        DialogNavStep::Activate(_) => {
                            // Handled natively via each button's `.on_click(ClickEvent::Keyboard)`
                            // so pressing Enter/Space never double-fires on KeyDown + KeyUp.
                        }
                        DialogNavStep::TabActivated => {
                            this.remove_confirm_kbd_active = true;
                            this.remove_confirm_last_pointer = Some(w.mouse_position());
                            cx.notify();
                        }
                        DialogNavStep::Ignore => {}
                    }
                }))
                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                    if this.remove_confirm_kbd_active
                        && pointer_moved_past_threshold(
                            &mut this.remove_confirm_last_pointer,
                            ev.position,
                        )
                    {
                        this.remove_confirm_kbd_active = false;
                        cx.notify();
                    }
                }))
                .child(
                    apply_scale(div(), scale::UI)
                        .id("providers-remove-cancel-btn")
                        .test_support()
                        .a11y_button("providers-remove-cancel-btn", "取消移除")
                        .track_focus(&self.remove_cancel_focus)
                        .tab_index(0)
                        .h(height::COMPACT)
                        .px(space::INLINE)
                        .rounded(radius::CONTROL)
                        .text_color(palette.text_secondary)
                        .flex()
                        .items_center()
                        .hover(move |s| {
                            if confirm_kbd_active {
                                s
                            } else {
                                s.bg(palette.bg_item_hover).text_color(palette.text_primary)
                            }
                        })
                        .active(|s| s.bg(palette.bg_active_press))
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.cancel_remove_confirm(w, cx);
                        }))
                        .on_prepaint(move |bounds, _, _| tr_cancel.set("rm-cancel", bounds))
                        .child(cjk_inline_label("取消")),
                )
                .child(
                    apply_scale(div(), scale::UI_MEDIUM)
                        .id("providers-remove-confirm-btn")
                        .test_support()
                        .a11y_button("providers-remove-confirm-btn", "确认移除")
                        .track_focus(&self.remove_confirm_focus)
                        .tab_index(0)
                        .mr(px(-8.0))
                        .h(height::COMPACT)
                        .px(space::INLINE)
                        .rounded(radius::CONTROL)
                        .text_color(palette.status_danger)
                        .flex()
                        .items_center()
                        .hover(move |s| {
                            if confirm_kbd_active {
                                s
                            } else {
                                s.bg(palette.status_danger_subtle)
                            }
                        })
                        .active(|s| s.bg(palette.status_danger_subtle).opacity(0.85))
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.remove_active_provider_credentials(w, cx);
                        }))
                        .on_prepaint(move |bounds, _, _| tr_confirm.set("rm-confirm", bounds))
                        .child(cjk_inline_label(if self.saving {
                            "移除中…"
                        } else {
                            "确认移除"
                        })),
                )
                .child(render_gliding_dynamic_indicator(
                    "providers-remove-confirm",
                    kbd_style,
                    active_spec,
                    self.remove_confirm_tracker.clone(),
                    palette,
                    window,
                    cx,
                ))
                .into_any_element()
        } else {
            let mut btn = apply_scale(div(), scale::UI)
                .id("providers-remove-cred-btn")
                .test_support()
                .a11y_button("providers-remove-cred-btn", "移除")
                .track_focus(&self.remove_trigger_focus)
                .mr(px(-8.0))
                .h(height::COMPACT)
                .px(space::INLINE)
                .rounded(radius::CONTROL)
                .text_color(palette.status_danger)
                .flex()
                .items_center()
                .gap(space::DETAIL)
                .flex_shrink_0()
                .hover(move |s| {
                    if parent_kbd_active {
                        s
                    } else {
                        s.bg(palette.status_danger_subtle)
                    }
                })
                .active(|s| s.bg(palette.status_danger_subtle).opacity(0.85))
                .on_click(cx.listener(|this, _, w, cx| {
                    this.open_remove_confirm(w, cx);
                }))
                .child(
                    Icon::new(IconName::Trash)
                        .size(icon::SM)
                        .text_color(palette.status_danger),
                )
                .child(cjk_inline_label("移除"));
            if let Some(tr) = parent_tracker {
                btn = btn.on_prepaint(move |bounds, _, _| tr.set("rm-trigger", bounds));
            }
            btn.into_any_element()
        };

        div()
            .id("providers-remove-credentials-card-gawme")
            .test_support()
            .w_full()
            .h(px(44.0))
            .border_t_1()
            .border_color(palette.border_subtle)
            .flex()
            .items_center()
            .justify_between()
            .gap(space::SECTION)
            .child(
                apply_scale(div(), scale::CAPTION)
                    .min_w_0()
                    .truncate()
                    .text_color(palette.text_muted)
                    .child("移除后将隐藏该提供商下的关联模型"),
            )
            .child(right_el)
    }
}

impl Render for ProvidersTabView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_scope_from_snapshot();
        let theme_global = DesktopThemeGlobal::current(cx);
        let palette = theme_global.palette;
        let mono_family = theme_global.mono_font_family;
        let snap = self.client.snapshot();
        let kbd_style = snap.desktop_settings.keyboard_focus_style;
        let (slide_opacity, slide_dx) = self.page_slide.sample(window, cx);
        self.list_tracker.clear();
        let frame = ProvidersFrame {
            snap: &snap,
            palette,
            mono_family,
            kbd_style,
            slide_opacity,
            slide_dx,
        };

        // Custom / Inline Provider Editor (`FxSIA`)
        if self.creating_new_custom || self.inline_edit_mode {
            return self.render_editor(frame, window, cx);
        }
        // Add Provider Catalog (`FRRjK`)
        if self.adding_provider {
            return self.render_catalog(frame, window, cx);
        }
        // Built-in Provider Detail (`QOtGr` / `J9tNX3` / `xogtT`)
        if let Some(pid) = self.active_provider_id.clone() {
            return self.render_detail(frame, window, cx, &pid);
        }
        // Configured Providers List (`Q4QFim`)
        self.render_configured(frame, window, cx)
    }
}
