use std::rc::Rc;

use cst_client::ClientHandle;
use gpui::{FocusHandle, KeyDownEvent};
use gpui_kit::{
    Context, EventEmitter, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    Styled, Subscription, TestSupportExt, Window, div,
};
use serde_json::{Value, json};

use crate::accessibility::A11yElementExt as _;
use crate::settings::capture_section::render_capture_and_compression_sections;
use crate::theme::DesktopThemeGlobal;

#[derive(Debug, Clone)]
pub enum CaptureTabEvent {
    ReturnToTabBar,
    Notice(String),
    ErrorMessage(String),
}

pub struct CaptureTabView {
    client: ClientHandle,
    settings: cst_capture::CaptureSettings,
    status: cst_capture::HotkeyStatus,
    config_error: Option<String>,
    load_error: Option<SharedString>,
    pending_patch: Option<(Value, Option<String>)>,
    observed_rev: u64,
    recording_hotkey: Option<&'static str>,
    format_dropdown_open: bool,
    loaded: bool,
    loading: bool,
    saving: bool,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<CaptureTabEvent> for CaptureTabView {}

impl CaptureTabView {
    pub fn new(client: ClientHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let observed_rev = client.snapshot().capture_settings_revision;
        let subs = vec![cx.on_blur(&focus_handle, window, |this, _, cx| {
            if this.recording_hotkey.take().is_some() {
                cx.notify();
            }
        })];
        Self {
            client,
            settings: cst_capture::CaptureSettings::default(),
            status: cst_capture::HotkeyStatus::default(),
            config_error: None,
            load_error: None,
            pending_patch: None,
            observed_rev,
            recording_hotkey: None,
            format_dropdown_open: false,
            loaded: false,
            loading: false,
            saving: false,
            focus_handle,
            _subscriptions: subs,
        }
    }

    pub fn settings(&self) -> &cst_capture::CaptureSettings {
        &self.settings
    }

    pub fn status(&self) -> &cst_capture::HotkeyStatus {
        &self.status
    }

    pub fn is_recording_hotkey(&self) -> bool {
        self.recording_hotkey.is_some()
    }

    pub fn sync_if_stale(&mut self, cx: &mut Context<Self>) {
        let rev = self.client.snapshot().capture_settings_revision;
        if rev != self.observed_rev || self.load_error.is_some() || !self.loaded {
            self.reload_settings(cx);
        }
    }

