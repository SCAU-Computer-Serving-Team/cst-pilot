use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::time::Instant;

use chrono::{DateTime, Local, NaiveDate};
use cst_client::{ClientError, ClientHandle, SessionSummary};
use gpui::KeyDownEvent;
use gpui::{MouseButton, MouseMoveEvent, Pixels, Point, ScrollStrategy, Size, size};
use gpui_kit::assets::IconName;
use gpui_kit::base::{ElementExt as _, FocusTrapElement as _};
use gpui_kit::base::{VirtualListScrollHandle, v_virtual_list};
use gpui_kit::component::Icon;
use gpui_kit::component::input::{Escape, Input, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, TestSupportExt,
    Window, div, px,
};

use crate::accessibility::A11yElementExt as _;
use crate::background::{FrostedGlassSpec, render_frosted_surface};
use crate::sessions::resolve_batch_context_targets;
use crate::shell::modal_view::{ModalShell, ModalWidth};
use crate::theme::kbd_focus::{
    DialogActionNav, KbdRowTarget, KbdTone, pointer_moved_past_threshold,
    render_gliding_row_indicator, use_dialog_action_nav,
};
use crate::theme::smooth_scroll::{SmoothWheelController, smooth_wheel_scroll};
use crate::theme::{
    DesktopPalette, DesktopThemeGlobal, apply_scale, cjk_inline_label, height, icon, layout,
    motion, radius, scale, space,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionDayGroup {
    Today,
    LastWeek,
    LastMonth,
    Earlier,
}

impl SessionDayGroup {
    pub fn title(self) -> &'static str {
        match self {
            Self::Today => "今天",
            Self::LastWeek => "最近一周",
            Self::LastMonth => "最近一个月",
            Self::Earlier => "更早",
        }
    }
}

#[derive(Debug, Clone)]
pub enum VirtualSessionRow {
    GroupHeader(SessionDayGroup),
    Session(SessionSummary),
}

/// Groups sessions by natural calendar day relative to `today` in local timezone, omitting empty groups.
pub fn group_sessions_by_natural_day(
    sessions: &[SessionSummary],
    today: NaiveDate,
) -> Vec<VirtualSessionRow> {
    let mut g_today = Vec::new();
    let mut g_week = Vec::new();
    let mut g_month = Vec::new();
    let mut g_earlier = Vec::new();

    for sess in sessions {
        let bucket = sess
            .updated_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Local).date_naive())
            .map(|date| {
                let days = today.signed_duration_since(date).num_days();
                if days <= 0 {
                    SessionDayGroup::Today
                } else if days <= 7 {
                    SessionDayGroup::LastWeek
                } else if days <= 30 {
                    SessionDayGroup::LastMonth
                } else {
                    SessionDayGroup::Earlier
                }
            })
            .unwrap_or(SessionDayGroup::Today);

        match bucket {
            SessionDayGroup::Today => g_today.push(sess.clone()),
            SessionDayGroup::LastWeek => g_week.push(sess.clone()),
            SessionDayGroup::LastMonth => g_month.push(sess.clone()),
            SessionDayGroup::Earlier => g_earlier.push(sess.clone()),
        }
    }

    let mut out = Vec::new();
    for (grp, list) in [
        (SessionDayGroup::Today, g_today),
        (SessionDayGroup::LastWeek, g_week),
        (SessionDayGroup::LastMonth, g_month),
        (SessionDayGroup::Earlier, g_earlier),
    ] {
        if !list.is_empty() {
            out.push(VirtualSessionRow::GroupHeader(grp));
            for item in list {
                out.push(VirtualSessionRow::Session(item));
            }
        }
    }
    out
}

#[derive(Debug, Clone)]
struct ContextMenuTarget {
    session_id: String,
    current_title: String,
    batch: bool,
    anchor_x: Option<f32>,
}

#[derive(Debug, Clone)]
pub enum AllSessionsEvent {
    NavigateBack,
    NewSession,
    OpenSession(String),
    SessionDeleted(String),
    SessionRenamed(String),
    AiRenameSessions(Vec<String>),
    Notice(String),
    ErrorMessage(String),
}

pub struct AllSessionsView {
    client: ClientHandle,
    scroll_handle: VirtualListScrollHandle,
    smooth_scroll: SmoothWheelController,
    batch_mode: bool,
    pending_confirm_delete_targets: Option<Vec<String>>,
    last_confirm_delete_count: Option<usize>,
    confirm_delete_clears_batch: bool,
    confirm_delete_trap_focus: FocusHandle,
    selected_ids: BTreeSet<String>,
    optimistically_hidden_ids: BTreeSet<String>,
    optimistic_titles: BTreeMap<String, String>,
    ai_rename_in_flight: HashMap<String, Instant>,
    ai_rename_reveals: HashMap<String, (String, Instant)>,
    ai_rename_optimistic_titles: HashMap<String, String>,
    context_menu: Option<ContextMenuTarget>,
    last_context_menu: Option<(ContextMenuTarget, Pixels)>,
    context_menu_focus: FocusHandle,
    context_menu_idx: usize,
    context_menu_kbd_active: bool,
    context_menu_prior_focus: Option<FocusHandle>,
    content_col_left: Rc<Cell<f32>>,
    content_col_width: Rc<Cell<f32>>,
    renaming_session_id: Option<String>,
    rename_input: Option<Entity<InputState>>,
    last_rename_title: Option<String>,
    focus: FocusHandle,
    rename_trap_focus: FocusHandle,
    rename_prior_focus: Option<FocusHandle>,
    keyboard_session: Option<String>,
    last_keyboard_row: Option<usize>,
    last_pointer_pos: Option<Point<Pixels>>,
    cached_rows: Vec<VirtualSessionRow>,
    cached_sizes: Rc<Vec<Size<Pixels>>>,
}

impl EventEmitter<AllSessionsEvent> for AllSessionsView {}

impl AllSessionsView {
    pub fn new(client: ClientHandle, cx: &mut Context<Self>) -> Self {
        Self {
            client,
            scroll_handle: VirtualListScrollHandle::new(),
            smooth_scroll: SmoothWheelController::new(),
            batch_mode: false,
            pending_confirm_delete_targets: None,
            last_confirm_delete_count: None,
            confirm_delete_clears_batch: false,
            confirm_delete_trap_focus: cx.focus_handle(),
            selected_ids: BTreeSet::new(),
            optimistically_hidden_ids: BTreeSet::new(),
            optimistic_titles: BTreeMap::new(),
            ai_rename_in_flight: HashMap::new(),
            ai_rename_reveals: HashMap::new(),
            ai_rename_optimistic_titles: HashMap::new(),
            context_menu: None,
            last_context_menu: None,
            context_menu_focus: cx.focus_handle(),
            context_menu_idx: 0,
            context_menu_kbd_active: false,
            context_menu_prior_focus: None,
            content_col_left: Rc::new(Cell::new(0.0)),
            content_col_width: Rc::new(Cell::new(0.0)),
            renaming_session_id: None,
            rename_input: None,
            last_rename_title: None,
            focus: cx.focus_handle(),
            rename_trap_focus: cx.focus_handle(),
            rename_prior_focus: None,
            keyboard_session: None,
            last_keyboard_row: None,
            last_pointer_pos: None,
            cached_rows: Vec::new(),
            cached_sizes: Rc::new(Vec::new()),
        }
    }

    pub fn is_batch_mode(&self) -> bool {
        self.batch_mode
            || self.pending_confirm_delete_targets.is_some()
            || self.context_menu.is_some()
            || self.renaming_session_id.is_some()
    }

