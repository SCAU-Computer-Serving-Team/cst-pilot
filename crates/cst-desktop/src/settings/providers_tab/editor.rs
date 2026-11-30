use super::*;

impl ProvidersTabView {
    pub(super) fn editor_spec_for_target(target: EditorTarget) -> KbdDynamicSpec {
        match target {
            EditorTarget::Back => {
                KbdDynamicSpec::control("back-btn", KbdRailPlacement::BottomCenter)
            }
            EditorTarget::ProviderNameInput => KbdDynamicSpec::hairline_row("ed-name-row"),
            EditorTarget::ProviderIdInput => KbdDynamicSpec::hairline_row("ed-id-row"),
            EditorTarget::ProtocolTrigger => {
                KbdDynamicSpec::control("ed-proto", KbdRailPlacement::LeftOutside)
            }
            EditorTarget::BaseUrlInput => KbdDynamicSpec::hairline_row("ed-url-row"),
            EditorTarget::ApiKeyInput => KbdDynamicSpec::hairline_row("ed-key-row"),
            EditorTarget::TestApiKey => {
                KbdDynamicSpec::control("ed-test-key", KbdRailPlacement::LeftOutside)
            }
            EditorTarget::EditKeyToggle => {
                KbdDynamicSpec::control("ed-edit-key", KbdRailPlacement::LeftOutside)
            }
            EditorTarget::ModelSearchBtn => {
                KbdDynamicSpec::control("ed-hdr-search", KbdRailPlacement::BottomCenter)
            }
            EditorTarget::ModelRefreshBtn => {
                KbdDynamicSpec::control("ed-hdr-refresh", KbdRailPlacement::BottomCenter)
            }
            EditorTarget::ModelAddBtn => {
                KbdDynamicSpec::control("ed-hdr-add", KbdRailPlacement::BottomCenter)
            }
            EditorTarget::ModelSearchInput => KbdDynamicSpec::hairline_row("ed-search-row"),
            EditorTarget::RowIdInput(idx) => {
                KbdDynamicSpec::control(format!("ed-row-id-{idx}"), KbdRailPlacement::BottomCenter)
            }
            EditorTarget::RowNameInput(idx) => KbdDynamicSpec::control(
                format!("ed-row-name-{idx}"),
                KbdRailPlacement::BottomCenter,
            ),
            EditorTarget::RowContextWindow(idx) => {
                KbdDynamicSpec::control(format!("ed-cw-{idx}"), KbdRailPlacement::BottomCenter)
            }
            EditorTarget::RowMaxTokens(idx) => {
                KbdDynamicSpec::control(format!("ed-mt-{idx}"), KbdRailPlacement::BottomCenter)
            }
            EditorTarget::RowReasoning(idx) => {
                KbdDynamicSpec::control(format!("ed-rsn-{idx}"), KbdRailPlacement::BottomCenter)
            }
            EditorTarget::RowImage(idx) => {
                KbdDynamicSpec::control(format!("ed-img-{idx}"), KbdRailPlacement::BottomCenter)
            }
            EditorTarget::RowRemove(idx) => {
                KbdDynamicSpec::control(format!("ed-rm-{idx}"), KbdRailPlacement::BottomCenter)
                    .with_tone(KbdTone::Danger)
            }
            EditorTarget::CancelBtn => {
                KbdDynamicSpec::control("ed-cancel", KbdRailPlacement::BottomCenter)
            }
            EditorTarget::SaveBtn => {
                KbdDynamicSpec::control("ed-save", KbdRailPlacement::BottomCenter)
                    .with_tone(KbdTone::Accent)
            }
            EditorTarget::RemoveProvider => {
                KbdDynamicSpec::control("rm-trigger", KbdRailPlacement::LeftOutside)
                    .with_tone(KbdTone::Danger)
            }
        }
    }

    pub(super) fn editor_scroll_key(target: EditorTarget) -> String {
        match target {
            EditorTarget::Back => "back-btn".to_owned(),
            EditorTarget::ProviderNameInput => "ed-name-row".to_owned(),
            EditorTarget::ProviderIdInput => "ed-id-row".to_owned(),
            EditorTarget::ProtocolTrigger => "ed-proto".to_owned(),
            EditorTarget::BaseUrlInput => "ed-url-row".to_owned(),
            EditorTarget::ApiKeyInput => "ed-key-row".to_owned(),
            EditorTarget::TestApiKey => "ed-test-key".to_owned(),
            EditorTarget::EditKeyToggle => "ed-edit-key".to_owned(),
            EditorTarget::ModelSearchBtn => "ed-hdr-search".to_owned(),
            EditorTarget::ModelRefreshBtn => "ed-hdr-refresh".to_owned(),
            EditorTarget::ModelAddBtn => "ed-hdr-add".to_owned(),
            EditorTarget::ModelSearchInput => "ed-search-row".to_owned(),
            EditorTarget::RowIdInput(idx) => format!("ed-row-id-{idx}"),
            EditorTarget::RowNameInput(idx) => format!("ed-row-name-{idx}"),
            EditorTarget::RowContextWindow(idx) => format!("ed-cw-{idx}"),
            EditorTarget::RowMaxTokens(idx) => format!("ed-mt-{idx}"),
            EditorTarget::RowReasoning(idx) => format!("ed-rsn-{idx}"),
            EditorTarget::RowImage(idx) => format!("ed-img-{idx}"),
            EditorTarget::RowRemove(idx) => format!("ed-rm-{idx}"),
            EditorTarget::CancelBtn => "ed-cancel".to_owned(),
            EditorTarget::SaveBtn => "ed-save".to_owned(),
            EditorTarget::RemoveProvider => "rm-trigger".to_owned(),
        }
    }

    fn build_editor_stops(&self, cx: &gpui::App) -> Vec<(usize, usize, EditorTarget)> {
        let mut stops = Vec::new();
        let mut group = 0usize;
        let mut push_row = |items: &[EditorTarget]| {
            if !items.is_empty() {
                let g = group;
                group += 1;
                for (col, &item) in items.iter().enumerate() {
                    stops.push((g, col, item));
                }
            }
        };

        push_row(&[EditorTarget::Back]);
        push_row(&[EditorTarget::ProviderNameInput]);
        if self.creating_new_custom {
            push_row(&[EditorTarget::ProviderIdInput]);
        }
        push_row(&[EditorTarget::ProtocolTrigger]);
        push_row(&[EditorTarget::BaseUrlInput]);
        let mut key_stops = vec![EditorTarget::ApiKeyInput, EditorTarget::TestApiKey];
        if !self.creating_new_custom && self.custom_api_key_set {
            key_stops.push(EditorTarget::EditKeyToggle);
        }
        push_row(&key_stops);
        push_row(&[
            EditorTarget::ModelSearchBtn,
            EditorTarget::ModelRefreshBtn,
            EditorTarget::ModelAddBtn,
        ]);
        if self.search_visible {
            push_row(&[EditorTarget::ModelSearchInput]);
        }

        let filter_q = self.search_input.read(cx).value().to_lowercase();
        for (idx, row) in self.editable_rows.iter().enumerate() {
            if self.search_visible && !filter_q.is_empty() {
                let id_v = row.id_input.read(cx).value().to_lowercase();
                let nm_v = row.name_input.read(cx).value().to_lowercase();
                if !id_v.contains(&filter_q) && !nm_v.contains(&filter_q) {
                    continue;
                }
            }
            let id_filled = !row.id_input.read(cx).value().trim().is_empty();
            let name_filled = !row.name_input.read(cx).value().trim().is_empty();
            let show_delete = !row.is_new || (id_filled && name_filled);
            let mut row_items = vec![
                EditorTarget::RowIdInput(idx),
                EditorTarget::RowNameInput(idx),
                EditorTarget::RowContextWindow(idx),
                EditorTarget::RowMaxTokens(idx),
                EditorTarget::RowReasoning(idx),
                EditorTarget::RowImage(idx),
            ];
            if show_delete {
                row_items.push(EditorTarget::RowRemove(idx));
            }
            push_row(&row_items);
        }

        push_row(&[EditorTarget::CancelBtn, EditorTarget::SaveBtn]);
        if !self.creating_new_custom && self.active_provider_id.is_some() {
            push_row(&[EditorTarget::RemoveProvider]);
        }
        stops
    }

