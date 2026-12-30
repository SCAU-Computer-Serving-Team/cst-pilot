pub mod composer;
pub mod image_viewer;
pub mod markdown_view;
pub mod message_list;
pub mod model_picker;
pub mod queue_bar;
pub mod turn_segments;

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use cst_client::{ClientHandle, DraftKey, OutboxItemState};
use gpui_kit::assets::IconName;
use gpui_kit::base::{ElementExt as _, FocusTrapElement};
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, ParentElement, PathBuilder, Pixels, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, TestSupportExt, Window, canvas, div,
    linear_color_stop, linear_gradient, point, px, rgba,
};

use crate::accessibility::A11yElementExt as _;
use crate::background::{
    FrostedGlassSpec, SkyPreset, render_frosted_scrim, render_frosted_surface,
    render_sky_background_rounded,
};
use crate::theme::kbd_focus::{KbdTone, use_dialog_action_nav};
use crate::theme::{
    DesktopThemeGlobal, apply_scale, cjk_inline_label, height, layout, motion, radius, scale, space,
};
use crate::workbench::composer::{ComposerHostEvent, ComposerView, SlashNavigationTarget};
use crate::workbench::image_viewer::{
    LightboxImageTarget, LightboxQueueNav, gpui_image_from_handle,
    render_image_lightbox_modal_inert, render_image_lightbox_modal_with_nav,
};
use crate::workbench::message_list::{MessageListEvent, MessageListView, latest_forkable_entry_id};
use crate::workbench::queue_bar::VisibleQueueItem;

#[derive(Debug, Clone)]
pub enum WorkbenchEvent {
    ActivatedSession {
        session_id: String,
        /// `true` only when a brand-new session was created by submitting from the Home composer
        /// (`motion-first-turn`); `false` when navigating to an existing session.
        from_home_submit: bool,
    },
    MissingCredentials {
        provider: String,
    },
    OpenSlashRoute {
        target: SlashNavigationTarget,
        from_keyboard: bool,
    },
    OpenAccountPage,
    OpenSessionInsights(Option<String>),
    CancelBranchSummary(String),
    VoicePackNotInstalled,
    LightboxChanged,
    WorkspaceError(String),
    TopNotice(String),
}

#[derive(Debug, Clone)]
enum PendingDraftOverwriteAction {
    QueueItem {
        session_id: String,
        item: VisibleQueueItem,
        version: u64,
    },
    OutboxItem {
        session_id: String,
        client_message_id: String,
    },
}

#[derive(Debug, Clone)]
struct PendingEditDraftConfirm {
    action: PendingDraftOverwriteAction,
    revision: u64,
    prior_focus: Option<FocusHandle>,
}

pub struct WorkbenchView {
    client: ClientHandle,
    active_session_id: Option<String>,
    sidebar_collapsed: bool,
    sky_time: f32,
    welcome_stagger_start: Option<Instant>,
    welcome_stagger_done: bool,
    home_enter: Option<motion::HomeEnterSample>,
    chat_enter: Option<motion::ChatEnterSample>,
    title_reveal: motion::SurfaceReveal,
    home_composer: Entity<ComposerView>,
    session_composer: Entity<ComposerView>,
    home_composer_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    session_composer_slot_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    message_list: Entity<MessageListView>,
    header_menu_open: bool,
    header_more_focus: FocusHandle,
    header_menu_prior_focus: Option<FocusHandle>,
    pending_edit_confirm: Option<PendingEditDraftConfirm>,
    edit_confirm_trap_focus: FocusHandle,
    edit_confirm_keep_focus: FocusHandle,
    edit_confirm_overwrite_focus: FocusHandle,
    lightbox: Option<LightboxImageTarget>,
    last_lightbox: Option<LightboxImageTarget>,
    lightbox_trap_focus: FocusHandle,
    lightbox_close_focus: FocusHandle,
    ai_rename_in_flight: HashMap<String, Instant>,
    ai_rename_reveals: HashMap<String, (String, Instant)>,
    ai_rename_optimistic_titles: HashMap<String, String>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<WorkbenchEvent> for WorkbenchView {}

impl WorkbenchView {
    pub fn new(client: ClientHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let home_composer =
            cx.new(|cx| ComposerView::new(client.clone(), DraftKey::NewSession, window, cx));
        let initial_sid = client.with_workspace(|ws| ws.active_session_id().map(str::to_owned));
        let initial_session_key = DraftKey::Session(initial_sid.clone().unwrap_or_default());
        let session_composer =
            cx.new(|cx| ComposerView::new(client.clone(), initial_session_key, window, cx));
        let message_list = cx.new(|_| MessageListView::new(client.clone()));
        if initial_sid.is_some() {
            let sid_clone = initial_sid.clone();
            message_list.update(cx, |ml, cx| ml.set_session_id(sid_clone, cx));
        }

        let header_more_focus = cx.focus_handle();
        let edit_confirm_trap_focus = cx.focus_handle();
        let edit_confirm_keep_focus = cx.focus_handle();
        let edit_confirm_overwrite_focus = cx.focus_handle();
        let lightbox_trap_focus = cx.focus_handle();
        let lightbox_close_focus = cx.focus_handle();

        let sub_home = cx.subscribe_in(&home_composer, window, Self::on_composer_event);
        let sub_sess = cx.subscribe_in(&session_composer, window, Self::on_composer_event);
        let sub_list = cx.subscribe_in(&message_list, window, Self::on_message_list_event);

        let welcome_stagger_done = initial_sid.is_some();

        Self {
            client,
            active_session_id: initial_sid,
            sidebar_collapsed: false,
            sky_time: 0.0,
            welcome_stagger_start: None,
            welcome_stagger_done,
            home_enter: None,
            chat_enter: None,
            title_reveal: motion::SurfaceReveal::default(),
            home_composer,
            session_composer,
            home_composer_bounds: Rc::new(Cell::new(None)),
            session_composer_slot_bounds: Rc::new(Cell::new(None)),
            message_list,
            header_menu_open: false,
            header_more_focus,
            header_menu_prior_focus: None,
            pending_edit_confirm: None,
            edit_confirm_trap_focus,
            edit_confirm_keep_focus,
            edit_confirm_overwrite_focus,
            lightbox: None,
            last_lightbox: None,
            lightbox_trap_focus,
            lightbox_close_focus,
            ai_rename_in_flight: HashMap::new(),
            ai_rename_reveals: HashMap::new(),
            ai_rename_optimistic_titles: HashMap::new(),
            _subscriptions: vec![sub_home, sub_sess, sub_list],
        }
    }

    pub fn home_composer(&self) -> &Entity<ComposerView> {
        &self.home_composer
    }

    pub fn session_composer(&self) -> &Entity<ComposerView> {
        &self.session_composer
    }

    pub fn active_composer(&self) -> &Entity<ComposerView> {
        if self.active_session_id.is_some() {
            &self.session_composer
        } else {
            &self.home_composer
        }
    }

    pub fn sync_voice_settings(
        &mut self,
        settings: cst_client::VoiceSettingsDto,
        config_error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.home_composer.update(cx, |c, cx| {
            c.sync_voice_settings(settings.clone(), config_error.clone(), cx)
        });
        self.session_composer.update(cx, |c, cx| {
            c.sync_voice_settings(settings, config_error, cx)
        });
    }

    pub fn cancel_voice_recording_all(&mut self, cx: &mut Context<Self>) -> bool {
        let a = self
            .home_composer
            .update(cx, |c, cx| c.cancel_voice_all(cx));
        let b = self
            .session_composer
            .update(cx, |c, cx| c.cancel_voice_all(cx));
        a || b
    }

    pub fn has_active_popover_or_edit(&self, cx: &gpui::App) -> bool {
        self.header_menu_open
            || self.has_modal()
            || self.message_list.read(cx).inline_edit_textarea().is_some()
            || self
                .active_composer()
                .read(cx)
                .has_open_popover_or_completion()
    }

    pub fn zeroize_secret_inputs(&mut self, cx: &mut Context<Self>) {
        self.message_list
            .update(cx, MessageListView::zeroize_secret_inputs);
    }

    pub fn set_branch_summarizing_sessions(
        &mut self,
        sessions: &std::collections::BTreeSet<String>,
        cx: &mut Context<Self>,
    ) {
        self.message_list.update(cx, |ml, cx| {
            ml.set_branch_summarizing_sessions(sessions, cx)
        });
    }

    pub fn message_list(&self) -> &Entity<MessageListView> {
        &self.message_list
    }

    pub fn has_lightbox(&self) -> bool {
        self.lightbox.is_some()
    }

    pub(crate) fn has_modal(&self) -> bool {
        self.lightbox.is_some() || self.pending_edit_confirm.is_some()
    }

    pub(crate) fn has_visual_modal(&self) -> bool {
        self.has_modal() || self.last_lightbox.is_some()
    }

    pub fn mark_left_home_route(&mut self) {
        self.welcome_stagger_done = true;
    }

    pub fn is_welcome_stagger_done(&self) -> bool {
        self.welcome_stagger_done
    }

    pub(crate) fn bound_session_id(&self) -> Option<&str> {
        self.active_session_id.as_deref()
    }

    pub(crate) fn set_route_transition_samples(
        &mut self,
        home_enter: Option<motion::HomeEnterSample>,
        chat_enter: Option<motion::ChatEnterSample>,
    ) {
        self.home_enter = home_enter;
        self.chat_enter = chat_enter;
    }

    pub fn set_sidebar_collapsed(&mut self, collapsed: bool) {
        self.sidebar_collapsed = collapsed;
    }