    pub(crate) fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    pub(crate) fn focus_from_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.last_pointer_pos = Some(window.mouse_position());
        self.last_keyboard_row = None;
        self.keyboard_session =
            group_sessions_by_natural_day(&self.visible_sessions(), Local::now().date_naive())
                .into_iter()
                .find_map(|row| match row {
                    VirtualSessionRow::Session(session) => Some(session.id),
                    VirtualSessionRow::GroupHeader(_) => None,
                });
        cx.notify();
    }

    pub(crate) fn dismiss_context_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.context_menu.take().is_some() {
            self.context_menu_kbd_active = false;
            self.context_menu_prior_focus = None;
            cx.notify();
            return true;
        }
        false
    }

    fn open_context_menu(
        &mut self,
        target: ContextMenuTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context_menu_prior_focus = window.focused(cx);
        self.context_menu_idx = 0;
        self.context_menu_kbd_active = false;
        self.context_menu = Some(target);
        self.context_menu_focus.focus(window, cx);
        cx.notify();
    }

    fn close_context_menu_restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            self.context_menu_kbd_active = false;
            if let Some(prior) = self.context_menu_prior_focus.take() {
                prior.focus(window, cx);
            } else {
                self.focus.focus(window, cx);
            }
            cx.notify();
        }
    }

    fn activate_context_menu_item(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.context_menu.take() else {
            return;
        };
        self.context_menu_kbd_active = false;
        self.context_menu_prior_focus = None;
        if menu.batch {
            let ordered_ids: Vec<String> =
                self.visible_sessions().into_iter().map(|s| s.id).collect();
            let resolved =
                resolve_batch_context_targets(&menu.session_id, &self.selected_ids, &ordered_ids);
            let clicked_in_selection = self.selected_ids.contains(&menu.session_id);
            match idx {
                0 => {
                    if clicked_in_selection {
                        self.selected_ids.clear();
                        self.batch_mode = false;
                    }
                    cx.emit(AllSessionsEvent::AiRenameSessions(resolved));
                    self.focus.focus(window, cx);
                    cx.notify();
                }
                1 => {
                    self.request_delete_confirm_for_targets(
                        resolved,
                        clicked_in_selection,
                        window,
                        cx,
                    );
                }
                _ => {}
            }
        } else {
            match idx {
                0 => self.open_rename_modal(menu.session_id, menu.current_title, window, cx),
                1 => {
                    cx.emit(AllSessionsEvent::AiRenameSessions(vec![menu.session_id]));
                    self.focus.focus(window, cx);
                    cx.notify();
                }
                2 => {
                    self.batch_mode = true;
                    self.selected_ids.clear();
                    self.selected_ids.insert(menu.session_id);
                    self.focus.focus(window, cx);
                    cx.notify();
                }
                3 => {
                    self.delete_sessions_optimistic(vec![menu.session_id], false, cx);
                    self.focus.focus(window, cx);
                }
                _ => {}
            }
        }
    }

    pub(crate) fn has_rename_modal(&self) -> bool {
        self.renaming_session_id.is_some() || self.pending_confirm_delete_targets.is_some()
    }

    pub(crate) fn focus_primary_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(input) = &self.rename_input {
            input.update(cx, |inp, cx| inp.focus(window, cx));
            cx.notify();
            return true;
        }
        false
    }

    pub(crate) fn reset_surface(&mut self, cx: &mut Context<Self>) {
        self.batch_mode = false;
        self.pending_confirm_delete_targets = None;
        self.last_confirm_delete_count = None;
        self.confirm_delete_clears_batch = false;
        self.selected_ids.clear();
        self.context_menu = None;
        self.context_menu_kbd_active = false;
        self.context_menu_prior_focus = None;
        self.renaming_session_id = None;
        self.rename_input = None;
        self.rename_prior_focus = None;
        self.keyboard_session = None;
        self.last_keyboard_row = None;
        self.last_pointer_pos = None;
        cx.notify();
    }

    fn on_list_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.keyboard_session.is_some()
            && pointer_moved_past_threshold(&mut self.last_pointer_pos, event.position)
        {
            self.keyboard_session = None;
            cx.notify();
        }
    }

    fn keyboard_row(&self) -> Option<usize> {
        let id = self.keyboard_session.as_deref()?;
        self.cached_rows
            .iter()
            .position(|row| matches!(row, VirtualSessionRow::Session(session) if session.id == id))
    }

    fn kbd_indicator_target(&self, row_idx: usize) -> Option<KbdRowTarget> {
        let row_top: f32 = self.cached_sizes[..row_idx]
            .iter()
            .map(|size| f32::from(size.height))
            .sum();
        let row_h = f32::from(self.cached_sizes.get(row_idx)?.height);
        Some(KbdRowTarget {
            top: row_top - 2.0,
            height: row_h + 4.0,
            inset_x: -3.0,
            corner_radius: 6.5,
        })
    }

    fn session_rows(&self) -> Vec<(usize, String)> {
        self.cached_rows
            .iter()
            .enumerate()
            .filter_map(|(idx, row)| match row {
                VirtualSessionRow::Session(sess) => Some((idx, sess.id.clone())),
                VirtualSessionRow::GroupHeader(_) => None,
            })
            .collect()
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_rename_modal()
            || self.pending_confirm_delete_targets.is_some()
            || self.context_menu.is_some()
            || !self.focus.is_focused(window)
            || event.keystroke.modifiers != gpui::Modifiers::default()
        {
            return;
        }
        if event.keystroke.key.as_str() == "escape" && !self.batch_mode {
            cx.stop_propagation();
            cx.emit(AllSessionsEvent::NavigateBack);
            return;
        }
        let sessions = self.session_rows();
        if sessions.is_empty() {
            return;
        }
        let len = sessions.len();
        let current = self
            .keyboard_session
            .as_deref()
            .and_then(|id| sessions.iter().position(|(_, sid)| sid == id));
        let next = match event.keystroke.key.as_str() {
            "down" => current.map_or(0, |idx| (idx + 1) % len),
            "up" => current
                .and_then(|idx| idx.checked_sub(1))
                .unwrap_or(len - 1),
            "home" => 0,
            "end" => len - 1,
            key @ ("enter" | "space") if !event.is_held => {
                if let Some(idx) = current {
                    let sid = sessions[idx].1.clone();
                    if self.batch_mode {
                        if !self.selected_ids.remove(&sid) {
                            self.selected_ids.insert(sid);
                        }
                        cx.notify();
                    } else if key == "enter" {
                        cx.emit(AllSessionsEvent::OpenSession(sid));
                    } else {
                        return;
                    }
                    cx.stop_propagation();
                }
                return;
            }
            _ => return,
        };
        self.keyboard_session = Some(sessions[next].1.clone());
        self.last_pointer_pos = Some(window.mouse_position());
        self.scroll_handle
            .scroll_to_item(sessions[next].0, ScrollStrategy::Nearest);
        cx.stop_propagation();
        cx.notify();
    }

    fn close_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.renaming_session_id = None;
        self.rename_input = None;
        self.rename_prior_focus
            .take()
            .unwrap_or_else(|| self.focus.clone())
            .focus(window, cx);
        cx.notify();
    }

    pub fn dismiss_batch_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.pending_confirm_delete_targets.take().is_some() {
            self.confirm_delete_clears_batch = false;
            self.focus.focus(window, cx);
        } else if self.renaming_session_id.is_some() {
            self.close_rename(window, cx);
        } else if self.context_menu.is_some() {
            self.close_context_menu_restore_focus(window, cx);
            return true;
        } else if self.batch_mode {
            self.batch_mode = false;
            self.selected_ids.clear();
            self.focus.focus(window, cx);
        } else {
            return false;
        }
        cx.notify();
        true
    }

    pub(crate) fn sync_ai_rename_state(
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

    pub(crate) fn visible_sessions(&self) -> Vec<SessionSummary> {
        self.client
            .snapshot()
            .sessions
            .iter()
            .filter(|s| !self.optimistically_hidden_ids.contains(&s.id))
            .cloned()
            .map(|mut s| {
                if let Some(title) = self.optimistic_titles.get(&s.id) {
                    s.title.clone_from(title);
                } else if let Some(title) = self.ai_rename_optimistic_titles.get(&s.id) {
                    s.title.clone_from(title);
                }
                s
            })
            .collect()
    }

    fn prune_selection(&mut self, visible: &[SessionSummary]) {
        let ids: BTreeSet<_> = visible.iter().map(|s| s.id.as_str()).collect();
        self.selected_ids.retain(|id| ids.contains(id.as_str()));
    }

    fn toggle_select_all(&mut self, cx: &mut Context<Self>) {
        let visible_ids: Vec<String> = self.visible_sessions().into_iter().map(|s| s.id).collect();
        if visible_ids.is_empty() {
            return;
        }
        if visible_ids.iter().all(|id| self.selected_ids.contains(id)) {
            self.selected_ids.clear();
        } else {
            self.selected_ids = visible_ids.into_iter().collect();
        }
        cx.notify();
    }

    fn request_batch_delete_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let visible = self.visible_sessions();
        self.prune_selection(&visible);
        let targets: Vec<String> = visible
            .into_iter()
            .filter(|s| self.selected_ids.contains(&s.id))
            .map(|s| s.id)
            .collect();
        self.request_delete_confirm_for_targets(targets, true, window, cx);
    }

    fn request_delete_confirm_for_targets(
        &mut self,
        targets: Vec<String>,
        clears_batch: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let visible = self.visible_sessions();
        let frozen: Vec<String> = targets
            .into_iter()
            .filter(|id| visible.iter().any(|s| &s.id == id))
            .collect();
        if frozen.is_empty() {
            return;
        }
        self.pending_confirm_delete_targets = Some(frozen);
        self.confirm_delete_clears_batch = clears_batch;
        self.confirm_delete_trap_focus.focus(window, cx);
        cx.notify();
    }

    fn execute_batch_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(targets) = self.pending_confirm_delete_targets.take() else {
            return;
        };
        let clears_batch = std::mem::take(&mut self.confirm_delete_clears_batch);
        if targets.is_empty() {
            self.focus.focus(window, cx);
            cx.notify();
            return;
        }
        if clears_batch {
            self.selected_ids.clear();
            self.batch_mode = false;
        } else {
            for id in &targets {
                self.selected_ids.remove(id);
            }
        }
        self.focus.focus(window, cx);
        self.delete_sessions_optimistic(targets, true, cx);
    }

    pub(crate) fn delete_sessions_optimistic(
        &mut self,
        mut targets: Vec<String>,
        notify_on_success: bool,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = None;
        let snap = self.client.snapshot();
        targets.retain(|id| {
            snap.sessions.iter().any(|s| &s.id == id)
                && !self.optimistic_titles.contains_key(id)
                && self.optimistically_hidden_ids.insert(id.clone())
        });
        if targets.is_empty() {
            cx.notify();
            return;
        }
        self.selected_ids
            .retain(|id| !self.optimistically_hidden_ids.contains(id));
        cx.notify();

        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let mut failures = BTreeSet::new();
            let mut succeeded = 0usize;
            for sid in &targets {
                match client.delete_session(sid.clone()).await {
                    Ok(_) => {
                        succeeded += 1;
                        let _ = weak.update(cx, |_, cx| {
                            cx.emit(AllSessionsEvent::SessionDeleted(sid.clone()))
                        });
                    }
                    Err(err) => {
                        failures.insert(match err {
                            ClientError::Conflict { message, .. } => message,
                            other => other.to_string(),
                        });
                    }
                }
            }

            let refreshed = client.refresh_globals().await;
            let _ = weak.update(cx, |this, cx| {
                // Only settle this batch. SSE may already have removed rows belonging to another batch.
                for id in &targets {
                    this.optimistically_hidden_ids.remove(id);
                }
                if !failures.is_empty() {
                    let msg = failures.into_iter().collect::<Vec<_>>().join("；");
                    cx.emit(AllSessionsEvent::ErrorMessage(format!(
                        "部分会话未能删除：{msg}"
                    )));
                } else if let Err(err) = refreshed {
                    cx.emit(AllSessionsEvent::ErrorMessage(err.to_string()));
                } else if notify_on_success && succeeded > 0 {
                    cx.emit(AllSessionsEvent::Notice(format!(
                        "已删除 {succeeded} 个会话"
                    )));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_rename_modal(
        &mut self,
        session_id: String,
        current_title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = None;
        if !self.can_rename(&session_id) {
            cx.notify();
            return;
        }
        self.rename_prior_focus = window.focused(cx).filter(|f| {
            self.focus.contains(f, window) && !self.context_menu_focus.contains(f, window)
        });
        self.renaming_session_id = Some(session_id);
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder("输入会话标题…");
            state.set_value(current_title, window, cx);
            state.focus(window, cx);
            state
        });
        self.rename_input = Some(input);
        cx.notify();
    }

    fn submit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(sid), Some(input)) =
            (self.renaming_session_id.clone(), self.rename_input.as_ref())
        else {
            return;
        };
        if super::input_is_composing(input, window, cx) {
            return;
        }
        let title = input.read(cx).value();
        if self.rename_session(sid, title.trim().to_owned(), cx) {
            self.close_rename(window, cx);
        }
    }

    pub(crate) fn can_rename(&self, sid: &str) -> bool {
        !self.optimistically_hidden_ids.contains(sid)
            && !self.optimistic_titles.contains_key(sid)
            && self.client.snapshot().sessions.iter().any(|s| s.id == sid)
    }

    pub(crate) fn rename_session(
        &mut self,
        sid: String,
        name: String,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.can_rename(&sid) {
            cx.emit(AllSessionsEvent::ErrorMessage(
                "会话已移除或正在更新。".into(),
            ));
            return false;
        }
        if name.is_empty() || name.chars().count() > 160 {
            let msg = if name.is_empty() {
                "会话标题不能为空。"
            } else {
                "会话标题不能超过 160 个字符。"
            };
            cx.emit(AllSessionsEvent::ErrorMessage(msg.into()));
            return false;
        }

        self.optimistic_titles.insert(sid.clone(), name.clone());
        cx.notify();
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let res = client.rename_session(sid.clone(), name).await;
            let refresh = client.refresh_globals().await;
            let _ = weak.update(cx, |this, cx| {
                // The snapshot is authoritative after refresh (including server normalization
                // and edits made from another view). Never retain a completed title override.
                this.optimistic_titles.remove(&sid);
                let rename_ok = res.is_ok();
                if rename_ok {
                    cx.emit(AllSessionsEvent::SessionRenamed(sid.clone()));
                }
                if let Some(err) = res.err().or_else(|| refresh.err()) {
                    cx.emit(AllSessionsEvent::ErrorMessage(err.to_string()));
                }
                cx.notify();
            });
        })
        .detach();
        true
    }

    fn menu_top(&self, session_id: &str, batch: bool) -> Option<Pixels> {
        let idx = self.cached_rows.iter().position(
            |row| matches!(row, VirtualSessionRow::Session(session) if session.id == session_id),
        )?;
        let scroll = self.scroll_handle.base_handle();
        let row_top = self.cached_sizes[..idx]
            .iter()
            .fold(scroll.offset().y, |top, size| top + size.height);
        menu_top_in_viewport(row_top, scroll.bounds().size.height, batch).map(|y| space::GROUP + y)
    }

    fn resolved_menu_anchor_x(&self, pointer_x: Pixels, batch: bool) -> Option<f32> {
        let col_w = self.content_col_width.get();
        if col_w <= 1.0 {
            return None;
        }
        let menu_w = if batch { 164.0 } else { 200.0 };
        let rel_x = f32::from(pointer_x) - self.content_col_left.get();
        Some(rel_x.clamp(0.0, (col_w - menu_w).max(0.0)))
    }

    fn render_virtual_range(
        &mut self,
        range: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui_kit::AnyElement> {
        let theme_global = DesktopThemeGlobal::current(cx);
        let palette = theme_global.palette;
        let entity: Entity<Self> = cx.entity();
        let batch_mode = self.batch_mode;

        let mut elements = Vec::with_capacity(range.len());
        for idx in range {
            let Some(row) = self.cached_rows.get(idx).cloned() else {
                continue;
            };
            match row {
                VirtualSessionRow::GroupHeader(group) => {
                    let is_first = idx == 0;
                    elements.push(
                        apply_scale(div(), scale::UI)
                            .id(SharedString::from(format!(
                                "all-sessions-group-{:?}",
                                group
                            )))
                            .test_support()
                            .w_full()
                            .h(if is_first { px(28.0) } else { px(52.0) })
                            .when(!is_first, |el| el.pt(space::GROUP))
                            .pb(space::INLINE)
                            .px(space::COMPONENT)
                            .text_color(palette.text_secondary)
                            .flex()
                            .items_start()
                            .child(
                                div()
                                    .h(px(20.0))
                                    .flex()
                                    .items_center()
                                    .child(cjk_inline_label(group.title())),
                            )
                            .into_any_element(),
                    );
                }
                VirtualSessionRow::Session(sess) => {
                    let sid = sess.id.clone();
                    let is_checked = self.selected_ids.contains(&sid);
                    let title_str = if sess.title.trim().is_empty() {
                        "新对话".to_owned()
                    } else {
                        sess.title.clone()
                    };

                    let ent_click = entity.clone();
                    let sid_click = sid.clone();
                    let ent_rclick = entity.clone();
                    let sid_rclick = sid.clone();
                    let title_rclick = title_str.clone();
                    let ent_more = entity.clone();
                    let sid_more = sid.clone();
                    let title_more = title_str.clone();

                    let scale_factor = window.scale_factor();
                    let slot_w = motion::snap_device_px(
                        gpui_kit::base::motion::transition(
                            SharedString::from(format!("all-sess-shift-{sid}")),
                            if batch_mode { 24.0_f32 } else { 0.0 },
                            gpui_kit::base::motion::Transition::new(if batch_mode {
                                motion::NORMAL
                            } else {
                                motion::SURFACE_CLOSE
                            })
                            .ease(motion::ease_out()),
                            window,
                            cx,
                        ),
                        scale_factor,
                    );
                    let slot_ratio = (slot_w / 24.0).clamp(0.0, 1.0);
                    let mut left_row = div().flex().items_center().min_w_0().flex_1();

                    if batch_mode || slot_w > 0.5 {
                        let chk_mark = motion::animated_checkbox_mark(
                            format!("all-sessions-chk-{sid}"),
                            batch_mode && is_checked,
                            px(12.0),
                            palette.text_on_accent,
                            window,
                            cx,
                        );
                        let (chk_bg, chk_border) = motion::animated_checkbox_colors(
                            format!("all-sessions-chk-box-{sid}"),
                            batch_mode && is_checked,
                            false,
                            &palette,
                            window,
                            cx,
                        );
                        left_row = left_row.child(
                            div()
                                .w(px(slot_w))
                                .h(px(16.0))
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .flex_shrink_0()
                                .opacity(slot_ratio)
                                .child(
                                    div()
                                        .w(px(16.0))
                                        .h(px(16.0))
                                        .rounded(radius::CONTROL)
                                        .border_1()
                                        .border_color(chk_border)
                                        .bg(chk_bg)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .flex_shrink_0()
                                        .children(chk_mark),
                                ),
                        );
                    }

                    let reduce_motion = cx.reduce_motion();
                    let title_label = SharedString::from(title_str.clone());
                    let title_slot = if let Some(&started_at) = self.ai_rename_in_flight.get(&sid) {
                        div().flex_1().min_w_0().child(
                            crate::workbench::turn_segments::render_running_light_label_with_scale(
                                &title_str,
                                !reduce_motion,
                                started_at,
                                palette.text_secondary,
                                palette.text_primary,
                                scale::BODY,
                                window,
                                cx,
                            ),
                        )
                    } else if let Some((reveal_title, started_at)) =
                        self.ai_rename_reveals.get(&sid)
                    {
                        div().flex_1().min_w_0().child(
                            crate::workbench::turn_segments::render_streaming_title_label(
                                reveal_title,
                                !reduce_motion,
                                *started_at,
                                palette.text_primary,
                                scale::BODY,
                                window,
                                cx,
                            ),
                        )
                    } else {
                        apply_scale(div(), scale::BODY)
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(palette.text_primary)
                            .child(cjk_inline_label(title_str))
                    };
                    left_row = left_row.child(title_slot);

                    let right_slot = (!batch_mode).then(|| {
                        let more_id = SharedString::from(format!("all-sessions-more-btn-{sid}"));
                        div().flex().items_center().flex_shrink_0().child(
                            div()
                                .id(more_id.clone())
                                .test_support()
                                .a11y_button(more_id, format!("会话操作：{title_label}"))
                                .w(height::CONTROL)
                                .h(height::CONTROL)
                                .rounded(radius::CONTROL)
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(|s| s.bg(palette.bg_item_hover))
                                .capture_any_mouse_down(
                                    crate::shell::keep_popover_open_on_mouse_down,
                                )
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    let s_id = sid_more.clone();
                                    let t_cur = title_more.clone();
                                    ent_more.update(cx, |this, cx| {
                                        let closing = this
                                            .context_menu
                                            .as_ref()
                                            .is_some_and(|m| m.session_id == s_id);
                                        if closing {
                                            this.close_context_menu_restore_focus(window, cx);
                                        } else {
                                            this.open_context_menu(
                                                ContextMenuTarget {
                                                    session_id: s_id,
                                                    current_title: t_cur,
                                                    batch: false,
                                                    anchor_x: None,
                                                },
                                                window,
                                                cx,
                                            );
                                        }
                                    });
                                })
                                .child(
                                    Icon::new(IconName::Ellipsis)
                                        .size(px(16.0))
                                        .text_color(palette.text_secondary),
                                ),
                        )
                    });

                    let row_id = SharedString::from(format!("all-sessions-row-{sid}"));
                    let flip_scope = SharedString::from("list");
                    let row_top_y = self.cached_sizes[..idx]
                        .iter()
                        .fold(px(0.0), |acc, size| acc + size.height);
                    let flip_y = px(motion::snap_device_px(
                        f32::from(motion::flip_row_offset_y(
                            "all-sessions-list",
                            &sid,
                            &flip_scope,
                            row_top_y,
                            window,
                            cx,
                        )),
                        scale_factor,
                    ));
                    let mut row_el = div()
                        .id(row_id.clone())
                        .test_support()
                        .relative()
                        .top(flip_y)
                        .w_full()
                        .h(height::HEADER)
                        .pl(space::COMPONENT)
                        .pr(space::INLINE)
                        .rounded(radius::CONTROL)
                        .bg(if batch_mode && is_checked {
                            palette.bg_item_active
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .border_1()
                        .border_color(gpui_kit::transparent_black())
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(space::COMPONENT)
                        .when(
                            self.keyboard_session.is_none() || !self.focus.is_focused(window),
                            |row| row.hover(|s| s.bg(palette.bg_item_hover)),
                        )
                        .capture_any_mouse_down(|event, window, cx| {
                            if event.button == MouseButton::Right {
                                crate::shell::keep_popover_open_on_mouse_down(event, window, cx);
                            }
                        })
                        .on_mouse_down(MouseButton::Right, move |ev, window, cx| {
                            cx.stop_propagation();
                            let s_id = sid_rclick.clone();
                            let t_cur = title_rclick.clone();
                            let pos_x = ev.position.x;
                            ent_rclick.update(cx, |this, cx| {
                                let batch = this.batch_mode;
                                let anchor_x = this.resolved_menu_anchor_x(pos_x, batch);
                                this.open_context_menu(
                                    ContextMenuTarget {
                                        session_id: s_id,
                                        current_title: t_cur,
                                        batch,
                                        anchor_x,
                                    },
                                    window,
                                    cx,
                                );
                            });
                        })
                        .on_click(move |_, window, cx| {
                            let target = sid_click.clone();
                            ent_click.update(cx, |this, cx| {
                                this.context_menu = None;
                                this.keyboard_session = None;
                                this.focus.focus(window, cx);
                                if this.batch_mode {
                                    if !this.selected_ids.remove(&target) {
                                        this.selected_ids.insert(target);
                                    }
                                    cx.notify();
                                } else {
                                    cx.emit(AllSessionsEvent::OpenSession(target));
                                }
                            });
                        });
                    if batch_mode {
                        row_el = row_el.a11y_checkbox(row_id, title_label, is_checked);
                    } else {
                        row_el = row_el.a11y_listitem(row_id, title_label, false);
                    }

                    elements.push(
                        row_el
                            .child(left_row)
                            .children(right_slot)
                            .into_any_element(),
                    );
                }
            }
        }
        elements
    }

    #[allow(clippy::too_many_arguments)]
    fn render_context_menu_overlay(
        &self,
        interactive: bool,
        progress: f32,
        menu: &ContextMenuTarget,
        top: Pixels,
        palette: &DesktopPalette,
        transparency_enabled: bool,
        scale_factor: f32,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let batch = menu.batch;
        let active_idx = self.context_menu_idx;
        let kbd_active = interactive && self.context_menu_kbd_active;
        let ai_slot = if batch { 0 } else { 1 };
        let delete_slot = if batch { 1 } else { 3 };

        let ai_rename_row = {
            let row = apply_scale(div(), scale::UI)
                .relative()
                .h(height::CONTROL)
                .px(space::INLINE)
                .rounded(radius::CONTROL)
                .text_color(palette.text_primary)
                .when(kbd_active && active_idx == ai_slot, |el| {
                    el.bg(palette.bg_item_active)
                })
                .flex()
                .items_center()
                .gap(space::INLINE)
                .child(
                    Icon::new(IconName::Sparkles)
                        .size(px(16.0))
                        .text_color(palette.text_secondary),
                )
                .child(cjk_inline_label("AI 重命名"));
            if interactive {
                row.id("all-sessions-ctx-ai-rename")
                    .test_support()
                    .a11y_menuitem("all-sessions-ctx-ai-rename", "AI 重命名")
                    .hover(|s| s.bg(palette.bg_item_hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate_context_menu_item(ai_slot, window, cx);
                    }))
                    .into_any_element()
            } else {
                row.into_any_element()
            }
        };

        let delete_row = {
            let row = apply_scale(div(), scale::UI_MEDIUM)
                .relative()
                .h(height::CONTROL)
                .px(space::INLINE)
                .rounded(radius::CONTROL)
                .text_color(palette.status_danger)
                .when(kbd_active && active_idx == delete_slot, |el| {
                    el.bg(palette.status_danger_subtle)
                })
                .flex()
                .items_center()
                .gap(space::INLINE)
                .child(
                    Icon::new(IconName::Trash)
                        .size(icon::MD)
                        .text_color(palette.status_danger),
                )
                .child(cjk_inline_label("删除"));
            if interactive {
                row.id("all-sessions-ctx-delete")
                    .test_support()
                    .a11y_menuitem("all-sessions-ctx-delete", "删除")
                    .hover(|s| s.bg(palette.status_danger_subtle))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate_context_menu_item(delete_slot, window, cx);
                    }))
                    .into_any_element()
            } else {
                row.into_any_element()
            }
        };

        let mut menu_box = render_frosted_surface(
            if interactive {
                if batch {
                    "all-sessions-context-menu-bwktm"
                } else {
                    "all-sessions-context-menu-uwt8w"
                }
            } else if batch {
                "all-sessions-context-menu-bwktm-exit"
            } else {
                "all-sessions-context-menu-uwt8w-exit"
            },
            FrostedGlassSpec::popover(palette).with_opacity(progress),
            palette.bg_glass,
            transparency_enabled,
            scale_factor,
        )
        .w(if batch { px(164.0) } else { px(200.0) })
        .p(if batch { px(6.0) } else { space::TIGHT })
        .rounded(radius::ROW)
        .border_1()
        .border_color(palette.border_hairline)
        .flex()
        .flex_col()
        .gap(space::MICRO);

        if !batch {
            let rename_row = {
                let row = apply_scale(div(), scale::UI)
                    .relative()
                    .h(height::CONTROL)
                    .px(space::INLINE)
                    .rounded(radius::CONTROL)
                    .text_color(palette.text_primary)
                    .when(kbd_active && active_idx == 0, |el| {
                        el.bg(palette.bg_item_active)
                    })
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .child(
                        Icon::new(IconName::Pencil)
                            .size(px(16.0))
                            .text_color(palette.text_secondary),
                    )
                    .child(cjk_inline_label("重命名"));
                if interactive {
                    row.id("all-sessions-ctx-rename")
                        .test_support()
                        .a11y_menuitem("all-sessions-ctx-rename", "重命名")
                        .hover(|s| s.bg(palette.bg_item_hover))
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.activate_context_menu_item(0, w, cx);
                        }))
                        .into_any_element()
                } else {
                    row.into_any_element()
                }
            };
            menu_box = menu_box.child(rename_row);
        }

        menu_box = menu_box.child(ai_rename_row);

        if !batch {
            let manage_row = {
                let row = apply_scale(div(), scale::UI)
                    .relative()
                    .h(height::CONTROL)
                    .px(space::INLINE)
                    .rounded(radius::CONTROL)
                    .text_color(palette.text_primary)
                    .when(kbd_active && active_idx == 2, |el| {
                        el.bg(palette.bg_item_active)
                    })
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .child(
                        Icon::new(IconName::ListChecks)
                            .size(icon::MD)
                            .text_color(palette.text_secondary),
                    )
                    .child(cjk_inline_label("管理"));
                if interactive {
                    row.id("all-sessions-ctx-manage")
                        .test_support()
                        .a11y_menuitem("all-sessions-ctx-manage", "管理")
                        .hover(|s| s.bg(palette.bg_item_hover))
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.activate_context_menu_item(2, w, cx);
                        }))
                        .into_any_element()
                } else {
                    row.into_any_element()
                }
            };
            menu_box = menu_box.child(manage_row);
        }

        menu_box = menu_box
            .child(
                div()
                    .relative()
                    .px(if batch { space::INLINE } else { space::TIGHT })
                    .py(space::MICRO)
                    .child(div().w_full().h(px(1.0)).bg(palette.border_subtle)),
            )
            .child(delete_row);

        let menu_len = if batch { 2usize } else { 4usize };
        let menu_box = if interactive {
            menu_box
                .test_support()
                .track_focus(&self.context_menu_focus)
                .role(gpui_kit::Role::Menu)
                .accessibility_id("all-sessions-context-menu")
                .aria_label(if batch {
                    "批量会话操作菜单"
                } else {
                    "会话操作菜单"
                })
                .occlude()
                .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                    if ev.keystroke.modifiers != gpui::Modifiers::default() {
                        return;
                    }
                    match ev.keystroke.key.as_str() {
                        "escape" => {
                            cx.stop_propagation();
                            this.close_context_menu_restore_focus(window, cx);
                        }
                        "down" => {
                            cx.stop_propagation();
                            this.context_menu_kbd_active = true;
                            this.context_menu_idx = (this.context_menu_idx + 1) % menu_len;
                            cx.notify();
                        }
                        "up" => {
                            cx.stop_propagation();
                            this.context_menu_kbd_active = true;
                            this.context_menu_idx =
                                (this.context_menu_idx + menu_len - 1) % menu_len;
                            cx.notify();
                        }
                        "home" => {
                            cx.stop_propagation();
                            this.context_menu_kbd_active = true;
                            this.context_menu_idx = 0;
                            cx.notify();
                        }
                        "end" => {
                            cx.stop_propagation();
                            this.context_menu_kbd_active = true;
                            this.context_menu_idx = menu_len.saturating_sub(1);
                            cx.notify();
                        }
                        "enter" | "space" => {
                            cx.stop_propagation();
                            let idx = this.context_menu_idx.min(menu_len.saturating_sub(1));
                            this.activate_context_menu_item(idx, window, cx);
                        }
                        _ => {}
                    }
                }))
                .into_any_element()
        } else {
            menu_box.into_any_element()
        };

        let mut positioned = div().absolute().top(top);
        if let Some(left_px) = menu.anchor_x {
            positioned = positioned.left(px(left_px));
        } else {
            positioned = positioned.right(space::INLINE);
        }

        let backdrop = div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .justify_center()
            .px(layout::SUBPAGE_HORIZONTAL_INSET)
            .child(
                div()
                    .relative()
                    .w_full()
                    .max_w(layout::CENTER_COLUMN_MAX_WIDTH)
                    .h_full()
                    .child(positioned.child(motion::apply_popover_motion(
                        div().rounded(radius::ROW).child(menu_box),
                        progress,
                        -6.0,
                        scale_factor,
                        Vec::new(),
                    ))),
            );

        if interactive {
            backdrop
                .id("all-sessions-menu-backdrop")
                .test_support()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.close_context_menu_restore_focus(window, cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, window, cx| {
                        this.close_context_menu_restore_focus(window, cx);
                    }),
                )
                .into_any_element()
        } else {
            backdrop.into_any_element()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_rename_modal(
        &self,
        scrim_progress: f32,
        inp: &Entity<InputState>,
        palette: &DesktopPalette,
        transparency_enabled: bool,
        scale_factor: f32,
        kbd_style: cst_client::KeyboardFocusStyleDto,
        nav: DialogActionNav,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let entity = cx.entity();
        let ent_cancel = entity.clone();
        let ent_save = entity.clone();
        let on_cancel: crate::theme::kbd_focus::DialogActionCallback = Rc::new(move |w, cx| {
            ent_cancel.update(cx, |this, cx| {
                this.close_rename(w, cx);
            });
        });
        let on_save: crate::theme::kbd_focus::DialogActionCallback = Rc::new(move |w, cx| {
            ent_save.update(cx, |this, cx| {
                this.submit_rename(w, cx);
            });
        });
        let cancel_focus = nav.fallback_focus(0, cx);
        let save_focus = nav.fallback_focus(1, cx);
        let focuses = [cancel_focus.clone(), save_focus.clone()];
        nav.clear_tracker(cx);
        let kbd_active = nav.is_keyboard_active(cx);
        let tracker_cancel = nav.tracker(cx);
        let tracker_save = nav.tracker(cx);
        let kbd_overlay = nav.render_overlay(
            kbd_style,
            &focuses,
            [KbdTone::Neutral, KbdTone::Accent],
            true,
            palette,
            window,
            cx,
        );
        let nav_move = nav.clone();
        let nav_key = nav.clone();
        let nav_click_cancel = nav.clone();
        let nav_click_save = nav.clone();
        let key_cancel = Rc::clone(&on_cancel);
        let key_save = Rc::clone(&on_save);
        let click_cancel = Rc::clone(&on_cancel);
        let click_save = Rc::clone(&on_save);

        let modal_card = ModalShell::surface(
            "all-sessions-rename-modal",
            ModalWidth::Standard,
            scrim_progress,
            palette,
            transparency_enabled,
            scale_factor,
        )
        .test_support()
        .a11y_dialog("all-sessions-rename-modal", "重命名会话")
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            if let Some(input) = &this.rename_input {
                super::consume_composing_escape(input, window, cx);
            }
        }))
        .capture_action(
            cx.listener(|this, _: &gpui_kit::component::input::MoveUp, window, cx| {
                if let Some(input) = &this.rename_input
                    && crate::shell::input_nav::handle_input_vertical_boundary(
                        input, false, window, cx,
                    )
                {
                    cx.stop_propagation();
                }
            }),
        )
        .capture_action(cx.listener(
            |this, _: &gpui_kit::component::input::MoveDown, window, cx| {
                if let Some(input) = &this.rename_input
                    && crate::shell::input_nav::handle_input_vertical_boundary(
                        input, true, window, cx,
                    )
                {
                    cx.stop_propagation();
                }
            },
        ))
        .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
            if ev.keystroke.key == "enter"
                && !ev.is_held
                && this.rename_input.as_ref().is_some_and(|input| {
                    use gpui_kit::Focusable as _;
                    input.read(cx).focus_handle(cx).is_focused(window)
                })
            {
                this.submit_rename(window, cx);
                cx.stop_propagation();
                return;
            }
            if nav_key.handle_key_down(
                ev,
                &focuses,
                true,
                key_cancel.as_ref(),
                key_save.as_ref(),
                window,
                cx,
            ) {
                cx.stop_propagation();
            }
        }))
        .child(
            apply_scale(div(), scale::BODY_SEMIBOLD)
                .relative()
                .text_color(palette.text_primary)
                .child(cjk_inline_label("重命名会话")),
        )
        .child({
            let rename_focused = {
                use gpui_kit::Focusable as _;
                inp.read(cx).focus_handle(cx).is_focused(window)
            };
            let rename_focus_ent = inp.clone();
            div()
                .id("all-sessions-rename-box")
                .relative()
                .w_full()
                .h(height::FIELD)
                .px(space::SECTION)
                .rounded(radius::CONTROL)
                .border_1()
                .border_color(if rename_focused {
                    palette.border_focus
                } else {
                    palette.border_strong
                })
                .bg(palette.bg_workspace)
                .shadow(palette.inline_edit_shadows(if rename_focused { 1.0 } else { 0.0 }))
                .flex()
                .items_center()
                .on_click(move |_, w, cx| {
                    rename_focus_ent.update(cx, |s, cx| s.focus(w, cx));
                })
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(inp)
                            .accessibility_id("all-sessions-rename-input")
                            .aria_label("会话标题")
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .p_0(),
                    ),
                )
        })
        .child(
            div()
                .relative()
                .flex()
                .justify_end()
                .gap(space::INLINE)
                .child(
                    apply_scale(div(), scale::UI)
                        .id("all-sessions-rename-cancel-btn")
                        .test_support()
                        .track_focus(&cancel_focus)
                        .tab_index(0)
                        .a11y_button("all-sessions-rename-cancel-btn", "取消")
                        .h(height::CONTROL)
                        .px(space::COMPONENT)
                        .rounded(radius::CONTROL)
                        .border_1()
                        .border_color(palette.border_strong)
                        .bg(palette.bg_workspace)
                        .text_color(palette.text_primary)
                        .flex()
                        .items_center()
                        .when(!kbd_active, |el| el.hover(|s| s.bg(palette.bg_surface)))
                        .on_click(move |_, window, cx| {
                            nav_click_cancel.clear_keyboard(window, cx);
                            click_cancel(window, cx);
                        })
                        .child(cjk_inline_label("取消"))
                        .on_prepaint(move |bounds, _, _| tracker_cancel.set(0, bounds)),
                )
                .child(
                    apply_scale(div(), scale::UI_MEDIUM)
                        .id("all-sessions-rename-save-btn")
                        .test_support()
                        .track_focus(&save_focus)
                        .tab_index(0)
                        .a11y_button("all-sessions-rename-save-btn", "保存")
                        .h(height::CONTROL)
                        .px(space::SECTION)
                        .rounded(radius::CONTROL)
                        .bg(palette.accent_solid)
                        .text_color(palette.text_on_accent)
                        .flex()
                        .items_center()
                        .when(!kbd_active, |el| el.hover(|s| s.bg(palette.accent_hover)))
                        .on_click(move |_, window, cx| {
                            nav_click_save.clear_keyboard(window, cx);
                            click_save(window, cx);
                        })
                        .child(cjk_inline_label("保存"))
                        .on_prepaint(move |bounds, _, _| tracker_save.set(1, bounds)),
                )
                .child(kbd_overlay),
        );

        let wrapped_modal = div()
            .tab_stop(false)
            .focus_trap("all-sessions-rename-trap", &self.rename_trap_focus)
            .child(motion::apply_modal_motion(
                modal_card,
                scrim_progress,
                scale_factor,
                Vec::new(),
            ));

        ModalShell::workspace_scrim(
            "all-sessions-rename-scrim",
            scrim_progress,
            palette,
            transparency_enabled,
            scale_factor,
        )
        .test_support()
        .occlude()
        .on_mouse_move(move |ev: &MouseMoveEvent, w, cx| {
            nav_move.handle_mouse_move(ev, w, cx);
        })
        .child(wrapped_modal)
        .into_any_element()
    }

    fn render_rename_modal_inert(
        scrim_progress: f32,
        title_text: &str,
        palette: &DesktopPalette,
        transparency_enabled: bool,
        scale_factor: f32,
    ) -> gpui_kit::AnyElement {
        let modal_card = ModalShell::surface(
            "all-sessions-rename-modal-exit",
            ModalWidth::Standard,
            scrim_progress,
            palette,
            transparency_enabled,
            scale_factor,
        )
        .child(
            apply_scale(div(), scale::BODY_SEMIBOLD)
                .relative()
                .text_color(palette.text_primary)
                .child(cjk_inline_label("重命名会话")),
        )
        .child(
            apply_scale(div(), scale::UI)
                .relative()
                .w_full()
                .h(height::FIELD)
                .px(space::SECTION)
                .rounded(radius::CONTROL)
                .border_1()
                .border_color(palette.border_strong)
                .bg(palette.bg_workspace)
                .text_color(palette.text_primary)
                .flex()
                .items_center()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(SharedString::from(title_text.to_owned())),
                ),
        )
        .child(
            div()
                .relative()
                .flex()
                .justify_end()
                .gap(space::INLINE)
                .child(
                    apply_scale(div(), scale::UI)
                        .h(height::CONTROL)
                        .px(space::COMPONENT)
                        .rounded(radius::CONTROL)
                        .border_1()
                        .border_color(palette.border_strong)
                        .bg(palette.bg_workspace)
                        .text_color(palette.text_primary)
                        .flex()
                        .items_center()
                        .child(cjk_inline_label("取消")),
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
                        .child(cjk_inline_label("保存")),
                ),
        );

        ModalShell::workspace_scrim(
            "all-sessions-rename-scrim-exit",
            scrim_progress,
            palette,
            transparency_enabled,
            scale_factor,
        )
        .child(motion::apply_modal_motion(
            modal_card,
            scrim_progress,
            scale_factor,
            Vec::new(),
        ))
        .into_any_element()
    }
}

