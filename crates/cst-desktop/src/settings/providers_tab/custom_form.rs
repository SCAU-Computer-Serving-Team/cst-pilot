use super::*;

impl ProvidersTabView {
    pub(super) fn remove_editable_row(
        &mut self,
        idx: usize,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if idx >= self.editable_rows.len() {
            return;
        }
        self.editable_rows.remove(idx);
        if self.inline_token_edit.is_some_and(|(r, _)| r >= idx) {
            self.inline_token_edit = None;
        }
        self.editor_kbd_active = from_keyboard;
        self.editor_last_pointer = from_keyboard.then(|| window.mouse_position());
        if !self.editable_rows.is_empty() {
            let next_idx = idx.min(self.editable_rows.len() - 1);
            self.editor_selected_target = EditorTarget::RowIdInput(next_idx);
        } else {
            self.editor_selected_target = EditorTarget::ModelAddBtn;
        }
        self.editor_nav_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn start_inline_token_edit(
        &mut self,
        row_idx: usize,
        kind: TokenFieldKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.editable_rows.get(row_idx) else {
            return;
        };
        self.protocol_dropdown_open = false;
        let current = match kind {
            TokenFieldKind::ContextWindow => row.context_window,
            TokenFieldKind::MaxTokens => row.max_tokens,
        };
        let initial = format_token_window(current);
        self.inline_token_edit = Some((row_idx, kind));
        self.inline_token_input.update(cx, |inp, cx| {
            inp.set_value(initial, window, cx);
            inp.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn commit_inline_token_edit(&mut self, cx: &mut Context<Self>) {
        let Some((row_idx, kind)) = self.inline_token_edit.take() else {
            return;
        };
        let raw = self.inline_token_input.read(cx).value().to_string();
        if let Some(parsed) = parse_token_window_input(&raw)
            && let Some(row) = self.editable_rows.get_mut(row_idx)
        {
            match kind {
                TokenFieldKind::ContextWindow => row.context_window = parsed,
                TokenFieldKind::MaxTokens => row.max_tokens = parsed,
            }
        }
        cx.notify();
    }

    pub(super) fn populate_from_custom_json(
        &mut self,
        val: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pid = val.get("id").and_then(Value::as_str).unwrap_or("");
        let name = val.get("name").and_then(Value::as_str).unwrap_or("");
        let base_url = val.get("baseUrl").and_then(Value::as_str).unwrap_or("");
        let api = val
            .get("api")
            .and_then(Value::as_str)
            .unwrap_or("openai-completions");
        self.revision = val
            .get("revision")
            .and_then(Value::as_str)
            .map(str::to_owned);
        self.custom_api_key_set = val
            .get("apiKeySet")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.custom_api_key_masked = val
            .get("apiKeyMasked")
            .and_then(Value::as_str)
            .map(str::to_owned);
        self.editing_key = !self.custom_api_key_set;
        self.protocol = CustomApiProtocol::from_wire(api);
        self.provider_id_input
            .update(cx, |i, cx| i.set_value(pid.to_owned(), window, cx));
        self.provider_name_input
            .update(cx, |i, cx| i.set_value(name.to_owned(), window, cx));
        self.base_url_input
            .update(cx, |i, cx| i.set_value(base_url.to_owned(), window, cx));

        self.editable_rows.clear();
        if let Some(arr) = val.get("models").and_then(Value::as_array) {
            for m in arr {
                let mid = m.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                let mname = m
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(&mid)
                    .to_owned();
                let cw = m
                    .get("contextWindow")
                    .and_then(Value::as_u64)
                    .unwrap_or(128_000);
                let mt = m.get("maxTokens").and_then(Value::as_u64).unwrap_or(16_384);
                let reasoning = m.get("reasoning").and_then(Value::as_bool).unwrap_or(false);
                let image = m.get("image").and_then(Value::as_bool).unwrap_or(false);
                let id_inp = cx.new(|cx| {
                    let mut s = InputState::new(window, cx).placeholder("模型 ID");
                    s.set_value(mid, window, cx);
                    s
                });
                let name_inp = cx.new(|cx| {
                    let mut s = InputState::new(window, cx).placeholder("显示名称");
                    s.set_value(mname, window, cx);
                    s
                });
                let cw_focus = cx.focus_handle().tab_stop(true);
                let mt_focus = cx.focus_handle().tab_stop(true);
                let reasoning_focus = cx.focus_handle().tab_stop(true);
                let image_focus = cx.focus_handle().tab_stop(true);
                let remove_focus = cx.focus_handle().tab_stop(true);
                let mut row_subs = vec![
                    cx.subscribe_in(
                        &id_inp,
                        window,
                        |this, ent, event: &InputEvent, window, cx| {
                            if matches!(event, InputEvent::PressEnter { .. })
                                && !crate::sessions::input_is_composing(ent, window, cx)
                                && let Some(row_idx) =
                                    this.editable_rows.iter().position(|r| r.id_input == *ent)
                            {
                                this.exit_editor_input_mode(
                                    EditorTarget::RowIdInput(row_idx),
                                    window,
                                    cx,
                                );
                            }
                        },
                    ),
                    cx.subscribe_in(
                        &name_inp,
                        window,
                        |this, ent, event: &InputEvent, window, cx| {
                            if matches!(event, InputEvent::PressEnter { .. })
                                && !crate::sessions::input_is_composing(ent, window, cx)
                                && let Some(row_idx) =
                                    this.editable_rows.iter().position(|r| r.name_input == *ent)
                            {
                                this.exit_editor_input_mode(
                                    EditorTarget::RowNameInput(row_idx),
                                    window,
                                    cx,
                                );
                            }
                        },
                    ),
                ];
                row_subs.extend(Self::bind_editor_row_focus_subs(
                    [
                        &cw_focus,
                        &mt_focus,
                        &reasoning_focus,
                        &image_focus,
                        &remove_focus,
                    ],
                    window,
                    cx,
                ));
                self.editable_rows.push(EditableModelRow {
                    id_input: id_inp,
                    name_input: name_inp,
                    cw_focus,
                    mt_focus,
                    reasoning_focus,
                    image_focus,
                    remove_focus,
                    context_window: cw,
                    max_tokens: mt,
                    reasoning,
                    image,
                    is_new: false,
                    _subs: row_subs,
                });
            }
        }
        cx.notify();
    }

    fn bind_editor_row_focus_subs(
        handles: [&FocusHandle; 5],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        handles
            .into_iter()
            .map(|h| {
                let expected = h.clone();
                cx.on_focus(h, window, move |this, window, cx| {
                    let suppressed = this
                        .suppress_focus_kbd_for
                        .take()
                        .is_some_and(|fh| fh == expected);
                    if suppressed {
                        return;
                    }
                    this.editor_kbd_active = true;
                    this.editor_last_pointer = Some(window.mouse_position());
                    cx.notify();
                })
            })
            .collect()
    }

    pub(super) fn append_blank_editable_row(
        &mut self,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.inline_edit_mode || self.loading || self.saving {
            return;
        }
        self.form_error = None;

        let id_input = cx.new(|cx| InputState::new(window, cx).placeholder("模型 ID"));
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder("显示名称"));
        let cw_focus = cx.focus_handle().tab_stop(true);
        let mt_focus = cx.focus_handle().tab_stop(true);
        let reasoning_focus = cx.focus_handle().tab_stop(true);
        let image_focus = cx.focus_handle().tab_stop(true);
        let remove_focus = cx.focus_handle().tab_stop(true);
        let mut subs = vec![
            cx.subscribe_in(
                &id_input,
                window,
                |this, ent, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. }
                        if !crate::sessions::input_is_composing(ent, window, cx) =>
                    {
                        if let Some(row_idx) =
                            this.editable_rows.iter().position(|r| r.id_input == *ent)
                        {
                            this.exit_editor_input_mode(
                                EditorTarget::RowIdInput(row_idx),
                                window,
                                cx,
                            );
                        }
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &name_input,
                window,
                |this, ent, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. }
                        if !crate::sessions::input_is_composing(ent, window, cx) =>
                    {
                        if let Some(row_idx) =
                            this.editable_rows.iter().position(|r| r.name_input == *ent)
                        {
                            this.exit_editor_input_mode(
                                EditorTarget::RowNameInput(row_idx),
                                window,
                                cx,
                            );
                        }
                    }
                    _ => {}
                },
            ),
        ];
        subs.extend(Self::bind_editor_row_focus_subs(
            [
                &cw_focus,
                &mt_focus,
                &reasoning_focus,
                &image_focus,
                &remove_focus,
            ],
            window,
            cx,
        ));
        if !self.search_input.read(cx).value().is_empty() {
            self.search_input
                .update(cx, |i, cx| i.set_value("", window, cx));
        }
        let new_idx = self.editable_rows.len();
        self.editable_rows.push(EditableModelRow {
            id_input,
            name_input,
            cw_focus,
            mt_focus,
            reasoning_focus,
            image_focus,
            remove_focus,
            context_window: 128_000,
            max_tokens: 65_536,
            reasoning: true,
            image: false,
            is_new: true,
            _subs: subs,
        });
        if from_keyboard {
            self.exit_editor_input_mode(EditorTarget::RowIdInput(new_idx), window, cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn test_custom_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.testing_connection || self.saving || self.loading {
            return;
        }
        let base_url = self.base_url_input.read(cx).value().trim().to_owned();
        if base_url.is_empty() {
            self.form_error = Some("请先填写服务地址后再测试连接。".into());
            cx.notify();
            return;
        }
        let raw_key = self.read_key(cx);
        let key_opt = (!raw_key.is_empty()).then_some(raw_key);
        let provider_id = (!self.creating_new_custom)
            .then(|| self.active_provider_id.clone())
            .flatten();
        let api = Some(self.protocol.wire_value().to_owned());
        self.form_error = None;
        self.testing_connection = true;
        cx.notify();

        let generation = self.generation;
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let res = client
                .test_provider_connection(provider_id, api, Some(base_url), key_opt, None, None)
                .await;
            let _ = weak.update_in(cx, |this, _window, cx| {
                this.testing_connection = false;
                if this.generation != generation {
                    cx.notify();
                    return;
                }
                match res {
                    Ok(probe) if probe.ok => {
                        this.form_error = None;
                        cx.emit(ProvidersTabEvent::Notice(format!(
                            "{}（{} ms）",
                            probe.message, probe.latency_ms
                        )));
                    }
                    Ok(probe) => {
                        let msg = if probe.message.is_empty() {
                            "连接测试失败，请检查密钥与服务地址。".to_owned()
                        } else {
                            probe.message
                        };
                        this.form_error = Some(msg.into());
                    }
                    Err(err) => {
                        this.form_error = Some(err.to_string().into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn save_inline_provider_form(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_inline_token_edit(cx);
        self.protocol_dropdown_open = false;
        if self.saving
            || self.loading
            || !self.inline_edit_mode
            || (!self.creating_new_custom && self.revision.is_none())
        {
            return;
        }
        let pid = self
            .active_provider_id
            .clone()
            .unwrap_or_else(|| self.provider_id_input.read(cx).value().trim().to_owned());
        let name = self.provider_name_input.read(cx).value().trim().to_owned();
        let base_url = self.base_url_input.read(cx).value().trim().to_owned();
        let raw_key = self.read_key(cx);

        if pid.is_empty() || name.is_empty() || base_url.is_empty() {
            self.form_error = Some("请完整填写服务标识、显示名称与 Base URL。".into());
            cx.notify();
            return;
        }
        self.form_error = None;

        let mut models_arr = Vec::new();
        for row in &self.editable_rows {
            let mid = row.id_input.read(cx).value().trim().to_owned();
            if mid.is_empty() {
                continue;
            }
            let mname = {
                let n = row.name_input.read(cx).value().trim().to_owned();
                if n.is_empty() { mid.clone() } else { n }
            };
            models_arr.push(json!({
                "id": mid,
                "name": mname,
                "contextWindow": row.context_window,
                "maxTokens": row.max_tokens,
                "reasoning": row.reasoning,
                "image": row.image,
            }));
        }

        if models_arr.is_empty() {
            cx.emit(ProvidersTabEvent::ErrorMessage(
                "请至少保留或填写一行有效的模型配置。".into(),
            ));
            return;
        }

        let mut payload = serde_json::Map::new();
        payload.insert("id".into(), Value::String(pid.clone()));
        payload.insert("name".into(), Value::String(name));
        payload.insert("baseUrl".into(), Value::String(base_url));
        payload.insert(
            "api".into(),
            Value::String(self.protocol.wire_value().to_owned()),
        );
        let key = (!raw_key.is_empty()).then_some(raw_key);
        payload.insert("models".into(), Value::Array(models_arr));
        if let Some(ref rev) = self.revision {
            payload.insert("revision".into(), Value::String(rev.clone()));
        }

        self.saving = true;
        cx.notify();

        let client = self.client.clone();
        let generation = self.generation;
        cx.spawn_in(window, async move |weak, cx| {
            let res = client.save_custom_provider(payload, key).await;
            if res.is_ok() {
                let _ = client.refresh_globals().await;
                let _ = client.refresh_models(None).await;
            }
            let _ = weak.update_in(cx, |this, window, cx| {
                this.saving = false;
                cx.notify();
                if this.generation != generation {
                    return;
                }
                match res {
                    Ok(saved) => {
                        this.clear_key(window, cx);
                        this.revision = saved
                            .get("revision")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        this.creating_new_custom = false;
                        this.active_provider_id = Some(pid);
                        cx.emit(ProvidersTabEvent::CredentialsSaved);
                        cx.emit(ProvidersTabEvent::Notice("提供商配置已保存。".into()));
                    }
                    Err(ClientError::BadRequest { .. }) => {
                        this.form_error = Some("无法保存提供商，请检查配置和密钥。".into());
                    }
                    Err(_) => cx.emit(ProvidersTabEvent::ErrorMessage(
                        "保存提供商失败，请重试。".into(),
                    )),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