    pub fn sync_ai_rename_state(
        &mut self,
        in_flight: &HashMap<String, Instant>,
        reveals: &HashMap<String, (String, Instant)>,
        optimistic_titles: &HashMap<String, String>,
        cx: &mut Context<Self>,
    ) {
        if self.ai_rename_in_flight != *in_flight
            || self.ai_rename_reveals != *reveals
            || self.ai_rename_optimistic_titles != *optimistic_titles
        {
            self.ai_rename_in_flight.clone_from(in_flight);
            self.ai_rename_reveals.clone_from(reveals);
            self.ai_rename_optimistic_titles
                .clone_from(optimistic_titles);
            cx.notify();
        }
    }

    pub fn sync_route_and_sky(
        &mut self,
        session_id: Option<String>,
        sky_time: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sky_time = sky_time;
        if self.active_session_id != session_id {
            let switching_sessions = self.active_session_id.is_some() && session_id.is_some();
            if session_id.is_some() {
                self.welcome_stagger_done = true;
            }
            self.active_session_id = session_id.clone();
            if switching_sessions {
                self.title_reveal.start(motion::FAST, 4.0, 0.25, cx);
            } else {
                self.title_reveal.clear();
            }
            self.header_menu_open = false;
            self.header_menu_prior_focus = None;
            self.pending_edit_confirm = None;
            self.message_list
                .update(cx, |ml, cx| ml.set_session_id(session_id.clone(), cx));
            if let Some(sid) = session_id {
                let next_key = DraftKey::Session(sid);
                self.home_composer.update(cx, |comp, cx| {
                    comp.handle_external_draft_switch(&next_key, window, cx)
                });
                self.session_composer
                    .update(cx, |comp, cx| comp.set_draft_key(next_key, window, cx));
            } else {
                self.session_composer.update(cx, |comp, cx| {
                    comp.handle_external_draft_switch(&DraftKey::NewSession, window, cx)
                });
                self.home_composer
                    .update(cx, |comp, cx| comp.cancel_voice_all(cx));
            }
        }
    }

    pub fn prefill_session_composer(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owned = text.to_owned();
        self.session_composer.update(cx, |comp, cx| {
            let key = comp.draft_key().clone();
            self.client.with_workspace_mut(|ws| {
                let d = ws.draft_mut(key);
                d.cursor_char_offset = owned.chars().count();
                d.text = owned;
                d.tokens.clear();
                d.images.clear();
            });
            comp.reconcile_external_draft_changes(window, cx);
            comp.focus_handle(cx).focus(window, cx);
            cx.notify();
        });
    }

    pub fn session_composer_focus(&self, cx: &gpui::App) -> FocusHandle {
        self.session_composer.read(cx).focus_handle(cx)
    }

    /// Scrolls to `entry_id` inside `session_id` and highlights matched text briefly (`~1.8s`).
    pub fn locate_entry(
        &mut self,
        session_id: String,
        entry_id: String,
        query: String,
        cx: &mut Context<Self>,
    ) {
        self.message_list.update(cx, |ml, cx| {
            ml.locate_entry(session_id, entry_id, query, cx)
        });
    }

    pub fn focus_primary_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.has_modal() {
            return false;
        }
        if self.header_menu_open {
            self.header_menu_open = false;
            self.header_menu_prior_focus = None;
        }
        if self.active_session_id.is_some() {
            if let Some(inline_ta) = self.message_list.read(cx).inline_edit_textarea() {
                inline_ta.update(cx, |st, cx| st.focus(window, cx));
                cx.notify();
                return true;
            }
            self.session_composer
                .update(cx, |comp, cx| comp.focus_input(window, cx));
        } else {
            self.home_composer
                .update(cx, |comp, cx| comp.focus_input(window, cx));
        }
        cx.notify();
        true
    }

    pub fn header_more_focus(&self) -> FocusHandle {
        self.header_more_focus.clone()
    }

    pub fn dismiss_composer_popovers(&mut self, cx: &mut Context<Self>) -> bool {
        let mut closed = false;
        if self.header_menu_open {
            self.header_menu_open = false;
            self.header_menu_prior_focus = None;
            closed = true;
            cx.notify();
        }
        closed |= self
            .home_composer
            .update(cx, |comp, cx| comp.close_floating_popovers(cx));
        closed |= self
            .session_composer
            .update(cx, |comp, cx| comp.close_floating_popovers(cx));
        closed
    }

    /// Dismisses the single topmost open workbench surface (`HUkqs` header menu -> draft-overwrite confirm -> `lightbox` -> active `ComposerView` popovers)
    /// and restores focus within 1 frame.
    pub fn dismiss_topmost_surface(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.header_menu_open {
            self.header_menu_open = false;
            if let Some(prev) = self.header_menu_prior_focus.take() {
                prev.focus(window, cx);
            } else {
                self.header_more_focus.focus(window, cx);
            }
            cx.notify();
            return true;
        }
        if let Some(pending) = self.pending_edit_confirm.take() {
            if let Some(prev) = pending.prior_focus {
                prev.focus(window, cx);
            }
            cx.notify();
            return true;
        }
        if let Some(target) = self.lightbox.take() {
            if let Some(prev) = target.prior_focus {
                prev.focus(window, cx);
            }
            cx.emit(WorkbenchEvent::LightboxChanged);
            cx.notify();
            return true;
        }
        if self
            .message_list
            .update(cx, |ml, cx| ml.dismiss_inline_edit(window, cx))
        {
            return true;
        }
        if self
            .message_list
            .update(cx, |ml, cx| ml.dismiss_runbook_confirm(window, cx))
        {
            return true;
        }
        if self.active_session_id.is_some() {
            self.session_composer
                .update(cx, |comp, cx| comp.dismiss_topmost_popover(window, cx))
        } else {
            self.home_composer
                .update(cx, |comp, cx| comp.dismiss_topmost_popover(window, cx))
        }
    }

