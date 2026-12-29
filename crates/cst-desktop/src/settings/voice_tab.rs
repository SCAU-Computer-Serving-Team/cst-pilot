use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use cst_client::{
    ClientHandle, KeyboardFocusStyleDto, VoicePackageStateDto, VoicePackageStatusDto,
    VoicePolishModelDto, VoicePolishModelOptionDto, VoiceSettingsDto, VoiceTriggerModeDto,
};
use gpui::{
    Bounds, FocusHandle, KeyDownEvent, ModifiersChangedEvent, MouseMoveEvent, Pixels, Point,
    ScrollHandle, Task,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::ElementExt as _;
use gpui_kit::base::motion::{Transition, transition};
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, EventEmitter, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Subscription, TestSupportExt, Window, div,
    px,
};
use serde_json::{Value, json};

use crate::accessibility::A11yElementExt as _;
use crate::background::{FrostedGlassSpec, render_frosted_surface};
use crate::theme::kbd_focus::{
    KbdDynamicBoundsTracker, KbdDynamicSpec, KbdMenuStep, KbdRailPlacement,
    pointer_moved_past_threshold, render_gliding_dynamic_indicator, resolve_menu_nav_key,
    scroll_dynamic_target_into_view,
};
use crate::theme::smooth_scroll::{SmoothWheelController, smooth_wheel_scroll};
use crate::theme::{
    DesktopPalette, DesktopThemeGlobal, apply_scale, cjk_inline_label, height, motion, radius,
    scale, space,
};
use crate::voice::audio::{AudioInputDevice, LiveAudioMeter, VoiceCaptureHandle};
use crate::voice::hotkey::{detect_recorded_modifier_hotkey, format_voice_hotkey_label};