    fn focused_editor_non_input_target(&self, window: &Window) -> Option<EditorTarget> {
        if self.back_btn_focus.is_focused(window) {
            return Some(EditorTarget::Back);
        }
        if self.protocol_trigger_focus.is_focused(window) {
            return Some(EditorTarget::ProtocolTrigger);
        }
        if self.test_key_btn_focus.is_focused(window) {
            return Some(EditorTarget::TestApiKey);
        }
        if self.hdr_search_btn_focus.is_focused(window) {
            return Some(EditorTarget::ModelSearchBtn);
        }
        if self.hdr_refresh_btn_focus.is_focused(window) {
            return Some(EditorTarget::ModelRefreshBtn);
        }
        if self.hdr_add_model_btn_focus.is_focused(window) {
            return Some(EditorTarget::ModelAddBtn);
        }
        for (idx, row) in self.editable_rows.iter().enumerate() {
            if row.cw_focus.is_focused(window) {
                return Some(EditorTarget::RowContextWindow(idx));
            }
            if row.mt_focus.is_focused(window) {
                return Some(EditorTarget::RowMaxTokens(idx));
            }
            if row.reasoning_focus.is_focused(window) {
                return Some(EditorTarget::RowReasoning(idx));
            }
            if row.image_focus.is_focused(window) {
                return Some(EditorTarget::RowImage(idx));
            }
            if row.remove_focus.is_focused(window) {
                return Some(EditorTarget::RowRemove(idx));
            }
        }
        if self.editor_cancel_focus.is_focused(window) {
            return Some(EditorTarget::CancelBtn);
        }
        if self.editor_save_focus.is_focused(window) {
            return Some(EditorTarget::SaveBtn);
        }
        if self.remove_trigger_focus.is_focused(window) {
            return Some(EditorTarget::RemoveProvider);
        }
        None
    }

    pub(super) fn handle_editor_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.protocol_dropdown_open || self.inline_token_edit.is_some() || self.confirm_remove {
            return;
        }
        let nav_container_focused = self.editor_nav_focus.is_focused(window);
        let active_target = if nav_container_focused {
            self.editor_selected_target
        } else if let Some(sub_target) = self.focused_editor_non_input_target(window) {
            sub_target
        } else {
            return;
        };
        let key = ev.keystroke.key.as_str();
        let alt_down = !ev.is_held
            && key == "down"
            && ev.keystroke.modifiers.alt
            && !ev.keystroke.modifiers.control
            && !ev.keystroke.modifiers.shift
            && !ev.keystroke.modifiers.platform;
        if alt_down && active_target == EditorTarget::ProtocolTrigger {
            self.open_protocol_popover(true, window, cx);
            cx.stop_propagation();
            return;
        }
        if ev.keystroke.modifiers != gpui::Modifiers::default() {
            return;
        }

        let stops = self.build_editor_stops(cx);
        if stops.is_empty() {
            return;
        }
        let Some(cur) = stops.iter().position(|(_, _, t)| *t == active_target) else {
            if matches!(key, "enter" | "space" | "f2") {
                cx.stop_propagation();
                return;
            }
            let fallback = stops[0].2;
            self.editor_selected_target = fallback;
            self.editor_kbd_active = true;
            self.editor_last_pointer = Some(window.mouse_position());
            if !self.editor_nav_focus.is_focused(window) {
                self.editor_nav_focus.focus(window, cx);
            }
            cx.stop_propagation();
            cx.notify();
            return;
        };
        let (cur_group, cur_col, cur_target) = stops[cur];

        let move_to =
            |this: &mut Self, target: EditorTarget, w: &mut Window, cx: &mut Context<Self>| {
                this.editor_selected_target = target;
                this.editor_kbd_active = true;
                this.editor_last_pointer = Some(w.mouse_position());
                if target == EditorTarget::ProtocolTrigger {
                    this.protocol_trigger_focus.focus(w, cx);
                } else if !this.editor_nav_focus.is_focused(w) {
                    this.editor_nav_focus.focus(w, cx);
                }
                scroll_dynamic_target_into_view(
                    &this.body_scroll,
                    &this.editor_tracker,
                    Self::editor_scroll_key(target),
                    16.0,
                    w,
                );
                cx.stop_propagation();
                cx.notify();
            };