    pub fn open_model_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.has_modal() {
            return false;
        }
        let composer = if self.active_session_id.is_some() {
            self.session_composer.clone()
        } else {
            self.home_composer.clone()
        };
        if composer.update(cx, |comp, cx| comp.is_ime_composing(window, cx)) {
            return false;
        }
        if self.header_menu_open {
            self.header_menu_open = false;
            self.header_menu_prior_focus = None;
        }
        composer.update(cx, |comp, cx| comp.open_model_picker_shortcut(window, cx))
    }

    pub fn blur_focused_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let composer = if self.active_session_id.is_some() {
            self.session_composer.clone()
        } else {
            self.home_composer.clone()
        };
        composer.update(cx, |comp, cx| comp.blur_if_focused(window, cx))
    }

    pub fn abort_active_streaming(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(sid) = self.active_session_id.clone() else {
            return false;
        };
        let is_running = self
            .client
            .snapshot()
            .loaded_sessions
            .get(&sid)
            .is_some_and(|s| s.running);
        if !is_running {
            return false;
        }
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            if let Err(err) = client.abort_session(sid).await {
                let _ = weak.update(cx, |_, cx| {
                    cx.emit(WorkbenchEvent::WorkspaceError(err.to_string()));
                });
            }
        })
        .detach();
        true
    }

    fn open_lightbox(
        &mut self,
        target: LightboxImageTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.header_menu_open = false;
        self.lightbox = Some(target);
        self.lightbox_close_focus.focus(window, cx);
        cx.emit(WorkbenchEvent::LightboxChanged);
        cx.notify();
    }

    fn execute_overwrite_action(
        &mut self,
        action: PendingDraftOverwriteAction,
        revision: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            PendingDraftOverwriteAction::QueueItem {
                session_id,
                item,
                version,
            } => {
                self.session_composer.update(cx, |comp, cx| {
                    comp.execute_queue_item_backfill(session_id, item, version, window, cx);
                });
            }
            PendingDraftOverwriteAction::OutboxItem {
                session_id,
                client_message_id,
            } => match self.client.edit_outbox_item_at_revision(
                Some(&session_id),
                &client_message_id,
                revision,
            ) {
                Ok(_) => {
                    self.session_composer.update(cx, |comp, cx| {
                        comp.cancel_voice_all(cx);
                        comp.reconcile_external_draft_changes(window, cx);
                        comp.focus_handle(cx).focus(window, cx);
                        cx.notify();
                    });
                }
                Err(err) => cx.emit(WorkbenchEvent::WorkspaceError(err.to_string())),
            },
        }
        cx.notify();
    }

    fn request_draft_overwrite_or_run(
        &mut self,
        action: PendingDraftOverwriteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = self.session_composer.read(cx).draft_key();
        let revision = self.client.with_workspace(|ws| ws.draft_edit_revision(key));
        let has_draft = self.session_composer.read(cx).has_unsent_draft_content(cx);
        if has_draft {
            self.header_menu_open = false;
            self.pending_edit_confirm = Some(PendingEditDraftConfirm {
                action,
                revision,
                prior_focus: window.focused(cx),
            });
            self.edit_confirm_keep_focus.focus(window, cx);
            cx.notify();
        } else {
            self.execute_overwrite_action(action, revision, window, cx);
        }
    }

    fn submission_is_current(&self, sid: &str) -> bool {
        self.client
            .with_workspace(|ws| ws.active_session_id() == Some(sid))
    }

    fn on_composer_event(
        &mut self,
        composer: &Entity<ComposerView>,
        event: &ComposerHostEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ComposerHostEvent::SubmittedToSession { session_id } => {
                if !self.submission_is_current(session_id) {
                    return;
                }
                if self.active_session_id.as_deref() != Some(session_id.as_str()) {
                    let from_home_submit =
                        composer == &self.home_composer && self.active_session_id.is_none();
                    if from_home_submit {
                        self.message_list.update(cx, |ml, _| {
                            ml.mark_first_turn_session(session_id.clone());
                        });
                    }
                    self.sync_route_and_sky(Some(session_id.clone()), self.sky_time, window, cx);
                    cx.emit(WorkbenchEvent::ActivatedSession {
                        session_id: session_id.clone(),
                        from_home_submit,
                    });
                } else {
                    self.message_list
                        .update(cx, |ml, cx| ml.scroll_to_bottom_and_follow(cx));
                }
                cx.notify();
            }
            ComposerHostEvent::RequestEditQueueItem {
                session_id,
                item,
                version,
            } => {
                self.request_draft_overwrite_or_run(
                    PendingDraftOverwriteAction::QueueItem {
                        session_id: session_id.clone(),
                        item: item.clone(),
                        version: *version,
                    },
                    window,
                    cx,
                );
            }
            ComposerHostEvent::MissingCredentials { provider } => {
                cx.emit(WorkbenchEvent::MissingCredentials {
                    provider: provider.clone(),
                });
            }
            ComposerHostEvent::NavigateSlashRoute(target) => {
                if *target == SlashNavigationTarget::ForkLatest {
                    if let Some(ref sid) = self.active_session_id {
                        let snap = self.client.snapshot();
                        let Some(sess) = snap.loaded_sessions.get(sid) else {
                            return;
                        };
                        if sess.running {
                            cx.emit(WorkbenchEvent::TopNotice(
                                "请等待当前回复完成后再分支会话".into(),
                            ));
                            return;
                        }
                        if let Some(eid) = latest_forkable_entry_id(sess) {
                            self.message_list.update(cx, |list, cx| {
                                list.fork_from_entry(sid.clone(), eid, cx);
                            });
                        } else {
                            cx.emit(WorkbenchEvent::TopNotice(
                                "当前会话尚无可用于分支的已完成回复".into(),
                            ));
                        }
                    }
                    return;
                }
                cx.emit(WorkbenchEvent::OpenSlashRoute {
                    target: *target,
                    from_keyboard: true,
                });
            }
            ComposerHostEvent::OpenAccountPage => {
                cx.emit(WorkbenchEvent::OpenAccountPage);
            }
            ComposerHostEvent::OpenSessionInsights(sid) => {
                let resolved_sid = sid.clone().or_else(|| self.active_session_id.clone());
                cx.emit(WorkbenchEvent::OpenSessionInsights(resolved_sid));
            }
            ComposerHostEvent::VoicePackNotInstalled => {
                cx.emit(WorkbenchEvent::VoicePackNotInstalled);
            }
            ComposerHostEvent::OpenLightbox(target) => {
                self.open_lightbox(target.clone(), window, cx);
            }
            ComposerHostEvent::ErrorMessage(msg) => {
                cx.emit(WorkbenchEvent::WorkspaceError(msg.clone()));
            }
            ComposerHostEvent::TopNotice(msg) => {
                cx.emit(WorkbenchEvent::TopNotice(msg.clone()));
            }
        }
    }

    fn on_message_list_event(
        &mut self,
        _list: &Entity<MessageListView>,
        event: &MessageListEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            MessageListEvent::OpenLightbox(target) => {
                self.open_lightbox(target.clone(), window, cx);
            }
            MessageListEvent::SwitchToSession(sid) => {
                self.sync_route_and_sky(Some(sid.clone()), self.sky_time, window, cx);
                cx.emit(WorkbenchEvent::ActivatedSession {
                    session_id: sid.clone(),
                    from_home_submit: false,
                });
            }
            MessageListEvent::FocusComposer => {
                self.session_composer.update(cx, |comp, cx| {
                    comp.reconcile_external_draft_changes(window, cx);
                    comp.focus_handle(cx).focus(window, cx);
                    cx.notify();
                });
            }
            MessageListEvent::RequestEditOutboxItem {
                session_id,
                client_message_id,
            } => {
                self.request_draft_overwrite_or_run(
                    PendingDraftOverwriteAction::OutboxItem {
                        session_id: session_id.clone(),
                        client_message_id: client_message_id.clone(),
                    },
                    window,
                    cx,
                );
            }
            MessageListEvent::MissingCredentials { provider } => {
                cx.emit(WorkbenchEvent::MissingCredentials {
                    provider: provider.clone(),
                });
            }
            MessageListEvent::ErrorMessage(msg) => {
                cx.emit(WorkbenchEvent::WorkspaceError(msg.clone()));
            }
            MessageListEvent::TopNotice(msg) => {
                cx.emit(WorkbenchEvent::TopNotice(msg.clone()));
            }
            MessageListEvent::CancelBranchSummary(sid) => {
                cx.emit(WorkbenchEvent::CancelBranchSummary(sid.clone()));
            }
        }
    }
}