#[derive(Debug, Clone)]
pub enum VoiceTabEvent {
    ReturnToTabBar,
    Notice(String),
    ErrorMessage(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VoiceTarget {
    LoadRetry,
    ResetCorrupt,
    PackagePrimary,
    PackageSecondary,
    Enabled,
    MicTrigger,
    HotkeyRecord,
    HotkeyReset,
    TriggerMode,
    AiPolish,
    PolishModelTrigger,
    PolishTest,
}

#[derive(Default)]
struct VoiceSettingsRequests {
    last_load_revision: Option<u64>,
    in_flight: bool,
    patches: VecDeque<(Value, Option<String>)>,
}

impl VoiceSettingsRequests {
    fn start_load(&mut self, revision: u64, manual: bool) -> bool {
        // A model or credential refresh does not advance the voice settings revision.
        if manual {
            self.last_load_revision = None;
        }
        if self.in_flight || self.last_load_revision == Some(revision) {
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

#[derive(Clone, Default)]
struct SegBoundsCache {
    container_left: f32,
    items: Vec<(f32, f32)>,
}

pub struct VoiceTabView {
    client: ClientHandle,
    body_scroll: ScrollHandle,
    settings: VoiceSettingsDto,
    package_status: VoicePackageStatusDto,
    config_error: Option<String>,
    load_error: Option<SharedString>,
    requests: VoiceSettingsRequests,
    package_action_busy: bool,
    remove_confirm_armed: bool,
    removing_package: bool,
    devices_req_seq: u64,
    devices: Vec<AudioInputDevice>,
    devices_loaded: bool,
    mic_dropdown_open: bool,
    mic_menu_idx: usize,
    mic_menu_kbd_active: bool,
    mic_menu_tracker: KbdDynamicBoundsTracker,
    mic_menu_scroll: ScrollHandle,
    mic_menu_smooth_scroll: SmoothWheelController,
    polish_models: Vec<VoicePolishModelOptionDto>,
    resolved_auto_polish_model: Option<VoicePolishModelOptionDto>,
    polish_dropdown_open: bool,
    polish_menu_idx: usize,
    polish_menu_kbd_active: bool,
    polish_menu_tracker: KbdDynamicBoundsTracker,
    polish_menu_scroll: ScrollHandle,
    polish_menu_smooth_scroll: SmoothWheelController,
    polish_test_task: Option<Task<()>>,
    polish_test_error: Option<SharedString>,
    last_models_ptr: usize,
    last_auth_ptr: usize,
    last_account_ptr: usize,
    recording_hotkey: bool,
    pending_recorded_modifier: Option<String>,
    active_on_screen: bool,
    monitor_req_seq: u64,
    monitor_open_task: Option<Task<()>>,
    monitor_handle: Option<VoiceCaptureHandle>,
    monitor_meter: Option<std::sync::Arc<LiveAudioMeter>>,
    monitor_device_id: String,
    monitor_level: f32,
    monitor_task: Option<Task<()>>,
    focus_handle: FocusHandle,
    selected_target: VoiceTarget,
    kbd_active: bool,
    suppress_next_focus_kbd: bool,
    last_pointer: Option<Point<Pixels>>,
    tracker: KbdDynamicBoundsTracker,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<VoiceTabEvent> for VoiceTabView {}

impl Drop for VoiceTabView {
    fn drop(&mut self) {
        self.stop_mic_monitor_inner();
    }
}

impl VoiceTabView {
    pub fn new(
        client: ClientHandle,
        body_scroll: ScrollHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let snap = client.snapshot();
        let initial_pkg = snap
            .voice_package_status
            .as_deref()
            .cloned()
            .unwrap_or_default();
        let last_models_ptr = snap.models.as_ref().map_or(0, |a| Arc::as_ptr(a) as usize);
        let last_auth_ptr = snap
            .auth_providers
            .as_ref()
            .map_or(0, |a| Arc::as_ptr(a) as usize);
        let last_account_ptr = snap.account.as_ref().map_or(0, |a| Arc::as_ptr(a) as usize);
        let subs = vec![
            cx.on_focus(&focus_handle, window, |this, window, cx| {
                if this.suppress_next_focus_kbd {
                    this.suppress_next_focus_kbd = false;
                    return;
                }
                if !this.kbd_active && !this.has_dropdown() {
                    this.kbd_active = true;
                    this.last_pointer = Some(window.mouse_position());
                    cx.notify();
                }
            }),
            cx.on_blur(&focus_handle, window, |this, _, cx| {
                let mut dirty = false;
                if this.recording_hotkey {
                    this.recording_hotkey = false;
                    this.pending_recorded_modifier = None;
                    dirty = true;
                }
                if this.kbd_active {
                    this.kbd_active = false;
                    dirty = true;
                }
                if this.mic_menu_kbd_active {
                    this.mic_menu_kbd_active = false;
                    dirty = true;
                }
                if this.polish_menu_kbd_active {
                    this.polish_menu_kbd_active = false;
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
            settings: VoiceSettingsDto::default(),
            package_status: initial_pkg,
            config_error: None,
            load_error: None,
            requests: VoiceSettingsRequests::default(),
            package_action_busy: false,
            remove_confirm_armed: false,
            removing_package: false,
            devices_req_seq: 0,
            devices: Vec::new(),
            devices_loaded: false,
            mic_dropdown_open: false,
            mic_menu_idx: 0,
            mic_menu_kbd_active: false,
            mic_menu_tracker: KbdDynamicBoundsTracker::new(),
            mic_menu_scroll: ScrollHandle::new(),
            mic_menu_smooth_scroll: SmoothWheelController::new(),
            polish_models: Vec::new(),
            resolved_auto_polish_model: None,
            polish_dropdown_open: false,
            polish_menu_idx: 0,
            polish_menu_kbd_active: false,
            polish_menu_tracker: KbdDynamicBoundsTracker::new(),
            polish_menu_scroll: ScrollHandle::new(),
            polish_menu_smooth_scroll: SmoothWheelController::new(),
            polish_test_task: None,
            polish_test_error: None,
            last_models_ptr,
            last_auth_ptr,
            last_account_ptr,
            recording_hotkey: false,
            pending_recorded_modifier: None,
            active_on_screen: false,
            monitor_req_seq: 0,
            monitor_open_task: None,
            monitor_handle: None,
            monitor_meter: None,
            monitor_device_id: String::new(),
            monitor_level: 0.0,
            monitor_task: None,
            focus_handle,
            selected_target: VoiceTarget::PackagePrimary,
            kbd_active: false,
            suppress_next_focus_kbd: false,
            last_pointer: None,
            tracker: KbdDynamicBoundsTracker::new(),
            _subscriptions: subs,
        }
    }

    pub fn settings(&self) -> &VoiceSettingsDto {
        &self.settings
    }

    pub fn is_recording_hotkey(&self) -> bool {
        self.recording_hotkey
    }

    pub fn has_dropdown(&self) -> bool {
        self.mic_dropdown_open || self.polish_dropdown_open
    }

    pub fn enter(&mut self, cx: &mut Context<Self>) {
        self.active_on_screen = true;
        self.remove_confirm_armed = false;
        self.refresh_devices_async(cx);
        self.load_settings(true, cx);
        self.reconcile_mic_monitor(cx);
    }

    pub fn leave(&mut self, cx: &mut Context<Self>) {
        self.active_on_screen = false;
        self.recording_hotkey = false;
        self.pending_recorded_modifier = None;
        self.mic_dropdown_open = false;
        self.mic_menu_kbd_active = false;
        self.polish_dropdown_open = false;
        self.polish_menu_kbd_active = false;
        self.polish_test_task = None;
        self.polish_test_error = None;
        self.remove_confirm_armed = false;
        self.kbd_active = false;
        self.tracker.cancel_pending_scroll();
        self.stop_mic_monitor_inner();
        cx.notify();
    }

    pub fn stop_mic_monitor(&mut self, cx: &mut Context<Self>) {
        self.stop_mic_monitor_inner();
        cx.notify();
    }

    pub fn sync_if_stale(&mut self, cx: &mut Context<Self>) {
        self.sync_from_snapshot(cx);
        self.load_settings(false, cx);
    }

    pub fn sync_from_snapshot(&mut self, cx: &mut Context<Self>) {
        let snap = self.client.snapshot();
        let models_ptr = snap.models.as_ref().map_or(0, |a| Arc::as_ptr(a) as usize);
        let auth_ptr = snap
            .auth_providers
            .as_ref()
            .map_or(0, |a| Arc::as_ptr(a) as usize);
        let acct_ptr = snap.account.as_ref().map_or(0, |a| Arc::as_ptr(a) as usize);
        let model_source_changed = models_ptr != self.last_models_ptr
            || auth_ptr != self.last_auth_ptr
            || acct_ptr != self.last_account_ptr;
        if model_source_changed {
            self.last_models_ptr = models_ptr;
            self.last_auth_ptr = auth_ptr;
            self.last_account_ptr = acct_ptr;
        }
        self.sync_package(cx);
        if self.requests.last_load_revision != Some(snap.voice_settings_revision)
            || (self.active_on_screen && model_source_changed)
        {
            self.load_settings(model_source_changed, cx);
        }
    }

    fn sync_package(&mut self, cx: &mut Context<Self>) {
        let snap = self.client.snapshot();
        if let Some(pkg) = snap.voice_package_status.as_deref()
            && self.package_status != *pkg
        {
            self.package_status = pkg.clone();
            if pkg.state != VoicePackageStateDto::Ready {
                self.remove_confirm_armed = false;
            }
            if !pkg.installed {
                self.mic_dropdown_open = false;
                self.mic_menu_kbd_active = false;
                self.mic_menu_idx = 0;
                self.polish_dropdown_open = false;
                self.polish_menu_kbd_active = false;
                self.polish_menu_idx = 0;
                self.polish_test_task = None;
                self.polish_test_error = None;
                self.recording_hotkey = false;
                self.pending_recorded_modifier = None;
            }
            self.ensure_valid_target();
            cx.notify();
        }
        self.reconcile_mic_monitor(cx);
    }

    fn ensure_valid_target(&mut self) {
        if !self
            .build_stops()
            .iter()
            .any(|(_, target)| *target == self.selected_target)
        {
            self.selected_target = VoiceTarget::PackagePrimary;
        }
    }

    pub fn focus_from_tabbar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.suppress_next_focus_kbd = false;
        self.kbd_active = true;
        self.last_pointer = Some(window.mouse_position());
        let stops = self.build_stops();
        if let Some(&(_, first)) = stops.first() {
            self.selected_target = first;
        }
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub fn dismiss_dropdowns_on_scroll(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut closed = false;
        if self.mic_dropdown_open {
            self.mic_dropdown_open = false;
            self.mic_menu_kbd_active = false;
            closed = true;
        }
        if self.polish_dropdown_open {
            self.polish_dropdown_open = false;
            self.polish_menu_kbd_active = false;
            closed = true;
        }
        if closed {
            cx.notify();
        }
        closed
    }

    pub fn dismiss_click_outside_dropdowns(&mut self, cx: &mut Context<Self>) -> bool {
        let mut closed = false;
        if self.mic_dropdown_open {
            self.mic_dropdown_open = false;
            self.mic_menu_kbd_active = false;
            closed = true;
        }
        if self.polish_dropdown_open {
            self.polish_dropdown_open = false;
            self.polish_menu_kbd_active = false;
            closed = true;
        }
        if self.remove_confirm_armed {
            self.remove_confirm_armed = false;
            closed = true;
        }
        if closed {
            cx.notify();
        }
        closed
    }

    pub fn dismiss_topmost(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.recording_hotkey {
            self.recording_hotkey = false;
            self.pending_recorded_modifier = None;
            cx.notify();
            return true;
        }
        if self.mic_dropdown_open {
            self.mic_dropdown_open = false;
            self.mic_menu_kbd_active = false;
            cx.notify();
            return true;
        }
        if self.polish_dropdown_open {
            self.polish_dropdown_open = false;
            self.polish_menu_kbd_active = false;
            cx.notify();
            return true;
        }
        if self.remove_confirm_armed {
            self.remove_confirm_armed = false;
            cx.notify();
            return true;
        }
        false
    }

    fn refresh_devices_async(&mut self, cx: &mut Context<Self>) {
        self.devices_req_seq = self.devices_req_seq.wrapping_add(1);
        let seq = self.devices_req_seq;
        cx.spawn(async move |weak, cx| {
            let devices = cx
                .background_executor()
                .spawn(async { crate::voice::audio::list_input_devices() })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if seq != this.devices_req_seq {
                    return;
                }
                this.set_devices(devices);
                cx.notify();
            });
        })
        .detach();
    }

    fn set_devices(&mut self, devices: Vec<AudioInputDevice>) {
        if self.mic_dropdown_open {
            if self.mic_menu_idx == self.devices.len() + 1 {
                self.mic_menu_idx = devices.len() + 1;
            } else if self.mic_menu_idx != 0 {
                let selected = self.devices.get(self.mic_menu_idx - 1);
                if let Some(i) =
                    selected.and_then(|d| devices.iter().position(|new| new.id == d.id))
                {
                    self.mic_menu_idx = i + 1;
                } else {
                    self.mic_dropdown_open = false;
                    self.mic_menu_kbd_active = false;
                    self.mic_menu_idx = 0;
                }
            }
        }
        self.devices = devices;
        self.devices_loaded = true;
    }

    fn stop_mic_monitor_inner(&mut self) {
        self.monitor_req_seq = self.monitor_req_seq.wrapping_add(1);
        self.monitor_open_task = None;
        self.monitor_task = None;
        if let Some(handle) = self.monitor_handle.take() {
            handle.cancel();
        }
        self.monitor_meter = None;
        self.monitor_level = 0.0;
    }

    fn should_run_mic_monitor(&self) -> bool {
        self.active_on_screen
            && self.package_status.installed
            && !self.removing_package
            && self.settings.enabled
            && self.config_error.is_none()
            && self.load_error.is_none()
            && self.client.snapshot().channel_mode != cst_client::ChannelModeDto::WebActive
    }

    fn reconcile_mic_monitor(&mut self, cx: &mut Context<Self>) {
        if !self.should_run_mic_monitor() {
            self.stop_mic_monitor_inner();
            return;
        }
        let wanted_id = self.settings.effective_desktop_microphone_id().to_owned();
        if (self.monitor_handle.is_some() || self.monitor_open_task.is_some())
            && self.monitor_device_id == wanted_id
        {
            return;
        }
        self.stop_mic_monitor_inner();
        self.monitor_device_id = wanted_id.clone();
        self.monitor_req_seq = self.monitor_req_seq.wrapping_add(1);
        let req_seq = self.monitor_req_seq;
        let device_arg = (!wanted_id.is_empty()).then_some(wanted_id);
        self.monitor_open_task = Some(cx.spawn(async move |weak, cx| {
            let open_res = cx
                .background_executor()
                .spawn(
                    async move { crate::voice::audio::start_capture(device_arg.as_deref(), false) },
                )
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.monitor_open_task = None;
                match open_res {
                    Ok(handle) => {
                        if this.monitor_req_seq != req_seq || !this.should_run_mic_monitor() {
                            handle.cancel();
                            return;
                        }
                        let meter = handle.meter();
                        this.monitor_meter = Some(meter.clone());
                        this.monitor_handle = Some(handle);
                        this.monitor_task = Some(cx.spawn(async move |weak, cx| {
                            loop {
                                cx.background_executor()
                                    .timer(Duration::from_millis(64))
                                    .await;
                                let level = meter.level();
                                let keep_going = weak.update(cx, |this, cx| {
                                    if !this.should_run_mic_monitor()
                                        || this.monitor_req_seq != req_seq
                                    {
                                        this.stop_mic_monitor_inner();
                                        return false;
                                    }
                                    let term = this
                                        .monitor_handle
                                        .as_ref()
                                        .and_then(|h| h.terminal_reason());
                                    if term.is_some() {
                                        this.stop_mic_monitor_inner();
                                        cx.notify();
                                        return false;
                                    }
                                    if (this.monitor_level - level).abs() > 0.015 {
                                        this.monitor_level = level;
                                        cx.notify();
                                    }
                                    true
                                });
                                if !matches!(keep_going, Ok(true)) {
                                    break;
                                }
                            }
                        }));
                        cx.notify();
                    }
                    Err(_) => {
                        if this.monitor_req_seq == req_seq {
                            this.monitor_level = 0.0;
                            cx.notify();
                        }
                    }
                }
            });
        }));
    }

    fn load_settings(&mut self, manual: bool, cx: &mut Context<Self>) {
        let rev = self.client.snapshot().voice_settings_revision;
        if !self.requests.start_load(rev, manual) {
            return;
        }
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let result = client.get_voice_settings().await;
            let _ = weak.update(cx, |this, cx| {
                this.requests.finish();
                match result {
                    Ok(value) => this.apply_settings_response(&value, cx),
                    Err(err) => {
                        this.load_error = Some(err.to_string().into());
                        this.stop_mic_monitor_inner();
                    }
                }
                this.start_next_patch(cx);
                this.load_settings(false, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_settings_response(&mut self, value: &Value, cx: &mut Context<Self>) {
        self.load_error = None;
        if let Some(settings) = value.get("settings")
            && let Ok(parsed) = serde_json::from_value::<VoiceSettingsDto>(settings.clone())
        {
            if self.settings.polish_model != parsed.polish_model {
                self.polish_test_task = None;
                self.polish_test_error = None;
            }
            self.settings = parsed;
        }
        if let Some(models_val) = value.get("polishModels")
            && let Ok(parsed) =
                serde_json::from_value::<Vec<VoicePolishModelOptionDto>>(models_val.clone())
        {
            let highlighted_model = self.polish_menu_model_at(self.polish_menu_idx);
            self.polish_models = parsed;
            if self.polish_dropdown_open {
                self.polish_menu_idx = match highlighted_model {
                    Some(VoicePolishModelDto::Explicit { provider, model_id }) => self
                        .polish_models
                        .iter()
                        .position(|opt| opt.provider == provider && opt.model_id == model_id)
                        .map_or_else(|| self.current_polish_menu_index(), |i| i + 1),
                    _ => self
                        .polish_menu_idx
                        .min(self.polish_menu_item_count().saturating_sub(1)),
                };
            } else {
                self.polish_menu_idx = self.current_polish_menu_index();
            }
        }
        if let Some(auto_val) = value.get("resolvedAutoPolishModel") {
            self.resolved_auto_polish_model = if auto_val.is_null() {
                None
            } else {
                serde_json::from_value::<VoicePolishModelOptionDto>(auto_val.clone()).ok()
            };
        }
        if !self.settings.ai_polish {
            self.polish_dropdown_open = false;
            self.polish_menu_kbd_active = false;
            self.polish_test_task = None;
            self.polish_test_error = None;
        }

        self.config_error = value
            .get("configError")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        self.ensure_valid_target();
        self.sync_package(cx);
    }

    fn patch_settings(&mut self, patch: Value, notice: Option<String>, cx: &mut Context<Self>) {
        self.requests.patches.push_back((patch, notice));
        self.start_next_patch(cx);
    }

    fn start_next_patch(&mut self, cx: &mut Context<Self>) {
        let Some((patch, success_notice)) = self.requests.start_patch() else {
            return;
        };
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let result = client.patch_voice_settings(patch).await;
            let _ = weak.update(cx, |this, cx| {
                this.requests.finish();
                match result {
                    Ok(value) => {
                        this.apply_settings_response(&value, cx);
                        if let Some(msg) = success_notice {
                            cx.emit(VoiceTabEvent::Notice(msg));
                        }
                    }
                    Err(err) => cx.emit(VoiceTabEvent::ErrorMessage(err.to_string())),
                }
                this.start_next_patch(cx);
                this.load_settings(false, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn trigger_check_package(&mut self, cx: &mut Context<Self>) {
        if self.package_action_busy {
            return;
        }
        self.package_action_busy = true;
        self.remove_confirm_armed = false;
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let res = client.check_voice_package().await;
            let _ = weak.update(cx, |this, cx| {
                this.package_action_busy = false;
                match res {
                    Ok(_) => {
                        this.sync_package(cx);
                        if this.package_status.state == VoicePackageStateDto::Error
                            || this.package_status.error_kind.is_some()
                        {
                            let msg = if this.package_status.message.is_empty() {
                                "检查语音包更新失败。".to_owned()
                            } else {
                                this.package_status.message.clone()
                            };
                            cx.emit(VoiceTabEvent::ErrorMessage(msg));
                        } else if this.package_status.update_available {
                            cx.emit(VoiceTabEvent::Notice("发现新版语音输入包。".to_owned()));
                        } else if this.package_status.installed {
                            cx.emit(VoiceTabEvent::Notice(
                                "当前语音输入包已是最新版本。".to_owned(),
                            ));
                        }
                    }
                    Err(err) => cx.emit(VoiceTabEvent::ErrorMessage(err.to_string())),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn trigger_install_package(&mut self, cx: &mut Context<Self>) {
        if self.package_action_busy {
            return;
        }
        self.package_action_busy = true;
        self.remove_confirm_armed = false;
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let res = client.install_voice_package().await;
            let _ = weak.update(cx, |this, cx| {
                this.package_action_busy = false;
                match res {
                    Ok(_) => this.sync_package(cx),
                    Err(err) => cx.emit(VoiceTabEvent::ErrorMessage(err.to_string())),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn trigger_cancel_package(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let res = client.cancel_voice_package().await;
            let _ = weak.update(cx, |this, cx| {
                match res {
                    Ok(_) => {
                        this.sync_package(cx);
                        if this.package_status.state == VoicePackageStateDto::Downloading {
                            cx.emit(VoiceTabEvent::Notice("正在取消语音包下载…".to_owned()));
                        }
                    }
                    Err(err) => cx.emit(VoiceTabEvent::ErrorMessage(err.to_string())),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn trigger_remove_package(&mut self, cx: &mut Context<Self>) {
        if self.package_action_busy {
            return;
        }
        if !self.remove_confirm_armed {
            self.remove_confirm_armed = true;
            cx.notify();
            return;
        }
        self.remove_confirm_armed = false;
        self.package_action_busy = true;
        self.removing_package = true;
        self.stop_mic_monitor_inner();
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let res = client.remove_voice_package().await;
            let _ = weak.update(cx, |this, cx| {
                this.package_action_busy = false;
                this.removing_package = false;
                this.sync_package(cx);
                match res {
                    Ok(_) => {
                        cx.emit(VoiceTabEvent::Notice("已移除离线语音输入包。".to_owned()));
                    }
                    Err(err) => cx.emit(VoiceTabEvent::ErrorMessage(err.to_string())),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Stages a standalone modifier key (`RAlt`, `LAlt`, `RCtrl`, `LCtrl`) while recording and
    /// commits it ONLY on clean release without another key pressed, so combos like `Ctrl+Shift+V`
    /// never prematurely commit `LCtrl`.
    pub fn handle_recorded_modifiers(
        &mut self,
        ev: &ModifiersChangedEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.recording_hotkey {
            return false;
        }
        let any_mod_down =
            ev.modifiers.alt || ev.modifiers.control || ev.modifiers.shift || ev.modifiers.platform;
        if any_mod_down {
            if let Some(spec) = detect_recorded_modifier_hotkey() {
                self.pending_recorded_modifier = Some(spec);
            } else {
                // Multiple modifiers held (e.g. Ctrl+Shift): wait for main key instead of committing.
                self.pending_recorded_modifier = None;
            }
            return true;
        }
        if let Some(spec) = self.pending_recorded_modifier.take() {
            self.recording_hotkey = false;
            let label = format_voice_hotkey_label(&spec);
            self.patch_settings(
                json!({ "hotkey": spec }),
                Some(format!("语音快捷键已更新为 {label}")),
                cx,
            );
            cx.notify();
            return true;
        }
        false
    }

    /// Captures standard keystroke or `Esc` cancel while recording a voice hotkey.
    pub fn handle_recorded_hotkey(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.recording_hotkey {
            return false;
        }
        cx.stop_propagation();
        window.prevent_default();
        self.pending_recorded_modifier = None;
        if ev.is_held || ev.keystroke.modifiers.platform {
            return true;
        }
        if ev.keystroke.key.as_str() == "escape" {
            self.recording_hotkey = false;
            cx.notify();
            return true;
        }
        if let Some(spec) = crate::settings::keystroke_to_hotkey_spec(&ev.keystroke) {
            self.recording_hotkey = false;
            let label = format_voice_hotkey_label(&spec);
            self.patch_settings(
                json!({ "hotkey": spec }),
                Some(format!("语音快捷键已更新为 {label}")),
                cx,
            );
            cx.notify();
        }
        true
    }

    fn build_stops(&self) -> Vec<(usize, VoiceTarget)> {
        let mut stops = Vec::with_capacity(10);
        let mut group = 0usize;
        if self.load_error.is_some() {
            stops.push((group, VoiceTarget::LoadRetry));
            group += 1;
        }
        if self.config_error.is_some() {
            stops.push((group, VoiceTarget::ResetCorrupt));
            group += 1;
        }
        stops.push((group, VoiceTarget::PackagePrimary));
        if self.package_status.state == VoicePackageStateDto::Ready {
            stops.push((group, VoiceTarget::PackageSecondary));
        }
        group += 1;
        if self.package_status.installed {
            stops.push((group, VoiceTarget::Enabled));
            group += 1;
            stops.push((group, VoiceTarget::MicTrigger));
            group += 1;
            stops.push((group, VoiceTarget::HotkeyRecord));
            if !self.settings.hotkey.trim().eq_ignore_ascii_case("RAlt") {
                stops.push((group, VoiceTarget::HotkeyReset));
            }
            group += 1;
            stops.push((group, VoiceTarget::TriggerMode));
            group += 1;
            stops.push((group, VoiceTarget::AiPolish));
            if self.settings.ai_polish {
                group += 1;
                stops.push((group, VoiceTarget::PolishModelTrigger));
                stops.push((group, VoiceTarget::PolishTest));
            }
        }
        stops
    }

    fn target_track_key(&self, target: VoiceTarget) -> SharedString {
        match target {
            VoiceTarget::LoadRetry => "voice-retry-load-btn".into(),
            VoiceTarget::ResetCorrupt => "voice-reset-corrupt-btn".into(),
            VoiceTarget::PackagePrimary => "voice-pkg-primary-btn".into(),
            VoiceTarget::PackageSecondary => "voice-pkg-secondary-btn".into(),
            VoiceTarget::Enabled => "voice-enabled".into(),
            VoiceTarget::MicTrigger => "voice-mic-trigger".into(),
            VoiceTarget::HotkeyRecord => "voice-hk-record".into(),
            VoiceTarget::HotkeyReset => "voice-hk-reset".into(),
            VoiceTarget::TriggerMode => match self.settings.trigger_mode {
                VoiceTriggerModeDto::Hold => "voice-trigger-mode-hold".into(),
                VoiceTriggerModeDto::Toggle => "voice-trigger-mode-toggle".into(),
            },
            VoiceTarget::AiPolish => "voice-ai-polish".into(),
            VoiceTarget::PolishModelTrigger => "voice-polish-model-trigger".into(),
            VoiceTarget::PolishTest => "voice-polish-test-btn".into(),
        }
    }

    fn mic_menu_item_count(&self) -> usize {
        // 0: 系统默认麦克风, 1..=devices.len(): real devices, last: 刷新设备列表
        self.devices.len() + 2
    }

    fn polish_menu_item_count(&self) -> usize {
        // 0: 自动, 1..=polish_models.len(): explicit configured models
        self.polish_models.len() + 1
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.recording_hotkey {
            let _ = self.handle_recorded_hotkey(event, window, cx);
            return;
        }
        if !self.focus_handle.is_focused(window) {
            return;
        }
        if self.mic_dropdown_open {
            let count = self.mic_menu_item_count();
            match resolve_menu_nav_key(
                event.keystroke.key.as_str(),
                event.keystroke.modifiers,
                event.is_held,
                self.mic_menu_idx,
                count,
                true,
            ) {
                KbdMenuStep::Move(next) => {
                    self.mic_menu_idx = next;
                    self.mic_menu_kbd_active = true;
                    scroll_dynamic_target_into_view(
                        &self.mic_menu_scroll,
                        &self.mic_menu_tracker,
                        SharedString::from(format!("voice-mic-opt-{next}")),
                        6.0,
                        window,
                    );
                    cx.stop_propagation();
                    cx.notify();
                }
                KbdMenuStep::Activate(idx) => {
                    self.activate_mic_menu_item(self.mic_menu_id(idx).as_deref(), cx);
                    cx.stop_propagation();
                }
                KbdMenuStep::BackLeft => {
                    self.mic_dropdown_open = false;
                    self.mic_menu_kbd_active = false;
                    cx.stop_propagation();
                    cx.notify();
                }
                _ => {}
            }
            return;
        }
        if self.polish_dropdown_open {
            let count = self.polish_menu_item_count();
            match resolve_menu_nav_key(
                event.keystroke.key.as_str(),
                event.keystroke.modifiers,
                event.is_held,
                self.polish_menu_idx,
                count,
                true,
            ) {
                KbdMenuStep::Move(next) => {
                    self.polish_menu_idx = next;
                    self.polish_menu_kbd_active = true;
                    scroll_dynamic_target_into_view(
                        &self.polish_menu_scroll,
                        &self.polish_menu_tracker,
                        SharedString::from(format!("voice-polish-opt-{next}")),
                        6.0,
                        window,
                    );
                    cx.stop_propagation();
                    cx.notify();
                }
                KbdMenuStep::Activate(idx) => {
                    if let Some(target) = self.polish_menu_model_at(idx) {
                        self.activate_polish_model(target, cx);
                    }
                    cx.stop_propagation();
                }
                KbdMenuStep::BackLeft => {
                    self.polish_dropdown_open = false;
                    self.polish_menu_kbd_active = false;
                    cx.stop_propagation();
                    cx.notify();
                }
                _ => {}
            }
            return;
        }
        let alt_only = event.keystroke.modifiers.alt
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.shift
            && !event.keystroke.modifiers.platform
            && !event.keystroke.modifiers.function;
        if alt_only
            && event.keystroke.key.as_str() == "down"
            && !event.is_held
            && matches!(
                self.selected_target,
                VoiceTarget::MicTrigger | VoiceTarget::PolishModelTrigger
            )
        {
            self.kbd_active = true;
            self.last_pointer = Some(window.mouse_position());
            self.activate_target(self.selected_target, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if event.keystroke.modifiers != gpui::Modifiers::default() {
            return;
        }
        let stops = self.build_stops();
        if stops.is_empty() {
            return;
        }
        let cur_idx = stops
            .iter()
            .position(|&(_, t)| t == self.selected_target)
            .unwrap_or(0);
        let cur_group = stops[cur_idx].0;
        let key = event.keystroke.key.as_str();
        match key {
            "up" => {
                if cur_group == 0 {
                    self.kbd_active = false;
                    cx.emit(VoiceTabEvent::ReturnToTabBar);
                } else if let Some(&(_, prev)) = stops.iter().rev().find(|&&(g, _)| g < cur_group) {
                    self.selected_target = prev;
                    self.kbd_active = true;
                    self.last_pointer = Some(window.mouse_position());
                    scroll_dynamic_target_into_view(
                        &self.body_scroll,
                        &self.tracker,
                        self.target_track_key(prev),
                        16.0,
                        window,
                    );
                }
                cx.stop_propagation();
                cx.notify();
            }
            "down" => {
                if let Some(&(_, next)) = stops.iter().find(|&&(g, _)| g > cur_group) {
                    self.selected_target = next;
                    self.kbd_active = true;
                    self.last_pointer = Some(window.mouse_position());
                    scroll_dynamic_target_into_view(
                        &self.body_scroll,
                        &self.tracker,
                        self.target_track_key(next),
                        16.0,
                        window,
                    );
                }
                cx.stop_propagation();
                cx.notify();
            }
            "left" | "right" => {
                let forward = key == "right";
                self.kbd_active = true;
                self.last_pointer = Some(window.mouse_position());
                if self.selected_target == VoiceTarget::TriggerMode {
                    let next = if forward { "hold" } else { "toggle" };
                    let cur = match self.settings.trigger_mode {
                        VoiceTriggerModeDto::Hold => "hold",
                        VoiceTriggerModeDto::Toggle => "toggle",
                    };
                    if next != cur {
                        self.patch_settings(
                            json!({ "triggerMode": next }),
                            Some("已自动保存".to_owned()),
                            cx,
                        );
                    }
                } else {
                    let siblings: Vec<VoiceTarget> = stops
                        .iter()
                        .filter(|&&(g, _)| g == cur_group)
                        .map(|&(_, t)| t)
                        .collect();
                    if let Some(pos) = siblings.iter().position(|&t| t == self.selected_target) {
                        let next_pos = if forward {
                            (pos + 1).min(siblings.len() - 1)
                        } else {
                            pos.saturating_sub(1)
                        };
                        self.selected_target = siblings[next_pos];
                    }
                }
                cx.stop_propagation();
                cx.notify();
            }
            "enter" | "space" if !event.is_held => {
                self.kbd_active = true;
                self.last_pointer = Some(window.mouse_position());
                self.activate_target(self.selected_target, cx);
                cx.stop_propagation();
                cx.notify();
            }
            _ => {}
        }
    }

    // None denotes refresh, the empty ID denotes the system default.
    fn mic_menu_id(&self, idx: usize) -> Option<String> {
        if idx == 0 {
            Some(String::new())
        } else {
            self.devices.get(idx - 1).map(|d| d.id.clone())
        }
    }

    fn activate_mic_menu_item(&mut self, id: Option<&str>, cx: &mut Context<Self>) {
        if !self.mic_dropdown_open || !self.package_status.installed {
            return;
        }
        self.mic_dropdown_open = false;
        self.mic_menu_kbd_active = false;
        let current_mic = self.settings.effective_desktop_microphone_id().to_owned();
        if id == Some("") {
            if !current_mic.is_empty() {
                self.patch_settings(
                    json!({ "desktopMicrophoneId": "" }),
                    Some("已切换为系统默认麦克风".to_owned()),
                    cx,
                );
            }
        } else if let Some(id) = id {
            if let Some(dev) = self.devices.iter().find(|dev| dev.id == id)
                && current_mic != dev.id
            {
                self.patch_settings(
                    json!({ "desktopMicrophoneId": dev.id }),
                    Some(format!("已切换麦克风：{}", dev.name)),
                    cx,
                );
            }
        } else {
            self.refresh_devices_async(cx);
            cx.emit(VoiceTabEvent::Notice("已刷新麦克风列表。".to_owned()));
        }
        cx.notify();
    }

    fn activate_target(&mut self, target: VoiceTarget, cx: &mut Context<Self>) {
        match target {
            VoiceTarget::LoadRetry => self.load_settings(true, cx),
            VoiceTarget::ResetCorrupt => self.patch_settings(
                json!({ "reset": true }),
                Some("已恢复默认配置".to_owned()),
                cx,
            ),
            VoiceTarget::PackagePrimary => match self.package_status.state {
                VoicePackageStateDto::Uninstalled | VoicePackageStateDto::Error => {
                    self.trigger_install_package(cx);
                }
                VoicePackageStateDto::Downloading => {
                    self.trigger_cancel_package(cx);
                }
                VoicePackageStateDto::Ready => {
                    if self.package_status.update_available {
                        self.trigger_install_package(cx);
                    } else {
                        self.trigger_check_package(cx);
                    }
                }
                VoicePackageStateDto::Checking | VoicePackageStateDto::Verifying => {}
            },
            VoiceTarget::PackageSecondary => {
                self.trigger_remove_package(cx);
            }
            VoiceTarget::Enabled => {
                let next = !self.settings.enabled;
                self.patch_settings(
                    json!({ "enabled": next }),
                    Some("已自动保存".to_owned()),
                    cx,
                );
            }
            VoiceTarget::MicTrigger => {
                self.polish_dropdown_open = false;
                self.polish_menu_kbd_active = false;
                self.mic_dropdown_open = !self.mic_dropdown_open;
                self.mic_menu_kbd_active = self.mic_dropdown_open;
                self.mic_menu_idx = self.current_mic_menu_index();
                if self.mic_dropdown_open && !self.devices_loaded {
                    self.refresh_devices_async(cx);
                }
            }
            VoiceTarget::HotkeyRecord => {
                self.recording_hotkey = !self.recording_hotkey;
            }
            VoiceTarget::HotkeyReset => {
                self.patch_settings(
                    json!({ "hotkey": "RAlt" }),
                    Some("语音快捷键已恢复为右 Alt".to_owned()),
                    cx,
                );
            }
            VoiceTarget::TriggerMode => {
                let next = match self.settings.trigger_mode {
                    VoiceTriggerModeDto::Hold => "toggle",
                    VoiceTriggerModeDto::Toggle => "hold",
                };
                self.patch_settings(
                    json!({ "triggerMode": next }),
                    Some("已自动保存".to_owned()),
                    cx,
                );
            }
            VoiceTarget::AiPolish => {
                let next = !self.settings.ai_polish;
                if !next {
                    self.polish_dropdown_open = false;
                    self.polish_menu_kbd_active = false;
                    self.polish_test_task = None;
                    self.polish_test_error = None;
                }
                self.patch_settings(
                    json!({ "aiPolish": next }),
                    Some("已自动保存".to_owned()),
                    cx,
                );
            }
            VoiceTarget::PolishModelTrigger => {
                if !self.settings.ai_polish {
                    return;
                }
                self.mic_dropdown_open = false;
                self.mic_menu_kbd_active = false;
                self.polish_dropdown_open = !self.polish_dropdown_open;
                self.polish_menu_kbd_active = self.polish_dropdown_open;
                self.polish_menu_idx = self.current_polish_menu_index();
            }
            VoiceTarget::PolishTest => {
                self.trigger_test_polish_connection(cx);
            }
        }
    }

    fn trigger_test_polish_connection(&mut self, cx: &mut Context<Self>) {
        if self.polish_test_task.is_some()
            || self.requests.in_flight
            || !self.package_status.installed
            || !self.settings.ai_polish
        {
            return;
        }
        self.mic_dropdown_open = false;
        self.mic_menu_kbd_active = false;
        self.polish_dropdown_open = false;
        self.polish_menu_kbd_active = false;
        self.polish_test_error = None;
        let selected_model = self.settings.polish_model.clone();
        let client = self.client.clone();
        self.polish_test_task = Some(cx.spawn(async move |weak, cx| {
            let res = client
                .test_voice_polish_connection(Some(selected_model))
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.polish_test_task = None;
                match res {
                    Ok(probe) if probe.ok => {
                        this.polish_test_error = None;
                        let target_label = match (&probe.provider_name, &probe.model_name) {
                            (Some(p), Some(m)) if !p.is_empty() && !m.is_empty() => {
                                format!("{p} · {m}，")
                            }
                            (_, Some(m)) if !m.is_empty() => format!("{m}，"),
                            _ => String::new(),
                        };
                        cx.emit(VoiceTabEvent::Notice(format!(
                            "连接成功（{target_label}{} ms）",
                            probe.latency_ms
                        )));
                    }
                    Ok(probe) => {
                        let msg = if probe.message.trim().is_empty() {
                            "整理模型连接测试失败，请检查模型提供商配置。".to_owned()
                        } else {
                            probe.message
                        };
                        this.polish_test_error = Some(msg.into());
                        this.load_settings(true, cx);
                    }
                    Err(_) => {
                        cx.emit(VoiceTabEvent::ErrorMessage(
                            "无法连接本机语音服务，请重试。".into(),
                        ));
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn current_polish_menu_index(&self) -> usize {
        match &self.settings.polish_model {
            VoicePolishModelDto::Auto => 0,
            VoicePolishModelDto::Explicit { provider, model_id } => self
                .polish_models
                .iter()
                .position(|opt| opt.provider == *provider && opt.model_id == *model_id)
                .map_or(0, |i| i + 1),
        }
    }

    fn auto_polish_parts(&self) -> (String, Option<String>) {
        if let Some(auto) = &self.resolved_auto_polish_model {
            (
                format!("自动（{}）", auto.name),
                Some(auto.provider_name.clone()),
            )
        } else {
            ("自动（暂无可用模型）".to_owned(), None)
        }
    }

    fn current_polish_model_parts(&self) -> (String, Option<String>) {
        match &self.settings.polish_model {
            VoicePolishModelDto::Auto => self.auto_polish_parts(),
            VoicePolishModelDto::Explicit { provider, model_id } => self
                .polish_models
                .iter()
                .find(|opt| opt.provider == *provider && opt.model_id == *model_id)
                .map(|opt| (opt.name.clone(), Some(opt.provider_name.clone())))
                .unwrap_or_else(|| (format!("{model_id}（未配置）"), Some(provider.clone()))),
        }
    }

    fn current_polish_model_aria(&self) -> String {
        let (name, provider) = self.current_polish_model_parts();
        match provider {
            Some(p) => format!("{name} · {p}"),
            None => name,
        }
    }

    fn polish_menu_model_at(&self, idx: usize) -> Option<VoicePolishModelDto> {
        if idx == 0 {
            Some(VoicePolishModelDto::Auto)
        } else {
            self.polish_models
                .get(idx - 1)
                .map(|opt| VoicePolishModelDto::Explicit {
                    provider: opt.provider.clone(),
                    model_id: opt.model_id.clone(),
                })
        }
    }

    fn activate_polish_model(&mut self, target: VoicePolishModelDto, cx: &mut Context<Self>) {
        if !self.polish_dropdown_open || !self.package_status.installed || !self.settings.ai_polish
        {
            return;
        }
        self.polish_dropdown_open = false;
        self.polish_menu_kbd_active = false;
        if self.settings.polish_model != target {
            self.polish_test_task = None;
            self.polish_test_error = None;
            let patch = match target {
                VoicePolishModelDto::Auto => json!({ "polishModel": "auto" }),
                VoicePolishModelDto::Explicit { provider, model_id } => json!({
                    "polishModel": {
                        "provider": provider,
                        "modelId": model_id,
                    }
                }),
            };
            self.patch_settings(patch, Some("已自动保存".to_owned()), cx);
        }
        cx.notify();
    }

    fn current_mic_menu_index(&self) -> usize {
        let cur = self.settings.effective_desktop_microphone_id();
        if cur.is_empty() {
            return 0;
        }
        self.devices
            .iter()
            .position(|d| d.id == cur)
            .map_or(0, |i| i + 1)
    }

    fn current_mic_label(&self) -> String {
        let cur = self.settings.effective_desktop_microphone_id();
        if cur.is_empty() {
            if let Some(def) = self.devices.iter().find(|d| d.is_default) {
                return format!("系统默认（{}）", def.name);
            }
            return "系统默认麦克风".to_owned();
        }
        self.devices
            .iter()
            .find(|d| d.id == cur)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| "已保存的麦克风（未连接）".to_owned())
    }
}

impl Render for VoiceTabView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DesktopThemeGlobal::current(cx);
        let palette = theme.palette;
        let transparency_enabled = theme.transparency_enabled;
        let kbd_style = self.client.snapshot().desktop_settings.keyboard_focus_style;
        let entity = cx.entity();

        self.tracker.clear();
        self.mic_menu_tracker.clear();
        self.polish_menu_tracker.clear();

        let kbd_active = self.kbd_active && self.focus_handle.is_focused(window);
        let installed = self.package_status.installed;

        // ─── Group 1: 离线语音包 ─────────────────────────────────────────
        let (pkg_sub_text, pkg_sub_color) = self.package_header_subtitle(&palette);
        let mut g1_rows = div().w_full().flex().flex_col();

        if let Some(ref err_msg) = self.load_error {
            let e_retry = entity.clone();
            let tr = self.tracker.clone();
            let mut retry_btn = apply_scale(div(), scale::UI_MEDIUM)
                .id("voice-retry-load-btn")
                .test_support()
                .a11y_button("voice-retry-load-btn", "重新读取语音输入设置")
                .h(px(28.0))
                .px(px(12.0))
                .rounded(radius::CONTROL)
                .border_1()
                .border_color(palette.border_strong)
                .bg(palette.bg_surface)
                .text_color(palette.text_primary)
                .flex()
                .items_center()
                .on_prepaint(move |bounds, _, _| tr.set("voice-retry-load-btn", bounds))
                .active(|s| s.bg(palette.bg_active_press))
                .on_click(move |_, _, cx| {
                    e_retry.update(cx, |this, cx| this.load_settings(true, cx));
                })
                .child(cjk_inline_label("重试"));
            if !kbd_active {
                retry_btn = retry_btn.hover(|s| s.bg(palette.bg_item_hover));
            }
            g1_rows = g1_rows.child(render_setting_row(
                "voice-row-load-error",
                "无法读取语音输入配置",
                Some((err_msg.as_ref(), true)),
                false,
                &palette,
                retry_btn,
            ));
        }

        if let Some(ref err_msg) = self.config_error {
            let e_reset = entity.clone();
            let tr = self.tracker.clone();
            let mut btn = apply_scale(div(), scale::UI_MEDIUM)
                .id("voice-reset-corrupt-btn")
                .test_support()
                .a11y_button("voice-reset-corrupt-btn", "恢复默认配置")
                .h(px(28.0))
                .px(px(12.0))
                .rounded(radius::CONTROL)
                .border_1()
                .border_color(palette.border_strong)
                .bg(palette.bg_surface)
                .text_color(palette.text_primary)
                .flex()
                .items_center()
                .on_prepaint(move |bounds, _, _| tr.set("voice-reset-corrupt-btn", bounds))
                .active(|s| s.bg(palette.bg_active_press))
                .on_click(move |_, _, cx| {
                    e_reset.update(cx, |this, cx| {
                        this.patch_settings(
                            json!({ "reset": true }),
                            Some("已恢复默认语音配置".to_owned()),
                            cx,
                        );
                    });
                })
                .child(cjk_inline_label("恢复默认"));
            if !kbd_active {
                btn = btn.hover(|s| s.bg(palette.bg_item_hover));
            }
            g1_rows = g1_rows.child(render_setting_row(
                "voice-row-config-corrupt",
                "配置文件已损坏",
                Some((err_msg.as_str(), true)),
                false,
                &palette,
                btn,
            ));
        }

        g1_rows = g1_rows
            .child(self.render_package_status_row(&palette, kbd_active, &entity, window, cx));
        let g1 = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(space::SM)
            .child(section_heading(
                "离线语音包",
                pkg_sub_text.as_deref().map(|s| (s, pkg_sub_color)),
                &palette,
            ))
            .child(g1_rows);

        // ─── Group 2: 使用方式 ───────────────────────────────────────────
        let mut g2 = div()
            .w_full()
            .pt(px(28.0))
            .flex()
            .flex_col()
            .gap(space::SM)
            .child(section_heading(
                "使用方式",
                (!installed).then_some(("安装语音包后可启用", palette.text_muted)),
                &palette,
            ));

        // Row 1: 启用语音输入
        let e_en = entity.clone();
        let enabled_ctrl = render_switch(
            "voice-enabled",
            "启用语音输入",
            installed && self.settings.enabled,
            installed,
            self.tracker.clone(),
            &palette,
            move |next, _, cx| {
                e_en.update(cx, |this, cx| {
                    this.kbd_active = false;
                    this.patch_settings(
                        json!({ "enabled": next }),
                        Some("已自动保存".to_owned()),
                        cx,
                    );
                });
            },
            window,
            cx,
        );

        // Row 2: 麦克风 + 6-bar 实时音量条
        let mic_ctrl = self.render_mic_control(
            installed,
            kbd_active,
            kbd_style,
            &palette,
            transparency_enabled,
            &entity,
            window,
            cx,
        );

        // Row 3: 触发快捷键
        let hk_ctrl = self.render_hotkey_control(installed, kbd_active, &palette, &entity);

        // Row 4: 触发方式（轻块选项组）
        let e_mode = entity.clone();
        let mode_str = match self.settings.trigger_mode {
            VoiceTriggerModeDto::Hold => "hold",
            VoiceTriggerModeDto::Toggle => "toggle",
        };
        let mode_ctrl = render_trigger_mode_chips(
            "voice-trigger-mode",
            &[("toggle", "点击切换"), ("hold", "按住说话")],
            mode_str,
            installed,
            kbd_active,
            self.tracker.clone(),
            &palette,
            move |val, _, cx| {
                let owned = val.to_owned();
                e_mode.update(cx, |this, cx| {
                    this.kbd_active = false;
                    this.patch_settings(
                        json!({ "triggerMode": owned }),
                        Some("已自动保存".to_owned()),
                        cx,
                    );
                });
            },
            window,
            cx,
        );

        let rows_wrap = div()
            .w_full()
            .flex()
            .flex_col()
            .child(render_setting_row(
                "voice-row-enabled",
                "启用语音输入",
                None,
                !installed,
                &palette,
                enabled_ctrl,
            ))
            .child(render_setting_row(
                "voice-row-mic",
                "麦克风",
                None,
                !installed,
                &palette,
                mic_ctrl,
            ))
            .child(render_setting_row(
                "voice-row-hotkey",
                "触发快捷键",
                None,
                !installed,
                &palette,
                hk_ctrl,
            ))
            .child(render_setting_row(
                "voice-row-trigger-mode",
                "触发方式",
                None,
                !installed,
                &palette,
                mode_ctrl,
            ));

        g2 = g2.child(rows_wrap);

        // ─── Group 3: AI 文本整理 ─────────────────────────────────────────
        let e_ai = entity.clone();
        let ai_polish_ctrl = render_switch(
            "voice-ai-polish",
            "AI 智能整理",
            installed && self.settings.ai_polish,
            installed,
            self.tracker.clone(),
            &palette,
            move |next, _, cx| {
                e_ai.update(cx, |this, cx| {
                    this.kbd_active = false;
                    if !next {
                        this.polish_dropdown_open = false;
                        this.polish_menu_kbd_active = false;
                        this.polish_test_task = None;
                        this.polish_test_error = None;
                    }
                    this.patch_settings(
                        json!({ "aiPolish": next }),
                        Some("已自动保存".to_owned()),
                        cx,
                    );
                });
            },
            window,
            cx,
        );
        let polish_model_interactive = installed && self.settings.ai_polish;
        let polish_model_ctrl = self.render_polish_model_control(
            installed,
            polish_model_interactive,
            kbd_active,
            kbd_style,
            &palette,
            transparency_enabled,
            &entity,
            window,
            cx,
        );
        let mut g3 = div()
            .w_full()
            .pt(px(28.0))
            .flex()
            .flex_col()
            .gap(space::SM)
            .child(section_heading(
                "AI 文本整理",
                (!installed).then_some(("安装语音包后可启用", palette.text_muted)),
                &palette,
            ));
        let g3_rows = div()
            .w_full()
            .flex()
            .flex_col()
            .child(render_setting_row(
                "voice-row-ai-polish",
                "AI 智能整理",
                None,
                !installed,
                &palette,
                ai_polish_ctrl,
            ))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(render_setting_row(
                        "voice-row-polish-model",
                        "整理模型",
                        None,
                        !polish_model_interactive,
                        &palette,
                        polish_model_ctrl,
                    ))
                    .children(self.polish_test_error.clone().map(|err| {
                        apply_scale(div(), scale::CAPTION)
                            .id("voice-polish-test-error")
                            .test_support()
                            .a11y_status("voice-polish-test-error", err.clone())
                            .pt(px(6.0))
                            .text_color(palette.status_danger)
                            .child(err)
                    })),
            );
        g3 = g3.child(g3_rows);

        let active_spec = (kbd_active && !self.has_dropdown()).then(|| {
            KbdDynamicSpec::control(
                self.target_track_key(self.selected_target),
                KbdRailPlacement::LeftOutside,
            )
        });

        div()
            .id("settings-voice-tab")
            .test_support()
            .a11y_region("settings-voice-tab", "语音输入设置")
            .relative()
            .w_full()
            .pt(px(24.0))
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                if (this.kbd_active || this.mic_menu_kbd_active || this.polish_menu_kbd_active)
                    && pointer_moved_past_threshold(&mut this.last_pointer, ev.position)
                {
                    this.kbd_active = false;
                    this.mic_menu_kbd_active = false;
                    this.polish_menu_kbd_active = false;
                    cx.notify();
                }
            }))
            .flex()
            .flex_col()
            .child(g1)
            .child(g2)
            .child(g3)
            .child(render_gliding_dynamic_indicator(
                "settings-voice-kbd-ind",
                kbd_style,
                active_spec,
                self.tracker.clone(),
                &palette,
                window,
                cx,
            ))
    }
}

impl VoiceTabView {
    fn package_header_subtitle(&self, palette: &DesktopPalette) -> (Option<String>, gpui::Hsla) {
        let pkg = &self.package_status;
        match pkg.state {
            VoicePackageStateDto::Uninstalled | VoicePackageStateDto::Error => {
                (Some("约 140 MB".to_owned()), palette.text_muted)
            }
            VoicePackageStateDto::Checking => (Some("检查中…".to_owned()), palette.text_muted),
            VoicePackageStateDto::Downloading | VoicePackageStateDto::Verifying => {
                let ver = pkg
                    .available_version
                    .as_deref()
                    .or(pkg.installed_version.as_deref())
                    .and_then(format_pkg_version)
                    .unwrap_or_else(|| "约 140 MB".to_owned());
                (Some(ver), palette.text_muted)
            }
            VoicePackageStateDto::Ready => {
                let ver = pkg
                    .installed_version
                    .as_deref()
                    .and_then(format_pkg_version);
                let size = pkg
                    .installed_bytes
                    .filter(|&b| b > 0)
                    .map(|b| format!("{:.1} MB", b as f64 / 1_048_576.0));
                let sub = match (ver, size) {
                    (Some(v), Some(s)) => Some(format!("{v} · {s}")),
                    (Some(v), None) => Some(v),
                    (None, Some(s)) => Some(s),
                    (None, None) => None,
                };
                (sub, palette.text_secondary)
            }
        }
    }

    fn render_package_status_row(
        &self,
        palette: &DesktopPalette,
        kbd_active: bool,
        entity: &gpui::Entity<Self>,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let pkg = &self.package_status;
        let state = pkg.state;
        let tr_pri = self.tracker.clone();
        let tr_sec = self.tracker.clone();

        match state {
            VoicePackageStateDto::Uninstalled | VoicePackageStateDto::Error => {
                let is_err = state == VoicePackageStateDto::Error;
                let e_inst = entity.clone();
                let label = if is_err {
                    "重试下载"
                } else {
                    "下载并安装"
                };
                let mut left = div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        apply_scale(div(), scale::UI)
                            .text_color(palette.text_primary)
                            .child(cjk_inline_label("尚未安装语音输入包")),
                    );
                if is_err {
                    let err_desc = if pkg.message.trim().is_empty() {
                        "语音输入包操作失败，请稍后重试。".to_owned()
                    } else {
                        pkg.message.clone()
                    };
                    left = left.child(
                        apply_scale(div(), scale::CAPTION)
                            .text_color(palette.status_danger)
                            .child(SharedString::from(err_desc)),
                    );
                }

                let mut btn = apply_scale(div(), scale::UI_MEDIUM)
                    .id("voice-pkg-primary-btn")
                    .test_support()
                    .a11y_button("voice-pkg-primary-btn", label)
                    .h(height::CONTROL)
                    .px(space::LG)
                    .rounded(radius::CONTROL)
                    .bg(palette.accent_solid)
                    .text_color(palette.text_on_accent)
                    .flex()
                    .items_center()
                    .gap(space::SM)
                    .when(self.package_action_busy, |el| el.opacity(0.6))
                    .on_prepaint(move |bounds, _, _| tr_pri.set("voice-pkg-primary-btn", bounds))
                    .on_click(move |_, _, cx| {
                        e_inst.update(cx, |this, cx| {
                            this.kbd_active = false;
                            this.trigger_install_package(cx);
                        });
                    })
                    .child(
                        Icon::new(IconName::Download)
                            .size(px(16.0))
                            .text_color(palette.text_on_accent),
                    )
                    .child(cjk_inline_label(label));
                if !kbd_active && !self.package_action_busy {
                    btn = btn.hover(|s| s.bg(palette.accent_hover));
                }

                div()
                    .id("voice-row-package")
                    .w_full()
                    .min_h(px(52.0))
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(space::LG)
                    .child(left)
                    .child(div().flex_shrink_0().child(btn))
            }
            VoicePackageStateDto::Checking => div()
                .id("voice-row-package")
                .w_full()
                .min_h(px(52.0))
                .py(px(8.0))
                .border_b_1()
                .border_color(palette.border_subtle)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::LG)
                .child(
                    apply_scale(div(), scale::UI)
                        .min_w_0()
                        .flex_1()
                        .text_color(palette.text_primary)
                        .child(cjk_inline_label("正在检查语音输入包…")),
                )
                .child(
                    apply_scale(div(), scale::UI)
                        .id("voice-pkg-primary-btn")
                        .flex_shrink_0()
                        .text_color(palette.text_muted)
                        .on_prepaint(move |bounds, _, _| {
                            tr_pri.set("voice-pkg-primary-btn", bounds)
                        })
                        .child(cjk_inline_label("检查中…")),
                ),
            VoicePackageStateDto::Downloading | VoicePackageStateDto::Verifying => {
                let is_verifying = state == VoicePackageStateDto::Verifying;
                let ver = pkg
                    .available_version
                    .as_deref()
                    .or(pkg.installed_version.as_deref())
                    .and_then(format_pkg_version);
                let title = if is_verifying {
                    match ver {
                        Some(v) => format!("正在校验语音输入包 {v}"),
                        None => "正在校验语音输入包".to_owned(),
                    }
                } else {
                    match ver {
                        Some(v) => format!("正在下载语音输入包 {v}"),
                        None => "正在下载语音输入包".to_owned(),
                    }
                };
                let detail = if is_verifying {
                    "正在校验签名与完整性…".to_owned()
                } else {
                    match (pkg.downloaded_bytes, pkg.archive_bytes) {
                        (Some(done), Some(total)) if total > 0 => {
                            let pct = ((done as f64 / total as f64) * 100.0).clamp(0.0, 100.0);
                            format!(
                                "{:.0}% · {:.1} / {:.1} MB",
                                pct,
                                done as f64 / 1_048_576.0,
                                total as f64 / 1_048_576.0
                            )
                        }
                        (Some(done), _) if done > 0 => {
                            format!("{:.1} MB", done as f64 / 1_048_576.0)
                        }
                        _ => "准备下载…".to_owned(),
                    }
                };
                let raw_ratio = if is_verifying {
                    1.0_f32
                } else {
                    match (pkg.downloaded_bytes, pkg.archive_bytes) {
                        (Some(done), Some(total)) if total > 0 => {
                            (done as f32 / total as f32).clamp(0.02, 1.0)
                        }
                        _ => 0.18,
                    }
                };
                let anim_ratio = motion::animated_progress_ratio(
                    "voice-pkg-download-bar",
                    raw_ratio,
                    window,
                    cx,
                );
                let bar = div()
                    .w(px(120.0))
                    .h(px(4.0))
                    .rounded(radius::FULL)
                    .bg(palette.bg_track_recess)
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative(anim_ratio))
                            .rounded(radius::FULL)
                            .bg(palette.accent_solid),
                    );
                let right_action = if is_verifying {
                    apply_scale(div(), scale::UI)
                        .id("voice-pkg-primary-btn")
                        .text_color(palette.text_muted)
                        .on_prepaint(move |bounds, _, _| {
                            tr_pri.set("voice-pkg-primary-btn", bounds)
                        })
                        .child(cjk_inline_label("校验中…"))
                        .into_any_element()
                } else {
                    let e_cancel = entity.clone();
                    let mut cancel_btn = apply_scale(div(), scale::UI)
                        .id("voice-pkg-primary-btn")
                        .test_support()
                        .a11y_button("voice-pkg-primary-btn", "取消下载")
                        .h(height::COMPACT)
                        .px(px(10.0))
                        .mr(px(-10.0))
                        .rounded(radius::CONTROL)
                        .text_color(palette.text_secondary)
                        .flex()
                        .items_center()
                        .on_prepaint(move |bounds, _, _| {
                            tr_pri.set("voice-pkg-primary-btn", bounds)
                        })
                        .active(|s| s.bg(palette.bg_active_press))
                        .on_click(move |_, _, cx| {
                            e_cancel.update(cx, |this, cx| {
                                this.kbd_active = false;
                                this.trigger_cancel_package(cx);
                            });
                        })
                        .child(cjk_inline_label("取消"));
                    if !kbd_active {
                        cancel_btn = cancel_btn.hover(|s| {
                            s.bg(palette.bg_item_hover).text_color(palette.text_primary)
                        });
                    }
                    cancel_btn.into_any_element()
                };

                div()
                    .id("voice-row-package")
                    .w_full()
                    .min_h(px(56.0))
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(space::LG)
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .items_end()
                            .gap(space::MD)
                            .child(
                                apply_scale(div(), scale::BODY)
                                    .text_color(palette.text_primary)
                                    .child(SharedString::from(title)),
                            )
                            .child(
                                apply_scale(div(), scale::UI)
                                    .pb(px(1.0))
                                    .min_w_0()
                                    .truncate()
                                    .text_color(palette.text_muted)
                                    .child(SharedString::from(detail)),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(space::LG)
                            .child(bar)
                            .child(right_action),
                    )
            }
            VoicePackageStateDto::Ready => {
                let has_warn = pkg.error_kind.is_some() && !pkg.message.trim().is_empty();
                let dot_color = if has_warn {
                    palette.status_warning
                } else {
                    palette.status_success
                };
                let status_label = if has_warn {
                    pkg.message.clone()
                } else {
                    "已安装并就绪".to_owned()
                };
                let upd_note = (!has_warn && pkg.update_available).then(|| {
                    pkg.available_version
                        .as_deref()
                        .and_then(format_pkg_version)
                        .map(|v| format!("发现新版本 {v}"))
                        .unwrap_or_else(|| "发现新版本".to_owned())
                });

                let e_pri = entity.clone();
                let e_rm = entity.clone();
                let update_avail = pkg.update_available;
                let pri_label = if update_avail {
                    "更新语音包"
                } else {
                    "检查更新"
                };
                let mut pri_btn = apply_scale(
                    div(),
                    if update_avail {
                        scale::UI_MEDIUM
                    } else {
                        scale::UI
                    },
                )
                .id("voice-pkg-primary-btn")
                .test_support()
                .a11y_button("voice-pkg-primary-btn", pri_label)
                .h(height::CONTROL)
                .px(if update_avail { space::LG } else { space::MD })
                .rounded(radius::CONTROL)
                .flex()
                .items_center()
                .when(self.package_action_busy, |el| el.opacity(0.6))
                .on_prepaint(move |bounds, _, _| tr_pri.set("voice-pkg-primary-btn", bounds))
                .on_click(move |_, _, cx| {
                    e_pri.update(cx, |this, cx| {
                        this.kbd_active = false;
                        if update_avail {
                            this.trigger_install_package(cx);
                        } else {
                            this.trigger_check_package(cx);
                        }
                    });
                })
                .child(cjk_inline_label(pri_label));
                if update_avail {
                    pri_btn = pri_btn
                        .bg(palette.accent_solid)
                        .text_color(palette.text_on_accent);
                    if !kbd_active {
                        pri_btn = pri_btn.hover(|s| s.bg(palette.accent_hover));
                    }
                } else {
                    pri_btn = pri_btn
                        .border_1()
                        .border_color(palette.border_strong)
                        .bg(palette.bg_workspace)
                        .text_color(palette.text_primary)
                        .active(|s| s.bg(palette.bg_active_press));
                    if !kbd_active {
                        pri_btn = pri_btn.hover(|s| s.bg(palette.bg_surface));
                    }
                }

                let rm_label = if self.remove_confirm_armed {
                    "确认移除"
                } else {
                    "移除"
                };
                let mut rm_btn = apply_scale(
                    div(),
                    if self.remove_confirm_armed {
                        scale::UI_MEDIUM
                    } else {
                        scale::UI
                    },
                )
                .id("voice-pkg-secondary-btn")
                .test_support()
                .a11y_button("voice-pkg-secondary-btn", rm_label)
                .h(height::COMPACT)
                .px(if self.remove_confirm_armed {
                    px(10.0)
                } else {
                    space::SM
                })
                .when(!self.remove_confirm_armed, |el| el.mr(px(-8.0)))
                .rounded(radius::CONTROL)
                .bg(if self.remove_confirm_armed {
                    palette.status_danger
                } else {
                    gpui::transparent_black()
                })
                .text_color(if self.remove_confirm_armed {
                    palette.text_on_accent
                } else {
                    palette.status_danger
                })
                .flex()
                .items_center()
                .on_prepaint(move |bounds, _, _| tr_sec.set("voice-pkg-secondary-btn", bounds))
                .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    e_rm.update(cx, |this, cx| {
                        this.kbd_active = false;
                        this.trigger_remove_package(cx);
                    });
                })
                .child(cjk_inline_label(rm_label));
                if !kbd_active && !self.remove_confirm_armed {
                    rm_btn = rm_btn.hover(|s| s.bg(palette.status_danger_subtle));
                }

                div()
                    .id("voice-row-package")
                    .w_full()
                    .min_h(px(52.0))
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(space::LG)
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap(space::SM)
                            .child(
                                div()
                                    .w(px(6.0))
                                    .h(px(6.0))
                                    .rounded(radius::FULL)
                                    .flex_shrink_0()
                                    .bg(dot_color),
                            )
                            .child(
                                apply_scale(div(), scale::UI_MEDIUM)
                                    .text_color(if has_warn {
                                        palette.status_warning
                                    } else {
                                        palette.text_primary
                                    })
                                    .child(cjk_inline_label(status_label)),
                            )
                            .children(upd_note.map(|note| {
                                apply_scale(div(), scale::UI)
                                    .text_color(palette.text_muted)
                                    .child(cjk_inline_label(note))
                            })),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(space::MD)
                            .child(pri_btn)
                            .child(rm_btn),
                    )
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_mic_control(
        &self,
        enabled: bool,
        kbd_active: bool,
        kbd_style: KeyboardFocusStyleDto,
        palette: &DesktopPalette,
        transparency_enabled: bool,
        entity: &gpui::Entity<Self>,
        window: &mut Window,
        cx: &mut App,
    ) -> gpui::AnyElement {
        // 6-bar real-time WASAPI level meter (hidden in uninstalled state `BccRG`, green `$status-success` when active)
        let meter_opt = enabled.then(|| {
            const BAR_HEIGHTS: [f32; 6] = [4.0, 8.0, 12.0, 9.0, 6.0, 4.0];
            let active_bars = if self.settings.enabled {
                (self.monitor_level * 6.5).round().clamp(0.0, 6.0) as usize
            } else {
                0
            };
            let mut meter_row = div()
                .id("voice-mic-meter")
                .h(px(16.0))
                .flex()
                .items_center()
                .gap(px(2.0));
            for (i, bar_h) in BAR_HEIGHTS.iter().enumerate() {
                let lit = i < active_bars;
                meter_row =
                    meter_row.child(div().w(px(3.0)).h(px(*bar_h)).rounded(radius::FULL).bg(
                        if lit {
                            palette.status_success
                        } else {
                            palette.bg_track_recess
                        },
                    ));
            }
            meter_row
        });

        let is_open = self.mic_dropdown_open && enabled;
        let pop_p = motion::surface_presence(
            "voice-mic-popover-p",
            is_open,
            motion::POPOVER_OPEN,
            window,
            cx,
        );
        let chev = motion::animated_chevron(
            "voice-mic-chev",
            is_open,
            true,
            px(14.0),
            if enabled {
                palette.text_secondary
            } else {
                palette.text_muted
            },
            window,
            cx,
        );
        let label = if enabled {
            self.current_mic_label()
        } else {
            "系统默认".to_owned()
        };
        let tr = self.tracker.clone();
        let e_toggle = entity.clone();

        let mut trigger = apply_scale(div(), scale::UI)
            .id("voice-mic-trigger")
            .test_support()
            .a11y_button("voice-mic-trigger", format!("麦克风：{label}"))
            .h(height::CONTROL)
            .w(px(224.0))
            .px(space::MD)
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(if is_open {
                palette.border_focus
            } else {
                palette.border_strong
            })
            .bg(palette.bg_workspace)
            .text_color(if enabled {
                palette.text_primary
            } else {
                palette.text_muted
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(space::SM)
            .on_prepaint(move |bounds, _, _| tr.set("voice-mic-trigger", bounds))
            .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                if !enabled {
                    return;
                }
                cx.stop_propagation();
                e_toggle.update(cx, |this, cx| {
                    this.kbd_active = false;
                    this.polish_dropdown_open = false;
                    this.polish_menu_kbd_active = false;
                    this.mic_dropdown_open = !this.mic_dropdown_open;
                    this.mic_menu_kbd_active = false;
                    this.mic_menu_idx = this.current_mic_menu_index();
                    if this.mic_dropdown_open {
                        this.refresh_devices_async(cx);
                    }
                    cx.notify();
                });
            })
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .child(inline_label_aligned(label)),
            )
            .child(chev);
        if enabled && !kbd_active {
            trigger = trigger.hover(|s| s.bg(palette.bg_item_hover));
        }

        let mut dropdown_wrap = div().relative().child(trigger);

        if pop_p > 0.01 {
            let mut scroll_list = div()
                .id("voice-mic-menu-scroll")
                .relative()
                .w_full()
                .max_h(px(254.0))
                .overflow_y_scroll()
                .track_scroll(&self.mic_menu_scroll)
                .flex()
                .flex_col()
                .gap(px(2.0));

            // Item 0: 系统默认麦克风
            let cur_mic = self.settings.effective_desktop_microphone_id();
            let default_selected = cur_mic.is_empty();
            scroll_list = scroll_list.child(self.render_mic_menu_item(
                0,
                "系统默认麦克风".to_owned(),
                default_selected,
                palette,
                entity,
            ));

            for (i, dev) in self.devices.iter().enumerate() {
                let selected = cur_mic == dev.id;
                let suffix = if dev.is_default { "（默认）" } else { "" };
                scroll_list = scroll_list.child(self.render_mic_menu_item(
                    i + 1,
                    format!("{}{}", dev.name, suffix),
                    selected,
                    palette,
                    entity,
                ));
            }

            let refresh_idx = self.devices.len() + 1;
            scroll_list = scroll_list
                .child(
                    div()
                        .my(px(2.0))
                        .h(px(1.0))
                        .w_full()
                        .flex_shrink_0()
                        .bg(palette.border_subtle),
                )
                .child(self.render_mic_menu_item(
                    refresh_idx,
                    "刷新设备列表".to_owned(),
                    false,
                    palette,
                    entity,
                ));

            let menu_spec = (is_open && self.mic_menu_kbd_active).then(|| {
                let clamped = self
                    .mic_menu_idx
                    .min(self.mic_menu_item_count().saturating_sub(1));
                KbdDynamicSpec::control(
                    format!("voice-mic-opt-{clamped}"),
                    KbdRailPlacement::LeftInside,
                )
                .with_radius(6.0)
            });

            let pop_card = render_frosted_surface(
                "voice-mic-menu",
                FrostedGlassSpec::popover(palette).with_opacity(pop_p),
                palette.bg_glass,
                transparency_enabled,
                window.scale_factor(),
            )
            .occlude()
            .w(px(250.0))
            .p(px(4.0))
            .rounded(radius::ROW)
            .border_1()
            .border_color(palette.border_subtle)
            .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(smooth_wheel_scroll(
                &self.mic_menu_scroll,
                &self.mic_menu_smooth_scroll,
                cx.reduce_motion(),
                scroll_list,
            ))
            .child(render_gliding_dynamic_indicator(
                "voice-mic-menu-kbd",
                kbd_style,
                menu_spec,
                self.mic_menu_tracker.clone(),
                palette,
                window,
                cx,
            ));

            let pop_el = motion::apply_popover_motion(
                pop_card,
                pop_p,
                -6.0,
                window.scale_factor(),
                Vec::new(),
            );
            dropdown_wrap = dropdown_wrap.child(
                gpui::deferred(div().absolute().top(px(36.0)).right_0().child(pop_el))
                    .with_priority(20),
            );
        }

        div()
            .flex()
            .items_center()
            .gap(space::MD)
            .children(meter_opt)
            .child(dropdown_wrap)
            .into_any_element()
    }

    fn render_mic_menu_item(
        &self,
        idx: usize,
        label: String,
        selected: bool,
        palette: &DesktopPalette,
        entity: &gpui::Entity<Self>,
    ) -> impl IntoElement {
        let device_id = self.mic_menu_id(idx);
        let item_id = SharedString::from(format!("voice-mic-opt-{idx}"));
        let tr = self.mic_menu_tracker.clone();
        let key = item_id.clone();
        let e = entity.clone();
        let mut row = apply_scale(div(), scale::CAPTION)
            .id(item_id.clone())
            .test_support()
            .a11y_button(item_id, label.clone())
            .h(px(30.0))
            .flex_shrink_0()
            .px(px(7.0))
            .rounded(radius::CONTROL)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .text_color(palette.text_primary)
            .bg(if selected {
                palette.bg_item_active
            } else {
                gpui::transparent_black()
            })
            .on_prepaint(move |bounds, _, _| tr.set(key.clone(), bounds))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                e.update(cx, |this, cx| {
                    this.activate_mic_menu_item(device_id.as_deref(), cx)
                });
            })
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .child(inline_label_aligned(label)),
            )
            .child(
                div()
                    .w(px(14.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(selected.then(|| {
                        Icon::new(IconName::Check)
                            .size(px(13.0))
                            .text_color(palette.accent_ink)
                    })),
            );
        if !self.mic_menu_kbd_active {
            row = row.hover(|s| s.bg(palette.bg_item_hover));
        }
        row
    }

    fn render_hotkey_control(
        &self,
        enabled: bool,
        kbd_active: bool,
        palette: &DesktopPalette,
        entity: &gpui::Entity<Self>,
    ) -> impl IntoElement {
        let recording = self.recording_hotkey;
        let display = if recording {
            "按下快捷键…（Esc 取消）".to_owned()
        } else {
            format_voice_hotkey_label(&self.settings.hotkey)
        };
        let is_custom = !self.settings.hotkey.trim().eq_ignore_ascii_case("RAlt");
        let show_reset = enabled && is_custom && !recording;
        let tr_rec = self.tracker.clone();
        let e_rec = entity.clone();
        let e_change = entity.clone();

        let mut rec_btn = apply_scale(div(), scale::CAPTION_MEDIUM)
            .id("voice-hk-record")
            .test_support()
            .a11y_button(
                "voice-hk-record",
                if recording {
                    "取消快捷键录制"
                } else {
                    "设置语音输入快捷键"
                },
            )
            .h(height::COMPACT)
            .px(space::SM)
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(if recording {
                palette.accent_ink
            } else {
                palette.border_subtle
            })
            .bg(if recording {
                palette.accent_subtle
            } else {
                palette.bg_surface
            })
            .text_color(if recording {
                palette.accent_ink
            } else if enabled {
                palette.text_primary
            } else {
                palette.text_muted
            })
            .flex()
            .items_center()
            .on_prepaint(move |bounds, _, _| tr_rec.set("voice-hk-record", bounds))
            .active(|s| s.bg(palette.bg_active_press))
            .on_click(move |_, w, cx| {
                if !enabled {
                    return;
                }
                e_rec.update(cx, |this, cx| {
                    this.kbd_active = false;
                    this.recording_hotkey = !this.recording_hotkey;
                    if this.recording_hotkey {
                        this.suppress_next_focus_kbd = true;
                        this.focus_handle.focus(w, cx);
                    }
                    cx.notify();
                });
            })
            .child(SharedString::from(display));
        if enabled && !kbd_active {
            rec_btn = rec_btn.hover(|s| {
                s.border_color(palette.border_strong)
                    .bg(palette.bg_item_hover)
            });
        }

        let change_label = if recording { "取消" } else { "更改" };
        let mut change_btn = apply_scale(div(), scale::UI)
            .id("voice-hk-change-btn")
            .test_support()
            .a11y_button("voice-hk-change-btn", change_label)
            .h(height::COMPACT)
            .px(space::SM)
            .when(!show_reset, |el| el.mr(px(-8.0)))
            .rounded(radius::CONTROL)
            .text_color(if recording {
                palette.accent_ink
            } else if enabled {
                palette.text_secondary
            } else {
                palette.text_muted
            })
            .flex()
            .items_center()
            .active(move |s| {
                if enabled {
                    s.bg(palette.bg_active_press)
                } else {
                    s
                }
            })
            .on_click(move |_, w, cx| {
                if !enabled {
                    return;
                }
                e_change.update(cx, |this, cx| {
                    this.kbd_active = false;
                    this.recording_hotkey = !this.recording_hotkey;
                    if this.recording_hotkey {
                        this.suppress_next_focus_kbd = true;
                        this.focus_handle.focus(w, cx);
                    }
                    cx.notify();
                });
            })
            .child(cjk_inline_label(change_label));
        if enabled && !kbd_active {
            change_btn =
                change_btn.hover(|s| s.bg(palette.bg_item_hover).text_color(palette.text_primary));
        }

        let mut row = div()
            .flex()
            .items_center()
            .gap(space::MD)
            .child(rec_btn)
            .child(change_btn);
        if show_reset {
            let tr_rst = self.tracker.clone();
            let e_rst = entity.clone();
            let mut reset_btn = apply_scale(div(), scale::UI)
                .id("voice-hk-reset")
                .test_support()
                .a11y_button("voice-hk-reset", "恢复默认语音快捷键")
                .h(height::COMPACT)
                .px(space::SM)
                .mr(px(-8.0))
                .rounded(radius::CONTROL)
                .text_color(palette.text_secondary)
                .flex()
                .items_center()
                .on_prepaint(move |bounds, _, _| tr_rst.set("voice-hk-reset", bounds))
                .active(|s| s.bg(palette.bg_active_press))
                .on_click(move |_, _, cx| {
                    e_rst.update(cx, |this, cx| {
                        this.kbd_active = false;
                        this.recording_hotkey = false;
                        this.patch_settings(
                            json!({ "hotkey": "RAlt" }),
                            Some("语音快捷键已恢复为右 Alt".to_owned()),
                            cx,
                        );
                    });
                })
                .child(cjk_inline_label("恢复默认"));
            if !kbd_active {
                reset_btn = reset_btn
                    .hover(|s| s.bg(palette.bg_item_hover).text_color(palette.text_primary));
            }
            row = row.child(reset_btn);
        }
        row
    }

    #[allow(clippy::too_many_arguments)]
    fn render_polish_model_control(
        &self,
        installed: bool,
        enabled: bool,
        kbd_active: bool,
        kbd_style: KeyboardFocusStyleDto,
        palette: &DesktopPalette,
        transparency_enabled: bool,
        entity: &gpui::Entity<Self>,
        window: &mut Window,
        cx: &mut App,
    ) -> gpui::AnyElement {
        let is_open = self.polish_dropdown_open && enabled;
        let pop_p = motion::surface_presence(
            "voice-polish-popover-p",
            is_open,
            motion::POPOVER_OPEN,
            window,
            cx,
        );
        let chev = motion::animated_chevron(
            "voice-polish-chev",
            is_open,
            true,
            px(14.0),
            if enabled {
                palette.text_secondary
            } else {
                palette.text_muted
            },
            window,
            cx,
        );
        let (trigger_name, _) = self.current_polish_model_parts();
        let trigger_aria = self.current_polish_model_aria();
        let tr = self.tracker.clone();
        let tr_test = self.tracker.clone();
        let e_toggle = entity.clone();
        let e_test = entity.clone();

        let trigger_width = if installed { px(320.0) } else { px(268.0) };
        let mut trigger = apply_scale(div(), scale::UI)
            .id("voice-polish-model-trigger")
            .test_support()
            .a11y_button(
                "voice-polish-model-trigger",
                format!("整理模型：{trigger_aria}"),
            )
            .h(height::CONTROL)
            .w(trigger_width)
            .px(space::MD)
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(if is_open {
                palette.border_focus
            } else {
                palette.border_strong
            })
            .bg(palette.bg_workspace)
            .text_color(if enabled {
                palette.text_primary
            } else {
                palette.text_muted
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(space::SM)
            .on_prepaint(move |bounds, _, _| tr.set("voice-polish-model-trigger", bounds))
            .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                if !enabled {
                    return;
                }
                cx.stop_propagation();
                e_toggle.update(cx, |this, cx| {
                    this.kbd_active = false;
                    this.mic_dropdown_open = false;
                    this.mic_menu_kbd_active = false;
                    this.polish_dropdown_open = !this.polish_dropdown_open;
                    this.polish_menu_kbd_active = false;
                    this.polish_menu_idx = this.current_polish_menu_index();
                    cx.notify();
                });
            })
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .child(inline_label_aligned(trigger_name)),
            )
            .child(
                div()
                    .w(px(14.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(chev),
            );
        if enabled && !kbd_active {
            trigger = trigger.hover(|s| s.bg(palette.bg_item_hover));
        }

        let mut dropdown_wrap = div().relative().child(trigger);

        if pop_p > 0.01 {
            let mut scroll_list = div()
                .id("voice-polish-model-menu-scroll")
                .relative()
                .w_full()
                .max_h(px(269.0))
                .overflow_y_scroll()
                .track_scroll(&self.polish_menu_scroll)
                .flex()
                .flex_col()
                .gap(px(2.0));

            let auto_selected = self.settings.polish_model == VoicePolishModelDto::Auto;
            let (auto_name, auto_prov) = self.auto_polish_parts();
            scroll_list = scroll_list.child(self.render_polish_menu_item(
                0,
                VoicePolishModelDto::Auto,
                auto_name,
                auto_prov,
                auto_selected,
                palette,
                entity,
            ));

            if self.polish_models.is_empty() {
                scroll_list = scroll_list.child(
                    apply_scale(div(), scale::CAPTION)
                        .px(px(7.0))
                        .py(px(6.0))
                        .text_color(palette.text_muted)
                        .child(cjk_inline_label("暂未配置可用模型提供商")),
                );
            } else {
                scroll_list = scroll_list.child(
                    div()
                        .my(px(2.0))
                        .h(px(1.0))
                        .w_full()
                        .flex_shrink_0()
                        .bg(palette.border_subtle),
                );
                for (i, opt) in self.polish_models.iter().enumerate() {
                    let target = VoicePolishModelDto::Explicit {
                        provider: opt.provider.clone(),
                        model_id: opt.model_id.clone(),
                    };
                    let selected = self.settings.polish_model == target;
                    scroll_list = scroll_list.child(self.render_polish_menu_item(
                        i + 1,
                        target,
                        opt.name.clone(),
                        Some(opt.provider_name.clone()),
                        selected,
                        palette,
                        entity,
                    ));
                }
            }

            let menu_spec = (is_open && self.polish_menu_kbd_active).then(|| {
                let clamped = self
                    .polish_menu_idx
                    .min(self.polish_menu_item_count().saturating_sub(1));
                KbdDynamicSpec::control(
                    format!("voice-polish-opt-{clamped}"),
                    KbdRailPlacement::LeftInside,
                )
                .with_radius(6.0)
            });

            let pop_card = render_frosted_surface(
                "voice-polish-model-menu",
                FrostedGlassSpec::popover(palette).with_opacity(pop_p),
                palette.bg_glass,
                transparency_enabled,
                window.scale_factor(),
            )
            .occlude()
            .w(px(320.0))
            .p(px(4.0))
            .rounded(radius::ROW)
            .border_1()
            .border_color(palette.border_subtle)
            .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(smooth_wheel_scroll(
                &self.polish_menu_scroll,
                &self.polish_menu_smooth_scroll,
                cx.reduce_motion(),
                scroll_list,
            ))
            .child(render_gliding_dynamic_indicator(
                "voice-polish-menu-kbd",
                kbd_style,
                menu_spec,
                self.polish_menu_tracker.clone(),
                palette,
                window,
                cx,
            ));

            let pop_el = motion::apply_popover_motion(
                pop_card,
                pop_p,
                -6.0,
                window.scale_factor(),
                Vec::new(),
            );
            dropdown_wrap = dropdown_wrap.child(
                gpui::deferred(div().absolute().top(px(36.0)).left_0().child(pop_el))
                    .with_priority(20),
            );
        }

        let test_btn_opt = enabled.then(|| {
            let testing = self.polish_test_task.is_some();
            let test_label = if testing {
                "测试中…"
            } else {
                "测试连接"
            };
            let test_interactive = !testing && !self.requests.in_flight;
            let mut test_btn = apply_scale(div(), scale::UI)
                .id("voice-polish-test-btn")
                .test_support()
                .a11y_button("voice-polish-test-btn", test_label)
                .h(height::CONTROL)
                .px(space::MD)
                .rounded(radius::CONTROL)
                .border_1()
                .border_color(palette.border_strong)
                .bg(palette.bg_workspace)
                .text_color(if testing {
                    palette.text_muted
                } else {
                    palette.text_primary
                })
                .flex()
                .items_center()
                .flex_shrink_0()
                .when(testing, |el| el.opacity(0.65))
                .on_prepaint(move |bounds, _, _| tr_test.set("voice-polish-test-btn", bounds))
                .active(|s| s.bg(palette.bg_active_press))
                .on_click(move |_, _, cx| {
                    if !test_interactive {
                        return;
                    }
                    cx.stop_propagation();
                    e_test.update(cx, |this, cx| {
                        this.kbd_active = false;
                        this.trigger_test_polish_connection(cx);
                    });
                })
                .child(cjk_inline_label(test_label));
            if test_interactive && !kbd_active {
                test_btn = test_btn.hover(|s| s.bg(palette.bg_surface));
            }
            test_btn
        });

        div()
            .flex()
            .items_center()
            .gap(space::SM)
            .child(dropdown_wrap)
            .children(test_btn_opt)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_polish_menu_item(
        &self,
        idx: usize,
        target: VoicePolishModelDto,
        name: String,
        provider_name: Option<String>,
        selected: bool,
        palette: &DesktopPalette,
        entity: &gpui::Entity<Self>,
    ) -> impl IntoElement {
        let item_id = SharedString::from(format!("voice-polish-opt-{idx}"));
        let aria_label = match &provider_name {
            Some(p) => format!("{name} · {p}"),
            None => name.clone(),
        };
        let tr = self.polish_menu_tracker.clone();
        let key = item_id.clone();
        let e = entity.clone();
        let mut row = apply_scale(div(), scale::CAPTION)
            .id(item_id.clone())
            .test_support()
            .a11y_button(item_id, aria_label)
            .h(px(30.0))
            .flex_shrink_0()
            .px(px(7.0))
            .rounded(radius::CONTROL)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .text_color(palette.text_primary)
            .bg(if selected {
                palette.bg_item_active
            } else {
                gpui::transparent_black()
            })
            .on_prepaint(move |bounds, _, _| tr.set(key.clone(), bounds))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let chosen = target.clone();
                e.update(cx, |this, cx| {
                    this.activate_polish_model(chosen, cx);
                });
            })
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .child(inline_label_aligned(name)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .children(provider_name.map(|prov| {
                        apply_scale(div(), scale::CAPTION)
                            .text_color(palette.text_muted)
                            .child(inline_label_aligned(prov))
                    }))
                    .child(
                        div()
                            .w(px(14.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .children(selected.then(|| {
                                Icon::new(IconName::Check)
                                    .size(px(13.0))
                                    .text_color(palette.accent_ink)
                            })),
                    ),
            );
        if !self.polish_menu_kbd_active {
            row = row.hover(|s| s.bg(palette.bg_item_hover));
        }
        row
    }
}

fn format_pkg_version(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('v') || trimmed.starts_with('V') {
        Some(trimmed.to_owned())
    } else {
        Some(format!("v{trimmed}"))
    }
}

fn contains_cjk(text: &str) -> bool {
    text.chars()
        .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c) || ('\u{3000}'..='\u{303F}').contains(&c))
}

fn inline_label_aligned(text: String) -> gpui::AnyElement {
    if contains_cjk(&text) {
        cjk_inline_label(text).into_any_element()
    } else {
        SharedString::from(text).into_any_element()
    }
}

fn section_heading(
    title: &'static str,
    subtitle: Option<(&str, gpui::Hsla)>,
    palette: &DesktopPalette,
) -> impl IntoElement {
    div()
        .w_full()
        .h(px(28.0))
        .flex()
        .items_end()
        .gap(space::SM)
        .child(
            apply_scale(div(), scale::BODY_SEMIBOLD)
                .text_color(palette.text_primary)
                .child(cjk_inline_label(title)),
        )
        .children(subtitle.map(|(sub, color)| {
            apply_scale(div(), scale::UI)
                .pb(px(1.0))
                .text_color(color)
                .child(cjk_inline_label(sub.to_owned()))
        }))
}

fn render_setting_row(
    id: &'static str,
    label: &'static str,
    subtitle: Option<(&str, bool)>,
    muted: bool,
    palette: &DesktopPalette,
    control: impl IntoElement,
) -> impl IntoElement {
    let mut left = div()
        .min_w_0()
        .flex_1()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            apply_scale(div(), scale::UI)
                .text_color(if muted {
                    palette.text_muted
                } else {
                    palette.text_primary
                })
                .child(cjk_inline_label(label)),
        );
    if let Some((sub, is_err)) = subtitle {
        left = left.child(
            apply_scale(div(), scale::CAPTION)
                .text_color(if is_err {
                    palette.status_danger
                } else {
                    palette.text_muted
                })
                .child(SharedString::from(sub.to_owned())),
        );
    }

    div()
        .id(id)
        .w_full()
        .min_h(px(52.0))
        .py(px(10.0))
        .border_b_1()
        .border_color(palette.border_subtle)
        .flex()
        .items_center()
        .justify_between()
        .gap(space::LG)
        .child(left)
        .child(div().flex_shrink_0().child(control))
}

#[allow(clippy::too_many_arguments)]
fn render_switch(
    id: &'static str,
    a11y_label: &'static str,
    checked: bool,
    interactive: bool,
    tracker: KbdDynamicBoundsTracker,
    palette: &DesktopPalette,
    on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> gpui::AnyElement {
    let t = motion::animated_state_progress(format!("switch-{id}"), checked, window, cx);
    let knob_x = motion::snap_device_px(t * 16.0, window.scale_factor());
    let track_bg = motion::lerp_hsla(palette.bg_track_recess, palette.accent_solid, t);

    div()
        .id(id)
        .test_support()
        .a11y_toggle_button(id, a11y_label, checked)
        .w(px(36.0))
        .h(px(20.0))
        .p(px(2.0))
        .rounded(radius::FULL)
        .bg(track_bg)
        .flex()
        .items_center()
        .on_prepaint(move |bounds, _, _| {
            tracker.set(id, bounds);
        })
        .on_click(move |_, w, cx| {
            if interactive {
                on_toggle(!checked, w, cx);
            }
        })
        .child(
            div()
                .relative()
                .left(px(knob_x))
                .w(px(16.0))
                .h(px(16.0))
                .rounded(radius::FULL)
                .bg(palette.bg_elevated)
                .shadow(palette.craft_lift_shadows()),
        )
        .into_any_element()
}

/// Frameless light-chip option group (`e0ZoH` / `WqGVV`, `28px` height, `4px` gap, gliding active chip).
#[allow(clippy::too_many_arguments)]
fn render_trigger_mode_chips(
    prefix: &'static str,
    options: &[(&str, &str)],
    current: &str,
    interactive: bool,
    kbd_active: bool,
    tracker: KbdDynamicBoundsTracker,
    palette: &DesktopPalette,
    on_select: impl Fn(&str, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> gpui::AnyElement {
    let on_select = Rc::new(on_select);
    let selected_idx = options.iter().position(|(v, _)| *v == current).unwrap_or(0);
    let cache = window.use_keyed_state(
        SharedString::from(format!("chip-bounds-{prefix}")),
        cx,
        |_, _| {
            Rc::new(RefCell::new(SegBoundsCache {
                container_left: 0.0,
                items: vec![(0.0, 0.0); options.len()],
            }))
        },
    );
    let cache_rc = cache.read(cx).clone();
    let snap = cache_rc.borrow().clone();
    let (raw_left, raw_w) = snap.items.get(selected_idx).copied().unwrap_or((0.0, 0.0));
    let has_measured = raw_w > 1.0;

    let thumb_x = if has_measured {
        motion::snap_device_px(
            transition(
                SharedString::from(format!("chip-thumb-x-{prefix}")),
                (raw_left - snap.container_left).max(0.0),
                Transition::new(motion::NORMAL).ease(motion::ease_in_out()),
                window,
                cx,
            ),
            window.scale_factor(),
        )
    } else {
        0.0
    };
    let thumb_w = if has_measured {
        motion::snap_device_px(
            transition(
                SharedString::from(format!("chip-thumb-w-{prefix}")),
                raw_w,
                Transition::new(motion::NORMAL).ease(motion::ease_in_out()),
                window,
                cx,
            ),
            window.scale_factor(),
        )
    } else {
        0.0
    };

    let cache_container = Rc::clone(&cache_rc);
    let mut group = div()
        .id(SharedString::from(format!("chip-group-{prefix}")))
        .relative()
        .flex()
        .items_center()
        .gap(space::XS)
        .on_prepaint(move |bounds: Bounds<Pixels>, window, _| {
            let left = f32::from(bounds.origin.x);
            let mut c = cache_container.borrow_mut();
            if (c.container_left - left).abs() > 0.5 {
                c.container_left = left;
                window.refresh();
            }
        });

    if has_measured && thumb_w > 1.0 {
        group = group.child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(thumb_x))
                .w(px(thumb_w))
                .rounded(radius::CONTROL)
                .bg(palette.bg_surface)
                .border_1()
                .border_color(palette.border_subtle),
        );
    }

    for (idx, &(val, label)) in options.iter().enumerate() {
        let selected = idx == selected_idx;
        let cb = Rc::clone(&on_select);
        let val_owned = val.to_owned();
        let btn_id = SharedString::from(format!("{prefix}-{val}"));
        let label_owned = label.to_owned();
        let cache_item = Rc::clone(&cache_rc);
        let tr_item = tracker.clone();
        let key_item = btn_id.clone();
        let fg = if !interactive {
            palette.text_muted
        } else if selected {
            palette.text_primary
        } else {
            palette.text_secondary
        };
        let mut btn = apply_scale(
            div(),
            if selected {
                scale::UI_MEDIUM
            } else {
                scale::UI
            },
        )
        .id(btn_id.clone())
        .test_support()
        .a11y_tab(btn_id, label_owned, selected)
        .relative()
        .h(height::COMPACT)
        .px(px(10.0))
        .rounded(radius::CONTROL)
        .border_1()
        .border_color(if selected && !has_measured {
            palette.border_subtle
        } else {
            gpui::transparent_black()
        })
        .bg(if selected && !has_measured {
            palette.bg_surface
        } else {
            gpui::transparent_black()
        })
        .text_color(fg)
        .flex()
        .items_center()
        .on_prepaint(move |bounds: Bounds<Pixels>, window, _| {
            tr_item.set(key_item.clone(), bounds);
            let left = f32::from(bounds.origin.x);
            let width = f32::from(bounds.size.width);
            let mut c = cache_item.borrow_mut();
            let changed = c
                .items
                .get(idx)
                .is_none_or(|&(l, w)| (l - left).abs() > 0.5 || (w - width).abs() > 0.5);
            if changed {
                if idx >= c.items.len() {
                    c.items.resize(idx + 1, (0.0, 0.0));
                }
                c.items[idx] = (left, width);
                window.refresh();
            }
        })
        .on_click(move |_, w, cx| {
            if interactive && !selected {
                cb(&val_owned, w, cx);
            }
        })
        .active(move |s| {
            if interactive && !selected {
                s.bg(palette.bg_active_press)
            } else {
                s
            }
        })
        .child(cjk_inline_label(label));
        if interactive && !kbd_active && !selected {
            btn = btn.hover(move |s| s.bg(palette.bg_item_hover).text_color(palette.text_primary));
        }
        group = group.child(btn);
    }
    group.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loading_new_revision_waits_for_the_current_request() {
        let mut requests = VoiceSettingsRequests::default();
        assert!(requests.start_load(1, false));
        assert!(!requests.start_load(2, false));
        requests.finish();
        assert!(requests.start_load(2, false));
        requests.finish();
        assert!(!requests.start_load(2, false));
        assert!(requests.start_load(2, true));
        assert!(!requests.start_load(2, true));
        assert!(!requests.start_load(2, true));
        requests.finish();
        assert!(requests.start_load(2, false));
        requests.finish();
        assert!(!requests.start_load(2, false));
    }

    #[gpui::test]
    fn device_refresh_and_package_loss_keep_input_targets_valid(cx: &mut gpui::TestAppContext) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = ClientHandle::for_snapshot_test(rt.handle(), Default::default());
        cx.update(gpui_kit::init);
        let win = cx.open_window(gpui::size(px(900.0), px(720.0)), move |window, cx| {
            VoiceTabView::new(client, ScrollHandle::new(), window, cx)
        });
        win.update(cx, |tab, _, cx| {
            let dev = |id: &str| AudioInputDevice {
                id: id.into(),
                name: id.into(),
                is_default: false,
            };
            tab.package_status.installed = true;
            tab.set_devices(vec![dev("a"), dev("b")]);
            tab.mic_dropdown_open = true;
            tab.mic_menu_kbd_active = true;
            tab.mic_menu_idx = 1;
            tab.set_devices(vec![dev("b"), dev("a")]);
            assert_eq!(tab.mic_menu_idx, 2);
            tab.set_devices(vec![dev("b")]);
            assert!(!tab.has_dropdown());
            tab.mic_dropdown_open = true;
            tab.selected_target = VoiceTarget::Enabled;
            tab.recording_hotkey = true;
            tab.active_on_screen = true;
            tab.removing_package = true;
            assert!(!tab.should_run_mic_monitor());
            tab.removing_package = false;
            assert!(tab.should_run_mic_monitor());
            tab.trigger_test_polish_connection(cx);
            assert!(tab.polish_test_task.is_some());
            tab.monitor_level = 0.75;
            tab.client.update_voice_package_snapshot(Default::default());
            tab.sync_package(cx);
            assert!(tab.polish_test_task.is_none());
            assert_eq!(tab.monitor_level, 0.0);
            assert!(!tab.has_dropdown() && !tab.recording_hotkey);
            assert_eq!(tab.selected_target, VoiceTarget::PackagePrimary);
        })
        .unwrap();
    }
}
