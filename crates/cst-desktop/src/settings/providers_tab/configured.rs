use super::*;

impl ProvidersTabView {
    pub(super) fn render_configured(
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
        let cstoa_requires_login = providers
            .iter()
            .find(|p| p.id == "cstoa")
            .is_some_and(|p| p.requires_login);
        let cstoa_signed_in =
            snap.account.as_ref().is_some_and(|a| a.signed_in) && !cstoa_requires_login;
        let (raw_cstoa_meta, cstoa_warning) =
            format_cstoa_status(snap.account.as_deref(), cstoa_requires_login);
        let cstoa_meta = if cstoa_requires_login {
            "凭据已失效 · 需要重新登录".to_owned()
        } else if cstoa_signed_in && !raw_cstoa_meta.contains("账号授权") {
            if let Some(prefix) = raw_cstoa_meta.strip_suffix(" · 已登录") {
                format!("{prefix} · 账号授权 · 已登录")
            } else {
                raw_cstoa_meta
            }
        } else {
            raw_cstoa_meta
        };
        let cstoa_meta_color = if cstoa_warning {
            palette.status_warning
        } else {
            palette.text_secondary
        };

        let configured_others: Vec<_> = providers
            .iter()
            .filter(|p| p.id != "cstoa" && (p.configured == Some(true) || p.requires_login))
            .collect();
        #[derive(Clone)]
        enum ProviderListTarget {
            AddProvider,
            Cstoa,
            Configured(String),
        }
        // D2: Visual top-to-bottom order: [0: 添加提供商, 1: 计维CSTOA, 2..N: 已配置服务]
        let kbd_targets: Vec<ProviderListTarget> = std::iter::once(ProviderListTarget::AddProvider)
            .chain(std::iter::once(ProviderListTarget::Cstoa))
            .chain(
                configured_others
                    .iter()
                    .map(|p| ProviderListTarget::Configured(p.id.clone())),
            )
            .collect();
        let clamped_idx = self.list_selected_idx.min(kbd_targets.len() - 1);
        let list_focused = self.list_focus.is_focused(window);
        let active_spec =
            (list_focused && self.list_kbd_active && !kbd_targets.is_empty()).then(|| {
                match kbd_targets[clamped_idx] {
                    ProviderListTarget::AddProvider => {
                        KbdDynamicSpec::control("cfg-row-add", KbdRailPlacement::BottomCenter)
                    }
                    _ => KbdDynamicSpec::hairline_row(format!("cfg-row-{clamped_idx}")),
                }
            });
        let kbd_active = self.list_kbd_active;
        let tr_cstoa = self.list_tracker.clone();
        let cstoa_kbd_selected = list_focused && kbd_active && clamped_idx == 1;
        let (cstoa_hovered, cstoa_hover_state) =
            motion::hairline_hover_state("providers-cstoa-row", window, cx);
        let cstoa_t = motion::hairline_hover_progress(
            "providers-cstoa-row",
            cstoa_hovered && !kbd_active,
            window,
            cx,
        );
        let cstoa_border = if kbd_active {
            palette.border_subtle
        } else {
            motion::lerp_hsla(palette.border_subtle, palette.accent_solid, cstoa_t)
        };
        let cstoa_action_fg = if cstoa_requires_login {
            palette.status_warning
        } else if cstoa_kbd_selected {
            palette.text_primary
        } else if kbd_active {
            palette.text_secondary
        } else {
            motion::lerp_hsla(palette.text_secondary, palette.text_primary, cstoa_t)
        };
        let cstoa_chevron_fg = if cstoa_requires_login {
            palette.status_warning
        } else if cstoa_kbd_selected {
            palette.text_primary
        } else if kbd_active {
            palette.text_muted
        } else {
            motion::lerp_hsla(palette.text_muted, palette.text_primary, cstoa_t)
        };

        let mut rows_list = div().w_full().flex().flex_col().child(
            div()
                .id("providers-cstoa-pinned-card")
                .test_support()
                .w_full()
                .h(px(64.0))
                .border_b_1()
                .border_color(cstoa_border)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::SECTION)
                .active(|s| s.border_color(palette.accent_hover))
                .on_hover(move |&is_hovered, _, cx| {
                    motion::PointerFlag::set(&cstoa_hover_state, is_hovered, cx);
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.list_kbd_active = false;
                    cx.emit(ProvidersTabEvent::OpenLoginOrAccount {
                        signed_in: cstoa_signed_in,
                    });
                }))
                .on_prepaint(move |bounds, _, _| tr_cstoa.set("cfg-row-1", bounds))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(space::TIGHT)
                        .min_w_0()
                        .child(
                            apply_scale(div(), scale::BODY_MEDIUM)
                                .text_color(palette.text_primary)
                                .child("计维CSTOA"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(space::DETAIL)
                                .children(cstoa_requires_login.then(|| {
                                    Icon::new(IconName::TriangleAlert)
                                        .size(px(14.0))
                                        .text_color(palette.status_warning)
                                }))
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .text_color(cstoa_meta_color)
                                        .child(cjk_inline_label(cstoa_meta)),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("providers-cstoa-action-btn")
                        .test_support()
                        .a11y_button(
                            "providers-cstoa-action-btn",
                            if cstoa_requires_login {
                                "重新登录 计维CSTOA"
                            } else if cstoa_signed_in {
                                "管理 计维CSTOA 账号"
                            } else {
                                "扫码登录 计维CSTOA"
                            },
                        )
                        .h(height::COMPACT)
                        .flex()
                        .items_center()
                        .gap(space::INLINE)
                        .text_color(cstoa_action_fg)
                        .child(
                            apply_scale(
                                div(),
                                if cstoa_requires_login {
                                    scale::UI_MEDIUM
                                } else {
                                    scale::UI
                                },
                            )
                            .child(cjk_inline_label(
                                if cstoa_requires_login {
                                    "重新登录"
                                } else if cstoa_signed_in {
                                    "管理"
                                } else {
                                    "扫码登录"
                                },
                            )),
                        )
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .size(px(14.0))
                                .text_color(cstoa_chevron_fg),
                        ),
                ),
        );

        for (idx, prov) in configured_others.iter().enumerate() {
            let pid = prov.id.clone();
            let pid_btn = pid.clone();
            let tr = self.list_tracker.clone();
            let row_slot = idx + 2;
            let track_key = SharedString::from(format!("cfg-row-{row_slot}"));
            let row_kbd_selected = list_focused && kbd_active && clamped_idx == row_slot;
            let is_expired = prov.requires_login;
            let (status_label, status_color, action_label) = if is_expired {
                (
                    "凭据已失效 · 需要重新登录",
                    palette.status_warning,
                    "重新登录",
                )
            } else if prov.credential_source.as_deref() == Some("env") && prov.auth_type.is_none() {
                ("环境变量 · 已连接", palette.text_secondary, "管理")
            } else if prov.auth_type.as_deref() == Some("oauth") {
                ("账号授权 · 已登录", palette.text_secondary, "管理")
            } else {
                ("API Key · 已连接", palette.text_secondary, "管理")
            };
            let row_id = SharedString::from(format!("provider-row-{pid}"));
            let manage_id = SharedString::from(format!("provider-manage-btn-{pid_btn}"));
            let (row_hovered, row_hover_state) =
                motion::hairline_hover_state(format!("provider-cfg-{pid}"), window, cx);
            let row_t = motion::hairline_hover_progress(
                format!("provider-cfg-{pid}"),
                row_hovered && !kbd_active,
                window,
                cx,
            );
            let row_border = if kbd_active {
                palette.border_subtle
            } else {
                motion::lerp_hsla(palette.border_subtle, palette.accent_solid, row_t)
            };
            let row_action_fg = if is_expired {
                palette.status_warning
            } else if row_kbd_selected {
                palette.text_primary
            } else if kbd_active {
                palette.text_secondary
            } else {
                motion::lerp_hsla(palette.text_secondary, palette.text_primary, row_t)
            };
            let row_chevron_fg = if is_expired {
                palette.status_warning
            } else if row_kbd_selected {
                palette.text_primary
            } else if kbd_active {
                palette.text_muted
            } else {
                motion::lerp_hsla(palette.text_muted, palette.text_primary, row_t)
            };
            rows_list = rows_list.child(
                div()
                    .id(row_id.clone())
                    .test_support()
                    .a11y_listitem(row_id, format!("{}（{status_label}）", prov.name), false)
                    .w_full()
                    .h(px(64.0))
                    .border_b_1()
                    .border_color(row_border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(space::SECTION)
                    .active(|s| s.border_color(palette.accent_hover))
                    .on_hover(move |&is_hovered, _, cx| {
                        motion::PointerFlag::set(&row_hover_state, is_hovered, cx);
                    })
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.list_kbd_active = false;
                        this.return_focus_idx = row_slot;
                        this.select_provider(pid.clone(), false, w, cx);
                    }))
                    .on_prepaint(move |bounds, _, _| tr.set(track_key.clone(), bounds))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(space::TIGHT)
                            .min_w_0()
                            .child(
                                apply_scale(div(), scale::BODY_MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child(SharedString::from(prov.name.clone())),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(space::DETAIL)
                                    .children(is_expired.then(|| {
                                        Icon::new(IconName::TriangleAlert)
                                            .size(px(14.0))
                                            .text_color(palette.status_warning)
                                    }))
                                    .child(
                                        apply_scale(div(), scale::UI)
                                            .text_color(status_color)
                                            .child(cjk_inline_label(status_label)),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id(manage_id.clone())
                            .test_support()
                            .a11y_button(manage_id, format!("{action_label} {}", prov.name))
                            .h(height::COMPACT)
                            .flex()
                            .items_center()
                            .gap(space::INLINE)
                            .text_color(row_action_fg)
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.list_kbd_active = false;
                                this.return_focus_idx = row_slot;
                                this.select_provider(pid_btn.clone(), false, w, cx);
                                cx.stop_propagation();
                            }))
                            .child(
                                apply_scale(
                                    div(),
                                    if is_expired {
                                        scale::UI_MEDIUM
                                    } else {
                                        scale::UI
                                    },
                                )
                                .child(cjk_inline_label(action_label)),
                            )
                            .child(
                                Icon::new(IconName::ChevronRight)
                                    .size(px(14.0))
                                    .text_color(row_chevron_fg),
                            ),
                    ),
            );
        }

        div()
            .id("settings-providers-tab")
            .test_support()
            .a11y_region("settings-providers-tab", "提供商设置")
            .relative()
            .left(slide_dx)
            .opacity(slide_opacity)
            .track_focus(&self.list_focus)
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, w, cx| {
                if !this.list_focus.is_focused(w) {
                    return;
                }
                let cur = this.list_selected_idx.min(kbd_targets.len() - 1);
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
                            Some(ProviderListTarget::AddProvider) => "cfg-row-add".to_owned(),
                            _ => format!("cfg-row-{next}"),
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
                        this.return_focus_idx = idx;
                        match kbd_targets.get(idx) {
                            Some(ProviderListTarget::AddProvider) => {
                                this.open_add_provider_catalog(true, w, cx);
                            }
                            Some(ProviderListTarget::Cstoa) => {
                                cx.emit(ProvidersTabEvent::OpenLoginOrAccount {
                                    signed_in: cstoa_signed_in,
                                });
                            }
                            Some(ProviderListTarget::Configured(pid)) => {
                                this.select_provider(pid.clone(), true, w, cx);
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
            .pt(px(4.0))
            .flex()
            .flex_col()
            .gap(space::INLINE)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        apply_scale(div(), scale::BODY_SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child("已配置"),
                    )
                    .child({
                        let tr_add = self.list_tracker.clone();
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("providers-new-custom-btn")
                            .test_support()
                            .a11y_button("providers-new-custom-btn", "添加提供商")
                            .mr(px(-8.0))
                            .h(height::COMPACT)
                            .px(space::INLINE)
                            .rounded(radius::CONTROL)
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .gap(space::TIGHT)
                            .hover(move |s| {
                                if kbd_active {
                                    s
                                } else {
                                    s.bg(palette.bg_item_hover)
                                }
                            })
                            .active(|s| s.bg(palette.bg_active_press))
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.list_kbd_active = false;
                                this.open_add_provider_catalog(false, w, cx);
                            }))
                            .on_prepaint(move |bounds, _, _| tr_add.set("cfg-row-add", bounds))
                            .child(
                                Icon::new(IconName::Plus)
                                    .size(px(14.0))
                                    .text_color(palette.text_secondary),
                            )
                            .child(cjk_inline_label("添加提供商"))
                    }),
            )
            .child(rows_list)
            .child(render_gliding_dynamic_indicator(
                "providers-configured-list",
                kbd_style,
                active_spec,
                self.list_tracker.clone(),
                &palette,
                window,
                cx,
            ))
    }
}
