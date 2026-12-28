use super::*;

impl AppShell {
    pub(super) fn on_window_geometry_changed(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(is_narrow) = viewport_is_narrow(window).filter(|_| window.is_visible()) else {
            return;
        };
        // Work only at breakpoint crossings. A manual expansion in a narrow window
        // survives moves, resizes within the same range and minimize/restore.
        if is_narrow != self.sidebar_viewport_narrow {
            self.sidebar_viewport_narrow = is_narrow;
            self.sidebar_presence = TransitionState::default();
            let account_open = self.account_menu_open;
            self.reset_account_menu();
            if account_open
                && self.route != ShellRoute::Login
                && !self.blocks_transient_surfaces(cx)
            {
                self.sidebar_toggle_focus().focus(window, cx);
            }

            if is_narrow && !self.sidebar_collapsed {
                self.auto_collapsed_narrow = true;
                self.set_sidebar_collapsed(true, window, cx);
            } else if !is_narrow && self.auto_collapsed_narrow {
                self.auto_collapsed_narrow = false;
                self.set_sidebar_collapsed(false, window, cx);
            }
        }
        let bounds = window.bounds();
        let current_scale = window.scale_factor();
        let scale_changed = self
            .last_observed_dpi_scale
            .is_some_and(|prev| (prev - current_scale).abs() > 0.001);
        self.last_observed_dpi_scale = Some(current_scale);

        let current_display_id = window.display(cx).map(|d| d.id());
        let mut display_switched = false;
        let matched_hint = match (current_display_id, &self.cached_display_hint) {
            (Some(id), Some((cached_id, hint))) if id == *cached_id => Some(hint.clone()),
            _ => {
                let center_x = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                let center_y = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                let resolved = collect_app_displays(cx)
                    .into_iter()
                    .find(|d| {
                        center_x >= d.work_x
                            && center_x <= d.work_x + d.work_width
                            && center_y >= d.work_y
                            && center_y <= d.work_y + d.work_height
                    })
                    .map(|d| d.hint);
                if let (Some(id), Some(hint)) = (current_display_id, resolved.as_ref()) {
                    display_switched = self
                        .cached_display_hint
                        .as_ref()
                        .is_some_and(|(old_id, _)| *old_id != id);
                    self.cached_display_hint = Some((id, hint.clone()));
                }
                resolved
            }
        };

        if (display_switched || scale_changed)
            && let Some(hub) = self.client.collection_hub()
        {
            cst_collect::emit_collected!(
                hub,
                cst_collect::EventDomain::Process,
                cst_collect::SeverityLevel::Info,
                "process.display_changed",
                "窗口跨显示器或缩放比例变更" => |d| d.with_attributes(
                    cst_collect::CollectedPayload::process(cst_collect::ProcessAttributes {
                        logical_width: Some(f32::from(bounds.size.width).max(0.0).round() as u32),
                        logical_height: Some(f32::from(bounds.size.height).max(0.0).round() as u32),
                        dpi_scale: Some(f64::from(current_scale)),
                        ..Default::default()
                    })
                )
            );
        }

        if self
            .bounds_tracker
            .observe(bounds, window.is_maximized(), false, matched_hint)
        {
            self.bounds_dirty_generation = self.bounds_dirty_generation.wrapping_add(1);
            if self.bounds_debounce_task.is_none() {
                let client = self.client.clone();
                self.bounds_debounce_task = Some(cx.spawn(async move |weak, cx| {
                    loop {
                        let Ok(seen_generation) =
                            weak.update(cx, |this, _| this.bounds_dirty_generation)
                        else {
                            return;
                        };
                        cx.background_executor()
                            .timer(Duration::from_millis(GEOMETRY_DEBOUNCE_MS))
                            .await;
                        let Ok(outcome) = weak.update(cx, |this, _| {
                            if this.bounds_dirty_generation != seen_generation {
                                None
                            } else {
                                Some(this.bounds_tracker.take_pending_patch())
                            }
                        }) else {
                            return;
                        };
                        let Some(maybe_patch) = outcome else {
                            continue;
                        };
                        if let Some(patch) = maybe_patch {
                            let client_bg = client.clone();
                            let _ = cx
                                .background_executor()
                                .spawn(async move {
                                    let _ = client_bg.patch_desktop_settings(patch).await;
                                })
                                .await;
                        }
                        let Ok(should_continue) = weak.update(cx, |this, _| {
                            if this.bounds_dirty_generation != seen_generation {
                                true
                            } else {
                                this.bounds_debounce_task = None;
                                false
                            }
                        }) else {
                            return;
                        };
                        if !should_continue {
                            return;
                        }
                    }
                }));
            }
        }
    }

