use super::*;

impl ProvidersTabView {
    pub fn open_new_custom_provider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_new_custom_provider_with_mode(true, window, cx);
    }

    pub fn open_new_custom_provider_with_mode(
        &mut self,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.page_slide.start(1.0, cx);
        self.body_scroll.set_offset(point(px(0.0), px(0.0)));
        self.cancel_builtin_oauth_if_pending(cx);
        self.reset_form();
        self.creating_new_custom = true;
        self.inline_edit_mode = true;
        self.editing_key = true;
        self.revision = None;
        self.key_error = None;
        self.form_error = None;
        self.protocol = CustomApiProtocol::OpenaiCompletions;
        self.provider_id_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.provider_name_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.base_url_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.clear_key(window, cx);
        self.search_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.append_blank_editable_row(false, window, cx);
        self.editor_selected_target = EditorTarget::ProviderNameInput;
        self.editor_kbd_active = from_keyboard;
        self.editor_last_pointer = from_keyboard.then(|| window.mouse_position());
        self.editor_nav_focus.focus(window, cx);
        cx.notify();
    }

    pub fn leave(&mut self, cx: &mut Context<Self>) {
        self.providers_expanded = false;
        self.cancel_builtin_oauth_if_pending(cx);
        self.reset_form();
        let key = self.api_key_input.downgrade();
        let window = self.window;
        cx.spawn(async move |_, cx| {
            let _ = window.update(cx, |_, window, cx| {
                let _ = key.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.set_masked(true, window, cx);
                });
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn return_to_provider_list(
        &mut self,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.page_slide.start(-1.0, cx);
        self.cancel_builtin_oauth_if_pending(cx);
        self.reset_form();
        self.clear_key(window, cx);
        self.list_selected_idx = self.return_focus_idx;
        self.list_kbd_active = from_keyboard;
        self.list_last_pointer = from_keyboard.then(|| window.mouse_position());
        self.list_focus.focus(window, cx);
        let return_key = if self.return_focus_idx == 0 {
            "cfg-row-add".to_owned()
        } else {
            format!("cfg-row-{}", self.return_focus_idx)
        };
        self.list_tracker
            .request_scroll(&self.body_scroll, return_key, 16.0);
        cx.notify();
    }

    pub fn focus_return_row(
        &mut self,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.creating_new_custom || self.inline_edit_mode {
            self.editor_kbd_active = from_keyboard;
            self.editor_last_pointer = from_keyboard.then(|| window.mouse_position());
            self.editor_nav_focus.focus(window, cx);
        } else if self.active_provider_id.is_some() {
            self.detail_kbd_active = from_keyboard;
            self.detail_last_pointer = from_keyboard.then(|| window.mouse_position());
            self.detail_list_focus.focus(window, cx);
        } else {
            self.list_kbd_active = from_keyboard;
            self.list_last_pointer = from_keyboard.then(|| window.mouse_position());
            self.list_focus.focus(window, cx);
            let key = if self.list_selected_idx == 0 {
                "cfg-row-add".to_owned()
            } else {
                format!("cfg-row-{}", self.list_selected_idx)
            };
            self.list_tracker
                .request_scroll(&self.body_scroll, key, 16.0);
        }
        cx.notify();
    }

    pub(super) fn open_remove_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.loading || (self.inline_edit_mode && self.revision.is_none()) {
            return;
        }
        self.confirm_remove = true;
        self.remove_confirm_kbd_active = true;
        self.remove_confirm_last_pointer = Some(window.mouse_position());
        self.remove_cancel_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn cancel_remove_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        self.confirm_remove = false;
        self.remove_confirm_kbd_active = false;
        if self.creating_new_custom || self.inline_edit_mode {
            self.editor_selected_target = EditorTarget::RemoveProvider;
            self.editor_kbd_active = true;
            self.editor_last_pointer = Some(window.mouse_position());
            self.editor_nav_focus.focus(window, cx);
        } else if self.active_provider_id.is_some() {
            self.detail_selected_target = Some(DetailTarget::RemoveCredentials);
            self.detail_kbd_active = true;
            self.detail_last_pointer = Some(window.mouse_position());
            self.detail_list_focus.focus(window, cx);
        } else {
            self.remove_trigger_focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn clear_key(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.api_key_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.set_masked(true, window, cx);
        });
    }

    pub fn has_dropdown(&self) -> bool {
        self.protocol_dropdown_open || self.inline_token_edit.is_some() || self.confirm_remove
    }

    pub fn open_add_provider_catalog(
        &mut self,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.return_focus_idx = if from_keyboard {
            self.list_selected_idx
        } else {
            0
        };
        self.page_slide.start(1.0, cx);
        self.body_scroll.set_offset(point(px(0.0), px(0.0)));
        self.cancel_builtin_oauth_if_pending(cx);
        self.reset_form();
        self.adding_provider = true;
        self.providers_expanded = false;
        self.list_selected_idx = 0;
        self.list_kbd_active = from_keyboard;
        self.list_last_pointer = from_keyboard.then(|| window.mouse_position());
        self.add_search_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.list_focus.focus(window, cx);
        cx.notify();
    }

    fn reset_form(&mut self) {
        self.generation += 1;
        self.loading = false;
        self.revision = None;
        self.editable_rows.clear();
        self.adding_provider = false;
        self.inline_edit_mode = false;
        self.creating_new_custom = false;
        self.active_provider_id = None;
        self.search_visible = false;
        self.protocol_dropdown_open = false;
        self.protocol_kbd_active = false;
        self.confirm_remove = false;
        self.remove_confirm_kbd_active = false;
        self.detail_selected_idx = 0;
        self.detail_selected_target = None;
        self.detail_kbd_active = false;
        self.editor_selected_target = EditorTarget::ProviderNameInput;
        self.editor_kbd_active = false;
        self.suppress_focus_kbd_for = None;
        self.list_tracker.cancel_pending_scroll();
        self.detail_tracker.cancel_pending_scroll();
        self.editor_tracker.cancel_pending_scroll();
        self.inline_token_edit = None;
        self.editing_key = false;
        self.custom_api_key_set = false;
        self.custom_api_key_masked = None;
        self.key_error = None;
        self.form_error = None;
    }

    pub(super) fn select_provider(
        &mut self,
        provider_id: String,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snap = self.client.snapshot();
        let prov_entry = snap
            .auth_providers
            .as_ref()
            .and_then(|list| list.iter().find(|p| p.id == provider_id));
        let is_custom = prov_entry.and_then(|p| p.custom).unwrap_or(false);
        let is_configured = prov_entry.and_then(|p| p.configured) == Some(true);
        let supports_api_key = prov_entry.map(|p| p.supports_api_key).unwrap_or(true);
        let supports_oauth = prov_entry.map(|p| p.supports_oauth).unwrap_or(false);
        let use_oauth = !supports_api_key
            || (supports_oauth && prov_entry.and_then(|p| p.auth_type.as_deref()) == Some("oauth"));
        let initial_url = prov_entry
            .and_then(|p| {
                p.configured_base_url
                    .clone()
                    .or_else(|| p.default_base_url.clone())
            })
            .unwrap_or_default();
        let initial_acc = prov_entry
            .and_then(|p| p.cloudflare_account_id.clone())
            .unwrap_or_default();
        let initial_gw = prov_entry
            .and_then(|p| p.cloudflare_gateway_id.clone())
            .unwrap_or_default();

        self.page_slide.start(1.0, cx);
        self.body_scroll.set_offset(point(px(0.0), px(0.0)));
        self.cancel_builtin_oauth_if_pending(cx);
        self.reset_form();
        self.endpoint_saving = false;
        self.auth_method_oauth = use_oauth;
        self.oauth_pending = false;
        self.oauth_flow_id = None;
        self.oauth_code_hint = None;
        self.oauth_prompt_id = None;
        self.oauth_prompt_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.clear_key(window, cx);
        self.search_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.active_provider_id = Some(provider_id.clone());
        self.inline_edit_mode = is_custom;
        self.editing_key = !is_custom && !is_configured;
        self.provider_id_input
            .update(cx, |i, cx| i.set_value(provider_id.clone(), window, cx));
        let pname = prov_entry.map(|p| p.name.clone()).unwrap_or_default();
        self.provider_name_input
            .update(cx, |i, cx| i.set_value(pname, window, cx));
        self.base_url_input
            .update(cx, |i, cx| i.set_value(initial_url, window, cx));
        self.account_id_input
            .update(cx, |i, cx| i.set_value(initial_acc, window, cx));
        self.gateway_id_input
            .update(cx, |i, cx| i.set_value(initial_gw, window, cx));

        if is_custom {
            self.loading = true;
            self.editor_selected_target = EditorTarget::ProviderNameInput;
            self.editor_kbd_active = from_keyboard;
            self.editor_last_pointer = from_keyboard.then(|| window.mouse_position());
            self.editor_nav_focus.focus(window, cx);
            let generation = self.generation;
            let client = self.client.clone();
            cx.spawn_in(window, async move |weak, cx| {
                let result = client.get_custom_provider(provider_id.clone()).await;
                let _ = weak.update_in(cx, |this, window, cx| {
                    if this.generation != generation {
                        return;
                    }
                    this.loading = false;
                    match result {
                        Ok(val)
                            if val.get("id").and_then(Value::as_str)
                                == Some(provider_id.as_str())
                                && val.get("revision").and_then(Value::as_str).is_some() =>
                        {
                            this.populate_from_custom_json(&val, window, cx);
                        }
                        _ => this.form_error = Some("无法读取服务配置，请返回列表重试。".into()),
                    }
                    cx.notify();
                });
            })
            .detach();
        } else {
            self.detail_selected_idx = 0;
            self.detail_selected_target = if is_configured {
                snap.models
                    .as_ref()
                    .and_then(|m| {
                        m.catalog
                            .iter()
                            .find(|mc| mc.provider == provider_id)
                            .map(|mc| DetailTarget::Model(format!("{}/{}", mc.provider, mc.id)))
                    })
                    .or(if use_oauth {
                        Some(DetailTarget::OAuthAction)
                    } else {
                        Some(DetailTarget::ApiKeyInput)
                    })
            } else if use_oauth {
                Some(DetailTarget::OAuthAction)
            } else if matches!(
                provider_id.as_str(),
                "cloudflare-workers-ai" | "cloudflare-ai-gateway"
            ) {
                Some(DetailTarget::AccountIdInput)
            } else {
                Some(DetailTarget::ApiKeyInput)
            };
            self.detail_kbd_active = from_keyboard;
            self.detail_last_pointer = from_keyboard.then(|| window.mouse_position());
            self.detail_list_focus.focus(window, cx);
        }
        cx.notify();
    }
}
