use super::*;

impl ProvidersTabView {
    pub(super) fn render_catalog(
        &mut self,
        frame: ProvidersFrame<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ProvidersTabRoot {
        let ProvidersFrame {
            snap,
            palette,
            kbd_style,
            slide_opacity,
            slide_dx,
            ..
        } = frame;
        let providers = snap
            .auth_providers
            .as_ref()
            .map(|p| p.as_slice())
            .unwrap_or(&[]);
        let query = self.add_search_input.read(cx).value().trim().to_lowercase();
        let available: Vec<_> = providers
            .iter()
            .filter(|p| p.id != "cstoa" && p.configured != Some(true) && !p.requires_login)
            .filter(|p| {
                query.is_empty()
                    || p.name.to_lowercase().contains(&query)
                    || p.id.to_lowercase().contains(&query)
            })
            .collect();
        let total_avail = available.len();
        const ADD_COLLAPSED_LIMIT: usize = 8;
        let can_collapse = query.is_empty() && total_avail > ADD_COLLAPSED_LIMIT;
        let visible_avail: Vec<_> = if can_collapse && !self.providers_expanded {
            available
                .iter()
                .take(ADD_COLLAPSED_LIMIT)
                .copied()
                .collect()
        } else {
            available
        };
        #[derive(Clone)]
        enum AddCatalogTarget {
            Custom,
            SearchInput,
            Provider(String),
            ToggleExpand,
        }
        // Keyboard nav list: 0 = 自定义提供商, 1 = 搜索输入框, 2.. = providers, trailing = 查看全部/收起
        let mut kbd_targets: Vec<AddCatalogTarget> = Vec::with_capacity(visible_avail.len() + 3);
        kbd_targets.push(AddCatalogTarget::Custom);
        kbd_targets.push(AddCatalogTarget::SearchInput);
        for p in &visible_avail {
            kbd_targets.push(AddCatalogTarget::Provider(p.id.clone()));
        }
        if can_collapse {
            kbd_targets.push(AddCatalogTarget::ToggleExpand);
        }
        let total_kbd_items = kbd_targets.len();
        let clamped_idx = self
            .list_selected_idx
            .min(total_kbd_items.saturating_sub(1));
        let list_focused = self.list_focus.is_focused(window);
        let back_focused = self.back_btn_focus.is_focused(window);
        let refresh_focused = self.add_refresh_focus.is_focused(window);
        let active_spec = if self.list_kbd_active && back_focused {
            Some(KbdDynamicSpec::control(
                "back-btn",
                KbdRailPlacement::BottomCenter,
            ))
        } else if self.list_kbd_active && refresh_focused {
            Some(KbdDynamicSpec::control(
                "add-refresh-btn",
                KbdRailPlacement::BottomCenter,
            ))
        } else if list_focused && self.list_kbd_active && total_kbd_items > 0 {
            let key = match kbd_targets[clamped_idx] {
                AddCatalogTarget::Custom => "add-row-0".to_owned(),
                AddCatalogTarget::SearchInput => "add-row-search".to_owned(),
                AddCatalogTarget::Provider(_) => format!("add-row-{clamped_idx}"),
                AddCatalogTarget::ToggleExpand => "add-row-expand".to_owned(),
            };
            Some(KbdDynamicSpec::hairline_row(key))
        } else {
            None
        };
        let kbd_active = self.list_kbd_active;
        let search_focused = self
            .add_search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let search_focus_ent = self.add_search_input.clone();

        let tr_custom = self.list_tracker.clone();
        let custom_kbd_selected = list_focused && kbd_active && clamped_idx == 0;
        let (custom_hovered, custom_hover_state) =
            motion::hairline_hover_state("providers-add-custom", window, cx);
        let custom_t = motion::hairline_hover_progress(
            "providers-add-custom",
            custom_hovered && !kbd_active,
            window,
            cx,
        );
        let custom_border = if kbd_active {
            palette.border_subtle
        } else {
            motion::lerp_hsla(palette.border_subtle, palette.accent_solid, custom_t)
        };
        let custom_action_fg = if custom_kbd_selected {
            palette.text_primary
        } else if kbd_active {
            palette.text_secondary
        } else {
            motion::lerp_hsla(palette.text_secondary, palette.text_primary, custom_t)
        };
        let custom_row = div()
            .id("providers-add-custom-row")
            .test_support()
            .a11y_button(
                "providers-add-custom-row",
                "自定义提供商，兼容 OpenAI / Anthropic / Gemini API",
            )
            .w_full()
            .h(px(52.0))
            .border_b_1()
            .border_color(custom_border)
            .flex()
            .items_center()
            .justify_between()
            .gap(space::LG)
            .active(|s| s.border_color(palette.accent_hover))
            .on_hover(move |&is_hovered, _, cx| {
                motion::PointerFlag::set(&custom_hover_state, is_hovered, cx);
            })
            .on_click(cx.listener(|this, _, w, cx| {
                this.list_kbd_active = false;
                this.open_new_custom_provider_with_mode(false, w, cx);
            }))
            .on_prepaint(move |bounds, _, _| tr_custom.set("add-row-0", bounds))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::MD)
                    .min_w_0()
                    .child(
                        apply_scale(div(), scale::BODY)
                            .text_color(palette.text_primary)
                            .child("自定义提供商"),
                    )
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .pt(px(2.0))
                            .truncate()
                            .text_color(palette.text_muted)
                            .child("兼容 OpenAI / Anthropic / Gemini API"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::XS)
                    .flex_shrink_0()
                    .text_color(custom_action_fg)
                    .child(apply_scale(div(), scale::UI).child(cjk_inline_label("配置")))
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .size(px(14.0))
                            .text_color(custom_action_fg),
                    ),
            );

        let mut avail_rows = div().w_full().flex().flex_col();
        if visible_avail.is_empty() {
            avail_rows = avail_rows.child(
                apply_scale(div(), scale::UI)
                    .py(space::LG)
                    .text_color(palette.text_muted)
                    .child("暂无匹配的提供商"),
            );
        } else {
            for (idx, prov) in visible_avail.iter().enumerate() {
                let pid = prov.id.clone();
                let tr = self.list_tracker.clone();
                let row_slot = idx + 2;
                let track_key = SharedString::from(format!("add-row-{row_slot}"));
                let row_id = SharedString::from(format!("provider-add-row-{pid}"));
                let row_kbd_selected = list_focused && kbd_active && clamped_idx == row_slot;
                let auth_hint = if prov.supports_oauth && prov.supports_api_key {
                    "OAuth · API Key"
                } else if prov.supports_oauth {
                    "OAuth"
                } else {
                    "API Key"
                };
                let (row_hovered, row_hover_state) =
                    motion::hairline_hover_state(format!("providers-add-{pid}"), window, cx);
                let row_t = motion::hairline_hover_progress(
                    format!("providers-add-{pid}"),
                    row_hovered && !kbd_active,
                    window,
                    cx,
                );
                let row_border = if kbd_active {
                    palette.border_subtle
                } else {
                    motion::lerp_hsla(palette.border_subtle, palette.accent_solid, row_t)
                };
                let row_action_fg = if row_kbd_selected {
                    palette.text_primary
                } else if kbd_active {
                    palette.text_secondary
                } else {
                    motion::lerp_hsla(palette.text_secondary, palette.text_primary, row_t)
                };
                avail_rows = avail_rows.child(
                    div()
                        .id(row_id.clone())
                        .test_support()
                        .a11y_listitem(row_id, format!("{}（{auth_hint}）", prov.name), false)
                        .w_full()
                        .h(px(48.0))
                        .border_b_1()
                        .border_color(row_border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(space::LG)
                        .active(|s| s.border_color(palette.accent_hover))
                        .on_hover(move |&is_hovered, _, cx| {
                            motion::PointerFlag::set(&row_hover_state, is_hovered, cx);
                        })
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.list_kbd_active = false;
                            this.select_provider(pid.clone(), false, w, cx);
                        }))
                        .on_prepaint(move |bounds, _, _| tr.set(track_key.clone(), bounds))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(space::MD)
                                .min_w_0()
                                .child(
                                    apply_scale(div(), scale::BODY)
                                        .truncate()
                                        .text_color(palette.text_primary)
                                        .child(SharedString::from(prov.name.clone())),
                                )
                                .child(
                                    apply_scale(div(), scale::CAPTION)
                                        .pt(px(2.0))
                                        .flex_shrink_0()
                                        .text_color(palette.text_muted)
                                        .child(auth_hint),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(space::XS)
                                .flex_shrink_0()
                                .text_color(row_action_fg)
                                .child(
                                    apply_scale(div(), scale::UI).child(cjk_inline_label("连接")),
                                )
                                .child(
                                    Icon::new(IconName::ChevronRight)
                                        .size(px(14.0))
                                        .text_color(row_action_fg),
                                ),
                        ),
                );
            }
            if can_collapse {
                let expanded = self.providers_expanded;
                let expand_slot = visible_avail.len() + 2;
                let expand_kbd_selected = list_focused && kbd_active && clamped_idx == expand_slot;
                let tr_exp = self.list_tracker.clone();
                let toggle_label = if expanded {
                    SharedString::from("收起列表")
                } else {
                    SharedString::from(format!("查看全部提供商（{total_avail}）"))
                };
                let (exp_hovered, exp_hover_state) =
                    motion::hairline_hover_state("providers-add-expand", window, cx);
                let exp_t = motion::hairline_hover_progress(
                    "providers-add-expand",
                    exp_hovered && !kbd_active,
                    window,
                    cx,
                );
                let exp_border = if kbd_active {
                    palette.border_subtle
                } else {
                    motion::lerp_hsla(palette.border_subtle, palette.accent_solid, exp_t)
                };
                let exp_fg = if expand_kbd_selected {
                    palette.text_primary
                } else if kbd_active {
                    palette.text_secondary
                } else {
                    motion::lerp_hsla(palette.text_secondary, palette.text_primary, exp_t)
                };
                avail_rows = avail_rows.child(
                    apply_scale(div(), scale::UI)
                        .id("providers-toggle-expand-btn")
                        .test_support()
                        .a11y_button("providers-toggle-expand-btn", toggle_label.clone())
                        .w_full()
                        .h(height::HEADER)
                        .border_b_1()
                        .border_color(exp_border)
                        .text_color(exp_fg)
                        .flex()
                        .items_center()
                        .gap(space::SM)
                        .active(|s| {
                            s.border_color(palette.accent_hover)
                                .text_color(palette.text_primary)
                        })
                        .on_hover(move |&is_hovered, _, cx| {
                            motion::PointerFlag::set(&exp_hover_state, is_hovered, cx);
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.list_kbd_active = false;
                            this.providers_expanded = !this.providers_expanded;
                            cx.notify();
                        }))
                        .on_prepaint(move |bounds, _, _| tr_exp.set("add-row-expand", bounds))
                        .child(cjk_inline_label(toggle_label))
                        .child(motion::animated_chevron(
                            "prov-add-expand-chevron",
                            expanded,
                            false,
                            px(14.0),
                            exp_fg,
                            window,
                            cx,
                        )),
                );
            }
        }

        let has_visible_avail = !visible_avail.is_empty();
        let tr_refresh = self.list_tracker.clone();
        div()
            .id("settings-providers-tab")
            .test_support()
            .a11y_region("settings-providers-tab", "添加提供商")
            .relative()
            .left(slide_dx)
            .opacity(slide_opacity)
            .track_focus(&self.list_focus)
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, w, cx| {
                if ev.keystroke.key.as_str() == "tab"
                    && !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.alt
                    && !ev.keystroke.modifiers.platform
                {
                    this.list_kbd_active = true;
                    this.list_last_pointer = Some(w.mouse_position());
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, w, cx| {
                if !this.list_focus.is_focused(w) {
                    return;
                }
                if !ev.is_held
                    && ev.keystroke.modifiers == gpui::Modifiers::default()
                    && ev.keystroke.key.as_str() == "backspace"
                {
                    cx.stop_propagation();
                    this.return_to_provider_list(true, w, cx);
                    return;
                }
                let cur = this
                    .list_selected_idx
                    .min(kbd_targets.len().saturating_sub(1));
                if ev.keystroke.modifiers == gpui::Modifiers::default()
                    && ev.keystroke.key.as_str() == "up"
                    && cur == 0
                {
                    this.list_kbd_active = false;
                    cx.stop_propagation();
                    cx.emit(ProvidersTabEvent::ReturnToTabBar);
                    cx.notify();
                    return;
                }
                match resolve_menu_nav_key(
                    ev.keystroke.key.as_str(),
                    ev.keystroke.modifiers,
                    ev.is_held,
                    cur,
                    kbd_targets.len(),
                    false,
                ) {
                    KbdMenuStep::Move(next) => {
                        this.list_selected_idx = next;
                        this.list_kbd_active = true;
                        this.list_last_pointer = Some(w.mouse_position());
                        let scroll_key = match kbd_targets.get(next) {
                            Some(AddCatalogTarget::SearchInput) => "add-row-search".to_owned(),
                            Some(AddCatalogTarget::ToggleExpand) => "add-row-expand".to_owned(),
                            _ => format!("add-row-{next}"),
                        };
                        scroll_dynamic_target_into_view(
                            &this.body_scroll,
                            &this.list_tracker,
                            scroll_key,
                            16.0,
                            w,
                        );
                        cx.stop_propagation();
                        cx.notify();
                    }
                    KbdMenuStep::Activate(idx) => {
                        cx.stop_propagation();
                        match kbd_targets.get(idx) {
                            Some(AddCatalogTarget::Custom) => {
                                this.open_new_custom_provider_with_mode(true, w, cx)
                            }
                            Some(AddCatalogTarget::SearchInput) => {
                                if ev.keystroke.key.as_str() == "enter" {
                                    this.list_kbd_active = false;
                                    this.add_search_input.update(cx, |i, cx| i.focus(w, cx));
                                    cx.notify();
                                }
                            }
                            Some(AddCatalogTarget::Provider(pid)) => {
                                this.select_provider(pid.clone(), true, w, cx)
                            }
                            Some(AddCatalogTarget::ToggleExpand) => {
                                let expanding = !this.providers_expanded;
                                this.providers_expanded = expanding;
                                this.list_kbd_active = true;
                                this.list_last_pointer = Some(w.mouse_position());
                                if expanding {
                                    this.list_selected_idx = ADD_COLLAPSED_LIMIT + 2;
                                    scroll_dynamic_target_into_view(
                                        &this.body_scroll,
                                        &this.list_tracker,
                                        format!("add-row-{}", ADD_COLLAPSED_LIMIT + 2),
                                        16.0,
                                        w,
                                    );
                                } else {
                                    this.list_selected_idx = ADD_COLLAPSED_LIMIT + 2;
                                    scroll_dynamic_target_into_view(
                                        &this.body_scroll,
                                        &this.list_tracker,
                                        "add-row-expand",
                                        16.0,
                                        w,
                                    );
                                }
                                cx.notify();
                            }
                            None => {}
                        }
                    }
                    _ => {}
                }
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                if this.list_kbd_active
                    && pointer_moved_past_threshold(&mut this.list_last_pointer, ev.position)
                {
                    this.list_kbd_active = false;
                    cx.notify();
                }
            }))
            .w_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::MD)
                    .child(self.render_back_bar(
                        Some(self.list_tracker.clone()),
                        kbd_active,
                        &palette,
                        window,
                        cx,
                    ))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                apply_scale(div(), scale::TITLE)
                                    .text_color(palette.text_primary)
                                    .child("添加提供商"),
                            )
                            .child(
                                apply_scale(div(), scale::UI)
                                    .id("providers-add-refresh-btn")
                                    .test_support()
                                    .a11y_button("providers-add-refresh-btn", "更新模型")
                                    .track_focus(&self.add_refresh_focus)
                                    .mr(px(-8.0))
                                    .h(height::COMPACT)
                                    .px(space::SM)
                                    .rounded(radius::CONTROL)
                                    .text_color(palette.text_secondary)
                                    .flex()
                                    .items_center()
                                    .gap(space::XS)
                                    .hover(move |s| {
                                        if kbd_active {
                                            s
                                        } else {
                                            s.bg(palette.bg_item_hover)
                                                .text_color(palette.text_primary)
                                        }
                                    })
                                    .active(|s| s.bg(palette.bg_active_press))
                                    .on_click(cx.listener(|this, ev: &gpui::ClickEvent, w, cx| {
                                        let from_kbd = matches!(ev, gpui::ClickEvent::Keyboard(_));
                                        this.list_kbd_active = from_kbd;
                                        this.list_last_pointer =
                                            from_kbd.then(|| w.mouse_position());
                                        this.trigger_refresh_models(cx);
                                    }))
                                    .on_prepaint(move |bounds, _, _| {
                                        tr_refresh.set("add-refresh-btn", bounds)
                                    })
                                    .child(Icon::new(IconName::RefreshCw).size(px(13.0)))
                                    .child(cjk_inline_label("更新模型")),
                            ),
                    ),
            )
            .child(div().mt(space::MD).w_full().child(custom_row))
            .child(
                div()
                    .mt(px(32.0))
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(
                        apply_scale(div(), scale::BODY_SEMIBOLD)
                            .mb(space::SM)
                            .text_color(palette.text_primary)
                            .child("可添加的提供商"),
                    )
                    .child({
                        let tr_add_search = self.list_tracker.clone();
                        div()
                            .id("providers-add-search-box")
                            .w_full()
                            .h(px(40.0))
                            .border_b_1()
                            .border_color(if search_focused {
                                palette.accent_solid
                            } else {
                                palette.border_subtle
                            })
                            .flex()
                            .items_center()
                            .gap(space::SM)
                            .on_prepaint(move |bounds, _, _| {
                                tr_add_search.set("add-row-search", bounds)
                            })
                            .capture_action(cx.listener(move |this, _: &MoveDown, window, cx| {
                                if this
                                    .add_search_input
                                    .read(cx)
                                    .focus_handle(cx)
                                    .is_focused(window)
                                    && !crate::sessions::input_is_composing(
                                        &this.add_search_input,
                                        window,
                                        cx,
                                    )
                                {
                                    let target_idx = if has_visible_avail { 2 } else { 1 };
                                    this.list_selected_idx = target_idx;
                                    this.list_kbd_active = true;
                                    this.list_last_pointer = Some(window.mouse_position());
                                    this.list_focus.focus(window, cx);
                                    scroll_dynamic_target_into_view(
                                        &this.body_scroll,
                                        &this.list_tracker,
                                        if has_visible_avail {
                                            "add-row-2".to_owned()
                                        } else {
                                            "add-row-search".to_owned()
                                        },
                                        16.0,
                                        window,
                                    );
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            }))
                            .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
                                if this
                                    .add_search_input
                                    .read(cx)
                                    .focus_handle(cx)
                                    .is_focused(window)
                                    && !crate::sessions::input_is_composing(
                                        &this.add_search_input,
                                        window,
                                        cx,
                                    )
                                {
                                    this.list_selected_idx = 0;
                                    this.list_kbd_active = true;
                                    this.list_last_pointer = Some(window.mouse_position());
                                    this.list_focus.focus(window, cx);
                                    scroll_dynamic_target_into_view(
                                        &this.body_scroll,
                                        &this.list_tracker,
                                        "add-row-0",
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
                                    Input::new(&self.add_search_input)
                                        .accessibility_id("providers-add-search-input")
                                        .aria_label("搜索提供商")
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .p_0(),
                                ),
                            )
                    })
                    .child(avail_rows),
            )
            .child(render_gliding_dynamic_indicator(
                "providers-add-list",
                kbd_style,
                active_spec,
                self.list_tracker.clone(),
                &palette,
                window,
                cx,
            ))
    }
}
