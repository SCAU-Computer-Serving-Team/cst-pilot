use super::*;

impl AppShell {
    pub fn switch_workspace_view(
        &mut self,
        target: WorkspaceView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prev = self.client.with_workspace(|ws| ws.active_view());
        if prev == WorkspaceView::Gui && target == WorkspaceView::Tui {
            let wb = self.workbench.read(cx);
            let composer = match (self.route, self.session_subview) {
                (ShellRoute::Home, _) => Some(wb.home_composer().clone()),
                (ShellRoute::Session, SessionSubView::Chat) => Some(wb.session_composer().clone()),
                _ => None,
            };
            if let Some(composer) = composer {
                composer.update(cx, |view, cx| view.persist_caret(window, cx));
            }
        }
        if prev != target {
            gpui_kit::base::TextSelection::clear(window, cx);
            self.view_mode_reveal
                .start(motion::SURFACE_CLOSE, 4.0, 0.85, cx);
            self.client
                .with_workspace_mut(|ws| ws.invalidate_activation_intent());
            self.clear_workspace_secrets(cx);
        }
        self.return_to_view = None;
        self.client
            .with_workspace_mut(|ws| ws.switch_view(target, None));
        if prev != target
            && let Some(hub) = self.client.collection_hub()
        {
            let target_str = match target {
                WorkspaceView::Gui => "gui",
                WorkspaceView::Tui => "tui",
            };
            cst_collect::emit_collected!(
                hub,
                cst_collect::EventDomain::Desktop,
                cst_collect::SeverityLevel::Info,
                "desktop.view_switched",
                format!("主窗口工作视图切换至 {target_str}") => |d| d.with_attributes(
                    cst_collect::CollectedPayload::desktop(cst_collect::DesktopAttributes {
                        active_view: Some(target_str.to_owned()),
                        ..Default::default()
                    })
                )
            );
        }
        if target == WorkspaceView::Tui {
            // Ensure we are on a workbench route (`Home` or `Session(Chat)`) when switching to TUI
            let in_workbench = self.route == ShellRoute::Home
                || (self.route == ShellRoute::Session
                    && self.session_subview == SessionSubView::Chat);
            if !in_workbench {
                let has_sid = self
                    .client
                    .with_workspace(|ws| ws.active_session_id().is_some());
                let dest = if has_sid {
                    ShellRoute::Session
                } else {
                    ShellRoute::Home
                };
                self.set_workspace_route(dest, SessionSubView::Chat, cx);
            }
            self.tui_view
                .update(cx, |tv, cx| tv.on_enter_view(window, cx));
        } else if prev == WorkspaceView::Tui {
            self.workbench.update(cx, |_, cx| cx.notify());
            self.root_focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn active_chat_session_id(&self) -> Option<String> {
        if self.route == ShellRoute::Session && self.session_subview == SessionSubView::Chat {
            self.client
                .with_workspace(|ws| ws.active_session_id().map(str::to_owned))
        } else {
            None
        }
    }

    pub(super) fn shows_tui(&self) -> bool {
        (self.route == ShellRoute::Home
            || (self.route == ShellRoute::Session && self.session_subview == SessionSubView::Chat))
            && self
                .client
                .with_workspace(|ws| ws.active_view() == WorkspaceView::Tui)
    }

    pub(super) fn clear_workspace_secrets(&mut self, cx: &mut Context<Self>) {
        self.tui_view.update(cx, |tv, cx| tv.on_leave_view(cx));
        self.workbench.update(cx, |wb, cx| {
            let _ = wb.cancel_voice_recording_all(cx);
            wb.zeroize_secret_inputs(cx);
        });
    }

    pub fn set_route(&mut self, route: ShellRoute, cx: &mut Context<Self>) {
        self.set_workspace_route(route, SessionSubView::Chat, cx);
    }

    pub(super) fn set_workspace_route(
        &mut self,
        route: ShellRoute,
        subview: SessionSubView,
        cx: &mut Context<Self>,
    ) {
        self.set_workspace_route_inner(route, subview, true, None, cx);
    }

    fn set_workspace_route_inner(
        &mut self,
        route: ShellRoute,
        subview: SessionSubView,
        record_history: bool,
        forced_transition: Option<motion::RouteTransitionKind>,
        cx: &mut Context<Self>,
    ) {
        self.search_selection_seq = self.search_selection_seq.wrapping_add(1);
        if self.route != route || self.session_subview != subview {
            self.client
                .with_workspace_mut(|ws| ws.invalidate_activation_intent());
            self.clear_workspace_secrets(cx);
            #[cfg(feature = "test-support")]
            crate::ux_probe::mark_input("route_switch");
            if record_history && self.route != ShellRoute::Login && route != ShellRoute::Login {
                let session_id = match (self.route, self.session_subview) {
                    (ShellRoute::Session, SessionSubView::Tree) => {
                        Some(self.branch_tree_view.read(cx).session_id().to_owned())
                    }
                    (ShellRoute::Session, SessionSubView::Export) => {
                        Some(self.export_view.read(cx).session_id().to_owned())
                    }
                    _ => None,
                };
                let prev = (self.route, self.session_subview, session_id);
                if self.route_history.last() != Some(&prev) {
                    self.route_history.push(prev);
                    if self.route_history.len() > 24 {
                        self.route_history.remove(0);
                    }
                }
            }
            let tui_home_chat_switch = self
                .client
                .with_workspace(|ws| ws.active_view() == WorkspaceView::Tui)
                && matches!(
                    (self.route, self.session_subview, route, subview),
                    (
                        ShellRoute::Home,
                        _,
                        ShellRoute::Session,
                        SessionSubView::Chat
                    ) | (
                        ShellRoute::Session,
                        SessionSubView::Chat,
                        ShellRoute::Home,
                        _
                    )
                );
            if tui_home_chat_switch {
                self.route_transition.clear();
            } else {
                let kind = forced_transition.unwrap_or_else(|| {
                    match (self.route, self.session_subview, route, subview) {
                        (ShellRoute::Home, _, dst, _) if dst != ShellRoute::Login => {
                            motion::RouteTransitionKind::HomeToWorkspace
                        }
                        (src, _, ShellRoute::Home, _) if src != ShellRoute::Login => {
                            motion::RouteTransitionKind::WorkspaceToHome
                        }
                        (
                            ShellRoute::Session,
                            SessionSubView::Chat,
                            ShellRoute::Session,
                            SessionSubView::Tree | SessionSubView::Export,
                        )
                        | (
                            ShellRoute::Session,
                            SessionSubView::Chat,
                            ShellRoute::Settings
                            | ShellRoute::Insights
                            | ShellRoute::AllSessions
                            | ShellRoute::Account,
                            _,
                        )
                        | (ShellRoute::Settings, _, ShellRoute::Account, _) => {
                            motion::RouteTransitionKind::SlideForward
                        }
                        (
                            ShellRoute::Session,
                            SessionSubView::Tree | SessionSubView::Export,
                            ShellRoute::Session,
                            SessionSubView::Chat,
                        ) => motion::RouteTransitionKind::SlideBackward,
                        _ => motion::RouteTransitionKind::CrossFade,
                    }
                });
                self.route_transition.start(kind, self.last_sky_time, cx);
            }
            self.reset_account_menu();
            self.tooltip_overlay
                .update(cx, motion::DesktopTooltips::dismiss);
        }
        if self.route != route {
            if self.route == ShellRoute::Login || route == ShellRoute::Login {
                if route == ShellRoute::Login && self.route != ShellRoute::Login {
                    self.login_return_route = self.route;
                }
                self.sidebar_presence = TransitionState::default();
                let err_gen = self.error_banner_timer.generation();
                let notice_gen = self.notice_banner_timer.generation();
                self.set_banner_hovered(true, err_gen, false, cx);
                self.set_banner_focused(true, err_gen, false, cx);
                self.set_banner_hovered(false, notice_gen, false, cx);
                self.set_banner_focused(false, notice_gen, false, cx);
                self.login_view.update(cx, |view, cx| {
                    view.set_active(route == ShellRoute::Login, cx)
                });
            }
            if self.route == ShellRoute::Home {
                self.workbench.update(cx, |wb, _| wb.mark_left_home_route());
            }
            if self.route == ShellRoute::Settings {
                self.settings_view.update(cx, SettingsView::leave);
            }
            if self.route == ShellRoute::Account {
                self.account_view.update(cx, AccountView::leave);
            }
            if route == ShellRoute::Account {
                self.account_view
                    .update(cx, |view, cx| view.refresh_cstoa_quota(cx));
            }
        }
        if self.route != route || self.session_subview != subview {
            if self.route == ShellRoute::AllSessions {
                self.all_sessions_view
                    .update(cx, AllSessionsView::reset_surface);
            }
            if self.route == ShellRoute::Session {
                match self.session_subview {
                    SessionSubView::Tree => self
                        .branch_tree_view
                        .update(cx, |view, _| view.close_view()),
                    SessionSubView::Export => self.export_view.update(cx, |view, _| view.stop()),
                    SessionSubView::Chat => {}
                }
            }
            self.rename_modal = None;
            self.recent_drawer_open = false;
            self.recent_drawer_prior_focus = None;
            self.sidebar_context_menu = None;
            self.sidebar_menu_prior_focus = None;
            self.sidebar_batch_mode = false;
            self.sidebar_selected_ids.clear();
            self.session_subview_prior_focus = None;
        }
        self.route = route;
        self.session_subview = subview;
        if let Some(active_sid) = self.active_chat_session_id() {
            self.completed_unread.mark_read(&active_sid);
        }
        let show_tui = self.shows_tui() && !self.client.snapshot().channel_mode.is_web_active();
        self.tui_view
            .update(cx, |tv, cx| tv.set_surface_visible(show_tui, cx));
        cx.notify();
    }

    pub(super) fn return_to_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prior = self.session_subview_prior_focus.take();
        self.set_workspace_route_inner(
            ShellRoute::Session,
            SessionSubView::Chat,
            false,
            Some(motion::RouteTransitionKind::SlideBackward),
            cx,
        );
        if self.exit_dialog.is_some()
            || self.snapshot.channel_mode == ChannelModeDto::WebActive
            || self.update_dialog.open
            || self.missing_key_modal.is_some()
            || self.missing_voice_pack_modal.is_some()
        {
            self.restore_surface_focus(None, window, cx);
            return;
        }
        if self.return_to_view.take() == Some(WorkspaceView::Tui) {
            self.client
                .with_workspace_mut(|ws| ws.switch_view(WorkspaceView::Tui, None));
            self.tui_view
                .update(cx, |tv, cx| tv.on_enter_view(window, cx));
            return;
        }
        let wb = self.workbench.read(cx);
        let composer_focus = wb.session_composer_focus(cx);
        let target = match prior {
            Some(focus) if focus != self.root_focus => focus,
            _ => composer_focus,
        };
        target.focus(window, cx);
        let weak = cx.entity().downgrade();
        let verify_target = target.clone();
        window.on_next_frame(move |window, cx| {
            let _ = weak.update(cx, |this, cx| {
                if this.route == ShellRoute::Session
                    && this.session_subview == SessionSubView::Chat
                    && this.exit_dialog.is_none()
                    && this.snapshot.channel_mode != ChannelModeDto::WebActive
                    && !this.update_dialog.open
                    && this.missing_key_modal.is_none()
                    && this.missing_voice_pack_modal.is_none()
                    && window.focused(cx).as_ref() == Some(&verify_target)
                    && !this.root_focus.contains(&verify_target, window)
                {
                    let fallback = this.workbench.read(cx).session_composer_focus(cx);
                    fallback.focus(window, cx);
                }
            });
        });
    }

    pub(super) fn navigate_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has_active_session = self
            .client
            .with_workspace(|ws| ws.active_session_id().is_some());
        let mut target = None;
        while let Some((prev_route, prev_subview, session_id)) = self.route_history.pop() {
            if prev_route == self.route && prev_subview == self.session_subview {
                continue;
            }
            if let Some(id) = &session_id {
                if !self
                    .snapshot
                    .sessions
                    .iter()
                    .any(|session| session.id == *id)
                {
                    continue;
                }
            } else if prev_route == ShellRoute::Session && !has_active_session {
                continue;
            }
            target = Some((prev_route, prev_subview, session_id));
            break;
        }
        let fallback = if has_active_session {
            (ShellRoute::Session, SessionSubView::Chat, None)
        } else {
            (ShellRoute::Home, SessionSubView::Chat, None)
        };
        let (dest_route, dest_subview, session_id) = target.unwrap_or(fallback);
        let transition_kind = if dest_route == ShellRoute::Home {
            motion::RouteTransitionKind::WorkspaceToHome
        } else {
            motion::RouteTransitionKind::SlideBackward
        };
        self.set_workspace_route_inner(dest_route, dest_subview, false, Some(transition_kind), cx);
        if dest_route == ShellRoute::AllSessions {
            self.all_sessions_view
                .update(cx, |v, cx| v.focus(window, cx));
        } else if dest_route == ShellRoute::Settings {
            self.settings_view
                .update(cx, |sv, cx| sv.focus_on_return(true, window, cx));
        } else if dest_route == ShellRoute::Insights {
            self.insights_view
                .update(cx, |iv, cx| iv.refresh_on_return(cx));
            self.root_focus.focus(window, cx);
        } else if (dest_route == ShellRoute::Home
            || (dest_route == ShellRoute::Session && dest_subview == SessionSubView::Chat))
            && (self.return_to_view.take() == Some(WorkspaceView::Tui)
                || self
                    .client
                    .with_workspace(|ws| ws.active_view() == WorkspaceView::Tui))
        {
            self.client
                .with_workspace_mut(|ws| ws.switch_view(WorkspaceView::Tui, None));
            self.tui_view
                .update(cx, |tv, cx| tv.on_enter_view(window, cx));
        } else {
            self.root_focus.focus(window, cx);
        }
        if let Some(id) = session_id {
            self.initialize_session_subview(dest_subview, id, false, window, cx);
        }
    }