        match key {
            "up" => {
                if let Some(prev_group) = stops[..cur]
                    .iter()
                    .rev()
                    .find_map(|(g, _, _)| (*g < cur_group).then_some(*g))
                {
                    let target = stops
                        .iter()
                        .filter(|(g, _, _)| *g == prev_group)
                        .find(|(_, c, _)| *c == cur_col)
                        .or_else(|| stops.iter().find(|(g, _, _)| *g == prev_group))
                        .map(|(_, _, t)| *t)
                        .unwrap_or(stops[0].2);
                    move_to(self, target, window, cx);
                } else {
                    self.editor_kbd_active = false;
                    cx.stop_propagation();
                    cx.emit(ProvidersTabEvent::ReturnToTabBar);
                    cx.notify();
                }
            }
            "down" => {
                if let Some(next_group) = stops[cur + 1..]
                    .iter()
                    .find_map(|(g, _, _)| (*g > cur_group).then_some(*g))
                {
                    let target = stops
                        .iter()
                        .filter(|(g, _, _)| *g == next_group)
                        .find(|(_, c, _)| *c == cur_col)
                        .or_else(|| stops.iter().find(|(g, _, _)| *g == next_group))
                        .map(|(_, _, t)| *t)
                        .unwrap_or(stops[stops.len() - 1].2);
                    move_to(self, target, window, cx);
                }
            }
            "left" => {
                if cur > 0 && stops[cur - 1].0 == cur_group {
                    move_to(self, stops[cur - 1].2, window, cx);
                }
            }
            "right" => {
                if cur + 1 < stops.len() && stops[cur + 1].0 == cur_group {
                    move_to(self, stops[cur + 1].2, window, cx);
                }
            }
            "home" => {
                move_to(self, stops[0].2, window, cx);
            }
            "end" => {
                move_to(self, stops[stops.len() - 1].2, window, cx);
            }
            "f2" if !ev.is_held => match cur_target {
                EditorTarget::RowContextWindow(idx) => {
                    self.start_inline_token_edit(idx, TokenFieldKind::ContextWindow, window, cx);
                    cx.stop_propagation();
                }
                EditorTarget::RowMaxTokens(idx) => {
                    self.start_inline_token_edit(idx, TokenFieldKind::MaxTokens, window, cx);
                    cx.stop_propagation();
                }
                _ => {}
            },
            "enter" | "space" if !ev.is_held && nav_container_focused => {
                let is_enter = key == "enter";
                cx.stop_propagation();
                match cur_target {
                    EditorTarget::Back | EditorTarget::CancelBtn => {
                        self.return_to_provider_list(true, window, cx);
                    }
                    EditorTarget::ProviderNameInput
                        if is_enter && !self.loading && !self.saving =>
                    {
                        self.editor_kbd_active = false;
                        self.provider_name_input
                            .update(cx, |i, cx| i.focus(window, cx));
                        cx.notify();
                    }
                    EditorTarget::ProviderIdInput
                        if is_enter
                            && self.creating_new_custom
                            && !self.loading
                            && !self.saving =>
                    {
                        self.editor_kbd_active = false;
                        self.provider_id_input
                            .update(cx, |i, cx| i.focus(window, cx));
                        cx.notify();
                    }
                    EditorTarget::ProtocolTrigger => {
                        self.open_protocol_popover(true, window, cx);
                    }
                    EditorTarget::BaseUrlInput if is_enter && !self.loading && !self.saving => {
                        self.editor_kbd_active = false;
                        self.base_url_input.update(cx, |i, cx| i.focus(window, cx));
                        cx.notify();
                    }
                    EditorTarget::ApiKeyInput if is_enter && !self.loading && !self.saving => {
                        self.editing_key = true;
                        self.editor_kbd_active = false;
                        self.api_key_input.update(cx, |i, cx| i.focus(window, cx));
                        cx.notify();
                    }
                    EditorTarget::TestApiKey if !self.loading && !self.saving => {
                        self.test_custom_connection(window, cx);
                    }
                    EditorTarget::EditKeyToggle if !self.loading && !self.saving => {
                        if self.editing_key {
                            self.editing_key = false;
                            self.clear_key(window, cx);
                            self.editor_kbd_active = true;
                            self.editor_last_pointer = Some(window.mouse_position());
                        } else {
                            self.editing_key = true;
                            self.editor_kbd_active = false;
                            self.editor_selected_target = EditorTarget::ApiKeyInput;
                            self.api_key_input.update(cx, |i, cx| i.focus(window, cx));
                        }
                        cx.notify();
                    }
                    EditorTarget::ModelSearchBtn => {
                        self.search_visible = !self.search_visible;
                        if self.search_visible {
                            self.editor_kbd_active = false;
                            self.editor_selected_target = EditorTarget::ModelSearchInput;
                            self.search_input.update(cx, |i, cx| i.focus(window, cx));
                        } else {
                            self.search_input
                                .update(cx, |i, cx| i.set_value("", window, cx));
                            self.editor_kbd_active = true;
                            self.editor_last_pointer = Some(window.mouse_position());
                        }
                        cx.notify();
                    }
                    EditorTarget::ModelRefreshBtn => {
                        self.trigger_refresh_models(cx);
                    }
                    EditorTarget::ModelAddBtn => {
                        self.append_blank_editable_row(true, window, cx);
                    }
                    EditorTarget::ModelSearchInput if is_enter => {
                        self.editor_kbd_active = false;
                        self.search_input.update(cx, |i, cx| i.focus(window, cx));
                        cx.notify();
                    }
                    EditorTarget::RowIdInput(idx) if is_enter && !self.saving => {
                        if let Some(row) = self.editable_rows.get(idx) {
                            let inp = row.id_input.clone();
                            self.editor_kbd_active = false;
                            inp.update(cx, |i, cx| i.focus(window, cx));
                            cx.notify();
                        }
                    }
                    EditorTarget::RowNameInput(idx) if is_enter && !self.saving => {
                        if let Some(row) = self.editable_rows.get(idx) {
                            let inp = row.name_input.clone();
                            self.editor_kbd_active = false;
                            inp.update(cx, |i, cx| i.focus(window, cx));
                            cx.notify();
                        }
                    }
                    EditorTarget::RowContextWindow(idx) => {
                        if is_enter {
                            self.start_inline_token_edit(
                                idx,
                                TokenFieldKind::ContextWindow,
                                window,
                                cx,
                            );
                        } else if let Some(row) = self.editable_rows.get_mut(idx) {
                            row.context_window =
                                cycle_token_preset(row.context_window, CONTEXT_WINDOW_PRESETS);
                            cx.notify();
                        }
                    }
                    EditorTarget::RowMaxTokens(idx) => {
                        if is_enter {
                            self.start_inline_token_edit(
                                idx,
                                TokenFieldKind::MaxTokens,
                                window,
                                cx,
                            );
                        } else if let Some(row) = self.editable_rows.get_mut(idx) {
                            row.max_tokens = cycle_token_preset(row.max_tokens, MAX_OUTPUT_PRESETS);
                            cx.notify();
                        }
                    }
                    EditorTarget::RowReasoning(idx) => {
                        if let Some(row) = self.editable_rows.get_mut(idx) {
                            row.reasoning = !row.reasoning;
                            cx.notify();
                        }
                    }
                    EditorTarget::RowImage(idx) => {
                        if let Some(row) = self.editable_rows.get_mut(idx) {
                            row.image = !row.image;
                            cx.notify();
                        }
                    }
                    EditorTarget::RowRemove(idx) => {
                        self.remove_editable_row(idx, true, window, cx);
                    }
                    EditorTarget::SaveBtn => {
                        self.save_inline_provider_form(window, cx);
                    }
                    EditorTarget::RemoveProvider => {
                        self.open_remove_confirm(window, cx);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn open_protocol_popover(
        &mut self,
        from_kbd: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_inline_token_edit(cx);
        self.editor_selected_target = EditorTarget::ProtocolTrigger;
        self.protocol_dropdown_open = true;
        self.protocol_kbd_active = from_kbd;
        self.protocol_last_pointer = from_kbd.then(|| window.mouse_position());
        self.protocol_dropdown_index = CustomApiProtocol::ALL
            .iter()
            .position(|&p| p == self.protocol)
            .unwrap_or(0);
        self.protocol_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn active_editor_kbd_spec(&self, window: &Window) -> Option<KbdDynamicSpec> {
        if !self.editor_kbd_active || self.protocol_dropdown_open || self.confirm_remove {
            return None;
        }
        if self.editor_nav_focus.is_focused(window) {
            return Some(Self::editor_spec_for_target(self.editor_selected_target));
        }
        if self.back_btn_focus.is_focused(window) {
            return Some(KbdDynamicSpec::control(
                "back-btn",
                KbdRailPlacement::BottomCenter,
            ));
        }
        if self.protocol_trigger_focus.is_focused(window) {
            return Some(KbdDynamicSpec::control(
                "ed-proto",
                KbdRailPlacement::LeftOutside,
            ));
        }
        if self.hdr_search_btn_focus.is_focused(window) {
            return Some(KbdDynamicSpec::control(
                "ed-hdr-search",
                KbdRailPlacement::BottomCenter,
            ));
        }
        if self.hdr_refresh_btn_focus.is_focused(window) {
            return Some(KbdDynamicSpec::control(
                "ed-hdr-refresh",
                KbdRailPlacement::BottomCenter,
            ));
        }
        if self.hdr_add_model_btn_focus.is_focused(window) {
            return Some(KbdDynamicSpec::control(
                "ed-hdr-add",
                KbdRailPlacement::BottomCenter,
            ));
        }
        for (idx, row) in self.editable_rows.iter().enumerate() {
            if row.cw_focus.is_focused(window) {
                return Some(KbdDynamicSpec::control(
                    format!("ed-cw-{idx}"),
                    KbdRailPlacement::BottomCenter,
                ));
            }
            if row.mt_focus.is_focused(window) {
                return Some(KbdDynamicSpec::control(
                    format!("ed-mt-{idx}"),
                    KbdRailPlacement::BottomCenter,
                ));
            }
            if row.reasoning_focus.is_focused(window) {
                return Some(KbdDynamicSpec::control(
                    format!("ed-rsn-{idx}"),
                    KbdRailPlacement::BottomCenter,
                ));
            }
            if row.image_focus.is_focused(window) {
                return Some(KbdDynamicSpec::control(
                    format!("ed-img-{idx}"),
                    KbdRailPlacement::BottomCenter,
                ));
            }
            if row.remove_focus.is_focused(window) {
                return Some(
                    KbdDynamicSpec::control(format!("ed-rm-{idx}"), KbdRailPlacement::BottomCenter)
                        .with_tone(KbdTone::Danger),
                );
            }
        }
        if self.editor_cancel_focus.is_focused(window) {
            return Some(KbdDynamicSpec::control(
                "ed-cancel",
                KbdRailPlacement::BottomCenter,
            ));
        }
        if self.editor_save_focus.is_focused(window) {
            return Some(
                KbdDynamicSpec::control("ed-save", KbdRailPlacement::BottomCenter)
                    .with_tone(KbdTone::Accent),
            );
        }
        if self.remove_trigger_focus.is_focused(window) {
            return Some(
                KbdDynamicSpec::control("rm-trigger", KbdRailPlacement::LeftOutside)
                    .with_tone(KbdTone::Danger),
            );
        }
        None
    }

    pub(super) fn render_model_list_header(
        &self,
        title: &'static str,
        palette: &DesktopPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let editor_kbd = self.editor_kbd_active;
        let tr_search = self.editor_tracker.clone();
        let tr_refresh = self.editor_tracker.clone();
        let tr_add = self.editor_tracker.clone();
        // Strictly 3 icon-only action buttons (`search`, `refresh-cw`, `plus`) on right — ZERO text buttons!
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .child(
                apply_scale(div(), scale::BODY_SEMIBOLD)
                    .text_color(palette.text_primary)
                    .child(title),
            )
            .child(
                div()
                    .mr(px(-4.0))
                    .flex()
                    .items_center()
                    .gap(space::XS)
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
                                if editor_kbd {
                                    s
                                } else {
                                    s.bg(palette.bg_item_hover)
                                }
                            })
                            .active(|s| s.bg(palette.bg_active_press))
                            .on_click(cx.listener(|this, ev: &gpui::ClickEvent, w, cx| {
                                let from_kbd = matches!(ev, gpui::ClickEvent::Keyboard(_));
                                this.editor_kbd_active = from_kbd;
                                this.editor_last_pointer = from_kbd.then(|| w.mouse_position());
                                this.search_visible = !this.search_visible;
                                if this.search_visible {
                                    this.search_input.update(cx, |i, cx| i.focus(w, cx));
                                }
                                cx.notify();
                            }))
                            .on_prepaint(move |bounds, _, _| tr_search.set("ed-hdr-search", bounds))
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
                                if editor_kbd {
                                    s
                                } else {
                                    s.bg(palette.bg_item_hover)
                                }
                            })
                            .active(|s| s.bg(palette.bg_active_press))
                            .on_click(cx.listener(|this, ev: &gpui::ClickEvent, w, cx| {
                                let from_kbd = matches!(ev, gpui::ClickEvent::Keyboard(_));
                                this.editor_kbd_active = from_kbd;
                                this.editor_last_pointer = from_kbd.then(|| w.mouse_position());
                                this.trigger_refresh_models(cx);
                            }))
                            .on_prepaint(move |bounds, _, _| {
                                tr_refresh.set("ed-hdr-refresh", bounds)
                            })
                            .child(
                                Icon::new(IconName::RefreshCw)
                                    .size(px(14.0))
                                    .text_color(palette.text_secondary),
                            ),
                    )
                    .child(
                        div()
                            .id("providers-hdr-add-model-btn")
                            .test_support()
                            .a11y_button("providers-hdr-add-model-btn", "添加模型行")
                            .track_focus(&self.hdr_add_model_btn_focus)
                            .w(height::COMPACT)
                            .h(height::COMPACT)
                            .rounded(radius::CONTROL)
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(move |s| {
                                if editor_kbd {
                                    s
                                } else {
                                    s.bg(palette.bg_item_hover)
                                }
                            })
                            .active(|s| s.bg(palette.bg_active_press))
                            .on_click(cx.listener(|this, ev: &gpui::ClickEvent, w, cx| {
                                let from_kbd = matches!(ev, gpui::ClickEvent::Keyboard(_));
                                this.editor_kbd_active = from_kbd;
                                this.editor_last_pointer = from_kbd.then(|| w.mouse_position());
                                this.append_blank_editable_row(from_kbd, w, cx);
                            }))
                            .on_prepaint(move |bounds, _, _| tr_add.set("ed-hdr-add", bounds))
                            .child(
                                Icon::new(IconName::Plus)
                                    .size(px(14.0))
                                    .text_color(palette.text_secondary),
                            ),
                    ),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_token_cell(
        &self,
        row_idx: usize,
        kind: TokenFieldKind,
        value: u64,
        col_width: gpui_kit::Pixels,
        cell_focus: &FocusHandle,
        _mono_family: &SharedString,
        palette: &DesktopPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_editing = self.inline_token_edit == Some((row_idx, kind));
        let formatted = format_token_window(value);
        let cell_id = SharedString::from(match kind {
            TokenFieldKind::ContextWindow => format!("edit-row-cw-{row_idx}"),
            TokenFieldKind::MaxTokens => format!("edit-row-mt-{row_idx}"),
        });
        let track_key = SharedString::from(match kind {
            TokenFieldKind::ContextWindow => format!("ed-cw-{row_idx}"),
            TokenFieldKind::MaxTokens => format!("ed-mt-{row_idx}"),
        });
        let aria_label = match kind {
            TokenFieldKind::ContextWindow => {
                format!("上下文窗口：{formatted}（单击或空格切换预设，双击或回车输入）")
            }
            TokenFieldKind::MaxTokens => {
                format!("最大输出：{formatted}（单击或空格切换预设，双击或回车输入）")
            }
        };
        let presets = match kind {
            TokenFieldKind::ContextWindow => CONTEXT_WINDOW_PRESETS,
            TokenFieldKind::MaxTokens => MAX_OUTPUT_PRESETS,
        };
        let editor_kbd = self.editor_kbd_active;
        let tr = self.editor_tracker.clone();

        let mut cell = div()
            .relative()
            .w(col_width)
            .h(height::FIELD)
            .flex()
            .items_center()
            .border_b_1()
            .border_color(if is_editing {
                palette.accent_solid
            } else {
                gpui_kit::transparent_black()
            });

        if is_editing {
            cell = cell.child(
                div()
                    .w_full()
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.modifiers != gpui::Modifiers::default()
                            || crate::sessions::input_is_composing(
                                &this.inline_token_input,
                                window,
                                cx,
                            )
                        {
                            return;
                        }
                        match event.keystroke.key.as_str() {
                            "enter" if !event.is_held => {
                                this.commit_inline_token_edit(cx);
                                this.focus_token_cell(row_idx, kind, window, cx);
                                cx.stop_propagation();
                            }
                            "escape" if !event.is_held => {
                                this.inline_token_edit = None;
                                this.focus_token_cell(row_idx, kind, window, cx);
                                cx.notify();
                                cx.stop_propagation();
                            }
                            _ => {}
                        }
                    }))
                    .child(
                        Input::new(&self.inline_token_input)
                            .accessibility_id(SharedString::from(format!("{cell_id}-input")))
                            .aria_label(aria_label)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .p_0()
                            .text_size(scale::UI.font_size)
                            .line_height(scale::UI.line_height)
                            .w_full()
                            .h(height::CONTROL),
                    ),
            );
        } else {
            cell = cell.child(
                apply_scale(div(), scale::UI)
                    .id(cell_id.clone())
                    .test_support()
                    .a11y_button(cell_id, aria_label)
                    .track_focus(cell_focus)
                    .w_full()
                    .h_full()
                    .text_color(palette.text_primary)
                    .flex()
                    .items_center()
                    .hover(move |s| {
                        if editor_kbd {
                            s
                        } else {
                            s.text_color(palette.accent_ink)
                        }
                    })
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        if ev.is_held || ev.keystroke.modifiers != gpui::Modifiers::default() {
                            return;
                        }
                        match ev.keystroke.key.as_str() {
                            "space" => {
                                this.protocol_dropdown_open = false;
                                this.commit_inline_token_edit(cx);
                                this.editor_kbd_active = true;
                                this.editor_last_pointer = Some(window.mouse_position());
                                if let Some(row) = this.editable_rows.get_mut(row_idx) {
                                    match kind {
                                        TokenFieldKind::ContextWindow => {
                                            row.context_window =
                                                cycle_token_preset(row.context_window, presets);
                                        }
                                        TokenFieldKind::MaxTokens => {
                                            row.max_tokens =
                                                cycle_token_preset(row.max_tokens, presets);
                                        }
                                    }
                                }
                                cx.notify();
                                cx.stop_propagation();
                            }
                            "enter" | "f2" => {
                                this.start_inline_token_edit(row_idx, kind, window, cx);
                                cx.stop_propagation();
                            }
                            _ => {}
                        }
                    }))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.editor_kbd_active = false;
                            if event.click_count >= 2 {
                                this.start_inline_token_edit(row_idx, kind, window, cx);
                            } else {
                                this.protocol_dropdown_open = false;
                                this.commit_inline_token_edit(cx);
                                if let Some(row) = this.editable_rows.get_mut(row_idx) {
                                    match kind {
                                        TokenFieldKind::ContextWindow => {
                                            row.context_window =
                                                cycle_token_preset(row.context_window, presets);
                                        }
                                        TokenFieldKind::MaxTokens => {
                                            row.max_tokens =
                                                cycle_token_preset(row.max_tokens, presets);
                                        }
                                    }
                                }
                                cx.notify();
                            }
                        }),
                    )
                    .on_prepaint(move |bounds, _, _| tr.set(track_key.clone(), bounds))
                    .child(SharedString::from(formatted)),
            );
        }

        cell
    }

    pub(super) fn render_custom_provider_editor(
        &self,
        mono_family: SharedString,
        palette: &DesktopPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let name_focused = self
            .provider_name_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let pid_focused = self
            .provider_id_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let url_focused = self
            .base_url_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let key_focused = self
            .api_key_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);

        let pid_empty =
            self.form_error.is_some() && self.provider_id_input.read(cx).value().trim().is_empty();
        let name_empty = self.form_error.is_some()
            && self.provider_name_input.read(cx).value().trim().is_empty();
        let url_empty =
            self.form_error.is_some() && self.base_url_input.read(cx).value().trim().is_empty();

        let editor_kbd = self.editor_kbd_active;
        let tr_name_row = self.editor_tracker.clone();
        let tr_id_row = self.editor_tracker.clone();
        let tr_proto = self.editor_tracker.clone();
        let tr_url_row = self.editor_tracker.clone();
        let tr_key_row = self.editor_tracker.clone();
        let tr_test_key = self.editor_tracker.clone();
        let tr_cancel = self.editor_tracker.clone();
        let tr_save = self.editor_tracker.clone();
        let kbd_style = self.client.snapshot().desktop_settings.keyboard_focus_style;
        let protocol_popover = self.protocol_dropdown_open.then(|| {
            self.protocol_tracker.clear();
            let kbd_nav = self.protocol_kbd_active;
            let active_proto_spec = kbd_nav.then(|| {
                KbdDynamicSpec::row(format!(
                    "proto-{}",
                    self.protocol_dropdown_index
                        .min(CustomApiProtocol::ALL.len() - 1)
                ))
            });
            let mut items = div().w_full().flex().flex_col().gap(space::MICRO);
            for (idx, proto) in CustomApiProtocol::ALL.iter().copied().enumerate() {
                let is_selected = self.protocol == proto;
                let tr = self.protocol_tracker.clone();
                let key = SharedString::from(format!("proto-{idx}"));
                let proto_id = SharedString::from(format!("custom-proto-{}", proto.wire_value()));
                items = items.child(
                    apply_scale(div(), scale::UI)
                        .id(proto_id.clone())
                        .test_support()
                        .a11y_listitem(proto_id, proto.label(), is_selected)
                        .h(px(34.0))
                        .px(px(10.0))
                        .rounded(radius::CONTROL)
                        .text_color(if is_selected {
                            palette.text_primary
                        } else {
                            palette.text_secondary
                        })
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(space::SM)
                        .hover(move |s| {
                            if kbd_nav {
                                s
                            } else {
                                s.bg(palette.bg_item_hover).text_color(palette.text_primary)
                            }
                        })
                        .active(|s| s.bg(palette.bg_active_press))
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.protocol = proto;
                            this.protocol_dropdown_open = false;
                            this.protocol_kbd_active = false;
                            this.editor_kbd_active = false;
                            let trigger = this.protocol_trigger_focus.clone();
                            this.focus_handle_silently(&trigger, window, cx);
                            cx.notify();
                            cx.stop_propagation();
                        }))
                        .on_prepaint(move |bounds, _, _| tr.set(key.clone(), bounds))
                        .child(SharedString::from(proto.label()))
                        .children(is_selected.then(|| {
                            Icon::new(IconName::Check)
                                .size(px(13.0))
                                .text_color(palette.accent_ink)
                        })),
                );
            }

            gpui::deferred(
                div().absolute().top(px(46.0)).left(px(-16.0)).child(
                    motion::animate_popover_enter(
                        "custom-protocol-popover-anim",
                        div()
                            .id("custom-protocol-popover")
                            .test_support()
                            .a11y_dialog("custom-protocol-popover", "选择接口协议")
                            .relative()
                            .w(px(276.0))
                            .p(px(6.0))
                            .rounded(radius::ROW)
                            .bg(palette.bg_glass)
                            .border_1()
                            .border_color(palette.border_subtle)
                            .occlude()
                            .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                                if this.protocol_kbd_active
                                    && pointer_moved_past_threshold(
                                        &mut this.protocol_last_pointer,
                                        ev.position,
                                    )
                                {
                                    this.protocol_kbd_active = false;
                                    cx.notify();
                                }
                            }))
                            .child(
                                div()
                                    .w_full()
                                    .focus_trap("custom-protocol-focus", &self.protocol_focus)
                                    .on_key_down(cx.listener(
                                        |this, event: &KeyDownEvent, window, cx| {
                                            if event.keystroke.modifiers
                                                != gpui::Modifiers::default()
                                            {
                                                return;
                                            }
                                            let len = CustomApiProtocol::ALL.len();
                                            match event.keystroke.key.as_str() {
                                                "up" => {
                                                    this.protocol_dropdown_index = this
                                                        .protocol_dropdown_index
                                                        .checked_sub(1)
                                                        .unwrap_or(len - 1);
                                                    this.protocol_kbd_active = true;
                                                    this.protocol_last_pointer =
                                                        Some(window.mouse_position());
                                                    cx.notify();
                                                    cx.stop_propagation();
                                                }
                                                "down" => {
                                                    this.protocol_dropdown_index =
                                                        (this.protocol_dropdown_index + 1) % len;
                                                    this.protocol_kbd_active = true;
                                                    this.protocol_last_pointer =
                                                        Some(window.mouse_position());
                                                    cx.notify();
                                                    cx.stop_propagation();
                                                }
                                                "home" => {
                                                    this.protocol_dropdown_index = 0;
                                                    this.protocol_kbd_active = true;
                                                    this.protocol_last_pointer =
                                                        Some(window.mouse_position());
                                                    cx.notify();
                                                    cx.stop_propagation();
                                                }
                                                "end" => {
                                                    this.protocol_dropdown_index =
                                                        len.saturating_sub(1);
                                                    this.protocol_kbd_active = true;
                                                    this.protocol_last_pointer =
                                                        Some(window.mouse_position());
                                                    cx.notify();
                                                    cx.stop_propagation();
                                                }
                                                "enter" | "space" if !event.is_held => {
                                                    if let Some(&proto) = CustomApiProtocol::ALL
                                                        .get(this.protocol_dropdown_index)
                                                    {
                                                        this.protocol = proto;
                                                    }
                                                    this.protocol_dropdown_open = false;
                                                    this.protocol_kbd_active = false;
                                                    this.exit_editor_input_mode(
                                                        EditorTarget::ProtocolTrigger,
                                                        window,
                                                        cx,
                                                    );
                                                    cx.stop_propagation();
                                                }
                                                "escape" if !event.is_held => {
                                                    this.protocol_dropdown_open = false;
                                                    this.protocol_kbd_active = false;
                                                    this.exit_editor_input_mode(
                                                        EditorTarget::ProtocolTrigger,
                                                        window,
                                                        cx,
                                                    );
                                                    cx.stop_propagation();
                                                }
                                                _ => {}
                                            }
                                        },
                                    ))
                                    .child(items),
                            )
                            .child(render_gliding_dynamic_indicator(
                                "custom-proto-pop",
                                kbd_style,
                                active_proto_spec,
                                self.protocol_tracker.clone(),
                                palette,
                                window,
                                cx,
                            )),
                        palette.flat_popover_shadows(),
                        -6.0,
                    ),
                ),
            )
            .with_priority(20)
        });

        // Borderless hairline connection properties group (`Geto8` -> `bB67m` -> `Yop98`)
        let connection_section = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(space::SM)
            .child(
                apply_scale(div(), scale::BODY_SEMIBOLD)
                    .text_color(palette.text_primary)
                    .child(cjk_inline_label("服务连接")),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    // 1. 服务名称 (`MfnjS`)
                    .child(
                        div()
                            .w_full()
                            .h(height::FIELD)
                            .border_b_1()
                            .border_color(if name_empty {
                                palette.status_danger
                            } else if name_focused {
                                palette.accent_solid
                            } else {
                                palette.border_subtle
                            })
                            .flex()
                            .items_center()
                            .gap(space::LG)
                            .on_prepaint(move |bounds, _, _| tr_name_row.set("ed-name-row", bounds))
                            .child(
                                apply_scale(div(), scale::UI)
                                    .w(px(184.0))
                                    .flex_shrink_0()
                                    .text_color(if name_focused {
                                        palette.accent_ink
                                    } else {
                                        palette.text_secondary
                                    })
                                    .child(cjk_inline_label("服务名称")),
                            )
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&self.provider_name_input)
                                        .accessibility_id("providers-name-input")
                                        .disabled(self.loading || self.saving)
                                        .aria_label("服务名称")
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .p_0()
                                        .text_size(scale::UI.font_size)
                                        .line_height(scale::UI.line_height)
                                        .w_full()
                                        .h(height::CONTROL),
                                ),
                            ),
                    )
                    // 2. 服务 ID (`jwCXL`)
                    .child(
                        div()
                            .w_full()
                            .h(height::FIELD)
                            .border_b_1()
                            .border_color(if pid_empty {
                                palette.status_danger
                            } else if pid_focused {
                                palette.accent_solid
                            } else {
                                palette.border_subtle
                            })
                            .flex()
                            .items_center()
                            .gap(space::LG)
                            .on_prepaint(move |bounds, _, _| tr_id_row.set("ed-id-row", bounds))
                            .child(
                                apply_scale(div(), scale::UI)
                                    .w(px(184.0))
                                    .flex_shrink_0()
                                    .text_color(if pid_focused {
                                        palette.accent_ink
                                    } else {
                                        palette.text_secondary
                                    })
                                    .child(cjk_inline_label("服务 ID")),
                            )
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&self.provider_id_input)
                                        .accessibility_id("providers-id-input")
                                        .disabled(
                                            self.loading
                                                || self.saving
                                                || !self.creating_new_custom,
                                        )
                                        .aria_label("服务 ID")
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .p_0()
                                        .text_size(scale::UI.font_size)
                                        .line_height(scale::UI.line_height)
                                        .w_full()
                                        .h(height::CONTROL),
                                ),
                            ),
                    )
                    // 3. 接口协议 (`u0VG75`, borderless dropdown row)
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(height::FIELD)
                            .border_b_1()
                            .border_color(if self.protocol_dropdown_open {
                                palette.accent_solid
                            } else {
                                palette.border_subtle
                            })
                            .flex()
                            .items_center()
                            .gap(space::LG)
                            .child(
                                apply_scale(div(), scale::UI)
                                    .w(px(184.0))
                                    .flex_shrink_0()
                                    .text_color(if self.protocol_dropdown_open {
                                        palette.accent_ink
                                    } else {
                                        palette.text_secondary
                                    })
                                    .child(cjk_inline_label("接口协议")),
                            )
                            .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .h_full()
                                    .child(
                                        apply_scale(div(), scale::UI)
                                            .id("custom-protocol-dropdown-trigger")
                                            .test_support()
                                            .a11y_toggle_button(
                                                "custom-protocol-dropdown-trigger",
                                                format!("接口协议：{}", self.protocol.label()),
                                                self.protocol_dropdown_open,
                                            )
                                            .track_focus(&self.protocol_trigger_focus)
                                            .tab_index(0)
                                            .mx(px(-10.0))
                                            .my(px(6.0))
                                            .h(height::CONTROL)
                                            .px(px(10.0))
                                            .rounded(radius::CONTROL)
                                            .bg(if self.protocol_dropdown_open {
                                                palette.bg_item_hover
                                            } else {
                                                gpui_kit::transparent_black()
                                            })
                                            .text_color(palette.text_primary)
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(space::SM)
                                            .hover(move |s| {
                                                if editor_kbd {
                                                    s
                                                } else {
                                                    s.bg(palette.bg_item_hover)
                                                }
                                            })
                                            .active(|s| s.bg(palette.bg_active_press))
                                            .capture_any_mouse_down(
                                                crate::shell::keep_popover_open_on_mouse_down,
                                            )
                                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .on_key_down(cx.listener(
                                                |this, ev: &KeyDownEvent, window, cx| {
                                                    let alt_down = !ev.is_held
                                                        && ev.keystroke.key.as_str() == "down"
                                                        && ev.keystroke.modifiers.alt
                                                        && !ev.keystroke.modifiers.control
                                                        && !ev.keystroke.modifiers.shift
                                                        && !ev.keystroke.modifiers.platform;
                                                    if alt_down {
                                                        this.commit_inline_token_edit(cx);
                                                        this.protocol_dropdown_open = true;
                                                        this.protocol_kbd_active = true;
                                                        this.protocol_last_pointer =
                                                            Some(window.mouse_position());
                                                        this.protocol_dropdown_index =
                                                            CustomApiProtocol::ALL
                                                                .iter()
                                                                .position(|&p| p == this.protocol)
                                                                .unwrap_or(0);
                                                        this.protocol_focus.focus(window, cx);
                                                        cx.notify();
                                                        cx.stop_propagation();
                                                    }
                                                },
                                            ))
                                            .on_click(cx.listener(
                                                |this, ev: &gpui::ClickEvent, window, cx| {
                                                    let from_kbd =
                                                        matches!(ev, gpui::ClickEvent::Keyboard(_));
                                                    this.commit_inline_token_edit(cx);
                                                    this.editor_kbd_active = from_kbd;
                                                    this.editor_last_pointer =
                                                        from_kbd.then(|| window.mouse_position());
                                                    this.protocol_dropdown_open =
                                                        !this.protocol_dropdown_open;
                                                    this.protocol_kbd_active =
                                                        from_kbd && this.protocol_dropdown_open;
                                                    this.protocol_last_pointer =
                                                        from_kbd.then(|| window.mouse_position());
                                                    if this.protocol_dropdown_open {
                                                        this.protocol_dropdown_index =
                                                            CustomApiProtocol::ALL
                                                                .iter()
                                                                .position(|&p| p == this.protocol)
                                                                .unwrap_or(0);
                                                        this.protocol_focus.focus(window, cx);
                                                    } else if from_kbd {
                                                        this.protocol_trigger_focus
                                                            .focus(window, cx);
                                                    } else {
                                                        let trigger =
                                                            this.protocol_trigger_focus.clone();
                                                        this.focus_handle_silently(
                                                            &trigger, window, cx,
                                                        );
                                                    }
                                                    cx.notify();
                                                    cx.stop_propagation();
                                                },
                                            ))
                                            .on_prepaint(move |bounds, _, _| {
                                                tr_proto.set("ed-proto", bounds)
                                            })
                                            .child(SharedString::from(self.protocol.label()))
                                            .child(motion::animated_chevron(
                                                "custom-protocol-chevron",
                                                self.protocol_dropdown_open,
                                                true,
                                                px(14.0),
                                                palette.text_secondary,
                                                window,
                                                cx,
                                            )),
                                    )
                                    .children(protocol_popover),
                            ),
                    )
                    // 4. Base URL (`W2aZbT`)
                    .child(
                        div()
                            .w_full()
                            .h(height::FIELD)
                            .border_b_1()
                            .border_color(if url_empty {
                                palette.status_danger
                            } else if url_focused {
                                palette.accent_solid
                            } else {
                                palette.border_subtle
                            })
                            .flex()
                            .items_center()
                            .gap(space::LG)
                            .on_prepaint(move |bounds, _, _| tr_url_row.set("ed-url-row", bounds))
                            .child(
                                apply_scale(div(), scale::UI)
                                    .w(px(184.0))
                                    .flex_shrink_0()
                                    .text_color(if url_focused {
                                        palette.accent_ink
                                    } else {
                                        palette.text_secondary
                                    })
                                    .child("Base URL"),
                            )
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&self.base_url_input)
                                        .accessibility_id("providers-baseurl-input")
                                        .disabled(self.loading || self.saving)
                                        .aria_label("服务 Base URL")
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .p_0()
                                        .text_size(scale::UI.font_size)
                                        .line_height(scale::UI.line_height)
                                        .w_full()
                                        .h(height::CONTROL),
                                ),
                            ),
                    )
                    // 5. API Key (`l0m9s`)
                    .child({
                        let has_saved_custom_key =
                            !self.creating_new_custom && self.custom_api_key_set;
                        let show_custom_key_input =
                            self.creating_new_custom || !has_saved_custom_key || self.editing_key;
                        let masked_custom_text: SharedString = self
                            .custom_api_key_masked
                            .clone()
                            .unwrap_or_else(|| "已配置（••••••••）".to_owned())
                            .into();
                        let tr_edit_key = self.editor_tracker.clone();
                        div()
                            .w_full()
                            .h(height::FIELD)
                            .border_b_1()
                            .border_color(if key_focused {
                                palette.accent_solid
                            } else {
                                palette.border_subtle
                            })
                            .flex()
                            .items_center()
                            .gap(space::LG)
                            .on_prepaint(move |bounds, _, _| tr_key_row.set("ed-key-row", bounds))
                            .child(
                                apply_scale(div(), scale::UI)
                                    .w(px(184.0))
                                    .flex_shrink_0()
                                    .text_color(if key_focused {
                                        palette.accent_ink
                                    } else {
                                        palette.text_secondary
                                    })
                                    .child("API Key"),
                            )
                            .child(if show_custom_key_input {
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        Input::new(&self.api_key_input)
                                            .accessibility_id("providers-apikey-input")
                                            .disabled(self.loading || self.saving)
                                            .content_type(InputContentType::Password)
                                            .aria_label("服务 API Key")
                                            .appearance(false)
                                            .bordered(false)
                                            .focus_bordered(false)
                                            .p_0()
                                            .text_size(scale::UI.font_size)
                                            .line_height(scale::UI.line_height)
                                            .w_full()
                                            .h(height::CONTROL)
                                            .mask_toggle(),
                                    )
                                    .into_any_element()
                            } else {
                                apply_scale(div(), scale::UI)
                                    .id("providers-custom-masked-key")
                                    .test_support()
                                    .font_family(mono_family.clone())
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(palette.text_primary)
                                    .on_click(cx.listener(|this, _, w, cx| {
                                        this.editing_key = true;
                                        this.editor_kbd_active = false;
                                        this.api_key_input.update(cx, |i, cx| i.focus(w, cx));
                                        cx.notify();
                                    }))
                                    .child(masked_custom_text)
                                    .into_any_element()
                            })
                            .child(
                                apply_scale(div(), scale::UI)
                                    .id("providers-custom-test-key-btn")
                                    .test_support()
                                    .a11y_button(
                                        "providers-custom-test-key-btn",
                                        if self.testing_connection {
                                            "测试中"
                                        } else {
                                            "测试连接"
                                        },
                                    )
                                    .track_focus(&self.test_key_btn_focus)
                                    .mr(if has_saved_custom_key {
                                        px(0.0)
                                    } else {
                                        px(-8.0)
                                    })
                                    .h(height::COMPACT)
                                    .px(space::SM)
                                    .rounded(radius::CONTROL)
                                    .text_color(palette.text_secondary)
                                    .flex()
                                    .items_center()
                                    .flex_shrink_0()
                                    .hover(move |s| {
                                        if editor_kbd {
                                            s
                                        } else {
                                            s.bg(palette.bg_item_hover)
                                                .text_color(palette.text_primary)
                                        }
                                    })
                                    .active(|s| s.bg(palette.bg_active_press))
                                    .on_click(cx.listener(|this, ev: &gpui::ClickEvent, w, cx| {
                                        let from_kbd = matches!(ev, gpui::ClickEvent::Keyboard(_));
                                        this.editor_kbd_active = from_kbd;
                                        this.editor_last_pointer =
                                            from_kbd.then(|| w.mouse_position());
                                        this.test_custom_connection(w, cx);
                                    }))
                                    .on_prepaint(move |bounds, _, _| {
                                        tr_test_key.set("ed-test-key", bounds)
                                    })
                                    .child(cjk_inline_label(if self.testing_connection {
                                        "测试中…"
                                    } else {
                                        "测试连接"
                                    })),
                            )
                            .children(has_saved_custom_key.then(|| {
                                let label = if self.editing_key {
                                    "取消"
                                } else {
                                    "更换密钥"
                                };
                                apply_scale(div(), scale::UI_MEDIUM)
                                    .id("providers-custom-edit-key-btn")
                                    .test_support()
                                    .a11y_button("providers-custom-edit-key-btn", label)
                                    .mr(px(-8.0))
                                    .h(height::COMPACT)
                                    .px(space::SM)
                                    .rounded(radius::CONTROL)
                                    .text_color(if self.editing_key {
                                        palette.text_secondary
                                    } else {
                                        palette.text_primary
                                    })
                                    .flex()
                                    .items_center()
                                    .flex_shrink_0()
                                    .hover(move |s| {
                                        if editor_kbd {
                                            s
                                        } else {
                                            s.bg(palette.bg_item_hover)
                                        }
                                    })
                                    .active(|s| s.bg(palette.bg_active_press))
                                    .on_click(cx.listener(|this, _, w, cx| {
                                        if this.editing_key {
                                            this.editing_key = false;
                                            this.clear_key(w, cx);
                                        } else {
                                            this.editing_key = true;
                                            this.editor_kbd_active = false;
                                            this.api_key_input.update(cx, |i, cx| i.focus(w, cx));
                                        }
                                        cx.notify();
                                    }))
                                    .on_prepaint(move |bounds, _, _| {
                                        tr_edit_key.set("ed-edit-key", bounds)
                                    })
                                    .child(cjk_inline_label(label))
                            }))
                    }),
            );

        // Borderless hairline editable model table (`Geto8` -> `haI3x`, columns `184 / 204 / 112 / 104 / 48 / 48 / 20`)
        let mut hairline_table = div()
            .id("providers-hairline-edit-table")
            .test_support()
            .w_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .h(height::CONTROL)
                    .border_b_1()
                    .border_color(palette.border_strong)
                    .flex()
                    .items_center()
                    .gap(space::LG)
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .w(px(184.0))
                            .flex_shrink_0()
                            .text_color(palette.text_muted)
                            .child(cjk_inline_label("模型 ID")),
                    )
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .flex_1()
                            .min_w_0()
                            .text_color(palette.text_muted)
                            .child(cjk_inline_label("显示名称")),
                    )
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .w(px(108.0))
                            .flex_shrink_0()
                            .text_color(palette.text_muted)
                            .child(cjk_inline_label("上下文窗口")),
                    )
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .w(px(96.0))
                            .flex_shrink_0()
                            .text_color(palette.text_muted)
                            .child(cjk_inline_label("最大输出")),
                    )
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .w(px(44.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_center()
                            .text_color(palette.text_muted)
                            .child(cjk_inline_label("思考")),
                    )
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .w(px(44.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_center()
                            .text_color(palette.text_muted)
                            .child(cjk_inline_label("图片")),
                    )
                    .child(div().w(px(28.0)).flex_shrink_0()),
            );

        let filter_q = self.search_input.read(cx).value().to_lowercase();
        for (idx, row) in self.editable_rows.iter().enumerate() {
            if self.search_visible && !filter_q.is_empty() {
                let id_v = row.id_input.read(cx).value().to_lowercase();
                let nm_v = row.name_input.read(cx).value().to_lowercase();
                if !id_v.contains(&filter_q) && !nm_v.contains(&filter_q) {
                    continue;
                }
            }
            let reasoning = row.reasoning;
            let image = row.image;
            let id_focused = row.id_input.read(cx).focus_handle(cx).is_focused(window);
            let name_focused = row.name_input.read(cx).focus_handle(cx).is_focused(window);
            let id_filled = !row.id_input.read(cx).value().trim().is_empty();
            let name_filled = !row.name_input.read(cx).value().trim().is_empty();
            let show_delete = !row.is_new || (id_filled && name_filled);
            let rm_id = SharedString::from(format!("edit-row-remove-{idx}"));
            let tr_row_id = self.editor_tracker.clone();
            let tr_row_name = self.editor_tracker.clone();
            let row_id_key = SharedString::from(format!("ed-row-id-{idx}"));
            let row_name_key = SharedString::from(format!("ed-row-name-{idx}"));

            hairline_table = hairline_table.child(
                div()
                    .w_full()
                    .h(height::FIELD)
                    .border_b_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .items_center()
                    .gap(space::LG)
                    .child(
                        div()
                            .w(px(184.0))
                            .h_full()
                            .flex_shrink_0()
                            .border_b_1()
                            .border_color(if id_focused {
                                palette.accent_solid
                            } else {
                                gpui_kit::transparent_black()
                            })
                            .flex()
                            .items_center()
                            .on_prepaint(move |bounds, _, _| {
                                tr_row_id.set(row_id_key.clone(), bounds)
                            })
                            .child(
                                Input::new(&row.id_input)
                                    .disabled(self.saving)
                                    .accessibility_id(SharedString::from(format!(
                                        "providers-row-id-input-{idx}"
                                    )))
                                    .aria_label(format!("第 {} 行模型 ID", idx + 1))
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .p_0()
                                    .text_size(scale::UI.font_size)
                                    .line_height(scale::UI.line_height)
                                    .w_full()
                                    .h(height::CONTROL),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .border_b_1()
                            .border_color(if name_focused {
                                palette.accent_solid
                            } else {
                                gpui_kit::transparent_black()
                            })
                            .flex()
                            .items_center()
                            .on_prepaint(move |bounds, _, _| {
                                tr_row_name.set(row_name_key.clone(), bounds)
                            })
                            .child(
                                Input::new(&row.name_input)
                                    .disabled(self.saving)
                                    .accessibility_id(SharedString::from(format!(
                                        "providers-row-name-input-{idx}"
                                    )))
                                    .aria_label(format!("第 {} 行模型显示名称", idx + 1))
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .p_0()
                                    .text_size(scale::UI.font_size)
                                    .line_height(scale::UI.line_height)
                                    .w_full()
                                    .h(height::CONTROL),
                            ),
                    )
                    .child(self.render_token_cell(
                        idx,
                        TokenFieldKind::ContextWindow,
                        row.context_window,
                        px(108.0),
                        &row.cw_focus,
                        &mono_family,
                        palette,
                        cx,
                    ))
                    .child(self.render_token_cell(
                        idx,
                        TokenFieldKind::MaxTokens,
                        row.max_tokens,
                        px(96.0),
                        &row.mt_focus,
                        &mono_family,
                        palette,
                        cx,
                    ))
                    .child(
                        div()
                            .w(px(44.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(capability_checkbox(
                                SharedString::from(format!("edit-row-reasoning-{idx}")),
                                SharedString::from(format!("第 {} 行支持思考", idx + 1)),
                                reasoning,
                                &row.reasoning_focus,
                                SharedString::from(format!("ed-rsn-{idx}")),
                                self.editor_tracker.clone(),
                                palette,
                                cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                                    let from_kbd = matches!(ev, gpui::ClickEvent::Keyboard(_));
                                    this.editor_kbd_active = from_kbd;
                                    this.editor_last_pointer =
                                        from_kbd.then(|| window.mouse_position());
                                    if let Some(r) = this.editable_rows.get_mut(idx) {
                                        r.reasoning = !r.reasoning;
                                        cx.notify();
                                    }
                                }),
                            )),
                    )
                    .child(
                        div()
                            .w(px(44.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(capability_checkbox(
                                SharedString::from(format!("edit-row-image-{idx}")),
                                SharedString::from(format!("第 {} 行支持图片", idx + 1)),
                                image,
                                &row.image_focus,
                                SharedString::from(format!("ed-img-{idx}")),
                                self.editor_tracker.clone(),
                                palette,
                                cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                                    let from_kbd = matches!(ev, gpui::ClickEvent::Keyboard(_));
                                    this.editor_kbd_active = from_kbd;
                                    this.editor_last_pointer =
                                        from_kbd.then(|| window.mouse_position());
                                    if let Some(r) = this.editable_rows.get_mut(idx) {
                                        r.image = !r.image;
                                        cx.notify();
                                    }
                                }),
                            )),
                    )
                    .child(
                        div()
                            .w(px(28.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .children(show_delete.then(|| {
                                let tr_rm = self.editor_tracker.clone();
                                let rm_key = SharedString::from(format!("ed-rm-{idx}"));
                                div()
                                    .id(rm_id.clone())
                                    .test_support()
                                    .a11y_button(rm_id, format!("移除第 {} 行模型", idx + 1))
                                    .track_focus(&row.remove_focus)
                                    .w(height::COMPACT)
                                    .h(height::COMPACT)
                                    .rounded(radius::CONTROL)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(move |s| {
                                        if editor_kbd {
                                            s
                                        } else {
                                            s.bg(palette.bg_item_hover)
                                        }
                                    })
                                    .active(|s| s.bg(palette.bg_active_press))
                                    .on_click(cx.listener(
                                        move |this, ev: &gpui::ClickEvent, window, cx| {
                                            let from_kbd =
                                                matches!(ev, gpui::ClickEvent::Keyboard(_));
                                            this.remove_editable_row(idx, from_kbd, window, cx);
                                        },
                                    ))
                                    .on_prepaint(move |bounds, _, _| {
                                        tr_rm.set(rm_key.clone(), bounds)
                                    })
                                    .child(
                                        Icon::new(IconName::Trash)
                                            .size(px(16.0))
                                            .text_color(palette.text_muted),
                                    )
                            })),
                    ),
            );
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(space::GROUP)
            .child(connection_section)
            .children(self.form_error.clone().map(|err| {
                apply_scale(div(), scale::CAPTION)
                    .id("providers-form-error-text")
                    .test_support()
                    .a11y_status("providers-form-error-text", err.clone())
                    .text_color(palette.status_danger)
                    .child(err)
            }))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::SM)
                    .child(self.render_model_list_header("模型", palette, cx))
                    .children(self.search_visible.then(|| {
                        let search_focused = self
                            .search_input
                            .read(cx)
                            .focus_handle(cx)
                            .is_focused(window);
                        let search_focus_ent = self.search_input.clone();
                        let tr_ed_search = self.editor_tracker.clone();
                        div()
                            .id("providers-custom-search-box")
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
                                tr_ed_search.set("ed-search-row", bounds)
                            })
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
                    }))
                    .child(hairline_table),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(space::SM)
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("providers-inline-cancel-btn")
                            .test_support()
                            .a11y_button("providers-inline-cancel-btn", "取消")
                            .track_focus(&self.editor_cancel_focus)
                            .h(height::CONTROL)
                            .px(space::MD)
                            .rounded(radius::CONTROL)
                            .border_1()
                            .border_color(palette.border_strong)
                            .bg(palette.bg_workspace)
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .hover(move |s| {
                                if editor_kbd {
                                    s
                                } else {
                                    s.bg(palette.bg_item_hover)
                                }
                            })
                            .active(|s| s.bg(palette.bg_active_press))
                            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                                if !ev.is_held
                                    && ev.keystroke.modifiers == gpui::Modifiers::default()
                                    && ev.keystroke.key.as_str() == "right"
                                {
                                    this.editor_kbd_active = true;
                                    this.editor_last_pointer = Some(window.mouse_position());
                                    this.editor_save_focus.focus(window, cx);
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(|this, ev: &gpui::ClickEvent, window, cx| {
                                let from_kbd = matches!(ev, gpui::ClickEvent::Keyboard(_));
                                this.return_to_provider_list(from_kbd, window, cx);
                            }))
                            .on_prepaint(move |bounds, _, _| tr_cancel.set("ed-cancel", bounds))
                            .child(cjk_inline_label("取消")),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("providers-inline-save-btn")
                            .test_support()
                            .a11y_button(
                                "providers-inline-save-btn",
                                if self.saving {
                                    "正在保存"
                                } else if self.creating_new_custom {
                                    "添加提供商"
                                } else {
                                    "保存"
                                },
                            )
                            .track_focus(&self.editor_save_focus)
                            .h(height::CONTROL)
                            .px(space::LG)
                            .rounded(radius::CONTROL)
                            .bg(palette.accent_solid)
                            .text_color(palette.text_on_accent)
                            .flex()
                            .items_center()
                            .hover(move |s| {
                                if editor_kbd {
                                    s
                                } else {
                                    s.bg(palette.accent_hover)
                                }
                            })
                            .active(|s| s.opacity(0.88))
                            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, w, cx| {
                                if !ev.is_held
                                    && ev.keystroke.modifiers == gpui::Modifiers::default()
                                    && ev.keystroke.key.as_str() == "left"
                                {
                                    this.editor_kbd_active = true;
                                    this.editor_last_pointer = Some(w.mouse_position());
                                    this.editor_cancel_focus.focus(w, cx);
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(|this, ev: &gpui::ClickEvent, w, cx| {
                                let from_kbd = matches!(ev, gpui::ClickEvent::Keyboard(_));
                                this.editor_kbd_active = from_kbd;
                                this.editor_last_pointer = from_kbd.then(|| w.mouse_position());
                                this.save_inline_provider_form(w, cx);
                            }))
                            .on_prepaint(move |bounds, _, _| tr_save.set("ed-save", bounds))
                            .child(cjk_inline_label(if self.saving {
                                "正在保存…"
                            } else if self.creating_new_custom {
                                "添加提供商"
                            } else {
                                "保存"
                            })),
                    ),
            )
            .children(
                (!self.creating_new_custom && self.active_provider_id.is_some()).then(|| {
                    self.render_remove_credentials_section(
                        Some(self.editor_tracker.clone()),
                        editor_kbd,
                        palette,
                        kbd_style,
                        window,
                        cx,
                    )
                }),
            )
    }
}
