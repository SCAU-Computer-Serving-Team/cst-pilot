use super::*;

impl ProvidersTabView {
    pub fn new(
        client: ClientHandle,
        body_scroll: ScrollHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("筛选模型…"));
        let add_search_input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索提供商…"));
        let provider_id_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("如 my-gateway"));
        let provider_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("如 本地网关"));
        let base_url_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://api.example.com/v1"));
        let account_id_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入 Account ID"));
        let gateway_id_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入 Gateway ID"));
        let api_key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("输入 API Key")
                .masked(true)
        });
        let inline_token_input = cx.new(|cx| InputState::new(window, cx).placeholder("128K"));
        let oauth_prompt_input = cx.new(|cx| InputState::new(window, cx).placeholder("输入授权码"));

        let mut subs = vec![
            cx.subscribe_in(
                &search_input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.detail_selected_idx = 0;
                        cx.notify();
                    }
                    InputEvent::Focus => {
                        this.dismiss_click_outside_dropdowns(cx);
                    }
                    InputEvent::PressEnter { .. }
                        if !crate::sessions::input_is_composing(&this.search_input, window, cx) =>
                    {
                        if this.creating_new_custom || this.inline_edit_mode {
                            this.exit_editor_input_mode(EditorTarget::ModelSearchInput, window, cx);
                        } else if this.active_provider_id.is_some() {
                            this.exit_detail_input_mode(DetailTarget::ModelSearchInput, window, cx);
                        }
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &add_search_input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.list_selected_idx = 0;
                        cx.notify();
                    }
                    InputEvent::Focus => {
                        this.dismiss_click_outside_dropdowns(cx);
                    }
                    InputEvent::PressEnter { .. }
                        if this.adding_provider
                            && !crate::sessions::input_is_composing(
                                &this.add_search_input,
                                window,
                                cx,
                            ) =>
                    {
                        this.list_selected_idx = 1;
                        this.list_kbd_active = true;
                        this.list_last_pointer = Some(window.mouse_position());
                        this.list_focus.focus(window, cx);
                        cx.notify();
                    }
                    _ => {}
                },
            ),
        ];
        subs.push(
            cx.subscribe(&inline_token_input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Blur) {
                    this.commit_inline_token_edit(cx);
                }
            }),
        );
        for (inp, target) in [
            (&provider_id_input, EditorTarget::ProviderIdInput),
            (&provider_name_input, EditorTarget::ProviderNameInput),
        ] {
            let inp_clone = inp.clone();
            subs.push(cx.subscribe_in(
                inp,
                window,
                move |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.form_error = None;
                        this.key_error = None;
                        cx.notify();
                    }
                    InputEvent::Focus => {
                        this.dismiss_click_outside_dropdowns(cx);
                    }
                    InputEvent::PressEnter { .. }
                        if (this.creating_new_custom || this.inline_edit_mode)
                            && !crate::sessions::input_is_composing(&inp_clone, window, cx) =>
                    {
                        this.exit_editor_input_mode(target, window, cx);
                    }
                    _ => {}
                },
            ));
        }
        subs.push(cx.subscribe_in(
            &base_url_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.form_error = None;
                    this.key_error = None;
                    cx.notify();
                }
                InputEvent::Focus => {
                    this.dismiss_click_outside_dropdowns(cx);
                }
                InputEvent::PressEnter { .. }
                    if !crate::sessions::input_is_composing(&this.base_url_input, window, cx) =>
                {
                    if this.creating_new_custom || this.inline_edit_mode {
                        this.exit_editor_input_mode(EditorTarget::BaseUrlInput, window, cx);
                    } else if this.active_provider_id.is_some() {
                        if this.read_key(cx).is_empty() {
                            this.save_builtin_endpoint(false, window, cx);
                        } else {
                            this.save_builtin_api_key(window, cx);
                        }
                    }
                }
                _ => {}
            },
        ));
        for cf_inp in [&account_id_input, &gateway_id_input] {
            let cf_clone = cf_inp.clone();
            subs.push(cx.subscribe_in(
                cf_inp,
                window,
                move |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.form_error = None;
                        this.key_error = None;
                        cx.notify();
                    }
                    InputEvent::Focus => {
                        this.dismiss_click_outside_dropdowns(cx);
                    }
                    InputEvent::PressEnter { .. }
                        if !this.inline_edit_mode
                            && this.active_provider_id.is_some()
                            && !crate::sessions::input_is_composing(&cf_clone, window, cx) =>
                    {
                        this.save_builtin_api_key(window, cx);
                    }
                    _ => {}
                },
            ));
        }
        subs.push(cx.subscribe_in(
            &api_key_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.form_error = None;
                    this.key_error = None;
                    cx.notify();
                }
                InputEvent::Focus => {
                    this.dismiss_click_outside_dropdowns(cx);
                }
                InputEvent::PressEnter { .. }
                    if !crate::sessions::input_is_composing(&this.api_key_input, window, cx) =>
                {
                    if this.creating_new_custom || this.inline_edit_mode {
                        this.exit_editor_input_mode(EditorTarget::ApiKeyInput, window, cx);
                    } else if this.active_provider_id.is_some() {
                        this.save_builtin_api_key(window, cx);
                    }
                }
                _ => {}
            },
        ));
        subs.push(cx.subscribe_in(
            &oauth_prompt_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.form_error = None;
                    this.key_error = None;
                    cx.notify();
                }
                InputEvent::Focus => {
                    this.dismiss_click_outside_dropdowns(cx);
                }
                InputEvent::PressEnter { .. }
                    if !this.inline_edit_mode
                        && this.active_provider_id.is_some()
                        && !crate::sessions::input_is_composing(
                            &this.oauth_prompt_input,
                            window,
                            cx,
                        ) =>
                {
                    this.submit_builtin_oauth_prompt(window, cx);
                }
                _ => {}
            },
        ));

        let protocol_trigger_focus = cx.focus_handle().tab_stop(true);
        let back_btn_focus = cx.focus_handle().tab_stop(true);
        let add_refresh_focus = cx.focus_handle().tab_stop(true);
        let test_key_btn_focus = cx.focus_handle().tab_stop(true);
        let save_key_btn_focus = cx.focus_handle().tab_stop(true);
        let save_url_btn_focus = cx.focus_handle().tab_stop(true);
        let reset_url_btn_focus = cx.focus_handle().tab_stop(true);
        let oauth_btn_focus = cx.focus_handle().tab_stop(true);
        let oauth_prompt_submit_focus = cx.focus_handle().tab_stop(true);
        let hdr_search_btn_focus = cx.focus_handle().tab_stop(true);
        let hdr_refresh_btn_focus = cx.focus_handle().tab_stop(true);
        let hdr_add_model_btn_focus = cx.focus_handle().tab_stop(true);
        let editor_cancel_focus = cx.focus_handle().tab_stop(true);
        let editor_save_focus = cx.focus_handle().tab_stop(true);
        let remove_trigger_focus = cx.focus_handle().tab_stop(true);

        for handle in [
            &protocol_trigger_focus,
            &back_btn_focus,
            &add_refresh_focus,
            &test_key_btn_focus,
            &save_key_btn_focus,
            &save_url_btn_focus,
            &reset_url_btn_focus,
            &oauth_btn_focus,
            &oauth_prompt_submit_focus,
            &hdr_search_btn_focus,
            &hdr_refresh_btn_focus,
            &hdr_add_model_btn_focus,
            &editor_cancel_focus,
            &editor_save_focus,
            &remove_trigger_focus,
        ] {
            let expected = handle.clone();
            subs.push(cx.on_focus(handle, window, move |this, window, cx| {
                let suppressed = this
                    .suppress_focus_kbd_for
                    .take()
                    .is_some_and(|h| h == expected);
                if suppressed {
                    return;
                }
                if this.creating_new_custom || this.inline_edit_mode {
                    this.editor_kbd_active = true;
                    this.editor_last_pointer = Some(window.mouse_position());
                } else if this.adding_provider {
                    this.list_kbd_active = true;
                    this.list_last_pointer = Some(window.mouse_position());
                } else if this.active_provider_id.is_some() {
                    this.detail_kbd_active = true;
                    this.detail_last_pointer = Some(window.mouse_position());
                }
                cx.notify();
            }));
        }

        Self {
            client,
            body_scroll,
            active_provider_id: None,
            adding_provider: false,
            creating_new_custom: false,
            inline_edit_mode: false,
            search_visible: false,
            search_input,
            add_search_input,
            provider_id_input,
            provider_name_input,
            base_url_input,
            account_id_input,
            gateway_id_input,
            api_key_input,
            protocol: CustomApiProtocol::OpenaiCompletions,
            protocol_dropdown_open: false,
            protocol_dropdown_index: 0,
            protocol_kbd_active: false,
            protocol_last_pointer: None,
            protocol_tracker: KbdDynamicBoundsTracker::new(),
            protocol_focus: cx.focus_handle(),
            protocol_trigger_focus,
            back_btn_focus,
            add_refresh_focus,
            test_key_btn_focus,
            save_key_btn_focus,
            save_url_btn_focus,
            reset_url_btn_focus,
            oauth_btn_focus,
            oauth_prompt_submit_focus,
            hdr_search_btn_focus,
            hdr_refresh_btn_focus,
            hdr_add_model_btn_focus,
            editor_cancel_focus,
            editor_save_focus,
            editor_nav_focus: cx.focus_handle().tab_stop(true),
            editor_selected_target: EditorTarget::ProviderNameInput,
            editor_kbd_active: false,
            suppress_focus_kbd_for: None,
            editor_last_pointer: None,
            editor_tracker: KbdDynamicBoundsTracker::new(),
            detail_list_focus: cx.focus_handle().tab_stop(true),
            detail_selected_idx: 0,
            detail_selected_target: None,
            detail_kbd_active: false,
            detail_last_pointer: None,
            detail_tracker: KbdDynamicBoundsTracker::new(),
            list_focus: cx.focus_handle().tab_stop(true),
            list_kbd_active: false,
            list_selected_idx: 1,
            return_focus_idx: 1,
            list_last_pointer: None,
            list_tracker: KbdDynamicBoundsTracker::new(),
            confirm_remove: false,
            remove_trigger_focus,
            remove_cancel_focus: cx.focus_handle().tab_stop(true),
            remove_confirm_focus: cx.focus_handle().tab_stop(true),
            remove_confirm_kbd_active: false,
            remove_confirm_last_pointer: None,
            remove_confirm_tracker: KbdDynamicBoundsTracker::new(),
            inline_token_edit: None,
            inline_token_input,
            revision: None,
            editable_rows: Vec::new(),
            saving: false,
            testing_connection: false,
            editing_key: false,
            custom_api_key_set: false,
            custom_api_key_masked: None,
            endpoint_saving: false,
            auth_method_oauth: false,
            oauth_pending: false,
            oauth_flow_id: None,
            oauth_code_hint: None,
            oauth_prompt_id: None,
            oauth_prompt_input,
            loading: false,
            generation: 0,
            window: window.window_handle(),
            key_error: None,
            form_error: None,
            providers_expanded: false,
            enabled_scope: ModelScope::default(),
            confirmed_scope: ModelScope::default(),
            observed_models: None,
            scope_saving: false,
            scope_pending: false,
            scope_revision: 0,
            page_slide: motion::PageSlide::default(),
            _subscriptions: subs,
        }
    }
}