    pub(in crate::shell) fn open_session_tree(
        &mut self,
        sid: String,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prior = window
            .focused(cx)
            .filter(|focus| focus != &self.root_focus)
            .or_else(|| Some(self.workbench.read(cx).session_composer_focus(cx)));
        self.set_workspace_route(ShellRoute::Session, SessionSubView::Tree, cx);
        self.session_subview_prior_focus = prior;
        self.initialize_session_subview(SessionSubView::Tree, sid, from_keyboard, window, cx);
    }

    pub(super) fn open_session_export(
        &mut self,
        sid: String,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prior = window
            .focused(cx)
            .filter(|focus| focus != &self.root_focus)
            .or_else(|| Some(self.workbench.read(cx).session_composer_focus(cx)));
        self.set_workspace_route(ShellRoute::Session, SessionSubView::Export, cx);
        self.session_subview_prior_focus = prior;
        self.initialize_session_subview(SessionSubView::Export, sid, from_keyboard, window, cx);
    }

    pub(super) fn initialize_session_subview(
        &mut self,
        subview: SessionSubView,
        sid: String,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(subview, SessionSubView::Tree | SessionSubView::Export)
            && self.session_subview_prior_focus.is_none()
        {
            self.session_subview_prior_focus =
                Some(self.workbench.read(cx).session_composer_focus(cx));
        }
        match subview {
            SessionSubView::Tree => self.branch_tree_view.update(cx, |view, cx| {
                view.set_session_id(sid, window, cx);
                if from_keyboard {
                    view.focus_from_keyboard(window, cx);
                } else {
                    view.focus(window, cx);
                }
            }),
            SessionSubView::Export => self.export_view.update(cx, |view, cx| {
                view.set_session_id(sid, cx);
                if from_keyboard {
                    view.focus_from_keyboard(window, cx);
                } else {
                    view.focus(window, cx);
                }
            }),
            SessionSubView::Chat => {}
        }
    }

