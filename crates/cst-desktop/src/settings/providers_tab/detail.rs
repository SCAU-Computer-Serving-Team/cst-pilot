use super::*;

impl ProvidersTabView {
    pub(super) fn render_detail(
        &mut self,
        frame: ProvidersFrame<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
        pid: &str,
    ) -> ProvidersTabRoot {
        let ProvidersFrame {
            snap,
            palette,
            mono_family,
            kbd_style,
            slide_opacity,
            slide_dx,
        } = frame;
        self.detail_tracker.clear();
        let pid_owned = pid.to_owned();
        let prov_entry = snap
            .auth_providers
            .as_ref()
            .and_then(|list| list.iter().find(|p| p.id == pid_owned));
        let prov_name = prov_entry
            .map(|p| p.name.clone())
            .unwrap_or_else(|| pid_owned.clone());
        let is_configured = prov_entry.and_then(|p| p.configured) == Some(true);
        let supports_api_key = prov_entry.map(|p| p.supports_api_key).unwrap_or(true);
        let supports_oauth = prov_entry.map(|p| p.supports_oauth).unwrap_or(false);
        let is_dual_auth = supports_api_key && supports_oauth;
        let use_oauth = !supports_api_key || (supports_oauth && self.auth_method_oauth);
        let can_remove = prov_entry.is_some_and(|p| {
            p.auth_type.is_some() || p.requires_login || p.configured_base_url.is_some()
        });
        let is_env_only_cred = prov_entry.is_some_and(|p| {
            p.credential_source.as_deref() == Some("env") && p.auth_type.is_none()
        });
        let endpoint_mode = prov_entry
            .and_then(|p| p.endpoint_mode.as_deref())
            .unwrap_or(
                if matches!(
                    pid_owned.as_str(),
                    "cloudflare-workers-ai" | "cloudflare-ai-gateway"
                ) {
                    "cloudflare_template"
                } else if matches!(
                    pid_owned.as_str(),
                    "opencode-go" | "opencode" | "openrouter" | "fireworks"
                ) {
                    "multi_endpoint"
                } else if matches!(
                    pid_owned.as_str(),
                    "cstoa"
                        | "openai-codex"
                        | "github-copilot"
                        | "google-gemini-cli"
                        | "google-antigravity"
                ) {
                    "managed_oauth"
                } else {
                    "single"
                },
            );
        let default_base_url = prov_entry
            .and_then(|p| p.default_base_url.clone())
            .unwrap_or_default();
        let configured_base_url = prov_entry.and_then(|p| p.configured_base_url.clone());
        let effective_base_url = configured_base_url
            .clone()
            .unwrap_or_else(|| default_base_url.clone());
        let endpoint_summary = prov_entry.and_then(|p| p.endpoint_summary.clone());
        let filter_q = self.search_input.read(cx).value().trim().to_lowercase();
        let all_provider_models: Vec<_> = snap
            .models
            .as_ref()
            .map(|m| {
                m.catalog
                    .iter()
                    .filter(|mc| mc.provider == pid_owned)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let total_models_count = all_provider_models.len();
        let enabled_set: HashSet<String> = self
            .enabled_scope
            .model_rows()
            .map(|(_, id)| id.to_owned())
            .collect();
        let enabled_in_provider = if is_configured {
            all_provider_models
                .iter()
                .filter(|m| enabled_set.contains(&format!("{}/{}", m.provider, m.id)))
                .count()
        } else {
            0
        };
        let catalog_models: Vec<_> = all_provider_models
            .into_iter()
            .filter(|mc| {
                filter_q.is_empty()
                    || mc.id.to_lowercase().contains(&filter_q)
                    || mc.name.to_lowercase().contains(&filter_q)
            })
            .collect();

        let is_cf_workers = pid_owned == "cloudflare-workers-ai";
        let is_cf_gateway = pid_owned == "cloudflare-ai-gateway";
        let is_cloudflare = is_cf_workers || is_cf_gateway;
        let cur_url_val = self.base_url_input.read(cx).value().trim().to_owned();
        let cur_key_empty = self.read_key(cx).is_empty();
        let url_differs_from_default = configured_base_url.is_some()
            || (!default_base_url.is_empty()
                && cur_url_val.trim_end_matches('/') != default_base_url.trim_end_matches('/'));
        let url_differs_from_effective =
            cur_url_val.trim_end_matches('/') != effective_base_url.trim_end_matches('/');
        let has_stale_override = configured_base_url.is_some();

        // Build all interactive stops in exact top-to-bottom visual order: `(group_id, target)`.
        let has_saved_api_key =
            is_configured && prov_entry.and_then(|p| p.auth_type.as_deref()) != Some("oauth");
        let mut detail_stops: Vec<(usize, DetailTarget)> = Vec::new();
        let mut next_group = 0usize;
        let mut push_group = |items: &[DetailTarget]| {
            if !items.is_empty() {
                let g = next_group;
                next_group += 1;
                for item in items {
                    detail_stops.push((g, item.clone()));
                }
            }
        };

        push_group(&[DetailTarget::Back]);
        if is_dual_auth {
            push_group(&[DetailTarget::AuthMethod]);
        }
        let shows_readonly_url = matches!(
            endpoint_mode,
            "multi_endpoint" | "managed_oauth" | "cloudflare_template"
        ) && !(is_cloudflare && !use_oauth);
        if shows_readonly_url && has_stale_override {
            push_group(&[DetailTarget::ResetUrl]);
        }
        if use_oauth {
            push_group(&[DetailTarget::OAuthAction]);
            if self.oauth_prompt_id.is_some() {
                push_group(&[
                    DetailTarget::OAuthPromptInput,
                    DetailTarget::OAuthPromptSubmit,
                ]);
            }
        } else {
            if is_cloudflare {
                push_group(&[DetailTarget::AccountIdInput]);
                if is_cf_gateway {
                    push_group(&[DetailTarget::GatewayIdInput]);
                }
                if has_stale_override {
                    push_group(&[DetailTarget::ResetUrl]);
                }
            }
            if endpoint_mode == "single" {
                let mut url_row = vec![DetailTarget::BaseUrlInput];
                if url_differs_from_default {
                    url_row.push(DetailTarget::ResetUrl);
                }
                if url_differs_from_effective && cur_key_empty {
                    url_row.push(DetailTarget::SaveUrl);
                }
                push_group(&url_row);
            }
            let mut key_row = vec![DetailTarget::ApiKeyInput];
            if has_saved_api_key && self.editing_key {
                key_row.push(DetailTarget::CancelEditKey);
            }
            key_row.push(DetailTarget::TestApiKey);
            key_row.push(DetailTarget::SaveApiKey);
            push_group(&key_row);
        }
        push_group(&[DetailTarget::ModelSearchBtn, DetailTarget::ModelRefreshBtn]);
        if self.search_visible {
            push_group(&[DetailTarget::ModelSearchInput]);
        }
        for m in &catalog_models {
            push_group(&[DetailTarget::Model(format!("{}/{}", m.provider, m.id))]);
        }
        if can_remove {
            push_group(&[DetailTarget::RemoveCredentials]);
        }
        drop(push_group);
        let first_model_stop_idx = detail_stops
            .iter()
            .position(|(_, t)| matches!(t, DetailTarget::Model(_)))
            .unwrap_or(detail_stops.len());

        let detail_clamped_idx = if let Some(ref target) = self.detail_selected_target {
            detail_stops
                .iter()
                .position(|(_, t)| t == target)
                .unwrap_or_else(|| {
                    self.detail_selected_idx
                        .min(detail_stops.len().saturating_sub(1))
                })
        } else {
            self.detail_selected_idx
                .min(detail_stops.len().saturating_sub(1))
        };
        self.detail_selected_idx = detail_clamped_idx;
        let detail_spec_for_target = |idx: usize, target: &DetailTarget| -> KbdDynamicSpec {
            match target {
                DetailTarget::Back => {
                    KbdDynamicSpec::control("back-btn", KbdRailPlacement::BottomCenter)
                }
                DetailTarget::AuthMethod => KbdDynamicSpec::hairline_row("detail-auth-method"),
                DetailTarget::AccountIdInput => KbdDynamicSpec::hairline_row("detail-acc-row"),
                DetailTarget::GatewayIdInput => KbdDynamicSpec::hairline_row("detail-gw-row"),
                DetailTarget::BaseUrlInput => KbdDynamicSpec::hairline_row("detail-url-row"),
                DetailTarget::ResetUrl => {
                    KbdDynamicSpec::control("detail-reset-url", KbdRailPlacement::LeftOutside)
                }
                DetailTarget::SaveUrl => {
                    KbdDynamicSpec::control("detail-save-url", KbdRailPlacement::LeftOutside)
                        .with_tone(KbdTone::Accent)
                }
                DetailTarget::ApiKeyInput => KbdDynamicSpec::hairline_row("detail-key-row"),
                DetailTarget::CancelEditKey => {
                    KbdDynamicSpec::control("detail-cancel-key", KbdRailPlacement::LeftOutside)
                }
                DetailTarget::TestApiKey => {
                    KbdDynamicSpec::control("detail-test-key", KbdRailPlacement::LeftOutside)
                }
                DetailTarget::SaveApiKey => {
                    KbdDynamicSpec::control("detail-save-key", KbdRailPlacement::LeftOutside)
                        .with_tone(KbdTone::Accent)
                }
                DetailTarget::OAuthAction => {
                    KbdDynamicSpec::control("detail-oauth-btn", KbdRailPlacement::LeftOutside)
                        .with_tone(KbdTone::Accent)
                }
                DetailTarget::OAuthPromptInput => {
                    KbdDynamicSpec::hairline_row("detail-oauth-prompt-row")
                }
                DetailTarget::OAuthPromptSubmit => KbdDynamicSpec::control(
                    "detail-oauth-prompt-submit",
                    KbdRailPlacement::LeftOutside,
                )
                .with_tone(KbdTone::Accent),
                DetailTarget::ModelSearchBtn => {
                    KbdDynamicSpec::control("detail-hdr-search", KbdRailPlacement::BottomCenter)
                }
                DetailTarget::ModelRefreshBtn => {
                    KbdDynamicSpec::control("detail-hdr-refresh", KbdRailPlacement::BottomCenter)
                }
                DetailTarget::ModelSearchInput => KbdDynamicSpec::hairline_row("detail-search-row"),
                DetailTarget::Model(_) => {
                    let model_row_idx = idx.saturating_sub(first_model_stop_idx);
                    KbdDynamicSpec::hairline_row(format!("detail-row-{model_row_idx}"))
                }
                DetailTarget::RemoveCredentials => {
                    KbdDynamicSpec::control("rm-trigger", KbdRailPlacement::LeftOutside)
                        .with_tone(KbdTone::Danger)
                }
            }
        };
        let detail_list_focused = self.detail_list_focus.is_focused(window);
        let detail_kbd = self.detail_kbd_active;
        let active_detail_spec = if !detail_kbd {
            None
        } else if self.back_btn_focus.is_focused(window) {
            Some(KbdDynamicSpec::control(
                "back-btn",
                KbdRailPlacement::BottomCenter,
            ))
        } else if self.test_key_btn_focus.is_focused(window) {
            Some(KbdDynamicSpec::control(
                "detail-test-key",
                KbdRailPlacement::LeftOutside,
            ))
        } else if self.save_key_btn_focus.is_focused(window) {
            Some(
                KbdDynamicSpec::control("detail-save-key", KbdRailPlacement::LeftOutside)
                    .with_tone(KbdTone::Accent),
            )
        } else if self.save_url_btn_focus.is_focused(window) {
            Some(
                KbdDynamicSpec::control("detail-save-url", KbdRailPlacement::LeftOutside)
                    .with_tone(KbdTone::Accent),
            )
        } else if self.reset_url_btn_focus.is_focused(window) {
            Some(KbdDynamicSpec::control(
                "detail-reset-url",
                KbdRailPlacement::LeftOutside,
            ))
        } else if self.oauth_btn_focus.is_focused(window) {
            Some(
                KbdDynamicSpec::control("detail-oauth-btn", KbdRailPlacement::LeftOutside)
                    .with_tone(KbdTone::Accent),
            )
        } else if self.hdr_search_btn_focus.is_focused(window) {
            Some(KbdDynamicSpec::control(
                "detail-hdr-search",
                KbdRailPlacement::BottomCenter,
            ))
        } else if self.hdr_refresh_btn_focus.is_focused(window) {
            Some(KbdDynamicSpec::control(
                "detail-hdr-refresh",
                KbdRailPlacement::BottomCenter,
            ))
        } else if self.hdr_add_model_btn_focus.is_focused(window) {
            Some(KbdDynamicSpec::control(
                "detail-hdr-add",
                KbdRailPlacement::BottomCenter,
            ))
        } else if self.remove_trigger_focus.is_focused(window) && !self.confirm_remove {
            Some(
                KbdDynamicSpec::control("rm-trigger", KbdRailPlacement::LeftOutside)
                    .with_tone(KbdTone::Danger),
            )
        } else if detail_list_focused && !detail_stops.is_empty() {
            Some(detail_spec_for_target(
                detail_clamped_idx,
                &detail_stops[detail_clamped_idx].1,
            ))
        } else {
            None
        };

        let url_focused = self
            .base_url_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let acc_focused = self
            .account_id_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let gw_focused = self
            .gateway_id_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let key_focused = self
            .api_key_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);

        let has_detail_models = !catalog_models.is_empty();
        let models_frame = DetailModelsFrame {
            catalog_models: &catalog_models,
            is_configured,
            enabled_set: &enabled_set,
            palette,
            detail_kbd,
            total_models_count,
            enabled_in_provider,
            first_model_stop_idx,
        };
        let key_state = DetailKeyState {
            first_model_stop_idx,
            is_dual_auth,
            is_configured,
            can_remove,
            has_saved_api_key,
        };

        let refresh_failed_state = window.use_keyed_state(
            SharedString::from(format!("providers-detail-refresh-failed-{pid_owned}")),
            cx,
            |_, _| false,
        );
        let refresh_failed_for_key = refresh_failed_state.clone();
        let model_rows = self.render_detail_model_rows(models_frame, window, cx);
        div()
            .id("settings-providers-tab")
            .test_support()
            .a11y_region("settings-providers-tab", "提供商设置")
            .w_full()
            .relative()
            .left(slide_dx)
            .opacity(slide_opacity)
            .track_focus(&self.detail_list_focus)
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                if this.detail_kbd_active
                    && pointer_moved_past_threshold(&mut this.detail_last_pointer, ev.position)
                {
                    this.detail_kbd_active = false;
                    cx.notify();
                }
            }))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, w, cx| {
                if ev.keystroke.key.as_str() == "tab"
                    && !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.alt
                    && !ev.keystroke.modifiers.platform
                {
                    this.detail_kbd_active = true;
                    this.detail_last_pointer = Some(w.mouse_position());
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, w, cx| {
                this.handle_detail_key(
                    &detail_stops,
                    key_state,
                    &refresh_failed_for_key,
                    ev,
                    w,
                    cx,
                );
            }))
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::MD)
                    .child(self.render_back_bar(
                        Some(self.detail_tracker.clone()),
                        detail_kbd,
                        &palette,
                        window,
                        cx,
                    ))
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap(space::MD)
                            .child(
                                apply_scale(div(), scale::TITLE)
                                    .text_color(palette.text_primary)
                                    .child(SharedString::from(prov_name)),
                            )
                            .children(is_configured.then(|| {
                                div()
                                    .pb(px(1.0))
                                    .flex()
                                    .items_center()
                                    .gap(space::TIGHT)
                                    .child(
                                        div()
                                            .w(px(6.0))
                                            .h(px(6.0))
                                            .rounded(radius::FULL)
                                            .bg(palette.status_success),
                                    )
                                    .child(
                                        apply_scale(div(), scale::UI)
                                            .text_color(palette.text_secondary)
                                            .child(cjk_inline_label("已连接")),
                                    )
                            })),
                    ),
            )
            // 24px gap -> frameless 52px hairline rows (no `连接与凭据` heading)
            .child({
                let detail = CredentialDetail {
                    palette,
                    mono_family: &mono_family,
                    detail_kbd,
                    prov_entry,
                    is_dual_auth,
                    is_configured,
                    is_cloudflare,
                    is_cf_gateway,
                    has_stale_override,
                    use_oauth,
                    endpoint_mode,
                    configured_base_url: &configured_base_url,
                    endpoint_summary: &endpoint_summary,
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
                };
                let (credentials, readonly_url_text) =
                    self.render_credential_header(&detail, window, cx);
                self.render_api_credentials(&detail, credentials, readonly_url_text, cx)
            })
            // 40px gap -> 可用模型
            .child(self.render_detail_models(
                models_frame,
                model_rows,
                refresh_failed_state,
                window,
                cx,
            ))
            .children(can_remove.then(|| {
                div()
                    .mt(px(40.0))
                    .w_full()
                    .child(self.render_detail_remove_bar(
                        detail_kbd,
                        &palette,
                        kbd_style,
                        window,
                        cx,
                    ))
            }))
            .child(render_gliding_dynamic_indicator(
                "providers-detail-list",
                kbd_style,
                active_detail_spec,
                self.detail_tracker.clone(),
                &palette,
                window,
                cx,
            ))
    }
    fn render_detail_remove_bar(
        &self,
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
                .gap(space::SM)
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
                        DialogNavStep::Activate(_) => {}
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
                        .px(space::SM)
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
                        .px(space::SM)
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
            let tr = self.detail_tracker.clone();
            apply_scale(div(), scale::UI_MEDIUM)
                .id("providers-remove-cred-btn")
                .test_support()
                .a11y_button("providers-remove-cred-btn", "移除")
                .track_focus(&self.remove_trigger_focus)
                .mr(px(-8.0))
                .h(height::COMPACT)
                .px(space::SM)
                .rounded(radius::CONTROL)
                .text_color(palette.status_danger)
                .flex()
                .items_center()
                .gap(space::TIGHT)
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
                .on_prepaint(move |bounds, _, _| tr.set("rm-trigger", bounds))
                .child(
                    Icon::new(IconName::Trash)
                        .size(px(14.0))
                        .text_color(palette.status_danger),
                )
                .child(cjk_inline_label("移除"))
                .into_any_element()
        };

        div()
            .id("providers-remove-credentials-card-gawme")
            .test_support()
            .w_full()
            .h(px(44.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(space::LG)
            .child(
                apply_scale(div(), scale::UI)
                    .min_w_0()
                    .truncate()
                    .text_color(palette.text_secondary)
                    .child(cjk_inline_label("移除后将隐藏该服务下的关联模型")),
            )
            .child(right_el)
    }

    fn handle_detail_key(
        &mut self,
        detail_stops: &[(usize, DetailTarget)],
        key_state: DetailKeyState,
        refresh_failed_state: &Entity<bool>,
        ev: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let DetailKeyState {
            first_model_stop_idx,
            is_dual_auth,
            is_configured,
            can_remove,
            has_saved_api_key,
        } = key_state;
        let this = self;
        if !this.detail_list_focus.is_focused(w)
            || ev.keystroke.modifiers != gpui::Modifiers::default()
        {
            return;
        }
        let key = ev.keystroke.key.as_str();
        if !ev.is_held && key == "backspace" {
            cx.stop_propagation();
            this.return_to_provider_list(true, w, cx);
            return;
        }
        if detail_stops.is_empty() {
            if key == "up" {
                this.detail_kbd_active = false;
                cx.stop_propagation();
                cx.emit(ProvidersTabEvent::ReturnToTabBar);
                cx.notify();
            }
            return;
        }
        let cur = this
            .detail_selected_target
            .as_ref()
            .and_then(|target| detail_stops.iter().position(|(_, t)| t == target))
            .unwrap_or_else(|| this.detail_selected_idx.min(detail_stops.len() - 1));
        let (cur_group, ref cur_target) = detail_stops[cur];

        let move_to = |this: &mut Self, next: usize, w: &mut Window, cx: &mut Context<Self>| {
            let target = detail_stops[next].1.clone();
            let scroll_key = match &target {
                DetailTarget::Back => "back-btn".to_owned(),
                DetailTarget::AuthMethod => "detail-auth-method".to_owned(),
                DetailTarget::AccountIdInput => "detail-acc-row".to_owned(),
                DetailTarget::GatewayIdInput => "detail-gw-row".to_owned(),
                DetailTarget::BaseUrlInput => "detail-url-row".to_owned(),
                DetailTarget::ResetUrl => "detail-reset-url".to_owned(),
                DetailTarget::SaveUrl => "detail-save-url".to_owned(),
                DetailTarget::ApiKeyInput => "detail-key-row".to_owned(),
                DetailTarget::CancelEditKey => "detail-cancel-key".to_owned(),
                DetailTarget::TestApiKey => "detail-test-key".to_owned(),
                DetailTarget::SaveApiKey => "detail-save-key".to_owned(),
                DetailTarget::OAuthAction => "detail-oauth-btn".to_owned(),
                DetailTarget::OAuthPromptInput => "detail-oauth-prompt-row".to_owned(),
                DetailTarget::OAuthPromptSubmit => "detail-oauth-prompt-submit".to_owned(),
                DetailTarget::ModelSearchBtn => "detail-hdr-search".to_owned(),
                DetailTarget::ModelRefreshBtn => "detail-hdr-refresh".to_owned(),
                DetailTarget::ModelSearchInput => "detail-search-row".to_owned(),
                DetailTarget::Model(_) => {
                    format!("detail-row-{}", next.saturating_sub(first_model_stop_idx))
                }
                DetailTarget::RemoveCredentials => "rm-trigger".to_owned(),
            };
            this.detail_selected_idx = next;
            this.detail_selected_target = Some(target);
            this.detail_kbd_active = true;
            this.detail_last_pointer = Some(w.mouse_position());
            scroll_dynamic_target_into_view(
                &this.body_scroll,
                &this.detail_tracker,
                scroll_key,
                16.0,
                w,
            );
            cx.stop_propagation();
            cx.notify();
        };

        match key {
            "up" => {
                let prev_group_last = detail_stops[..cur]
                    .iter()
                    .rposition(|(g, _)| *g < cur_group);
                if let Some(last_in_prev) = prev_group_last {
                    let prev_group = detail_stops[last_in_prev].0;
                    let first_in_prev = detail_stops
                        .iter()
                        .position(|(g, _)| *g == prev_group)
                        .unwrap_or(last_in_prev);
                    move_to(this, first_in_prev, w, cx);
                } else {
                    this.detail_kbd_active = false;
                    cx.stop_propagation();
                    cx.emit(ProvidersTabEvent::ReturnToTabBar);
                    cx.notify();
                }
            }
            "down" => {
                if let Some(next_idx) = detail_stops
                    .iter()
                    .enumerate()
                    .skip(cur + 1)
                    .find_map(|(i, (g, _))| (*g > cur_group).then_some(i))
                {
                    move_to(this, next_idx, w, cx);
                }
            }
            "left" => {
                if matches!(cur_target, DetailTarget::AuthMethod) && is_dual_auth {
                    if !this.auth_method_oauth {
                        this.auth_method_oauth = true;
                        this.key_error = None;
                        this.detail_kbd_active = true;
                        this.detail_last_pointer = Some(w.mouse_position());
                        cx.notify();
                    }
                    cx.stop_propagation();
                } else if cur > 0 && detail_stops[cur - 1].0 == cur_group {
                    move_to(this, cur - 1, w, cx);
                }
            }
            "right" => {
                if matches!(cur_target, DetailTarget::AuthMethod) && is_dual_auth {
                    if this.auth_method_oauth {
                        this.cancel_builtin_oauth_if_pending(cx);
                        this.auth_method_oauth = false;
                        this.key_error = None;
                        this.detail_kbd_active = true;
                        this.detail_last_pointer = Some(w.mouse_position());
                        cx.notify();
                    }
                    cx.stop_propagation();
                } else if matches!(cur_target, DetailTarget::ModelRefreshBtn) {
                    this.detail_kbd_active = true;
                    this.detail_last_pointer = Some(w.mouse_position());
                    this.hdr_add_model_btn_focus.focus(w, cx);
                    cx.stop_propagation();
                    cx.notify();
                } else if cur + 1 < detail_stops.len() && detail_stops[cur + 1].0 == cur_group {
                    move_to(this, cur + 1, w, cx);
                }
            }
            "home" => {
                move_to(this, 0, w, cx);
            }
            "end" => {
                move_to(this, detail_stops.len() - 1, w, cx);
            }
            "enter" | "space" if !ev.is_held => {
                let is_enter = key == "enter";
                cx.stop_propagation();
                match cur_target {
                    DetailTarget::Back => {
                        this.return_to_provider_list(true, w, cx);
                    }
                    DetailTarget::AuthMethod if is_dual_auth => {
                        if this.auth_method_oauth {
                            this.cancel_builtin_oauth_if_pending(cx);
                            this.auth_method_oauth = false;
                        } else {
                            this.auth_method_oauth = true;
                        }
                        this.key_error = None;
                        this.detail_kbd_active = true;
                        this.detail_last_pointer = Some(w.mouse_position());
                        cx.notify();
                    }
                    DetailTarget::AccountIdInput if is_enter => {
                        this.detail_kbd_active = false;
                        this.detail_selected_target = Some(DetailTarget::AccountIdInput);
                        this.account_id_input.update(cx, |i, cx| i.focus(w, cx));
                        cx.notify();
                    }
                    DetailTarget::GatewayIdInput if is_enter => {
                        this.detail_kbd_active = false;
                        this.detail_selected_target = Some(DetailTarget::GatewayIdInput);
                        this.gateway_id_input.update(cx, |i, cx| i.focus(w, cx));
                        cx.notify();
                    }
                    DetailTarget::BaseUrlInput if is_enter => {
                        this.detail_kbd_active = false;
                        this.detail_selected_target = Some(DetailTarget::BaseUrlInput);
                        this.base_url_input.update(cx, |i, cx| i.focus(w, cx));
                        cx.notify();
                    }
                    DetailTarget::ResetUrl => {
                        this.save_builtin_endpoint(true, w, cx);
                    }
                    DetailTarget::SaveUrl => {
                        this.save_builtin_endpoint(false, w, cx);
                    }
                    DetailTarget::ApiKeyInput if is_enter => {
                        this.editing_key = true;
                        this.detail_kbd_active = false;
                        this.detail_selected_target = Some(DetailTarget::ApiKeyInput);
                        this.api_key_input.update(cx, |i, cx| i.focus(w, cx));
                        cx.notify();
                    }
                    DetailTarget::CancelEditKey => {
                        this.editing_key = false;
                        this.clear_key(w, cx);
                        this.key_error = None;
                        this.detail_selected_target = Some(DetailTarget::ApiKeyInput);
                        this.detail_kbd_active = true;
                        this.detail_last_pointer = Some(w.mouse_position());
                        cx.notify();
                    }
                    DetailTarget::TestApiKey => {
                        this.test_builtin_connection(w, cx);
                    }
                    DetailTarget::SaveApiKey => {
                        if has_saved_api_key && !this.editing_key {
                            this.editing_key = true;
                            this.detail_kbd_active = false;
                            this.detail_selected_target = Some(DetailTarget::ApiKeyInput);
                            this.api_key_input.update(cx, |i, cx| i.focus(w, cx));
                            cx.notify();
                        } else {
                            this.save_builtin_api_key(w, cx);
                        }
                    }
                    DetailTarget::OAuthAction => {
                        this.start_builtin_oauth(w, cx);
                    }
                    DetailTarget::OAuthPromptInput if is_enter => {
                        this.detail_kbd_active = false;
                        this.detail_selected_target = Some(DetailTarget::OAuthPromptInput);
                        this.oauth_prompt_input.update(cx, |i, cx| i.focus(w, cx));
                        cx.notify();
                    }
                    DetailTarget::OAuthPromptSubmit => {
                        this.submit_builtin_oauth_prompt(w, cx);
                    }
                    DetailTarget::ModelSearchBtn => {
                        this.search_visible = !this.search_visible;
                        if this.search_visible {
                            this.detail_kbd_active = false;
                            this.detail_selected_target = Some(DetailTarget::ModelSearchInput);
                            this.search_input.update(cx, |i, cx| i.focus(w, cx));
                        } else {
                            this.search_input.update(cx, |i, cx| i.set_value("", w, cx));
                            this.detail_kbd_active = true;
                            this.detail_last_pointer = Some(w.mouse_position());
                        }
                        cx.notify();
                    }
                    DetailTarget::ModelRefreshBtn => {
                        this.trigger_detail_refresh_models(refresh_failed_state.clone(), cx);
                    }
                    DetailTarget::ModelSearchInput if is_enter => {
                        this.detail_kbd_active = false;
                        this.detail_selected_target = Some(DetailTarget::ModelSearchInput);
                        this.search_input.update(cx, |i, cx| i.focus(w, cx));
                        cx.notify();
                    }
                    DetailTarget::Model(fid) if is_configured => {
                        this.detail_kbd_active = true;
                        this.detail_last_pointer = Some(w.mouse_position());
                        this.toggle_builtin_model_enabled(fid.clone(), cx);
                    }
                    DetailTarget::RemoveCredentials if can_remove => {
                        this.open_remove_confirm(w, cx);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}
