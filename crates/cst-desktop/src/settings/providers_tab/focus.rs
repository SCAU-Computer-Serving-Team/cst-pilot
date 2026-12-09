use super::*;

impl ProvidersTabView {
    pub(super) fn focus_handle_silently(
        &mut self,
        handle: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !handle.is_focused(window) {
            self.suppress_focus_kbd_for = Some(handle.clone());
            handle.focus(window, cx);
        }
    }

    pub fn is_any_input_composing(&self, window: &mut Window, cx: &mut gpui::App) -> bool {
        for inp in [
            &self.search_input,
            &self.add_search_input,
            &self.provider_id_input,
            &self.provider_name_input,
            &self.base_url_input,
            &self.account_id_input,
            &self.gateway_id_input,
            &self.api_key_input,
            &self.inline_token_input,
            &self.oauth_prompt_input,
        ] {
            if crate::sessions::input_is_composing(inp, window, cx) {
                return true;
            }
        }
        for row in &self.editable_rows {
            if crate::sessions::input_is_composing(&row.id_input, window, cx)
                || crate::sessions::input_is_composing(&row.name_input, window, cx)
            {
                return true;
            }
        }
        false
    }

    pub fn consume_composing_escape(&self, window: &mut Window, cx: &mut gpui::App) {
        for inp in [
            &self.search_input,
            &self.add_search_input,
            &self.provider_id_input,
            &self.provider_name_input,
            &self.base_url_input,
            &self.account_id_input,
            &self.gateway_id_input,
            &self.api_key_input,
            &self.inline_token_input,
            &self.oauth_prompt_input,
        ] {
            crate::sessions::consume_composing_escape(inp, window, cx);
        }
        for row in &self.editable_rows {
            crate::sessions::consume_composing_escape(&row.id_input, window, cx);
            crate::sessions::consume_composing_escape(&row.name_input, window, cx);
        }
    }