    pub(in crate::shell) fn open_settings_route(
        &mut self,
        category: Option<SettingsCategory>,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_route(ShellRoute::Settings, cx);
        self.settings_view.update(cx, |sv, cx| {
            if let Some(cat) = category {
                sv.set_category(cat, cx);
            }
            sv.focus_on_enter(from_keyboard, window, cx);
        });
        cx.notify();
    }

    pub(super) fn activate_session_by_id(&mut self, session_id: String, cx: &mut Context<Self>) {
        self.activate_session_by_id_with_transition(session_id, None, cx);
    }

    pub(super) fn activate_first_turn_session_by_id(
        &mut self,
        session_id: String,
        cx: &mut Context<Self>,
    ) {
        let forced =
            (self.route == ShellRoute::Home).then_some(motion::RouteTransitionKind::HomeFirstTurn);
        self.activate_session_by_id_with_transition(session_id, forced, cx);
    }

    fn activate_session_by_id_with_transition(
        &mut self,
        session_id: String,
        forced_transition: Option<motion::RouteTransitionKind>,
        cx: &mut Context<Self>,
    ) {
        #[cfg(feature = "test-support")]
        crate::ux_probe::mark_input("session_switch");
        self.completed_unread.mark_read(&session_id);
        self.set_workspace_route_inner(
            ShellRoute::Session,
            SessionSubView::Chat,
            true,
            forced_transition,
            cx,
        );
        self.recent_drawer_open = false;
        self.recent_drawer_prior_focus = None;
        self.sidebar_context_menu = None;
        let activation = self.client.begin_activate_session(Some(session_id.clone()));
        cx.spawn(async move |weak, cx| {
            if let Err(err) = activation.await {
                let _ = weak.update(cx, |this, cx| {
                    if this
                        .client
                        .with_workspace(|ws| ws.active_session_id() == Some(session_id.as_str()))
                    {
                        this.show_workspace_error(err.to_string(), cx);
                    }
                });
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn focus_active_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shows_tui() {
            self.tui_view
                .update(cx, |tv, cx| tv.on_enter_view(window, cx));
        } else {
            self.root_focus.focus(window, cx);
        }
    }

    pub(super) fn return_after_credentials_saved(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(target_opt) = self.pending_return_session_id.take() {
            match target_opt {
                Some(sid) => {
                    // Return to original session WITHOUT auto-resending!
                    self.activate_session_by_id(sid, cx);
                    self.focus_active_workspace(window, cx);
                }
                None => {
                    self.set_route(ShellRoute::Home, cx);
                    self.focus_active_workspace(window, cx);
                    cx.notify();
                }
            }
        }
    }
}
