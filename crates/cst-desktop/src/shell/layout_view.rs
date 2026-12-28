use super::*;

fn cached_body_style() -> gpui::StyleRefinement {
    let mut style = gpui::StyleRefinement::default();
    style.size.width = Some(gpui::relative(1.0).into());
    style.size.height = Some(gpui::relative(1.0).into());
    style
}

fn mount_body_entity<V: gpui::Render + 'static>(
    view: &Entity<V>,
    allow_cache: bool,
) -> gpui_kit::AnyElement {
    if allow_cache {
        view.clone().cached(cached_body_style()).into_any_element()
    } else {
        view.clone().into_any_element()
    }
}

impl AppShell {
    fn render_workspace_body(
        &self,
        palette: &DesktopPalette,
        allow_body_cache: bool,
        entity: &Entity<Self>,
    ) -> gpui_kit::AnyElement {
        let active_view = self.client.with_workspace(|ws| ws.active_view());
        match self.route {
            ShellRoute::Home => {
                if active_view == WorkspaceView::Tui {
                    mount_body_entity(&self.tui_view, allow_body_cache)
                } else {
                    mount_body_entity(&self.workbench, allow_body_cache)
                }
            }
            ShellRoute::Session => match self.session_subview {
                SessionSubView::Tree => mount_body_entity(&self.branch_tree_view, allow_body_cache),
                SessionSubView::Export => mount_body_entity(&self.export_view, allow_body_cache),
                SessionSubView::Chat => {
                    if active_view == WorkspaceView::Tui {
                        return mount_body_entity(&self.tui_view, allow_body_cache);
                    }
                    let active_session_id = self
                        .client
                        .with_workspace(|ws| ws.active_session_id().map(str::to_owned));
                    if let Some(sum_sid) = active_session_id
                        .filter(|sid| self.branch_summarizing_sessions.contains(sid))
                    {
                        let sid_abort = sum_sid.clone();
                        let ent_abort = entity.clone();
                        div()
                            .size_full()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .id("branch-summarizing-banner")
                                    .test_support()
                                    .a11y_status(
                                        "branch-summarizing-banner",
                                        "正在生成所选分支的上下文总结",
                                    )
                                    .w_full()
                                    .h(height::CONTROL)
                                    .px(space::GROUP)
                                    .rounded_t(radius::ROW)
                                    .bg(palette.bg_surface)
                                    .border_b_1()
                                    .border_color(palette.border_subtle)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        apply_scale(div(), scale::CAPTION_MEDIUM)
                                            .text_color(palette.accent_solid)
                                            .child("正在生成所选分支的上下文总结…"),
                                    )
                                    .child(
                                        apply_scale(div(), scale::CAPTION_MEDIUM)
                                            .id("branch-summarizing-cancel-btn")
                                            .test_support()
                                            .a11y_button(
                                                "branch-summarizing-cancel-btn",
                                                "取消总结",
                                            )
                                            .h(height::INLINE)
                                            .px(space::SM)
                                            .rounded(radius::CONTROL)
                                            .text_color(palette.status_danger)
                                            .flex()
                                            .items_center()
                                            .on_click(move |_, _, cx| {
                                                let s = sid_abort.clone();
                                                ent_abort.update(cx, |this, cx| {
                                                    this.branch_summarizing_sessions.remove(&s);
                                                    let c = this.client.clone();
                                                    cx.spawn(async move |_, _| {
                                                        let _ = c.abort_session(s).await;
                                                    })
                                                    .detach();
                                                    cx.notify();
                                                });
                                            })
                                            .child(cjk_inline_label("取消总结")),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .child(mount_body_entity(&self.workbench, allow_body_cache)),
                            )
                            .into_any_element()
                    } else {
                        mount_body_entity(&self.workbench, allow_body_cache)
                    }
                }
            },
            ShellRoute::Insights => mount_body_entity(&self.insights_view, allow_body_cache),
            ShellRoute::AllSessions => mount_body_entity(&self.all_sessions_view, allow_body_cache),
            ShellRoute::Settings => mount_body_entity(&self.settings_view, allow_body_cache),
            ShellRoute::Login => mount_body_entity(&self.login_view, allow_body_cache),
            ShellRoute::Account => mount_body_entity(&self.account_view, allow_body_cache),
        }
    }

    pub(super) fn render_login_layout(
        &mut self,
        chrome: ShellChrome,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let ShellChrome {
            palette,
            transparency_enabled,
            scale_factor,
        } = chrome;
        // Full-window bleed mode for `ShellRoute::Login` (`1280×800` `tM7YQ` / `jiQRy`):
        // hides sidebar & regular `GElS8` topbar so left `864px` sky shader + right login viewport breathe freely.
        let e_close = entity.clone();
        let e_back = entity.clone();

        let mut login_shell = div()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(palette.bg_workspace)
            .child(self.login_view.clone())
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(layout::TOPBAR_HEIGHT)
                    .pl(space::SM)
                    .flex()
                    .items_center()
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("login-window-back-btn")
                            .test_support()
                            .a11y_button("login-window-back-btn", "返回工作台")
                            .tab_index(0)
                            .h(height::COMPACT)
                            .px(space::SM)
                            .flex_shrink_0()
                            .rounded(radius::CONTROL)
                            .flex()
                            .items_center()
                            .gap(space::XS)
                            .text_color(palette.text_primary)
                            .hover(|s| s.bg(palette.bg_item_hover))
                            .on_click(move |_, _, cx| {
                                e_back.update(cx, |this, cx| {
                                    let dest = match this.login_return_route {
                                        ShellRoute::Login => ShellRoute::Home,
                                        other => other,
                                    };
                                    this.set_route(dest, cx);
                                    cx.notify();
                                });
                            })
                            .child(Icon::new(IconName::ArrowLeft).size(px(14.0)))
                            .child(cjk_inline_label("返回")),
                    )
                    .child(
                        div()
                            .id("login-topbar-drag-region")
                            .window_control_area(WindowControlArea::Drag)
                            .flex_1()
                            .h_full(),
                    )
                    .child(render_window_caption_controls(
                        window.is_maximized(),
                        &palette,
                        Rc::new(|w, _| w.minimize_window()),
                        Rc::new(|w, _| w.zoom_window()),
                        Rc::new(move |w, cx| {
                            e_close.update(cx, |this, cx| this.request_close_flow(w, cx));
                        }),
                        window,
                        cx,
                    )),
            );

        if let Some(banner_el) = self.render_active_or_exiting_banner(
            &palette,
            transparency_enabled,
            scale_factor,
            entity,
            window,
            cx,
        ) {
            login_shell = login_shell.child(banner_el);
        }
        login_shell
    }
    pub(super) fn render_workspace_layout(
        &mut self,
        chrome: ShellChrome,
        frame: WorkspaceFrame<'_>,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let ShellChrome {
            palette,
            transparency_enabled,
            scale_factor,
        } = chrome;
        let WorkspaceFrame {
            shows_tui,
            route_sample,
            active_chat,
            active_view,
            allow_body_cache,
            sidebar,
        } = frame;
        let active_session_id = sidebar.active_session_id;
        let sidebar_open = !self.sidebar_collapsed;
        let sidebar_progress = self
            .sidebar_presence
            .sample(
                if sidebar_open { 1.0_f32 } else { 0.0 },
                Transition::new(if sidebar_open {
                    motion::NORMAL
                } else {
                    motion::SURFACE_CLOSE
                })
                .ease(motion::ease_out()),
                window,
                cx,
            )
            .value
            .clamp(0.0, 1.0);
        let collapsed_progress = (1.0 - sidebar_progress).clamp(0.0, 1.0);

        let topbar_el = {
            let e1 = entity.clone();
            let e2 = entity.clone();
            let e2_more = entity.clone();
            let e3 = entity.clone();
            let e4 = entity.clone();
            let e5 = entity.clone();
            let e6 = entity.clone();
            let e7 = entity.clone();
            let e8 = entity.clone();
            let e9 = entity.clone();
            let show_topbar_session_more = active_chat && active_session_id.is_some();
            let collapsed_session_title: Option<String> = if active_chat {
                active_session_id.map(|sid| {
                    self.snapshot
                        .sessions
                        .iter()
                        .find(|s| s.id == sid)
                        .map(|s| {
                            if s.title.trim().is_empty() {
                                "新对话".to_owned()
                            } else {
                                s.title.clone()
                            }
                        })
                        .unwrap_or_else(|| "当前对话".to_owned())
                })
            } else {
                None
            };
            render_topbar(
                self.sidebar_collapsed,
                collapsed_progress,
                self.recent_drawer_open,
                show_topbar_session_more,
                self.topbar_session_more_open,
                collapsed_session_title.as_deref(),
                Rc::clone(&self.recent_btn_anchor_x),
                Rc::clone(&self.topbar_session_more_anchor_x),
                active_view,
                window.is_maximized(),
                sidebar.account_initial.clone(),
                &self.topbar_expand_focus,
                &self.topbar_recent_focus,
                &self.topbar_session_more_focus,
                &self.topbar_account_focus,
                &self.topbar_settings_focus,
                &palette,
                TopbarCallbacks {
                    on_expand_sidebar: Rc::new(move |w, cx| {
                        e1.update(cx, |this, cx| this.toggle_sidebar(w, cx));
                    }),
                    on_toggle_recent_drawer: Rc::new(move |w, cx| {
                        e2.update(cx, |this, cx| {
                            #[cfg(feature = "test-support")]
                            crate::ux_probe::mark_input("recent_drawer");
                            if this.recent_drawer_open {
                                this.close_recent_drawer(w, cx);
                            } else {
                                if this.account_menu_open {
                                    this.close_account_menu(w, cx);
                                }
                                if this.topbar_session_more_open {
                                    this.topbar_session_more_open = false;
                                    this.topbar_session_more_prior_focus = None;
                                }
                                this.recent_drawer_open = true;
                                this.recent_drawer_prior_focus =
                                    Some(this.topbar_recent_focus.clone());
                                this.topbar_recent_focus.focus(w, cx);
                                cx.notify();
                            }
                        });
                    }),
                    on_toggle_session_more: Rc::new(move |w, cx| {
                        e2_more.update(cx, |this, cx| {
                            if this.topbar_session_more_open {
                                this.close_topbar_session_more(w, cx);
                            } else {
                                if this.account_menu_open {
                                    this.close_account_menu(w, cx);
                                }
                                if this.recent_drawer_open {
                                    this.recent_drawer_open = false;
                                    this.recent_drawer_prior_focus = None;
                                }
                                this.topbar_session_more_open = true;
                                this.topbar_session_more_idx = 0;
                                this.topbar_session_more_kbd_active = false;
                                this.topbar_session_more_last_pointer = Some(w.mouse_position());
                                this.topbar_session_more_prior_focus =
                                    Some(this.topbar_session_more_focus.clone());
                                this.topbar_session_more_focus.focus(w, cx);
                                cx.notify();
                            }
                        });
                    }),
                    on_new_session: Rc::new(move |window, cx| {
                        e3.update(cx, |this, cx| {
                            this.set_route(ShellRoute::Home, cx);
                            this.sidebar_batch_mode = false;
                            this.sidebar_selected_ids.clear();
                            let c = this.client.clone();
                            cx.background_executor()
                                .spawn(async move {
                                    let _ = c.activate_session(None).await;
                                })
                                .detach();
                            this.focus_active_workspace(window, cx);
                            cx.notify();
                        });
                    }),
                    on_open_dashboard: Rc::new(move |_, cx| {
                        e4.update(cx, |this, cx| {
                            this.sidebar_batch_mode = false;
                            this.sidebar_selected_ids.clear();
                            this.set_route(ShellRoute::Insights, cx);
                            this.insights_view
                                .update(cx, |view, cx| view.open_overview(cx));
                        });
                    }),
                    on_select_view: Rc::new(move |view, w, cx| {
                        e5.update(cx, |this, cx| {
                            this.switch_workspace_view(view, w, cx);
                        });
                    }),
                    on_open_web: Rc::new(move |pen_dev, w, cx| {
                        e6.update(cx, |this, cx| this.trigger_open_web(false, pen_dev, w, cx));
                    }),
                    on_toggle_account_menu: Rc::new(move |w, cx| {
                        e7.update(cx, |this, cx| this.toggle_account_menu(false, w, cx));
                    }),
                    on_open_settings: Rc::new(move |w, cx| {
                        e8.update(cx, |this, cx| this.toggle_account_menu(true, w, cx));
                    }),
                    on_minimize_window: Rc::new(|w, _| w.minimize_window()),
                    on_zoom_window: Rc::new(|w, _| w.zoom_window()),
                    on_request_close: Rc::new(move |w, cx| {
                        e9.update(cx, |this, cx| this.request_close_flow(w, cx));
                    }),
                },
                window,
                cx,
            )
        };

        let (view_mode_opacity, view_mode_dy) = self.view_mode_reveal.sample(window, cx);
        let mut workspace_card = div()
            .id("workspace-container")
            .test_support()
            .a11y_region("workspace-container", "工作区主视图")
            .relative()
            .size_full()
            .rounded(radius::ROW)
            .bg(palette.bg_workspace)
            .shadow(palette.workspace_shadows())
            .overflow_hidden();

        // Layer welcome exit sky & title BEHIND the entering workspace body so the FLIP-docking
        // composer, rising user bubble, and "工作中" row stay crisp in front (`motion-first-turn`).
        if !shows_tui && let Some(curtain) = route_sample.home_exit_curtain {
            let curtain_layer = div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom_0()
                .overflow_hidden()
                .child(div().absolute().top_0().left_0().right_0().h_full().child(
                    render_sky_background_rounded(
                        SkyPreset::home_for_theme(palette.mode),
                        curtain.frozen_sky_time,
                        (1.0 - curtain.sky_progress).clamp(0.0, 1.0),
                        [f32::from(radius::ROW); 4],
                        scale_factor,
                    ),
                ))
                .child(
                    div()
                        .relative()
                        .size_full()
                        .px(space::GROUP)
                        .pb(space::SM)
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .w_full()
                                .max_w(px(600.0))
                                .flex()
                                .flex_col()
                                .items_center()
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(200.0))
                                        .relative()
                                        .flex()
                                        .justify_center()
                                        .child(
                                            div()
                                                .relative()
                                                .w_full()
                                                .h_full()
                                                .top(curtain.mark_dy)
                                                .opacity(curtain.mark_opacity)
                                                .child(render_home_brand_arcs()),
                                        )
                                        .child(
                                            apply_scale(div(), scale::HERO)
                                                .absolute()
                                                .top(px(125.0) + curtain.greeting_dy)
                                                .left_0()
                                                .right_0()
                                                .opacity(curtain.greeting_opacity)
                                                .flex()
                                                .justify_center()
                                                .text_color(palette.text_welcome)
                                                .child("我该如何协助您？"),
                                        ),
                                )
                                .child(div().w_full().h(px(88.0))),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(px(17.0) - curtain.footer_dy)
                        .opacity(curtain.footer_opacity)
                        .flex()
                        .justify_center()
                        .child(
                            apply_scale(div(), scale::CAPTION)
                                .text_color(palette.text_secondary)
                                .child("@cst-pilot"),
                        ),
                );
            workspace_card = workspace_card.child(curtain_layer);
        }

        workspace_card = workspace_card.child(
            div()
                .relative()
                .size_full()
                .opacity(route_sample.container_opacity * view_mode_opacity)
                .left(route_sample.container_dx)
                .top(route_sample.container_dy + view_mode_dy)
                .child(self.render_workspace_body(&palette, allow_body_cache, entity)),
        );

        if let Some(banner_el) = self.render_active_or_exiting_banner(
            &palette,
            transparency_enabled,
            scale_factor,
            entity,
            window,
            cx,
        ) {
            workspace_card = workspace_card.child(banner_el);
        }

        // Non-interactive 1px inner border ring painted above rounded sky shader surfaces
        workspace_card = workspace_card.child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom_0()
                .rounded(radius::ROW)
                .border_1()
                .border_color(palette.border_subtle),
        );
        #[cfg(feature = "test-support")]
        if let Some(layer) = crate::ux_probe::bounds_probe_layer("workspace", None) {
            workspace_card = workspace_card.child(layer);
        }

        let framed_workspace = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .pl(px(motion::snap_device_px(
                f32::from(layout::SHELL_FRAME_INSET) * collapsed_progress,
                scale_factor,
            )))
            .pr(layout::SHELL_FRAME_INSET)
            .pb(layout::SHELL_FRAME_INSET)
            .bg(palette.bg_shell)
            .overflow_hidden()
            .child(workspace_card);

        let right_column = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(topbar_el)
            .child(framed_workspace);

        let row_layout = div()
            .flex()
            .flex_row()
            .items_stretch()
            .size_full()
            .bg(palette.bg_shell);

        self.render_shell_sidebar(
            sidebar,
            SidebarLayoutState {
                chrome,
                progress: sidebar_progress,
                open: sidebar_open,
            },
            entity,
            window,
            cx,
            row_layout,
        )
        .child(right_column)
    }
}