impl Render for WorkbenchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme_global = DesktopThemeGlobal::current(cx);
        let palette = theme_global.palette;
        let transparency_enabled = theme_global.transparency_enabled;
        let scale_factor = window.scale_factor();

        let snap = self.client.snapshot();
        let entity = cx.entity();

        let body = if let Some(ref sid) = self.active_session_id {
            let session_title = self
                .ai_rename_optimistic_titles
                .get(sid)
                .cloned()
                .or_else(|| {
                    snap.sessions.iter().find(|s| &s.id == sid).map(|s| {
                        if s.title.trim().is_empty() {
                            "新对话".to_owned()
                        } else {
                            s.title.clone()
                        }
                    })
                })
                .unwrap_or_else(|| "当前对话".to_owned());
            let clean_title = session_title.replace(['\r', '\n'], " ");
            let reduce_motion = cx.reduce_motion();
            let header_title_el = if let Some(&started_at) = self.ai_rename_in_flight.get(sid) {
                div()
                    .min_w_0()
                    .child(
                        crate::workbench::turn_segments::render_running_light_label_with_scale(
                            &clean_title,
                            !reduce_motion,
                            started_at,
                            palette.text_secondary,
                            palette.text_primary,
                            scale::BODY_MEDIUM,
                            window,
                            cx,
                        ),
                    )
                    .into_any_element()
            } else if let Some((reveal_title, started_at)) = self.ai_rename_reveals.get(sid) {
                let clean_reveal = reveal_title.replace(['\r', '\n'], " ");
                div()
                    .min_w_0()
                    .child(
                        crate::workbench::turn_segments::render_streaming_title_label(
                            &clean_reveal,
                            !reduce_motion,
                            *started_at,
                            palette.text_primary,
                            scale::BODY_MEDIUM,
                            window,
                            cx,
                        ),
                    )
                    .into_any_element()
            } else {
                apply_scale(div(), scale::BODY_MEDIUM)
                    .min_w_0()
                    .truncate()
                    .text_color(palette.text_primary)
                    .child(cjk_inline_label(clean_title))
                    .into_any_element()
            };

            let ent_more = entity.clone();
            let (title_op, title_dy) = self.title_reveal.sample(window, cx);
            let (hdr_op, hdr_dy, msg_op, msg_dy, cmp_op, cmp_dy, cmp_max_w) = match self.chat_enter
            {
                Some(sample) => match sample.composer {
                    motion::ChatComposerEnter::FirstTurnFlip(progress) => {
                        let t = progress.clamp(0.0, 1.0);
                        let home_b = self.home_composer_bounds.get();
                        let slot_b = self.session_composer_slot_bounds.get();
                        let vp = window.viewport_size();
                        let target_w = slot_b
                            .map(|b| {
                                (f32::from(b.size.width) - 2.0 * f32::from(space::GROUP))
                                    .min(f32::from(layout::CENTER_COLUMN_MAX_WIDTH))
                            })
                            .filter(|w| *w > 120.0)
                            .unwrap_or_else(|| f32::from(layout::CENTER_COLUMN_MAX_WIDTH));
                        let start_w = home_b
                            .map(|b| f32::from(b.size.width))
                            .filter(|w| *w > 120.0)
                            .unwrap_or(600.0)
                            .min(target_w);
                        let est_slot_y = (f32::from(vp.height) - 104.0).max(120.0);
                        let slot_y = slot_b
                            .map(|b| f32::from(b.origin.y))
                            .filter(|y| *y > 40.0)
                            .unwrap_or(est_slot_y);
                        let home_y = home_b
                            .map(|b| f32::from(b.origin.y))
                            .filter(|y| *y > 20.0)
                            .unwrap_or_else(|| {
                                (f32::from(vp.height) * 0.5 + 12.0).min(slot_y - 48.0)
                            });
                        let start_dy = (home_y - slot_y).min(-48.0);
                        let cur_dy = motion::snap_device_px(start_dy * (1.0 - t), scale_factor);
                        let cur_w = motion::snap_device_px(
                            start_w + (target_w - start_w) * t,
                            scale_factor,
                        );
                        (
                            sample.header_opacity,
                            sample.header_dy,
                            sample.messages_opacity,
                            sample.messages_dy,
                            1.0,
                            px(cur_dy),
                            px(cur_w),
                        )
                    }
                    motion::ChatComposerEnter::SlideUp { opacity, dy } => (
                        sample.header_opacity,
                        sample.header_dy,
                        sample.messages_opacity,
                        sample.messages_dy,
                        opacity,
                        dy,
                        layout::CENTER_COLUMN_MAX_WIDTH,
                    ),
                },
                None => (
                    1.0,
                    px(0.0),
                    1.0,
                    px(0.0),
                    1.0,
                    px(0.0),
                    layout::CENTER_COLUMN_MAX_WIDTH,
                ),
            };

            // `44px` (`height::HEADER`) session header bar (`HUkqs`)
            let session_header = div()
                .id("session-header-hukqs")
                .test_support()
                .a11y_region("session-header-hukqs", format!("对话标题：{session_title}"))
                .relative()
                .top(hdr_dy)
                .opacity(hdr_op)
                .w_full()
                .h(height::HEADER)
                .pl(space::GROUP)
                .pr(space::SECTION)
                .border_b_1()
                .border_color(palette.border_subtle)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::COMPONENT)
                .child(
                    div()
                        .relative()
                        .top(title_dy)
                        .opacity(title_op)
                        .flex()
                        .items_center()
                        .gap(space::COMPONENT)
                        .min_w_0()
                        .max_w(px(880.0))
                        .child(
                            Icon::new(IconName::MessageSquare)
                                .size(px(16.0))
                                .text_color(palette.text_secondary),
                        )
                        .child(header_title_el),
                )
                .child(
                    div()
                        .id("session-header-more-btn")
                        .test_support()
                        .a11y_toggle_button(
                            "session-header-more-btn",
                            "会话更多操作",
                            self.header_menu_open,
                        )
                        .track_focus(&self.header_more_focus)
                        .tab_index(0)
                        .w(height::COMPACT)
                        .h(height::COMPACT)
                        .flex_shrink_0()
                        .rounded(radius::CONTROL)
                        .bg(if self.header_menu_open {
                            palette.bg_item_active
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|s| s.bg(palette.bg_item_hover))
                        .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, w, cx| {
                            ent_more.update(cx, |this, cx| {
                                this.header_menu_open = !this.header_menu_open;
                                if this.header_menu_open {
                                    this.header_menu_prior_focus = w.focused(cx);
                                    this.header_more_focus.focus(w, cx);
                                }
                                cx.notify();
                            });
                        })
                        .child(
                            Icon::new(IconName::EllipsisVertical)
                                .size(px(16.0))
                                .text_color(palette.text_secondary),
                        ),
                );

            let mut session_view = div()
                .id("workspace-session-view")
                .test_support()
                .a11y_region("workspace-session-view", "会话工作台")
                .relative()
                .size_full()
                .flex()
                .flex_col()
                .child(session_header)
                .child(
                    div()
                        .relative()
                        .top(msg_dy)
                        .opacity(msg_op)
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .w_full()
                        .flex()
                        .flex_col()
                        .child(self.message_list.clone()),
                )
                .child({
                    let slot_bounds_cell = Rc::clone(&self.session_composer_slot_bounds);
                    div()
                        .w_full()
                        .px(space::GROUP)
                        .pb(space::COMPONENT)
                        .flex()
                        .justify_center()
                        .on_prepaint(move |bounds, _, _| {
                            if bounds.size.width > px(1.0) {
                                slot_bounds_cell.set(Some(bounds));
                            }
                        })
                        .child(
                            div()
                                .relative()
                                .top(cmp_dy)
                                .opacity(cmp_op)
                                .w_full()
                                .max_w(cmp_max_w)
                                .child(self.session_composer.clone()),
                        )
                });

            let header_menu_open = self.header_menu_open;
            let header_menu_p = motion::surface_presence(
                "session-header-more-presence",
                header_menu_open,
                motion::POPOVER_OPEN,
                window,
                cx,
            );
            if header_menu_open || header_menu_p > 0.001 {
                let ent_backdrop = entity.clone();
                let ent_tree = entity.clone();
                let ent_exp = entity.clone();

                let mut menu_card = render_frosted_surface(
                    if header_menu_open {
                        "session-header-more-menu"
                    } else {
                        "session-header-more-menu-exit"
                    },
                    FrostedGlassSpec::popover(&palette).with_opacity(header_menu_p),
                    palette.bg_glass,
                    transparency_enabled,
                    scale_factor,
                )
                .w(px(200.0))
                .p(space::TIGHT)
                .rounded(radius::ROW)
                .border_1()
                .border_color(palette.border_hairline)
                .flex()
                .flex_col()
                .gap(space::MICRO);
                if header_menu_open {
                    menu_card = menu_card
                        .role(gpui::Role::Menu)
                        .accessibility_id("session-header-more-menu")
                        .aria_label("会话更多菜单")
                        .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(|_, _, cx| cx.stop_propagation());
                }
                let tree_row = apply_scale(div(), scale::UI)
                    .id(if header_menu_open {
                        "session-header-tree-btn"
                    } else {
                        "session-header-tree-btn-exit"
                    })
                    .relative()
                    .h(height::CONTROL)
                    .px(space::INLINE)
                    .rounded(radius::CONTROL)
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .text_color(palette.text_primary)
                    .child(
                        Icon::new(IconName::GitBranch)
                            .size(px(16.0))
                            .text_color(palette.text_secondary),
                    )
                    .child(cjk_inline_label("分支树"));
                let export_row = apply_scale(div(), scale::UI)
                    .id(if header_menu_open {
                        "session-header-export-btn"
                    } else {
                        "session-header-export-btn-exit"
                    })
                    .relative()
                    .h(height::CONTROL)
                    .px(space::INLINE)
                    .rounded(radius::CONTROL)
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .text_color(palette.text_primary)
                    .child(
                        Icon::new(IconName::FileDown)
                            .size(px(16.0))
                            .text_color(palette.text_secondary),
                    )
                    .child(cjk_inline_label("导出会话"));
                let share_row = apply_scale(div(), scale::UI)
                    .id(if header_menu_open {
                        "session-header-share-disabled"
                    } else {
                        "session-header-share-disabled-exit"
                    })
                    .relative()
                    .h(height::CONTROL)
                    .px(space::INLINE)
                    .rounded(radius::CONTROL)
                    .opacity(0.45)
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .text_color(palette.text_secondary)
                    .child(
                        Icon::new(IconName::ExternalLink)
                            .size(px(16.0))
                            .text_color(palette.text_secondary),
                    )
                    .child(cjk_inline_label("分享"));

                menu_card = menu_card
                    .child(if header_menu_open {
                        tree_row
                            .test_support()
                            .a11y_menuitem("session-header-tree-btn", "分支树")
                            .hover(|s| s.bg(palette.bg_item_active))
                            .on_click(move |_, _, cx| {
                                ent_tree.update(cx, |this, cx| {
                                    this.header_menu_open = false;
                                    cx.emit(WorkbenchEvent::OpenSlashRoute {
                                        target: SlashNavigationTarget::Tree,
                                        from_keyboard: false,
                                    });
                                    cx.notify();
                                });
                            })
                            .into_any_element()
                    } else {
                        tree_row.into_any_element()
                    })
                    .child(if header_menu_open {
                        export_row
                            .test_support()
                            .a11y_menuitem("session-header-export-btn", "导出会话")
                            .hover(|s| s.bg(palette.bg_item_active))
                            .on_click(move |_, _, cx| {
                                ent_exp.update(cx, |this, cx| {
                                    this.header_menu_open = false;
                                    cx.emit(WorkbenchEvent::OpenSlashRoute {
                                        target: SlashNavigationTarget::Export,
                                        from_keyboard: false,
                                    });
                                    cx.notify();
                                });
                            })
                            .into_any_element()
                    } else {
                        export_row.into_any_element()
                    })
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .py(space::MICRO)
                            .px(space::TIGHT)
                            .child(div().w_full().h(px(1.0)).bg(palette.border_subtle)),
                    )
                    .child(if header_menu_open {
                        share_row.test_support().into_any_element()
                    } else {
                        share_row.into_any_element()
                    });

                if header_menu_open {
                    session_view = session_view.child(
                        div()
                            .id("session-header-menu-backdrop")
                            .absolute()
                            .top(height::HEADER)
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .on_click(move |_, w, cx| {
                                ent_backdrop.update(cx, |this, cx| {
                                    let _ = this.dismiss_topmost_surface(w, cx);
                                });
                            }),
                    );
                }
                let animated_menu = motion::apply_popover_motion(
                    menu_card,
                    header_menu_p,
                    -6.0,
                    scale_factor,
                    Vec::new(),
                );
                let menu_el = if header_menu_open {
                    animated_menu.test_support().into_any_element()
                } else {
                    animated_menu.into_any_element()
                };
                session_view = session_view.child(
                    div()
                        .absolute()
                        .top(px(40.0))
                        .right(space::SECTION)
                        .child(menu_el),
                );
            }

            session_view.into_any_element()
        } else {
            let reduce_motion = cx.reduce_motion();
            let viewport_h = (f32::from(window.viewport_size().height)
                - f32::from(layout::TOPBAR_HEIGHT))
            .max(400.0);
            let (
                sky_y,
                sky_op,
                arcs_op,
                arcs_y,
                title_op,
                title_y,
                comp_op,
                comp_y,
                foot_op,
                foot_y,
            ) = if let Some(enter) = self.home_enter.filter(|_| !reduce_motion) {
                self.welcome_stagger_done = true;
                (
                    -viewport_h * (1.0 - enter.sky_progress),
                    0.25 + 0.75 * enter.sky_progress,
                    enter.arcs_opacity,
                    enter.arcs_dy,
                    enter.title_opacity,
                    enter.title_dy,
                    enter.composer_opacity,
                    enter.composer_dy,
                    enter.composer_opacity,
                    enter.composer_dy,
                )
            } else if self.welcome_stagger_done || reduce_motion {
                self.welcome_stagger_done = true;
                (0.0, 1.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0)
            } else {
                let now = cx.background_executor().now();
                let started = *self.welcome_stagger_start.get_or_insert(now);
                let elapsed = now.saturating_duration_since(started);
                if elapsed >= motion::WELCOME_MAX_TOTAL {
                    self.welcome_stagger_done = true;
                    (0.0, 1.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0)
                } else {
                    window.request_animation_frame();
                    let (a_op, a_y) = motion::welcome_stagger_progress(0, elapsed, false);
                    let (t_op, t_y) = motion::welcome_stagger_progress(1, elapsed, false);
                    let (c_op, c_y) = motion::welcome_stagger_progress(2, elapsed, false);
                    (0.0, 1.0, a_op, a_y, t_op, t_y, c_op, c_y, c_op, c_y)
                }
            };
            let sky_y = motion::snap_device_px(sky_y, scale_factor);
            let arcs_y = motion::snap_device_px(arcs_y, scale_factor);
            let title_y = motion::snap_device_px(title_y, scale_factor);
            let comp_y = motion::snap_device_px(comp_y, scale_factor);
            let foot_y = motion::snap_device_px(foot_y, scale_factor);

            // Home welcome canvas (`p2HWHP` / `PuezS` with `blue-hour.glsl` rounded sky + `600px` centered composer)
            div()
                .id("workspace-home-view")
                .test_support()
                .a11y_region("workspace-home-view", "工作台欢迎主页")
                .relative()
                .size_full()
                .child(
                    div()
                        .absolute()
                        .top(px(sky_y))
                        .left_0()
                        .right_0()
                        .h_full()
                        .child(render_sky_background_rounded(
                            SkyPreset::home_for_theme(palette.mode),
                            self.sky_time,
                            sky_op,
                            [8.0, 8.0, 8.0, 8.0],
                            scale_factor,
                        )),
                )
                .child(
                    div()
                        .relative()
                        .size_full()
                        .px(space::GROUP)
                        .pb(space::INLINE)
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .w_full()
                                .max_w(px(600.0))
                                .flex()
                                .flex_col()
                                .items_center()
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(200.0))
                                        .relative()
                                        .flex()
                                        .justify_center()
                                        .child(
                                            div()
                                                .relative()
                                                .w_full()
                                                .h_full()
                                                .opacity(arcs_op)
                                                .top(px(arcs_y))
                                                .child(render_home_brand_arcs()),
                                        )
                                        .child(
                                            apply_scale(div(), scale::HERO)
                                                .absolute()
                                                .top(px(125.0 + title_y))
                                                .left_0()
                                                .right_0()
                                                .opacity(title_op)
                                                .flex()
                                                .justify_center()
                                                .child(render_welcome_hero_text(
                                                    "我该如何协助您？",
                                                    &palette,
                                                )),
                                        ),
                                )
                                .child({
                                    let home_bounds_cell = Rc::clone(&self.home_composer_bounds);
                                    div()
                                        .relative()
                                        .w_full()
                                        .opacity(comp_op)
                                        .top(px(comp_y))
                                        .on_prepaint(move |bounds, _, _| {
                                            if bounds.size.width > px(1.0) {
                                                home_bounds_cell.set(Some(bounds));
                                            }
                                        })
                                        .child(self.home_composer.clone())
                                })
                                .when_some(
                                    self.client
                                        .with_outbox(|ob| ob.home_item().cloned())
                                        .filter(|item| !item.state.is_in_flight()),
                                    |el, item| {
                                        let is_uncertain =
                                            matches!(item.state, OutboxItemState::Uncertain { .. });
                                        let status_text = match &item.state {
                                            OutboxItemState::Uncertain { message } => {
                                                if message.trim().is_empty() {
                                                    "新建会话结果待确认，请核对或移除后再发送。".to_owned()
                                                } else {
                                                    message.clone()
                                                }
                                            }
                                            OutboxItemState::Failed { message, .. }
                                            | OutboxItemState::PausedStorageFull { message } => {
                                                if message.trim().is_empty() {
                                                    "新建会话失败，请重试、取回编辑或移除。".to_owned()
                                                } else {
                                                    message.clone()
                                                }
                                            }
                                            OutboxItemState::Recovered => {
                                                "上次输入已保留，可编辑或移除。".to_owned()
                                            }
                                            OutboxItemState::CreatingSession { .. }
                                            | OutboxItemState::Sending => String::new(),
                                        };
                                        let mid_retry = item.client_message_id.clone();
                                        let mid_edit = item.client_message_id.clone();
                                        let mid_rm = item.client_message_id.clone();
                                        el.child(
                                            div()
                                                .id("home-outbox-notice")
                                                .test_support()
                                                .relative()
                                                .w_full()
                                                .mt(space::INLINE)
                                                .px(space::COMPONENT)
                                                .py(space::INLINE)
                                                .rounded(radius::ROW)
                                                .border_1()
                                                .border_color(palette.border_subtle)
                                                .bg(palette.bg_modal)
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap(space::INLINE)
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(space::INLINE)
                                                        .min_w_0()
                                                        .flex_1()
                                                        .child(
                                                            Icon::new(if is_uncertain {
                                                                IconName::TriangleAlert
                                                            } else {
                                                                IconName::CircleAlert
                                                            })
                                                            .size(px(14.0))
                                                            .text_color(if is_uncertain {
                                                                palette.status_warning
                                                            } else {
                                                                palette.status_danger
                                                            }),
                                                        )
                                                        .child(
                                                            apply_scale(div(), scale::CAPTION)
                                                                .min_w_0()
                                                                .flex_1()
                                                                .truncate()
                                                                .text_color(palette.text_primary)
                                                                .child(SharedString::from(status_text)),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(space::TIGHT)
                                                        .flex_shrink_0()
                                                        .child(
                                                            apply_scale(div(), scale::CAPTION_MEDIUM)
                                                                .id("home-outbox-primary-btn")
                                                                .test_support()
                                                                .h(height::INLINE)
                                                                .px(space::INLINE)
                                                                .rounded(radius::CONTROL)
                                                                .border_1()
                                                                .border_color(palette.border_strong)
                                                                .bg(palette.bg_elevated)
                                                                .text_color(palette.text_primary)
                                                                .flex()
                                                                .items_center()
                                                                .hover(|s| s.bg(palette.bg_item_hover))
                                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                                    let client = this.client.clone();
                                                                    if is_uncertain {
                                                                        cx.spawn_in(window, async move |weak, cx| {
                                                                            if let Err(err) = client.reconcile_uncertain_outbox().await {
                                                                                let _ = weak.update(cx, |_, cx| {
                                                                                    cx.emit(WorkbenchEvent::WorkspaceError(err.to_string()));
                                                                                });
                                                                            }
                                                                        })
                                                                        .detach();
                                                                    } else {
                                                                        let mid = mid_retry.clone();
                                                                        cx.spawn_in(window, async move |weak, cx| {
                                                                            match client.retry_outbox_item(None, mid).await {
                                                                                Ok(outcome) => {
                                                                                    let sid = outcome.session_id;
                                                                                    let _ = weak.update_in(cx, |this, window, cx| {
                                                                                        if !this.submission_is_current(&sid) { return; }
                                                                                        let from_home_submit = this.active_session_id.is_none();
                                                                                        if from_home_submit {
                                                                                            this.message_list.update(cx, |ml, _| {
                                                                                                ml.mark_first_turn_session(sid.clone());
                                                                                            });
                                                                                        }
                                                                                        this.sync_route_and_sky(Some(sid.clone()), this.sky_time, window, cx);
                                                                                        cx.emit(WorkbenchEvent::ActivatedSession {
                                                                                            session_id: sid,
                                                                                            from_home_submit,
                                                                                        });
                                                                                        cx.notify();
                                                                                    });
                                                                                }
                                                                                Err(err) => {
                                                                                    let _ = weak.update(cx, |_, cx| {
                                                                                        cx.emit(WorkbenchEvent::WorkspaceError(err.to_string()));
                                                                                    });
                                                                                }
                                                                            }
                                                                        })
                                                                        .detach();
                                                                    }
                                                                }))
                                                                .child(cjk_inline_label(if is_uncertain {
                                                                    "核对"
                                                                } else {
                                                                    "重试"
                                                                })),
                                                        )
                                                        .when(!is_uncertain, |bar| {
                                                            bar.child(
                                                                apply_scale(div(), scale::CAPTION_MEDIUM)
                                                                    .id("home-outbox-edit-btn")
                                                                    .test_support()
                                                                    .h(height::INLINE)
                                                                    .px(space::INLINE)
                                                                    .rounded(radius::CONTROL)
                                                                    .border_1()
                                                                    .border_color(palette.border_strong)
                                                                    .bg(palette.bg_elevated)
                                                                    .text_color(palette.text_primary)
                                                                    .flex()
                                                                    .items_center()
                                                                    .hover(|s| s.bg(palette.bg_item_hover))
                                                                    .on_click(cx.listener(move |this, _, window, cx| {
                                                                        if this.home_composer.update(cx, |comp, cx| comp.is_ime_composing(window, cx)) { return; }
                                                                        match this.client.edit_outbox_item(None, &mid_edit, false) {
                                                                            Ok(_) => {
                                                                                this.home_composer.update(cx, |comp, cx| {
                                                                                    comp.cancel_voice_all(cx);
                                                                                    comp.reconcile_external_draft_changes(window, cx);
                                                                                    comp.focus_handle(cx).focus(window, cx);
                                                                                    cx.notify();
                                                                                });
                                                                            }
                                                                            Err(err) => cx.emit(WorkbenchEvent::WorkspaceError(err.to_string())),
                                                                        }
                                                                        cx.notify();
                                                                    }))
                                                                    .child(cjk_inline_label("编辑")),
                                                            )
                                                        })
                                                        .child(
                                                            apply_scale(div(), scale::CAPTION_MEDIUM)
                                                                .id("home-outbox-remove-btn")
                                                                .test_support()
                                                                .h(height::INLINE)
                                                                .px(space::INLINE)
                                                                .rounded(radius::CONTROL)
                                                                .border_1()
                                                                .border_color(palette.border_strong)
                                                                .bg(palette.bg_elevated)
                                                                .text_color(palette.status_danger)
                                                                .flex()
                                                                .items_center()
                                                                .hover(|s| s.bg(palette.status_danger_subtle))
                                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                                    if let Err(err) = this.client.remove_outbox_item(None, &mid_rm) {
                                                                        cx.emit(WorkbenchEvent::WorkspaceError(err.to_string()));
                                                                    }
                                                                    cx.notify();
                                                                }))
                                                                .child(cjk_inline_label("移除")),
                                                        ),
                                                ),
                                        )
                                    },
                                ),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(px(17.0 - foot_y))
                        .opacity(foot_op)
                        .flex()
                        .justify_center()
                        .child(
                            apply_scale(div(), scale::CAPTION)
                                .text_color(palette.text_secondary)
                                .child("@cst-pilot"),
                        ),
                )
                .into_any_element()
        };

        let mut root = div().relative().size_full().child(body);

        let edit_confirm_p = motion::surface_presence(
            "overwrite-draft-scrim-p",
            self.pending_edit_confirm.is_some(),
            motion::MODAL_OPEN,
            window,
            cx,
        );
        let edit_confirm_nav = use_dialog_action_nav(
            "overwrite-draft-confirm",
            self.pending_edit_confirm.is_some(),
            0,
            window,
            cx,
        );
        if self.pending_edit_confirm.is_some() {
            let kbd_style = self.client.snapshot().desktop_settings.keyboard_focus_style;
            let ent_scrim = entity.clone();
            let ent_keep = entity.clone();
            let ent_overwrite = entity.clone();
            let on_keep: crate::theme::kbd_focus::DialogActionCallback = Rc::new(move |w, cx| {
                ent_keep.update(cx, |this, cx| {
                    let _ = this.dismiss_topmost_surface(w, cx);
                });
            });
            let on_overwrite: crate::theme::kbd_focus::DialogActionCallback =
                Rc::new(move |w, cx| {
                    ent_overwrite.update(cx, |this, cx| {
                        if let Some(pending) = this.pending_edit_confirm.take() {
                            let key = this.session_composer.read(cx).draft_key();
                            if this.client.with_workspace(|ws| ws.draft_edit_revision(key))
                                != pending.revision
                            {
                                this.request_draft_overwrite_or_run(pending.action, w, cx);
                            } else {
                                this.execute_overwrite_action(
                                    pending.action,
                                    pending.revision,
                                    w,
                                    cx,
                                );
                            }
                        }
                    });
                });
            let focuses = [
                self.edit_confirm_keep_focus.clone(),
                self.edit_confirm_overwrite_focus.clone(),
            ];
            edit_confirm_nav.clear_tracker(cx);
            let kbd_active = edit_confirm_nav.is_keyboard_active(cx);
            let tracker_keep = edit_confirm_nav.tracker(cx);
            let tracker_overwrite = edit_confirm_nav.tracker(cx);
            let kbd_overlay = edit_confirm_nav.render_overlay(
                kbd_style,
                &focuses,
                [KbdTone::Neutral, KbdTone::Accent],
                false,
                &palette,
                window,
                cx,
            );
            let nav_move = edit_confirm_nav.clone();
            let nav_key = edit_confirm_nav.clone();
            let nav_click_keep = edit_confirm_nav.clone();
            let nav_click_overwrite = edit_confirm_nav.clone();
            let click_keep = Rc::clone(&on_keep);
            let click_overwrite = Rc::clone(&on_overwrite);

            let scrim = render_frosted_scrim(
                "overwrite-draft-confirm-scrim",
                FrostedGlassSpec::scrim(&palette).with_opacity(edit_confirm_p),
                palette.bg_scrim,
                transparency_enabled,
                scale_factor,
            )
            .test_support()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .on_mouse_move(move |ev, w, cx| nav_move.handle_mouse_move(ev, w, cx))
            .on_click(move |_, w, cx| {
                ent_scrim.update(cx, |this, cx| {
                    let _ = this.dismiss_topmost_surface(w, cx);
                });
            });

            let card = render_frosted_surface(
                "overwrite-draft-confirm-card",
                FrostedGlassSpec::modal(&palette, 8.0).with_opacity(edit_confirm_p),
                palette.bg_modal,
                transparency_enabled,
                scale_factor,
            )
            .test_support()
            .a11y_dialog("overwrite-draft-confirm-card", "覆盖当前输入框草稿")
            .w(layout::MODAL_STANDARD_WIDTH)
            .rounded(radius::ROW)
            .border_1()
            .border_color(palette.border_subtle)
            .p(space::GROUP)
            .flex()
            .flex_col()
            .gap(space::SECTION)
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(space::INLINE)
                    .child(
                        apply_scale(div(), scale::BODY_SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child(cjk_inline_label("覆盖当前输入框草稿？")),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .text_color(palette.text_secondary)
                            .child("回填待编辑消息将替换输入框内尚未发送的内容。"),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(space::INLINE)
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("overwrite-draft-keep-btn")
                            .test_support()
                            .a11y_button("overwrite-draft-keep-btn", "保留原草稿")
                            .track_focus(&self.edit_confirm_keep_focus)
                            .tab_index(0)
                            .h(height::CONTROL)
                            .px(space::COMPONENT)
                            .rounded(radius::CONTROL)
                            .border_1()
                            .border_color(palette.border_strong)
                            .bg(palette.bg_elevated)
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(!kbd_active, |el| el.hover(|s| s.bg(palette.bg_item_hover)))
                            .on_click(move |_, w, cx| {
                                nav_click_keep.clear_keyboard(w, cx);
                                click_keep(w, cx);
                            })
                            .child(cjk_inline_label("保留原草稿"))
                            .on_prepaint(move |bounds, _, _| tracker_keep.set(0, bounds)),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("overwrite-draft-confirm-btn")
                            .test_support()
                            .a11y_button("overwrite-draft-confirm-btn", "覆盖草稿")
                            .track_focus(&self.edit_confirm_overwrite_focus)
                            .tab_index(0)
                            .h(height::CONTROL)
                            .px(space::SECTION)
                            .rounded(radius::CONTROL)
                            .bg(palette.accent_solid)
                            .text_color(palette.text_on_accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(!kbd_active, |el| el.hover(|s| s.bg(palette.accent_hover)))
                            .on_click(move |_, w, cx| {
                                nav_click_overwrite.clear_keyboard(w, cx);
                                click_overwrite(w, cx);
                            })
                            .child(cjk_inline_label("覆盖草稿"))
                            .on_prepaint(move |bounds, _, _| tracker_overwrite.set(1, bounds)),
                    )
                    .child(kbd_overlay),
            );

            root = root.child(
                scrim.child(
                    div()
                        .tab_stop(false)
                        .on_key_down(move |ev, w, cx| {
                            if nav_key.handle_key_down(
                                ev,
                                &focuses,
                                false,
                                on_keep.as_ref(),
                                on_overwrite.as_ref(),
                                w,
                                cx,
                            ) {
                                cx.stop_propagation();
                            }
                        })
                        .child(motion::apply_modal_motion(
                            card,
                            edit_confirm_p,
                            scale_factor,
                            Vec::new(),
                        ))
                        .focus_trap(
                            "overwrite-draft-confirm-trap",
                            &self.edit_confirm_trap_focus,
                        ),
                ),
            );
        } else if edit_confirm_p > 0.001 {
            let inert_card = render_frosted_surface(
                "overwrite-draft-confirm-card-exit",
                FrostedGlassSpec::modal(&palette, 8.0).with_opacity(edit_confirm_p),
                palette.bg_modal,
                transparency_enabled,
                scale_factor,
            )
            .w(layout::MODAL_STANDARD_WIDTH)
            .rounded(radius::ROW)
            .border_1()
            .border_color(palette.border_subtle)
            .p(space::GROUP)
            .flex()
            .flex_col()
            .gap(space::SECTION)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(space::INLINE)
                    .child(
                        apply_scale(div(), scale::BODY_SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child(cjk_inline_label("覆盖当前输入框草稿？")),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .text_color(palette.text_secondary)
                            .child("回填待编辑消息将替换输入框内尚未发送的内容。"),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(space::INLINE)
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .h(height::CONTROL)
                            .px(space::COMPONENT)
                            .rounded(radius::CONTROL)
                            .border_1()
                            .border_color(palette.border_strong)
                            .bg(palette.bg_elevated)
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(cjk_inline_label("保留原草稿")),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .h(height::CONTROL)
                            .px(space::SECTION)
                            .rounded(radius::CONTROL)
                            .bg(palette.accent_solid)
                            .text_color(palette.text_on_accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(cjk_inline_label("覆盖草稿")),
                    ),
            );
            root = root.child(
                render_frosted_scrim(
                    "overwrite-draft-confirm-scrim-exit",
                    FrostedGlassSpec::scrim(&palette).with_opacity(edit_confirm_p),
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
                .child(motion::apply_modal_motion(
                    inert_card,
                    edit_confirm_p,
                    scale_factor,
                    Vec::new(),
                )),
            );
        }

        root
    }
}

impl WorkbenchView {
    /// Renders the workbench image lightbox at `AppShell` root level so its Gaussian-blurred
    /// backdrop scrim spans the entire window (including sidebar and topbar).
    pub fn render_lightbox_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let theme = DesktopThemeGlobal::current(cx);
        let palette = theme.palette;
        let transparency_enabled = theme.transparency_enabled;
        let scale_factor = window.scale_factor();
        let entity = cx.entity();

        if let Some(ref target) = self.lightbox {
            self.last_lightbox = Some(target.clone());
        }
        let lightbox_scrim_p = motion::surface_presence(
            "image-lightbox-scrim-p",
            self.lightbox.is_some(),
            motion::MODAL_OPEN,
            window,
            cx,
        );
        if let Some(ref target) = self.lightbox {
            let ent_close = entity.clone();
            let ent_strip = entity.clone();
            let on_strip_env: Option<image_viewer::LightboxActionCb> =
                target.draft_image_handle.clone().map(|handle| {
                    let target_instance_id = handle.instance_id();
                    std::rc::Rc::new(move |_: &mut Window, cx: &mut gpui::App| {
                        ent_strip.update(cx, |this, cx| {
                            let active_key = this.client.with_workspace(|ws| ws.active_draft_key());
                            this.client.with_workspace_mut(|ws| {
                                for key in [active_key, cst_client::DraftKey::NewSession] {
                                    if ws.draft(&key).is_some_and(|d| {
                                        d.images
                                            .iter()
                                            .any(|img| img.instance_id() == target_instance_id)
                                    }) {
                                        let draft = ws.draft_mut(key);
                                        if let Some(img) = draft
                                            .images
                                            .iter_mut()
                                            .find(|img| img.instance_id() == target_instance_id)
                                        {
                                            img.clear_env_context();
                                        }
                                        break;
                                    }
                                }
                            });
                            if let Some(ref mut lb) = this.lightbox {
                                lb.env_context = None;
                                if let Some(ref mut h) = lb.draft_image_handle {
                                    h.clear_env_context();
                                }
                            }
                            this.home_composer.update(cx, |_, cx| cx.notify());
                            this.session_composer.update(cx, |_, cx| cx.notify());
                            cx.emit(WorkbenchEvent::TopNotice(
                                "已移出附带环境文本，降级为普通图片".to_owned(),
                            ));
                            cx.emit(WorkbenchEvent::LightboxChanged);
                            cx.notify();
                        });
                    }) as image_viewer::LightboxActionCb
                });

            // Build isolated Composer Draft Media Queue nav (`←`/`→`, `i / N`, blank env panel, delete in lightbox)
            let draft_nav: Option<LightboxQueueNav> = target
                .draft_image_handle
                .as_ref()
                .and_then(|handle| {
                    let inst_id = handle.instance_id();
                    let active_key = self.client.with_workspace(|ws| ws.active_draft_key());
                    self.client.with_workspace(|ws| {
                        for key in [active_key, cst_client::DraftKey::NewSession] {
                            if let Some(d) = ws.draft(&key)
                                && let Some(pos) =
                                    d.images.iter().position(|img| img.instance_id() == inst_id)
                            {
                                return Some((key, pos, d.images.clone()));
                            }
                        }
                        None
                    })
                })
                .map(|(draft_key, pos, imgs)| {
                    let total = imgs.len();
                    let make_target = |h: &cst_client::SharedImageHandle,
                                       idx: usize,
                                       prior: Option<gpui::FocusHandle>|
                     -> LightboxImageTarget {
                        let title = h
                            .file_name()
                            .map(|n| SharedString::from(n.to_owned()))
                            .unwrap_or_else(|| {
                                SharedString::from(format!("待发送图片 {}", idx + 1))
                            });
                        LightboxImageTarget {
                            title,
                            dimensions: Some(h.dimensions()),
                            image: gpui_image_from_handle(h),
                            prior_focus: prior,
                            env_context: h.env_context(),
                            draft_image_handle: Some(h.clone()),
                            readonly_queue: None,
                        }
                    };
                    let on_prev: Option<image_viewer::LightboxActionCb> = (pos > 0).then(|| {
                        let ent_prev = entity.clone();
                        let prev_handle = imgs[pos - 1].clone();
                        std::rc::Rc::new(move |_: &mut Window, cx: &mut gpui::App| {
                            ent_prev.update(cx, |this, cx| {
                                let prior =
                                    this.lightbox.as_ref().and_then(|lb| lb.prior_focus.clone());
                                this.lightbox = Some(make_target(&prev_handle, pos - 1, prior));
                                cx.emit(WorkbenchEvent::LightboxChanged);
                                cx.notify();
                            });
                        }) as image_viewer::LightboxActionCb
                    });
                    let on_next: Option<image_viewer::LightboxActionCb> =
                        (pos + 1 < total).then(|| {
                            let ent_next = entity.clone();
                            let next_handle = imgs[pos + 1].clone();
                            std::rc::Rc::new(move |_: &mut Window, cx: &mut gpui::App| {
                                ent_next.update(cx, |this, cx| {
                                    let prior = this
                                        .lightbox
                                        .as_ref()
                                        .and_then(|lb| lb.prior_focus.clone());
                                    this.lightbox = Some(make_target(&next_handle, pos + 1, prior));
                                    cx.emit(WorkbenchEvent::LightboxChanged);
                                    cx.notify();
                                });
                            }) as image_viewer::LightboxActionCb
                        });
                    let ent_del = entity.clone();
                    let key_del = draft_key.clone();
                    let on_delete: image_viewer::LightboxActionCb =
                        std::rc::Rc::new(move |w: &mut Window, cx: &mut gpui::App| {
                            ent_del.update(cx, |this, cx| {
                                let mut removed_cap_id: Option<String> = None;
                                let remaining: Vec<cst_client::SharedImageHandle> =
                                    this.client.with_workspace_mut(|ws| {
                                        let d = ws.draft_mut(key_del.clone());
                                        if pos < d.images.len() {
                                            let rm = d.images.remove(pos);
                                            crate::workbench::image_viewer::evict_gpui_image_cache_handle(
                                                rm.instance_id(),
                                                cx,
                                            );
                                            removed_cap_id = rm.capture_id().map(str::to_owned);
                                        }
                                        d.images.clone()
                                    });
                                if let Some(cid) = removed_cap_id {
                                    let client = this.client.clone();
                                    cx.spawn(async move |_, _| {
                                        let _ = client.delete_staged_capture(cid).await;
                                    })
                                    .detach();
                                }
                                this.home_composer.update(cx, |_, cx| cx.notify());
                                this.session_composer.update(cx, |_, cx| cx.notify());
                                if remaining.is_empty() {
                                    let _ = this.dismiss_topmost_surface(w, cx);
                                } else {
                                    let next_idx = pos.min(remaining.len() - 1);
                                    let prior = this
                                        .lightbox
                                        .as_ref()
                                        .and_then(|lb| lb.prior_focus.clone());
                                    let next_h = &remaining[next_idx];
                                    let title = next_h
                                        .file_name()
                                        .map(|n| SharedString::from(n.to_owned()))
                                        .unwrap_or_else(|| {
                                            SharedString::from(format!(
                                                "待发送图片 {}",
                                                next_idx + 1
                                            ))
                                        });
                                    this.lightbox = Some(LightboxImageTarget {
                                        title,
                                        dimensions: Some(next_h.dimensions()),
                                        image: gpui_image_from_handle(next_h),
                                        prior_focus: prior,
                                        env_context: next_h.env_context(),
                                        draft_image_handle: Some(next_h.clone()),
                                        readonly_queue: None,
                                    });
                                    cx.emit(WorkbenchEvent::LightboxChanged);
                                    cx.notify();
                                }
                            });
                        });
                    LightboxQueueNav {
                        index: pos,
                        total,
                        show_blank_env_panel: true,
                        on_prev,
                        on_next,
                        on_delete: Some(on_delete),
                    }
                });

            // 历史消息 / 待发消息只读多图队列导航（B13：`←`/`→`、`i / N`，无删除/剥离）
            let queue_nav: Option<LightboxQueueNav> = draft_nav.or_else(|| {
                let ro = target.readonly_queue.as_ref()?;
                let total = ro.entries.len();
                if total <= 1 {
                    return None;
                }
                let pos = ro.index.min(total - 1);
                let entries = std::sync::Arc::clone(&ro.entries);
                let make_ro_target =
                    |entries: &std::sync::Arc<Vec<image_viewer::LightboxQueueEntry>>,
                     idx: usize,
                     prior: Option<gpui::FocusHandle>|
                     -> LightboxImageTarget {
                        let e = &entries[idx];
                        LightboxImageTarget {
                            title: e.title.clone(),
                            dimensions: e.dimensions,
                            image: std::sync::Arc::clone(&e.image),
                            prior_focus: prior,
                            env_context: e.env_context.clone(),
                            draft_image_handle: None,
                            readonly_queue: Some(image_viewer::LightboxReadOnlyQueue {
                                entries: std::sync::Arc::clone(entries),
                                index: idx,
                            }),
                        }
                    };
                let on_prev: Option<image_viewer::LightboxActionCb> = (pos > 0).then(|| {
                    let ent = entity.clone();
                    let entries_prev = std::sync::Arc::clone(&entries);
                    std::rc::Rc::new(move |_: &mut Window, cx: &mut gpui::App| {
                        ent.update(cx, |this, cx| {
                            let prior =
                                this.lightbox.as_ref().and_then(|lb| lb.prior_focus.clone());
                            this.lightbox = Some(make_ro_target(&entries_prev, pos - 1, prior));
                            cx.emit(WorkbenchEvent::LightboxChanged);
                            cx.notify();
                        });
                    }) as image_viewer::LightboxActionCb
                });
                let on_next: Option<image_viewer::LightboxActionCb> =
                    (pos + 1 < total).then(|| {
                        let ent = entity.clone();
                        let entries_next = std::sync::Arc::clone(&entries);
                        std::rc::Rc::new(move |_: &mut Window, cx: &mut gpui::App| {
                            ent.update(cx, |this, cx| {
                                let prior =
                                    this.lightbox.as_ref().and_then(|lb| lb.prior_focus.clone());
                                this.lightbox = Some(make_ro_target(&entries_next, pos + 1, prior));
                                cx.emit(WorkbenchEvent::LightboxChanged);
                                cx.notify();
                            });
                        }) as image_viewer::LightboxActionCb
                    });
                Some(LightboxQueueNav {
                    index: pos,
                    total,
                    show_blank_env_panel: false,
                    on_prev,
                    on_next,
                    on_delete: None,
                })
            });

            Some(
                render_image_lightbox_modal_with_nav(
                    lightbox_scrim_p,
                    target,
                    &palette,
                    transparency_enabled,
                    scale_factor,
                    window.viewport_size(),
                    &self.lightbox_trap_focus,
                    &self.lightbox_close_focus,
                    move |w, cx| {
                        ent_close.update(cx, |this, cx| {
                            let _ = this.dismiss_topmost_surface(w, cx);
                        });
                    },
                    on_strip_env,
                    queue_nav,
                    window,
                    cx,
                )
                .into_any_element(),
            )
        } else if lightbox_scrim_p > 0.001 {
            self.last_lightbox.as_ref().map(|target| {
                render_image_lightbox_modal_inert(
                    lightbox_scrim_p,
                    target,
                    &palette,
                    transparency_enabled,
                    scale_factor,
                    window.viewport_size(),
                    window,
                    cx,
                )
                .into_any_element()
            })
        } else {
            self.last_lightbox = None;
            None
        }
    }
}

