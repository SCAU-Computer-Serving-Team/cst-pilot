pub mod element;
mod ime;
pub mod metrics;
mod shape_cache;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use cst_client::bitlocker::BitLockerRequestKind;
use cst_client::{
    ClientError, ClientHandle, DraftKey, OutboxItemState, SendMode, ThemeModeDto,
    TuiSettingsPatchDto,
};
use cst_tui::{ResolvedTuiTheme, TreeModalState, TuiAction, TuiBitlockerModal, TuiKey};
use gpui::{
    ClipboardEntry, ClipboardItem, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ScrollDelta, ScrollEvent, StatefulInteractiveElement, WindowAppearance,
};
use gpui_kit::base::motion::{Transition, transition};
use gpui_kit::{
    App, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, Styled, Task, TestSupportExt, Window, div,
};
use zeroize::Zeroizing;

use crate::accessibility::A11yElementExt as _;
use crate::background::{
    FrostedGlassSpec, d3d_is_software_adapter, d3d_sm50_supported, has_active_hardware_diagnostic,
    is_remote_desktop_session_cached, render_frosted_scrim,
};
use crate::theme::{DesktopPalette, DesktopThemeGlobal, ResolvedTheme, motion};
use crate::tui::element::{TuiRenderCache, TuiViewportElement};

#[derive(Debug, Clone)]
pub enum TuiViewEvent {
    SwitchToGui,
    OpenWeb,
    NavigateTree,
    NavigateExport,
    NavigateScopedModels,
    NavigateLogin(Option<String>),
    SessionActivated(Option<String>),
    TopNotice(String),
    TopError(String),
}

/// Built-in terminal view hosted inside `cst-pilot.exe`'s main window (`workspace-container`).
/// Shares `ClientHandle`, `WorkspaceState`, `ComposerDraft`, and `SessionOutbox` with `WorkbenchView`.
pub struct TuiView {
    client: ClientHandle,
    focus_handle: FocusHandle,
    cache: Rc<RefCell<TuiRenderCache>>,
    cursor_blink_on: bool,
    surface_visible: bool,
    surface_epoch: u64,
    pending_font_size: Option<u16>,
    font_write_seq: u64,
    thinking_sync_seq: u64,
    latest_thinking_sync: BTreeMap<String, u64>,
    tree_nav_seq: u64,
    pending_tree_nav: BTreeMap<String, (u64, u64)>,
    queue_mutation_pending: bool,
    blink_task: Option<Task<()>>,
    branding_task: Option<Task<()>>,
    last_bitlocker_modal: Option<TuiBitlockerModal>,
    last_tree_modal: Option<TreeModalState>,
    _window_subscriptions: [gpui::Subscription; 4],
}

impl EventEmitter<TuiViewEvent> for TuiView {}

impl Focusable for TuiView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TuiView {
    pub fn new(client: ClientHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let cache = Rc::new(RefCell::new(TuiRenderCache::new()));

        let focus_in = cx.on_focus_in(&focus_handle, window, |_, _, cx| {
            cx.notify();
        });
        let focus_out = cx.on_focus_out(&focus_handle, window, |this: &mut Self, _, _, cx| {
            let mut cache = this.cache.borrow_mut();
            cache.smooth_scroll.cancel();
            cache.engine.cancel_ime();
            cache.engine.zeroize_secret_input();
            cache.engine.release_mouse_conv(None);
            cache.engine.release_mouse(None);
            cx.notify();
        });
        let activation = cx.observe_window_activation(window, |this: &mut Self, window, cx| {
            if !window.is_window_active() {
                let mut cache = this.cache.borrow_mut();
                cache.smooth_scroll.cancel();
                cache.engine.zeroize_secret_input();
                cache.engine.release_mouse_conv(None);
                cache.engine.release_mouse(None);
            }
            cx.notify();
        });
        let visibility = cx.observe_window_visibility(window, |_, _, _, cx| cx.notify());
        let mut view = Self {
            client,
            focus_handle,
            cache,
            cursor_blink_on: true,
            surface_visible: false,
            surface_epoch: 0,
            pending_font_size: None,
            font_write_seq: 0,
            thinking_sync_seq: 0,
            latest_thinking_sync: BTreeMap::new(),
            tree_nav_seq: 0,
            pending_tree_nav: BTreeMap::new(),
            queue_mutation_pending: false,
            blink_task: None,
            branding_task: None,
            last_bitlocker_modal: None,
            last_tree_modal: None,
            _window_subscriptions: [focus_in, focus_out, activation, visibility],
        };
        view.sync_draft_from_workspace();
        view
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// Immediately zeroes any active BitLocker recovery password buffer and settles IME composition.
    /// Must be invoked whenever leaving the TUI view (switching to GUI, subpages, or closing window).
    pub fn on_leave_view(&mut self, cx: &mut Context<Self>) {
        self.set_surface_visible(false, cx);
    }

    pub fn set_surface_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.surface_visible == visible {
            return;
        }
        self.surface_visible = visible;
        self.surface_epoch = self.surface_epoch.wrapping_add(1);
        if !visible {
            self.blink_task = None;
            self.branding_task = None;
            let mut cache = self.cache.borrow_mut();
            cache.smooth_scroll.cancel();
            cache.engine.suspend_surface();
        } else {
            self.sync_draft_from_workspace();
        }
        cx.notify();
    }

    fn can_interact(&self) -> bool {
        self.surface_visible && !self.client.snapshot().channel_mode.is_web_active()
    }

    fn native_target_current(&self) -> bool {
        if !self.can_interact() {
            return false;
        }
        let (key, revision) = self.draft_revision();
        let cache = self.cache.borrow();
        cache.draft_key.as_ref() == Some(&key)
            && cache.engine.editor.last_synced_edit_rev == revision
    }

    fn prepare_input(&mut self) -> bool {
        if !self.can_interact() {
            return false;
        }
        self.sync_draft_from_workspace();
        self.cache.borrow_mut().engine.sync_ime_target();
        true
    }

    /// Synchronizes the latest `WorkspaceState::ComposerDraft` into `TuiEditor` on entering TUI view.
    pub fn on_enter_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        gpui_kit::base::TextSelection::clear(window, cx);
        self.set_surface_visible(true, cx);
        self.sync_draft_from_workspace();
        self.cursor_blink_on = true;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// Returns `(cols, rows)` of the last rendered in-memory Ratatui grid (useful for tests & a11y).
    pub fn grid_dimensions(&self) -> (u16, u16) {
        let cache = self.cache.borrow();
        (cache.cols, cache.rows)
    }

    /// Returns a snapshot of the plain-text lines in the current Ratatui buffer (useful for tests).
    pub fn rendered_plain_lines(&self) -> Vec<String> {
        let cache = self.cache.borrow();
        let buf = cache.engine.buffer();
        let mut out = Vec::with_capacity(buf.area.height as usize);
        for y in 0..buf.area.height {
            let mut row = String::new();
            let mut x = 0u16;
            while x < buf.area.width {
                let sym = buf[(x, y)].symbol();
                if !sym.is_empty() {
                    row.push_str(sym);
                    let w = unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                    x = x.saturating_add(w);
                } else {
                    x = x.saturating_add(1);
                }
            }
            out.push(row.trim_end().to_owned());
        }
        out
    }

    fn live_bitlocker_request(
        &self,
        sid: &str,
        request_id: &str,
    ) -> Option<cst_client::bitlocker::PendingBitLockerPrompt> {
        let snapshot = self.client.snapshot();
        let session = snapshot.loaded_sessions.get(sid)?;
        cst_client::bitlocker::pending_bitlocker_requests(session.bitlocker.as_ref())
            .find(|request| request.request_id == request_id && !request.is_expired())
    }

