use super::*;

impl ProvidersTabView {
    pub(super) fn render_detail_model_rows(
        &self,
        frame: DetailModelsFrame<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let DetailModelsFrame {
            catalog_models,
            is_configured,
            enabled_set,
            palette,
            detail_kbd,
            first_model_stop_idx,
            ..
        } = frame;
        let mut model_rows = div().w_full().flex().flex_col();
        if catalog_models.is_empty() {
            model_rows = model_rows.child(
                apply_scale(div(), scale::UI)
                    .py(space::SECTION)
                    .text_color(palette.text_muted)
                    .child("暂无匹配的可用模型"),
            );
        } else {
            for (row_idx, m) in catalog_models.iter().enumerate() {
                let full_id = format!("{}/{}", m.provider, m.id);
                let is_enabled = is_configured && enabled_set.contains(&full_id);
                let fid_row = full_id.clone();
                let fid_chk = full_id.clone();
                let row_id = SharedString::from(format!("provider-model-row-{}", m.id));
                let chk_id = SharedString::from(format!("provider-model-chk-{}", m.id));
                let tr_row = self.detail_tracker.clone();
                let row_track_key = SharedString::from(format!("detail-row-{row_idx}"));
                let display_name = if m.name.trim().is_empty() {
                    m.id.clone()
                } else {
                    m.name.clone()
                };
                let ctx_spec = format!(
                    "{} 上下文",
                    format_token_window(m.context_window.unwrap_or(262_144))
                );
                let chk_mark = motion::animated_checkbox_mark(
                    format!("prov-chk-{full_id}"),
                    is_enabled,
                    px(11.0),
                    palette.text_on_accent,
                    window,
                    cx,
                );
                let (chk_bg, chk_border) = motion::animated_checkbox_colors(
                    format!("prov-chk-box-{full_id}"),
                    is_enabled,
                    false,
                    &palette,
                    window,
                    cx,
                );
                let (row_hovered, row_hover_state) =
                    motion::hairline_hover_state(format!("provider-model-{full_id}"), window, cx);
                let row_border = if detail_kbd {
                    palette.border_subtle
                } else {
                    motion::hairline_hover_color(
                        format!("provider-model-{full_id}"),
                        is_configured && row_hovered,
                        palette.border_subtle,
                        palette.accent_solid,
                        window,
                        cx,
                    )
                };
                model_rows = model_rows.child(
                    div()
                        .id(row_id)
                        .w_full()
                        .h(px(52.0))
                        .border_b_1()
                        .border_color(row_border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(space::COMPONENT)
                        .active(move |s| {
                            if is_configured {
                                s.border_color(palette.accent_hover)
                            } else {
                                s
                            }
                        })
                        .on_hover(move |&is_hovered, _, cx| {
                            motion::PointerFlag::set(&row_hover_state, is_hovered, cx);
                        })
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.detail_kbd_active = false;
                            this.detail_selected_idx = first_model_stop_idx + row_idx;
                            this.detail_selected_target =
                                Some(DetailTarget::Model(fid_row.clone()));
                            this.detail_list_focus.focus(w, cx);
                            if is_configured {
                                this.toggle_builtin_model_enabled(fid_row.clone(), cx);
                            }
                        }))
                        .on_prepaint(move |bounds, _, _| tr_row.set(row_track_key.clone(), bounds))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(space::COMPONENT)
                                .child(
                                    div()
                                        .id(chk_id.clone())
                                        .test_support()
                                        .a11y_checkbox(
                                            chk_id,
                                            SharedString::from(format!("启用模型：{display_name}")),
                                            is_enabled,
                                        )
                                        .w(px(16.0))
                                        .h(px(16.0))
                                        .rounded(radius::CONTROL)
                                        .border_1()
                                        .opacity(if is_configured { 1.0 } else { 0.45 })
                                        .border_color(chk_border)
                                        .bg(chk_bg)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .flex_shrink_0()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.detail_kbd_active = false;
                                            if is_configured {
                                                this.toggle_builtin_model_enabled(
                                                    fid_chk.clone(),
                                                    cx,
                                                );
                                            }
                                            cx.stop_propagation();
                                        }))
                                        .children(chk_mark),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_end()
                                        .gap(space::COMPONENT)
                                        .child(
                                            apply_scale(div(), scale::BODY_MEDIUM)
                                                .truncate()
                                                .text_color(if is_enabled {
                                                    palette.text_primary
                                                } else {
                                                    palette.text_secondary
                                                })
                                                .child(SharedString::from(display_name)),
                                        )
                                        .child(
                                            apply_scale(div(), scale::UI)
                                                .pb(px(1.0))
                                                .truncate()
                                                .text_color(palette.text_muted)
                                                .child(SharedString::from(m.id.clone())),
                                        ),
                                ),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .flex_shrink_0()
                                .text_color(palette.text_muted)
                                .child(cjk_inline_label(ctx_spec)),
                        ),
                );
            }
        }

        model_rows
    }
    pub(super) fn trigger_detail_refresh_models(
        &mut self,
        refresh_failed_state: Entity<bool>,
        cx: &mut Context<Self>,
    ) {
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let res = client.refresh_models_catalog().await;
            let _ = client.refresh_models(None).await;
            let _ = weak.update(cx, |_, cx| {
                match res {
                    Ok(_) => {
                        refresh_failed_state.update(cx, |failed, _| *failed = false);
                        cx.emit(ProvidersTabEvent::Notice("模型目录已更新。".into()));
                    }
                    Err(err) => {
                        refresh_failed_state.update(cx, |failed, _| *failed = true);
                        cx.emit(ProvidersTabEvent::ErrorMessage(err.to_string()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_detail_models(
        &self,
        frame: DetailModelsFrame<'_>,
        model_rows: gpui::Div,
        refresh_failed_state: Entity<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let DetailModelsFrame {
            catalog_models,
            palette,
            detail_kbd,
            total_models_count,
            enabled_in_provider,
            first_model_stop_idx,
            ..
        } = frame;
        let has_detail_models = !catalog_models.is_empty();
        let refresh_failed = *refresh_failed_state.read(cx);
        let refresh_failed_for_click = refresh_failed_state.clone();
        let tr_hdr_search = self.detail_tracker.clone();
        let tr_hdr_refresh = self.detail_tracker.clone();
        let tr_hdr_add = self.detail_tracker.clone();
        div()
            .mt(layout::SETTINGS_GROUP_GAP)
            .w_full()
            .flex()
            .flex_col()
            .gap(space::INLINE)
            .child(
                div()
                    .w_full()
                    .h(px(28.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap(space::INLINE)
                            .child(
                                apply_scale(div(), scale::BODY_SEMIBOLD)
                                    .text_color(palette.text_primary)
                                    .child("可用模型"),
                            )
                            .child(
                                apply_scale(div(), scale::UI)
                                    .pb(px(1.0))
                                    .text_color(palette.text_muted)
                                    .child(SharedString::from(format!(
                                        "{enabled_in_provider} / {total_models_count}"
                                    ))),
                            ),
                    )
                    .child(
                        div()
                            .mr(px(-4.0))
                            .flex()
                            .items_center()
                            .gap(space::TIGHT)
                            .child(
                                div()
                                    .id("providers-hdr-search-btn")
                                    .test_support()
                                    .a11y_toggle_button(
                                        "providers-hdr-search-btn",
                                        "搜索模型",
                                        self.search_visible,
                                    )
                                    .track_focus(&self.hdr_search_btn_focus)
                                    .w(height::COMPACT)
                                    .h(height::COMPACT)
                                    .rounded(radius::CONTROL)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(move |s| {
                                        if detail_kbd {
                                            s
                                        } else {
                                            s.bg(palette.bg_item_hover)
                                        }
                                    })
                                    .active(|s| s.bg(palette.bg_active_press))
                                    .on_click(cx.listener(|this, ev: &gpui::ClickEvent, w, cx| {
                                        let from_kbd = matches!(ev, gpui::ClickEvent::Keyboard(_));
                                        this.detail_kbd_active = from_kbd;
                                        this.detail_last_pointer =
                                            from_kbd.then(|| w.mouse_position());
                                        this.search_visible = !this.search_visible;
                                        if this.search_visible {
                                            this.search_input.update(cx, |i, cx| i.focus(w, cx));
                                        }
                                        cx.notify();
                                    }))
                                    .on_prepaint(move |bounds, _, _| {
                                        tr_hdr_search.set("detail-hdr-search", bounds)
                                    })
                                    .child(
                                        Icon::new(IconName::Search)
                                            .size(px(14.0))
                                            .text_color(palette.text_secondary),
                                    ),
                            )
                            .child(
                                div()
                                    .id("providers-hdr-refresh-btn")
                                    .test_support()
                                    .a11y_button("providers-hdr-refresh-btn", "刷新模型目录")
                                    .track_focus(&self.hdr_refresh_btn_focus)
                                    .w(height::COMPACT)
                                    .h(height::COMPACT)
                                    .rounded(radius::CONTROL)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(move |s| {
                                        if detail_kbd {
                                            s
                                        } else {
                                            s.bg(palette.bg_item_hover)
                                        }
                                    })
                                    .active(|s| s.bg(palette.bg_active_press))
                                    .on_click(cx.listener(
                                        move |this, ev: &gpui::ClickEvent, w, cx| {
                                            let from_kbd =
                                                matches!(ev, gpui::ClickEvent::Keyboard(_));
                                            this.detail_kbd_active = from_kbd;
                                            this.detail_last_pointer =
                                                from_kbd.then(|| w.mouse_position());
                                            this.trigger_detail_refresh_models(
                                                refresh_failed_for_click.clone(),
                                                cx,
                                            );
                                        },
                                    ))
                                    .on_prepaint(move |bounds, _, _| {
                                        tr_hdr_refresh.set("detail-hdr-refresh", bounds)
                                    })
                                    .child(
                                        Icon::new(IconName::RefreshCw).size(px(14.0)).text_color(
                                            if refresh_failed {
                                                palette.status_danger
                                            } else {
                                                palette.text_secondary
                                            },
                                        ),
                                    ),
                            )
                            .child(
                                div()
                                    .id("providers-hdr-add-model-btn")
                                    .test_support()
                                    .a11y_button("providers-hdr-add-model-btn", "添加模型")
                                    .track_focus(&self.hdr_add_model_btn_focus)
                                    .w(height::COMPACT)
                                    .h(height::COMPACT)
                                    .rounded(radius::CONTROL)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(move |s| {
                                        if detail_kbd {
                                            s
                                        } else {
                                            s.bg(palette.bg_item_hover)
                                        }
                                    })
                                    .active(|s| s.bg(palette.bg_active_press))
                                    .on_key_down(cx.listener(
                                        move |this, ev: &KeyDownEvent, w, cx| {
                                            if ev.keystroke.modifiers != gpui::Modifiers::default()
                                            {
                                                return;
                                            }
                                            match ev.keystroke.key.as_str() {
                                                "left" => {
                                                    this.detail_selected_target =
                                                        Some(DetailTarget::ModelRefreshBtn);
                                                    this.detail_kbd_active = true;
                                                    this.detail_last_pointer =
                                                        Some(w.mouse_position());
                                                    this.detail_list_focus.focus(w, cx);
                                                    cx.stop_propagation();
                                                    cx.notify();
                                                }
                                                "down" if has_detail_models => {
                                                    this.detail_selected_idx = first_model_stop_idx;
                                                    this.detail_selected_target = None;
                                                    this.detail_kbd_active = true;
                                                    this.detail_last_pointer =
                                                        Some(w.mouse_position());
                                                    this.detail_list_focus.focus(w, cx);
                                                    scroll_dynamic_target_into_view(
                                                        &this.body_scroll,
                                                        &this.detail_tracker,
                                                        "detail-row-0",
                                                        16.0,
                                                        w,
                                                    );
                                                    cx.stop_propagation();
                                                    cx.notify();
                                                }
                                                _ => {}
                                            }
                                        },
                                    ))
                                    .on_click(cx.listener(|this, ev: &gpui::ClickEvent, w, cx| {
                                        let from_kbd = matches!(ev, gpui::ClickEvent::Keyboard(_));
                                        this.open_new_custom_provider_with_mode(from_kbd, w, cx);
                                    }))
                                    .on_prepaint(move |bounds, _, _| {
                                        tr_hdr_add.set("detail-hdr-add", bounds)
                                    })
                                    .child(
                                        Icon::new(IconName::Plus)
                                            .size(px(14.0))
                                            .text_color(palette.text_secondary),
                                    ),
                            ),
                    ),
            )
            .children(self.search_visible.then(|| {
                let search_focused = self
                    .search_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window);
                let search_focus_ent = self.search_input.clone();
                let tr_detail_search = self.detail_tracker.clone();
                div()
                    .id("providers-builtin-search-box")
                    .w_full()
                    .h(px(40.0))
                    .border_b_1()
                    .border_color(if search_focused {
                        palette.border_focus
                    } else {
                        palette.border_subtle
                    })
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .on_prepaint(move |bounds, _, _| {
                        tr_detail_search.set("detail-search-row", bounds)
                    })
                    .capture_action(cx.listener(move |this, _: &MoveDown, window, cx| {
                        if has_detail_models
                            && this
                                .search_input
                                .read(cx)
                                .focus_handle(cx)
                                .is_focused(window)
                            && !crate::sessions::input_is_composing(&this.search_input, window, cx)
                        {
                            this.detail_selected_idx = first_model_stop_idx;
                            this.detail_selected_target = None;
                            this.detail_kbd_active = true;
                            this.detail_last_pointer = Some(window.mouse_position());
                            this.detail_list_focus.focus(window, cx);
                            scroll_dynamic_target_into_view(
                                &this.body_scroll,
                                &this.detail_tracker,
                                "detail-row-0",
                                16.0,
                                window,
                            );
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .on_click(move |_, w, cx| {
                        search_focus_ent.focus_handle(cx).focus(w, cx);
                    })
                    .child(
                        Icon::new(IconName::Search)
                            .size(px(14.0))
                            .text_color(palette.text_muted),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.search_input)
                                .accessibility_id("providers-search-input")
                                .aria_label("筛选模型")
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .p_0(),
                        ),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .text_color(palette.text_muted)
                            .child(SharedString::from(format!(
                                "{} / {total_models_count}",
                                catalog_models.len()
                            ))),
                    )
                    .child(
                        div()
                            .id("providers-builtin-search-close")
                            .w(height::INLINE)
                            .h(height::INLINE)
                            .rounded(radius::CONTROL)
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(palette.bg_item_hover))
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.search_input.update(cx, |i, cx| i.set_value("", w, cx));
                                this.search_visible = false;
                                cx.notify();
                                cx.stop_propagation();
                            }))
                            .child(
                                Icon::new(IconName::X)
                                    .size(icon::SM)
                                    .text_color(palette.text_muted),
                            ),
                    )
            }))
            .child(model_rows)
    }
}
