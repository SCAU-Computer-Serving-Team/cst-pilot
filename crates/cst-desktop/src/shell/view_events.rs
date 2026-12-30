use super::*;

impl AppShell {
    pub(super) fn on_workbench_event(
        &mut self,
        _wb: &Entity<WorkbenchView>,
        event: &WorkbenchEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            WorkbenchEvent::ActivatedSession {
                session_id,
                from_home_submit,
            } => {
                let route_changed = self.route != ShellRoute::Session
                    || self.session_subview != SessionSubView::Chat;
                if *from_home_submit && self.route == ShellRoute::Home {
                    self.activate_first_turn_session_by_id(session_id.clone(), cx);
                } else {
                    self.activate_session_by_id(session_id.clone(), cx);
                }
                if route_changed {
                    self.root_focus.focus(window, cx);
                }
            }
            WorkbenchEvent::MissingCredentials { provider } => {
                let active_sid = self
                    .client
                    .with_workspace(|ws| ws.active_session_id().map(str::to_owned));
                if self.missing_key_modal.is_none() {
                    self.missing_key_modal = Some(MissingKeyModalState {
                        provider_label: Some(provider.clone()),
                        return_session_id: active_sid,
                        prior_focus: window.focused(cx),
                    });
                    self.focus_missing_key(window, cx);
                    cx.notify();
                }
            }
            WorkbenchEvent::OpenSlashRoute {
                target,
                from_keyboard,
            } => {
                let active_sid = self
                    .client
                    .with_workspace(|ws| ws.active_session_id().map(str::to_owned));
                match target {
                    SlashNavigationTarget::Tree => {
                        if let Some(sid) = active_sid {
                            self.open_session_tree(sid, *from_keyboard, window, cx);
                        }
                    }
                    SlashNavigationTarget::Export => {
                        if let Some(sid) = active_sid {
                            self.open_session_export(sid, *from_keyboard, window, cx);
                        }
                    }
                    SlashNavigationTarget::ForkLatest => {}
                    SlashNavigationTarget::OpenPwshShell => {
                        let client = self.client.clone();
                        cx.spawn(async move |weak, cx| match client.open_pwsh_shell().await {
                            Ok(launched) => {
                                let priv_label = if launched.elevated {
                                    "管理员"
                                } else {
                                    "普通权限"
                                };
                                let _ = weak.update(cx, |this, cx| {
                                    this.show_top_notice(
                                        format!("已打开内置 Pwsh 7 终端（{priv_label}）。"),
                                        cx,
                                    );
                                });
                            }
                            Err(err) => {
                                let _ = weak.update(cx, |this, cx| {
                                    this.show_workspace_error(err.to_string(), cx);
                                });
                            }
                        })
                        .detach();
                    }
                }
            }
            WorkbenchEvent::OpenAccountPage => {
                self.set_route(ShellRoute::Account, cx);
                cx.notify();
            }
            WorkbenchEvent::OpenSessionInsights(sid) => {
                self.set_route(ShellRoute::Insights, cx);
                let sid_clone = sid.clone();
                self.insights_view
                    .update(cx, |iv, cx| iv.open_for_session(sid_clone, cx));
                cx.notify();
            }
            WorkbenchEvent::CancelBranchSummary(sid) => {
                self.branch_summarizing_sessions.remove(sid);
                let summarizing = self.branch_summarizing_sessions.clone();
                self.workbench.update(cx, |wb, cx| {
                    wb.set_branch_summarizing_sessions(&summarizing, cx)
                });
                let c = self.client.clone();
                let s = sid.clone();
                cx.spawn(async move |_, _| {
                    let _ = c.abort_session(s).await;
                })
                .detach();
                cx.notify();
            }
            WorkbenchEvent::VoicePackNotInstalled => {
                if self.missing_voice_pack_modal.is_none() {
                    self.missing_voice_pack_modal = Some(MissingVoicePackModalState {
                        prior_focus: window.focused(cx),
                    });
                    self.focus_missing_voice_pack(window, cx);
                    cx.notify();
                }
            }
            WorkbenchEvent::LightboxChanged => {
                cx.notify();
            }
            WorkbenchEvent::WorkspaceError(msg) => {
                self.show_workspace_error(msg.clone(), cx);
            }
            WorkbenchEvent::TopNotice(msg) => {
                self.show_top_notice(msg.clone(), cx);
            }
        }
    }

    pub(super) fn on_all_sessions_event(
        &mut self,
        _av: &Entity<AllSessionsView>,
        event: &AllSessionsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            AllSessionsEvent::NavigateBack => {
                self.navigate_back(window, cx);
            }
            AllSessionsEvent::NewSession => {
                self.handle_new_session_shortcut(window, cx);
            }
            AllSessionsEvent::OpenSession(sid) => {
                self.activate_session_by_id(sid.clone(), cx);
                self.focus_active_workspace(window, cx);
            }
            AllSessionsEvent::SessionDeleted(sid) => {
                if self
                    .client
                    .with_workspace(|ws| ws.active_session_id() == Some(sid.as_str()))
                {
                    if self.route == ShellRoute::Session {
                        self.set_route(ShellRoute::Home, cx);
                        self.root_focus.focus(window, cx);
                    }
                    let client = self.client.clone();
                    let sid = sid.clone();
                    cx.spawn(async move |_, _| {
                        if client.with_workspace(|ws| ws.active_session_id() == Some(sid.as_str()))
                        {
                            let _ = client.activate_session(None).await;
                        }
                    })
                    .detach();
                }
            }
            AllSessionsEvent::SessionRenamed(sid) => {
                self.clear_ai_rename_optimistic_override(sid);
                cx.notify();
            }
            AllSessionsEvent::AiRenameSessions(ids) => {
                self.trigger_ai_rename_sessions(ids.clone(), window, cx);
            }
            AllSessionsEvent::Notice(msg) => {
                self.show_top_notice(msg.clone(), cx);
            }
            AllSessionsEvent::ErrorMessage(msg) => {
                self.show_workspace_error(msg.clone(), cx);
            }
        }
    }

    pub(super) fn on_tui_view_event(
        &mut self,
        _tv: &Entity<TuiView>,
        event: &TuiViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TuiViewEvent::SwitchToGui => {
                self.switch_workspace_view(WorkspaceView::Gui, window, cx);
            }
            TuiViewEvent::OpenWeb => {
                self.trigger_open_web(false, false, window, cx);
            }
            TuiViewEvent::NavigateTree => {
                let sid = self
                    .client
                    .with_workspace(|ws| ws.active_session_id().map(str::to_owned));
                if let Some(id) = sid {
                    self.return_to_view = Some(WorkspaceView::Tui);
                    self.set_workspace_route(ShellRoute::Session, SessionSubView::Tree, cx);
                    self.initialize_session_subview(SessionSubView::Tree, id, true, window, cx);
                } else {
                    self.show_workspace_error("当前无活动会话可查看分支树。", cx);
                }
            }
            TuiViewEvent::NavigateExport => {
                let sid = self
                    .client
                    .with_workspace(|ws| ws.active_session_id().map(str::to_owned));
                if let Some(id) = sid {
                    self.return_to_view = Some(WorkspaceView::Tui);
                    self.set_workspace_route(ShellRoute::Session, SessionSubView::Export, cx);
                    self.initialize_session_subview(SessionSubView::Export, id, true, window, cx);
                } else {
                    self.show_workspace_error("当前无活动会话可导出。", cx);
                }
            }
            TuiViewEvent::NavigateScopedModels => {
                self.return_to_view = Some(WorkspaceView::Tui);
                self.settings_view.update(cx, |sv, cx| {
                    sv.set_category(SettingsCategory::Preferences, cx)
                });
                self.set_route(ShellRoute::Settings, cx);
            }
            TuiViewEvent::NavigateLogin(provider) => {
                self.return_to_view = Some(WorkspaceView::Tui);
                self.set_route(ShellRoute::Login, cx);
                if let Some(provider) = provider {
                    self.login_view
                        .update(cx, |view, cx| view.open_provider(provider, window, cx));
                }
                self.focus_primary_input(window, cx);
            }
            TuiViewEvent::SessionActivated(maybe_sid) => {
                if self.shows_tui()
                    && self
                        .client
                        .with_workspace(|ws| ws.active_session_id() == maybe_sid.as_deref())
                {
                    let route = if maybe_sid.is_some() {
                        ShellRoute::Session
                    } else {
                        ShellRoute::Home
                    };
                    self.set_workspace_route(route, SessionSubView::Chat, cx);
                    self.tui_view.update(cx, |tv, cx| tv.focus(window, cx));
                }
            }
            TuiViewEvent::TopNotice(msg) => {
                self.show_top_notice(msg.clone(), cx);
            }
            TuiViewEvent::TopError(msg) => {
                self.show_workspace_error(msg.clone(), cx);
            }
        }
        cx.notify();
    }

    pub(super) fn on_branch_tree_event(
        &mut self,
        _tv: &Entity<BranchTreeView>,
        event: &BranchTreeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            BranchTreeEvent::BackToChat => {
                if self.route == ShellRoute::Session && self.session_subview == SessionSubView::Tree
                {
                    self.return_to_chat(window, cx);
                }
            }
            BranchTreeEvent::SwitchToForkedSession(sid) => {
                self.activate_session_by_id(sid.clone(), cx);
                self.root_focus.focus(window, cx);
            }
            BranchTreeEvent::PrefillComposer { session_id, text } => {
                if self.route == ShellRoute::Session
                    && self.session_subview == SessionSubView::Chat
                    && self
                        .client
                        .with_workspace(|ws| ws.active_session_id() == Some(session_id.as_str()))
                {
                    self.workbench
                        .update(cx, |wb, cx| wb.prefill_session_composer(text, window, cx));
                }
            }
            BranchTreeEvent::SummarizingStarted { session_id } => {
                self.branch_summarizing_sessions.insert(session_id.clone());
                let summarizing = self.branch_summarizing_sessions.clone();
                self.workbench.update(cx, |wb, cx| {
                    wb.set_branch_summarizing_sessions(&summarizing, cx)
                });
                self.return_to_chat(window, cx);
            }
            BranchTreeEvent::SummarizingFinished { session_id } => {
                self.branch_summarizing_sessions.remove(session_id);
                let summarizing = self.branch_summarizing_sessions.clone();
                self.workbench.update(cx, |wb, cx| {
                    wb.set_branch_summarizing_sessions(&summarizing, cx)
                });
                cx.notify();
            }
            BranchTreeEvent::Notice(msg) => {
                self.show_top_notice(msg.clone(), cx);
            }
            BranchTreeEvent::ErrorMessage(msg) => {
                self.show_workspace_error(msg.clone(), cx);
            }
        }
    }

    pub(super) fn on_export_view_event(
        &mut self,
        _ev: &Entity<ExportView>,
        event: &ExportViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ExportViewEvent::BackToChat => self.return_to_chat(window, cx),
            ExportViewEvent::ExportCompleted => {
                self.recent_exports_cache.clear();
                self.refresh_recent_exports(cx);
            }
            ExportViewEvent::Notice(msg) => {
                self.show_top_notice(msg.clone(), cx);
            }
            ExportViewEvent::ErrorMessage(msg) => {
                self.show_workspace_error(msg.clone(), cx);
            }
        }
    }

    pub(super) fn on_settings_view_event(
        &mut self,
        _sv: &Entity<SettingsView>,
        event: &SettingsViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route != ShellRoute::Settings {
            return;
        }
        match event {
            SettingsViewEvent::NavigateBack => {
                self.navigate_back(window, cx);
            }
            SettingsViewEvent::ThemeChanged(theme) => {
                self.set_theme_preference(*theme, window, cx);
            }
            SettingsViewEvent::OpenUpdateDialog => {
                self.open_update_dialog(window, cx);
            }
            SettingsViewEvent::CancelUpdate => {
                self.trigger_update_cancel(cx);
            }
            SettingsViewEvent::OpenLoginOrAccount { signed_in } => {
                self.set_route(
                    if *signed_in {
                        ShellRoute::Account
                    } else {
                        ShellRoute::Login
                    },
                    cx,
                );
                cx.notify();
            }
            SettingsViewEvent::CredentialsSaved => {
                self.return_after_credentials_saved(window, cx);
            }
            SettingsViewEvent::Notice(msg) => {
                self.show_top_notice(msg.clone(), cx);
            }
            SettingsViewEvent::ErrorMessage(msg) => {
                self.show_workspace_error(msg.clone(), cx);
            }
        }
    }

    pub(super) fn on_login_view_event(
        &mut self,
        _lv: &Entity<LoginView>,
        event: &LoginViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route != ShellRoute::Login {
            return;
        }
        match event {
            LoginViewEvent::NavigateToAccount => {
                self.set_route(ShellRoute::Account, cx);
                cx.notify();
            }
            LoginViewEvent::NavigateToCustomGatewaySettings => {
                let prev = (ShellRoute::Login, SessionSubView::Chat, None);
                if self.route_history.last() != Some(&prev) {
                    self.route_history.push(prev);
                    if self.route_history.len() > 24 {
                        self.route_history.remove(0);
                    }
                }
                self.set_route(ShellRoute::Settings, cx);
                self.settings_view
                    .update(cx, |sv, cx| sv.open_custom_gateway_creator(window, cx));
                cx.notify();
            }
            LoginViewEvent::CredentialsSavedReturn => {
                if self.pending_return_session_id.is_some() {
                    self.return_after_credentials_saved(window, cx);
                } else if self.return_to_view.take() == Some(WorkspaceView::Tui) {
                    let route = self.login_return_route;
                    self.set_workspace_route(route, SessionSubView::Chat, cx);
                    self.tui_view
                        .update(cx, |tv, cx| tv.on_enter_view(window, cx));
                } else {
                    self.set_route(ShellRoute::Home, cx);
                    self.root_focus.focus(window, cx);
                    cx.notify();
                }
            }
            LoginViewEvent::ErrorMessage(msg) => {
                self.show_workspace_error(msg.clone(), cx);
            }
        }
    }

    pub(super) fn on_account_view_event(
        &mut self,
        _av: &Entity<AccountView>,
        event: &AccountViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route != ShellRoute::Account {
            return;
        }
        match event {
            AccountViewEvent::NavigateBack => {
                self.navigate_back(window, cx);
            }
            AccountViewEvent::OpenLoginTab(tab) => {
                let target_tab = *tab;
                self.login_view
                    .update(cx, |lv, cx| lv.open_tab_without_slide(target_tab, cx));
                self.set_route(ShellRoute::Login, cx);
                cx.notify();
            }
            AccountViewEvent::LoggedOutCstoa => {
                self.show_top_notice("已退出 计维CSTOA 登录，其余提供商凭据保持不变。", cx);
                self.set_route(ShellRoute::Login, cx);
                cx.notify();
            }
            AccountViewEvent::ErrorMessage(msg) => {
                self.show_workspace_error(msg.clone(), cx);
            }
        }
    }

    pub(super) fn on_insights_view_event(
        &mut self,
        _iv: &Entity<InsightsView>,
        event: &InsightsViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InsightsViewEvent::OpenSessionChat(sid) => {
                self.activate_session_by_id(sid.clone(), cx);
                self.focus_active_workspace(window, cx);
            }
        }
    }
}