    fn enqueue_session_thinking_sync(
        &mut self,
        sid: String,
        level: String,
        cx: &mut Context<Self>,
    ) {
        self.thinking_sync_seq = self.thinking_sync_seq.wrapping_add(1);
        let seq = self.thinking_sync_seq;
        self.latest_thinking_sync.insert(sid.clone(), seq);
        let client = self.client.clone();
        let sync_fut = client.begin_set_session_thinking_level(sid.clone(), level.clone());
        cx.spawn(async move |weak, cx| {
            let res = sync_fut.await;
            let should_refresh = weak
                .update(cx, |this, cx| {
                    let is_latest = this.latest_thinking_sync.get(&sid) == Some(&seq);
                    match res {
                        Ok(val) => {
                            let superseded = val
                                .get("superseded")
                                .and_then(serde_json::Value::as_bool)
                                .unwrap_or(false);
                            if superseded || !is_latest {
                                return false;
                            }
                            this.latest_thinking_sync.remove(&sid);
                            if let Some(actual) =
                                val.get("level").and_then(serde_json::Value::as_str)
                                && actual != level
                            {
                                let key = DraftKey::Session(sid.clone());
                                let synced_rev = {
                                    let cache = this.cache.borrow();
                                    (cache.draft_key.as_ref() == Some(&key))
                                        .then_some(cache.engine.editor.last_synced_edit_rev)
                                };
                                let updated_rev = this.client.with_workspace_mut(|ws| {
                                    let was_synced = synced_rev
                                        .is_some_and(|r| ws.draft_edit_revision(&key) == r);
                                    ws.draft_model_mut(key.clone()).selected_thinking_level =
                                        Some(actual.to_owned());
                                    was_synced.then(|| ws.draft_edit_revision(&key))
                                });
                                if let Some(rev) = updated_rev {
                                    let mut cache = this.cache.borrow_mut();
                                    if cache.draft_key.as_ref() == Some(&key) {
                                        cache.engine.editor.last_synced_edit_rev = rev;
                                    }
                                }
                                cx.notify();
                            }
                            this.client
                                .with_workspace(|ws| ws.active_session_id() == Some(sid.as_str()))
                        }
                        Err(err) => {
                            if is_latest {
                                this.latest_thinking_sync.remove(&sid);
                                let key = DraftKey::Session(sid.clone());
                                let synced_rev = {
                                    let cache = this.cache.borrow();
                                    (cache.draft_key.as_ref() == Some(&key))
                                        .then_some(cache.engine.editor.last_synced_edit_rev)
                                };
                                let updated_rev = this.client.with_workspace_mut(|ws| {
                                    let matches_failed = ws.draft(&key).is_some_and(|d| {
                                        d.selected_thinking_level.as_deref() == Some(level.as_str())
                                    });
                                    if !matches_failed {
                                        return None;
                                    }
                                    let was_synced = synced_rev
                                        .is_some_and(|r| ws.draft_edit_revision(&key) == r);
                                    ws.draft_model_mut(key.clone()).selected_thinking_level = None;
                                    was_synced.then(|| ws.draft_edit_revision(&key))
                                });
                                if let Some(rev) = updated_rev {
                                    let mut cache = this.cache.borrow_mut();
                                    if cache.draft_key.as_ref() == Some(&key) {
                                        cache.engine.editor.last_synced_edit_rev = rev;
                                    }
                                }
                                cx.emit(TuiViewEvent::TopError(err.to_string()));
                                cx.notify();
                            }
                            false
                        }
                    }
                })
                .unwrap_or(false);
            if should_refresh {
                let _ = client.refresh_models(Some(sid)).await;
                let _ = weak.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
    }

    fn current_draft_key(&self) -> (Option<String>, DraftKey) {
        self.client.with_workspace(|ws| {
            let sid = ws.active_session_id().map(str::to_owned);
            let key = sid
                .as_ref()
                .map(|id| DraftKey::Session(id.clone()))
                .unwrap_or(DraftKey::NewSession);
            (sid, key)
        })
    }

    pub fn sync_draft_from_workspace(&mut self) {
        let (key, draft, edit_rev) = self.client.with_workspace(|ws| {
            let key = ws.active_draft_key();
            let draft = ws.draft(&key).cloned().unwrap_or_default();
            let rev = ws.draft_edit_revision(&key);
            (key, draft, rev)
        });
        self.cache.borrow_mut().sync_draft(key, &draft, edit_rev);
    }

    fn flush_draft_to_workspace(&mut self) -> bool {
        let mut cache = self.cache.borrow_mut();
        let Some(key) = cache.draft_key.clone() else {
            return false;
        };
        let editor = &cache.engine.editor;
        let mut dropped_cids: Vec<String> = Vec::new();
        let new_rev = self.client.with_workspace_mut(|ws| {
            let rev = ws.draft_edit_revision(&key);
            if ws.active_draft_key() != key || rev != editor.last_synced_edit_rev {
                return None;
            }
            let mut draft = ws.draft(&key).cloned().unwrap_or_default();
            editor.write_to_draft(&mut draft);
            // Sync-remove any dual-Ctrl TUI image if user deleted its staged path from the editor text.
            // Checks explicit `is_tui_path_bound()` so plain or env-stripped GUI images are never removed.
            draft.images.retain(|img| {
                if img.is_tui_path_bound()
                    && let Some(sp) = img.staged_path()
                    && !draft.text.contains(sp)
                {
                    if let Some(cid) = img.capture_id() {
                        dropped_cids.push(cid.to_owned());
                    }
                    return false;
                }
                true
            });
            if ws.draft(&key).is_some_and(|prev| *prev == draft)
                || (ws.draft(&key).is_none() && draft == cst_client::ComposerDraft::default())
            {
                return Some(rev);
            }
            *ws.draft_mut(key.clone()) = draft;
            Some(ws.draft_edit_revision(&key))
        });
        for cid in dropped_cids {
            self.client.delete_staged_capture_bg(cid);
        }
        if let Some(rev) = new_rev {
            cache.engine.editor.last_synced_edit_rev = rev;
            true
        } else {
            drop(cache);
            self.sync_draft_from_workspace();
            false
        }
    }

    fn resolve_tui_theme(mode: ThemeModeDto, appearance: WindowAppearance) -> ResolvedTuiTheme {
        match mode {
            ThemeModeDto::Light => ResolvedTuiTheme::Light,
            ThemeModeDto::Dark => ResolvedTuiTheme::Dark,
            ThemeModeDto::System => match appearance {
                WindowAppearance::Light | WindowAppearance::VibrantLight => ResolvedTuiTheme::Light,
                _ => ResolvedTuiTheme::Dark,
            },
        }
    }

    fn animations_frozen(&self, window: &Window, cx: &App) -> bool {
        let snap = self.client.snapshot();
        !self.surface_visible
            || !window.is_visible()
            || !window.is_window_active()
            || !self.focus_handle.is_focused(window)
            || snap.channel_mode.is_web_active()
            || cx.reduce_motion()
            || has_active_hardware_diagnostic(&snap)
            || is_remote_desktop_session_cached()
            || d3d_is_software_adapter()
            || !d3d_sm50_supported()
    }

    fn sync_animation_tasks(&mut self, frozen: bool, window: &mut Window, cx: &mut Context<Self>) {
        if frozen {
            self.blink_task = None;
            self.branding_task = None;
            self.cursor_blink_on = true;
            return;
        }
        let snapshot = self.client.snapshot();
        let sid = self.current_draft_key().0;
        let active_session = sid
            .as_deref()
            .and_then(|sid| snapshot.loaded_sessions.get(sid));
        let (has_outbox_items, has_sending_outbox) = self.client.with_outbox(|ob| {
            let items = if let Some(ref sid) = sid {
                ob.session_items(sid)
            } else {
                ob.home_item().map(std::slice::from_ref).unwrap_or(&[])
            };
            let any_sending = items.iter().any(|item| {
                matches!(
                    item.state,
                    OutboxItemState::CreatingSession { .. } | OutboxItemState::Sending
                )
            });
            (!items.is_empty(), any_sending)
        });
        let has_optimistic = self.cache.borrow().engine.has_pending_optimistic_send();
        let has_messages = has_outbox_items
            || has_optimistic
            || active_session.is_some_and(|s| {
                !s.entries.is_empty()
                    || !s.messages.is_empty()
                    || s.streaming_assistant.is_some()
                    || !s.active_tools.is_empty()
                    || s.compacting
            });
        let tree_spinning = self
            .cache
            .borrow()
            .engine
            .tree_panel
            .as_ref()
            .is_some_and(|p| p.loading || p.is_navigating());
        let is_running = has_sending_outbox
            || has_optimistic
            || tree_spinning
            || active_session
                .is_some_and(|s| s.running || s.compacting || !s.active_tools.is_empty());
        let schedule_brand = self
            .cache
            .borrow()
            .engine
            .is_branding_animating(has_messages, false);
        let has_copied_feedback = self.cache.borrow().engine.has_active_copied_feedback();
        let tick_ms = if is_running {
            Some(80)
        } else if schedule_brand {
            Some(100)
        } else if has_copied_feedback {
            Some(150)
        } else {
            None
        };
        if tick_ms.is_none() {
            self.branding_task = None;
        } else if let Some(ms) = tick_ms
            && self.branding_task.is_none()
        {
            self.branding_task = Some(cx.spawn_in(window, async move |weak, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(ms))
                    .await;
                let _ = weak.update_in(cx, |this, _, cx| {
                    this.branding_task = None;
                    cx.notify();
                });
            }));
        }
        if self.blink_task.is_none() {
            self.blink_task = Some(cx.spawn_in(window, async move |weak, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(530))
                    .await;
                let _ = weak.update_in(cx, |this, window, cx| {
                    this.blink_task = None;
                    this.cursor_blink_on =
                        this.animations_frozen(window, cx) || !this.cursor_blink_on;
                    cx.notify();
                });
            }));
        }
    }

    fn handle_copy_action(
        &mut self,
        _: &gpui_kit::base::input::Copy,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.prepare_input() {
            return;
        }
        self.dispatch_key(TuiKey::CtrlC, window, cx);
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.prepare_input() {
            return;
        }
        let is_composing = self.cache.borrow().engine.ime_input().is_composing();
        let ks = &event.keystroke;
        let mods = &ks.modifiers;
        let key_str = ks.key.as_str();

        // While Windows IME is composing, hand Enter/Esc/Tab/Arrows back to the IME.
        if is_composing
            && matches!(
                key_str,
                "enter" | "escape" | "tab" | "up" | "down" | "left" | "right"
            )
        {
            return;
        }

        // Preserve global shell shortcuts (`Ctrl+P`, `Ctrl+O`, `Ctrl+N`, `Ctrl+J`) for `AppShell`.
        if (mods.control || mods.platform) && !mods.alt && matches!(key_str, "p" | "o" | "n" | "j")
        {
            return;
        }

        let Some(mut tui_key) = map_gpui_key(key_str, ks.key_char.as_deref(), mods) else {
            return;
        };

        // Desktop BitLocker confirm modal renders Cancel on the left (index 1) and Confirm on the
        // right (index 0), whereas `cst_tui::TuiEngine` binds Left=0 / Right=1.
        // Also ignore held key repeats while the confirm modal is active so a held Enter key
        // cannot accidentally submit an irreversible BitLocker confirmation immediately on popup.
        if self
            .cache
            .borrow()
            .engine
            .is_bitlocker_confirm_modal_active()
        {
            if event.is_held {
                cx.stop_propagation();
                return;
            }
            tui_key = match tui_key {
                TuiKey::Left => TuiKey::Right,
                TuiKey::Right => TuiKey::Left,
                other => other,
            };
        }

        if tui_key == TuiKey::Tab && !self.cache.borrow().engine.wants_tab() {
            return;
        }
        if tui_key == TuiKey::ShiftTab && !self.cache.borrow().engine.wants_shift_tab() {
            return;
        }
        self.dispatch_key(tui_key, window, cx);
        cx.stop_propagation();
    }

    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prepare_input() {
            self.dispatch_key(TuiKey::Escape, window, cx);
        }
    }

    pub fn open_model_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.prepare_input() {
            return;
        }
        {
            let mut cache = self.cache.borrow_mut();
            cache.engine.open_model_picker(&self.client.snapshot());
            cache.engine.sync_ime_target();
        }
        self.focus(window, cx);
        self.notify_text_services(true, window, cx);
    }

    pub fn dispatch_tab(
        &mut self,
        reverse: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.prepare_input() {
            return false;
        }
        let cache = self.cache.borrow();
        if cache.engine.ime_input().is_composing() {
            return true;
        }
        if reverse {
            if !cache.engine.wants_shift_tab() {
                return false;
            }
            drop(cache);
            self.dispatch_key(TuiKey::ShiftTab, window, cx);
            true
        } else {
            if !cache.engine.wants_tab() {
                return false;
            }
            drop(cache);
            self.dispatch_key(TuiKey::Tab, window, cx);
            true
        }
    }

    fn dispatch_key(&mut self, tui_key: TuiKey, window: &mut Window, cx: &mut Context<Self>) {
        self.cursor_blink_on = true;
        self.blink_task = None;
        let snap = self.client.snapshot();
        let (active_sid, draft_key) = self.current_draft_key();
        let draft_has_images = self
            .client
            .with_workspace(|ws| ws.draft(&draft_key).is_some_and(|d| !d.images.is_empty()));
        let active_session = active_sid
            .as_deref()
            .and_then(|sid| snap.loaded_sessions.get(sid))
            .map(|a| a.as_ref());
        let font_size = self
            .pending_font_size
            .unwrap_or(snap.tui_settings.font_size);

        let (actions, canceled) = {
            let mut cache = self.cache.borrow_mut();
            if matches!(
                tui_key,
                TuiKey::PageUp | TuiKey::PageDown | TuiKey::Up | TuiKey::Down
            ) {
                cache.smooth_scroll.cancel();
            }
            let was_composing = cache.engine.ime_input().is_composing();
            let was_bl_modal = cache.engine.is_bitlocker_modal_active();
            let actions = cache.engine.handle_key(
                tui_key,
                snap.as_ref(),
                active_session,
                active_sid.as_deref(),
                draft_has_images,
                font_size,
            );
            let target_changed = cache.engine.sync_ime_target();
            (
                actions,
                target_changed
                    || (was_bl_modal != cache.engine.is_bitlocker_modal_active())
                    || (was_composing && !cache.engine.ime_input().is_composing()),
            )
        };
        self.execute_actions(actions, window, cx);
        self.notify_text_services(canceled, window, cx);
        cx.notify();
    }

    fn notify_text_services(&self, cancel: bool, window: &Window, cx: &mut Context<Self>) {
        let focus = self.focus_handle.clone();
        window.defer(cx, move |window, _| {
            if focus.is_focused(window) {
                if cancel {
                    window.cancel_ime_composition();
                }
                window.notify_text_input_changed(&focus);
                window.notify_text_selection_changed(&focus);
            }
        });
    }

    fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.cache.borrow().engine.is_bitlocker_modal_active() {
            cx.stop_propagation();
            return;
        }
        if event.button != MouseButton::Left || !self.prepare_input() {
            return;
        }
        self.focus_handle.focus(window, cx);
        self.cursor_blink_on = true;
        self.blink_task = None;
        let frozen = self.animations_frozen(window, cx);
        let actions = {
            let mut cache = self.cache.borrow_mut();
            cache.smooth_scroll.cancel();
            if cache.hit_scroll_badge(event.position) {
                if frozen {
                    cache.engine.scroll_to_bottom();
                } else {
                    let ch = cache
                        .metrics
                        .map(|m| f32::from(m.cell_h))
                        .unwrap_or(24.0)
                        .max(1.0);
                    let cur_visual = cache.engine.scroll_visual_pos_rows();
                    let max_visual = cache.engine.conv_max_visual_top_rows();
                    let dt0 = crate::theme::smooth_scroll::frame_dt0_secs(window, cx);
                    if let Some(next) = cache.smooth_scroll.animate_to_rows(
                        cx.background_executor().now(),
                        cur_visual,
                        max_visual,
                        max_visual,
                        ch,
                        window.scale_factor(),
                        dt0,
                    ) {
                        cache.engine.set_scroll_visual_pos_rows(next);
                        window.refresh();
                    } else {
                        cache.engine.scroll_to_bottom();
                    }
                }
                Vec::new()
            } else if let Some((col, line_idx)) = cache.point_to_conv_line(event.position) {
                cache.engine.mouse_down_conv(col, line_idx)
            } else if let Some((col, row)) = cache.point_to_cell(event.position) {
                cache.engine.mouse_down(col, row)
            } else {
                Vec::new()
            }
        };
        self.execute_actions(actions, window, cx);
        let bl_modal_active = self.cache.borrow().engine.is_bitlocker_modal_active();
        self.notify_text_services(bl_modal_active, window, cx);
        cx.notify();
    }

    fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_interact() {
            return;
        }
        let mut cache = self.cache.borrow_mut();
        if cache.engine.is_conv_selection_dragging()
            && let Some((col, line_idx)) = cache.point_to_conv_line_clamped(event.position)
        {
            cache.engine.mouse_move_conv(col, line_idx);
            cx.notify();
        } else if cache.engine.selection.as_ref().is_some_and(|s| s.dragging)
            && let Some((col, row)) = cache.point_to_cell(event.position)
        {
            cache.engine.mouse_move(col, row);
            cx.notify();
        }
    }

    fn handle_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left || !self.prepare_input() {
            return;
        }
        let actions = {
            let mut cache = self.cache.borrow_mut();
            if cache.engine.has_pending_conv_pointer() {
                let target = cache.point_to_conv_line(event.position);
                cache.engine.release_mouse_conv(target)
            } else {
                let cell = cache.point_to_cell(event.position);
                cache.engine.release_mouse(cell)
            }
        };
        self.execute_actions(actions, window, cx);
        let target_changed = self.cache.borrow_mut().engine.sync_ime_target();
        self.notify_text_services(target_changed, window, cx);
        cx.notify();
    }

    fn handle_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.cache.borrow().engine.is_bitlocker_modal_active() {
            cx.stop_propagation();
            return;
        }
        if !self.can_interact() {
            return;
        }
        let frozen = self.animations_frozen(window, cx);
        let mut cache = self.cache.borrow_mut();
        let ch = cache
            .metrics
            .map(|m| f32::from(m.cell_h))
            .unwrap_or(24.0)
            .max(1.0);

        // Route wheel scrolling to open popups or the bottom-half `/tree` panel when hovered.
        let hovered_tree = cache.engine.tree_rect().is_some_and(|rect| {
            cache
                .point_to_cell(event.position)
                .is_some_and(|(col, row)| {
                    col >= rect.x && col < rect.right() && row >= rect.y && row < rect.bottom()
                })
        });
        if cache.engine.popup.is_some() || hovered_tree {
            cache.smooth_scroll.cancel();
            let raw_steps = match event.delta {
                ScrollDelta::Lines(pt) => -pt.y / 3.0,
                ScrollDelta::Pixels(pt) => -f32::from(pt.y) / ch,
            };
            cache.smooth_scroll.popup_accum += raw_steps;
            let steps = cache.smooth_scroll.popup_accum.trunc() as isize;
            cache.smooth_scroll.popup_accum -= steps as f32;
            if steps != 0 {
                if hovered_tree {
                    cache.engine.scroll_tree(steps);
                } else {
                    cache.engine.scroll_popup(steps);
                }
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        cache.smooth_scroll.popup_accum = 0.0;

        match event.delta {
            // Precision touchpad / pixel scroll: 1:1 sub-row tracking in visual row units.
            ScrollDelta::Pixels(pt) => {
                cache.smooth_scroll.cancel();
                let delta_rows = (-f32::from(pt.y) / ch) as f64;
                if delta_rows.abs() > 1e-6 {
                    let next = cache.engine.scroll_visual_pos_rows() + delta_rows;
                    cache.engine.set_scroll_visual_pos_rows(next);
                    cx.stop_propagation();
                    cx.notify();
                }
            }
            // Mouse wheel: `pt.y` already includes Windows `SPI_GETWHEELSCROLLLINES` (default 3 lines/notch).
            ScrollDelta::Lines(pt) => {
                let delta_rows = (-pt.y) as f64;
                if delta_rows.abs() <= 1e-6 {
                    return;
                }
                if frozen {
                    cache.smooth_scroll.cancel();
                    let next = cache.engine.scroll_visual_pos_rows() + delta_rows;
                    cache.engine.set_scroll_visual_pos_rows(next);
                } else {
                    let cur_visual = cache.engine.scroll_visual_pos_rows();
                    let max_visual = cache.engine.conv_max_visual_top_rows();
                    let viewport_rows = cache.engine.conv_viewport_rows();
                    let dt0 = crate::theme::smooth_scroll::frame_dt0_secs(window, cx);
                    let next = cache.smooth_scroll.on_wheel_lines_configured(
                        cx.background_executor().now(),
                        delta_rows,
                        cur_visual,
                        max_visual,
                        viewport_rows,
                        ch,
                        window.scale_factor(),
                        dt0,
                    );
                    cache.engine.set_scroll_visual_pos_rows(next);
                }
                cx.stop_propagation();
                cx.notify();
            }
        }
    }

    fn handle_clipboard_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.prepare_input() {
            return;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };

        // 1. Secret password mode: validate ASCII digits/hyphens only, never accept images
        if self.cache.borrow().engine.is_secret_input_active() {
            if let Some(raw) = item.text() {
                let guarded = Zeroizing::new(raw);
                let snap = self.client.snapshot();
                let (sid, _) = self.current_draft_key();
                let actions = self.cache.borrow_mut().engine.handle_paste_text(
                    guarded.as_str(),
                    snap.as_ref(),
                    sid.as_deref(),
                );
                self.execute_actions(actions, window, cx);
                cx.notify();
            }
            return;
        }
        if self
            .cache
            .borrow()
            .engine
            .is_bitlocker_confirm_modal_active()
        {
            return;
        }

        // 2. Check clipboard image or external image file paths (decoded off the UI thread)
        let mut image_payloads: Vec<(Vec<u8>, Option<String>)> = Vec::new();
        let mut external_paths: Vec<PathBuf> = Vec::new();
        for entry in item.entries() {
            match entry {
                ClipboardEntry::Image(img) => {
                    let name = crate::clipboard_image_default_name(img.format());
                    image_payloads.push((img.bytes.clone(), Some(name)));
                }
                ClipboardEntry::ExternalPaths(paths) => {
                    for p in paths.paths() {
                        if is_supported_image_extension(p) {
                            external_paths.push(p.clone());
                        }
                    }
                }
                ClipboardEntry::String(_) => {}
            }
        }
        if !image_payloads.is_empty() || !external_paths.is_empty() {
            self.admit_pasted_images_async(image_payloads, external_paths, cx);
            return;
        }

        // 3. Regular text paste
        if let Some(text) = item.text() {
            let snap = self.client.snapshot();
            let (sid, _) = self.current_draft_key();
            let actions = self.cache.borrow_mut().engine.handle_paste_text(
                &text,
                snap.as_ref(),
                sid.as_deref(),
            );
            self.execute_actions(actions, window, cx);
            cx.notify();
        }
    }

    fn admit_pasted_images_async(
        &mut self,
        raw_images: Vec<(Vec<u8>, Option<String>)>,
        external_paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let client = self.client.clone();
        let (draft_key, revision) = self.draft_revision();
        let epoch = self.surface_epoch;
        cx.spawn(async move |weak, cx| {
            let bg_res: Result<Vec<cst_client::SharedImageHandle>, String> = cx
                .background_executor()
                .spawn(async move {
                    let pool = client.with_workspace(|ws| std::sync::Arc::clone(ws.image_pool()));
                    let mut handles = Vec::new();
                    for (bytes, name) in raw_images {
                        let bytes = crate::normalize_pasted_image_bytes(bytes)
                            .map_err(|e| e.to_string())?;
                        let h = pool.admit_image(bytes, name).map_err(|e| e.to_string())?;
                        handles.push(h);
                    }
                    for path in external_paths {
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
                        let mut bytes = Vec::new();
                        std::fs::File::open(&path)
                            .and_then(|file| {
                                file.take(cst_client::MAX_SUBMISSION_IMAGE_BYTES as u64 + 1)
                                    .read_to_end(&mut bytes)
                            })
                            .map_err(|e| format!("无法读取粘贴的图片文件：{e}"))?;
                        if bytes.len() > cst_client::MAX_SUBMISSION_IMAGE_BYTES {
                            return Err("粘贴的图片超过 12 MiB。".into());
                        }
                        let h = pool.admit_image(bytes, name).map_err(|e| e.to_string())?;
                        handles.push(h);
                    }
                    Ok(handles)
                })
                .await;

            let _ = weak.update(cx, |this, cx| {
                if !this.can_interact() || this.surface_epoch != epoch {
                    return;
                }
                match bg_res {
                    Ok(handles) => {
                        let attach_res =
                            this.client
                                .with_workspace_mut(|ws| -> Result<usize, ClientError> {
                                    if ws.active_draft_key() != draft_key
                                        || ws.draft_edit_revision(&draft_key) != revision
                                    {
                                        return Ok(0);
                                    }
                                    let mut draft =
                                        ws.draft(&draft_key).cloned().unwrap_or_default();
                                    for h in handles {
                                        draft.attach_image(h)?;
                                    }
                                    let total = draft.images.len();
                                    *ws.draft_mut(draft_key) = draft;
                                    Ok(total)
                                });
                        match attach_res {
                            Ok(0) => {}
                            Ok(total) => {
                                cx.emit(TuiViewEvent::TopNotice(format!(
                                    "已附带 {total} 张图片，发送时一并提交。"
                                )));
                            }
                            Err(err) => {
                                if let Some(hub) = this.client.collection_hub() {
                                    cst_collect::emit_collected!(
                                        hub,
                                        cst_collect::EventDomain::Desktop,
                                        cst_collect::SeverityLevel::Warn,
                                        "desktop.attachment_rejected",
                                        format!("终端视图图片附件校验未通过：{err}") => |d| d
                                            .with_error(cst_collect::ErrorDetail::new(
                                                "attachment_rejected",
                                                err.to_string(),
                                            ))
                                    );
                                }
                                cx.emit(TuiViewEvent::TopError(err.to_string()));
                            }
                        }
                        cx.notify();
                    }
                    Err(msg) => {
                        if let Some(hub) = this.client.collection_hub() {
                            cst_collect::emit_collected!(
                                hub,
                                cst_collect::EventDomain::Desktop,
                                cst_collect::SeverityLevel::Warn,
                                "desktop.attachment_rejected",
                                format!("终端视图粘贴图片被拒绝：{msg}") => |d| d
                                    .with_error(cst_collect::ErrorDetail::new(
                                        "attachment_rejected",
                                        msg.clone(),
                                    ))
                            );
                        }
                        if this.draft_revision() == (draft_key, revision) {
                            cx.emit(TuiViewEvent::TopError(msg));
                        }
                    }
                }
            });
        })
        .detach();
    }

    fn draft_revision(&self) -> (DraftKey, u64) {
        self.client.with_workspace(|ws| {
            let key = ws.active_draft_key();
            let rev = ws.draft_edit_revision(&key);
            (key, rev)
        })
    }

    fn mutate_queue(
        &mut self,
        sid: String,
        id: String,
        version: u64,
        operation: cst_tui::QueueOperation,
        cx: &mut Context<Self>,
    ) {
        use cst_tui::QueueOperation;
        if self.queue_mutation_pending
            || self.current_draft_key().0.as_deref() != Some(sid.as_str())
        {
            return;
        }
        let snap = self.client.snapshot();
        let queue = cst_client::queue::ParsedQueueSnapshot::from_json(
            snap.loaded_sessions
                .get(&sid)
                .and_then(|s| s.queue.as_ref()),
        );
        let Some(item) = queue
            .items
            .into_iter()
            .find(|item| {
                item.id == id && (item.status == "pending" || operation != QueueOperation::Steer)
            })
            .filter(|_| queue.version == version)
        else {
            cx.emit(TuiViewEvent::TopError("排队消息已更新，请重试。".into()));
            return;
        };
        let key = DraftKey::Session(sid.clone());
        if operation == QueueOperation::Edit
            && self
                .client
                .with_workspace(|ws| ws.has_non_empty_draft(&sid))
        {
            cx.emit(TuiViewEvent::TopError(
                "请先处理当前草稿，再取回排队消息。".into(),
            ));
            return;
        }
        let (revision, pool) = self
            .client
            .with_workspace(|ws| (ws.draft_edit_revision(&key), ws.image_pool().clone()));
        self.queue_mutation_pending = true;
        let epoch = self.surface_epoch;
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let result: Result<Option<cst_client::ComposerDraft>, ClientError> = async {
                match operation {
                    QueueOperation::Steer => {
                        client.steer_queue_item(sid.clone(), id, version).await?;
                        Ok(None)
                    }
                    QueueOperation::Remove => {
                        client.delete_queue_item(sid.clone(), id, version).await?;
                        Ok(None)
                    }
                    QueueOperation::Edit => {
                        let mut draft = cst_client::ComposerDraft {
                            cursor_char_offset: item.text.chars().count(),
                            text: item.text,
                            ..Default::default()
                        };
                        if let Some(skill) = item.skill {
                            let raw = format!("/skill:{skill}");
                            draft.tokens.push(cst_client::InlineToken::Command {
                                name: raw.clone(),
                                raw,
                            });
                        }
                        for (idx, id) in item.attachment_ids.into_iter().enumerate() {
                            let bytes =
                                client.get_session_attachment_bytes(sid.clone(), id).await?;
                            let env_ctx = item.attachment_env_contexts.get(idx).cloned().flatten();
                            draft.attach_image(
                                pool.admit_image_with_context(bytes, None, env_ctx)?,
                            )?;
                        }
                        client.delete_queue_item(sid.clone(), id, version).await?;
                        Ok(Some(draft))
                    }
                }
            }
            .await;
            let mut result = Some(result);
            let _ = weak.update(cx, |this, cx| {
                this.queue_mutation_pending = false;
                match result.take().expect("queue result consumed once") {
                    Ok(Some(draft)) => {
                        let may_install = this.can_interact()
                            && this.surface_epoch == epoch
                            && !this.cache.borrow().engine.ime_input().is_composing();
                        let installed = may_install
                            && client.with_workspace_mut(|ws| {
                                if ws.active_draft_key() != key
                                    || ws.draft_edit_revision(&key) != revision
                                    || ws.has_non_empty_draft(&sid)
                                {
                                    return false;
                                }
                                ws.restore_draft(key, draft.clone());
                                true
                            });
                        if installed {
                            this.sync_draft_from_workspace();
                        } else {
                            match client.retain_recovered_payload(&sid, &draft) {
                                Ok(()) => cx.emit(TuiViewEvent::TopNotice(
                                    "排队消息已移到本地发件箱，可在原会话重新编辑。".into(),
                                )),
                                Err(error) => cx.emit(TuiViewEvent::TopError(error.to_string())),
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(error) => cx.emit(TuiViewEvent::TopError(error.to_string())),
                }
                cx.notify();
            });
            if let Some(Ok(Some(draft))) = result {
                let _ = client.retain_recovered_payload(&sid, &draft);
            }
        })
        .detach();
    }

    fn execute_actions(
        &mut self,
        actions: Vec<TuiAction>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for action in actions {
            if !self.can_interact() {
                break;
            }
            if !matches!(action, TuiAction::DraftMutated)
                && let Some(hub) = self.client.collection_hub()
            {
                let cmd_name = match &action {
                    TuiAction::DraftMutated => "draft_mutated",
                    TuiAction::SubmitDraft { steer: true } => "submit_steer",
                    TuiAction::SubmitDraft { steer: false } => "submit_prompt",
                    TuiAction::AbortSession(_) => "abort_session",
                    TuiAction::NewSession => "/new",
                    TuiAction::SwitchSession(_) => "/resume",
                    _ => "tui_action",
                };
                cst_collect::emit_collected!(
                    hub,
                    cst_collect::EventDomain::Desktop,
                    cst_collect::SeverityLevel::Debug,
                    "tui.command_executed",
                    format!("内置终端执行交互指令：{cmd_name}") => |d| d.with_attributes(
                        cst_collect::CollectedPayload::desktop(cst_collect::DesktopAttributes {
                            command_name: Some(cmd_name.to_owned()),
                            ..Default::default()
                        })
                    )
                );
            }
            match action {
                TuiAction::DraftMutated => {
                    self.flush_draft_to_workspace();
                }
                TuiAction::SubmitDraft { steer } => {
                    if !self.flush_draft_to_workspace() {
                        continue;
                    }
                    let (active_sid, draft_key) = self.current_draft_key();
                    // Check modality before submitting images to a non-vision model
                    let snap = self.client.snapshot();
                    let draft = self
                        .client
                        .with_workspace(|ws| ws.draft(&draft_key).cloned())
                        .unwrap_or_default();
                    if !draft.images.is_empty() {
                        let supports_image = snap
                            .models
                            .as_ref()
                            .and_then(|models| {
                                if active_sid.is_none() {
                                    models
                                        .models
                                        .iter()
                                        .chain(&models.catalog)
                                        .find(|model| {
                                            Some(model.id.as_str())
                                                == draft.selected_model_id.as_deref()
                                                && Some(model.provider.as_str())
                                                    == draft.selected_provider.as_deref()
                                        })
                                        .or(models.default_model.as_ref())
                                } else {
                                    models.selected.as_ref()
                                }
                            })
                            .is_none_or(|sel| {
                                sel.input.is_empty()
                                    || sel.input.iter().any(|k| k.eq_ignore_ascii_case("image"))
                            });
                        if !supports_image {
                            cx.emit(TuiViewEvent::TopError(
                                "当前模型不支持图片输入，请切换支持多模态的模型或执行 /clear-images。".to_owned(),
                            ));
                            continue;
                        }
                    }
                    self.client.with_workspace_mut(|ws| {
                        let d = ws.draft_mut(draft_key.clone());
                        d.send_mode = if steer {
                            SendMode::Steer
                        } else if active_sid.is_some() {
                            SendMode::Queue
                        } else {
                            SendMode::Direct
                        };
                    });
                    let from_home = active_sid.is_none();
                    let echo_text = if !draft.text.trim().is_empty() {
                        draft.text.clone()
                    } else if !draft.images.is_empty() {
                        draft
                            .images
                            .iter()
                            .map(|img| img.file_name().unwrap_or("[图片]").to_owned())
                            .collect::<Vec<_>>()
                            .join(" ")
                    } else {
                        draft
                            .tokens
                            .first()
                            .map(|t| match t {
                                cst_client::InlineToken::Command { raw, .. } => raw.clone(),
                                cst_client::InlineToken::FileRef { display_name, .. } => {
                                    display_name.clone()
                                }
                            })
                            .unwrap_or_default()
                    };
                    let base_user_count = active_sid
                        .as_deref()
                        .and_then(|sid| snap.loaded_sessions.get(sid))
                        .map_or(0, |s| {
                            if !s.entries.is_empty() {
                                s.entries
                                    .iter()
                                    .filter(|e| {
                                        e.get("message")
                                            .and_then(|m| m.get("role"))
                                            .and_then(serde_json::Value::as_str)
                                            == Some("user")
                                    })
                                    .count()
                            } else {
                                s.messages
                                    .iter()
                                    .filter(|m| {
                                        m.get("role").and_then(serde_json::Value::as_str)
                                            == Some("user")
                                    })
                                    .count()
                            }
                        });
                    let active_is_busy = active_sid
                        .as_deref()
                        .and_then(|sid| snap.loaded_sessions.get(sid))
                        .is_some_and(|s| s.running || s.compacting);
                    // For idle/home sends (not queued behind an active turn), render the user
                    // message synchronously in the same frame so there is zero blink between
                    // draft clear, outbox accept, and SSE entry arrival.
                    if !active_is_busy && !echo_text.trim().is_empty() {
                        self.cache.borrow_mut().engine.begin_optimistic_send(
                            active_sid.clone(),
                            echo_text,
                            base_user_count,
                        );
                    }
                    let epoch = self.surface_epoch;
                    let fut = self.client.begin_submit_draft(draft_key);
                    self.sync_draft_from_workspace();
                    cx.spawn(async move |weak, cx| match fut.await {
                        Ok(outcome) => {
                            let _ = weak.update(cx, |this, cx| {
                                if this.can_interact() && this.surface_epoch == epoch {
                                    this.cache
                                        .borrow_mut()
                                        .engine
                                        .mark_optimistic_send_accepted(outcome.session_id.clone());
                                    this.sync_draft_from_workspace();
                                    if from_home
                                        && this.current_draft_key().0.as_deref()
                                            == Some(&outcome.session_id)
                                    {
                                        cx.emit(TuiViewEvent::SessionActivated(Some(
                                            outcome.session_id,
                                        )));
                                    }
                                    cx.notify();
                                }
                            });
                        }
                        Err(err) => {
                            let _ = weak.update(cx, |this, cx| {
                                this.cache.borrow_mut().engine.clear_optimistic_send();
                                this.sync_draft_from_workspace();
                                cx.emit(TuiViewEvent::TopError(err.to_string()));
                                cx.notify();
                            });
                        }
                    })
                    .detach();
                }
                TuiAction::AbortSession(sid) => {
                    let client = self.client.clone();
                    cx.spawn(async move |weak, cx| {
                        let res = client.abort_session(sid).await;
                        let _ = weak.update(cx, |_, cx| {
                            if let Err(err) = res {
                                cx.emit(TuiViewEvent::TopError(err.to_string()));
                            } else {
                                cx.emit(TuiViewEvent::TopNotice("已中止当前生成。".to_owned()));
                            }
                        });
                    })
                    .detach();
                }
                TuiAction::NewSession => {
                    self.cache.borrow_mut().engine.clear_optimistic_send();
                    let activation = self.client.begin_activate_session(None);
                    self.sync_draft_from_workspace();
                    cx.emit(TuiViewEvent::SessionActivated(None));
                    cx.spawn(async move |_, _| {
                        let _ = activation.await;
                    })
                    .detach();
                }
                TuiAction::SwitchSession(sid) => {
                    self.cache.borrow_mut().engine.clear_optimistic_send();
                    let sid_emit = sid.clone();
                    let epoch = self.surface_epoch;
                    let activation = self.client.begin_activate_session(Some(sid));
                    let generation = self.client.with_workspace(|ws| ws.activation_generation());
                    self.sync_draft_from_workspace();
                    cx.spawn(async move |weak, cx| match activation.await {
                        Ok(_) => {
                            let _ = weak.update(cx, |this, cx| {
                                if this.can_interact()
                                    && this.surface_epoch == epoch
                                    && this.client.with_workspace(|ws| {
                                        ws.activation_generation() == generation
                                    })
                                {
                                    this.sync_draft_from_workspace();
                                    cx.emit(TuiViewEvent::SessionActivated(Some(sid_emit)));
                                    cx.notify();
                                }
                            });
                        }
                        Err(err) => {
                            let _ = weak.update(cx, |_, cx| {
                                cx.emit(TuiViewEvent::TopError(err.to_string()));
                            });
                        }
                    })
                    .detach();
                }
                TuiAction::RenameSession { session_id, name } => {
                    let client = self.client.clone();
                    cx.spawn(async move |weak, cx| {
                        match client.rename_session(session_id, name).await {
                            Ok(_) => {
                                let _ = weak.update(cx, |_, cx| {
                                    cx.emit(TuiViewEvent::TopNotice("会话名称已更新。".to_owned()));
                                });
                            }
                            Err(err) => {
                                let _ = weak.update(cx, |_, cx| {
                                    cx.emit(TuiViewEvent::TopError(err.to_string()));
                                });
                            }
                        }
                    })
                    .detach();
                }
                TuiAction::CompactSession {
                    session_id,
                    instructions,
                } => {
                    let client = self.client.clone();
                    let restore_key = DraftKey::Session(session_id.clone());
                    let restore_text = instructions.clone().unwrap_or_default();
                    let backup_draft = cst_client::ComposerDraft {
                        cursor_char_offset: restore_text.chars().count(),
                        text: restore_text,
                        tokens: vec![cst_client::InlineToken::Command {
                            raw: "/compact".to_owned(),
                            name: "/compact".to_owned(),
                        }],
                        ..Default::default()
                    };
                    let epoch = self.surface_epoch;
                    cx.spawn(async move |weak, cx| {
                        match client.compact_session(session_id, instructions).await {
                            Ok(_) => {
                                let _ = weak.update(cx, |_, cx| {
                                    cx.emit(TuiViewEvent::TopNotice(
                                        "已开始压缩上下文。".to_owned(),
                                    ));
                                });
                            }
                            Err(err) => {
                                let _ = weak.update(cx, |this, cx| {
                                    client.with_workspace_mut(|ws| {
                                        ws.restore_draft_if_empty(restore_key, backup_draft);
                                    });
                                    if this.can_interact() && this.surface_epoch == epoch {
                                        this.sync_draft_from_workspace();
                                    }
                                    cx.emit(TuiViewEvent::TopError(err.to_string()));
                                    cx.notify();
                                });
                            }
                        }
                    })
                    .detach();
                }
                TuiAction::ForkSession { session_id } => {
                    let snap = self.client.snapshot();
                    let entry_id = snap
                        .loaded_sessions
                        .get(&session_id)
                        .and_then(|s| crate::workbench::message_list::latest_forkable_entry_id(s));
                    let Some(eid) = entry_id else {
                        cx.emit(TuiViewEvent::TopError(
                            "当前会话暂无可派生节点。".to_owned(),
                        ));
                        continue;
                    };
                    let client = self.client.clone();
                    let epoch = self.surface_epoch;
                    let generation = client.with_workspace(|ws| ws.activation_generation());
                    cx.spawn(async move |weak, cx| {
                        match client.fork_session(session_id, eid).await {
                            Ok(new_id) => {
                                let _ = weak.update(cx, |this, cx| {
                                    if !new_id.is_empty()
                                        && this.can_interact()
                                        && this.surface_epoch == epoch
                                        && this.client.with_workspace(|ws| {
                                            ws.activation_generation() == generation
                                        })
                                    {
                                        let activation = this
                                            .client
                                            .begin_activate_session(Some(new_id.clone()));
                                        cx.spawn(async move |_, _| {
                                            let _ = activation.await;
                                        })
                                        .detach();
                                        this.sync_draft_from_workspace();
                                        cx.emit(TuiViewEvent::SessionActivated(Some(new_id)));
                                    }
                                    cx.emit(TuiViewEvent::TopNotice(
                                        "已派生新分支会话。".to_owned(),
                                    ));
                                    cx.notify();
                                });
                            }
                            Err(err) => {
                                let _ = weak.update(cx, |_, cx| {
                                    cx.emit(TuiViewEvent::TopError(err.to_string()));
                                });
                            }
                        }
                    })
                    .detach();
                }
                TuiAction::SelectModel { provider, model_id } => {
                    let (active_sid, draft_key) = self.current_draft_key();
                    if active_sid.is_none() {
                        let snap = self.client.snapshot();
                        let default_thinking = snap
                            .models
                            .as_ref()
                            .and_then(|ms| {
                                ms.models
                                    .iter()
                                    .chain(&ms.catalog)
                                    .find(|m| m.provider == provider && m.id == model_id)
                            })
                            .map(|m| {
                                if !m.thinking_levels.is_empty() {
                                    cst_tui::default_thinking_level_for_levels(&m.thinking_levels)
                                } else if m.reasoning {
                                    "high".to_owned()
                                } else {
                                    "off".to_owned()
                                }
                            });
                        self.client.with_workspace_mut(|ws| {
                            let d = ws.draft_model_mut(draft_key);
                            d.selected_provider = Some(provider.clone());
                            d.selected_model_id = Some(model_id.clone());
                            d.selected_thinking_level = default_thinking;
                        });
                    }
                    if let Some(sid) = active_sid {
                        self.thinking_sync_seq = self.thinking_sync_seq.wrapping_add(1);
                        let select_seq = self.thinking_sync_seq;
                        self.latest_thinking_sync.insert(sid.clone(), select_seq);
                        let client = self.client.clone();
                        let select_fut = client.begin_select_model(
                            Some(sid.clone()),
                            provider.clone(),
                            model_id.clone(),
                        );
                        let label = format!("{provider}/{model_id}");
                        cx.spawn(async move |weak, cx| match select_fut.await {
                            Ok(model) => {
                                let selected =
                                    serde_json::from_value::<cst_client::ModelChoiceDto>(model)
                                        .ok();
                                let still_active = client.with_workspace(|ws| {
                                    ws.active_session_id() == Some(sid.as_str())
                                });
                                if still_active {
                                    let _ = client.refresh_models(Some(sid.clone())).await;
                                }
                                let _ = weak.update(cx, |this, cx| {
                                    let keep_thinking =
                                        this.latest_thinking_sync.get(&sid) == Some(&select_seq);
                                    if keep_thinking {
                                        this.latest_thinking_sync.remove(&sid);
                                    }
                                    let key = DraftKey::Session(sid);
                                    this.client.with_workspace_mut(|ws| {
                                        let d = ws.draft_model_mut(key);
                                        d.selected_provider = Some(provider);
                                        d.selected_model_id = Some(model_id);
                                        if keep_thinking {
                                            d.selected_thinking_level =
                                                selected.and_then(|s| s.thinking_level);
                                        }
                                    });
                                    cx.emit(TuiViewEvent::TopNotice(format!(
                                        "已切换模型：{label}"
                                    )));
                                    cx.notify();
                                });
                            }
                            Err(err) => {
                                let _ = weak.update(cx, |_, cx| {
                                    cx.emit(TuiViewEvent::TopError(err.to_string()));
                                });
                            }
                        })
                        .detach();
                    } else {
                        cx.emit(TuiViewEvent::TopNotice(format!(
                            "新会话已选用模型：{provider}/{model_id}"
                        )));
                    }
                }
                TuiAction::SetThinkingLevel(level) => {
                    let (active_sid, draft_key) = self.current_draft_key();
                    let synced_rev = {
                        let cache = self.cache.borrow();
                        (cache.draft_key.as_ref() == Some(&draft_key))
                            .then_some(cache.engine.editor.last_synced_edit_rev)
                    };
                    let updated_rev = self.client.with_workspace_mut(|ws| {
                        let was_synced =
                            synced_rev.is_some_and(|r| ws.draft_edit_revision(&draft_key) == r);
                        ws.draft_model_mut(draft_key.clone())
                            .selected_thinking_level = Some(level.clone());
                        was_synced.then(|| ws.draft_edit_revision(&draft_key))
                    });
                    if let Some(rev) = updated_rev {
                        let mut cache = self.cache.borrow_mut();
                        if cache.draft_key.as_ref() == Some(&draft_key) {
                            cache.engine.editor.last_synced_edit_rev = rev;
                        }
                    }
                    if let Some(sid) = active_sid {
                        cx.emit(TuiViewEvent::TopNotice(format!("思考强度已设为：{level}")));
                        self.enqueue_session_thinking_sync(sid, level, cx);
                    } else {
                        cx.emit(TuiViewEvent::TopNotice(format!(
                            "新会话思考强度已设为：{level}"
                        )));
                    }
                }
                TuiAction::LogoutProvider(provider_id) => {
                    let client = self.client.clone();
                    cx.spawn(async move |weak, cx| {
                        match client.logout_provider(provider_id.clone()).await {
                            Ok(_) => {
                                let _ = weak.update(cx, |_, cx| {
                                    cx.emit(TuiViewEvent::TopNotice(format!(
                                        "已退出提供商：{provider_id}"
                                    )));
                                });
                            }
                            Err(err) => {
                                let _ = weak.update(cx, |_, cx| {
                                    cx.emit(TuiViewEvent::TopError(err.to_string()));
                                });
                            }
                        }
                    })
                    .detach();
                }
                TuiAction::LoadSessionTree { session_id } => {
                    let req_seq = self
                        .cache
                        .borrow()
                        .engine
                        .current_tree_load_seq()
                        .unwrap_or(0);
                    let client = self.client.clone();
                    cx.spawn(async move |weak, cx| {
                        match client.get_session_tree(session_id.clone()).await {
                            Ok(payload) => {
                                let _ = weak.update(cx, |this, cx| {
                                    if this.cache.borrow_mut().engine.apply_session_tree_for_seq(
                                        &session_id,
                                        req_seq,
                                        &payload,
                                    ) {
                                        cx.notify();
                                    }
                                });
                            }
                            Err(err) => {
                                let _ = weak.update(cx, |this, cx| {
                                    if this
                                        .cache
                                        .borrow_mut()
                                        .engine
                                        .set_session_tree_error_for_seq(
                                            &session_id,
                                            req_seq,
                                            err.to_string(),
                                        )
                                    {
                                        cx.notify();
                                    }
                                });
                            }
                        }
                    })
                    .detach();
                }
                TuiAction::NavigateTreeEntry {
                    session_id,
                    entry_id,
                    summarize,
                    custom_instructions,
                } => {
                    self.tree_nav_seq = self.tree_nav_seq.wrapping_add(1);
                    let nav_seq = self.tree_nav_seq;
                    let draft_key = DraftKey::Session(session_id.clone());
                    let draft_rev_at_start = self
                        .client
                        .with_workspace(|ws| ws.draft_edit_revision(&draft_key));
                    self.pending_tree_nav
                        .insert(session_id.clone(), (nav_seq, draft_rev_at_start));
                    let client = self.client.clone();
                    cx.spawn(async move |weak, cx| {
                        match client
                            .navigate_session_tree(
                                session_id.clone(),
                                entry_id,
                                summarize,
                                custom_instructions,
                            )
                            .await
                        {
                            Ok(val) => {
                                let cancelled = val
                                    .get("cancelled")
                                    .and_then(serde_json::Value::as_bool)
                                    .unwrap_or(false);
                                let editor_text = val
                                    .get("editorText")
                                    .and_then(serde_json::Value::as_str)
                                    .map(str::to_owned);
                                if !cancelled {
                                    let _ = client.reload_session(session_id.clone()).await;
                                    let still_active = client.with_workspace(|ws| {
                                        ws.active_session_id() == Some(session_id.as_str())
                                    });
                                    if still_active {
                                        let _ =
                                            client.refresh_models(Some(session_id.clone())).await;
                                    }
                                }
                                let _ = weak.update(cx, |this, cx| {
                                    let Some(&(cur_seq, start_rev)) =
                                        this.pending_tree_nav.get(&session_id)
                                    else {
                                        return;
                                    };
                                    if cur_seq != nav_seq {
                                        return;
                                    }
                                    this.pending_tree_nav.remove(&session_id);
                                    let is_active = this.client.with_workspace(|ws| {
                                        ws.active_session_id() == Some(session_id.as_str())
                                    });
                                    if cancelled {
                                        this.cache.borrow_mut().engine.finish_tree_navigation(
                                            &session_id,
                                            true,
                                            None,
                                        );
                                        if is_active {
                                            cx.emit(TuiViewEvent::TopNotice(
                                                "已中止分支总结".to_owned(),
                                            ));
                                        }
                                        cx.notify();
                                        return;
                                    }

                                    this.cache
                                        .borrow_mut()
                                        .engine
                                        .close_tree_panel_for_session(&session_id);
                                    if let Some(text) =
                                        editor_text.as_deref().filter(|t| !t.trim().is_empty())
                                    {
                                        if is_active {
                                            let can_restore = this.client.with_workspace(|ws| {
                                                ws.draft_edit_revision(&draft_key) == start_rev
                                            });
                                            let mut restored = false;
                                            if can_restore {
                                                let mut cache = this.cache.borrow_mut();
                                                if cache.engine.editor.text().trim().is_empty() {
                                                    let owned = text.to_owned();
                                                    let len = owned.chars().count();
                                                    cache
                                                        .engine
                                                        .editor
                                                        .set_text_and_cursor_char(owned, len);
                                                    cache.engine.bump_local_rev();
                                                    restored = true;
                                                }
                                            }
                                            if restored {
                                                this.flush_draft_to_workspace();
                                            }
                                        } else {
                                            this.client.with_workspace_mut(|ws| {
                                                if ws.draft_edit_revision(&draft_key) == start_rev
                                                    && ws
                                                        .draft(&draft_key)
                                                        .is_none_or(|d| d.text.trim().is_empty())
                                                {
                                                    let owned = text.to_owned();
                                                    let cursor_chars = owned.chars().count();
                                                    let draft = ws.draft_mut(draft_key.clone());
                                                    draft.text = owned;
                                                    draft.cursor_char_offset = cursor_chars;
                                                }
                                            });
                                        }
                                    }
                                    if is_active {
                                        cx.emit(TuiViewEvent::TopNotice(
                                            "已切换到目标分支节点".to_owned(),
                                        ));
                                    } else {
                                        cx.emit(TuiViewEvent::TopNotice(
                                            "后台会话已完成分支切换".to_owned(),
                                        ));
                                    }
                                    cx.notify();
                                });
                            }
                            Err(err) => {
                                let _ = weak.update(cx, |this, cx| {
                                    let is_current = this
                                        .pending_tree_nav
                                        .get(&session_id)
                                        .is_some_and(|&(cur_seq, _)| cur_seq == nav_seq);
                                    if !is_current {
                                        return;
                                    }
                                    this.pending_tree_nav.remove(&session_id);
                                    this.cache
                                        .borrow_mut()
                                        .engine
                                        .set_session_tree_error(&session_id, err.to_string());
                                    let is_active = this.client.with_workspace(|ws| {
                                        ws.active_session_id() == Some(session_id.as_str())
                                    });
                                    if is_active {
                                        cx.emit(TuiViewEvent::TopError(err.to_string()));
                                    }
                                    cx.notify();
                                });
                            }
                        }
                    })
                    .detach();
                }
                TuiAction::AbortTreeNavigate { session_id } => {
                    let client = self.client.clone();
                    cx.spawn(async move |weak, cx| {
                        let _ = client.abort_session_tree(session_id).await;
                        let _ = weak.update(cx, |_, cx| {
                            cx.emit(TuiViewEvent::TopNotice("正在中止分支总结…".to_owned()));
                            cx.notify();
                        });
                    })
                    .detach();
                }
                TuiAction::NavigateTree => {
                    self.on_leave_view(cx);
                    cx.emit(TuiViewEvent::NavigateTree);
                }
                TuiAction::NavigateExport => {
                    self.on_leave_view(cx);
                    cx.emit(TuiViewEvent::NavigateExport);
                }
                TuiAction::NavigateScopedModels => {
                    self.on_leave_view(cx);
                    cx.emit(TuiViewEvent::NavigateScopedModels);
                }
                TuiAction::NavigateLogin(prov) => {
                    self.on_leave_view(cx);
                    cx.emit(TuiViewEvent::NavigateLogin(prov));
                }
                TuiAction::OpenPwshShell => {
                    let client = self.client.clone();
                    cx.spawn(async move |weak, cx| match client.open_pwsh_shell().await {
                        Ok(launched) => {
                            let priv_label = if launched.elevated {
                                "管理员"
                            } else {
                                "普通权限"
                            };
                            let _ = weak.update(cx, |_, cx| {
                                cx.emit(TuiViewEvent::TopNotice(format!(
                                    "已打开内置 Pwsh 7 终端（{priv_label}）。"
                                )));
                            });
                        }
                        Err(err) => {
                            let _ = weak.update(cx, |_, cx| {
                                cx.emit(TuiViewEvent::TopError(err.to_string()));
                            });
                        }
                    })
                    .detach();
                }
                TuiAction::OpenWeb => {
                    self.on_leave_view(cx);
                    cx.emit(TuiViewEvent::OpenWeb);
                }
                TuiAction::SwitchToGui => {
                    self.on_leave_view(cx);
                    cx.emit(TuiViewEvent::SwitchToGui);
                }
                TuiAction::UpdateTheme(theme) => {
                    let client = self.client.clone();
                    cx.spawn(async move |weak, cx| {
                        match client
                            .patch_tui_settings(TuiSettingsPatchDto {
                                theme: Some(theme),
                                font_size: None,
                            })
                            .await
                        {
                            Ok(_) => {
                                let _ = weak.update(cx, |_, cx| {
                                    cx.emit(TuiViewEvent::TopNotice("终端主题已保存。".to_owned()));
                                    cx.notify();
                                });
                            }
                            Err(err) => {
                                let _ = weak.update(cx, |_, cx| {
                                    cx.emit(TuiViewEvent::TopError(err.to_string()));
                                });
                            }
                        }
                    })
                    .detach();
                }
                TuiAction::UpdateFontSize(size) => {
                    self.pending_font_size = Some(size);
                    self.font_write_seq = self.font_write_seq.wrapping_add(1);
                    let sequence = self.font_write_seq;
                    let client = self.client.clone();
                    cx.spawn(async move |weak, cx| {
                        match client
                            .patch_tui_settings(TuiSettingsPatchDto {
                                theme: None,
                                font_size: Some(size),
                            })
                            .await
                        {
                            Ok(_) => {
                                let _ = weak.update(cx, |this, cx| {
                                    if this.font_write_seq == sequence {
                                        this.pending_font_size = None;
                                        cx.notify();
                                    }
                                });
                            }
                            Err(err) => {
                                let _ = weak.update(cx, |this, cx| {
                                    if this.font_write_seq == sequence {
                                        this.pending_font_size = None;
                                        cx.emit(TuiViewEvent::TopError(err.to_string()));
                                        cx.notify();
                                    }
                                });
                            }
                        }
                    })
                    .detach();
                }
                TuiAction::ClearDraftImages => {
                    let (_, draft_key) = self.current_draft_key();
                    let cleared = self.client.with_workspace_mut(|ws| {
                        let d = ws.draft_mut(draft_key.clone());
                        let n = d.images.len();
                        d.images.clear();
                        n
                    });
                    if cleared > 0 {
                        cx.emit(TuiViewEvent::TopNotice(format!(
                            "已清空 {cleared} 张待发图片。"
                        )));
                    } else {
                        cx.emit(TuiViewEvent::TopNotice("当前草稿没有图片附件。".to_owned()));
                    }
                }
                TuiAction::RequestFileCompletion {
                    request_id,
                    session_id,
                    query,
                } => {
                    let client = self.client.clone();
                    let q_clone = query.clone();
                    let binding = self.draft_revision();
                    let epoch = self.surface_epoch;
                    cx.spawn(async move |weak, cx| {
                        if let Ok(files) = client.search_files(session_id, query).await {
                            let _ = weak.update(cx, |this, cx| {
                                if this.can_interact()
                                    && this.surface_epoch == epoch
                                    && this.draft_revision() == binding
                                {
                                    this.cache
                                        .borrow_mut()
                                        .engine
                                        .apply_file_completion_results(request_id, &q_clone, files);
                                    cx.notify();
                                }
                            });
                        }
                    })
                    .detach();
                }
                TuiAction::CopyToClipboard(text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                TuiAction::ExportRunbook {
                    entry_id,
                    runbook_id,
                } => {
                    let (active_sid, _) = self.current_draft_key();
                    let Some(sid) = active_sid else {
                        continue;
                    };
                    let client = self.client.clone();
                    let call_key = runbook_id.clone();
                    cx.spawn(async move |weak, cx| {
                        match client
                            .export_session_runbook(sid, entry_id, runbook_id, true)
                            .await
                        {
                            Ok(receipt) => {
                                let delivery = receipt.get("runbook").and_then(|rb| {
                                    let file =
                                        rb.get("file").and_then(serde_json::Value::as_str)?;
                                    Some(cst_client::tool_presenter::RunbookDeliveryView {
                                        name: rb
                                            .get("name")
                                            .and_then(serde_json::Value::as_str)
                                            .unwrap_or("命令清单.txt")
                                            .to_owned(),
                                        file: file.to_owned(),
                                        level: rb
                                            .get("levelLabel")
                                            .and_then(serde_json::Value::as_str)
                                            .unwrap_or("安全")
                                            .to_owned(),
                                        count: rb.get("items").and_then(serde_json::Value::as_i64),
                                    })
                                });
                                let _ = weak.update(cx, |this, cx| {
                                    if let Some(deliv) = delivery {
                                        this.cache
                                            .borrow_mut()
                                            .engine
                                            .record_exported_runbook(call_key, deliv);
                                        cx.notify();
                                    }
                                    cx.emit(TuiViewEvent::TopNotice(
                                        if receipt
                                            .get("launched")
                                            .and_then(serde_json::Value::as_bool)
                                            == Some(false)
                                        {
                                            "命令清单已导出，记事本未能打开。".to_owned()
                                        } else {
                                            "命令清单已导出并在记事本打开。".to_owned()
                                        },
                                    ));
                                });
                            }
                            Err(err) => {
                                let _ = weak.update(cx, |_, cx| {
                                    cx.emit(TuiViewEvent::TopError(err.to_string()));
                                });
                            }
                        }
                    })
                    .detach();
                }
                TuiAction::OpenRunbook {
                    entry_id,
                    runbook_id,
                } => {
                    let (active_sid, _) = self.current_draft_key();
                    let Some(sid) = active_sid else {
                        continue;
                    };
                    let client = self.client.clone();
                    cx.spawn(async move |weak, cx| {
                        let res = client
                            .open_session_runbook(sid.clone(), entry_id.clone(), runbook_id.clone())
                            .await;
                        let res = match res {
                            Ok(val) => Ok(val),
                            Err(ClientError::NotFound { ref code, .. })
                                if code == "runbook_not_exported" =>
                            {
                                client
                                    .export_session_runbook(sid, entry_id, runbook_id, true)
                                    .await
                            }
                            Err(err) => Err(err),
                        };
                        match res {
                            Ok(receipt) => {
                                let _ = weak.update(cx, |_, cx| {
                                    if receipt.get("launched").and_then(serde_json::Value::as_bool)
                                        == Some(false)
                                    {
                                        cx.emit(TuiViewEvent::TopNotice(
                                            "已找到命令清单文件，记事本未能打开。".to_owned(),
                                        ));
                                    } else {
                                        cx.emit(TuiViewEvent::TopNotice(
                                            "已在记事本打开命令清单。".to_owned(),
                                        ));
                                    }
                                });
                            }
                            Err(err) => {
                                let _ = weak.update(cx, |_, cx| {
                                    cx.emit(TuiViewEvent::TopError(err.to_string()));
                                });
                            }
                        }
                    })
                    .detach();
                }
                TuiAction::SubmitBitlockerUnlock {
                    target,
                    password,
                    password_len,
                } => {
                    let client = self.client.clone();
                    if self.current_draft_key().0.as_deref() != Some(target.session_id.as_str())
                        || !target.is_live(&client.snapshot())
                    {
                        self.cache
                            .borrow_mut()
                            .engine
                            .finish_secret_submission(&target, false, None);
                        continue;
                    }
                    cx.spawn(async move |weak, cx| {
                        let result = client
                            .respond_bitlocker_password(
                                target.session_id.clone(),
                                target.request_id.clone(),
                                password,
                                password_len,
                            )
                            .await;
                        let _ = weak.update(cx, |this, cx| {
                            let same_surface = this.can_interact()
                                && this.current_draft_key().0.as_deref()
                                    == Some(target.session_id.as_str());
                            let invalid_input = match &result {
                                Err(ClientError::BadRequest { code, message })
                                    if code == "invalid_bitlocker_input"
                                        && same_surface
                                        && target.is_live(&client.snapshot()) =>
                                {
                                    Some(message.clone())
                                }
                                _ => None,
                            };
                            let matched = this.cache.borrow_mut().engine.finish_secret_submission(
                                &target,
                                result.is_ok(),
                                invalid_input.clone(),
                            );
                            if same_surface && matched {
                                match result {
                                    Ok(_) => cx.emit(TuiViewEvent::TopNotice(
                                        "已提交 BitLocker 解锁请求。".to_owned(),
                                    )),
                                    Err(err) if invalid_input.is_none() => {
                                        cx.emit(TuiViewEvent::TopError(err.to_string()))
                                    }
                                    Err(_) => {}
                                }
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }
                TuiAction::ConfirmBitlockerDecrypt { request_id } => {
                    let (active_sid, _) = self.current_draft_key();
                    let Some(sid) = active_sid else {
                        continue;
                    };
                    if self
                        .live_bitlocker_request(&sid, &request_id)
                        .is_none_or(|r| {
                            r.kind == cst_client::bitlocker::BitLockerRequestKind::Password
                        })
                    {
                        continue;
                    }
                    let client = self.client.clone();
                    cx.spawn(async move |weak, cx| {
                        if let Err(err) = client
                            .respond_bitlocker_confirm(sid, request_id, true)
                            .await
                        {
                            let _ = weak.update(cx, |_, cx| {
                                cx.emit(TuiViewEvent::TopError(err.to_string()));
                            });
                        }
                    })
                    .detach();
                }
                TuiAction::CancelBitlocker { request_id } => {
                    let (active_sid, _) = self.current_draft_key();
                    let Some(sid) = active_sid else {
                        continue;
                    };
                    if self.live_bitlocker_request(&sid, &request_id).is_none() {
                        continue;
                    }
                    let client = self.client.clone();
                    cx.spawn(async move |weak, cx| {
                        if let Err(err) = client.cancel_bitlocker_request(sid, request_id).await {
                            let _ = weak.update(cx, |_, cx| {
                                cx.emit(TuiViewEvent::TopError(err.to_string()));
                            });
                        }
                    })
                    .detach();
                }
                TuiAction::OutboxRetry {
                    session_id,
                    client_message_id,
                } => {
                    let from_home = session_id.is_none();
                    let epoch = self.surface_epoch;
                    let retry = self
                        .client
                        .begin_retry_outbox_item(session_id, client_message_id);
                    cx.spawn(async move |weak, cx| match retry.await {
                        Ok(outcome) => {
                            let _ = weak.update(cx, |this, cx| {
                                if from_home
                                    && this.can_interact()
                                    && this.surface_epoch == epoch
                                    && this.current_draft_key().0.as_deref()
                                        == Some(&outcome.session_id)
                                {
                                    cx.emit(TuiViewEvent::SessionActivated(Some(
                                        outcome.session_id,
                                    )));
                                }
                                cx.notify();
                            });
                        }
                        Err(err) => {
                            let _ = weak.update(cx, |_, cx| {
                                cx.emit(TuiViewEvent::TopError(err.to_string()));
                            });
                        }
                    })
                    .detach();
                }
                TuiAction::OutboxEdit {
                    session_id,
                    client_message_id,
                    expected_draft_revision,
                } => {
                    let (_, key) = self.current_draft_key();
                    let target = session_id
                        .clone()
                        .map_or(DraftKey::NewSession, DraftKey::Session);
                    if key != target {
                        continue;
                    }
                    let revision = self
                        .client
                        .with_workspace(|ws| ws.draft_edit_revision(&key));
                    let result = if let Some(expected) = expected_draft_revision {
                        self.client.edit_outbox_item_at_revision(
                            session_id.as_deref(),
                            &client_message_id,
                            expected,
                        )
                    } else {
                        self.client.edit_outbox_item(
                            session_id.as_deref(),
                            &client_message_id,
                            false,
                        )
                    };
                    match result {
                        Ok(_) => {
                            self.sync_draft_from_workspace();
                            cx.emit(TuiViewEvent::TopNotice(
                                "已将排队消息回填至输入框。".to_owned(),
                            ));
                        }
                        Err(ClientError::Conflict { code, .. }) if code == "draft_not_empty" => {
                            self.cache.borrow_mut().engine.popup =
                                Some(cst_tui::TuiPopup::ConfirmOutboxDestructive {
                                    session_id,
                                    client_message_id,
                                    is_edit: true,
                                    expected_draft_revision: Some(revision),
                                    message: "覆盖当前未发送草稿？Enter 确认，Esc 取消。"
                                        .to_owned(),
                                });
                        }
                        Err(err) => {
                            cx.emit(TuiViewEvent::TopError(err.to_string()));
                        }
                    }
                }
                TuiAction::OutboxRemove {
                    session_id,
                    client_message_id,
                } => match self
                    .client
                    .remove_outbox_item(session_id.as_deref(), &client_message_id)
                {
                    Ok(_) => {
                        cx.emit(TuiViewEvent::TopNotice("已移除本地待发条目。".to_owned()));
                    }
                    Err(err) => {
                        cx.emit(TuiViewEvent::TopError(err.to_string()));
                    }
                },
                TuiAction::QueueItem {
                    session_id,
                    id,
                    version,
                    operation,
                } => {
                    self.mutate_queue(session_id, id, version, operation, cx);
                }
                TuiAction::ReorderQueue {
                    session_id,
                    version,
                    ordered_ids,
                } => {
                    if self.queue_mutation_pending
                        || self.current_draft_key().0.as_deref() != Some(session_id.as_str())
                    {
                        continue;
                    }
                    self.queue_mutation_pending = true;
                    let client = self.client.clone();
                    cx.spawn(async move |weak, cx| {
                        let res = client.reorder_queue(session_id, version, ordered_ids).await;
                        let _ = weak.update(cx, |this, cx| {
                            this.queue_mutation_pending = false;
                            if let Err(err) = res {
                                cx.emit(TuiViewEvent::TopError(err.to_string()));
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                }
                TuiAction::RequestClipboardPaste => {
                    self.handle_clipboard_paste(window, cx);
                }
                TuiAction::ShowNotice(msg) => {
                    cx.emit(TuiViewEvent::TopNotice(msg));
                }
                TuiAction::ShowError(msg) => {
                    cx.emit(TuiViewEvent::TopError(msg));
                }
            }
        }
    }
}

impl Render for TuiView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme_global = DesktopThemeGlobal::current(cx);
        let mono_family = theme_global.mono_font_family.clone();
        let ui_family = theme_global.ui_font_family.clone();

        let snap = self.client.snapshot();
        let resolved_theme = Self::resolve_tui_theme(snap.tui_settings.theme, window.appearance());
        let font_size_u16 = self
            .pending_font_size
            .unwrap_or(snap.tui_settings.font_size)
            .clamp(cst_client::MIN_TUI_FONT_SIZE, cst_client::MAX_TUI_FONT_SIZE);
        let animations_frozen = self.animations_frozen(window, cx);
        self.sync_animation_tasks(animations_frozen, window, cx);
        let (cols, rows) = self.grid_dimensions();
        let sid = self.current_draft_key().0;
        let title = sid
            .as_deref()
            .and_then(|sid| snap.sessions.iter().find(|s| s.id == sid))
            .map_or_else(
                || sid.as_deref().unwrap_or("新会话"),
                |session| session.title.as_str(),
            );
        let a11y_label = format!("终端：{title}，{rows} 行 {cols} 列");
        let editor_label = {
            let cache_ref = self.cache.borrow();
            if cache_ref.engine.is_secret_input_active() {
                "BitLocker 恢复密码，内容已隐藏"
            } else if cache_ref.engine.is_bitlocker_confirm_modal_active() {
                "BitLocker 安全确认窗口"
            } else {
                "终端编辑区"
            }
        };

        let viewport = TuiViewportElement {
            view: cx.entity(),
            focus_handle: self.focus_handle.clone(),
            cache: Rc::clone(&self.cache),
            client: self.client.clone(),
            mono_family,
            ui_family,
            resolved_theme,
            font_size_u16,
            animations_frozen,
            cursor_blink_on: self.cursor_blink_on,
        };

        let bitlocker_modal = self.cache.borrow().engine.active_bitlocker_modal();
        if bitlocker_modal.is_some() {
            self.cache.borrow_mut().engine.cancel_ime();
        }
        let tree_modal = self.cache.borrow().engine.active_tree_modal_view();

        let bitlocker_open = bitlocker_modal.is_some();
        if let Some(ref data) = bitlocker_modal {
            self.last_bitlocker_modal = Some(data.clone());
        }
        let bl_p = motion::surface_presence_with_motion(
            "tui-bitlocker-modal-presence",
            bitlocker_open,
            motion::MODAL_OPEN,
            !animations_frozen,
            window,
            cx,
        );
        let show_bitlocker = bitlocker_open || (tree_modal.is_none() && bl_p > 0.005);
        if !show_bitlocker {
            self.last_bitlocker_modal = None;
        }

        let tree_open = !bitlocker_open && tree_modal.is_some();
        if let Some(ref data) = tree_modal {
            self.last_tree_modal = Some(data.clone());
        }
        let tree_p = motion::surface_presence_with_motion(
            "tui-tree-modal-presence",
            tree_open,
            motion::MODAL_OPEN,
            !animations_frozen,
            window,
            cx,
        );
        let show_tree = !bitlocker_open && (tree_open || (!show_bitlocker && tree_p > 0.005));
        if !tree_open && tree_p <= 0.005 {
            self.last_tree_modal = None;
        }

        let mut root = div()
            .id("tui-viewport")
            .test_support()
            .a11y_label(gpui::Role::Group, "tui-viewport", a11y_label)
            .relative()
            .size_full()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_copy_action))
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
            .on_mouse_move(cx.listener(Self::handle_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::handle_mouse_up))
            .on_scroll(cx.listener(Self::handle_scroll_wheel))
            .child(
                div()
                    .id("tui-editor-region")
                    .test_support()
                    .a11y_region("tui-editor-region", editor_label)
                    .size_full()
                    .child(viewport),
            );

        if show_bitlocker
            && let Some(modal) = bitlocker_modal.or_else(|| self.last_bitlocker_modal.clone())
        {
            let interactive = bitlocker_open;
            let palette = DesktopPalette::for_mode(if resolved_theme.is_dark() {
                ResolvedTheme::Dark
            } else {
                ResolvedTheme::Light
            });
            let scale_factor = window.scale_factor().max(1.0);
            let transparency_enabled = theme_global.transparency_enabled;
            let mono = theme_global.mono_font_family.clone();
            let ui = theme_global.ui_font_family.clone();

            let is_confirm_modal = matches!(modal, TuiBitlockerModal::Confirm { .. });
            let lock_icon = div()
                .w(gpui::px(14.0))
                .h(gpui::px(14.0))
                .flex()
                .items_center()
                .justify_center()
                .font_family(mono.clone())
                .text_size(gpui::px(14.0))
                .text_color(palette.text_secondary)
                .child("\u{EA75}");

            let card = match modal {
                TuiBitlockerModal::Password {
                    drive,
                    masked_display: mask,
                    error_message: err,
                    ..
                } => {
                    let slot_border = if err.is_some() {
                        palette.status_danger
                    } else {
                        palette.border_strong
                    };
                    let mut slot = div()
                        .w_full()
                        .min_h(gpui::px(48.0))
                        .py(gpui::px(12.0))
                        .px(gpui::px(14.0))
                        .bg(palette.bg_surface)
                        .border_1()
                        .border_color(slot_border)
                        .flex()
                        .items_center()
                        .gap(gpui::px(2.0));
                    if !mask.is_empty() {
                        slot = slot.child(
                            div()
                                .font_family(mono.clone())
                                .text_size(gpui::px(16.0))
                                .text_color(palette.text_primary)
                                .child(mask),
                        );
                    }
                    slot = slot.child(if interactive && self.cursor_blink_on {
                        div()
                            .w(gpui::px(2.0))
                            .h(gpui::px(20.0))
                            .bg(palette.text_primary)
                    } else {
                        div().w(gpui::px(2.0)).h(gpui::px(20.0))
                    });

                    let mut card = div()
                        .id(if interactive {
                            "tui-bitlocker-modal"
                        } else {
                            "tui-bitlocker-modal-exit"
                        })
                        .w(gpui::px(480.0))
                        .p(gpui::px(24.0))
                        .bg(palette.bg_workspace)
                        .border_1()
                        .border_color(palette.text_primary)
                        .flex()
                        .flex_col()
                        .gap(gpui::px(16.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(gpui::px(8.0))
                                        .child(lock_icon)
                                        .child(
                                            div()
                                                .font_family(mono.clone())
                                                .text_size(gpui::px(16.0))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(palette.text_primary)
                                                .child(format!("BitLocker · {drive}")),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .text_size(gpui::px(14.0))
                                        .text_color(palette.text_muted)
                                        .child(div().font_family(mono.clone()).child("48 "))
                                        .child(div().font_family(ui.clone()).child("位恢复密码")),
                                ),
                        )
                        .child(slot);
                    if let Some(err_text) = err {
                        card = card.child(
                            div()
                                .text_size(gpui::px(14.0))
                                .font_family(ui.clone())
                                .text_color(palette.status_danger)
                                .child(err_text),
                        );
                    }
                    card.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(gpui::px(14.0))
                            .text_color(palette.text_muted)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .child(div().font_family(mono.clone()).child("Enter "))
                                    .child(div().font_family(ui.clone()).child("解锁"))
                                    .child(div().font_family(mono).child("  ·  Esc "))
                                    .child(div().font_family(ui.clone()).child("取消")),
                            )
                            .child(div().font_family(ui).child("支持粘贴")),
                    )
                }
                TuiBitlockerModal::Confirm {
                    kind,
                    volumes,
                    prompt,
                    selected,
                    ..
                } => {
                    let vols = if volumes.is_empty() {
                        "全部可枚举加密卷".to_owned()
                    } else {
                        volumes.join(", ")
                    };
                    let (title_suffix, confirm_label) = match kind {
                        BitLockerRequestKind::Parameter => ("参数解锁", "确认解锁"),
                        _ => ("完整解密", "确认解密"),
                    };
                    let mut info_slot = div()
                        .w_full()
                        .py(gpui::px(12.0))
                        .px(gpui::px(14.0))
                        .bg(palette.bg_surface)
                        .border_1()
                        .border_color(palette.border_strong)
                        .flex()
                        .flex_col()
                        .gap(gpui::px(6.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(gpui::px(8.0))
                                .child(
                                    div()
                                        .font_family(ui.clone())
                                        .text_size(gpui::px(14.0))
                                        .text_color(palette.text_muted)
                                        .child("目标卷"),
                                )
                                .child(
                                    div()
                                        .font_family(mono.clone())
                                        .text_size(gpui::px(16.0))
                                        .text_color(palette.text_primary)
                                        .child(vols),
                                ),
                        );
                    if !prompt.trim().is_empty() {
                        info_slot = info_slot.child(
                            div()
                                .font_family(ui.clone())
                                .text_size(gpui::px(14.0))
                                .text_color(palette.text_secondary)
                                .child(prompt),
                        );
                    }

                    let mut confirm_btn = div()
                        .id(if interactive {
                            "tui-bitlocker-confirm-btn"
                        } else {
                            "tui-bitlocker-confirm-btn-exit"
                        })
                        .px(gpui::px(16.0))
                        .py(gpui::px(8.0))
                        .border_1()
                        .font_family(ui.clone())
                        .text_size(gpui::px(14.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .bg(if selected == 0 {
                            palette.accent_solid
                        } else {
                            palette.bg_surface
                        })
                        .border_color(if selected == 0 {
                            palette.accent_solid
                        } else {
                            palette.border_strong
                        })
                        .text_color(if selected == 0 {
                            palette.text_on_accent
                        } else {
                            palette.text_primary
                        })
                        .child(confirm_label);
                    let mut cancel_btn = div()
                        .id(if interactive {
                            "tui-bitlocker-cancel-btn"
                        } else {
                            "tui-bitlocker-cancel-btn-exit"
                        })
                        .px(gpui::px(16.0))
                        .py(gpui::px(8.0))
                        .border_1()
                        .font_family(ui.clone())
                        .text_size(gpui::px(14.0))
                        .bg(if selected == 1 {
                            palette.bg_item_active
                        } else {
                            palette.bg_surface
                        })
                        .border_color(if selected == 1 {
                            palette.accent_ink
                        } else {
                            palette.border_strong
                        })
                        .text_color(if selected == 1 {
                            palette.text_primary
                        } else {
                            palette.text_secondary
                        })
                        .child("取消");
                    if interactive {
                        confirm_btn = confirm_btn
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                if *hovered
                                    && this
                                        .cache
                                        .borrow_mut()
                                        .engine
                                        .select_bitlocker_confirm_option(0)
                                {
                                    cx.notify();
                                }
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    let actions =
                                        this.cache.borrow_mut().engine.confirm_bitlocker_modal();
                                    this.execute_actions(actions, window, cx);
                                    cx.notify();
                                }),
                            );
                        cancel_btn = cancel_btn
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                if *hovered
                                    && this
                                        .cache
                                        .borrow_mut()
                                        .engine
                                        .select_bitlocker_confirm_option(1)
                                {
                                    cx.notify();
                                }
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    let actions =
                                        this.cache.borrow_mut().engine.cancel_bitlocker_modal();
                                    this.execute_actions(actions, window, cx);
                                    cx.notify();
                                }),
                            );
                    }

                    let mut card = div()
                        .id(if interactive {
                            "tui-bitlocker-modal"
                        } else {
                            "tui-bitlocker-modal-exit"
                        })
                        .w(gpui::px(480.0))
                        .p(gpui::px(24.0))
                        .bg(palette.bg_workspace)
                        .border_1()
                        .border_color(palette.text_primary)
                        .flex()
                        .flex_col()
                        .gap(gpui::px(16.0));
                    if interactive {
                        card =
                            card.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                    }
                    card.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(gpui::px(8.0))
                                    .child(lock_icon)
                                    .child(
                                        div()
                                            .font_family(ui.clone())
                                            .text_size(gpui::px(16.0))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(palette.text_primary)
                                            .child(format!("BitLocker · {title_suffix}")),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(ui.clone())
                                    .text_size(gpui::px(14.0))
                                    .text_color(palette.text_muted)
                                    .child("需人工确认"),
                            ),
                    )
                    .child(info_slot)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(gpui::px(12.0))
                            .child(cancel_btn)
                            .child(confirm_btn),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .text_size(gpui::px(14.0))
                            .text_color(palette.text_muted)
                            .child(div().font_family(mono.clone()).child("←→ "))
                            .child(div().font_family(ui.clone()).child("切换"))
                            .child(div().font_family(mono.clone()).child("  ·  Enter "))
                            .child(div().font_family(ui.clone()).child("确认"))
                            .child(div().font_family(mono).child("  ·  Esc "))
                            .child(div().font_family(ui).child("关闭")),
                    )
                }
            };
            let animated_card =
                motion::apply_modal_motion(card, bl_p, scale_factor, palette.craft_stack_shadows());
            let scrim_spec = tui_modal_scrim_spec(&palette, bl_p);
            let mut scrim = render_frosted_scrim(
                if interactive {
                    "tui-bitlocker-scrim"
                } else {
                    "tui-bitlocker-scrim-exit"
                },
                scrim_spec,
                palette.bg_scrim,
                transparency_enabled,
                scale_factor,
            )
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .child(animated_card);
            if interactive {
                scrim = scrim
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if is_confirm_modal
                                && this.cache.borrow_mut().engine.dismiss_bitlocker_modal()
                            {
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_move(|_, _, cx| cx.stop_propagation())
                    .on_scroll(|_, _, cx| cx.stop_propagation());
            }
            root = root.child(scrim);
        } else if show_tree && let Some(modal) = tree_modal.or_else(|| self.last_tree_modal.clone())
        {
            let interactive = tree_open;
            let palette = DesktopPalette::for_mode(if resolved_theme.is_dark() {
                ResolvedTheme::Dark
            } else {
                ResolvedTheme::Light
            });
            let scale_factor = window.scale_factor().max(1.0);
            let transparency_enabled = theme_global.transparency_enabled;
            let mono = theme_global.mono_font_family.clone();
            let ui = theme_global.ui_font_family.clone();

            let card = match modal {
                TreeModalState::ConfirmNavigate { selected, .. } => {
                    const OPTIONS: [&str; 3] = ["直接回退", "总结后回退", "自定义提示词总结"];
                    let rail_y = motion::snap_device_px(
                        transition(
                            "tui-tree-modal-rail-y",
                            (selected.min(2) as f32) * 32.0,
                            Transition::new(motion::FAST).ease(motion::ease_in_out()),
                            window,
                            cx,
                        ),
                        scale_factor,
                    );
                    let mut list = div()
                        .relative()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(gpui::px(2.0));
                    for (opt_idx, label) in OPTIONS.iter().enumerate() {
                        let is_sel = opt_idx == selected;
                        let rail_spacer = div().w(gpui::px(3.0)).h(gpui::px(30.0));
                        let mut marker = div()
                            .w(gpui::px(22.0))
                            .h(gpui::px(30.0))
                            .pl(gpui::px(8.0))
                            .flex()
                            .items_center();
                        if is_sel {
                            marker = marker.child(
                                div()
                                    .font_family(mono.clone())
                                    .text_size(gpui::px(14.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(palette.accent_ink)
                                    .child("›"),
                            );
                        }
                        let mut item_row = div()
                            .id((
                                if interactive {
                                    "tui-tree-modal-opt"
                                } else {
                                    "tui-tree-modal-opt-exit"
                                },
                                opt_idx,
                            ))
                            .w_full()
                            .h(gpui::px(30.0))
                            .pr(gpui::px(14.0))
                            .flex()
                            .items_center()
                            .child(rail_spacer)
                            .child(marker)
                            .child(
                                div()
                                    .font_family(ui.clone())
                                    .text_size(gpui::px(14.0))
                                    .font_weight(if is_sel {
                                        gpui::FontWeight::SEMIBOLD
                                    } else {
                                        gpui::FontWeight::NORMAL
                                    })
                                    .text_color(if is_sel {
                                        palette.text_primary
                                    } else {
                                        palette.text_secondary
                                    })
                                    .child(*label),
                            );
                        if interactive {
                            item_row = item_row
                                .on_hover(cx.listener(move |this, hovered, _, cx| {
                                    if *hovered
                                        && this
                                            .cache
                                            .borrow_mut()
                                            .engine
                                            .hover_tree_modal_option(opt_idx)
                                    {
                                        cx.notify();
                                    }
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        let actions = this
                                            .cache
                                            .borrow_mut()
                                            .engine
                                            .select_tree_modal_option(opt_idx);
                                        this.execute_actions(actions, window, cx);
                                        cx.notify();
                                    }),
                                );
                        }
                        if is_sel {
                            item_row = item_row.bg(palette.bg_item_active);
                        }
                        list = list.child(item_row);
                    }
                    list = list.child(
                        div()
                            .absolute()
                            .left_0()
                            .top(gpui::px(rail_y))
                            .w(gpui::px(3.0))
                            .h(gpui::px(30.0))
                            .bg(palette.accent_ink),
                    );

                    // Strict `cst-pilot-desktop.pen` `SdLZG` layout with 5-tier font scale (`12/14px`)
                    let mut modal_card = div()
                        .id(if interactive {
                            "tui-tree-confirm-modal"
                        } else {
                            "tui-tree-confirm-modal-exit"
                        })
                        .w(gpui::px(360.0))
                        .pt(gpui::px(12.0))
                        .pb(gpui::px(10.0))
                        .bg(palette.bg_surface)
                        .border_1()
                        .border_color(palette.border_strong)
                        .flex()
                        .flex_col()
                        .gap(gpui::px(8.0));
                    if interactive {
                        modal_card = modal_card
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                    }
                    modal_card
                        .child(
                            div()
                                .w_full()
                                .px(gpui::px(14.0))
                                .pb(gpui::px(8.0))
                                .border_b_1()
                                .border_color(palette.border_subtle)
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .font_family(ui.clone())
                                        .text_size(gpui::px(14.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(palette.text_primary)
                                        .child("分支回退"),
                                )
                                .child(
                                    div()
                                        .font_family(ui.clone())
                                        .text_size(gpui::px(12.0))
                                        .text_color(palette.text_muted)
                                        .child("是否总结离开分支"),
                                ),
                        )
                        .child(list)
                        .child(
                            div()
                                .w_full()
                                .pt(gpui::px(6.0))
                                .px(gpui::px(14.0))
                                .border_t_1()
                                .border_color(palette.border_subtle)
                                .flex()
                                .items_center()
                                .text_size(gpui::px(12.0))
                                .text_color(palette.text_muted)
                                .child(div().font_family(mono.clone()).child("↑↓ "))
                                .child(div().font_family(ui.clone()).child("选择"))
                                .child(div().font_family(mono.clone()).child(" · Enter "))
                                .child(div().font_family(ui.clone()).child("确认"))
                                .child(div().font_family(mono).child(" · Esc "))
                                .child(div().font_family(ui).child("返回")),
                        )
                }
                TreeModalState::CustomSummaryInput { instructions, .. } => {
                    let mut input_slot = div()
                        .mx(gpui::px(14.0))
                        .min_h(gpui::px(36.0))
                        .px(gpui::px(10.0))
                        .py(gpui::px(6.0))
                        .bg(palette.bg_workspace)
                        .border_1()
                        .border_color(palette.accent_ink)
                        .flex()
                        .items_center()
                        .gap(gpui::px(2.0));
                    if instructions.is_empty() {
                        input_slot = input_slot
                            .child(if interactive && self.cursor_blink_on {
                                div()
                                    .w(gpui::px(2.0))
                                    .h(gpui::px(16.0))
                                    .bg(palette.text_primary)
                            } else {
                                div().w(gpui::px(2.0)).h(gpui::px(16.0))
                            })
                            .child(
                                div()
                                    .font_family(ui.clone())
                                    .text_size(gpui::px(14.0))
                                    .text_color(palette.text_muted)
                                    .child("输入聚焦要点，留空按默认规则总结…"),
                            );
                    } else {
                        input_slot = input_slot
                            .child(
                                div()
                                    .font_family(ui.clone())
                                    .text_size(gpui::px(14.0))
                                    .text_color(palette.text_primary)
                                    .child(instructions),
                            )
                            .child(if interactive && self.cursor_blink_on {
                                div()
                                    .w(gpui::px(2.0))
                                    .h(gpui::px(16.0))
                                    .bg(palette.text_primary)
                            } else {
                                div().w(gpui::px(2.0)).h(gpui::px(16.0))
                            });
                    }

                    let mut modal_card = div()
                        .id(if interactive {
                            "tui-tree-custom-summary-modal"
                        } else {
                            "tui-tree-custom-summary-modal-exit"
                        })
                        .w(gpui::px(420.0))
                        .pt(gpui::px(12.0))
                        .pb(gpui::px(10.0))
                        .bg(palette.bg_surface)
                        .border_1()
                        .border_color(palette.border_strong)
                        .flex()
                        .flex_col()
                        .gap(gpui::px(10.0));
                    if interactive {
                        modal_card = modal_card
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                    }
                    modal_card
                        .child(
                            div()
                                .w_full()
                                .px(gpui::px(14.0))
                                .pb(gpui::px(8.0))
                                .border_b_1()
                                .border_color(palette.border_subtle)
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .font_family(ui.clone())
                                        .text_size(gpui::px(14.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(palette.text_primary)
                                        .child("自定义总结提示词"),
                                )
                                .child(
                                    div()
                                        .font_family(ui.clone())
                                        .text_size(gpui::px(12.0))
                                        .text_color(palette.text_muted)
                                        .child("总结离开分支"),
                                ),
                        )
                        .child(input_slot)
                        .child(
                            div()
                                .w_full()
                                .pt(gpui::px(6.0))
                                .px(gpui::px(14.0))
                                .border_t_1()
                                .border_color(palette.border_subtle)
                                .flex()
                                .items_center()
                                .text_size(gpui::px(12.0))
                                .text_color(palette.text_muted)
                                .child(div().font_family(mono.clone()).child("Enter "))
                                .child(div().font_family(ui.clone()).child("执行总结"))
                                .child(div().font_family(mono).child(" · Esc "))
                                .child(div().font_family(ui).child("返回三选一")),
                        )
                }
                TreeModalState::None | TreeModalState::Navigating { .. } => unreachable!(),
            };

            let animated_card = motion::apply_modal_motion(
                card,
                tree_p,
                scale_factor,
                palette.craft_stack_shadows(),
            );
            let scrim_spec = tui_modal_scrim_spec(&palette, tree_p);
            let mut scrim = render_frosted_scrim(
                if interactive {
                    "tui-tree-modal-scrim"
                } else {
                    "tui-tree-modal-scrim-exit"
                },
                scrim_spec,
                palette.bg_scrim,
                transparency_enabled,
                scale_factor,
            )
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .child(animated_card);
            if interactive {
                scrim = scrim
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            if this.cache.borrow_mut().engine.dismiss_tree_modal() {
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_move(|_, _, cx| cx.stop_propagation())
                    .on_scroll(|_, _, cx| cx.stop_propagation());
            }
            root = root.child(scrim);
        }

        root
    }
}

/// Builds the theme-aware frosted scrim spec for TUI Level 2 overlays (`IoYJe > oJKiY > zW9Yc`):
/// reads `$bg-scrim` (`#111114` light / `#09090D` dark) instead of hardcoded `#040406`.
fn tui_modal_scrim_spec(palette: &DesktopPalette, opacity: f32) -> FrostedGlassSpec {
    FrostedGlassSpec {
        blur_px: 14.0,
        refract_px: 0.0,
        vibrancy: 1.02,
        grain: 0.0,
        tint_rgb: palette.bg_scrim_rgb,
        tint_opacity: match palette.mode {
            ResolvedTheme::Dark => 0.36,
            ResolvedTheme::Light => palette.bg_scrim_opacity,
        },
        specular: 0.0,
        corner_radius_px: 0.0,
        opacity,
    }
}

fn map_gpui_key(key: &str, key_char: Option<&str>, mods: &gpui::Modifiers) -> Option<TuiKey> {
    let ctrl = mods.control || mods.platform;
    if ctrl && !mods.alt {
        return match key {
            "a" => Some(TuiKey::CtrlA),
            "c" if mods.shift => Some(TuiKey::CtrlShiftC),
            "c" => Some(TuiKey::CtrlC),
            "x" => Some(TuiKey::CtrlX),
            "v" => Some(TuiKey::CtrlV),
            "e" => Some(TuiKey::End),
            "h" => Some(TuiKey::Backspace),
            "d" => Some(TuiKey::Delete),
            "w" => Some(TuiKey::CtrlW),
            "u" => Some(TuiKey::CtrlU),
            "k" => Some(TuiKey::CtrlK),
            "backspace" => Some(TuiKey::CtrlBackspace),
            "delete" => Some(TuiKey::CtrlDelete),
            "home" => Some(TuiKey::CtrlHome),
            "end" => Some(TuiKey::CtrlEnd),
            "left" => Some(TuiKey::CtrlLeft),
            "right" => Some(TuiKey::CtrlRight),
            "enter" => Some(TuiKey::CtrlEnter),
            "up" => Some(TuiKey::CtrlUp),
            "down" => Some(TuiKey::CtrlDown),
            "=" | "+" => Some(TuiKey::FontIncrease),
            "-" | "_" => Some(TuiKey::FontDecrease),
            "0" => Some(TuiKey::FontReset),
            _ => None,
        };
    }
    if mods.alt && !ctrl {
        return match key {
            "q" => Some(TuiKey::AltQ),
            "up" => Some(TuiKey::AltUp),
            "down" => Some(TuiKey::AltDown),
            "left" | "b" => Some(TuiKey::CtrlLeft),
            "right" | "f" => Some(TuiKey::CtrlRight),
            "backspace" => Some(TuiKey::CtrlBackspace),
            "d" => Some(TuiKey::CtrlDelete),
            _ => None,
        };
    }
    if mods.alt {
        return None;
    }
    match key {
        "enter" if mods.shift => Some(TuiKey::ShiftEnter),
        "enter" => Some(TuiKey::Enter),
        "tab" if mods.shift => Some(TuiKey::ShiftTab),
        "tab" => Some(TuiKey::Tab),
        "backspace" => Some(TuiKey::Backspace),
        "delete" => Some(TuiKey::Delete),
        "escape" => Some(TuiKey::Escape),
        "f6" => Some(TuiKey::BrowseAction {
            reverse: mods.shift,
        }),
        "up" => Some(TuiKey::Up),
        "down" => Some(TuiKey::Down),
        "left" => Some(TuiKey::Left),
        "right" => Some(TuiKey::Right),
        "home" => Some(TuiKey::Home),
        "end" => Some(TuiKey::End),
        "pageup" => Some(TuiKey::PageUp),
        "pagedown" => Some(TuiKey::PageDown),
        "space" => Some(TuiKey::Char(' ')),
        _ => {
            if let Some(ch_str) = key_char
                && ch_str.chars().count() == 1
                && let Some(ch) = ch_str.chars().next()
                && !ch.is_control()
            {
                return Some(TuiKey::Char(ch));
            }
            if key.chars().count() == 1
                && let Some(ch) = key.chars().next()
                && !ch.is_control()
            {
                let out = if mods.shift {
                    ch.to_ascii_uppercase()
                } else {
                    ch
                };
                return Some(TuiKey::Char(out));
            }
            None
        }
    }
}

fn is_supported_image_extension(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .is_some_and(|ext| matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp"))
}

#[cfg(test)]
mod tests {
    use super::{DesktopPalette, tui_modal_scrim_spec};

    #[test]
    fn t07_tui_modal_scrim_reads_theme_bg_scrim_tokens() {
        let dark = DesktopPalette::dark();
        let dark_spec = tui_modal_scrim_spec(&dark, 1.0);
        assert_eq!(dark_spec.tint_rgb, dark.bg_scrim_rgb);
        assert!((dark_spec.tint_rgb[0] - 9.0 / 255.0).abs() < 1e-6);
        assert!((dark_spec.tint_rgb[1] - 9.0 / 255.0).abs() < 1e-6);
        assert!((dark_spec.tint_rgb[2] - 13.0 / 255.0).abs() < 1e-6);
        assert!((dark_spec.tint_opacity - 0.36).abs() < 1e-6);
        assert_eq!(dark_spec.blur_px, 14.0);

        let light = DesktopPalette::light();
        let light_spec = tui_modal_scrim_spec(&light, 0.75);
        assert_eq!(light_spec.tint_rgb, light.bg_scrim_rgb);
        assert!((light_spec.tint_rgb[0] - 17.0 / 255.0).abs() < 1e-6);
        assert!((light_spec.tint_rgb[1] - 17.0 / 255.0).abs() < 1e-6);
        assert!((light_spec.tint_rgb[2] - 20.0 / 255.0).abs() < 1e-6);
        assert!((light_spec.tint_opacity - light.bg_scrim_opacity).abs() < 1e-6);
        assert_eq!(light_spec.opacity, 0.75);
    }
}