fn menu_top_in_viewport(row_top: Pixels, viewport_height: Pixels, batch: bool) -> Option<Pixels> {
    let row_bottom = row_top + height::HEADER;
    if row_top >= viewport_height || row_bottom <= px(0.0) {
        return None;
    }
    // Single mode: 4 controls + 1 divider; Batch mode: 2 controls + 1 divider.
    let menu_height = if batch {
        height::CONTROL * 2.0 + space::MICRO * 5.0 + px(12.0) + px(3.0)
    } else {
        height::CONTROL * 4.0 + space::MICRO * 7.0 + space::TIGHT * 2.0 + px(3.0)
    };
    let top = if row_bottom + menu_height <= viewport_height {
        row_bottom
    } else {
        row_top - menu_height
    };
    Some(top.clamp(px(0.0), (viewport_height - menu_height).max(px(0.0))))
}

impl Render for AllSessionsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme_global = DesktopThemeGlobal::current(cx);
        let palette = theme_global.palette;
        let transparency_enabled = theme_global.transparency_enabled;
        let scale_factor = window.scale_factor();

        let visible = self.visible_sessions();
        self.prune_selection(&visible);
        if visible.is_empty() && self.batch_mode {
            self.batch_mode = false;
            self.context_menu = None;
        }
        if self
            .context_menu
            .as_ref()
            .is_some_and(|menu| !visible.iter().any(|s| s.id == menu.session_id))
        {
            self.context_menu = None;
        }
        let today = Local::now().date_naive();
        self.cached_rows = group_sessions_by_natural_day(&visible, today);
        let keyboard_row = self.keyboard_row();
        if keyboard_row.is_none() {
            self.keyboard_session = None;
        }
        if keyboard_row != self.last_keyboard_row {
            self.last_keyboard_row = keyboard_row;
            if let Some(row) = keyboard_row {
                self.scroll_handle
                    .scroll_to_item(row, ScrollStrategy::Nearest);
            }
        }
        self.cached_sizes = Rc::new(
            self.cached_rows
                .iter()
                .enumerate()
                .map(|(idx, r)| match r {
                    VirtualSessionRow::GroupHeader(_) => {
                        size(px(816.0), if idx == 0 { px(28.0) } else { px(52.0) })
                    }
                    VirtualSessionRow::Session(_) => size(px(816.0), height::HEADER),
                })
                .collect(),
        );

        let entity = cx.entity();
        let all_selected =
            !visible.is_empty() && visible.iter().all(|s| self.selected_ids.contains(&s.id));
        let selected_count = self.selected_ids.len();

        // 44px header trailing action slot so entering/exiting batch mode keeps 0px vertical displacement.
        let action_bar_opt = (!visible.is_empty()).then(|| {
            if self.batch_mode {
                div()
                    .id("all-sessions-batch-bar")
                    .test_support()
                    .h(height::CONTROL)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(space::COMPONENT)
                    .child(
                        apply_scale(div(), scale::UI)
                            .font_features(motion::tabular_nums_features())
                            .text_color(palette.text_secondary)
                            .child(cjk_inline_label(format!("已选择 {selected_count} 个"))),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::INLINE)
                            .child(
                                apply_scale(div(), scale::UI)
                                    .id("all-sessions-select-all-btn")
                                    .test_support()
                                    .a11y_button(
                                        "all-sessions-select-all-btn",
                                        if all_selected {
                                            "取消全选"
                                        } else {
                                            "全选"
                                        },
                                    )
                                    .h(height::CONTROL)
                                    .px(space::INLINE)
                                    .rounded(radius::CONTROL)
                                    .text_color(palette.text_primary)
                                    .flex()
                                    .items_center()
                                    .hover(|s| s.bg(palette.bg_item_hover))
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.toggle_select_all(cx)),
                                    )
                                    .child(cjk_inline_label(if all_selected {
                                        "取消全选"
                                    } else {
                                        "全选"
                                    })),
                            )
                            .child(
                                apply_scale(div(), scale::UI_MEDIUM)
                                    .id("all-sessions-batch-delete-btn")
                                    .test_support()
                                    .a11y_button(
                                        "all-sessions-batch-delete-btn",
                                        "批量删除所选会话",
                                    )
                                    .h(height::CONTROL)
                                    .px(space::INLINE)
                                    .rounded(radius::CONTROL)
                                    .text_color(if selected_count == 0 {
                                        palette.text_muted
                                    } else {
                                        palette.status_danger
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(space::INLINE)
                                    .when(selected_count > 0, |el| {
                                        el.hover(|s| s.bg(palette.status_danger_subtle))
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.request_batch_delete_confirm(window, cx)
                                    }))
                                    .child(Icon::new(IconName::Trash).size(icon::MD).text_color(
                                        if selected_count == 0 {
                                            palette.text_muted
                                        } else {
                                            palette.status_danger
                                        },
                                    ))
                                    .child(cjk_inline_label("删除")),
                            )
                            .child(
                                apply_scale(div(), scale::UI)
                                    .id("all-sessions-done-btn")
                                    .test_support()
                                    .a11y_button("all-sessions-done-btn", "完成批量管理")
                                    .h(height::CONTROL)
                                    .px(space::INLINE)
                                    .rounded(radius::CONTROL)
                                    .text_color(palette.text_primary)
                                    .flex()
                                    .items_center()
                                    .hover(|s| s.bg(palette.bg_item_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.context_menu = None;
                                        this.batch_mode = false;
                                        this.selected_ids.clear();
                                        cx.notify();
                                    }))
                                    .child(cjk_inline_label("完成")),
                            ),
                    )
            } else {
                div()
                    .id("all-sessions-action-bar")
                    .test_support()
                    .h(height::CONTROL)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .child(
                        apply_scale(div(), scale::UI)
                            .id("all-sessions-manage-btn")
                            .test_support()
                            .a11y_button("all-sessions-manage-btn", "管理会话")
                            .h(height::CONTROL)
                            .px(space::INLINE)
                            .rounded(radius::CONTROL)
                            .text_color(palette.text_secondary)
                            .flex()
                            .items_center()
                            .gap(space::INLINE)
                            .hover(|s| s.bg(palette.bg_item_hover).text_color(palette.text_primary))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.context_menu = None;
                                this.batch_mode = true;
                                this.selected_ids.clear();
                                cx.notify();
                            }))
                            .child(
                                Icon::new(IconName::ListChecks)
                                    .size(icon::MD)
                                    .text_color(palette.text_secondary),
                            )
                            .child(cjk_inline_label("管理")),
                    )
            }
        });

        let kbd_style = self.client.snapshot().desktop_settings.keyboard_focus_style;
        let kbd_target = if self.has_rename_modal()
            || self.pending_confirm_delete_targets.is_some()
            || self.context_menu.is_some()
            || !self.focus.is_focused(window)
        {
            None
        } else {
            keyboard_row.and_then(|row| self.kbd_indicator_target(row))
        };
        let kbd_overlay = render_gliding_row_indicator(
            "all-sessions",
            kbd_style,
            kbd_target,
            self.scroll_handle.base_handle(),
            &palette,
            window,
            cx,
        );

        let body_el = if self.cached_rows.is_empty() {
            div()
                .id("all-sessions-empty-state")
                .test_support()
                .flex_1()
                .w_full()
                .pb(px(112.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(px(360.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(space::SECTION)
                        .child(
                            div()
                                .w(px(44.0))
                                .h(px(44.0))
                                .rounded(radius::ROW)
                                .bg(palette.bg_surface)
                                .border_1()
                                .border_color(palette.border_subtle)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(IconName::MessagesSquare)
                                        .size(px(16.0))
                                        .text_color(palette.text_secondary),
                                ),
                        )
                        .child(
                            apply_scale(div(), scale::TITLE)
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(palette.text_primary)
                                .child(cjk_inline_label("暂无历史会话")),
                        )
                        .child(
                            apply_scale(div(), scale::UI_MEDIUM)
                                .id("all-sessions-empty-new-btn")
                                .test_support()
                                .a11y_button("all-sessions-empty-new-btn", "新建对话")
                                .h(height::CONTROL)
                                .px(space::SECTION)
                                .rounded(radius::CONTROL)
                                .bg(palette.accent_solid)
                                .text_color(palette.text_on_accent)
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap(space::INLINE)
                                .hover(|s| s.bg(palette.accent_hover))
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(AllSessionsEvent::NewSession);
                                }))
                                .child(
                                    Icon::new(IconName::Plus)
                                        .size(px(16.0))
                                        .text_color(palette.text_on_accent),
                                )
                                .child(cjk_inline_label("新建对话")),
                        ),
                )
                .into_any_element()
        } else {
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(smooth_wheel_scroll(
                    &self.scroll_handle,
                    &self.smooth_scroll,
                    cx.reduce_motion(),
                    v_virtual_list(
                        entity,
                        "all-sessions-virtual-list",
                        Rc::clone(&self.cached_sizes),
                        Self::render_virtual_range,
                    )
                    .track_scroll(&self.scroll_handle)
                    .size_full(),
                ))
                .children(kbd_overlay)
                .into_any_element()
        };

        let active_menu = self.context_menu.as_ref().and_then(|menu| {
            let top = self.menu_top(&menu.session_id, menu.batch)?;
            Some((menu.clone(), top))
        });
        let menu_open = active_menu.is_some();
        if let Some(ref pair) = active_menu {
            self.last_context_menu = Some(pair.clone());
        }
        let menu_p = motion::surface_presence(
            "all-sessions-ctx-pop-p",
            menu_open,
            motion::POPOVER_OPEN,
            window,
            cx,
        );
        let menu_overlay = if let Some((ref menu, top)) = active_menu {
            Some(self.render_context_menu_overlay(
                true,
                menu_p,
                menu,
                top,
                &palette,
                transparency_enabled,
                scale_factor,
                cx,
            ))
        } else if menu_p > 0.001 {
            self.last_context_menu.as_ref().map(|(menu, top)| {
                self.render_context_menu_overlay(
                    false,
                    menu_p,
                    menu,
                    *top,
                    &palette,
                    transparency_enabled,
                    scale_factor,
                    cx,
                )
            })
        } else {
            self.last_context_menu = None;
            None
        };

        let rename_open = self.renaming_session_id.is_some();
        if rename_open && let Some(ref inp) = self.rename_input {
            self.last_rename_title = Some(inp.read(cx).value().to_string());
        }
        let rename_scrim_p = motion::surface_presence(
            "all-sessions-rename-scrim-p",
            rename_open,
            motion::MODAL_OPEN,
            window,
            cx,
        );
        let rename_nav = use_dialog_action_nav("all-sessions-rename", rename_open, 1, window, cx);
        let rename_overlay = if rename_open {
            self.rename_input.clone().map(|inp| {
                self.render_rename_modal(
                    rename_scrim_p,
                    &inp,
                    &palette,
                    transparency_enabled,
                    scale_factor,
                    kbd_style,
                    rename_nav,
                    window,
                    cx,
                )
            })
        } else if rename_scrim_p > 0.001 {
            let title = self.last_rename_title.as_deref().unwrap_or("");
            Some(Self::render_rename_modal_inert(
                rename_scrim_p,
                title,
                &palette,
                transparency_enabled,
                scale_factor,
            ))
        } else {
            self.last_rename_title = None;
            None
        };

        let delete_open = self.pending_confirm_delete_targets.is_some();
        if let Some(ref targets) = self.pending_confirm_delete_targets {
            self.last_confirm_delete_count = Some(targets.len().max(1));
        }
        let delete_scrim_p = motion::surface_presence(
            "all-sessions-batch-delete-scrim-p",
            delete_open,
            motion::MODAL_OPEN,
            window,
            cx,
        );
        let batch_delete_confirm_overlay = if let Some(ref frozen_targets) =
            self.pending_confirm_delete_targets
        {
            let count = frozen_targets.len().max(1);
            let card = ModalShell::surface(
                "all-sessions-batch-delete-modal",
                ModalWidth::Standard,
                delete_scrim_p,
                &palette,
                transparency_enabled,
                scale_factor,
            )
            .test_support()
            .a11y_dialog(
                "all-sessions-batch-delete-modal",
                format!("确认删除 {count} 个会话"),
            )
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key.as_str() == "escape" {
                    cx.stop_propagation();
                    this.pending_confirm_delete_targets = None;
                    this.confirm_delete_clears_batch = false;
                    this.focus.focus(window, cx);
                    cx.notify();
                }
            }))
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .child(
                        Icon::new(IconName::Trash)
                            .size(icon::MD)
                            .text_color(palette.status_danger),
                    )
                    .child(
                        apply_scale(div(), scale::BODY_SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child(cjk_inline_label(format!("删除 {count} 个会话？"))),
                    ),
            )
            .child(
                apply_scale(div(), scale::UI)
                    .relative()
                    .text_color(palette.text_secondary)
                    .child("删除后无法恢复。"),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(space::INLINE)
                    .child(
                        apply_scale(div(), scale::UI)
                            .id("all-sessions-cancel-batch-delete-btn")
                            .test_support()
                            .a11y_button("all-sessions-cancel-batch-delete-btn", "取消")
                            .h(height::CONTROL)
                            .px(space::COMPONENT)
                            .rounded(radius::CONTROL)
                            .border_1()
                            .border_color(palette.border_strong)
                            .bg(palette.bg_workspace)
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(palette.bg_surface))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.pending_confirm_delete_targets = None;
                                this.confirm_delete_clears_batch = false;
                                this.focus.focus(window, cx);
                                cx.notify();
                            }))
                            .child(cjk_inline_label("取消")),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("all-sessions-confirm-batch-delete-btn")
                            .test_support()
                            .a11y_button("all-sessions-confirm-batch-delete-btn", "确认删除")
                            .h(height::CONTROL)
                            .px(space::COMPONENT)
                            .rounded(radius::CONTROL)
                            .bg(palette.status_danger_solid)
                            .text_color(palette.text_on_accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(palette.status_danger_hover))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.execute_batch_delete(window, cx);
                            }))
                            .child(cjk_inline_label("确认删除")),
                    ),
            );
            Some(
                ModalShell::workspace_scrim(
                    "all-sessions-batch-delete-scrim",
                    delete_scrim_p,
                    &palette,
                    transparency_enabled,
                    scale_factor,
                )
                .test_support()
                .occlude()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.pending_confirm_delete_targets = None;
                        this.confirm_delete_clears_batch = false;
                        this.focus.focus(window, cx);
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(motion::apply_modal_motion(
                            card.focus_trap(
                                "all-sessions-batch-delete-focus-trap",
                                &self.confirm_delete_trap_focus,
                            ),
                            delete_scrim_p,
                            scale_factor,
                            Vec::new(),
                        )),
                )
                .into_any_element(),
            )
        } else if delete_scrim_p > 0.001 {
            let count = self.last_confirm_delete_count.unwrap_or(1);
            let inert_card = ModalShell::surface(
                "all-sessions-batch-delete-modal-exit",
                ModalWidth::Standard,
                delete_scrim_p,
                &palette,
                transparency_enabled,
                scale_factor,
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .child(
                        Icon::new(IconName::Trash)
                            .size(icon::MD)
                            .text_color(palette.status_danger),
                    )
                    .child(
                        apply_scale(div(), scale::BODY_SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child(cjk_inline_label(format!("删除 {count} 个会话？"))),
                    ),
            )
            .child(
                apply_scale(div(), scale::UI)
                    .relative()
                    .text_color(palette.text_secondary)
                    .child("删除后无法恢复。"),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(space::INLINE)
                    .child(
                        apply_scale(div(), scale::UI)
                            .h(height::CONTROL)
                            .px(space::COMPONENT)
                            .rounded(radius::CONTROL)
                            .border_1()
                            .border_color(palette.border_strong)
                            .bg(palette.bg_workspace)
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(cjk_inline_label("取消")),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .h(height::CONTROL)
                            .px(space::COMPONENT)
                            .rounded(radius::CONTROL)
                            .bg(palette.status_danger_solid)
                            .text_color(palette.text_on_accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(cjk_inline_label("确认删除")),
                    ),
            );
            Some(
                ModalShell::workspace_scrim(
                    "all-sessions-batch-delete-scrim-exit",
                    delete_scrim_p,
                    &palette,
                    transparency_enabled,
                    scale_factor,
                )
                .child(motion::apply_modal_motion(
                    inert_card,
                    delete_scrim_p,
                    scale_factor,
                    Vec::new(),
                ))
                .into_any_element(),
            )
        } else {
            self.last_confirm_delete_count = None;
            None
        };

        div()
            .id("all-sessions-view")
            .test_support()
            .a11y_region("all-sessions-view", "全部会话")
            .track_focus(&self.focus)
            .on_mouse_move(cx.listener(Self::on_list_mouse_move))
            .on_key_down(cx.listener(Self::on_key_down))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("all-sessions-subpage-header")
                    .test_support()
                    .w_full()
                    .h(height::HEADER)
                    .px(layout::SUBPAGE_HORIZONTAL_INSET)
                    .bg(palette.bg_workspace)
                    .border_b_1()
                    .border_color(palette.border_subtle)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .w_full()
                            .max_w(layout::CENTER_COLUMN_MAX_WIDTH)
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(space::COMPONENT)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(space::COMPONENT)
                                    .child(
                                        Icon::new(IconName::MessagesSquare)
                                            .size(icon::MD)
                                            .text_color(palette.text_secondary),
                                    )
                                    .child(
                                        apply_scale(div(), scale::BODY_SEMIBOLD)
                                            .text_color(palette.text_primary)
                                            .child(cjk_inline_label("全部会话")),
                                    ),
                            )
                            .children(action_bar_opt),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px(layout::SUBPAGE_HORIZONTAL_INSET)
                    .py(space::GROUP)
                    .flex()
                    .flex_col()
                    .items_center()
                    .child({
                        let col_left = Rc::clone(&self.content_col_left);
                        let col_width = Rc::clone(&self.content_col_width);
                        div()
                            .w_full()
                            .max_w(layout::CENTER_COLUMN_MAX_WIDTH)
                            .id("all-sessions-content-column")
                            .test_support()
                            .h_full()
                            .flex()
                            .flex_col()
                            .on_prepaint(move |bounds, _, _| {
                                col_left.set(f32::from(bounds.origin.x));
                                col_width.set(f32::from(bounds.size.width));
                            })
                            .child(body_el)
                    })
                    .children(menu_overlay),
            )
            .children(rename_overlay)
            .children(batch_delete_confirm_overlay)
    }
}

#[cfg(test)]
mod menu_tests {
    use super::*;

    #[test]
    fn menu_follows_scrolled_row_and_flips_near_bottom() {
        let unscrolled = px(600.0);
        assert_eq!(menu_top_in_viewport(unscrolled, px(350.0), false), None);
        assert_eq!(
            menu_top_in_viewport(unscrolled - px(520.0), px(350.0), false),
            Some(px(124.0))
        );
        let flipped = menu_top_in_viewport(unscrolled - px(290.0), px(350.0), false).unwrap();
        assert!(flipped < px(310.0));
        assert_eq!(
            menu_top_in_viewport(px(20.0), px(80.0), false),
            Some(px(0.0))
        );

        let batch_top = menu_top_in_viewport(px(100.0), px(350.0), true).unwrap();
        assert_eq!(batch_top, px(144.0));
    }
}