/// Renders the welcome hero headline (`dsIkP` / `ojxTC`) with a soft `6.9px` outer glyph shadow
/// (`offset: (0, 2)`, `$shadow-panel-lg`) approximated via a 9-tap Gaussian kernel behind crisp text.
fn render_welcome_hero_text(
    text: &'static str,
    palette: &crate::theme::DesktopPalette,
) -> impl IntoElement {
    const SHADOW_TAPS: [(f32, f32, f32); 9] = [
        (0.0, 2.0, 0.24),
        (-1.6, 2.0, 0.11),
        (1.6, 2.0, 0.11),
        (0.0, 0.4, 0.11),
        (0.0, 3.6, 0.11),
        (-2.5, -0.5, 0.08),
        (2.5, -0.5, 0.08),
        (-2.5, 4.5, 0.08),
        (2.5, 4.5, 0.08),
    ];

    let mut stack = div().relative();
    for (dx, dy, weight) in SHADOW_TAPS {
        let mut color = palette.shadow_panel_lg;
        color.a *= weight;
        stack = stack.child(
            div()
                .absolute()
                .left(px(dx))
                .top(px(dy))
                .whitespace_nowrap()
                .text_color(color)
                .child(text),
        );
    }
    stack.child(
        div()
            .relative()
            .whitespace_nowrap()
            .text_color(palette.text_welcome)
            .child(text),
    )
}

