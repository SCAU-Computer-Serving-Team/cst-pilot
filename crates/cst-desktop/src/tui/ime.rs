use std::ops::Range;

use cst_tui::TuiAction;
use gpui::{
    Bounds, ClipboardItem, EntityInputHandler, Pixels, Point, TextInputConfiguration,
    UTF16Selection,
};
use gpui_kit::{Context, Window};

use super::TuiView;

impl EntityInputHandler for TuiView {
    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        // Automatically unbind Windows IME while typing a BitLocker recovery password.
        self.native_target_current() && self.cache.borrow().engine.accepts_ime()
    }

    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let cache = self.cache.borrow();
        if !self.native_target_current() || !cache.engine.accepts_ime() {
            return None;
        }
        let (text, range) = cache.engine.ime_input().text_for_utf16_range(range_utf16);
        *adjusted_range = Some(range);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let cache = self.cache.borrow();
        if !self.native_target_current() || !cache.engine.accepts_ime() {
            return None;
        }
        Some(UTF16Selection {
            range: cache.engine.ime_input().selected_utf16_range(),
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let cache = self.cache.borrow();
        if !self.native_target_current() || !cache.engine.accepts_ime() {
            return None;
        }
        cache.engine.ime_input().marked_utf16_range()
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let changed = self.cache.borrow_mut().engine.cancel_ime();
        if changed {
            if let Some(hub) = self.client.collection_hub() {
                cst_collect::emit_collected!(
                    hub,
                    cst_collect::EventDomain::Desktop,
                    cst_collect::SeverityLevel::Debug,
                    "desktop.ime_state_changed",
                    "内置终端输入法组合态已清除" => |d| d.with_attributes(
                        cst_collect::CollectedPayload::desktop(cst_collect::DesktopAttributes {
                            ime_active: Some(false),
                            ..Default::default()
                        })
                    )
                );
            }
            self.cache.borrow_mut().engine.bump_local_rev();
            cx.notify();
        }
    }

    fn paste(&mut self, _item: ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        self.handle_clipboard_paste(window, cx);
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.native_target_current() || !self.cache.borrow().engine.accepts_ime() {
            return;
        }
        let snap = self.client.snapshot();
        let (sid, _) = self.current_draft_key();
        let mut actions = Vec::new();
        {
            let mut cache = self.cache.borrow_mut();
            if cache
                .engine
                .ime_input_mut()
                .replace_ime_text(range_utf16, new_text)
                && !cache.engine.commit_popup_input(&snap)
            {
                actions.push(TuiAction::DraftMutated);
                cache
                    .engine
                    .refresh_inline_completion(snap.as_ref(), sid.as_deref(), &mut actions);
            }
            cache.engine.bump_local_rev();
        }
        self.execute_actions(actions, window, cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.native_target_current() || !self.cache.borrow().engine.accepts_ime() {
            return;
        }
        let started_composing = {
            let mut cache = self.cache.borrow_mut();
            let was_composing = cache.engine.ime_input().is_composing();
            cache.engine.ime_input_mut().mark_utf16(
                range_utf16,
                new_text,
                new_selected_range_utf16,
            );
            cache.engine.bump_local_rev();
            !was_composing && cache.engine.ime_input().is_composing()
        };
        if started_composing
            && let Some(hub) = self.client.collection_hub()
        {
            cst_collect::emit_collected!(
                hub,
                cst_collect::EventDomain::Desktop,
                cst_collect::SeverityLevel::Debug,
                "desktop.ime_state_changed",
                "内置终端进入输入法组合态" => |d| d.with_attributes(
                    cst_collect::CollectedPayload::desktop(cst_collect::DesktopAttributes {
                        ime_active: Some(true),
                        ..Default::default()
                    })
                )
            );
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if !self.native_target_current() {
            return None;
        }
        let cache = self.cache.borrow();
        if !cache.engine.accepts_ime() {
            return None;
        }
        cache.ime_window_bounds(range_utf16.start)
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        if !self.native_target_current() {
            return None;
        }
        let cache = self.cache.borrow();
        if !cache.engine.accepts_ime() {
            return None;
        }
        let (col, row) = cache.point_to_cell(point)?;
        cache.engine.ime_index_at_cell(col, row)
    }

    fn text_input_configuration(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> TextInputConfiguration {
        TextInputConfiguration::default()
    }
}
