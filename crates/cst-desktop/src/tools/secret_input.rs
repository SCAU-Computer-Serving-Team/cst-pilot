use std::ops::Range;

use gpui::{
    Bounds, ClipboardItem, ElementInputHandler, EntityInputHandler, KeyDownEvent, Modifiers,
    Pixels, Point, Role, TextInputConfiguration, UTF16Selection, canvas,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::input::InputAccessibility;
use gpui_kit::component::Icon;
use gpui_kit::{
    App, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, TestSupportExt,
    Window, div, px,
};
use zeroize::{Zeroize, Zeroizing};

use crate::accessibility::A11yElementExt as _;
use crate::theme::{DesktopThemeGlobal, apply_scale, height, motion, radius, scale, space};

pub use cst_client::bitlocker::RECOVERY_PASSWORD_BYTES as MAX_RECOVERY_PASSWORD_BYTES;
use cst_client::bitlocker::{
    is_recovery_password, is_recovery_password_paste,
    is_recovery_password_separator as is_hyphen_slot,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretInputEvent {
    SubmitRequested,
    CancelRequested,
}

/// Fixed-capacity (55-byte), byte-by-byte zeroizing BitLocker recovery password control.
///
/// Security invariants:
/// 1. Raw bytes live ONLY in `buf: [u8; 55]` — NEVER in `Rope`, `SharedString`, undo history,
///    `ComposerDraft`, `SessionOutbox`, `aria_value`, or logs.
/// 2. Only constant mask glyphs (`•` and `-`) derived from `len` / `is_hyphen` are submitted to GPUI text layout.
/// 3. Backspace, clear, cancel, timeout, submit completion, and `Drop` zeroize affected bytes immediately.
/// 4. Implements `EntityInputHandler` with `accepts_text_input() == false` so Windows IME unbinds while focused
///    and automatically restores Chinese IME when focus returns to `ComposerView`'s `Textarea`.
/// 5. Configures `InputAccessibility::new(Some(Role::PasswordInput)).with_value_exposed(false)`.
pub struct SecretInput {
    buf: [u8; MAX_RECOVERY_PASSWORD_BYTES],
    is_hyphen: [bool; MAX_RECOVERY_PASSWORD_BYTES],
    len: usize,
    focus_handle: FocusHandle,
    accessibility: InputAccessibility,
    disabled: bool,
    revealed: bool,
    error_message: Option<SharedString>,
}

impl EventEmitter<SecretInputEvent> for SecretInput {}

impl Drop for SecretInput {
    fn drop(&mut self) {
        self.zeroize_all();
    }
}

impl Focusable for SecretInput {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl SecretInput {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self::with_accessibility_id("bitlocker-secret-input", cx)
    }

    pub fn with_accessibility_id(id: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        let accessibility = InputAccessibility::new(Some(Role::PasswordInput))
            .with_label(Some(SharedString::from("BitLocker 恢复密码")))
            .with_placeholder(Some(SharedString::from(
                "XXXXXX-XXXXXX-XXXXXX-XXXXXX-XXXXXX-XXXXXX-XXXXXX-XXXXXX",
            )))
            .with_accessibility_id(Some(id.into()))
            .with_value_exposed(false);
        debug_assert!(!accessibility.value_exposed());

        Self {
            buf: [0u8; MAX_RECOVERY_PASSWORD_BYTES],
            is_hyphen: [false; MAX_RECOVERY_PASSWORD_BYTES],
            len: 0,
            focus_handle: cx.focus_handle(),
            accessibility,
            disabled: false,
            revealed: false,
            error_message: None,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn accessibility(&self) -> &InputAccessibility {
        &self.accessibility
    }

    pub fn error_message(&self) -> Option<&SharedString> {
        self.error_message.as_ref()
    }

    pub(super) fn is_disabled(&self) -> bool {
        self.disabled
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        self.disabled = disabled;
        if disabled {
            self.revealed = false;
        }
        cx.notify();
    }

    pub fn is_revealed(&self) -> bool {
        self.revealed && !self.disabled
    }

    pub fn toggle_revealed(&mut self, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        self.revealed = !self.revealed;
        cx.notify();
    }

    pub fn set_error_message(
        &mut self,
        msg: Option<impl Into<SharedString>>,
        cx: &mut Context<Self>,
    ) {
        self.error_message = msg.map(Into::into);
        cx.notify();
    }

    /// Immediately overwrites all 55 bytes with `0x00` using `zeroize` volatile writes.
    pub fn zeroize_all(&mut self) {
        self.buf.zeroize();
        self.is_hyphen.zeroize();
        self.len = 0;
        self.revealed = false;
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.zeroize_all();
        self.error_message = None;
        cx.notify();
    }

    /// Copies the current buffer into a short-lived `Zeroizing<[u8; 55]>` payload for immediate loopback POST.
    pub fn snapshot_zeroizing_payload(
        &self,
    ) -> (Zeroizing<[u8; MAX_RECOVERY_PASSWORD_BYTES]>, usize) {
        let mut copy = Zeroizing::new([0u8; MAX_RECOVERY_PASSWORD_BYTES]);
        copy[..self.len].copy_from_slice(&self.buf[..self.len]);
        (copy, self.len)
    }

    /// Verifies that every byte past `self.len` inside the internal fixed buffer is `0x00`.
    pub fn is_complete(&self) -> bool {
        is_recovery_password(&self.buf[..self.len])
    }

    pub fn is_tail_zeroed(&self) -> bool {
        self.buf[self.len..].iter().all(|&b| b == 0)
    }

    /// Appends a single validated ASCII digit or hyphen with automatic hyphenation at 6-digit boundaries.
    pub fn push_ascii_byte(&mut self, byte: u8, cx: &mut Context<Self>) -> bool {
        if self.disabled || self.len >= MAX_RECOVERY_PASSWORD_BYTES {
            return false;
        }
        if byte.is_ascii_digit() {
            if is_hyphen_slot(self.len) && self.len + 1 < MAX_RECOVERY_PASSWORD_BYTES {
                self.buf[self.len] = b'-';
                self.is_hyphen[self.len] = true;
                self.len += 1;
            }
            if self.len < MAX_RECOVERY_PASSWORD_BYTES {
                self.buf[self.len] = byte;
                self.is_hyphen[self.len] = false;
                self.len += 1;
                self.error_message = None;
                cx.notify();
                return true;
            }
            false
        } else if byte == b'-' {
            if is_hyphen_slot(self.len) {
                self.buf[self.len] = b'-';
                self.is_hyphen[self.len] = true;
                self.len += 1;
                self.error_message = None;
                cx.notify();
                return true;
            }
            false
        } else {
            self.error_message = Some(SharedString::from("仅允许输入数字与连字符。"));
            cx.notify();
            false
        }
    }

    /// Immediately zeroes the deleted tail byte(s) via `zeroize`.
    pub fn backspace(&mut self, cx: &mut Context<Self>) {
        if self.disabled || self.len == 0 {
            return;
        }
        let last = self.len - 1;
        self.buf[last].zeroize();
        self.is_hyphen[last] = false;
        self.len -= 1;

        // If deleting a digit leaves a trailing auto-hyphen, zeroize that hyphen too so typing stays smooth
        if self.len > 0 && self.is_hyphen[self.len - 1] && is_hyphen_slot(self.len - 1) {
            let h = self.len - 1;
            self.buf[h].zeroize();
            self.is_hyphen[h] = false;
            self.len -= 1;
        }
        self.error_message = None;
        cx.notify();
    }

    /// Validates and pastes recovery password text without exposing raw bytes to `Rope` or `SharedString`.
    pub fn try_paste_str(&mut self, raw_clip: &str, cx: &mut Context<Self>) -> bool {
        if self.disabled {
            return false;
        }
        let trimmed = raw_clip.trim();
        if trimmed.is_empty() {
            return false;
        }
        if !is_recovery_password_paste(trimmed.as_bytes()) {
            self.error_message = Some(SharedString::from("请粘贴完整的八组六位数字恢复密码。"));
            cx.notify();
            return false;
        }
        self.zeroize_all();
        if trimmed.len() == 48 {
            for b in trimmed.bytes() {
                self.push_ascii_byte(b, cx);
            }
            return true;
        }
        for (idx, b) in trimmed.bytes().enumerate() {
            self.buf[idx] = b;
            self.is_hyphen[idx] = b == b'-';
            self.len += 1;
        }
        self.error_message = None;
        cx.notify();
        true
    }

    /// Builds a pure mask string (`•` and `-`) solely from `len` and `is_hyphen` — NEVER reading `self.buf`!
    fn masked_display_string(&self) -> SharedString {
        if self.len == 0 {
            return SharedString::default();
        }
        let mut out = String::with_capacity(self.len * 3);
        for idx in 0..self.len {
            if self.is_hyphen[idx] {
                out.push('-');
            } else {
                out.push('•');
            }
        }
        SharedString::from(out)
    }

    fn static_secret_char(byte: u8) -> &'static str {
        match byte {
            b'0' => "0",
            b'1' => "1",
            b'2' => "2",
            b'3' => "3",
            b'4' => "4",
            b'5' => "5",
            b'6' => "6",
            b'7' => "7",
            b'8' => "8",
            b'9' => "9",
            b'-' => "-",
            _ => "•",
        }
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        let key = event.keystroke.key.as_str();
        let mods = &event.keystroke.modifiers;

        // Strictly forbid Copy & Cut (`Ctrl+C` / `Ctrl+X`)
        if (mods.control || mods.platform) && matches!(key, "c" | "x") {
            cx.stop_propagation();
            return;
        }

        // Validated Paste (`Ctrl+V`)
        if (mods.control || mods.platform) && key == "v" {
            if let Some(clip) = cx.read_from_clipboard()
                && let Some(raw) = clip.text()
            {
                let guarded = Zeroizing::new(raw);
                let _ = self.try_paste_str(guarded.as_str(), cx);
            }
            cx.stop_propagation();
            return;
        }

        if mods.control || mods.alt || mods.platform {
            return;
        }

        match key {
            "backspace" | "delete" => {
                self.backspace(cx);
                cx.stop_propagation();
            }
            "enter" => {
                self.revealed = false;
                cx.emit(SecretInputEvent::SubmitRequested);
                cx.stop_propagation();
            }
            "escape" => {
                self.clear(cx);
                cx.emit(SecretInputEvent::CancelRequested);
                cx.stop_propagation();
            }
            _ => {
                let candidate = event.keystroke.key_char.as_deref().unwrap_or(key);
                if candidate.len() == 1
                    && let Some(b) = candidate.bytes().next()
                {
                    let _ = self.push_ascii_byte(b, cx);
                    cx.stop_propagation();
                }
            }
        }
    }
}

impl EntityInputHandler for SecretInput {
    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        // Unbinds OS IME while `SecretInput` owns focus; when focus returns to `Textarea`,
        // `Textarea`'s `EntityInputHandler` (`accepts_text_input() == true`) automatically restores IME!
        false
    }

    fn text_for_range(
        &mut self,
        _range: Range<usize>,
        _adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.len..self.len,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        None
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}

    fn paste(&mut self, item: ClipboardItem, _window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        if let Some(raw) = item.text() {
            let guarded = Zeroizing::new(raw);
            let _ = self.try_paste_str(guarded.as_str(), cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        let guarded = Zeroizing::new(text.to_owned());
        if guarded.len() == 1 {
            if let Some(b) = guarded.bytes().next() {
                let _ = self.push_ascii_byte(b, cx);
            }
        } else {
            let _ = self.try_paste_str(guarded.as_str(), cx);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        _new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        // IME preedit is rejected on secret fields.
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(element_bounds)
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.len)
    }

    fn text_input_configuration(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> TextInputConfiguration {
        TextInputConfiguration {
            autocorrect: false,
            suggestions: false,
            ..TextInputConfiguration::default()
        }
    }
}

impl Render for SecretInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme_global = DesktopThemeGlobal::current(cx);
        let palette = theme_global.palette;
        let mono_family = theme_global.mono_font_family;

        let is_focused = self.focus_handle.is_focused(window);
        let has_error = self.error_message.is_some();
        let is_revealed = self.is_revealed();
        let masked = if is_revealed {
            SharedString::default()
        } else {
            self.masked_display_string()
        };

        let focus_t =
            motion::animated_state_progress("bitlocker-secret-focus", is_focused, window, cx);
        let error_t =
            motion::animated_state_progress("bitlocker-secret-error", has_error, window, cx);
        let base_border = motion::lerp_hsla(palette.border_strong, palette.border_focus, focus_t);
        let border_col = motion::lerp_hsla(base_border, palette.status_danger, error_t);

        let entity_for_paint = cx.entity();
        let fh_for_paint = self.focus_handle.clone();

        // Register `ElementInputHandler` during paint so GPUI forwards `accepts_text_input() == false`
        // to the platform window while focused, unbinding IME cleanly!
        let input_handler_probe = canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                window.handle_input(
                    &fh_for_paint,
                    ElementInputHandler::new(bounds, entity_for_paint.clone()),
                    cx,
                );
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let mut field = div()
            .id("bitlocker-secret-input-box")
            .test_support()
            .relative()
            .w_full()
            .h(height::FIELD)
            .px(space::COMPONENT)
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(border_col)
            .bg(palette.bg_workspace)
            .track_focus(&self.focus_handle)
            .tab_index(0)
            .flex()
            .items_center()
            .justify_between()
            .gap(space::INLINE)
            .on_click(cx.listener(|this, _, window, cx| {
                if this.disabled {
                    return;
                }
                this.focus_handle.focus(window, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(Self::handle_key_down))
            .child(input_handler_probe);

        if let Some(role) = self.accessibility.role() {
            field = field.role(role);
        }
        if let Some(lbl) = self.accessibility.label().cloned() {
            field = field.aria_label(lbl);
        }
        if let Some(ph) = self.accessibility.placeholder().cloned() {
            field = field.aria_placeholder(ph);
        }
        if let Some(aid) = self.accessibility.accessibility_id().cloned() {
            field = field.accessibility_id(aid);
        }
        // `self.accessibility.value_exposed()` is strictly `false` -> NEVER call `.aria_value(...)`!
        debug_assert!(!self.accessibility.value_exposed());

        let text_display = if self.len == 0 {
            apply_scale(div(), scale::CAPTION)
                .flex_1()
                .min_w_0()
                .font_family(mono_family)
                .text_color(palette.text_muted)
                .truncate()
                .child("输入 48 位数字恢复密码（自动添加连字符）")
                .into_any_element()
        } else if is_revealed {
            let mut row = apply_scale(div(), scale::UI)
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .flex()
                .items_center()
                .font_family(mono_family)
                .text_color(palette.text_primary);
            for i in 0..self.len {
                row = row.child(Self::static_secret_char(self.buf[i]));
            }
            row.into_any_element()
        } else {
            apply_scale(div(), scale::UI)
                .flex_1()
                .min_w_0()
                .font_family(mono_family)
                .text_color(palette.text_primary)
                .truncate()
                .child(masked)
                .into_any_element()
        };

        let eye_icon = if self.disabled {
            Icon::new(IconName::EyeOff)
                .size(px(16.0))
                .text_color(palette.text_secondary)
                .into_any_element()
        } else {
            motion::animated_icon_swap(
                "bitlocker-secret-eye-swap",
                is_revealed,
                IconName::EyeOff,
                IconName::Eye,
                px(16.0),
                palette.text_secondary,
                palette.text_secondary,
                window,
                cx,
            )
        };
        let mut eye_btn = div()
            .id("bitlocker-secret-visibility-btn")
            .test_support()
            .a11y_toggle_button(
                "bitlocker-secret-visibility-btn",
                if is_revealed {
                    "隐藏恢复密码"
                } else {
                    "显示恢复密码"
                },
                is_revealed,
            )
            .w(height::INLINE)
            .h(height::INLINE)
            .flex_shrink_0()
            .rounded(radius::CONTROL)
            .flex()
            .items_center()
            .justify_center()
            .child(eye_icon);
        if !self.disabled {
            eye_btn = eye_btn
                .tab_index(0)
                .hover(|s| s.bg(palette.bg_item_hover))
                .active(|s| s.bg(palette.bg_active_press))
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_revealed(cx);
                }))
                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                    if ev.keystroke.modifiers == Modifiers::default()
                        && !ev.is_held
                        && matches!(ev.keystroke.key.as_str(), "enter" | "space")
                    {
                        cx.stop_propagation();
                        this.toggle_revealed(cx);
                    }
                }));
        }

        field = field.child(text_display).child(eye_btn);

        let input_group = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(space::INLINE)
            .opacity(if self.disabled { 0.45 } else { 1.0 })
            .child(
                apply_scale(div(), scale::CAPTION_MEDIUM)
                    .text_color(palette.text_secondary)
                    .child("恢复密码（48 位）"),
            )
            .child(field);

        let mut wrapper = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(space::INLINE)
            .child(input_group);
        if let Some(ref err) = self.error_message {
            wrapper = wrapper.child(
                apply_scale(div(), scale::CAPTION)
                    .id("bitlocker-secret-input-error")
                    .test_support()
                    .text_color(palette.status_danger)
                    .child(err.clone()),
            );
        }
        wrapper
    }
}