/// Renders the `280×280` concentric brand arc graphic (`cst-pilot-desktop.pen` 「01 · 工作台」 `lbYEI`:
/// outer `280×280` `tnt5a` & inner `244×244` `Nc5f1`, `3.5px` stroke, `45°..315°` sweep,
/// 3-stop vertical white fade `0.0: #FFFFFF00 -> 0.55: #FFFFFF1F -> 1.0: #FFFFFFFF`).
pub(crate) fn render_home_brand_arcs() -> impl IntoElement {
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(280.0))
        .flex()
        .justify_center()
        .child(
            canvas(
                |_, _, _| (),
                |bounds, _, window, _cx| {
                    let cx_f = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                    let cy_f = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                    let lower_bg = linear_gradient(
                        0.0,
                        linear_color_stop(rgba(0xFFFF_FF00), 0.0),
                        linear_color_stop(rgba(0xFFFF_FF1F), 0.55),
                    );
                    let upper_bg = linear_gradient(
                        0.0,
                        linear_color_stop(rgba(0xFFFF_FF1F), 0.55),
                        linear_color_stop(rgba(0xFFFF_FFFF), 1.0),
                    );
                    let start_rad = 45.0_f32.to_radians();
                    let sweep_rad = 270.0_f32.to_radians();
                    let steps = 180usize;

                    for diameter in [280.0_f32, 244.0_f32] {
                        let r = (diameter - 3.5) * 0.5;
                        let mut builder = PathBuilder::stroke(px(3.5));
                        for i in 0..=steps {
                            let theta = start_rad + sweep_rad * (i as f32 / steps as f32);
                            let pt = point(px(cx_f + r * theta.cos()), px(cy_f + r * theta.sin()));
                            if i == 0 {
                                builder.move_to(pt);
                            } else {
                                builder.line_to(pt);
                            }
                        }
                        if let Ok(path) = builder.build() {
                            let pb = path.bounds;
                            let y_mid = pb.bottom() - pb.size.height * 0.55;
                            let lower_mask = gpui::ContentMask {
                                bounds: Bounds::from_corners(
                                    point(bounds.left(), y_mid),
                                    point(bounds.right(), bounds.bottom()),
                                ),
                            };
                            let upper_mask = gpui::ContentMask {
                                bounds: Bounds::from_corners(
                                    point(bounds.left(), bounds.top()),
                                    point(bounds.right(), y_mid),
                                ),
                            };
                            window.with_content_mask(Some(lower_mask), |window| {
                                window.paint_path(path.clone(), lower_bg);
                            });
                            window.with_content_mask(Some(upper_mask), |window| {
                                window.paint_path(path, upper_bg);
                            });
                        }
                    }
                },
            )
            .w(px(280.0))
            .h(px(280.0)),
        )
}

