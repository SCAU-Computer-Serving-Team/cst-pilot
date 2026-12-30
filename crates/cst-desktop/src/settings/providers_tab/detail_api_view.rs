use super::*;

impl ProvidersTabView {
    pub(super) fn render_api_credentials(
        &self,
        detail: &CredentialDetail<'_>,
        credentials: gpui::Div,
        readonly_url_text: SharedString,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let CredentialDetail {
            palette,
            mono_family,
            detail_kbd,
            prov_entry,
            is_configured,
            is_cloudflare,
            is_cf_gateway,
            has_stale_override,
            use_oauth,
            endpoint_mode,
            has_detail_models,
            first_model_stop_idx,
            acc_focused,
            gw_focused,
            url_focused,
            key_focused,
            cur_key_empty,
            url_differs_from_default,
            url_differs_from_effective,
            is_env_only_cred,
            ..
        } = *detail;
        let tr_test_key = self.detail_tracker.clone();
        let tr_save = self.detail_tracker.clone();
        let tr_acc = self.detail_tracker.clone();
        let tr_gw = self.detail_tracker.clone();
        let tr_url = self.detail_tracker.clone();
        let tr_key = self.detail_tracker.clone();
        let tr_save_url = self.detail_tracker.clone();
        let tr_reset_url = self.detail_tracker.clone();
        credentials
            .children((!use_oauth && is_cloudflare).then(|| {
                div()
                    .w_full()
                    .h(layout::SETTINGS_ROW_SINGLE)
                    .border_b_1()
                    .border_color(if acc_focused {
                        palette.border_focus
                    } else {
                        palette.border_subtle
                    })
                    .flex()
                    .items_center()
                    .gap(space::SECTION)
                    .on_prepaint(move |bounds, _, _| tr_acc.set("detail-acc-row", bounds))
                    .child(
                        apply_scale(div(), scale::UI)
                            .w(px(184.0))
                            .flex_shrink_0()
                            .text_color(if acc_focused {
                                palette.text_primary
                            } else {
                                palette.text_secondary
                            })
                            .child("Account ID"),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.account_id_input)
                                .accessibility_id("providers-accountid-input")
                                .aria_label("Account ID")
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .p_0(),
                        ),
                    )
            }))
            .children((!use_oauth && is_cf_gateway).then(|| {
                div()
                    .w_full()
                    .h(layout::SETTINGS_ROW_SINGLE)
                    .border_b_1()
                    .border_color(if gw_focused {
                        palette.border_focus
                    } else {
                        palette.border_subtle
                    })
                    .flex()
                    .items_center()
                    .gap(space::SECTION)
                    .on_prepaint(move |bounds, _, _| tr_gw.set("detail-gw-row", bounds))
                    .child(
                        apply_scale(div(), scale::UI)
                            .w(px(184.0))
                            .flex_shrink_0()
                            .text_color(if gw_focused {
                                palette.text_primary
                            } else {
                                palette.text_secondary
                            })
                            .child("Gateway ID"),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.gateway_id_input)
                                .accessibility_id("providers-gatewayid-input")
                                .aria_label("Gateway ID")
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .p_0(),
                        ),
                    )
            }))
            .children((!use_oauth && is_cloudflare).then(|| {
                let tr_rst_cf = tr_reset_url.clone();
                div()
                    .w_full()
                    .h(px(52.0))
                    .border_b_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .items_center()
                    .gap(space::SECTION)
                    .child(
                        apply_scale(div(), scale::UI)
                            .w(px(184.0))
                            .flex_shrink_0()
                            .text_color(palette.text_secondary)
                            .child(cjk_inline_label("服务地址")),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .font_family(mono_family.clone())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(palette.text_secondary)
                            .child(readonly_url_text.clone()),
                    )
                    .children(has_stale_override.then(|| {
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("providers-builtin-reset-url-btn")
                            .test_support()
                            .a11y_button("providers-builtin-reset-url-btn", "恢复默认")
                            .track_focus(&self.reset_url_btn_focus)
                            .mr(px(-8.0))
                            .h(height::COMPACT)
                            .px(space::INLINE)
                            .rounded(radius::CONTROL)
                            .text_color(palette.text_secondary)
                            .flex()
                            .items_center()
                            .flex_shrink_0()
                            .hover(|s| s.bg(palette.bg_item_hover).text_color(palette.text_primary))
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.save_builtin_endpoint(true, w, cx);
                            }))
                            .on_prepaint(move |bounds, _, _| {
                                tr_rst_cf.set("detail-reset-url", bounds)
                            })
                            .child(cjk_inline_label("恢复默认"))
                    }))
            }))
            .children((!use_oauth && endpoint_mode == "single").then(|| {
                div()
                    .w_full()
                    .h(layout::SETTINGS_ROW_SINGLE)
                    .border_b_1()
                    .border_color(if url_focused {
                        palette.border_focus
                    } else {
                        palette.border_subtle
                    })
                    .flex()
                    .items_center()
                    .gap(space::SECTION)
                    .on_prepaint(move |bounds, _, _| tr_url.set("detail-url-row", bounds))
                    .child(
                        apply_scale(div(), scale::UI)
                            .w(px(184.0))
                            .flex_shrink_0()
                            .text_color(if url_focused {
                                palette.text_primary
                            } else {
                                palette.text_secondary
                            })
                            .child(cjk_inline_label("服务地址")),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.base_url_input)
                                .accessibility_id("providers-baseurl-input")
                                .aria_label("服务地址")
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .p_0(),
                        ),
                    )
                    .children(url_differs_from_default.then(|| {
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("providers-builtin-reset-url-btn")
                            .test_support()
                            .a11y_button("providers-builtin-reset-url-btn", "恢复默认")
                            .track_focus(&self.reset_url_btn_focus)
                            .h(height::COMPACT)
                            .px(space::INLINE)
                            .rounded(radius::CONTROL)
                            .text_color(palette.text_secondary)
                            .flex()
                            .items_center()
                            .flex_shrink_0()
                            .hover(|s| s.bg(palette.bg_item_hover).text_color(palette.text_primary))
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.save_builtin_endpoint(true, w, cx);
                            }))
                            .on_prepaint(move |bounds, _, _| {
                                tr_reset_url.set("detail-reset-url", bounds)
                            })
                            .child(cjk_inline_label("恢复默认"))
                    }))
                    .children((url_differs_from_effective && cur_key_empty).then(|| {
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("providers-builtin-save-url-btn")
                            .test_support()
                            .a11y_button("providers-builtin-save-url-btn", "保存地址")
                            .track_focus(&self.save_url_btn_focus)
                            .mr(px(-8.0))
                            .h(height::COMPACT)
                            .px(space::INLINE)
                            .rounded(radius::CONTROL)
                            .text_color(palette.accent_ink)
                            .flex()
                            .items_center()
                            .flex_shrink_0()
                            .hover(|s| s.bg(palette.bg_item_hover))
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.save_builtin_endpoint(false, w, cx);
                            }))
                            .on_prepaint(move |bounds, _, _| {
                                tr_save_url.set("detail-save-url", bounds)
                            })
                            .child(cjk_inline_label(if self.endpoint_saving {
                                "保存中…"
                            } else {
                                "保存地址"
                            }))
                    }))
            }))
            .children((!use_oauth).then(|| {
                let has_saved_api_key = is_configured
                    && prov_entry.and_then(|p| p.auth_type.as_deref()) != Some("oauth");
                let show_key_input = !has_saved_api_key || self.editing_key;
                let masked_key_text: SharedString =
                    if let Some(masked) = prov_entry.and_then(|p| p.api_key_masked.as_deref()) {
                        masked.to_owned().into()
                    } else if is_env_only_cred {
                        "已通过环境变量配置".into()
                    } else {
                        "已配置（••••••••）".into()
                    };
                let tr_cancel_key = self.detail_tracker.clone();
                div()
                    .w_full()
                    .h(layout::SETTINGS_ROW_SINGLE)
                    .border_b_1()
                    .border_color(if self.key_error.is_some() {
                        palette.status_danger
                    } else if key_focused {
                        palette.border_focus
                    } else {
                        palette.border_subtle
                    })
                    .flex()
                    .items_center()
                    .gap(space::SECTION)
                    .on_prepaint(move |bounds, _, _| tr_key.set("detail-key-row", bounds))
                    .capture_action(cx.listener(move |this, _: &MoveDown, window, cx| {
                        if has_detail_models
                            && this
                                .api_key_input
                                .read(cx)
                                .focus_handle(cx)
                                .is_focused(window)
                            && !crate::sessions::input_is_composing(&this.api_key_input, window, cx)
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
                    .child(
                        apply_scale(div(), scale::UI)
                            .w(px(184.0))
                            .flex_shrink_0()
                            .text_color(if key_focused {
                                palette.text_primary
                            } else {
                                palette.text_secondary
                            })
                            .child(cjk_inline_label("API 密钥")),
                    )
                    .children((show_key_input && is_env_only_cred).then(|| {
                        apply_scale(div(), scale::CAPTION)
                            .flex_shrink_0()
                            .text_color(palette.text_muted)
                            .child(cjk_inline_label("环境变量"))
                    }))
                    .child(if show_key_input {
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                Input::new(&self.api_key_input)
                                    .accessibility_id("providers-apikey-input")
                                    .content_type(InputContentType::Password)
                                    .aria_label("服务 API Key")
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .p_0()
                                    .mask_toggle(),
                            )
                            .into_any_element()
                    } else {
                        apply_scale(div(), scale::UI)
                            .id("providers-builtin-masked-key")
                            .test_support()
                            .font_family(mono_family.clone())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(if is_env_only_cred {
                                palette.text_secondary
                            } else {
                                palette.text_primary
                            })
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.editing_key = true;
                                this.detail_kbd_active = false;
                                this.api_key_input.update(cx, |i, cx| i.focus(w, cx));
                                cx.notify();
                            }))
                            .child(masked_key_text)
                            .into_any_element()
                    })
                    .children((has_saved_api_key && self.editing_key).then(|| {
                        apply_scale(div(), scale::UI)
                            .id("providers-builtin-cancel-key-btn")
                            .test_support()
                            .a11y_button("providers-builtin-cancel-key-btn", "取消")
                            .h(height::COMPACT)
                            .px(space::INLINE)
                            .rounded(radius::CONTROL)
                            .text_color(palette.text_secondary)
                            .flex()
                            .items_center()
                            .flex_shrink_0()
                            .hover(move |s| {
                                if detail_kbd {
                                    s
                                } else {
                                    s.bg(palette.bg_item_hover).text_color(palette.text_primary)
                                }
                            })
                            .active(|s| s.bg(palette.bg_active_press))
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.editing_key = false;
                                this.clear_key(w, cx);
                                this.key_error = None;
                                cx.notify();
                            }))
                            .on_prepaint(move |bounds, _, _| {
                                tr_cancel_key.set("detail-cancel-key", bounds)
                            })
                            .child(cjk_inline_label("取消"))
                    }))
                    .child(
                        apply_scale(div(), scale::UI)
                            .id("providers-builtin-test-key-btn")
                            .test_support()
                            .a11y_button(
                                "providers-builtin-test-key-btn",
                                if self.testing_connection {
                                    "测试中"
                                } else {
                                    "测试连接"
                                },
                            )
                            .track_focus(&self.test_key_btn_focus)
                            .h(height::COMPACT)
                            .px(space::INLINE)
                            .rounded(radius::CONTROL)
                            .text_color(palette.text_secondary)
                            .flex()
                            .items_center()
                            .flex_shrink_0()
                            .hover(move |s| {
                                if detail_kbd {
                                    s
                                } else {
                                    s.bg(palette.bg_item_hover).text_color(palette.text_primary)
                                }
                            })
                            .active(|s| s.bg(palette.bg_active_press))
                            .on_click(cx.listener(|this, ev: &gpui::ClickEvent, w, cx| {
                                let from_kbd = matches!(ev, gpui::ClickEvent::Keyboard(_));
                                this.detail_kbd_active = from_kbd;
                                this.detail_last_pointer = from_kbd.then(|| w.mouse_position());
                                this.test_builtin_connection(w, cx);
                            }))
                            .on_prepaint(move |bounds, _, _| {
                                tr_test_key.set("detail-test-key", bounds)
                            })
                            .child(cjk_inline_label(if self.testing_connection {
                                "测试中…"
                            } else {
                                "测试连接"
                            })),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("providers-builtin-save-key-btn")
                            .test_support()
                            .a11y_button(
                                "providers-builtin-save-key-btn",
                                if !show_key_input {
                                    "更换密钥"
                                } else if self.saving {
                                    "正在保存"
                                } else {
                                    "保存密钥"
                                },
                            )
                            .track_focus(&self.save_key_btn_focus)
                            .mr(px(-8.0))
                            .h(height::COMPACT)
                            .px(space::INLINE)
                            .rounded(radius::CONTROL)
                            .text_color(if show_key_input {
                                palette.accent_ink
                            } else {
                                palette.text_primary
                            })
                            .flex()
                            .items_center()
                            .flex_shrink_0()
                            .hover(move |s| {
                                if detail_kbd {
                                    s
                                } else {
                                    s.bg(palette.bg_item_hover)
                                }
                            })
                            .active(|s| s.bg(palette.bg_active_press))
                            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, w, cx| {
                                let from_kbd = matches!(ev, gpui::ClickEvent::Keyboard(_));
                                if !show_key_input {
                                    this.editing_key = true;
                                    this.detail_kbd_active = false;
                                    this.detail_selected_target = Some(DetailTarget::ApiKeyInput);
                                    this.api_key_input.update(cx, |i, cx| i.focus(w, cx));
                                    cx.notify();
                                } else {
                                    this.detail_kbd_active = from_kbd;
                                    this.detail_last_pointer = from_kbd.then(|| w.mouse_position());
                                    this.save_builtin_api_key(w, cx);
                                }
                            }))
                            .on_prepaint(move |bounds, _, _| tr_save.set("detail-save-key", bounds))
                            .child(cjk_inline_label(if !show_key_input {
                                "更换密钥"
                            } else if self.saving {
                                "正在保存…"
                            } else {
                                "保存密钥"
                            })),
                    )
            }))
            .children(self.key_error.clone().map(|err| {
                apply_scale(div(), scale::CAPTION)
                    .id("providers-apikey-error-text")
                    .test_support()
                    .a11y_status("providers-apikey-error-text", err.clone())
                    .mt(space::TIGHT)
                    .text_color(palette.status_danger)
                    .child(err)
            }))
    }
}