    pub fn reload_settings(&mut self, cx: &mut Context<Self>) {
        if self.loading || self.saving {
            return;
        }
        self.loading = true;
        self.observed_rev = self.client.snapshot().capture_settings_revision;
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let cap_res = client.get_capture_settings().await;
            let _ = weak.update(cx, |this, cx| {
                this.loading = false;
                match cap_res {
                    Ok(cap_val) => {
                        this.load_error = None;
                        if let Some(s) = cap_val.get("settings")
                            && let Ok(parsed) =
                                serde_json::from_value::<cst_capture::CaptureSettings>(s.clone())
                        {
                            this.settings = parsed;
                        }
                        if let Some(st) = cap_val.get("hotkeyStatus")
                            && let Ok(parsed) =
                                serde_json::from_value::<cst_capture::HotkeyStatus>(st.clone())
                        {
                            this.status = parsed;
                        }
                        this.config_error = cap_val
                            .get("configError")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                        this.loaded = true;
                    }
                    Err(err) => {
                        this.load_error = Some(err.to_string().into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn patch_settings_external(
        &mut self,
        patch: Value,
        success_notice: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.patch_settings_inner(patch, success_notice, cx);
    }

    fn patch_settings(&mut self, patch: Value, cx: &mut Context<Self>) {
        self.patch_settings_inner(patch, None, cx);
    }

    fn patch_settings_inner(
        &mut self,
        patch: Value,
        success_notice: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.loading {
            return;
        }
        if self.saving {
            self.pending_patch = Some((patch, success_notice));
            return;
        }
        self.saving = true;
        cx.notify();
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let res = client.patch_capture_settings(patch).await;
            let _ = weak.update(cx, |this, cx| {
                this.saving = false;
                match res {
                    Ok(val) => {
                        this.load_error = None;
                        if let Some(s) = val.get("settings")
                            && let Ok(parsed) =
                                serde_json::from_value::<cst_capture::CaptureSettings>(s.clone())
                        {
                            this.settings = parsed;
                        }
                        if let Some(st) = val.get("hotkeyStatus")
                            && let Ok(parsed) =
                                serde_json::from_value::<cst_capture::HotkeyStatus>(st.clone())
                        {
                            this.status = parsed;
                        }
                        this.config_error = val
                            .get("configError")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                        this.loaded = true;
                        if let Some(msg) = success_notice {
                            cx.emit(CaptureTabEvent::Notice(msg));
                        }
                    }
                    Err(err) => {
                        cx.emit(CaptureTabEvent::ErrorMessage(err.to_string()));
                    }
                }
                if let Some((next_patch, next_notice)) = this.pending_patch.take() {
                    this.patch_settings_inner(next_patch, next_notice, cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn handle_recorded_hotkey(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(field) = self.recording_hotkey else {
            return false;
        };
        cx.stop_propagation();
        window.prevent_default();
        if ev.is_held {
            return true;
        }
        if ev.keystroke.key.as_str() == "escape" {
            self.recording_hotkey = None;
            cx.notify();
            return true;
        }
        if let Some(spec) = super::keystroke_to_hotkey_spec(&ev.keystroke) {
            self.recording_hotkey = None;
            self.patch_settings_inner(
                json!({ field: spec }),
                Some(format!("快捷键已更新为 {spec}")),
                cx,
            );
            cx.notify();
        }
        true
    }

    pub fn focus_from_tabbar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub fn leave(&mut self, cx: &mut Context<Self>) {
        if self.recording_hotkey.is_some() || self.format_dropdown_open {
            self.recording_hotkey = None;
            self.format_dropdown_open = false;
            cx.notify();
        }
    }

    pub fn has_dropdown(&self) -> bool {
        self.format_dropdown_open
    }

    pub fn dismiss_dropdowns_on_scroll(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.format_dropdown_open {
            self.format_dropdown_open = false;
            cx.notify();
            return true;
        }
        false
    }

    pub fn dismiss_click_outside_dropdowns(&mut self, cx: &mut Context<Self>) -> bool {
        if self.format_dropdown_open {
            self.format_dropdown_open = false;
            cx.notify();
            return true;
        }
        false
    }

    pub fn dismiss_topmost(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.recording_hotkey.is_some() {
            self.recording_hotkey = None;
            cx.notify();
            return true;
        }
        if self.format_dropdown_open {
            self.format_dropdown_open = false;
            cx.notify();
            return true;
        }
        false
    }
}

impl Render for CaptureTabView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snap = self.client.snapshot();
        if (!self.loaded && self.load_error.is_none())
            || snap.capture_settings_revision != self.observed_rev
        {
            self.reload_settings(cx);
        }
        let palette = DesktopThemeGlobal::current(cx).palette;
        let entity = cx.entity();
        let e_cap = entity.clone();
        let e_retry = entity.clone();
        let e_rec = entity.clone();
        let e_fmt = entity.clone();

        div()
            .id("settings-capture-tab")
            .test_support()
            .a11y_region("settings-capture-tab", "截图设置")
            .relative()
            .w_full()
            .track_focus(&self.focus_handle)
            .tab_index(0)
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, w, cx| {
                if this.handle_recorded_hotkey(ev, w, cx) {
                    return;
                }
                if ev.keystroke.modifiers == gpui::Modifiers::default()
                    && ev.keystroke.key.as_str() == "up"
                    && this.focus_handle.is_focused(w)
                {
                    cx.stop_propagation();
                    cx.emit(CaptureTabEvent::ReturnToTabBar);
                }
            }))
            .flex()
            .flex_col()
            .child(render_capture_and_compression_sections(
                &self.settings,
                &self.status,
                self.config_error.as_deref(),
                self.load_error.as_deref(),
                self.recording_hotkey,
                self.format_dropdown_open,
                &palette,
                Rc::new(move |patch, _, cx| {
                    e_cap.update(cx, |this, cx| {
                        this.patch_settings(patch, cx);
                    });
                }),
                Rc::new(move |_, cx| {
                    e_retry.update(cx, |this, cx| {
                        this.reload_settings(cx);
                    });
                }),
                Rc::new(move |field, window, cx| {
                    e_rec.update(cx, |this, cx| {
                        this.format_dropdown_open = false;
                        if this.recording_hotkey == Some(field) {
                            this.recording_hotkey = None;
                        } else {
                            this.recording_hotkey = Some(field);
                            this.focus_handle.focus(window, cx);
                        }
                        cx.notify();
                    });
                }),
                Rc::new(move |open, _, cx| {
                    e_fmt.update(cx, |this, cx| {
                        this.recording_hotkey = None;
                        if this.format_dropdown_open != open {
                            this.format_dropdown_open = open;
                            cx.notify();
                        }
                    });
                }),
                window,
                cx,
            ))
    }
}