    pub fn focus_from_tabbar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.creating_new_custom || self.inline_edit_mode {
            self.editor_selected_target = EditorTarget::Back;
            self.editor_kbd_active = true;
            self.editor_last_pointer = Some(window.mouse_position());
            self.editor_nav_focus.focus(window, cx);
        } else if self.adding_provider {
            self.list_selected_idx = 0;
            self.list_kbd_active = true;
            self.list_last_pointer = Some(window.mouse_position());
            self.list_focus.focus(window, cx);
        } else if self.active_provider_id.is_some() {
            self.detail_selected_target = Some(DetailTarget::Back);
            self.detail_selected_idx = 0;
            self.detail_kbd_active = true;
            self.detail_last_pointer = Some(window.mouse_position());
            self.detail_list_focus.focus(window, cx);
        } else {
            // D2: Index 0 is `+ 添加提供商`, Index 1 is `计维CSTOA`; default landing from VPWAF `↓` is Index 1.
            self.list_selected_idx = 1;
            self.list_kbd_active = true;
            self.list_last_pointer = Some(window.mouse_position());
            self.list_focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn exit_editor_input_mode(
        &mut self,
        target: EditorTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if target == EditorTarget::ApiKeyInput
            && !self.creating_new_custom
            && self.custom_api_key_set
            && self.read_key(cx).is_empty()
        {
            self.editing_key = false;
        }
        self.editor_selected_target = target;
        self.editor_kbd_active = true;
        self.editor_last_pointer = Some(window.mouse_position());
        if target == EditorTarget::ProtocolTrigger {
            self.protocol_trigger_focus.focus(window, cx);
        } else {
            self.editor_nav_focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn exit_detail_input_mode(
        &mut self,
        target: DetailTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if target == DetailTarget::ApiKeyInput && self.read_key(cx).is_empty() {
            let is_configured = self.active_provider_id.as_deref().is_some_and(|pid| {
                self.client
                    .snapshot()
                    .auth_providers
                    .as_ref()
                    .and_then(|list| list.iter().find(|p| p.id == pid))
                    .and_then(|p| p.configured)
                    == Some(true)
            });
            if is_configured {
                self.editing_key = false;
            }
        }
        self.detail_selected_target = Some(target);
        self.detail_kbd_active = true;
        self.detail_last_pointer = Some(window.mouse_position());
        self.detail_list_focus.focus(window, cx);
        cx.notify();
    }

    fn focused_editor_input_target(&self, window: &Window, cx: &gpui::App) -> Option<EditorTarget> {
        if self
            .provider_name_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return Some(EditorTarget::ProviderNameInput);
        }
        if self
            .provider_id_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return Some(EditorTarget::ProviderIdInput);
        }
        if self
            .base_url_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return Some(EditorTarget::BaseUrlInput);
        }
        if self
            .api_key_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return Some(EditorTarget::ApiKeyInput);
        }
        if self.search_visible
            && self
                .search_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            return Some(EditorTarget::ModelSearchInput);
        }
        for (idx, row) in self.editable_rows.iter().enumerate() {
            if row.id_input.read(cx).focus_handle(cx).is_focused(window) {
                return Some(EditorTarget::RowIdInput(idx));
            }
            if row.name_input.read(cx).focus_handle(cx).is_focused(window) {
                return Some(EditorTarget::RowNameInput(idx));
            }
        }
        None
    }

    fn focused_detail_input_target(&self, window: &Window, cx: &gpui::App) -> Option<DetailTarget> {
        if self
            .account_id_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return Some(DetailTarget::AccountIdInput);
        }
        if self
            .gateway_id_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return Some(DetailTarget::GatewayIdInput);
        }
        if self
            .base_url_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return Some(DetailTarget::BaseUrlInput);
        }
        if self
            .api_key_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return Some(DetailTarget::ApiKeyInput);
        }
        if self.oauth_prompt_id.is_some()
            && self
                .oauth_prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            return Some(DetailTarget::OAuthPromptInput);
        }
        if self.search_visible
            && self
                .search_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            return Some(DetailTarget::ModelSearchInput);
        }
        None
    }

    pub fn dismiss_topmost(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.protocol_dropdown_open {
            self.protocol_dropdown_open = false;
            self.protocol_kbd_active = false;
            self.exit_editor_input_mode(EditorTarget::ProtocolTrigger, window, cx);
            return true;
        }
        if let Some((row_idx, kind)) = self.inline_token_edit.take() {
            self.focus_token_cell(row_idx, kind, window, cx);
            cx.notify();
            return true;
        }
        if self.confirm_remove {
            if !self.saving {
                self.cancel_remove_confirm(window, cx);
            }
            return true;
        }
        if self.adding_provider
            && self
                .add_search_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            self.list_selected_idx = 1;
            self.list_kbd_active = true;
            self.list_last_pointer = Some(window.mouse_position());
            self.list_focus.focus(window, cx);
            cx.notify();
            return true;
        }
        if (self.creating_new_custom || self.inline_edit_mode)
            && let Some(target) = self.focused_editor_input_target(window, cx)
        {
            self.exit_editor_input_mode(target, window, cx);
            return true;
        }
        if !self.inline_edit_mode
            && self.active_provider_id.is_some()
            && let Some(target) = self.focused_detail_input_target(window, cx)
        {
            self.exit_detail_input_mode(target, window, cx);
            return true;
        }
        if self.search_visible {
            self.search_visible = false;
            self.search_input
                .update(cx, |i, cx| i.set_value("", window, cx));
            if !self.inline_edit_mode && self.active_provider_id.is_some() {
                self.exit_detail_input_mode(DetailTarget::ModelSearchBtn, window, cx);
            } else {
                self.exit_editor_input_mode(EditorTarget::ModelSearchBtn, window, cx);
            }
            return true;
        }
        if self.creating_new_custom
            || self.inline_edit_mode
            || self.active_provider_id.is_some()
            || self.adding_provider
        {
            self.return_to_provider_list(true, window, cx);
            return true;
        }
        false
    }

    pub(super) fn focus_token_cell(
        &mut self,
        row_idx: usize,
        kind: TokenFieldKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if row_idx < self.editable_rows.len() {
            let target = match kind {
                TokenFieldKind::ContextWindow => EditorTarget::RowContextWindow(row_idx),
                TokenFieldKind::MaxTokens => EditorTarget::RowMaxTokens(row_idx),
            };
            self.exit_editor_input_mode(target, window, cx);
        }
    }

    /// Settings forms are activated via arrow-key selection + Enter rather than `Ctrl+J`.
    pub fn focus_primary_input(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        false
    }

    pub fn dismiss_dropdowns(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        if self.protocol_dropdown_open {
            self.protocol_dropdown_open = false;
            self.protocol_kbd_active = false;
            changed = true;
        }
        if self.inline_token_edit.take().is_some() {
            changed = true;
        }
        if changed {
            cx.notify();
        }
        changed
    }

    pub fn dismiss_click_outside_dropdowns(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.protocol_dropdown_open {
            return false;
        }
        self.protocol_dropdown_open = false;
        self.protocol_kbd_active = false;
        self.suppress_focus_kbd_for = None;
        cx.notify();
        true
    }

    pub fn dismiss_dropdowns_on_scroll(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.protocol_dropdown_open {
            return false;
        }
        let held_focus = self.protocol_focus.is_focused(window);
        self.protocol_dropdown_open = false;
        self.protocol_kbd_active = false;
        if held_focus {
            let trigger = self.protocol_trigger_focus.clone();
            self.focus_handle_silently(&trigger, window, cx);
        }
        cx.notify();
        true
    }
}
