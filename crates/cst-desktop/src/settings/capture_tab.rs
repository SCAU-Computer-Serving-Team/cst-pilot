use std::collections::VecDeque;
use std::rc::Rc;

use cst_capture::HotkeySpec;
use cst_client::ClientHandle;
use cst_image::{CompressionPreset, ImageFormat};
use gpui::{FocusHandle, KeyDownEvent, MouseMoveEvent, Pixels, Point, ScrollHandle};
use gpui_kit::{
    Context, EventEmitter, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    Styled, Subscription, TestSupportExt, Window, div,
};
use serde_json::{Value, json};

use crate::accessibility::A11yElementExt as _;
use crate::settings::capture_section::{
    CaptureSectionKbdProps, render_capture_and_compression_sections,
};
use crate::theme::DesktopThemeGlobal;
use crate::theme::kbd_focus::{
    KbdDynamicBoundsTracker, KbdDynamicSpec, KbdMenuStep, KbdRailPlacement, KbdTone,
    pointer_moved_past_threshold, render_gliding_dynamic_indicator, resolve_menu_nav_key,
    scroll_dynamic_target_into_view,
};

const FORMAT_VALUES: [(&str, ImageFormat); 3] = [
    ("png", ImageFormat::Png),
    ("webp", ImageFormat::Webp),
    ("jpeg", ImageFormat::Jpeg),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptureTarget {
    LoadRetry,
    ResetCorrupt,
    Enabled,
    RegionRecord,
    RegionReset,
    QuickRecord,
    QuickReset,
    QuickScope,
    QuickNotify,
    IncludeCursor,
    HideWindow,
    Preset,
    FormatTrigger,
    MaxEdge,
    ExportCompress,
}

fn build_capture_stops(
    settings: &cst_capture::CaptureSettings,
    has_load_error: bool,
    has_config_error: bool,
) -> Vec<(usize, CaptureTarget)> {
    let mut stops = Vec::with_capacity(15);
    let mut group = 0usize;
    if has_load_error {
        stops.push((group, CaptureTarget::LoadRetry));
        group += 1;
    }
    if has_config_error {
        stops.push((group, CaptureTarget::ResetCorrupt));
        group += 1;
    }
    stops.push((group, CaptureTarget::Enabled));
    group += 1;

    stops.push((group, CaptureTarget::RegionRecord));
    if !settings.region_hotkey.trim().eq_ignore_ascii_case("F1") {
        stops.push((group, CaptureTarget::RegionReset));
    }
    group += 1;

    stops.push((group, CaptureTarget::QuickRecord));
    if !matches!(
        HotkeySpec::parse(&settings.quick_hotkey),
        Ok(HotkeySpec::DualCtrl)
    ) {
        stops.push((group, CaptureTarget::QuickReset));
    }
    group += 1;

    stops.push((group, CaptureTarget::QuickScope));
    group += 1;
    stops.push((group, CaptureTarget::QuickNotify));
    group += 1;
    stops.push((group, CaptureTarget::IncludeCursor));
    group += 1;
    stops.push((group, CaptureTarget::HideWindow));
    group += 1;

    stops.push((group, CaptureTarget::Preset));
    group += 1;
    if settings.compression.preset != CompressionPreset::Lossless {
        stops.push((group, CaptureTarget::FormatTrigger));
        group += 1;
        stops.push((group, CaptureTarget::MaxEdge));
        group += 1;
    }
    stops.push((group, CaptureTarget::ExportCompress));
    stops
}

#[derive(Debug, Clone)]
pub enum CaptureTabEvent {
    ReturnToTabBar,
    Notice(String),
    ErrorMessage(String),
}

#[derive(Default)]
struct CaptureSettingsRequests {
    last_load_revision: Option<u64>,
    in_flight: bool,
    patches: VecDeque<(Value, Option<String>)>,
}

impl CaptureSettingsRequests {
    fn start_load(&mut self, revision: u64, manual: bool) -> bool {
        if self.in_flight || (!manual && self.last_load_revision == Some(revision)) {
            return false;
        }
        self.last_load_revision = Some(revision);
        self.in_flight = true;
        true
    }

    fn start_patch(&mut self) -> Option<(Value, Option<String>)> {
        if self.in_flight {
            return None;
        }
        let patch = self.patches.pop_front()?;
        self.in_flight = true;
        Some(patch)
    }

    fn finish(&mut self) {
        self.in_flight = false;
    }
}

pub struct CaptureTabView {
    client: ClientHandle,
    body_scroll: ScrollHandle,
    settings: cst_capture::CaptureSettings,
    status: cst_capture::HotkeyStatus,
    config_error: Option<String>,
    load_error: Option<SharedString>,
    requests: CaptureSettingsRequests,
    recording_hotkey: Option<&'static str>,
    format_dropdown_open: bool,
    format_menu_idx: usize,
    format_menu_kbd_active: bool,
    format_menu_tracker: KbdDynamicBoundsTracker,
    focus_handle: FocusHandle,
    selected_target: CaptureTarget,
    kbd_active: bool,
    suppress_next_focus_kbd: bool,
    last_pointer: Option<Point<Pixels>>,
    tracker: KbdDynamicBoundsTracker,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<CaptureTabEvent> for CaptureTabView {}

impl CaptureTabView {
    pub fn new(
        client: ClientHandle,
        body_scroll: ScrollHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let subs = vec![
            cx.on_focus(&focus_handle, window, |this, window, cx| {
                if this.suppress_next_focus_kbd {
                    this.suppress_next_focus_kbd = false;
                    return;
                }
                if !this.kbd_active && !this.format_dropdown_open {
                    this.kbd_active = true;
                    this.last_pointer = Some(window.mouse_position());
                    cx.notify();
                }
            }),
            cx.on_blur(&focus_handle, window, |this, _, cx| {
                let mut dirty = false;
                if this.recording_hotkey.take().is_some() {
                    dirty = true;
                }
                if this.kbd_active {
                    this.kbd_active = false;
                    dirty = true;
                }
                if this.format_menu_kbd_active {
                    this.format_menu_kbd_active = false;
                    dirty = true;
                }
                this.tracker.cancel_pending_scroll();
                if dirty {
                    cx.notify();
                }
            }),
        ];
        Self {
            client,
            body_scroll,
            settings: cst_capture::CaptureSettings::default(),
            status: cst_capture::HotkeyStatus::default(),
            config_error: None,
            load_error: None,
            requests: CaptureSettingsRequests::default(),
            recording_hotkey: None,
            format_dropdown_open: false,
            format_menu_idx: 0,
            format_menu_kbd_active: false,
            format_menu_tracker: KbdDynamicBoundsTracker::new(),
            focus_handle,
            selected_target: CaptureTarget::Enabled,
            kbd_active: false,
            suppress_next_focus_kbd: false,
            last_pointer: None,
            tracker: KbdDynamicBoundsTracker::new(),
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
        self.load_settings(false, cx);
    }

    pub fn reload_settings(&mut self, cx: &mut Context<Self>) {
        self.load_settings(true, cx);
    }

    fn load_settings(&mut self, manual: bool, cx: &mut Context<Self>) {
        let rev = self.client.snapshot().capture_settings_revision;
        if !self.requests.start_load(rev, manual) {
            return;
        }
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let result = client.get_capture_settings().await;
            let _ = weak.update(cx, |this, cx| {
                this.requests.finish();
                match result {
                    Ok(value) => this.apply_settings_response(&value),
                    Err(err) => this.load_error = Some(err.to_string().into()),
                }
                this.start_next_patch(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn apply_settings_response(&mut self, value: &Value) {
        self.load_error = None;
        if let Some(settings) = value.get("settings")
            && let Ok(parsed) = serde_json::from_value(settings.clone())
        {
            self.settings = parsed;
        }
        if let Some(status) = value.get("hotkeyStatus")
            && let Ok(parsed) = serde_json::from_value(status.clone())
        {
            self.status = parsed;
        }
        self.config_error = value
            .get("configError")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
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
        self.patch_settings_inner(patch, Some("已自动保存".to_owned()), cx);
    }

    fn patch_settings_inner(
        &mut self,
        patch: Value,
        success_notice: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.requests.patches.push_back((patch, success_notice));
        self.start_next_patch(cx);
    }

    fn start_next_patch(&mut self, cx: &mut Context<Self>) {
        let Some((patch, success_notice)) = self.requests.start_patch() else {
            return;
        };
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let result = client.patch_capture_settings(patch).await;
            let _ = weak.update(cx, |this, cx| {
                this.requests.finish();
                match result {
                    Ok(value) => {
                        this.apply_settings_response(&value);
                        if let Some(msg) = success_notice {
                            cx.emit(CaptureTabEvent::Notice(msg));
                        }
                    }
                    Err(err) => cx.emit(CaptureTabEvent::ErrorMessage(err.to_string())),
                }
                this.start_next_patch(cx);
                cx.notify();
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
        if ev.is_held || ev.keystroke.modifiers.platform {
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
        let stops = self.build_stops();
        if let Some((_, first)) = stops.first() {
            self.selected_target = *first;
        }
        self.kbd_active = true;
        self.last_pointer = Some(window.mouse_position());
        self.focus_handle.focus(window, cx);
        scroll_dynamic_target_into_view(
            &self.body_scroll,
            &self.tracker,
            self.key_for_target(self.selected_target),
            16.0,
            window,
        );
        cx.notify();
    }

    pub fn leave(&mut self, cx: &mut Context<Self>) {
        self.tracker.cancel_pending_scroll();
        if self.recording_hotkey.is_some()
            || self.format_dropdown_open
            || self.kbd_active
            || self.format_menu_kbd_active
        {
            self.recording_hotkey = None;
            self.format_dropdown_open = false;
            self.kbd_active = false;
            self.format_menu_kbd_active = false;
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
            self.format_menu_kbd_active = false;
            cx.notify();
            return true;
        }
        false
    }

    pub fn dismiss_click_outside_dropdowns(&mut self, cx: &mut Context<Self>) -> bool {
        if self.format_dropdown_open {
            self.format_dropdown_open = false;
            self.format_menu_kbd_active = false;
            cx.notify();
            return true;
        }
        false
    }

    pub fn dismiss_topmost(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.recording_hotkey.is_some() {
            self.recording_hotkey = None;
            self.kbd_active = true;
            cx.notify();
            return true;
        }
        if self.format_dropdown_open {
            self.format_dropdown_open = false;
            self.format_menu_kbd_active = false;
            self.kbd_active = true;
            cx.notify();
            return true;
        }
        false
    }

    fn build_stops(&self) -> Vec<(usize, CaptureTarget)> {
        build_capture_stops(
            &self.settings,
            self.load_error.is_some(),
            self.config_error.is_some(),
        )
    }

    fn key_for_target(&self, target: CaptureTarget) -> SharedString {
        match target {
            CaptureTarget::LoadRetry => SharedString::from("capture-retry-load-btn"),
            CaptureTarget::ResetCorrupt => SharedString::from("capture-reset-corrupt-btn"),
            CaptureTarget::Enabled => SharedString::from("capture-enabled"),
            CaptureTarget::RegionRecord => SharedString::from("capture-region-hk-record"),
            CaptureTarget::RegionReset => SharedString::from("capture-region-hk-reset"),
            CaptureTarget::QuickRecord => SharedString::from("capture-quick-hk-record"),
            CaptureTarget::QuickReset => SharedString::from("capture-quick-hk-reset"),
            CaptureTarget::QuickScope => SharedString::from(format!(
                "capture-quick-scope-{}",
                self.settings.quick_scope.as_str()
            )),
            CaptureTarget::QuickNotify => SharedString::from("capture-quick-notify"),
            CaptureTarget::IncludeCursor => SharedString::from("capture-include-cursor"),
            CaptureTarget::HideWindow => SharedString::from("capture-hide-window"),
            CaptureTarget::Preset => {
                let p = match self.settings.compression.preset {
                    CompressionPreset::Low => "low",
                    CompressionPreset::Medium => "medium",
                    CompressionPreset::High => "high",
                    CompressionPreset::Lossless => "lossless",
                };
                SharedString::from(format!("capture-preset-{p}"))
            }
            CaptureTarget::FormatTrigger => SharedString::from("capture-format-trigger"),
            CaptureTarget::MaxEdge => {
                let m = match self.settings.compression.max_edge_px {
                    1280 => "1280",
                    1920 => "1920",
                    _ => "2560",
                };
                SharedString::from(format!("capture-max-edge-{m}"))
            }
            CaptureTarget::ExportCompress => SharedString::from("capture-export-compress"),
        }
    }

    fn spec_for_target(&self, target: CaptureTarget) -> KbdDynamicSpec {
        let key = self.key_for_target(target);
        match target {
            CaptureTarget::Enabled
            | CaptureTarget::QuickNotify
            | CaptureTarget::IncludeCursor
            | CaptureTarget::HideWindow
            | CaptureTarget::ExportCompress => {
                KbdDynamicSpec::control(key, KbdRailPlacement::LeftOutside).with_radius(10.0)
            }
            CaptureTarget::RegionRecord => {
                let spec =
                    KbdDynamicSpec::control(key, KbdRailPlacement::BottomCenter).with_radius(4.0);
                if self.recording_hotkey == Some("regionHotkey") {
                    spec.with_tone(KbdTone::Accent)
                } else {
                    spec
                }
            }
            CaptureTarget::QuickRecord => {
                let spec =
                    KbdDynamicSpec::control(key, KbdRailPlacement::BottomCenter).with_radius(4.0);
                if self.recording_hotkey == Some("quickHotkey") {
                    spec.with_tone(KbdTone::Accent)
                } else {
                    spec
                }
            }
            CaptureTarget::RegionReset
            | CaptureTarget::QuickReset
            | CaptureTarget::QuickScope
            | CaptureTarget::Preset
            | CaptureTarget::MaxEdge => {
                KbdDynamicSpec::control(key, KbdRailPlacement::BottomCenter).with_radius(4.0)
            }
            CaptureTarget::LoadRetry
            | CaptureTarget::ResetCorrupt
            | CaptureTarget::FormatTrigger => {
                KbdDynamicSpec::control(key, KbdRailPlacement::LeftOutside).with_radius(4.0)
            }
        }
    }

    fn resolved_target(&self, stops: &[(usize, CaptureTarget)]) -> CaptureTarget {
        if stops.iter().any(|(_, t)| *t == self.selected_target) {
            self.selected_target
        } else {
            stops
                .first()
                .map(|(_, t)| *t)
                .unwrap_or(CaptureTarget::Enabled)
        }
    }

    fn step_segment_option(&mut self, target: CaptureTarget, delta: isize, cx: &mut Context<Self>) {
        match target {
            CaptureTarget::QuickScope => {
                let cur = usize::from(self.settings.quick_scope.as_str() == "foregroundWindow");
                let next = (cur as isize + delta).clamp(0, 1) as usize;
                let val = if next == 0 {
                    "cursorMonitor"
                } else {
                    "foregroundWindow"
                };
                if val != self.settings.quick_scope.as_str() {
                    self.patch_settings(json!({ "quickScope": val }), cx);
                }
            }
            CaptureTarget::Preset => {
                const PRESETS: [(&str, CompressionPreset); 4] = [
                    ("low", CompressionPreset::Low),
                    ("medium", CompressionPreset::Medium),
                    ("high", CompressionPreset::High),
                    ("lossless", CompressionPreset::Lossless),
                ];
                let cur = PRESETS
                    .iter()
                    .position(|(_, p)| *p == self.settings.compression.preset)
                    .unwrap_or(1);
                let next = (cur as isize + delta).clamp(0, (PRESETS.len() - 1) as isize) as usize;
                if next != cur {
                    if PRESETS[next].1 == CompressionPreset::Lossless {
                        self.format_dropdown_open = false;
                        self.format_menu_kbd_active = false;
                    }
                    self.patch_settings(
                        json!({ "compression": { "preset": PRESETS[next].0 } }),
                        cx,
                    );
                }
            }
            CaptureTarget::MaxEdge => {
                const EDGES: [u32; 3] = [2560, 1920, 1280];
                let cur = EDGES
                    .iter()
                    .position(|e| *e == self.settings.compression.max_edge_px)
                    .unwrap_or(0);
                let next = (cur as isize + delta).clamp(0, (EDGES.len() - 1) as isize) as usize;
                if next != cur {
                    self.patch_settings(json!({ "compression": { "maxEdgePx": EDGES[next] } }), cx);
                }
            }
            _ => {}
        }
    }

    fn activate_target(
        &mut self,
        target: CaptureTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            CaptureTarget::LoadRetry => self.reload_settings(cx),
            CaptureTarget::ResetCorrupt => {
                self.selected_target = CaptureTarget::Enabled;
                self.patch_settings_inner(
                    json!({ "reset": true }),
                    Some("已恢复默认截图与图像压缩配置".to_owned()),
                    cx,
                );
            }
            CaptureTarget::Enabled => {
                let next = !self.settings.enabled;
                self.patch_settings(json!({ "enabled": next }), cx);
            }
            CaptureTarget::RegionRecord => {
                self.format_dropdown_open = false;
                self.recording_hotkey = if self.recording_hotkey == Some("regionHotkey") {
                    None
                } else {
                    Some("regionHotkey")
                };
            }
            CaptureTarget::RegionReset => {
                self.selected_target = CaptureTarget::RegionRecord;
                self.patch_settings(json!({ "regionHotkey": "F1" }), cx);
            }
            CaptureTarget::QuickRecord => {
                self.format_dropdown_open = false;
                self.recording_hotkey = if self.recording_hotkey == Some("quickHotkey") {
                    None
                } else {
                    Some("quickHotkey")
                };
            }
            CaptureTarget::QuickReset => {
                self.selected_target = CaptureTarget::QuickRecord;
                self.patch_settings(json!({ "quickHotkey": "LCtrl+RCtrl" }), cx);
            }
            CaptureTarget::QuickNotify => {
                let next = !self.settings.quick_notify;
                self.patch_settings(json!({ "quickNotify": next }), cx);
            }
            CaptureTarget::IncludeCursor => {
                let next = !self.settings.include_cursor;
                self.patch_settings(json!({ "includeCursor": next }), cx);
            }
            CaptureTarget::HideWindow => {
                let next = !self.settings.hide_window_on_button;
                self.patch_settings(json!({ "hideWindowOnButton": next }), cx);
            }
            CaptureTarget::FormatTrigger => {
                self.recording_hotkey = None;
                self.format_dropdown_open = !self.format_dropdown_open;
                if self.format_dropdown_open {
                    self.format_menu_idx = FORMAT_VALUES
                        .iter()
                        .position(|(_, fmt)| *fmt == self.settings.compression.format)
                        .unwrap_or(0);
                    self.format_menu_kbd_active = true;
                } else {
                    self.format_menu_kbd_active = false;
                }
                let _ = window;
            }
            CaptureTarget::ExportCompress => {
                let next = !self.settings.export_compress_enabled;
                self.patch_settings(json!({ "exportCompressEnabled": next }), cx);
            }
            CaptureTarget::QuickScope | CaptureTarget::Preset | CaptureTarget::MaxEdge => {}
        }
        cx.notify();
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_handle.is_focused(window) {
            return;
        }
        let key = ev.keystroke.key.as_str();
        if self.format_dropdown_open {
            if key == "escape" && ev.keystroke.modifiers == gpui::Modifiers::default() {
                self.format_dropdown_open = false;
                self.format_menu_kbd_active = false;
                self.kbd_active = true;
                self.last_pointer = Some(window.mouse_position());
                cx.stop_propagation();
                window.prevent_default();
                cx.notify();
                return;
            }
            if key == "tab"
                && !ev.keystroke.modifiers.control
                && !ev.keystroke.modifiers.alt
                && !ev.keystroke.modifiers.platform
            {
                self.format_dropdown_open = false;
                self.format_menu_kbd_active = false;
                cx.notify();
                return;
            }
            match resolve_menu_nav_key(
                key,
                ev.keystroke.modifiers,
                ev.is_held,
                self.format_menu_idx,
                FORMAT_VALUES.len(),
                true,
            ) {
                KbdMenuStep::Move(next) => {
                    self.format_menu_idx = next;
                    self.format_menu_kbd_active = true;
                    self.last_pointer = Some(window.mouse_position());
                    cx.stop_propagation();
                    window.prevent_default();
                    cx.notify();
                }
                KbdMenuStep::Activate(cur) => {
                    let (val, fmt) = FORMAT_VALUES[cur.min(FORMAT_VALUES.len() - 1)];
                    self.format_dropdown_open = false;
                    self.format_menu_kbd_active = false;
                    self.kbd_active = true;
                    self.last_pointer = Some(window.mouse_position());
                    if fmt != self.settings.compression.format {
                        self.patch_settings(json!({ "compression": { "format": val } }), cx);
                    }
                    cx.stop_propagation();
                    window.prevent_default();
                    cx.notify();
                }
                _ => {}
            }
            return;
        }

        let alt_down = ev.keystroke.modifiers.alt
            && !ev.keystroke.modifiers.control
            && !ev.keystroke.modifiers.shift
            && !ev.keystroke.modifiers.platform
            && key == "down"
            && !ev.is_held;
        if alt_down && self.selected_target == CaptureTarget::FormatTrigger {
            self.activate_target(CaptureTarget::FormatTrigger, window, cx);
            cx.stop_propagation();
            window.prevent_default();
            return;
        }

        if ev.keystroke.modifiers != gpui::Modifiers::default() {
            return;
        }

        let stops = self.build_stops();
        if stops.is_empty() {
            return;
        }
        let target = self.resolved_target(&stops);
        if self.selected_target != target {
            self.selected_target = target;
        }
        let cur = stops.iter().position(|(_, t)| *t == target).unwrap_or(0);
        let cur_group = stops[cur].0;

        let move_to = |this: &mut Self,
                       next_target: CaptureTarget,
                       w: &mut Window,
                       cx: &mut Context<Self>| {
            this.selected_target = next_target;
            this.kbd_active = true;
            this.last_pointer = Some(w.mouse_position());
            scroll_dynamic_target_into_view(
                &this.body_scroll,
                &this.tracker,
                this.key_for_target(next_target),
                16.0,
                w,
            );
            cx.stop_propagation();
            w.prevent_default();
            cx.notify();
        };

        match key {
            "up" => {
                if let Some(prev_last) = stops[..cur].iter().rposition(|(g, _)| *g < cur_group) {
                    let prev_g = stops[prev_last].0;
                    let first_in_prev = stops
                        .iter()
                        .position(|(g, _)| *g == prev_g)
                        .unwrap_or(prev_last);
                    move_to(self, stops[first_in_prev].1, window, cx);
                } else {
                    self.kbd_active = false;
                    self.tracker.cancel_pending_scroll();
                    cx.stop_propagation();
                    window.prevent_default();
                    cx.emit(CaptureTabEvent::ReturnToTabBar);
                    cx.notify();
                }
            }
            "down" => {
                if let Some(next_idx) = stops
                    .iter()
                    .enumerate()
                    .skip(cur + 1)
                    .find_map(|(i, (g, _))| (*g > cur_group).then_some(i))
                {
                    move_to(self, stops[next_idx].1, window, cx);
                }
            }
            "home" => {
                if let Some((_, first)) = stops.first() {
                    move_to(self, *first, window, cx);
                }
            }
            "end" => {
                if let Some((_, last)) = stops.last() {
                    move_to(self, *last, window, cx);
                }
            }
            "left" => match target {
                CaptureTarget::QuickScope | CaptureTarget::Preset | CaptureTarget::MaxEdge => {
                    self.kbd_active = true;
                    self.last_pointer = Some(window.mouse_position());
                    self.step_segment_option(target, -1, cx);
                    scroll_dynamic_target_into_view(
                        &self.body_scroll,
                        &self.tracker,
                        self.key_for_target(target),
                        16.0,
                        window,
                    );
                    cx.stop_propagation();
                    window.prevent_default();
                    cx.notify();
                }
                _ => {
                    if cur > 0 && stops[cur - 1].0 == cur_group {
                        move_to(self, stops[cur - 1].1, window, cx);
                    }
                }
            },
            "right" => match target {
                CaptureTarget::QuickScope | CaptureTarget::Preset | CaptureTarget::MaxEdge => {
                    self.kbd_active = true;
                    self.last_pointer = Some(window.mouse_position());
                    self.step_segment_option(target, 1, cx);
                    scroll_dynamic_target_into_view(
                        &self.body_scroll,
                        &self.tracker,
                        self.key_for_target(target),
                        16.0,
                        window,
                    );
                    cx.stop_propagation();
                    window.prevent_default();
                    cx.notify();
                }
                _ => {
                    if cur + 1 < stops.len() && stops[cur + 1].0 == cur_group {
                        move_to(self, stops[cur + 1].1, window, cx);
                    }
                }
            },
            "enter" | "space" if !ev.is_held => {
                self.kbd_active = true;
                self.last_pointer = Some(window.mouse_position());
                self.activate_target(target, window, cx);
                cx.stop_propagation();
                window.prevent_default();
            }
            _ => {}
        }
    }
}

impl Render for CaptureTabView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snap = self.client.snapshot();
        self.sync_if_stale(cx);
        self.tracker.clear();
        let palette = DesktopThemeGlobal::current(cx).palette;
        let kbd_style = snap.desktop_settings.keyboard_focus_style;
        let stops = self.build_stops();
        let target = self.resolved_target(&stops);
        if self.selected_target != target {
            self.selected_target = target;
        }
        let kbd_active = self.kbd_active && self.focus_handle.is_focused(window);
        let active_spec =
            (kbd_active && !self.format_dropdown_open).then(|| self.spec_for_target(target));
        let kbd_props = CaptureSectionKbdProps {
            tracker: self.tracker.clone(),
            kbd_active,
            format_menu_kbd_active: self.format_menu_kbd_active
                && self.focus_handle.is_focused(window),
            format_menu_idx: self.format_menu_idx,
            format_menu_tracker: self.format_menu_tracker.clone(),
            kbd_style,
        };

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
                if ev.keystroke.key.as_str() == "tab"
                    && !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.alt
                    && !ev.keystroke.modifiers.platform
                {
                    this.kbd_active = true;
                    this.last_pointer = Some(w.mouse_position());
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                if (this.kbd_active || this.format_menu_kbd_active)
                    && pointer_moved_past_threshold(&mut this.last_pointer, ev.position)
                {
                    this.kbd_active = false;
                    this.format_menu_kbd_active = false;
                    cx.notify();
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
                &kbd_props,
                &palette,
                Rc::new(move |patch, _, cx| {
                    e_cap.update(cx, |this, cx| {
                        this.kbd_active = false;
                        this.format_menu_kbd_active = false;
                        this.patch_settings(patch, cx);
                    });
                }),
                Rc::new(move |_, cx| {
                    e_retry.update(cx, |this, cx| {
                        this.kbd_active = false;
                        this.reload_settings(cx);
                    });
                }),
                Rc::new(move |field, window, cx| {
                    e_rec.update(cx, |this, cx| {
                        this.kbd_active = false;
                        this.format_dropdown_open = false;
                        this.format_menu_kbd_active = false;
                        if this.recording_hotkey == Some(field) {
                            this.recording_hotkey = None;
                        } else {
                            this.recording_hotkey = Some(field);
                            this.suppress_next_focus_kbd = true;
                            this.focus_handle.focus(window, cx);
                        }
                        cx.notify();
                    });
                }),
                Rc::new(move |open, window, cx| {
                    e_fmt.update(cx, |this, cx| {
                        this.kbd_active = false;
                        this.recording_hotkey = None;
                        if this.format_dropdown_open != open {
                            this.format_dropdown_open = open;
                            this.format_menu_kbd_active = false;
                            if open {
                                this.suppress_next_focus_kbd = true;
                                this.focus_handle.focus(window, cx);
                            }
                            cx.notify();
                        }
                    });
                }),
                window,
                cx,
            ))
            .child(render_gliding_dynamic_indicator(
                "settings-capture-kbd-ind",
                kbd_style,
                active_spec,
                self.tracker.clone(),
                &palette,
                window,
                cx,
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_during_load_and_save_are_sent_in_order() {
        let mut requests = CaptureSettingsRequests::default();
        assert!(requests.start_load(0, false));
        let enabled = (json!({ "enabled": false }), None);
        let format = (json!({ "compression": { "format": "webp" } }), None);
        let edge = (json!({ "compression": { "maxEdgePx": 1600 } }), None);

        requests.patches.push_back(enabled.clone());
        assert!(requests.start_patch().is_none());
        requests.finish();
        assert_eq!(requests.start_patch(), Some(enabled));

        requests.patches.push_back(format.clone());
        requests.patches.push_back(edge.clone());
        assert!(requests.start_patch().is_none());
        requests.finish();
        assert_eq!(requests.start_patch(), Some(format));
        requests.finish();
        assert_eq!(requests.start_patch(), Some(edge));
        requests.finish();
        assert!(requests.start_patch().is_none());
    }

    #[test]
    fn failed_load_waits_for_manual_retry_or_a_new_revision() {
        let mut requests = CaptureSettingsRequests::default();
        assert!(requests.start_load(7, false));
        assert!(!requests.start_load(7, true));
        requests.finish(); // GET failed.
        for _ in 0..10 {
            assert!(!requests.start_load(7, false));
        }
        assert!(requests.start_load(7, true));
        requests.finish(); // Manual retry failed as well.
        assert!(!requests.start_load(7, false));
        assert!(requests.start_load(8, false));
    }

    #[test]
    fn capture_stops_include_lossy_and_custom_reset_controls() {
        let default_lossy =
            build_capture_stops(&cst_capture::CaptureSettings::default(), false, false);
        assert!(
            !default_lossy
                .iter()
                .any(|(_, t)| *t == CaptureTarget::RegionReset)
        );
        assert!(
            !default_lossy
                .iter()
                .any(|(_, t)| *t == CaptureTarget::QuickReset)
        );
        assert!(
            default_lossy
                .iter()
                .any(|(_, t)| *t == CaptureTarget::FormatTrigger)
        );
        assert!(
            default_lossy
                .iter()
                .any(|(_, t)| *t == CaptureTarget::MaxEdge)
        );

        let mut custom = cst_capture::CaptureSettings {
            region_hotkey: "Alt+Q".to_owned(),
            quick_hotkey: "Alt+W".to_owned(),
            ..Default::default()
        };
        custom.compression.preset = CompressionPreset::Lossless;
        let custom_lossless = build_capture_stops(&custom, true, true);
        assert_eq!(custom_lossless[0].1, CaptureTarget::LoadRetry);
        assert_eq!(custom_lossless[1].1, CaptureTarget::ResetCorrupt);
        assert!(
            custom_lossless
                .iter()
                .any(|(_, t)| *t == CaptureTarget::RegionReset)
        );
        assert!(
            custom_lossless
                .iter()
                .any(|(_, t)| *t == CaptureTarget::QuickReset)
        );
        assert!(
            !custom_lossless
                .iter()
                .any(|(_, t)| *t == CaptureTarget::FormatTrigger)
        );
        assert!(
            !custom_lossless
                .iter()
                .any(|(_, t)| *t == CaptureTarget::MaxEdge)
        );
    }
}
