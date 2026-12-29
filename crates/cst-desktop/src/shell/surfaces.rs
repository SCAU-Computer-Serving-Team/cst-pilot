use super::*;

impl AppShell {
    pub(super) fn close_recent_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.recent_drawer_open = false;
        let prior = self.recent_drawer_prior_focus.take();
        self.restore_surface_focus(prior, window, cx);
        cx.notify();
    }

    pub(super) fn close_topbar_session_more(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.topbar_session_more_open = false;
        self.topbar_session_more_kbd_active = false;
        let prior = self.topbar_session_more_prior_focus.take();
        self.restore_surface_focus(prior, window, cx);
        cx.notify();
    }

    pub(super) fn reset_account_menu(&mut self) {
        self.account_menu_open = false;
        self.account_menu_kbd_active = false;
        self.account_menu_prior_focus = None;
        self.account_presence = TransitionState::default();
    }

    pub(super) fn toggle_account_menu(
        &mut self,
        from_settings: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.account_menu_open {
            self.close_account_menu(window, cx);
        } else if !self.blocks_transient_surfaces(cx) {
            let trigger = match (self.sidebar_collapsed, from_settings) {
                (true, true) => &self.topbar_settings_focus,
                (true, false) => &self.topbar_account_focus,
                (false, true) => &self.sidebar_settings_focus,
                (false, false) => &self.sidebar_account_focus,
            };
            self.account_menu_prior_focus = Some(trigger.clone());
            trigger.focus(window, cx);
            self.account_menu_open = true;
            self.account_menu_idx = 0;
            self.account_menu_kbd_active = false;
            self.account_menu_last_pointer = Some(window.mouse_position());
            self.tooltip_overlay
                .update(cx, motion::DesktopTooltips::dismiss);
            cx.notify();
        }
    }

    pub(super) fn close_account_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.account_menu_open = false;
        self.account_menu_kbd_active = false;
        let prior = self.account_menu_prior_focus.take();
        self.restore_surface_focus(prior, window, cx);
        cx.notify();
    }

    pub(super) fn blocks_workspace_shortcuts(&self, cx: &App) -> bool {
        self.account_menu_open || self.blocks_transient_surfaces(cx)
    }

    pub(super) fn blocks_transient_surfaces(&self, cx: &App) -> bool {
        self.shutting_down
            || self.exit_dialog.is_some()
            || self.update_dialog.open
            || self.missing_key_modal.is_some()
            || self.missing_voice_pack_modal.is_some()
            || self.title_failure_modal.is_some()
            || self.sidebar_batch_delete_confirm.is_some()
            || self.web_switch_confirm.is_some()
            || self.command_palette.is_some()
            || self.rename_modal.is_some()
            || (self.route == ShellRoute::AllSessions
                && self.all_sessions_view.read(cx).has_rename_modal())
            || (self.route == ShellRoute::Session
                && self.session_subview == SessionSubView::Tree
                && self.branch_tree_view.read(cx).has_summary_modal())
            || (self.route == ShellRoute::Login && self.login_view.read(cx).has_dropdown())
            || (self.route == ShellRoute::Settings && self.settings_view.read(cx).has_dropdown(cx))
            || (self.route == ShellRoute::Account
                && self.account_view.read(cx).blocks_workspace_shortcuts())
            || self.snapshot.channel_mode == ChannelModeDto::WebActive
    }

    pub(super) fn restore_surface_focus(
        &self,
        prior: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keep = |trap: &FocusHandle, default: &FocusHandle| {
            prior
                .as_ref()
                .filter(|focus| trap.contains(focus, window))
                .unwrap_or(default)
                .clone()
        };
        let focus = if self.exit_dialog.is_some() {
            keep(&self.exit_trap_focus, &self.exit_cancel_focus)
        } else if self.snapshot.channel_mode == ChannelModeDto::WebActive {
            keep(&self.web_lock_trap_focus, &self.web_lock_switch_focus)
        } else if self.web_switch_confirm.is_some() {
            keep(&self.web_switch_trap_focus, &self.web_switch_cancel_focus)
        } else if self.update_dialog.open {
            if self.update_handoff_active() {
                self.update_trap_focus.clone()
            } else {
                keep(&self.update_trap_focus, &self.update_dismiss_focus)
            }
        } else if self.missing_key_modal.is_some() {
            keep(&self.missing_key_trap_focus, &self.missing_key_cancel_focus)
        } else if self.missing_voice_pack_modal.is_some() {
            keep(
                &self.missing_voice_pack_trap_focus,
                &self.missing_voice_pack_cancel_focus,
            )
        } else if self.title_failure_modal.is_some() {
            keep(&self.title_failure_trap_focus, &self.title_failure_ok_focus)
        } else if self.sidebar_batch_delete_confirm.is_some() {
            keep(
                &self.sidebar_batch_delete_trap_focus,
                &self.sidebar_batch_delete_cancel_focus,
            )
        } else if let Some(ref rm) = self.rename_modal {
            keep(&self.rename_trap_focus, &rm.input.read(cx).focus_handle(cx))
        } else if let Some(ref cp) = self.command_palette {
            cp.read(cx).query_input().read(cx).focus_handle(cx)
        } else {
            prior
                .filter(|focus| self.root_focus.contains(focus, window))
                .unwrap_or_else(|| self.root_focus.clone())
        };
        focus.focus(window, cx);
    }

    pub(super) fn focus_missing_key(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exit_dialog.is_none()
            && !self.update_dialog.open
            && self.snapshot.channel_mode != ChannelModeDto::WebActive
            && self.web_switch_confirm.is_none()
        {
            self.missing_key_cancel_focus.focus(window, cx);
        }
    }

    pub(super) fn focus_missing_voice_pack(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exit_dialog.is_none()
            && !self.update_dialog.open
            && self.snapshot.channel_mode != ChannelModeDto::WebActive
            && self.web_switch_confirm.is_none()
            && self.missing_key_modal.is_none()
        {
            self.missing_voice_pack_cancel_focus.focus(window, cx);
        }
    }

    pub(super) fn focus_title_failure(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exit_dialog.is_none()
            && !self.update_dialog.open
            && self.snapshot.channel_mode != ChannelModeDto::WebActive
            && self.web_switch_confirm.is_none()
            && self.missing_key_modal.is_none()
            && self.missing_voice_pack_modal.is_none()
        {
            self.title_failure_ok_focus.focus(window, cx);
        }
    }

    pub(super) fn show_title_failure_modal(
        &mut self,
        modal: TitleFailureModalState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(existing) = self.title_failure_modal.as_mut() {
            existing.merge_from(modal);
        } else {
            self.title_failure_modal = Some(modal);
        }
        self.focus_title_failure(window, cx);
        cx.notify();
    }
    pub(super) fn dismiss_sidebar_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.sidebar_context_menu.take().is_none() {
            return false;
        }
        self.sidebar_menu_kbd_active = false;
        let prior = self
            .sidebar_menu_prior_focus
            .take()
            .or_else(|| Some(self.sidebar_collapse_focus.clone()));
        self.restore_surface_focus(prior, window, cx);
        cx.notify();
        true
    }

    pub(super) fn close_sidebar_rename(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(modal) = self.rename_modal.take() else {
            return false;
        };
        self.restore_surface_focus(modal.prior_focus, window, cx);
        cx.notify();
        true
    }

    pub(super) fn submit_sidebar_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = &self.rename_modal else {
            return;
        };
        if crate::sessions::input_is_composing(&modal.input, window, cx) {
            return;
        }
        let target = modal.session_id.clone();
        let title = modal.input.read(cx).value().trim().to_owned();
        if self
            .all_sessions_view
            .update(cx, |view, cx| view.rename_session(target, title, cx))
        {
            self.close_sidebar_rename(window, cx);
        }
    }

    pub(super) fn set_sidebar_collapsed(
        &mut self,
        collapsed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if collapsed == self.sidebar_collapsed {
            return;
        }
        self.sidebar_collapsed = collapsed;
        self.reset_account_menu();
        self.tooltip_overlay
            .update(cx, motion::DesktopTooltips::dismiss);
        let focus_disappears = if collapsed {
            let search_focus = self.sidebar_search_input.read(cx).focus_handle(cx);
            self.sidebar_collapse_focus.is_focused(window)
                || self.sidebar_account_focus.is_focused(window)
                || self.sidebar_settings_focus.is_focused(window)
                || search_focus.contains_focused(window, cx)
                || self.sidebar_menu_focus.contains_focused(window, cx)
        } else {
            self.topbar_expand_focus.is_focused(window)
                || self.topbar_recent_focus.is_focused(window)
                || self.topbar_session_more_focus.is_focused(window)
                || self.topbar_account_focus.is_focused(window)
                || self.topbar_settings_focus.is_focused(window)
        };
        self.recent_drawer_open = false;
        self.recent_drawer_prior_focus = None;
        self.topbar_session_more_open = false;
        self.topbar_session_more_prior_focus = None;
        self.sidebar_context_menu = None;
        self.sidebar_menu_prior_focus = None;
        self.sidebar_batch_mode = false;
        self.sidebar_selected_ids.clear();
        if focus_disappears && self.route != ShellRoute::Login {
            self.sidebar_toggle_focus().focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn sidebar_toggle_focus(&self) -> &FocusHandle {
        if self.sidebar_collapsed {
            &self.topbar_expand_focus
        } else {
            &self.sidebar_collapse_focus
        }
    }

    pub fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(feature = "test-support")]
        crate::ux_probe::mark_input("toggle_sidebar");
        let next_collapsed = !self.sidebar_collapsed;
        self.auto_collapsed_narrow = false;
        self.set_sidebar_collapsed(next_collapsed, window, cx);
        if self.route != ShellRoute::Login {
            self.sidebar_toggle_focus().focus(window, cx);
        }

        // Serialize writes to the same setting. Coalesce intervening clicks while
        // a PATCH is outstanding, and keep the newest local choice on screen.
        self.sidebar_pending_save = Some(next_collapsed);
        if self.sidebar_save_task.is_some() {
            return;
        }
        let client = self.client.clone();
        self.sidebar_save_task = Some(cx.spawn(async move |weak, cx| {
            loop {
                let Ok(Some(collapsed)) =
                    weak.update(cx, |this, _| this.sidebar_pending_save.take())
                else {
                    break;
                };
                let result = client
                    .patch_desktop_settings(DesktopSettingsPatchDto {
                        sidebar_collapsed: Some(collapsed),
                        ..DesktopSettingsPatchDto::default()
                    })
                    .await;
                let done = weak.update(cx, |this, cx| {
                    if this.sidebar_pending_save.is_some() {
                        return false;
                    }
                    this.sidebar_save_task = None;
                    if let Err(err) = result {
                        this.show_workspace_error(err.to_string(), cx);
                    }
                    true
                });
                if done.unwrap_or(true) {
                    break;
                }
            }
        }));
    }

    pub(super) fn dismiss_click_outside_surfaces(&mut self, cx: &mut Context<Self>) {
        let _ = self
            .workbench
            .update(cx, |wb, cx| wb.dismiss_composer_popovers(cx));
        let _ = self
            .settings_view
            .update(cx, |sv, cx| sv.dismiss_click_outside_dropdowns(cx));
        let _ = self
            .branch_tree_view
            .update(cx, |bt, cx| bt.dismiss_filter_dropdown(cx));
        let _ = self
            .all_sessions_view
            .update(cx, |av, cx| av.dismiss_context_menu(cx));
        let _ = self
            .login_view
            .update(cx, |lv, cx| lv.dismiss_dropdowns_on_outside_click(cx));
    }
}