#[cfg(test)]
#[gpui::test]
fn stale_submission_does_not_activate_or_retarget_another_draft(cx: &mut gpui::TestAppContext) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let client = ClientHandle::for_snapshot_test(rt.handle(), Default::default());
    cx.update(gpui_kit::init);
    let win = cx.open_window(gpui::size(px(900.0), px(720.0)), move |window, cx| {
        WorkbenchView::new(client, window, cx)
    });
    win.update(cx, |view, window, cx| {
        assert!(!view.submission_is_current("late"));
        view.client
            .with_workspace_mut(|ws| ws.set_active_session(Some("new".into())));
        assert!(view.submission_is_current("new"));
        let composer = view.home_composer.clone();
        view.on_composer_event(
            &composer,
            &ComposerHostEvent::SubmittedToSession {
                session_id: "late".into(),
            },
            window,
            cx,
        );
        assert!(view.active_session_id.is_none());
        let key = DraftKey::Session("new".into());
        view.client
            .retain_recovered_payload(
                "new",
                &cst_client::ComposerDraft {
                    text: "recovered".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let client_message_id = view
            .client
            .with_outbox(|ob| ob.session_items("new")[0].client_message_id.clone());
        let confirmed = view
            .client
            .with_workspace(|ws| ws.draft_edit_revision(&key));
        view.client
            .with_workspace_mut(|ws| ws.draft_mut(key.clone()).text = "later".into());
        view.execute_overwrite_action(
            PendingDraftOverwriteAction::OutboxItem {
                session_id: "new".into(),
                client_message_id,
            },
            confirmed,
            window,
            cx,
        );
        view.client
            .with_workspace(|ws| assert_eq!(ws.draft(&key).unwrap().text, "later"));
        view.client
            .with_outbox(|ob| assert_eq!(ob.session_items("new").len(), 1));
    })
    .unwrap();
}

#[cfg(test)]
#[gpui::test]
fn home_composer_submit_marks_first_turn_while_session_switch_does_not(
    cx: &mut gpui::TestAppContext,
) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let client = ClientHandle::for_snapshot_test(rt.handle(), Default::default());
    cx.update(gpui_kit::init);
    let win = cx.open_window(gpui::size(px(900.0), px(720.0)), move |window, cx| {
        WorkbenchView::new(client, window, cx)
    });
    let events: Rc<std::cell::RefCell<Vec<(String, bool)>>> = Rc::new(Default::default());
    let events_sub = Rc::clone(&events);
    let _sub = win
        .update(cx, |_view, _window, cx| {
            let entity = cx.entity();
            cx.subscribe(&entity, move |_, _, ev: &WorkbenchEvent, _| {
                if let WorkbenchEvent::ActivatedSession {
                    session_id,
                    from_home_submit,
                } = ev
                {
                    events_sub
                        .borrow_mut()
                        .push((session_id.clone(), *from_home_submit));
                }
            })
        })
        .unwrap();

    win.update(cx, |view, window, cx| {
        let list = view.message_list.clone();
        view.on_message_list_event(
            &list,
            &MessageListEvent::SwitchToSession("existing-1".into()),
            window,
            cx,
        );
        view.sync_route_and_sky(None, 0.0, window, cx);
        view.client
            .with_workspace_mut(|ws| ws.set_active_session(Some("fresh-home".into())));
        let home_comp = view.home_composer.clone();
        view.on_composer_event(
            &home_comp,
            &ComposerHostEvent::SubmittedToSession {
                session_id: "fresh-home".into(),
            },
            window,
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();

    assert_eq!(
        *events.borrow(),
        vec![
            ("existing-1".to_owned(), false),
            ("fresh-home".to_owned(), true),
        ]
    );
}