    pub(super) fn handle_new_session_shortcut(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.blocks_workspace_shortcuts(cx) {
            return;
        }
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

    pub(super) fn handle_open_model_picker_shortcut(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.blocks_workspace_shortcuts(cx) {
            return;
        }
        if self.shows_tui() {
            self.tui_view
                .update(cx, |tv, cx| tv.open_model_picker(window, cx));
        } else if self.route == ShellRoute::Home
            || (self.route == ShellRoute::Session && self.session_subview == SessionSubView::Chat)
        {
            let _ = self
                .workbench
                .update(cx, |wb, cx| wb.open_model_picker(window, cx));
        }
    }

    pub(super) fn refresh_voice_settings_async(&mut self, cx: &mut Context<Self>) {
        let rev = self.snapshot.voice_settings_revision;
        if self.loading_voice_settings_rev == Some(rev) {
            return;
        }
        self.loading_voice_settings_rev = Some(rev);
        self.voice_settings_req_seq = self.voice_settings_req_seq.wrapping_add(1);
        let req_seq = self.voice_settings_req_seq;
        let client = self.client.clone();
        self.voice_settings_refresh_task = Some(cx.spawn(async move |weak, cx| {
            let parsed = client.get_voice_settings().await.ok().and_then(|val| {
                let settings = serde_json::from_value::<cst_client::VoiceSettingsDto>(
                    val.get("settings")?.clone(),
                )
                .ok()?;
                let error = val
                    .get("configError")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                Some((settings, error))
            });
            let _ = weak.update(cx, |this, cx| {
                if this.voice_settings_req_seq != req_seq {
                    return;
                }
                this.voice_settings_refresh_task = None;
                this.loading_voice_settings_rev = None;
                if let Some((parsed, config_error)) = parsed {
                    this.observed_voice_settings_rev = Some(rev);
                    this.voice_settings = parsed.clone();
                    this.workbench.update(cx, |wb, cx| {
                        wb.sync_voice_settings(parsed, config_error, cx)
                    });
                    cx.notify();
                }
            });
        }));
    }

    fn can_trigger_focused_voice_hotkey(&self, window: &mut Window, cx: &mut App) -> bool {
        if !window.is_window_active()
            || !self.voice_settings.enabled
            || self.shows_tui()
            || !self.is_on_composer_route()
            || self.blocks_workspace_shortcuts(cx)
            || self.workbench.read(cx).has_active_popover_or_edit(cx)
            || self.floating_lightbox_index.is_some()
        {
            return false;
        }
        let composer = self.workbench.read(cx).active_composer().clone();
        !composer.update(cx, |c, cx| c.is_ime_composing(window, cx))
    }

    pub(super) fn handle_modifiers_changed(
        &mut self,
        ev: &gpui::ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(spec) = self.pressed_voice_hotkey.as_deref() {
            let released = if crate::voice::hotkey::is_standalone_modifier_hotkey(spec) {
                !crate::voice::hotkey::modifier_down(spec, false)
            } else {
                crate::voice::hotkey::lost_required_modifier(spec, ev.modifiers)
            };
            if released {
                self.pressed_voice_hotkey = None;
                self.handle_voice_hotkey_release(window, cx);
            }
            return;
        }
        if self.route == ShellRoute::Settings && self.settings_view.read(cx).is_recording_hotkey(cx)
        {
            let _ = self
                .settings_view
                .update(cx, |sv, cx| sv.handle_modifiers_changed(ev, cx));
            return;
        }
        if !crate::voice::hotkey::is_standalone_modifier_hotkey(&self.voice_settings.hotkey) {
            return;
        }
        let is_down =
            crate::voice::hotkey::is_standalone_modifier_down(&self.voice_settings.hotkey);
        if is_down && self.can_trigger_focused_voice_hotkey(window, cx) {
            self.pressed_voice_hotkey = Some(self.voice_settings.hotkey.clone());
            let composer = self.workbench.read(cx).active_composer().clone();
            composer.update(cx, |c, cx| c.handle_voice_hotkey_down(window, cx));
        }
    }

    pub(super) fn handle_key_up(
        &mut self,
        ev: &gpui::KeyUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(spec) = &self.pressed_voice_hotkey
            && crate::voice::hotkey::released_main_key(spec, &ev.keystroke.key)
        {
            self.pressed_voice_hotkey = None;
            self.handle_voice_hotkey_release(window, cx);
        }
    }

    pub(super) fn handle_voice_hotkey_release(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let wb = self.workbench.read(cx);
        let home = wb.home_composer().clone();
        let sess = wb.session_composer().clone();
        home.update(cx, |c, cx| c.handle_voice_hotkey_up(window, cx));
        sess.update(cx, |c, cx| c.handle_voice_hotkey_up(window, cx));
    }

    pub(super) fn handle_global_keystroke(
        &mut self,
        keystroke: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.route == ShellRoute::Settings && self.settings_view.read(cx).is_recording_hotkey(cx)
        {
            return false;
        }
        if !crate::voice::hotkey::is_standalone_modifier_hotkey(&self.voice_settings.hotkey)
            && crate::voice::hotkey::matches_non_modifier_hotkey(
                &self.voice_settings.hotkey,
                keystroke,
            )
            && self.can_trigger_focused_voice_hotkey(window, cx)
        {
            if self.pressed_voice_hotkey.is_none() {
                self.pressed_voice_hotkey = Some(self.voice_settings.hotkey.clone());
                let composer = self.workbench.read(cx).active_composer().clone();
                composer.update(cx, |c, cx| c.handle_voice_hotkey_down(window, cx));
            }
            return true;
        }
        let mods = keystroke.modifiers;
        let ctrl_only =
            mods.control && !mods.alt && !mods.shift && !mods.platform && !mods.function;
        let alt_only = mods.alt && !mods.control && !mods.shift && !mods.platform && !mods.function;
        let no_mods = !mods.control && !mods.alt && !mods.shift && !mods.platform && !mods.function;
        let key = keystroke.key.as_str();

        if no_mods && !self.blocks_transient_surfaces(cx) {
            if self.account_menu_open {
                match crate::theme::kbd_focus::resolve_menu_nav_key(
                    key,
                    mods,
                    false,
                    self.account_menu_idx,
                    5,
                    true,
                ) {
                    crate::theme::kbd_focus::KbdMenuStep::Move(next) => {
                        self.account_menu_idx = next;
                        self.account_menu_kbd_active = true;
                        self.account_menu_last_pointer = Some(window.mouse_position());
                        cx.notify();
                        return true;
                    }
                    crate::theme::kbd_focus::KbdMenuStep::Activate(idx) => {
                        self.account_menu_kbd_active = true;
                        self.activate_account_menu_item(idx, window, cx);
                        return true;
                    }
                    _ => {}
                }
            } else if self.topbar_session_more_open {
                match crate::theme::kbd_focus::resolve_menu_nav_key(
                    key,
                    mods,
                    false,
                    self.topbar_session_more_idx,
                    2,
                    true,
                ) {
                    crate::theme::kbd_focus::KbdMenuStep::Move(next) => {
                        self.topbar_session_more_idx = next;
                        self.topbar_session_more_kbd_active = true;
                        self.topbar_session_more_last_pointer = Some(window.mouse_position());
                        cx.notify();
                        return true;
                    }
                    crate::theme::kbd_focus::KbdMenuStep::Activate(idx) => {
                        self.topbar_session_more_kbd_active = true;
                        self.activate_topbar_session_more_item(idx, window, cx);
                        return true;
                    }
                    _ => {}
                }
            } else if self.sidebar_context_menu.is_some() {
                let count = if self.sidebar_batch_mode { 2 } else { 4 };
                match crate::theme::kbd_focus::resolve_menu_nav_key(
                    key,
                    mods,
                    false,
                    self.sidebar_menu_idx,
                    count,
                    true,
                ) {
                    crate::theme::kbd_focus::KbdMenuStep::Move(next) => {
                        self.sidebar_menu_idx = next;
                        self.sidebar_menu_kbd_active = true;
                        self.sidebar_menu_last_pointer = Some(window.mouse_position());
                        cx.notify();
                        return true;
                    }
                    crate::theme::kbd_focus::KbdMenuStep::Activate(idx) => {
                        self.sidebar_menu_kbd_active = true;
                        self.activate_sidebar_menu_item(idx, window, cx);
                        return true;
                    }
                    _ => {}
                }
            }
        }

        if key == "tab"
            && !mods.control
            && !mods.alt
            && !mods.platform
            && !mods.function
            && self.shows_tui()
            && !self.blocks_workspace_shortcuts(cx)
            && self.tui_view.read(cx).focus_handle(cx).is_focused(window)
        {
            return self
                .tui_view
                .update(cx, |tv, cx| tv.dispatch_tab(mods.shift, window, cx));
        }

        if key == "tab"
            && mods.shift
            && !mods.control
            && !mods.alt
            && !mods.platform
            && !mods.function
            && !self.shows_tui()
            && !self.blocks_workspace_shortcuts(cx)
            && matches!(self.route, ShellRoute::Home | ShellRoute::Session)
        {
            let composer = if self.route == ShellRoute::Home {
                self.workbench.read(cx).home_composer().clone()
            } else {
                self.workbench.read(cx).session_composer().clone()
            };
            if composer.update(cx, |c, cx| c.cycle_thinking_level(window, cx)) {
                return true;
            }
        }

        if ctrl_only {
            if key.eq_ignore_ascii_case("p") {
                self.toggle_command_palette(window, cx);
                return true;
            }
            if key.eq_ignore_ascii_case("o") {
                self.toggle_quick_open_palette(window, cx);
                return true;
            }
            if key.eq_ignore_ascii_case("b") {
                if !self.blocks_workspace_shortcuts(cx) {
                    self.toggle_sidebar(window, cx);
                }
                return true;
            }
            if key.eq_ignore_ascii_case("n") {
                self.handle_new_session_shortcut(window, cx);
                return true;
            }
            if key == "," || key == "，" {
                if !self.blocks_workspace_shortcuts(cx) {
                    self.open_settings_route(None, true, window, cx);
                }
                return true;
            }
            if key.eq_ignore_ascii_case("j") {
                let _ = self.focus_primary_input(window, cx);
                return true;
            }
        } else if alt_only && key.eq_ignore_ascii_case("m") {
            self.handle_open_model_picker_shortcut(window, cx);
            return true;
        } else if no_mods && key == "escape" && !self.root_focus.contains_focused(window, cx) {
            self.root_focus.focus(window, cx);
            let _ = self.dismiss_topmost_surface(window, cx);
            return true;
        }

        false
    }

    /// Focuses the primary text input on the active surface or topmost modal (`Ctrl+J`).
    pub fn focus_primary_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.shutting_down
            || self.snapshot.channel_mode == ChannelModeDto::WebActive
            || self.exit_dialog.is_some()
            || self.update_dialog.open
            || self.missing_key_modal.is_some()
            || self.missing_voice_pack_modal.is_some()
            || self.title_failure_modal.is_some()
            || self.sidebar_batch_delete_confirm.is_some()
            || self.web_switch_confirm.is_some()
            || self.floating_lightbox_index.is_some()
        {
            return false;
        }
        if let Some(palette) = &self.command_palette {
            let query_input = palette.read(cx).query_input().clone();
            query_input.update(cx, |inp, cx| {
                inp.focus(window, cx);
            });
            cx.notify();
            return true;
        }
        if let Some(rm) = &self.rename_modal {
            rm.input.update(cx, |inp, cx| {
                inp.focus(window, cx);
            });
            cx.notify();
            return true;
        }
        match self.route {
            ShellRoute::Home => {
                if self
                    .client
                    .with_workspace(|ws| ws.active_view() == WorkspaceView::Tui)
                {
                    self.dismiss_click_outside_surfaces(cx);
                    self.tui_view.update(cx, |tv, cx| tv.focus(window, cx));
                    return true;
                }
                if self.workbench.read(cx).has_modal() {
                    return false;
                }
                self.dismiss_click_outside_surfaces(cx);
                self.workbench
                    .update(cx, |wb, cx| wb.focus_primary_input(window, cx))
            }
            ShellRoute::Session => match self.session_subview {
                SessionSubView::Chat => {
                    if self
                        .client
                        .with_workspace(|ws| ws.active_view() == WorkspaceView::Tui)
                    {
                        self.dismiss_click_outside_surfaces(cx);
                        self.tui_view.update(cx, |tv, cx| tv.focus(window, cx));
                        return true;
                    }
                    if self.workbench.read(cx).has_modal() {
                        return false;
                    }
                    self.dismiss_click_outside_surfaces(cx);
                    self.workbench
                        .update(cx, |wb, cx| wb.focus_primary_input(window, cx))
                }
                SessionSubView::Tree => {
                    if !self.branch_tree_view.read(cx).has_summary_modal() {
                        self.dismiss_click_outside_surfaces(cx);
                    }
                    self.branch_tree_view
                        .update(cx, |bt, cx| bt.focus_primary_input(window, cx))
                }
                SessionSubView::Export => false,
            },
            ShellRoute::Insights => false,
            ShellRoute::AllSessions => {
                if self.all_sessions_view.read(cx).has_rename_modal() {
                    return self
                        .all_sessions_view
                        .update(cx, |v, cx| v.focus_primary_input(window, cx));
                }
                false
            }
            ShellRoute::Settings => false,
            ShellRoute::Login => self
                .login_view
                .update(cx, |lv, cx| lv.focus_primary_input(window, cx)),
            ShellRoute::Account => false,
        }
    }

