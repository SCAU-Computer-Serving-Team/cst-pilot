use super::*;

impl AppShell {
    pub(super) fn render_shell_sidebar(
        &mut self,
        sidebar: SidebarFrame<'_>,
        layout: SidebarLayoutState,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
        mut row_layout: gpui::Div,
    ) -> gpui::Div {
        let SidebarLayoutState {
            chrome,
            progress: sidebar_progress,
            open: sidebar_open,
        } = layout;
        let ShellChrome {
            palette,
            scale_factor,
            ..
        } = chrome;
        let SidebarFrame {
            active_session_id,
            sessions: sidebar_sessions,
            account_label,
            account_initial,
        } = sidebar;
        if sidebar_open {
            let search_query = self.sidebar_search_input.read(cx).value().to_string();
            let s1 = entity.clone();
            let s2 = entity.clone();
            let s_clr = entity.clone();
            let s3 = entity.clone();
            let s4 = entity.clone();
            let s5 = entity.clone();
            let s5_content = entity.clone();
            let s5_exp_title = entity.clone();
            let s5_exp_content = entity.clone();
            let s5_menu = entity.clone();
            let s7 = entity.clone();
            let s8 = entity.clone();
            let s9 = entity.clone();
            let s10 = entity.clone();
            let s11 = entity.clone();

            let context_menu_sid = self
                .sidebar_context_menu
                .as_ref()
                .map(|(id, _)| id.as_str());
            let sidebar_el = render_sidebar(
                self.route,
                active_session_id,
                &sidebar_sessions,
                self.completed_unread.unread_ids(),
                context_menu_sid,
                window,
                cx,
                &self.sidebar_search_input,
                &search_query,
                &self.sidebar_search,
                self.sidebar_batch_mode,
                &self.sidebar_selected_ids,
                account_label,
                account_initial,
                self.account_menu_open,
                &self.sidebar_collapse_focus,
                &self.sidebar_new_focus,
                &self.sidebar_dashboard_focus,
                &self.sidebar_all_sessions_focus,
                &self.sidebar_account_focus,
                &self.sidebar_settings_focus,
                &palette,
                SidebarCallbacks {
                    on_collapse: Rc::new(move |w, cx| {
                        s1.update(cx, |this, cx| this.toggle_sidebar(w, cx));
                    }),
                    on_new_session: Rc::new(move |window, cx| {
                        s2.update(cx, |this, cx| {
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
                    on_clear_search: Rc::new(move |w, cx| {
                        s_clr.update(cx, |this, cx| {
                            this.clear_sidebar_search(w, cx);
                        });
                    }),
                    on_open_all_sessions: Rc::new(move |window, cx| {
                        s3.update(cx, |this, cx| {
                            this.sidebar_batch_mode = false;
                            this.sidebar_selected_ids.clear();
                            this.set_route(ShellRoute::AllSessions, cx);
                            this.all_sessions_view
                                .update(cx, |view, cx| view.focus(window, cx));
                        });
                    }),
                    on_open_dashboard: Rc::new(move |_, cx| {
                        s4.update(cx, |this, cx| {
                            this.sidebar_batch_mode = false;
                            this.sidebar_selected_ids.clear();
                            this.set_route(ShellRoute::Insights, cx);
                            this.insights_view
                                .update(cx, |view, cx| view.open_overview(cx));
                        });
                    }),
                    on_select_session: Rc::new(move |sid, window, cx| {
                        s5.update(cx, |this, cx| {
                            this.activate_session_by_id(sid, cx);
                            this.focus_active_workspace(window, cx);
                        });
                    }),
                    on_select_search_content: Rc::new(move |hit, window, cx| {
                        s5_content.update(cx, |this, cx| {
                            this.select_sidebar_search_content(hit, window, cx);
                        });
                    }),
                    on_expand_search_titles: Rc::new(move |_, cx| {
                        s5_exp_title.update(cx, |this, cx| {
                            this.expand_sidebar_search_titles(cx);
                        });
                    }),
                    on_expand_search_contents: Rc::new(move |_, cx| {
                        s5_exp_content.update(cx, |this, cx| {
                            this.expand_sidebar_search_contents(cx);
                        });
                    }),
                    on_open_session_menu: Rc::new(move |sid, pos, window, cx| {
                        s5_menu.update(cx, |this, cx| {
                            if this.sidebar_context_menu.is_none() {
                                this.sidebar_menu_prior_focus = window.focused(cx);
                            }
                            this.sidebar_context_menu = Some((sid, pos));
                            this.sidebar_menu_idx = 0;
                            this.sidebar_menu_kbd_active = false;
                            this.sidebar_menu_last_pointer = Some(window.mouse_position());
                            this.sidebar_menu_focus.focus(window, cx);
                            cx.notify();
                        });
                    }),
                    on_toggle_select_all: Rc::new(move |_, cx| {
                        s7.update(cx, |this, cx| {
                            let q = this.sidebar_search_input.read(cx).value().to_string();
                            let recent_ids: Vec<String> = filter_recent_sidebar_sessions(
                                &this.all_sessions_view.read(cx).visible_sessions(),
                                &q,
                            )
                            .into_iter()
                            .map(|s| s.id)
                            .collect();
                            if !recent_ids.is_empty()
                                && recent_ids
                                    .iter()
                                    .all(|id| this.sidebar_selected_ids.contains(id))
                            {
                                this.sidebar_selected_ids.clear();
                            } else {
                                this.sidebar_selected_ids = recent_ids.into_iter().collect();
                            }
                            cx.notify();
                        });
                    }),
                    on_batch_delete: Rc::new(move |window, cx| {
                        s8.update(cx, |this, cx| {
                            if !this.sidebar_batch_mode || this.sidebar_selected_ids.is_empty() {
                                return;
                            }
                            let targets = std::mem::take(&mut this.sidebar_selected_ids)
                                .into_iter()
                                .collect();
                            this.sidebar_batch_mode = false;
                            this.sidebar_collapse_focus.focus(window, cx);
                            this.all_sessions_view.update(cx, |view, cx| {
                                view.delete_sessions_optimistic(targets, cx)
                            });
                            cx.notify();
                        });
                    }),
                    on_toggle_session_checked: Rc::new(move |sid, _, cx| {
                        s9.update(cx, |this, cx| {
                            if !this.sidebar_selected_ids.remove(&sid) {
                                this.sidebar_selected_ids.insert(sid);
                            }
                            cx.notify();
                        });
                    }),
                    on_toggle_account_menu: Rc::new(move |w, cx| {
                        s10.update(cx, |this, cx| this.toggle_account_menu(false, w, cx));
                    }),
                    on_open_settings: Rc::new(move |w, cx| {
                        s11.update(cx, |this, cx| this.toggle_account_menu(true, w, cx));
                    }),
                },
            );

            let animated_w = px(motion::snap_device_px(
                f32::from(layout::SIDEBAR_WIDTH) * sidebar_progress,
                scale_factor,
            ));
            let slide_ml = px(motion::snap_device_px(
                -24.0 * (1.0 - sidebar_progress),
                scale_factor,
            ));
            row_layout = row_layout.child(
                div()
                    .h_full()
                    .w(animated_w)
                    .overflow_hidden()
                    .flex()
                    .flex_shrink_0()
                    .opacity(0.01 + 0.99 * sidebar_progress)
                    .child(
                        div()
                            .h_full()
                            .flex_shrink_0()
                            .ml(slide_ml)
                            .child(sidebar_el),
                    ),
            );
        } else if sidebar_progress > 0.001 {
            // Visual-only 150ms exit: preserves real sidebar layout while interactive & a11y nodes unmount on frame 1.
            let search_query = self.sidebar_search_input.read(cx).value().to_string();
            let sidebar_exit_el = render_sidebar_exiting(
                self.route,
                active_session_id,
                &sidebar_sessions,
                self.completed_unread.unread_ids(),
                &search_query,
                self.sidebar_batch_mode,
                &self.sidebar_selected_ids,
                account_label,
                account_initial,
                &palette,
            );
            let animated_w = px(motion::snap_device_px(
                f32::from(layout::SIDEBAR_WIDTH) * sidebar_progress,
                scale_factor,
            ));
            let slide_ml = px(motion::snap_device_px(
                -24.0 * (1.0 - sidebar_progress),
                scale_factor,
            ));
            row_layout = row_layout.child(
                div()
                    .h_full()
                    .w(animated_w)
                    .overflow_hidden()
                    .flex()
                    .flex_shrink_0()
                    .opacity(0.01 + 0.99 * sidebar_progress)
                    .child(
                        div()
                            .h_full()
                            .flex_shrink_0()
                            .ml(slide_ml)
                            .child(sidebar_exit_el),
                    ),
            );
        }
        row_layout
    }

    pub(super) fn render_popovers(
        &mut self,
        mut root: ShellRoot,
        chrome: ShellChrome,
        frame: PopoverFrame<'_>,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ShellRoot {
        let PopoverFrame {
            web_locked,
            viewport_size,
            active_session_id,
            active_chat,
        } = frame;
        let ShellChrome {
            palette,
            transparency_enabled,
            scale_factor,
        } = chrome;
        if self.route != ShellRoute::Login {
            let ctx_open = self.sidebar_context_menu.is_some();
            if let Some(ref active_ctx) = self.sidebar_context_menu {
                self.last_sidebar_menu = Some(active_ctx.clone());
            }
            let ctx_progress = self
                .sidebar_menu_presence
                .sample(
                    if ctx_open { 1.0_f32 } else { 0.0 },
                    Transition::new(if ctx_open {
                        motion::POPOVER_OPEN
                    } else {
                        motion::SURFACE_CLOSE
                    })
                    .ease(motion::ease_out()),
                    window,
                    cx,
                )
                .value
                .clamp(0.0, 1.0);
            if ctx_open || ctx_progress > 0.001 {
                if let Some((menu_sid, menu_pos)) = self
                    .sidebar_context_menu
                    .as_ref()
                    .or(self.last_sidebar_menu.as_ref())
                {
                    root = root.child(self.render_sidebar_context_menu(
                        ctx_open,
                        ctx_progress,
                        menu_sid,
                        *menu_pos,
                        viewport_size,
                        &palette,
                        transparency_enabled,
                        scale_factor,
                        entity,
                        window,
                        cx,
                    ));
                }
            } else {
                self.last_sidebar_menu = None;
            }

            if !web_locked {
                let recent_open = self.sidebar_collapsed && self.recent_drawer_open;
                let progress = transition(
                    "shell-recent-drawer-presence",
                    if recent_open { 1.0_f32 } else { 0.0 },
                    Transition::new(if recent_open {
                        motion::POPOVER_OPEN
                    } else {
                        motion::SURFACE_CLOSE
                    })
                    .ease(motion::ease_out()),
                    window,
                    cx,
                );
                if recent_open || progress > 0.001 {
                    root = root.child(self.render_recent_drawer_popover(
                        progress,
                        active_session_id.as_deref(),
                        &palette,
                        entity,
                        window,
                        cx,
                    ));
                }

                let more_open = self.sidebar_collapsed
                    && active_chat
                    && active_session_id.is_some()
                    && self.topbar_session_more_open;
                if more_open && let Some(sid) = active_session_id {
                    self.last_topbar_session_more_id = Some(sid.clone());
                }
                let more_progress = transition(
                    "shell-topbar-session-more-presence",
                    if more_open { 1.0_f32 } else { 0.0 },
                    Transition::new(if more_open {
                        motion::POPOVER_OPEN
                    } else {
                        motion::SURFACE_CLOSE
                    })
                    .ease(motion::ease_out()),
                    window,
                    cx,
                );
                if more_open || more_progress > 0.001 {
                    if let Some(sid) = active_session_id
                        .as_deref()
                        .filter(|_| more_open)
                        .or(self.last_topbar_session_more_id.as_deref())
                    {
                        root = root.child(self.render_topbar_session_more_popover(
                            more_open,
                            more_progress,
                            sid,
                            &palette,
                            transparency_enabled,
                            scale_factor,
                            entity,
                            window,
                            cx,
                        ));
                    }
                } else {
                    self.last_topbar_session_more_id = None;
                }
            }

            let account_open = self.account_menu_open;
            let account_progress = self
                .account_presence
                .sample(
                    if account_open { 1.0_f32 } else { 0.0 },
                    Transition::new(if account_open {
                        motion::POPOVER_OPEN
                    } else {
                        motion::SURFACE_CLOSE
                    })
                    .ease(motion::ease_out()),
                    window,
                    cx,
                )
                .value
                .clamp(0.0, 1.0);
            if account_open || account_progress > 0.001 {
                root = root.child(self.render_account_popover(
                    account_open,
                    account_progress,
                    &palette,
                    transparency_enabled,
                    scale_factor,
                    entity,
                    window,
                    cx,
                ));
            }
        }

        // `Ctrl+K` `520px` Command Palette (`I70mz`)
        if let Some(ref cp_modal) = self.command_palette {
            root = root.child(cp_modal.clone());
        }

        root
    }
}
