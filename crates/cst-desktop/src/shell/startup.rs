use super::*;

impl AppShell {
    pub fn new(
        client: ClientHandle,
        resolved_geometry: &ResolvedWindowGeometry,
        font_report: Option<&FontLoadReport>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_snapshot = client.snapshot();
        let initial_narrow = viewport_is_narrow(window)
            .unwrap_or(resolved_geometry.width < layout::COMPACT_SIDEBAR_BREAKPOINT_WIDTH);
        let auto_collapsed_narrow =
            initial_narrow && !initial_snapshot.desktop_settings.sidebar_collapsed;
        let sidebar_collapsed =
            initial_snapshot.desktop_settings.sidebar_collapsed || auto_collapsed_narrow;
        let theme_preference = initial_snapshot.desktop_settings.theme;
        let _palette = apply_desktop_theme(theme_preference, Some(window), font_report, cx);

        let initial_notice = font_report
            .and_then(|r| r.warning.as_ref())
            .map(|w| SharedString::from(w.clone()))
            .or_else(|| {
                initial_snapshot.desktop_settings_corrupt.then(|| {
                    SharedString::from("桌面配置文件格式异常，已保留原文件并使用默认外观。")
                })
            })
            .or_else(|| {
                initial_snapshot.tui_settings_corrupt.then(|| {
                    SharedString::from("终端配置文件格式异常，已保留原文件并使用默认外观。")
                })
            });

        let root_focus = cx.focus_handle();
        let sidebar_collapse_focus = cx.focus_handle().tab_stop(true);
        let topbar_expand_focus = cx.focus_handle().tab_stop(true);
        let topbar_recent_focus = cx.focus_handle().tab_stop(true);
        let topbar_session_more_focus = cx.focus_handle().tab_stop(true);
        let sidebar_account_focus = cx.focus_handle();
        let sidebar_settings_focus = cx.focus_handle().tab_stop(true);
        let topbar_account_focus = cx.focus_handle().tab_stop(true);
        let topbar_settings_focus = cx.focus_handle().tab_stop(true);
        let web_lock_trap_focus = cx.focus_handle();
        let web_lock_switch_focus = cx.focus_handle().tab_stop(true);
        let exit_trap_focus = cx.focus_handle();
        let exit_cancel_focus = cx.focus_handle().tab_stop(true);
        let exit_confirm_focus = cx.focus_handle().tab_stop(true);

        let workbench = cx.new(|cx| WorkbenchView::new(client.clone(), window, cx));
        let tui_view = cx.new(|cx| TuiView::new(client.clone(), window, cx));
        let all_sessions_view = cx.new(|cx| AllSessionsView::new(client.clone(), cx));
        let branch_tree_view =
            cx.new(|cx| BranchTreeView::new(client.clone(), String::new(), window, cx));
        let export_view = cx.new(|cx| ExportView::new(client.clone(), String::new(), cx));
        let settings_view = cx.new(|cx| SettingsView::new(client.clone(), window, cx));
        let login_view = cx.new(|cx| LoginView::new(client.clone(), window, cx));
        let account_view = cx.new(|cx| AccountView::new(client.clone(), cx));
        let sidebar_search_input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索"));

        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe_in(&workbench, window, Self::on_workbench_event));
        subscriptions.push(cx.subscribe_in(&tui_view, window, Self::on_tui_view_event));
        subscriptions.push(cx.subscribe_in(
            &all_sessions_view,
            window,
            Self::on_all_sessions_event,
        ));
        subscriptions.push(cx.observe(&all_sessions_view, |_, _, cx| cx.notify()));
        subscriptions.push(cx.subscribe_in(&branch_tree_view, window, Self::on_branch_tree_event));
        subscriptions.push(cx.subscribe_in(&export_view, window, Self::on_export_view_event));
        subscriptions.push(cx.subscribe_in(&settings_view, window, Self::on_settings_view_event));
        subscriptions.push(cx.subscribe_in(&login_view, window, Self::on_login_view_event));
        subscriptions.push(cx.subscribe_in(&account_view, window, Self::on_account_view_event));
        subscriptions.push(cx.subscribe_in(
            &sidebar_search_input,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    if !crate::sessions::input_is_composing(&this.sidebar_search_input, window, cx)
                    {
                        this.on_sidebar_search_changed(cx);
                    }
                }
                InputEvent::Focus => this.dismiss_click_outside_surfaces(cx),
                _ => {}
            },
        ));

        // Observe system light/dark appearance changes
        subscriptions.push(cx.observe_window_appearance(window, |this, window, cx| {
            apply_desktop_theme(this.theme_preference, Some(window), None, cx);
            cx.notify();
        }));

        if cx.has_global::<crate::OwnedClientGlobal>() {
            subscriptions.push(cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    crate::sync_system_reduce_motion(cx);
                    crate::background::refresh_remote_desktop_session();
                    apply_desktop_theme(this.theme_preference, Some(window), None, cx);
                    cx.notify();
                }
            }));
        }

        // Keep keyboard dispatch inside `CstAppShell` whenever a focused child view unmounts or blurs.
        subscriptions.push(cx.on_focus_lost(window, |this, window, cx| {
            this.restore_surface_focus(None, window, cx);
        }));

        // Enforce window-level global shortcuts whenever this window is active,
        // independent of focused element, unmounted focus handles, or key context stack.
        let shell_window = window.window_handle();
        let weak_keys = cx.entity().downgrade();
        subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != shell_window {
                return;
            }
            let Some(shell) = weak_keys.upgrade() else {
                return;
            };
            let handled = shell.update(cx, |this, cx| {
                this.handle_global_keystroke(&event.keystroke, window, cx)
            });
            if handled {
                cx.stop_propagation();
            }
        }));

        // Observe window bounds changes -> 300ms debounced PATCH to `/api/app/settings`
        subscriptions.push(cx.observe_window_bounds(window, |this, window, cx| {
            this.on_window_geometry_changed(window, cx);
        }));
        let weak_shell = cx.entity().downgrade();
        subscriptions.push(
            window.observe_window_visibility(move |visibility, window, cx| {
                if visibility.is_visible()
                    && let Some(shell) = weak_shell.upgrade()
                {
                    shell.update(cx, |this, cx| this.on_window_geometry_changed(window, cx));
                }
            }),
        );

        // Intercept native window close (`X` / `Alt+F4`) to check active tasks & drafts
        let weak_close = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let Some(entity) = weak_close.upgrade() else {
                return true;
            };
            let allow = entity.read(cx).allow_immediate_close;
            if allow {
                return true;
            }
            entity.update(cx, |this, cx| {
                this.request_close_flow(window, cx);
            });
            false
        });

        let tooltip_overlay = motion::DesktopTooltips::install(window, cx);

        let mut shell = Self {
            client,
            snapshot: initial_snapshot,
            theme_preference,
            theme_saving: false,
            pending_theme: None,
            route: ShellRoute::Home,
            session_subview: SessionSubView::Chat,
            route_history: Vec::new(),
            return_to_view: None,
            workbench,
            tui_view,
            all_sessions_view,
            branch_tree_view,
            export_view,
            settings_view,
            login_view,
            account_view,
            sidebar_search_input,
            sidebar_search: SidebarSearchState::default(),
            sidebar_search_debounce_task: None,
            sidebar_search_prefetch_title_task: None,
            sidebar_search_prefetch_content_task: None,
            search_selection_seq: 0,
            command_palette: None,
            command_palette_sub: None,
            recent_exports_cache: Vec::new(),
            recent_exports_task: None,
            missing_key_modal: None,
            pending_return_session_id: None,
            startup_missing_key_checked: false,
            update_dialog: UpdateDialogState::default(),
            update_notes_markdown: crate::workbench::markdown_view::MarkdownStreamStore::default(),
            update_dialog_render_count: std::cell::Cell::new(0),
            branch_summarizing_sessions: BTreeSet::new(),
            session_subview_prior_focus: None,
            sidebar_collapsed,
            auto_collapsed_narrow,
            sidebar_viewport_narrow: initial_narrow,
            sidebar_save_task: None,
            sidebar_pending_save: None,
            sidebar_batch_mode: false,
            sidebar_selected_ids: BTreeSet::new(),
            sidebar_context_menu: None,
            sidebar_menu_prior_focus: None,
            sidebar_menu_focus: cx.focus_handle(),
            rename_modal: None,
            rename_trap_focus: cx.focus_handle(),
            recent_drawer_open: false,
            recent_drawer_prior_focus: None,
            recent_btn_anchor_x: Rc::new(std::cell::Cell::new(134.0)),
            topbar_session_more_open: false,
            topbar_session_more_prior_focus: None,
            topbar_session_more_anchor_x: Rc::new(std::cell::Cell::new(220.0)),
            account_menu_open: false,
            account_menu_prior_focus: None,
            web_switch_confirm: None,
            web_switch_trap_focus: cx.focus_handle(),
            web_switch_cancel_focus: cx.focus_handle().tab_stop(true),
            exit_dialog: None,
            exit_check_pending: false,
            shutting_down: false,
            web_transition_pending: false,
            web_open_in_pen_dev: false,
            web_lock_prior_focus: None,
            missing_key_trap_focus: cx.focus_handle(),
            missing_key_cancel_focus: cx.focus_handle().tab_stop(true),
            update_trap_focus: cx.focus_handle(),
            update_dismiss_focus: cx.focus_handle().tab_stop(true),
            workspace_error: None,
            top_notice: None,
            top_notice_action: None,
            error_banner_timer: BannerCountdownState::new(),
            notice_banner_timer: BannerCountdownState::new(),
            shader_scheduler: ShaderFrameScheduler::new(),
            bounds_tracker: NormalBoundsTracker::from_resolved(resolved_geometry),
            cached_display_hint: resolved_geometry
                .display_id
                .zip(resolved_geometry.display_hint.clone()),
            last_observed_dpi_scale: Some(window.scale_factor()),
            bounds_dirty_generation: 0,
            bounds_debounce_task: None,
            error_dismiss_task: None,
            notice_dismiss_task: None,
            allow_immediate_close: false,
            root_focus: root_focus.clone(),
            sidebar_collapse_focus,
            topbar_expand_focus,
            topbar_recent_focus,
            topbar_session_more_focus,
            sidebar_account_focus,
            sidebar_settings_focus,
            topbar_account_focus,
            topbar_settings_focus,
            web_lock_trap_focus,
            web_lock_switch_focus,
            exit_trap_focus,
            exit_cancel_focus,
            exit_confirm_focus,
            tooltip_overlay,
            route_transition: motion::RouteTransition::default(),
            view_mode_reveal: motion::SurfaceReveal::default(),
            last_sky_time: 0.0,
            login_return_route: ShellRoute::Home,
            sidebar_presence: TransitionState::default(),
            account_presence: TransitionState::default(),
            sidebar_menu_presence: TransitionState::default(),
            last_sidebar_menu: None,
            last_topbar_session_more_id: None,
            last_rename_title: None,
            last_missing_key: None,
            last_update_dialog: None,
            last_exit_dialog: None,
            banner_presence: TransitionState::default(),
            last_banner: None,
            tooltip_session: None,
            _subscriptions: subscriptions,
        };

        // Seed the tracker even if the platform does not emit a bounds callback at startup.
        // Geometry stabilization must not consume the first user-driven resize.
        shell.bounds_tracker.observe(
            window.bounds(),
            resolved_geometry.maximized || window.is_maximized(),
            viewport_is_narrow(window).is_none(),
            resolved_geometry.display_hint.clone(),
        );

        if shell.snapshot.channel_mode == ChannelModeDto::WebActive {
            shell.web_lock_prior_focus = Some(root_focus);
            shell.web_lock_switch_focus.focus(window, cx);
        } else if shell
            .client
            .with_workspace(|ws| ws.active_view() == WorkspaceView::Tui)
        {
            shell
                .tui_view
                .update(cx, |tv, cx| tv.on_enter_view(window, cx));
        } else {
            root_focus.focus(window, cx);
        }
        if let Some(notice_msg) = initial_notice {
            shell.show_top_notice(notice_msg, cx);
        }
        shell.maybe_check_startup_missing_key_and_updates(window, cx);
        shell.spawn_client_revision_listener(window, cx);
        shell.spawn_wakeup_listener(window, cx);
        if let Some(hub) = shell.client.collection_hub() {
            let vp = window.viewport_size();
            let active_view_str = shell.client.with_workspace(|ws| match ws.active_view() {
                WorkspaceView::Gui => "gui",
                WorkspaceView::Tui => "tui",
            });
            cst_collect::emit_collected!(
                hub,
                cst_collect::EventDomain::Desktop,
                cst_collect::SeverityLevel::Info,
                "desktop.window_ready",
                "桌面端主窗口已完成挂载" => |d| d.with_attributes(cst_collect::CollectedPayload::desktop(
                    cst_collect::DesktopAttributes {
                        active_view: Some(active_view_str.to_owned()),
                        logical_width: Some(f32::from(vp.width).max(0.0).round() as u32),
                        logical_height: Some(f32::from(vp.height).max(0.0).round() as u32),
                        ..Default::default()
                    },
                ))
            );
            let initial_scale = window.scale_factor();
            cst_collect::emit_collected!(
                hub,
                cst_collect::EventDomain::Process,
                cst_collect::SeverityLevel::Info,
                "process.display_changed",
                "窗口初始显示器与缩放比例已捕获" => |d| d.with_attributes(
                    cst_collect::CollectedPayload::process(cst_collect::ProcessAttributes {
                        logical_width: Some(f32::from(vp.width).max(0.0).round() as u32),
                        logical_height: Some(f32::from(vp.height).max(0.0).round() as u32),
                        dpi_scale: Some(f64::from(initial_scale)),
                        ..Default::default()
                    })
                )
            );
            let sm50 = crate::background::d3d_sm50_supported();
            let sw = crate::background::d3d_is_software_adapter();
            let rdp = shell.shader_scheduler.is_remote_session();
            let (pipe_lvl, pipe_state, fallback_reason) = if !sm50 {
                (
                    cst_collect::SeverityLevel::Warn,
                    "software_fallback",
                    Some("d3d11_sm50_unsupported"),
                )
            } else if sw {
                (
                    cst_collect::SeverityLevel::Info,
                    "software_fallback",
                    Some("software_adapter"),
                )
            } else if rdp {
                (
                    cst_collect::SeverityLevel::Info,
                    "paused",
                    Some("remote_desktop_session"),
                )
            } else {
                (cst_collect::SeverityLevel::Info, "ready", None)
            };
            cst_collect::emit_collected!(
                hub,
                cst_collect::EventDomain::Desktop,
                pipe_lvl,
                "desktop.shader_pipeline_state",
                format!("DXBC 着色器管线状态：{pipe_state}") => |d| d.with_attributes(
                    cst_collect::CollectedPayload::desktop(cst_collect::DesktopAttributes {
                        shader_name: Some("sky_and_frosted_glass".to_owned()),
                        pipeline_state: Some(pipe_state.to_owned()),
                        fallback_reason: fallback_reason.map(str::to_owned),
                        ..Default::default()
                    })
                )
            );
        }
        shell
    }

    pub(super) fn cycle_theme_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next_mode = match self.theme_preference {
            ThemeModeDto::System => ThemeModeDto::Light,
            ThemeModeDto::Light => ThemeModeDto::Dark,
            ThemeModeDto::Dark => ThemeModeDto::System,
        };
        self.set_theme_preference(next_mode, window, cx);
    }

    pub(super) fn set_theme_preference(
        &mut self,
        mode: ThemeModeDto,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.theme_preference = mode;
        apply_desktop_theme(mode, Some(window), None, cx);
        self.save_theme_mode(mode, window, cx);
        cx.notify();
    }

    fn save_theme_mode(&mut self, mode: ThemeModeDto, window: &mut Window, cx: &mut Context<Self>) {
        if self.theme_saving {
            self.pending_theme = Some(mode);
            return;
        }
        self.theme_saving = true;
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    client
                        .patch_desktop_settings(DesktopSettingsPatchDto {
                            theme: Some(mode),
                            ..DesktopSettingsPatchDto::default()
                        })
                        .await
                })
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.theme_saving = false;
                let next = this.pending_theme.take();
                if let Err(err) = res {
                    this.show_workspace_error(err.to_string(), cx);
                    if next.is_none() {
                        let saved = this.client.snapshot().desktop_settings.theme;
                        this.theme_preference = saved;
                        apply_desktop_theme(saved, Some(window), None, cx);
                        this.settings_view
                            .update(cx, |sv, cx| sv.clear_optimistic_theme(cx));
                    }
                }
                if let Some(next) = next {
                    this.save_theme_mode(next, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn maybe_check_startup_missing_key_and_updates(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 1. Startup 24h shared missing-key prompt check when entering Home with 0 ready models
        if !self.startup_missing_key_checked
            && self.route == ShellRoute::Home
            && let Some(models) = self.snapshot.models.as_ref()
        {
            self.startup_missing_key_checked = true;
            if !models.any_model_configured() {
                let client = self.client.clone();
                cx.spawn_in(window, async move |weak, cx| {
                    if let Ok(claimed) = client.claim_missing_key_prompt().await
                        && claimed.claimed
                    {
                        let _ = weak.update_in(cx, |this, window, cx| {
                            if this.missing_key_modal.is_none()
                                && this.route == ShellRoute::Home
                                && this
                                    .snapshot
                                    .models
                                    .as_ref()
                                    .is_some_and(|m| !m.any_model_configured())
                            {
                                this.missing_key_modal = Some(MissingKeyModalState {
                                    provider_label: None,
                                    return_session_id: None,
                                    prior_focus: window.focused(cx),
                                });
                                this.focus_missing_key(window, cx);
                                cx.notify();
                            }
                        });
                    }
                })
                .detach();
            }
        }

        // 2. Keep startup check silent on `Available`; auto-launch only after explicit user confirmation (`auto_launch_when_ready`).
        // Also complete orderly exit if SSE delivers a trusted `ExitRequired` receipt while `/launch` HTTP response was lost.
        if let Some(ref us) = self.snapshot.update_state {
            if us.status.phase == UpdatePhaseDto::Ready && self.update_dialog.auto_launch_when_ready
            {
                self.trigger_update_launch_handoff(window, cx);
            } else if us.status.phase == UpdatePhaseDto::ExitRequired
                && us.status.launch.is_some()
                && (self.update_dialog.launch_pending
                    || self.update_dialog.handoff_locked
                    || self.update_dialog.open)
            {
                self.complete_update_handoff_exit(window, cx);
            }
        }
    }

    fn spawn_client_revision_listener(&self, window: &mut Window, cx: &mut Context<Self>) {
        fn opt_arc_ptr_eq<T>(a: &Option<std::sync::Arc<T>>, b: &Option<std::sync::Arc<T>>) -> bool {
            match (a, b) {
                (None, None) => true,
                (Some(lhs), Some(rhs)) => std::sync::Arc::ptr_eq(lhs, rhs),
                _ => false,
            }
        }

        let mut rev_rx = self.client.subscribe_revisions();
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            while rev_rx.changed().await.is_ok() {
                let latest_snap = client.snapshot();
                let keep_going = weak.update_in(cx, |this, window, cx| {
                    let prev_snap = std::sync::Arc::clone(&this.snapshot);
                    let shell_globals_changed = prev_snap.connected != latest_snap.connected
                        || prev_snap.reconnecting != latest_snap.reconnecting
                        || prev_snap.channel_mode != latest_snap.channel_mode
                        || prev_snap.version != latest_snap.version
                        || prev_snap.tui_settings != latest_snap.tui_settings
                        || prev_snap.tui_settings_corrupt != latest_snap.tui_settings_corrupt
                        || prev_snap.desktop_settings != latest_snap.desktop_settings
                        || prev_snap.desktop_settings_corrupt
                            != latest_snap.desktop_settings_corrupt
                        || !std::sync::Arc::ptr_eq(&prev_snap.commands, &latest_snap.commands)
                        || !std::sync::Arc::ptr_eq(&prev_snap.sessions, &latest_snap.sessions)
                        || !opt_arc_ptr_eq(&prev_snap.models, &latest_snap.models)
                        || !opt_arc_ptr_eq(&prev_snap.auth_providers, &latest_snap.auth_providers)
                        || !opt_arc_ptr_eq(&prev_snap.account, &latest_snap.account)
                        || !opt_arc_ptr_eq(&prev_snap.update_state, &latest_snap.update_state)
                        || !opt_arc_ptr_eq(
                            &prev_snap.last_oauth_event,
                            &latest_snap.last_oauth_event,
                        );

                    let prev_mode = prev_snap.channel_mode;
                    let prev_theme = this.theme_preference;
                    let prev_update_phase = prev_snap.update_state.as_ref().map(|u| u.status.phase);
                    let prev_pref_collapsed = prev_snap.desktop_settings.sidebar_collapsed;
                    let was_corrupt = prev_snap.desktop_settings_corrupt;
                    this.snapshot = latest_snap;
                    if this.shows_tui() || shell_globals_changed {
                        this.tui_view.update(cx, |tv, cx| {
                            tv.sync_draft_from_workspace();
                            cx.notify();
                        });
                    }
                    if shell_globals_changed {
                        this.workbench.update(cx, |wb, cx| {
                            wb.home_composer().update(cx, |_, cx| cx.notify());
                            wb.session_composer().update(cx, |_, cx| cx.notify());
                            cx.notify();
                        });
                        this.settings_view.update(cx, |sv, cx| {
                            sv.sync_from_snapshot(cx);
                        });
                    }

                    // Fast path for live session streaming: when only `loaded_sessions` updated
                    // while viewing an active chat, notify only `MessageListView` (and
                    // `ComposerView` if queue/running/context changed) instead of repainting the
                    // entire `AppShell` sidebar, topbar, and overlays on every frame.
                    if !shell_globals_changed
                        && this.route == ShellRoute::Session
                        && this.session_subview == SessionSubView::Chat
                    {
                        let active_sid = this
                            .client
                            .with_workspace(|ws| ws.active_session_id().map(str::to_owned));
                        if this.shows_tui() {
                            return;
                        }
                        if this.workbench.read(cx).bound_session_id() != active_sid.as_deref() {
                            cx.notify();
                            return;
                        }
                        let composer_changed = active_sid.as_deref().is_some_and(|sid| {
                            let prev_s = prev_snap.loaded_sessions.get(sid);
                            let next_s = this.snapshot.loaded_sessions.get(sid);
                            match (prev_s, next_s) {
                                (Some(a), Some(b)) => {
                                    a.running != b.running
                                        || a.queue != b.queue
                                        || a.ui != b.ui
                                        || a.context_usage != b.context_usage
                                        || a.usage != b.usage
                                }
                                (None, None) => false,
                                _ => true,
                            }
                        });
                        let wb = this.workbench.read(cx);
                        let msg_list = wb.message_list().clone();
                        let sess_comp = composer_changed.then(|| wb.session_composer().clone());
                        msg_list.update(cx, |_, cx| cx.notify());
                        if let Some(comp) = sess_comp {
                            comp.update(cx, |_, cx| cx.notify());
                        }
                        return;
                    }

                    let pref_collapsed = this.snapshot.desktop_settings.sidebar_collapsed;
                    // A revision can arrive while SSE is offline, e.g. from an HTTP request.
                    // Ignore older echoes while a local manual preference is being saved.
                    let local_pref_collapsed =
                        this.sidebar_collapsed && !this.auto_collapsed_narrow;
                    if pref_collapsed != prev_pref_collapsed
                        && pref_collapsed != local_pref_collapsed
                        && this.sidebar_save_task.is_none()
                    {
                        this.auto_collapsed_narrow =
                            !pref_collapsed && this.sidebar_viewport_narrow;
                        this.set_sidebar_collapsed(
                            pref_collapsed || this.auto_collapsed_narrow,
                            window,
                            cx,
                        );
                    }
                    if this.snapshot.desktop_settings_corrupt && !was_corrupt {
                        this.show_top_notice("桌面配置文件格式异常，已保留原文件。", cx);
                    }
                    if this.snapshot.tui_settings_corrupt && !prev_snap.tui_settings_corrupt {
                        this.show_top_notice("终端配置文件格式异常，已保留原文件。", cx);
                    }
                    if !this.theme_saving && this.pending_theme.is_none() {
                        this.theme_preference = this.snapshot.desktop_settings.theme;

                        if prev_theme != this.theme_preference {
                            apply_desktop_theme(this.theme_preference, Some(window), None, cx);
                        }
                    }
                    if prev_mode != this.snapshot.channel_mode {
                        if this.snapshot.channel_mode == ChannelModeDto::WebActive {
                            this.client
                                .with_workspace_mut(|ws| ws.invalidate_activation_intent());
                            this.clear_workspace_secrets(cx);
                            this.set_banner_hovered(
                                true,
                                this.error_banner_timer.generation(),
                                false,
                                cx,
                            );
                            this.set_banner_hovered(
                                false,
                                this.notice_banner_timer.generation(),
                                false,
                                cx,
                            );
                            if this.exit_dialog.is_none() {
                                this.web_lock_prior_focus = window.focused(cx);
                                this.web_lock_switch_focus.focus(window, cx);
                            }
                        } else if prev_mode == ChannelModeDto::WebActive {
                            if this.shows_tui() {
                                this.tui_view
                                    .update(cx, |tv, cx| tv.set_surface_visible(true, cx));
                            }
                            let prior = this.web_lock_prior_focus.take();
                            if this.exit_dialog.is_none() {
                                this.restore_surface_focus(prior, window, cx);
                            }
                        }
                    }
                    this.maybe_check_startup_missing_key_and_updates(window, cx);
                    let phase = this.snapshot.update_state.as_ref().map(|u| u.status.phase);
                    if prev_update_phase != phase
                        && this.update_dialog.open
                        && this.exit_dialog.is_none()
                        && this.web_switch_confirm.is_none()
                        && this.snapshot.channel_mode != ChannelModeDto::WebActive
                    {
                        this.restore_surface_focus(None, window, cx);
                    }
                    let sessions_changed =
                        !std::sync::Arc::ptr_eq(&prev_snap.sessions, &this.snapshot.sessions);
                    if sessions_changed && this.sidebar_search.is_active() {
                        this.on_sidebar_search_changed(cx);
                    }
                    cx.notify();
                });
                if keep_going.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn spawn_wakeup_listener(&self, window: &mut Window, cx: &mut Context<Self>) {
        let mut wakeup_rx = self.client.subscribe_wakeup();
        cx.spawn_in(window, async move |weak, cx| {
            while wakeup_rx.changed().await.is_ok() {
                let ok = weak.update_in(cx, |_, window, _| {
                    window.activate_window();
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();
    }
}