    /// Closes ONLY the single topmost open surface and restores focus within 1 frame.
    pub fn dismiss_topmost_surface(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.shutting_down {
            return true;
        }
        if let Some(dialog) = self.exit_dialog.take() {
            self.restore_surface_focus(dialog.prior_focus, window, cx);
            cx.notify();
            return true;
        }
        if self.snapshot.channel_mode == ChannelModeDto::WebActive || self.update_handoff_active() {
            return true;
        }
        if let Some(confirm) = self.web_switch_confirm.take() {
            self.restore_surface_focus(confirm.prior_focus, window, cx);
            cx.notify();
            return true;
        }
        if self.update_dialog.open {
            self.update_dialog.open = false;
            self.update_dialog.auto_launch_when_ready = false;
            self.update_dialog.busy_error = None;
            let prior = self.update_dialog.prior_focus.take();
            self.restore_surface_focus(prior, window, cx);
            cx.notify();
            return true;
        }
        if let Some(mk) = self.missing_key_modal.take() {
            self.restore_surface_focus(mk.prior_focus, window, cx);
            cx.notify();
            return true;
        }
        if let Some(mv) = self.missing_voice_pack_modal.take() {
            self.restore_surface_focus(mv.prior_focus, window, cx);
            cx.notify();
            return true;
        }
        if let Some(tf) = self.title_failure_modal.take() {
            self.restore_surface_focus(tf.prior_focus, window, cx);
            cx.notify();
            return true;
        }
        if let Some(confirm) = self.sidebar_batch_delete_confirm.take() {
            self.restore_surface_focus(confirm.prior_focus, window, cx);
            cx.notify();
            return true;
        }
        if self.close_sidebar_rename(window, cx) {
            return true;
        }
        if self.floating_lightbox_index.is_some() {
            self.close_floating_lightbox(window, cx);
            return true;
        }
        if let Some(palette_ent) = self.command_palette.take() {
            self.command_palette_sub = None;
            self.restore_surface_focus(palette_ent.read(cx).prior_focus(), window, cx);
            cx.notify();
            return true;
        }
        if self.account_menu_open {
            self.close_account_menu(window, cx);
            return true;
        }
        if self.topbar_session_more_open {
            self.close_topbar_session_more(window, cx);
            return true;
        }
        if self.recent_drawer_open {
            self.close_recent_drawer(window, cx);
            return true;
        }
        if self.dismiss_sidebar_menu(window, cx) {
            return true;
        }
        if self.route == ShellRoute::AllSessions
            && self
                .all_sessions_view
                .update(cx, |av, cx| av.dismiss_batch_mode(window, cx))
        {
            return true;
        }
        if self.route == ShellRoute::Session
            && self.session_subview == SessionSubView::Tree
            && self
                .branch_tree_view
                .update(cx, |view, cx| view.dismiss_summary(window, cx))
        {
            return true;
        }
        if self.sidebar_batch_mode {
            self.sidebar_batch_mode = false;
            self.sidebar_selected_ids.clear();
            self.sidebar_collapse_focus.focus(window, cx);
            cx.notify();
            return true;
        }
        if self.route == ShellRoute::Account
            && self
                .account_view
                .update(cx, |av, cx| av.dismiss_logout_confirm(window, cx))
        {
            return true;
        }
        if self.route == ShellRoute::Login
            && self
                .login_view
                .update(cx, |lv, cx| lv.dismiss_dropdown(window, cx))
        {
            return true;
        }
        if self.route == ShellRoute::Settings
            && self
                .settings_view
                .update(cx, |sv, cx| sv.dismiss_topmost_surface(window, cx))
        {
            return true;
        }
        if self.route == ShellRoute::Insights
            && self
                .insights_view
                .update(cx, |iv, cx| iv.dismiss_topmost_surface(window, cx))
        {
            return true;
        }
        let shows_tui = self.shows_tui();
        if shows_tui && self.tui_view.read(cx).focus_handle(cx).is_focused(window) {
            self.tui_view.update(cx, |tv, cx| tv.dismiss(window, cx));
            return true;
        }
        if !shows_tui
            && matches!(self.route, ShellRoute::Home | ShellRoute::Session)
            && self
                .workbench
                .update(cx, |wb, cx| wb.dismiss_topmost_surface(window, cx))
        {
            return true;
        }
        if !self.sidebar_collapsed
            && self
                .sidebar_search_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            if self.sidebar_search_input.read(cx).value().is_empty() {
                self.sidebar_toggle_focus().focus(window, cx);
            } else {
                self.sidebar_search_input
                    .update(cx, |st, cx| st.set_value("", window, cx));
            }
            cx.notify();
            return true;
        }
        if shows_tui {
            return false;
        }
        if self.route == ShellRoute::Session
            && self.session_subview == SessionSubView::Chat
            && self
                .workbench
                .update(cx, |wb, cx| wb.abort_active_streaming(cx))
        {
            return true;
        }
        if matches!(self.route, ShellRoute::Home | ShellRoute::Session)
            && (self.route == ShellRoute::Home || self.session_subview == SessionSubView::Chat)
            && self
                .workbench
                .update(cx, |wb, cx| wb.blur_focused_composer(window, cx))
        {
            self.root_focus.focus(window, cx);
            return true;
        }
        if self.route == ShellRoute::Session && self.session_subview != SessionSubView::Chat {
            self.return_to_chat(window, cx);
            return true;
        }
        if self.route == ShellRoute::Login {
            let dest = match self.login_return_route {
                ShellRoute::Login => ShellRoute::Home,
                other => other,
            };
            self.set_route(dest, cx);
            cx.notify();
            return true;
        }
        if matches!(
            self.route,
            ShellRoute::Settings
                | ShellRoute::Insights
                | ShellRoute::AllSessions
                | ShellRoute::Account
        ) {
            self.navigate_back(window, cx);
            return true;
        }
        false
    }
}
