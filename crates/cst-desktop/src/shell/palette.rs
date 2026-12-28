use super::*;

impl AppShell {
    pub fn toggle_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_palette(PaletteMode::Commands, window, cx);
    }

    pub fn toggle_quick_open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_palette(PaletteMode::QuickOpen, window, cx);
    }

    pub fn toggle_palette(
        &mut self,
        mode: PaletteMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route == ShellRoute::Login {
            return;
        }
        if let Some(palette_ent) = self.command_palette.clone() {
            if palette_ent.read(cx).mode() == mode {
                self.command_palette = None;
                self.command_palette_sub = None;
                self.restore_surface_focus(palette_ent.read(cx).prior_focus(), window, cx);
                cx.notify();
                return;
            }
            palette_ent.update(cx, |m, cx| m.switch_mode(mode, window, cx));
            if mode == PaletteMode::QuickOpen {
                self.refresh_recent_exports(cx);
            }
            cx.notify();
            return;
        }
        if self.blocks_workspace_shortcuts(cx) {
            return;
        }
        #[cfg(feature = "test-support")]
        crate::ux_probe::mark_input("command_palette");
        let prior = window.focused(cx);
        let sessions = self.snapshot.sessions.as_ref().clone();
        let active_session_id = self
            .client
            .with_workspace(|ws| ws.active_session_id().map(str::to_owned));
        let has_active_session = self.route == ShellRoute::Session && active_session_id.is_some();
        let cached_exports = self.recent_exports_cache.clone();
        let modal = cx.new(|cx| {
            CommandPaletteModal::new(
                mode,
                sessions,
                active_session_id,
                has_active_session,
                cached_exports,
                prior,
                window,
                cx,
            )
        });
        let sub = cx.subscribe_in(&modal, window, Self::on_command_palette_event);
        self.command_palette = Some(modal);
        self.command_palette_sub = Some(sub);
        if mode == PaletteMode::QuickOpen {
            self.refresh_recent_exports(cx);
        }
        cx.notify();
    }

    pub(super) fn refresh_recent_exports(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        self.recent_exports_task = Some(cx.spawn(async move |weak, cx| {
            let res = client.list_recent_exports(20).await;
            let _ = weak.update(cx, |this, cx| {
                this.recent_exports_task = None;
                if let Ok(list) = res {
                    this.recent_exports_cache = list.clone();
                    if let Some(ref cp) = this.command_palette {
                        cp.update(cx, |m, cx| m.set_recent_exports(list, cx));
                    }
                }
            });
        }));
    }

    fn on_command_palette_event(
        &mut self,
        palette_ent: &Entity<CommandPaletteModal>,
        event: &CommandPaletteEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.command_palette.as_ref() != Some(palette_ent)
            || self.exit_dialog.is_some()
            || self.update_dialog.open
            || self.missing_key_modal.is_some()
            || self.missing_voice_pack_modal.is_some()
            || self.title_failure_modal.is_some()
            || self.web_switch_confirm.is_some()
            || self.snapshot.channel_mode == ChannelModeDto::WebActive
        {
            return;
        }
        self.command_palette = None;
        self.command_palette_sub = None;
        self.restore_surface_focus(palette_ent.read(cx).prior_focus(), window, cx);
        if let CommandPaletteEvent::Execute(target) = event {
            self.execute_palette_target(target.clone(), window, cx);
        }
        cx.notify();
    }

    fn execute_palette_target(
        &mut self,
        target: PaletteCommandTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active_sid = self
            .client
            .with_workspace(|ws| ws.active_session_id().map(str::to_owned));
        match target {
            PaletteCommandTarget::SlashExport => {
                if let Some(sid) = active_sid {
                    self.open_session_export(sid, true, window, cx);
                } else {
                    self.show_top_notice("请先进入一个会话后再执行导出。", cx);
                }
            }
            PaletteCommandTarget::SlashTree => {
                if let Some(sid) = active_sid {
                    self.open_session_tree(sid, true, window, cx);
                } else {
                    self.show_top_notice("请先进入一个会话后再查看分支树。", cx);
                }
            }
            PaletteCommandTarget::SlashCompact => {
                if let Some(sid) = active_sid {
                    let client = self.client.clone();
                    cx.spawn(async move |weak, cx| {
                        let res = client.compact_session(sid, None).await;
                        let _ = weak.update(cx, |this, cx| match res {
                            Ok(_) => this.show_top_notice("会话上下文已完成压缩。", cx),
                            Err(e) => this.show_workspace_error(e.to_string(), cx),
                        });
                    })
                    .detach();
                } else {
                    self.show_top_notice("请先进入一个会话后再压缩上下文。", cx);
                }
            }
            PaletteCommandTarget::SlashFork => {
                if let Some(sid) = active_sid {
                    let Some(sess) = self.snapshot.loaded_sessions.get(&sid) else {
                        return;
                    };
                    if sess.running {
                        self.show_top_notice("请等待当前回复完成后再分支会话。", cx);
                        return;
                    }
                    if let Some(eid) =
                        crate::workbench::message_list::latest_forkable_entry_id(sess)
                    {
                        let client = self.client.clone();
                        cx.spawn_in(window, async move |weak, cx| {
                            let res = client.fork_session(sid, eid).await;
                            let _ = client.refresh_globals().await;
                            let _ = weak.update_in(cx, |this, window, cx| match res {
                                Ok(new_sid) if !new_sid.is_empty() => {
                                    let route_changed = this.route != ShellRoute::Session
                                        || this.session_subview != SessionSubView::Chat;
                                    this.activate_session_by_id(new_sid, cx);
                                    if route_changed {
                                        this.root_focus.focus(window, cx);
                                    }
                                    this.show_top_notice("已从当前节点分支新会话", cx);
                                }
                                Ok(_) => {}
                                Err(e) => this.show_workspace_error(e.to_string(), cx),
                            });
                        })
                        .detach();
                    } else {
                        self.show_top_notice("当前会话尚无可用于分支的已完成回复。", cx);
                    }
                } else {
                    self.show_top_notice("请先进入一个会话后再分支新会话。", cx);
                }
            }
            PaletteCommandTarget::AiRenameSession => {
                if let Some(sid) = active_sid {
                    self.trigger_ai_rename_sessions(vec![sid], window, cx);
                } else {
                    self.show_top_notice("请先进入一个会话后再执行 AI 重命名。", cx);
                }
            }
            PaletteCommandTarget::OpenSession(sid) => {
                let route_changed = self.route != ShellRoute::Session
                    || self.session_subview != SessionSubView::Chat;
                let session_changed = active_sid.as_deref() != Some(sid.as_str());
                self.activate_session_by_id(sid, cx);
                if self.shows_tui() {
                    self.tui_view.update(cx, |tv, cx| tv.focus(window, cx));
                } else if route_changed || session_changed {
                    self.root_focus.focus(window, cx);
                }
            }
            PaletteCommandTarget::OpenExport(export_id) => {
                let client = self.client.clone();
                cx.spawn(async move |weak, cx| {
                    let res = client.open_export_directory(export_id).await;
                    let _ = weak.update(cx, |this, cx| {
                        if let Err(err) = res {
                            this.show_workspace_error(err.to_string(), cx);
                        }
                    });
                })
                .detach();
            }
            PaletteCommandTarget::NewSession => {
                let route_changed = self.route != ShellRoute::Home;
                self.set_route(ShellRoute::Home, cx);
                self.sidebar_batch_mode = false;
                self.sidebar_selected_ids.clear();
                if self.shows_tui() {
                    self.tui_view.update(cx, |tv, cx| tv.focus(window, cx));
                } else if route_changed {
                    self.root_focus.focus(window, cx);
                }
                let c = self.client.clone();
                cx.background_executor()
                    .spawn(async move {
                        let _ = c.activate_session(None).await;
                    })
                    .detach();
                cx.notify();
            }
            PaletteCommandTarget::OpenInsights => {
                self.sidebar_batch_mode = false;
                self.sidebar_selected_ids.clear();
                let session_target = (self.route == ShellRoute::Session)
                    .then_some(active_sid)
                    .flatten();
                self.set_route(ShellRoute::Insights, cx);
                if let Some(sid) = session_target {
                    self.insights_view
                        .update(cx, |view, cx| view.open_for_session(Some(sid), cx));
                } else {
                    self.insights_view
                        .update(cx, |view, cx| view.open_overview(cx));
                }
            }
            PaletteCommandTarget::OpenAllSessions => {
                self.sidebar_batch_mode = false;
                self.sidebar_selected_ids.clear();
                self.set_route(ShellRoute::AllSessions, cx);
                self.all_sessions_view
                    .update(cx, |view, cx| view.focus_from_keyboard(window, cx));
            }
            PaletteCommandTarget::ToggleSidebar => {
                self.toggle_sidebar(window, cx);
            }
            PaletteCommandTarget::OpenSettings => {
                self.open_settings_route(None, true, window, cx);
            }
            PaletteCommandTarget::OpenWeb => {
                self.trigger_open_web(false, false, window, cx);
            }
        }
    }
}
