use super::*;

impl ProvidersTabView {
    pub(super) fn render_credential_header(
        &self,
        detail: &CredentialDetail<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (gpui::Div, SharedString) {
        let CredentialDetail {
            palette,
            mono_family,
            detail_kbd,
            prov_entry,
            is_dual_auth,
            is_configured,
            is_cloudflare,
            is_cf_gateway,
            has_stale_override,
            use_oauth,
            endpoint_mode,
            configured_base_url,
            endpoint_summary,
            has_detail_models,
            first_model_stop_idx,
            ..
        } = *detail;
        let tr_auth = self.detail_tracker.clone();
        let tr_oauth = self.detail_tracker.clone();
        let tr_oauth_prompt = self.detail_tracker.clone();
        let tr_oauth_submit = self.detail_tracker.clone();
        let tr_reset_url = self.detail_tracker.clone();
        let oauth_focused = self.oauth_btn_focus.is_focused(window);
        let cur_acc = self.account_id_input.read(cx).value().trim().to_owned();
        let cur_gw = self.gateway_id_input.read(cx).value().trim().to_owned();
        let cf_preview = if is_cf_gateway {
            let a = if cur_acc.is_empty() {
                "{accountId}"
            } else {
                cur_acc.as_str()
            };
            let g = if cur_gw.is_empty() {
                "{gatewayId}"
            } else {
                cur_gw.as_str()
            };
            format!("gateway.ai.cloudflare.com/v1/{a}/{g}/*")
        } else {
            let a = if cur_acc.is_empty() {
                "{accountId}"
            } else {
                cur_acc.as_str()
            };
            format!("api.cloudflare.com/client/v4/accounts/{a}/ai/v1")
        };
        let readonly_url_text: SharedString = configured_base_url
            .clone()
            .or_else(|| {
                if is_cloudflare {
                    Some(cf_preview)
                } else {
                    endpoint_summary.clone()
                }
            })
            .unwrap_or_else(|| "官方默认".to_owned())
            .into();

        let credentials = div()
            .mt(px(24.0))
            .w_full()
            .flex()
            .flex_col()
            .children(is_dual_auth.then(|| {
                let oauth_sel = self.auth_method_oauth;
                div()
                    .w_full()
                    .h(px(52.0))
                    .border_b_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(space::SECTION)
                    .on_prepaint(move |bounds, _, _| tr_auth.set("detail-auth-method", bounds))
                    .child(
                        apply_scale(div(), scale::UI)
                            .w(px(184.0))
                            .flex_shrink_0()
                            .text_color(palette.text_secondary)
                            .child(cjk_inline_label("登录方式")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::TIGHT)
                            .child(
                                apply_scale(div(), scale::UI)
                                    .id("providers-method-oauth-chip")
                                    .test_support()
                                    .a11y_toggle_button(
                                        "providers-method-oauth-chip",
                                        "账号授权",
                                        oauth_sel,
                                    )
                                    .h(height::COMPACT)
                                    .px(px(10.0))
                                    .rounded(radius::CONTROL)
                                    .border_1()
                                    .border_color(if oauth_sel {
                                        palette.border_subtle
                                    } else {
                                        gpui_kit::transparent_black()
                                    })
                                    .bg(if oauth_sel {
                                        palette.bg_surface
                                    } else {
                                        gpui_kit::transparent_black()
                                    })
                                    .text_color(if oauth_sel {
                                        palette.text_primary
                                    } else {
                                        palette.text_secondary
                                    })
                                    .flex()
                                    .items_center()
                                    .hover(move |s| {
                                        if oauth_sel {
                                            s
                                        } else {
                                            s.bg(palette.bg_item_hover)
                                                .text_color(palette.text_primary)
                                        }
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.auth_method_oauth = true;
                                        this.key_error = None;
                                        cx.notify();
                                    }))
                                    .child(cjk_inline_label("账号授权")),
                            )
                            .child(
                                apply_scale(div(), scale::UI)
                                    .id("providers-method-apikey-chip")
                                    .test_support()
                                    .a11y_toggle_button(
                                        "providers-method-apikey-chip",
                                        "API Key",
                                        !oauth_sel,
                                    )
                                    .h(height::COMPACT)
                                    .px(px(10.0))
                                    .rounded(radius::CONTROL)
                                    .border_1()
                                    .border_color(if !oauth_sel {
                                        palette.border_subtle
                                    } else {
                                        gpui_kit::transparent_black()
                                    })
                                    .bg(if !oauth_sel {
                                        palette.bg_surface
                                    } else {
                                        gpui_kit::transparent_black()
                                    })
                                    .text_color(if !oauth_sel {
                                        palette.text_primary
                                    } else {
                                        palette.text_secondary
                                    })
                                    .flex()
                                    .items_center()
                                    .hover(move |s| {
                                        if !oauth_sel {
                                            s
                                        } else {
                                            s.bg(palette.bg_item_hover)
                                                .text_color(palette.text_primary)
                                        }
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_builtin_oauth_if_pending(cx);
                                        this.auth_method_oauth = false;
                                        this.key_error = None;
                                        cx.notify();
                                    }))
                                    .child("API Key"),
                            ),
                    )
            }))
            .children(
                (matches!(
                    endpoint_mode,
                    "multi_endpoint" | "managed_oauth" | "cloudflare_template"
                ) && !(is_cloudflare && !use_oauth))
                    .then(|| {
                        let tr_rst_ro = tr_reset_url.clone();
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
                                    .hover(|s| {
                                        s.bg(palette.bg_item_hover).text_color(palette.text_primary)
                                    })
                                    .on_click(cx.listener(|this, _, w, cx| {
                                        this.save_builtin_endpoint(true, w, cx);
                                    }))
                                    .on_prepaint(move |bounds, _, _| {
                                        tr_rst_ro.set("detail-reset-url", bounds)
                                    })
                                    .child(cjk_inline_label("恢复默认"))
                            }))
                    }),
            )
            .children(use_oauth.then(|| {
                let status_label: SharedString =
                    self.oauth_code_hint.clone().unwrap_or_else(|| {
                        if prov_entry
                            .and_then(|p| p.auth_type.as_deref())
                            .is_some_and(|t| t == "oauth")
                        {
                            "已授权".into()
                        } else {
                            "未授权".into()
                        }
                    });
                let action_label = if self.oauth_pending {
                    "授权中…"
                } else if prov_entry
                    .and_then(|p| p.auth_type.as_deref())
                    .is_some_and(|t| t == "oauth")
                {
                    "重新授权"
                } else {
                    "开始授权"
                };
                div()
                    .w_full()
                    .h(layout::SETTINGS_ROW_SINGLE)
                    .border_b_1()
                    .border_color(if self.key_error.is_some() {
                        palette.status_danger
                    } else if oauth_focused {
                        palette.border_focus
                    } else {
                        palette.border_subtle
                    })
                    .flex()
                    .items_center()
                    .gap(space::SECTION)
                    .capture_action(cx.listener(move |this, _: &MoveDown, window, cx| {
                        if has_detail_models && this.oauth_btn_focus.is_focused(window) {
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
                            .text_color(if oauth_focused {
                                palette.text_primary
                            } else {
                                palette.text_secondary
                            })
                            .child(cjk_inline_label("账号授权")),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(if is_configured {
                                palette.text_primary
                            } else {
                                palette.text_muted
                            })
                            .child(status_label),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("providers-builtin-oauth-btn")
                            .test_support()
                            .a11y_button("providers-builtin-oauth-btn", action_label)
                            .track_focus(&self.oauth_btn_focus)
                            .mr(px(-8.0))
                            .h(height::COMPACT)
                            .px(space::INLINE)
                            .rounded(radius::CONTROL)
                            .text_color(palette.accent_ink)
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
                            .on_click(cx.listener(|this, ev: &gpui::ClickEvent, w, cx| {
                                let from_kbd = matches!(ev, gpui::ClickEvent::Keyboard(_));
                                this.detail_kbd_active = from_kbd;
                                this.detail_last_pointer = from_kbd.then(|| w.mouse_position());
                                this.start_builtin_oauth(w, cx);
                            }))
                            .on_prepaint(move |bounds, _, _| {
                                tr_oauth.set("detail-oauth-btn", bounds)
                            })
                            .child(cjk_inline_label(action_label)),
                    )
            }))
            .children((use_oauth && self.oauth_prompt_id.is_some()).then(|| {
                div()
                    .w_full()
                    .h(px(52.0))
                    .border_b_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .items_center()
                    .gap(space::SECTION)
                    .on_prepaint(move |bounds, _, _| {
                        tr_oauth_prompt.set("detail-oauth-prompt-row", bounds)
                    })
                    .child(
                        apply_scale(div(), scale::UI)
                            .w(px(184.0))
                            .flex_shrink_0()
                            .text_color(palette.text_secondary)
                            .child(cjk_inline_label("授权码")),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.oauth_prompt_input)
                                .accessibility_id("providers-oauth-prompt-input")
                                .aria_label("授权码")
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .p_0(),
                        ),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("providers-oauth-prompt-submit-btn")
                            .test_support()
                            .a11y_button("providers-oauth-prompt-submit-btn", "提交")
                            .track_focus(&self.oauth_prompt_submit_focus)
                            .mr(px(-8.0))
                            .h(height::COMPACT)
                            .px(space::INLINE)
                            .rounded(radius::CONTROL)
                            .text_color(palette.accent_ink)
                            .flex()
                            .items_center()
                            .hover(|s| s.bg(palette.bg_item_hover))
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.submit_builtin_oauth_prompt(w, cx);
                            }))
                            .on_prepaint(move |bounds, _, _| {
                                tr_oauth_submit.set("detail-oauth-prompt-submit", bounds)
                            })
                            .child(cjk_inline_label("提交")),
                    )
            }));
        (credentials, readonly_url_text)
    }
}
