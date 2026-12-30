use super::*;

fn needs_voice_refresh(
    applied: Option<u64>,
    previous: &cst_client::ClientSnapshot,
    current: &cst_client::ClientSnapshot,
) -> bool {
    applied != Some(current.voice_settings_revision)
        && (previous.voice_settings_revision != current.voice_settings_revision
            || (!previous.connected && current.connected))
}

#[test]
fn reconnect_retries_unapplied_voice_revision_only() {
    let previous = cst_client::ClientSnapshot::default();
    let mut current = previous.clone();
    current.connected = true;
    assert!(needs_voice_refresh(None, &previous, &current));
    assert!(!needs_voice_refresh(
        Some(current.voice_settings_revision),
        &previous,
        &current
    ));
    assert!(!needs_voice_refresh(None, &current, &current));
    current.voice_settings_revision += 1;
    assert!(needs_voice_refresh(Some(0), &previous, &current));
}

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
        let sidebar_new_focus = cx.focus_handle().tab_stop(true);
        let sidebar_dashboard_focus = cx.focus_handle().tab_stop(true);
        let sidebar_all_sessions_focus = cx.focus_handle().tab_stop(true);
        let topbar_expand_focus = cx.focus_handle().tab_stop(true);
        let topbar_recent_focus = cx.focus_handle().tab_stop(true);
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
        let insights_view = cx.new(|cx| InsightsView::new(client.clone(), window, cx));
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
        subscriptions.push(cx.subscribe_in(&insights_view, window, Self::on_insights_view_event));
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

        subscriptions.push(cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                if this.pressed_voice_hotkey.take().is_some() {
                    this.handle_voice_hotkey_release(window, cx);
                }
            } else if cx.has_global::<crate::OwnedClientGlobal>() {
                crate::sync_system_reduce_motion(cx);
                crate::background::refresh_remote_desktop_session();
                apply_desktop_theme(this.theme_preference, Some(window), None, cx);
                cx.notify();
            }
        }));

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
        let error_banner_focus = cx.focus_handle();
        let notice_banner_focus = cx.focus_handle();
        subscriptions.push(cx.on_focus_in(&error_banner_focus, window, |this, _, cx| {
            let banner_gen = this.error_banner_timer.generation();
            this.set_banner_focused(true, banner_gen, true, cx);
        }));
        subscriptions.push(
            cx.on_focus_out(&error_banner_focus, window, |this, _, _, cx| {
                let banner_gen = this.error_banner_timer.generation();
                this.set_banner_focused(true, banner_gen, false, cx);
            }),
        );
        subscriptions.push(cx.on_focus_in(&notice_banner_focus, window, |this, _, cx| {
            let banner_gen = this.notice_banner_timer.generation();
            this.set_banner_focused(false, banner_gen, true, cx);
        }));
        subscriptions.push(
            cx.on_focus_out(&notice_banner_focus, window, |this, _, _, cx| {
                let banner_gen = this.notice_banner_timer.generation();
                this.set_banner_focused(false, banner_gen, false, cx);
            }),
        );

        let initial_capture_rev = initial_snapshot.capture_revision;
        let initial_title_failure_seq = initial_snapshot.title_failure_revision;
        let completed_unread = CompletedUnreadTracker::from_sessions(&initial_snapshot.sessions);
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
            insights_view,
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
            missing_voice_pack_modal: None,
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
            completed_unread,
            sidebar_context_menu: None,
            sidebar_menu_prior_focus: None,
            sidebar_menu_focus: cx.focus_handle(),
            sidebar_menu_idx: 0,
            sidebar_menu_kbd_active: false,
            sidebar_menu_last_pointer: None,
            sidebar_menu_tracker: crate::theme::kbd_focus::KbdDynamicBoundsTracker::new(),
            rename_modal: None,
            sidebar_batch_delete_confirm: None,
            sidebar_batch_delete_trap_focus: cx.focus_handle(),
            sidebar_batch_delete_cancel_focus: cx.focus_handle().tab_stop(true),
            rename_trap_focus: cx.focus_handle(),
            recent_drawer_open: false,
            recent_drawer_prior_focus: None,
            recent_btn_anchor_x: Rc::new(std::cell::Cell::new(134.0)),
            account_menu_open: false,
            account_menu_prior_focus: None,
            account_menu_idx: 0,
            account_menu_kbd_active: false,
            account_menu_last_pointer: None,
            account_menu_tracker: crate::theme::kbd_focus::KbdDynamicBoundsTracker::new(),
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
            missing_voice_pack_trap_focus: cx.focus_handle(),
            missing_voice_pack_cancel_focus: cx.focus_handle().tab_stop(true),
            last_title_failure_seq: initial_title_failure_seq,
            voice_settings: cst_client::VoiceSettingsDto::default(),
            observed_voice_settings_rev: None,
            loading_voice_settings_rev: None,
            voice_settings_req_seq: 0,
            voice_settings_refresh_task: None,
            pressed_voice_hotkey: None,
            update_trap_focus: cx.focus_handle(),
            update_dismiss_focus: cx.focus_handle().tab_stop(true),
            workspace_error: None,
            top_notice: None,
            top_notice_warning: false,
            top_notice_actions: Vec::new(),
            observed_capture_rev: initial_capture_rev,
            active_overlay_requests: BTreeSet::new(),
            in_flight_capture_ids: BTreeSet::new(),
            locked_quick_targets: std::collections::VecDeque::new(),
            floating_captures: Vec::new(),
            floating_demotion_in_flight: false,
            last_floating_dock_snapshot: None,
            floating_dock_drag: floating_capture::FloatingDockDragState::default(),
            floating_lightbox_index: None,
            last_floating_lightbox: None,
            floating_lightbox_prior_focus: None,
            floating_lightbox_trap_focus: cx.focus_handle(),
            floating_lightbox_close_focus: cx.focus_handle().tab_stop(true),
            error_banner_timer: BannerCountdownState::new(),
            notice_banner_timer: BannerCountdownState::new(),
            error_banner_focus,
            notice_banner_focus,
            notice_action_focuses: Vec::new(),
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
            sidebar_new_focus,
            sidebar_dashboard_focus,
            sidebar_all_sessions_focus,
            topbar_expand_focus,
            topbar_recent_focus,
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
            last_body_cache_key: None,
            login_return_route: ShellRoute::Home,
            sidebar_presence: TransitionState::default(),
            account_presence: TransitionState::default(),
            sidebar_menu_presence: TransitionState::default(),
            last_sidebar_menu: None,
            last_rename_title: None,
            last_sidebar_batch_delete_count: None,
            last_missing_key: None,
            last_missing_voice_pack: None,
            ai_rename_in_flight: HashMap::new(),
            ai_rename_in_flight_tokens: HashMap::new(),
            ai_rename_next_token: 1,
            ai_rename_reveals: HashMap::new(),
            ai_rename_optimistic_titles: HashMap::new(),
            ai_rename_optimistic_prev_titles: HashMap::new(),
            ai_rename_semaphore: Arc::new(tokio::sync::Semaphore::new(
                title_failure_modal::AI_RENAME_BATCH_CONCURRENCY,
            )),
            ai_rename_epoch_tx: tokio::sync::watch::channel(0u64).0,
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
        shell.refresh_voice_settings_async(cx);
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
                        || prev_snap.voice_settings_revision != latest_snap.voice_settings_revision
                        || prev_snap.auto_naming_settings_revision
                            != latest_snap.auto_naming_settings_revision
                        || prev_snap.title_failure_revision != latest_snap.title_failure_revision
                        || !opt_arc_ptr_eq(
                            &prev_snap.voice_package_status,
                            &latest_snap.voice_package_status,
                        )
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

                    let capture_changed = latest_snap.capture_revision != this.observed_capture_rev;
                    if capture_changed {
                        let last_seen = this.observed_capture_rev;
                        let pending_events: Vec<(u64, std::sync::Arc<serde_json::Value>)> =
                            latest_snap
                                .capture_events
                                .iter()
                                .filter(|(seq, _)| *seq > last_seen)
                                .cloned()
                                .collect();
                        this.observed_capture_rev = latest_snap.capture_revision;
                        for (_, ev) in pending_events {
                            this.handle_capture_sse_event(&ev, window, cx);
                        }
                    }

                    let channel_changed = prev_snap.channel_mode_revision
                        != latest_snap.channel_mode_revision
                        || prev_snap.channel_mode != latest_snap.channel_mode;
                    if channel_changed {
                        this.sidebar_batch_delete_confirm = None;
                        this.last_sidebar_batch_delete_count = None;
                    }

                    let pending_title_failures = consume_pending_title_failures(
                        latest_snap.channel_mode,
                        &mut this.last_title_failure_seq,
                        latest_snap.title_failure_revision,
                        &latest_snap.title_generation_failures,
                    );
                    if !pending_title_failures.is_empty()
                        && let Some(msg) =
                            super::title_failure_modal::format_automatic_title_failure_notice(
                                &pending_title_failures,
                            )
                    {
                        this.show_top_warning_with_actions(
                            msg,
                            Vec::new(),
                            std::time::Duration::from_millis(4500),
                            cx,
                        );
                    }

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
                        if needs_voice_refresh(
                            this.observed_voice_settings_rev,
                            &prev_snap,
                            &this.snapshot,
                        ) {
                            this.refresh_voice_settings_async(cx);
                        }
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
                    if prev_snap.channel_mode_revision != this.snapshot.channel_mode_revision
                        || prev_mode != this.snapshot.channel_mode
                    {
                        this.ai_rename_epoch_tx
                            .send_modify(|e| *e = e.wrapping_add(1));
                        if this.snapshot.channel_mode == ChannelModeDto::WebActive {
                            this.last_title_failure_seq = this.snapshot.title_failure_revision;
                            this.ai_rename_in_flight.clear();
                            this.ai_rename_in_flight_tokens.clear();
                            this.ai_rename_reveals.clear();
                            this.ai_rename_optimistic_titles.clear();
                            this.ai_rename_optimistic_prev_titles.clear();
                            this.sidebar_batch_delete_confirm = None;
                            this.last_sidebar_batch_delete_count = None;
                            this.client
                                .with_workspace_mut(|ws| ws.invalidate_activation_intent());
                            this.clear_workspace_secrets(cx);
                            this.settings_view.update(cx, |sv, cx| {
                                sv.voice_tab().update(cx, |vt, cx| vt.stop_mic_monitor(cx));
                            });
                            this.set_banner_hovered(
                                true,
                                this.error_banner_timer.generation(),
                                false,
                                cx,
                            );
                            this.set_banner_focused(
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
                            this.set_banner_focused(
                                false,
                                this.notice_banner_timer.generation(),
                                false,
                                cx,
                            );
                            if this.exit_dialog.is_none() {
                                this.web_lock_prior_focus = window.focused(cx);
                                this.web_lock_switch_focus.focus(window, cx);
                            }
                        } else {
                            // Handles both WebActive -> AppActive and coalesced App -> Web -> App switches.
                            this.refresh_voice_settings_async(cx);
                            this.settings_view
                                .update(cx, |sv, cx| sv.sync_from_snapshot(cx));
                            if prev_mode == ChannelModeDto::WebActive {
                                if this.shows_tui() {
                                    this.tui_view
                                        .update(cx, |tv, cx| tv.set_surface_visible(true, cx));
                                }
                                let prior = this.web_lock_prior_focus.take();
                                if this.exit_dialog.is_none() {
                                    this.restore_surface_focus(prior, window, cx);
                                }
                                if !window.is_window_active() {
                                    window.activate_window();
                                    let _ =
                                        cst_capture::bring_pid_window_to_front(std::process::id());
                                }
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
                    if sessions_changed {
                        this.ai_rename_optimistic_titles.retain(|sid, opt_title| {
                            let keep = this
                                .snapshot
                                .sessions
                                .iter()
                                .find(|s| &s.id == sid)
                                .is_some_and(|s| {
                                    let current = s.title.trim();
                                    let prev = this
                                        .ai_rename_optimistic_prev_titles
                                        .get(sid)
                                        .map(String::as_str)
                                        .unwrap_or("");
                                    current != opt_title.trim()
                                        && (current.is_empty() || current == prev)
                                });
                            if !keep {
                                this.ai_rename_optimistic_prev_titles.remove(sid);
                            }
                            keep
                        });
                        if (prev_snap.connected || !prev_snap.sessions.is_empty())
                            && this.snapshot.channel_mode != ChannelModeDto::WebActive
                        {
                            let now = cx.background_executor().now();
                            for new_sess in this.snapshot.sessions.iter() {
                                let Some(prev_sess) =
                                    prev_snap.sessions.iter().find(|s| s.id == new_sess.id)
                                else {
                                    continue;
                                };
                                let old_title = prev_sess.title.trim();
                                let new_title = new_sess.title.trim();
                                if (old_title.is_empty() || old_title == "新对话")
                                    && !new_title.is_empty()
                                    && new_title != "新对话"
                                    && !this.ai_rename_in_flight.contains_key(&new_sess.id)
                                    && !this.ai_rename_reveals.contains_key(&new_sess.id)
                                {
                                    this.ai_rename_reveals
                                        .insert(new_sess.id.clone(), (new_sess.title.clone(), now));
                                }
                            }
                        }
                        let active_chat_sid = this.active_chat_session_id();
                        this.completed_unread
                            .reconcile(&this.snapshot.sessions, active_chat_sid.as_deref());
                        if this.sidebar_search.is_active() {
                            this.on_sidebar_search_changed(cx);
                        }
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

    fn handle_capture_sse_event(
        &mut self,
        event: &serde_json::Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(kind) = event.get("type").and_then(serde_json::Value::as_str) else {
            return;
        };
        let target = event
            .get("target")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("app");

        match kind {
            "capture_overlay_request" => {
                let request_id = event
                    .get("requestId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                // 按 requestId 去重，防止重放事件重复拉起叠加层（B17）
                if !request_id.is_empty()
                    && !self.active_overlay_requests.insert(request_id.clone())
                {
                    return;
                }
                let settings: cst_capture::CaptureSettings = event
                    .get("settings")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                let region_mode: cst_capture::RegionCaptureMode = event
                    .get("mode")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or(cst_capture::RegionCaptureMode::CopyToClipboard);
                let hide_window = event
                    .get("hideWindow")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false)
                    && target == "app";
                let delay_hide_ms = event
                    .get("delayHideMs")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(if hide_window { 180 } else { 0 });
                // 优先采用事件透传的前端主题，未提供时回退桌面端当前主题（C06）
                let dark_mode = event
                    .get("darkMode")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or_else(|| {
                        crate::theme::DesktopThemeGlobal::current(cx)
                            .palette
                            .mode
                            .is_dark()
                    });
                let fonts_dir = cx
                    .try_global::<crate::DesktopRuntimeObservabilityGlobal>()
                    .map(|g| g.layout.fonts_dir().to_path_buf());
                let client = self.client.clone();

                let (tx, rx) = tokio::sync::oneshot::channel();
                let req_id_thread = request_id.clone();
                let _ = std::thread::Builder::new()
                    .name("cst-f1-overlay".into())
                    .spawn(move || {
                        if !req_id_thread.is_empty()
                            && cst_os::overlay_control::cancelled_for(&req_id_thread)
                        {
                            let _ = tx.send(Ok(cst_capture::RawRegionResult::Cancelled));
                            return;
                        }
                        let _hide_guard =
                            hide_window.then(|| cst_capture::hide_pid_windows(std::process::id()));
                        if delay_hide_ms > 0 {
                            let step = 20u64;
                            let mut elapsed = 0u64;
                            while elapsed < delay_hide_ms {
                                if !req_id_thread.is_empty()
                                    && cst_os::overlay_control::cancelled_for(&req_id_thread)
                                {
                                    let _ = tx.send(Ok(cst_capture::RawRegionResult::Cancelled));
                                    return;
                                }
                                let sleep_ms = (delay_hide_ms - elapsed).min(step);
                                std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
                                elapsed += sleep_ms;
                            }
                        }
                        if !req_id_thread.is_empty()
                            && cst_os::overlay_control::cancelled_for(&req_id_thread)
                        {
                            let _ = tx.send(Ok(cst_capture::RawRegionResult::Cancelled));
                            return;
                        }
                        static CAP_SEQ: std::sync::atomic::AtomicU64 =
                            std::sync::atomic::AtomicU64::new(1);
                        let seq = CAP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let capture_id = format!(
                            "cap-{}-{seq}",
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_nanos())
                                .unwrap_or(0)
                        );
                        let res = cst_capture::execute_region_outcome_raw(
                            capture_id,
                            &settings,
                            region_mode,
                            dark_mode,
                            fonts_dir.as_deref(),
                        );
                        let _ = tx.send(res);
                    });

                cx.spawn_in(window, async move |weak, cx| {
                    let rx_res = rx.await;
                    if !request_id.is_empty() {
                        let req_done = request_id.clone();
                        let _ = weak.update(cx, |this, _| {
                            this.active_overlay_requests.remove(&req_done);
                        });
                    }
                    let Ok(res) = rx_res else {
                        if !request_id.is_empty() {
                            let _ = client
                                .complete_capture_overlay(&request_id, "cancelled", None)
                                .await;
                        }
                        return;
                    };
                    match res {
                        Ok(cst_capture::RawRegionResult::Completed(raw))
                            if region_mode == cst_capture::RegionCaptureMode::ReturnForComposer =>
                        {
                            let meta = serde_json::json!({
                                "requestId": request_id,
                                "id": raw.id,
                                "trigger": raw.trigger,
                                "mimeType": raw.mime_type,
                                "width": raw.width,
                                "height": raw.height,
                                "originalBytes": raw.original_bytes,
                                "sha256": raw.sha256,
                                "copiedToClipboard": raw.copied_to_clipboard,
                                "focusApp": raw.focus_app,
                                "notify": raw.notify,
                            });
                            if let Err(err) = client.submit_capture_raw(meta, raw.bytes).await {
                                let _ = client
                                    .complete_capture_overlay(
                                        &request_id,
                                        "failed",
                                        Some(err.to_string()),
                                    )
                                    .await;
                            }
                        }
                        Ok(cst_capture::RawRegionResult::Copied) => {
                            if !request_id.is_empty() {
                                let _ = client
                                    .complete_capture_overlay(&request_id, "copied", None)
                                    .await;
                            }
                        }
                        Ok(_) => {
                            if !request_id.is_empty() {
                                let _ = client
                                    .complete_capture_overlay(&request_id, "cancelled", None)
                                    .await;
                            }
                        }
                        Err(err) => {
                            let msg = err.to_string();
                            if !request_id.is_empty() {
                                let _ = client
                                    .complete_capture_overlay(
                                        &request_id,
                                        "failed",
                                        Some(msg.clone()),
                                    )
                                    .await;
                            }
                            let _ = weak.update(cx, |this, cx| {
                                this.show_workspace_error(msg, cx);
                            });
                        }
                    }
                })
                .detach();
            }
            "capture_started" if target == "app" => {
                if let Some(capture_id) = event
                    .get("captureId")
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    // 快截触发瞬间（t = 0）即锁定当时的草稿键，防止采集/编码期间切会话后串投（P1-03）
                    let locked_key = self.current_composer_draft_key();
                    self.locked_quick_targets.retain(|(id, _)| id != capture_id);
                    while self.locked_quick_targets.len() >= 32 {
                        self.locked_quick_targets.pop_front();
                    }
                    self.locked_quick_targets
                        .push_back((capture_id.to_owned(), locked_key));
                }
            }
            "capture_ready" if target == "app" => {
                let Some(capture_id) = event
                    .get("captureId")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
                else {
                    return;
                };
                if !self.in_flight_capture_ids.insert(capture_id.clone()) {
                    return;
                }
                // 优先采用触发时绑定的源草稿键（手动剪刀 originDraftKey 或快截 t=0 capture_started）；
                // 缺失时不再猜测当前页，一律落入右下角浮窗（P1-03）。
                let origin_draft_key = event
                    .get("originDraftKey")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|raw| {
                        if raw == "new" {
                            Some(cst_client::DraftKey::NewSession)
                        } else {
                            raw.strip_prefix("session:")
                                .filter(|sid| !sid.is_empty())
                                .map(|sid| cst_client::DraftKey::Session(sid.to_owned()))
                        }
                    });
                let locked_draft_key = if let Some(origin) = origin_draft_key {
                    Some(origin)
                } else if let Some(pos) = self
                    .locked_quick_targets
                    .iter()
                    .position(|(id, _)| id == &capture_id)
                {
                    self.locked_quick_targets
                        .remove(pos)
                        .and_then(|(_, key)| key)
                } else {
                    None
                };
                let client = self.client.clone();
                let cid_cleanup = capture_id.clone();
                cx.spawn_in(window, async move |weak, cx| {
                    // 先拉取并在本地校验/交付至目标草稿或可见浮窗，再发送 /ack 确认（P1-06）。
                    let payload_res = client.fetch_capture_payload(capture_id.clone()).await;
                    let _ = weak.update(cx, |this, _| {
                        this.in_flight_capture_ids.remove(&cid_cleanup);
                    });
                    let val = match payload_res {
                        Ok(val) => val,
                        Err(cst_client::ClientError::Conflict { code, .. })
                            if code == "capture_already_claimed" =>
                        {
                            return;
                        }
                        Err(err) => {
                            let _ = weak.update(cx, |this, cx| {
                                this.show_workspace_error(format!("读取截图失败：{err}"), cx);
                            });
                            return;
                        }
                    };
                    let payload = match serde_json::from_value::<cst_capture::CapturedPayload>(val)
                    {
                        Ok(payload) => payload,
                        Err(err) => {
                            let _ = weak.update(cx, |this, cx| {
                                this.show_workspace_error(format!("解析截图数据失败：{err}"), cx);
                            });
                            return;
                        }
                    };
                    let ingested = weak
                        .update_in(cx, |this, window, cx| {
                            this.ingest_captured_payload(&payload, locked_draft_key, window, cx)
                        })
                        .unwrap_or(false);
                    if ingested {
                        let _ = client.ack_capture_payload(capture_id).await;
                    }
                })
                .detach();
            }
            "capture_oversized" if target == "app" => {
                let capture_id = event
                    .get("captureId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if !capture_id.is_empty() {
                    self.locked_quick_targets
                        .retain(|(id, _)| id != &capture_id);
                }
                let bytes = event
                    .get("bytes")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0) as usize;
                let width = event
                    .get("width")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0);
                let height = event
                    .get("height")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0);
                let size_label = cst_capture::format_notice_bytes(bytes);
                let banner_msg = if bytes > 0 {
                    format!("截图 {size_label} 超出 12 MiB 上限，原图已保存")
                } else {
                    event
                        .get("message")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("截图超出 12 MiB 对话上限，原图已保存")
                        .to_owned()
                };
                let mut actions = Vec::new();
                if !capture_id.is_empty() {
                    actions.push(TopNoticeAction {
                        label: SharedString::from("查看原图"),
                        kind: TopNoticeActionKind::OpenSavedCapture { capture_id },
                    });
                }
                actions.push(TopNoticeAction {
                    label: SharedString::from("切至高档"),
                    kind: TopNoticeActionKind::SwitchCapturePresetHigh,
                });
                self.show_top_warning_with_actions(
                    banner_msg,
                    actions,
                    std::time::Duration::from_secs(8),
                    cx,
                );
                let is_quick =
                    event.get("trigger").and_then(serde_json::Value::as_str) == Some("quick");
                let notify = event
                    .get("notify")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                if is_quick && notify {
                    cst_capture::show_quick_capture_notification(cst_capture::QuickCaptureNotice {
                        title: "截图超出 12 MiB 对话上限".to_owned(),
                        body: format!(
                            "{width}×{height} · {size_label} · 原图已保存，可查看原图或切至「高」档重截"
                        ),
                        thumbnail_bytes: None,
                        cache_root: None,
                        activation: cst_capture::NoticeActivation::FocusPid(std::process::id()),
                    });
                }
            }
            "capture_blocked" if target == "app" => {
                let msg = event
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("截图已取消");
                self.show_top_notice(msg.to_owned(), cx);
            }
            "capture_failed" if target == "app" => {
                let msg = event
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("截图失败");
                self.show_workspace_error(msg.to_owned(), cx);
            }
            _ => {}
        }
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
