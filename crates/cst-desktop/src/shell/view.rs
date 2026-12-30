use super::*;

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(feature = "test-support")]
        let frame_started = crate::ux_probe::is_enabled().then(std::time::Instant::now);
        let theme_global = DesktopThemeGlobal::current(cx);
        let palette = theme_global.palette;
        let mono_family = theme_global.mono_font_family;
        let transparency_enabled = theme_global.transparency_enabled;
        let scale_factor = window.scale_factor();
        let viewport_size = window.viewport_size();

        let now = cx.background_executor().now();
        let reduce_motion = cx.reduce_motion();
        self.ai_rename_reveals.retain(|_, (title, started_at)| {
            if reduce_motion {
                return false;
            }
            let word_count =
                crate::workbench::turn_segments::streaming_title_word_ranges(title).len();
            let finish_ms =
                crate::workbench::turn_segments::streaming_title_duration_ms(word_count);
            let elapsed_ms = now.saturating_duration_since(*started_at).as_secs_f32() * 1000.0;
            elapsed_ms < finish_ms
        });
        self.all_sessions_view.update(cx, |av, cx| {
            av.sync_ai_rename_state(
                &self.ai_rename_in_flight,
                &self.ai_rename_reveals,
                &self.ai_rename_optimistic_titles,
                cx,
            );
        });
        let sidebar_sessions = self.all_sessions_view.read(cx).visible_sessions();
        let recent_sidebar = sidebar::filter_recent_sidebar_sessions(&sidebar_sessions, "");
        self.completed_unread.retain_existing(&sidebar_sessions);
        self.sidebar_selected_ids
            .retain(|id| recent_sidebar.iter().any(|session| &session.id == id));
        if self
            .sidebar_context_menu
            .as_ref()
            .is_some_and(|(id, _)| !sidebar_sessions.iter().any(|session| &session.id == id))
        {
            self.dismiss_sidebar_menu(window, cx);
        }
        let web_locked = self.snapshot.channel_mode == ChannelModeDto::WebActive;
        let active_chat =
            self.route == ShellRoute::Session && self.session_subview == SessionSubView::Chat;
        let workbench_has_modal = matches!(self.route, ShellRoute::Home | ShellRoute::Session)
            && self.workbench.read(cx).has_modal();
        let workbench_visual_modal = matches!(self.route, ShellRoute::Home | ShellRoute::Session)
            && self.workbench.read(cx).has_visual_modal();
        let floating_lightbox_open = self.floating_lightbox_index.is_some();
        let floating_lightbox_visual =
            floating_lightbox_open || self.last_floating_lightbox.is_some();
        let transient_blocked =
            self.blocks_transient_surfaces(cx) || workbench_has_modal || floating_lightbox_open;
        if transient_blocked {
            self.reset_account_menu();
        }
        let tooltip_blocked = transient_blocked || self.account_menu_open;
        self.tooltip_overlay
            .update(cx, |layer, cx| layer.set_blocked(tooltip_blocked, cx));
        if web_locked {
            self.sidebar_presence = TransitionState::default();
        }
        let hw_diag_active = has_active_hardware_diagnostic(&self.snapshot);
        let modal_occluding_sky = self.exit_dialog.is_some()
            || self.web_switch_confirm.is_some()
            || self.missing_key_modal.is_some()
            || self.missing_voice_pack_modal.is_some()
            || self.rename_modal.is_some()
            || self.update_dialog.open
            || self.update_dialog.handoff_locked
            || self.command_palette.is_some()
            || workbench_visual_modal
            || floating_lightbox_visual;
        let sky_time = self.shader_scheduler.sample_for_window(
            self.route.uses_sky_shader() && !self.shows_tui(),
            web_locked,
            modal_occluding_sky,
            hw_diag_active,
            cx.reduce_motion(),
            self.client.collection_hub(),
            window,
        );
        self.last_sky_time = sky_time;

        let shows_tui = self.shows_tui();
        let route_sample = if shows_tui {
            motion::RouteTransitionSample::default()
        } else {
            self.route_transition.sample(active_chat, window, cx)
        };

        let (active_session_id, active_view) = self
            .client
            .with_workspace(|ws| (ws.active_session_id().map(str::to_owned), ws.active_view()));
        if active_chat && let Some(ref sid) = active_session_id {
            self.completed_unread.mark_read(sid);
        }

        if self.tooltip_session != active_session_id {
            self.tooltip_session.clone_from(&active_session_id);
            self.tooltip_overlay
                .update(cx, motion::DesktopTooltips::dismiss);
        }
        let wb_session_id = match self.route {
            ShellRoute::Session => active_session_id.clone(),
            _ => None,
        };
        self.workbench.update(cx, |wb, cx| {
            wb.set_sidebar_collapsed(self.sidebar_collapsed);
            wb.set_route_transition_samples(route_sample.home_enter, route_sample.chat_enter);
            wb.sync_ai_rename_state(
                &self.ai_rename_in_flight,
                &self.ai_rename_reveals,
                &self.ai_rename_optimistic_titles,
                cx,
            );
            wb.sync_route_and_sky(wb_session_id, sky_time, window, cx);
        });
        if self.route == ShellRoute::Login {
            self.login_view.update(cx, |lv, _| {
                lv.set_sky_time(sky_time);
                lv.set_enter_transition(
                    route_sample.container_opacity,
                    route_sample.container_dx,
                    route_sample.container_dy,
                );
            });
        }
        if let Some(ref cp) = self.command_palette {
            let sess_vec = self.snapshot.sessions.as_ref().clone();
            let has_act = self.route == ShellRoute::Session && active_session_id.is_some();
            cp.update(cx, |m, _| {
                m.sync_context(sess_vec, active_session_id.clone(), has_act)
            });
        }

        let (account_label, account_initial) = match self.snapshot.account.as_ref() {
            Some(acc) if acc.signed_in => {
                let name = acc
                    .profile
                    .name
                    .as_deref()
                    .or(acc.profile.student_id.as_deref())
                    .unwrap_or("已登录");
                let init = name
                    .chars()
                    .next()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "U".to_owned());
                (
                    SharedString::from(name.to_owned()),
                    SharedString::from(init),
                )
            }
            _ => (SharedString::from("未登录账号"), SharedString::from("C")),
        };

        let entity = cx.entity();
        let overlay_drag_or_lightbox = floating_lightbox_visual
            || workbench_visual_modal
            || self.floating_dock_drag.is_dragging();
        let route_animating =
            route_sample.home_enter.is_some() || route_sample.chat_enter.is_some();
        let composer_drop_hovered = cx
            .try_global::<floating_capture::FloatingCaptureDropTargets>()
            .is_some_and(|g| {
                matches!(
                    g.hovered,
                    Some(floating_capture::FloatingDropTarget::Composer)
                )
            });
        let branch_summarizing = active_session_id
            .as_ref()
            .is_some_and(|sid| self.branch_summarizing_sessions.contains(sid));
        let body_cache_key = WorkspaceBodyCacheKey {
            snapshot_revision: self.snapshot.revision,
            route: self.route,
            session_subview: self.session_subview,
            active_view,
            active_session_id: active_session_id.clone(),
            sidebar_collapsed: self.sidebar_collapsed,
            sky_time_bits: sky_time.to_bits(),
            dark_mode: palette.mode.is_dark(),
            transparency_enabled,
            scale_factor_bits: scale_factor.to_bits(),
            window_active: window.is_window_active(),
            reduce_motion: cx.reduce_motion(),
            dock_dragging: self.floating_dock_drag.is_dragging(),
            composer_drop_hovered,
            branch_summarizing,
        };
        let body_state_changed = self.last_body_cache_key.as_ref() != Some(&body_cache_key);
        self.last_body_cache_key = Some(body_cache_key);
        let composer_bounds_ready = !self.is_on_composer_route()
            || cx
                .try_global::<floating_capture::FloatingCaptureDropTargets>()
                .is_some_and(|g| g.composer_bounds.is_some());
        let allow_body_cache = overlay_drag_or_lightbox
            && !route_animating
            && !body_state_changed
            && (!self.floating_dock_drag.is_dragging() || composer_bounds_ready);

        self.prepare_floating_drop_targets(!allow_body_cache, cx);

        let chrome = ShellChrome {
            palette,
            transparency_enabled,
            scale_factor,
        };
        let main_layout = if self.route == ShellRoute::Login {
            self.render_login_layout(chrome, &entity, window, cx)
        } else {
            self.render_workspace_layout(
                chrome,
                WorkspaceFrame {
                    shows_tui,
                    route_sample,
                    active_view,
                    allow_body_cache,
                    sidebar: SidebarFrame {
                        active_session_id: active_session_id.as_deref(),
                        sessions: sidebar_sessions,
                        account_label,
                        account_initial,
                    },
                },
                &entity,
                window,
                cx,
            )
        };
        let click_outside_shell = cx.entity().downgrade();
        let mut root = div()
            .id("cst-app-shell")
            .test_support()
            .role(gpui::Role::Application)
            .accessibility_id("cst-app-shell")
            .aria_label("CST Pilot")
            .key_context(SHELL_KEY_CONTEXT)
            .track_focus(&self.root_focus)
            .relative()
            .size_full()
            .font_family(theme_global.ui_font_family)
            .text_color(palette.text_primary)
            .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| {
                if this.blocks_workspace_shortcuts(cx) {
                    return;
                }
                this.toggle_sidebar(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewSession, window, cx| {
                this.handle_new_session_shortcut(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                if this.blocks_workspace_shortcuts(cx) {
                    return;
                }
                this.open_settings_route(None, true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleCommandPalette, window, cx| {
                this.toggle_command_palette(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleQuickOpenPalette, window, cx| {
                this.toggle_quick_open_palette(window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPrimaryInput, window, cx| {
                let _ = this.focus_primary_input(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenModelPicker, window, cx| {
                this.handle_open_model_picker_shortcut(window, cx);
            }))
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                crate::sessions::consume_composing_escape(&this.sidebar_search_input, window, cx);
            }))
            .on_action(cx.listener(|this, _: &DismissTopSurface, window, cx| {
                let _ = this.dismiss_topmost_surface(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RequestAppExit, window, cx| {
                this.request_close_flow(window, cx);
            }))
            .on_modifiers_changed(cx.listener(Self::handle_modifiers_changed))
            .capture_key_up(cx.listener(Self::handle_key_up))
            .when(self.floating_dock_drag.is_pointer_active(), |el| {
                el.on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, window, cx| {
                    this.handle_floating_dock_mouse_move(ev, window, cx);
                }))
                .capture_any_mouse_up(cx.listener(|this, ev: &gpui::MouseUpEvent, window, cx| {
                    if ev.button == gpui::MouseButton::Left {
                        this.handle_floating_dock_mouse_up(ev, window, cx);
                    }
                }))
                .on_mouse_up_out(
                    gpui::MouseButton::Left,
                    cx.listener(|this, ev: &gpui::MouseUpEvent, window, cx| {
                        this.handle_floating_dock_mouse_up_out(ev, window, cx);
                    }),
                )
            })
            .when(self.floating_dock_drag.is_dragging(), |el| {
                el.cursor(gpui::CursorStyle::ClosedHand).child(
                    gpui::canvas(
                        |_, _, _| {},
                        |_, (), window, _| {
                            window.set_window_cursor_style(gpui::CursorStyle::ClosedHand);
                        },
                    )
                    .absolute()
                    .size(px(0.0)),
                )
            })
            .child(
                // The empty hitbox sees every window click in capture, even if a control
                // later stops bubbling or an occluding overlay covers the shell.
                div()
                    .absolute()
                    .size(px(0.0))
                    .on_mouse_down_out(move |event, _, cx| {
                        if !matches!(
                            event.button,
                            gpui::MouseButton::Left | gpui::MouseButton::Right
                        ) {
                            return;
                        }
                        let shell = click_outside_shell.clone();
                        let guard = Rc::new(std::cell::Cell::new(false));
                        cx.default_global::<ClickOutsideGuard>().0 = Some(Rc::downgrade(&guard));
                        cx.defer(move |cx| {
                            if !guard.get() {
                                let _ = shell.update(cx, |this, cx| {
                                    this.dismiss_click_outside_surfaces(cx);
                                });
                            }
                        });
                    }),
            )
            .child(main_layout);

        if self.route == ShellRoute::Settings
            && (self.exit_dialog.is_some()
                || self.update_dialog.open
                || self.missing_key_modal.is_some()
                || self.missing_voice_pack_modal.is_some()
                || self.web_switch_confirm.is_some()
                || self.command_palette.is_some()
                || self.account_menu_open
                || self.snapshot.channel_mode == ChannelModeDto::WebActive)
            && self.settings_view.read(cx).has_dropdown(cx)
        {
            self.settings_view.update(cx, |sv, cx| {
                sv.dismiss_click_outside_dropdowns(cx);
            });
        }

        root = self.render_popovers(
            root,
            chrome,
            PopoverFrame {
                web_locked,
                viewport_size,
                active_session_id: &active_session_id,
            },
            &entity,
            window,
            cx,
        );
        if !web_locked {
            if let Some(dock) = self.render_floating_capture_dock(&palette, &entity, window, cx) {
                root = root.child(dock);
            }
            if let Some(lb) = self
                .workbench
                .update(cx, |wb, cx| wb.render_lightbox_overlay(window, cx))
            {
                root = root.child(lb);
            }
            if let Some(lb) = self.render_floating_capture_lightbox(chrome, &entity, window, cx) {
                root = root.child(lb);
            }
        }
        // Shell dialogs paint and hit-test above the dock and both image previews.
        let kbd_style = self.snapshot.desktop_settings.keyboard_focus_style;
        root = self.render_rename_modal(root, chrome, kbd_style, &entity, window, cx);
        root = self.render_modal_stack(
            root,
            chrome,
            ModalStackFrame {
                kbd_style,
                web_locked,
                mono_family,
            },
            &entity,
            window,
            cx,
        );
        root = root.child(self.tooltip_overlay.clone());

        #[cfg(feature = "test-support")]
        if let Some(started) = frame_started {
            let route_name = match self.route {
                ShellRoute::Home => "home",
                ShellRoute::Session => match self.session_subview {
                    SessionSubView::Chat => "session:chat",
                    SessionSubView::Tree => "session:tree",
                    SessionSubView::Export => "session:export",
                },
                ShellRoute::Insights => "insights",
                ShellRoute::AllSessions => "all_sessions",
                ShellRoute::Settings => "settings",
                ShellRoute::Account => "account",
                ShellRoute::Login => "login",
            };
            crate::ux_probe::record_render(
                started,
                crate::ux_probe::ShellProbeState {
                    route: route_name.to_owned(),
                    active_session_id,
                    viewport_width: f32::from(viewport_size.width),
                    viewport_height: f32::from(viewport_size.height),
                    scale_factor,
                    sidebar_collapsed: self.sidebar_collapsed,
                    window_active: window.is_window_active(),
                    reduce_motion: cx.reduce_motion(),
                    transparency_enabled,
                    web_active: web_locked,
                    forced_warp: crate::ux_probe::forced_warp_enabled(),
                },
            );
            if let Some(layer) = crate::ux_probe::bounds_probe_layer("shell", Some(started)) {
                root = root.child(layer);
            }
        }

        root
    }
}
