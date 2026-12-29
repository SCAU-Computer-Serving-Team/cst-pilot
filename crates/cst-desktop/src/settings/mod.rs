pub mod capture_section;
pub mod capture_tab;
pub mod general_tab;
pub mod preferences_tab;
pub mod providers_tab;
pub mod shortcuts_tab;
pub mod tools_tab;
pub mod update_dialog;
pub mod voice_tab;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use cst_client::{
    AutoNamingEffectiveModelDto, AutoNamingModelRefDto, AutoNamingSettingsDto, ClientHandle,
    ClientSnapshot, DefaultViewDto, DesktopSettingsPatchDto, KeyboardFocusStyleDto, ModelChoiceDto,
    ThemeModeDto, UpdateChannelDto, UpdatePhaseDto,
};
use gpui::{FocusHandle, KeyDownEvent, MouseMoveEvent, Pixels, Point, ScrollHandle, point};
use gpui_kit::assets::IconName;
use gpui_kit::base::motion::{Transition, transition};
use gpui_kit::component::input::Escape;
use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Subscription, TestSupportExt, Window,
    div, px,
};

use crate::accessibility::A11yElementExt as _;
use crate::settings::capture_tab::{CaptureTabEvent, CaptureTabView};
use crate::settings::general_tab::{
    AutoNamingControlProps, GeneralControlRow, GeneralTabKbdProps, general_focusable_rows,
    general_row_track_key, is_update_channel_actionable, is_update_row_actionable,
    render_general_tab,
};
use crate::settings::preferences_tab::{PreferencesTabEvent, PreferencesTabView};
use crate::settings::providers_tab::{ProvidersTabEvent, ProvidersTabView};
use crate::settings::shortcuts_tab::{
    ShortcutsCaptureProps, ShortcutsTarget, render_shortcuts_tab, shortcuts_targets,
};
use crate::settings::tools_tab::{ToolsTabEvent, ToolsTabView};
use crate::settings::voice_tab::{VoiceTabEvent, VoiceTabView};
use crate::theme::kbd_focus::{
    DialogNavStep, KbdDynamicBoundsTracker, pointer_moved_past_threshold, resolve_dialog_nav_key,
    scroll_dynamic_target_into_view, scroll_step_y,
};
use crate::theme::smooth_scroll::{SmoothWheelController, smooth_wheel_scroll};
use crate::theme::{
    DesktopThemeGlobal, apply_scale, cjk_inline_label, height, layout, motion,
    render_subpage_header_xwjof, scale, space,
};

pub(crate) fn activates_button(event: &gpui::KeyDownEvent) -> bool {
    !event.is_held
        && event.keystroke.modifiers == gpui::Modifiers::default()
        && matches!(event.keystroke.key.as_str(), "enter" | "space")
}

pub(super) fn keystroke_to_hotkey_spec(ks: &gpui::Keystroke) -> Option<String> {
    if ks.modifiers.platform {
        return None;
    }
    let raw = ks.key.as_str().to_ascii_lowercase();
    if matches!(
        raw.as_str(),
        "control" | "shift" | "alt" | "platform" | "meta" | "super" | "win" | "capslock"
    ) {
        return None;
    }

    let (main_key, allows_bare) = if let Some(rest) = raw.strip_prefix('f')
        && let Ok(num) = rest.parse::<u32>()
        && (1..=24).contains(&num)
    {
        (format!("F{num}"), true)
    } else if raw.len() == 1 {
        let ch = raw.as_bytes()[0].to_ascii_uppercase();
        if ch.is_ascii_uppercase() || ch.is_ascii_digit() {
            ((ch as char).to_string(), false)
        } else {
            return None;
        }
    } else {
        match raw.as_str() {
            "printscreen" | "snapshot" | "prtsc" => ("PrtSc".to_owned(), true),
            "pause" => ("Pause".to_owned(), true),
            "insert" => ("Insert".to_owned(), false),
            "delete" => ("Delete".to_owned(), false),
            "home" => ("Home".to_owned(), false),
            "end" => ("End".to_owned(), false),
            "pageup" => ("PageUp".to_owned(), false),
            "pagedown" => ("PageDown".to_owned(), false),
            "space" => ("Space".to_owned(), false),
            "scrolllock" => ("ScrollLock".to_owned(), true),
            _ => return None,
        }
    };

    let has_mod = ks.modifiers.control || ks.modifiers.alt || ks.modifiers.shift;
    if !allows_bare && !has_mod {
        return None;
    }

    let mut parts = Vec::with_capacity(4);
    if ks.modifiers.control {
        parts.push("Ctrl");
    }
    if ks.modifiers.alt {
        parts.push("Alt");
    }
    if ks.modifiers.shift {
        parts.push("Shift");
    }
    parts.push(&main_key);
    let spec = parts.join("+");
    cst_capture::HotkeySpec::parse(&spec).ok()?;
    Some(spec)
}

#[cfg(test)]
#[test]
fn capture_hotkey_recording_rejects_windows_modifier() {
    for (key, expected) in [("f12", "F12"), ("ctrl-f12", "Ctrl+F12")] {
        let mut stroke = gpui::Keystroke::parse(key).unwrap();
        assert_eq!(keystroke_to_hotkey_spec(&stroke).as_deref(), Some(expected));
        stroke.modifiers.platform = true;
        assert_eq!(keystroke_to_hotkey_spec(&stroke), None);
    }
}

pub(crate) fn move_picker_cursor(
    event: &gpui::KeyDownEvent,
    index: &mut usize,
    count: usize,
    scroll: &gpui::ScrollHandle,
) -> bool {
    if count == 0 || event.keystroke.modifiers != gpui::Modifiers::default() {
        return false;
    }
    let last = count - 1;
    *index = match event.keystroke.key.as_str() {
        "up" => (*index).min(last).saturating_sub(1),
        "down" => (*index + 1).min(last),
        "home" => 0,
        "end" => last,
        _ => return false,
    };
    scroll.scroll_to_item(*index);
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsCategory {
    #[default]
    General,
    Providers,
    Preferences,
    Tools,
    Capture,
    Voice,
    Shortcuts,
}

impl SettingsCategory {
    pub const ALL: [Self; 7] = [
        Self::General,
        Self::Providers,
        Self::Preferences,
        Self::Tools,
        Self::Capture,
        Self::Voice,
        Self::Shortcuts,
    ];

    pub fn index(self) -> usize {
        match self {
            Self::General => 0,
            Self::Providers => 1,
            Self::Preferences => 2,
            Self::Tools => 3,
            Self::Capture => 4,
            Self::Voice => 5,
            Self::Shortcuts => 6,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::General => "常规",
            Self::Providers => "提供商",
            Self::Preferences => "模型偏好",
            Self::Tools => "工具配置",
            Self::Capture => "截图设置",
            Self::Voice => "语音输入",
            Self::Shortcuts => "快捷键",
        }
    }

    pub fn a11y_id(self) -> &'static str {
        match self {
            Self::General => "settings-tab-general",
            Self::Providers => "settings-tab-providers",
            Self::Preferences => "settings-tab-preferences",
            Self::Tools => "settings-tab-tools",
            Self::Capture => "settings-tab-capture",
            Self::Voice => "settings-tab-voice",
            Self::Shortcuts => "settings-tab-shortcuts",
        }
    }
}

#[derive(Debug, Clone)]
pub enum SettingsViewEvent {
    NavigateBack,
    ThemeChanged(ThemeModeDto),
    OpenUpdateDialog,
    CancelUpdate,
    OpenLoginOrAccount { signed_in: bool },
    CredentialsSaved,
    Notice(String),
    ErrorMessage(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogsOpenOutcome {
    OpenedExplorer(std::path::PathBuf),
    FallbackCopyPath(std::path::PathBuf),
}

pub type LogsDirectoryOpenerFn =
    std::sync::Arc<dyn Fn(&std::path::Path) -> Result<LogsOpenOutcome, String> + Send + Sync>;

/// Resolves the runtime logs directory to open:
/// - If today's `YYYY-MM-DD` subdirectory already exists on disk (and is not a reparse point), returns it.
/// - Otherwise creates `data/logs/` (verified via `cst_os::Storage`) without creating an empty date subdirectory.
pub fn resolve_logs_open_target(layout: &cst_os::KitLayout) -> Result<std::path::PathBuf, String> {
    cst_log::resolve_logs_open_target(layout)
}

#[cfg(windows)]
fn can_launch_interactive_shell_explorer() -> bool {
    if std::env::var("CST_FORCE_ELEVATED_LOG_FALLBACK").as_deref() == Ok("1") {
        return false;
    }
    if cst_os::probe_public_os_environment().is_windows_pe == Some(true) {
        return false;
    }
    let Ok(cur_tok) = cst_os::current_process_token_info() else {
        return false;
    };
    if cur_tok.elevated {
        // Never spawn `explorer.exe` directly under an elevated administrator token (`P2-02`).
        return false;
    }
    use windows::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};
    // SAFETY: GetShellWindow takes no inputs and returns a borrowed window handle.
    let shell_hwnd = unsafe { GetShellWindow() };
    if shell_hwnd.0.is_null() {
        return false;
    }
    let mut shell_pid: u32 = 0;
    // SAFETY: The shell HWND was checked for null and the PID slot is writable.
    unsafe {
        let _ = GetWindowThreadProcessId(shell_hwnd, Some(&mut shell_pid));
    }
    if shell_pid == 0 {
        return false;
    }
    match cst_os::query_process_token_info(shell_pid) {
        Ok(Some(shell_tok)) => {
            shell_tok.session_id == cur_tok.session_id && shell_tok.user_sid == cur_tok.user_sid
        }
        _ => !cur_tok.elevated,
    }
}

pub fn default_logs_directory_opener() -> LogsDirectoryOpenerFn {
    std::sync::Arc::new(|target: &std::path::Path| {
        #[cfg(windows)]
        {
            if !can_launch_interactive_shell_explorer() {
                return Ok(LogsOpenOutcome::FallbackCopyPath(target.to_path_buf()));
            }
            let explorer = cst_os::windows_directory()?.join("explorer.exe");
            match std::process::Command::new(explorer).arg(target).spawn() {
                Ok(_) => Ok(LogsOpenOutcome::OpenedExplorer(target.to_path_buf())),
                Err(_) => Ok(LogsOpenOutcome::FallbackCopyPath(target.to_path_buf())),
            }
        }
        #[cfg(not(windows))]
        {
            Ok(LogsOpenOutcome::FallbackCopyPath(target.to_path_buf()))
        }
    })
}

/// 5-Tab Settings View (`cst-pilot-desktop.pen` 「03 · 设置」 master `VPWAF`):
/// Top full-width `44px` `xWJOf` subpage header + `816px` center column with `40px` tabbar (`2px` `$accent-solid` indicator at `bottom: -1px`).
pub struct SettingsView {
    client: ClientHandle,
    category: SettingsCategory,
    page_slide: motion::PageSlide,
    body_scroll: ScrollHandle,
    body_smooth_scroll: SmoothWheelController,
    tab_rects: Rc<[Cell<(f32, f32)>; 7]>,
    tab_bar_focus: FocusHandle,
    tab_kbd_active: bool,
    suppress_focus_kbd_for: Option<FocusHandle>,
    tab_last_pointer: Option<Point<Pixels>>,
    general_focus: FocusHandle,
    general_row_idx: usize,
    general_kbd_active: bool,
    general_last_pointer: Option<Point<Pixels>>,
    general_tracker: KbdDynamicBoundsTracker,
    logs_fallback_path: Option<String>,
    logs_opener: LogsDirectoryOpenerFn,
    logs_layout_override: Option<cst_os::KitLayout>,
    shortcuts_focus: FocusHandle,
    shortcuts_kbd_active: bool,
    shortcuts_idx: usize,
    shortcuts_last_pointer: Option<Point<Pixels>>,
    shortcuts_tracker: KbdDynamicBoundsTracker,
    recording_hotkey: Option<&'static str>,
    providers_tab: Entity<ProvidersTabView>,
    preferences_tab: Entity<PreferencesTabView>,
    tools_tab: Entity<ToolsTabView>,
    capture_tab: Entity<CaptureTabView>,
    voice_tab: Entity<VoiceTabView>,
    optimistic_theme: Option<ThemeModeDto>,
    optimistic_keyboard_style: Option<KeyboardFocusStyleDto>,
    keyboard_style_saving: bool,
    pending_keyboard_style: Option<KeyboardFocusStyleDto>,
    optimistic_default_view: Option<DefaultViewDto>,
    default_view_saving: bool,
    pending_default_view: Option<DefaultViewDto>,
    auto_naming_settings: AutoNamingSettingsDto,
    auto_naming_loaded: bool,
    auto_naming_load_error: Option<String>,
    auto_naming_loaded_rev: Option<u64>,
    auto_naming_models_ptr: usize,
    auto_naming_loading: bool,
    auto_naming_dirty: bool,
    auto_naming_saving: bool,
    optimistic_auto_naming: Option<Option<AutoNamingModelRefDto>>,
    pending_auto_naming: Option<Option<AutoNamingModelRefDto>>,
    auto_naming_dropdown_open: bool,
    auto_naming_menu_idx: usize,
    auto_naming_menu_kbd_active: bool,
    auto_naming_menu_last_pointer: Option<Point<Pixels>>,
    auto_naming_menu_tracker: KbdDynamicBoundsTracker,
    auto_naming_menu_scroll: ScrollHandle,
    auto_naming_menu_smooth_scroll: SmoothWheelController,
    optimistic_update_channel: Option<UpdateChannelDto>,
    update_channel_saving: bool,
    pending_update_channel: Option<UpdateChannelDto>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SettingsViewEvent> for SettingsView {}

impl SettingsView {
    pub fn new(client: ClientHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let body_scroll = ScrollHandle::new();
        let providers_tab =
            cx.new(|cx| ProvidersTabView::new(client.clone(), body_scroll.clone(), window, cx));
        let preferences_tab =
            cx.new(|cx| PreferencesTabView::new(client.clone(), body_scroll.clone(), window, cx));
        let tools_tab =
            cx.new(|cx| ToolsTabView::new(client.clone(), body_scroll.clone(), window, cx));
        let capture_tab =
            cx.new(|cx| CaptureTabView::new(client.clone(), body_scroll.clone(), window, cx));
        let voice_tab =
            cx.new(|cx| VoiceTabView::new(client.clone(), body_scroll.clone(), window, cx));

        let tab_bar_focus = cx.focus_handle().tab_stop(true);
        let general_focus = cx.focus_handle().tab_stop(true);
        let shortcuts_focus = cx.focus_handle().tab_stop(true);

        let mut subs = Vec::new();
        subs.push(
            cx.subscribe_in(&providers_tab, window, |this, _, ev, window, cx| match ev {
                ProvidersTabEvent::OpenLoginOrAccount { signed_in } => {
                    cx.emit(SettingsViewEvent::OpenLoginOrAccount {
                        signed_in: *signed_in,
                    });
                }
                ProvidersTabEvent::CredentialsSaved => {
                    cx.emit(SettingsViewEvent::CredentialsSaved);
                }
                ProvidersTabEvent::ReturnToTabBar => {
                    this.focus_tab_bar_from_content(window, cx);
                }
                ProvidersTabEvent::Notice(msg) => {
                    cx.emit(SettingsViewEvent::Notice(msg.clone()));
                }
                ProvidersTabEvent::ErrorMessage(msg) => {
                    cx.emit(SettingsViewEvent::ErrorMessage(msg.clone()));
                }
            }),
        );
        subs.push(cx.subscribe_in(
            &preferences_tab,
            window,
            |this, _, ev, window, cx| match ev {
                PreferencesTabEvent::ReturnToTabBar => {
                    this.focus_tab_bar_from_content(window, cx);
                }
                PreferencesTabEvent::Notice(msg) => {
                    cx.emit(SettingsViewEvent::Notice(msg.clone()));
                }
                PreferencesTabEvent::ErrorMessage(msg) => {
                    cx.emit(SettingsViewEvent::ErrorMessage(msg.clone()));
                }
            },
        ));
        subs.push(
            cx.subscribe_in(&tools_tab, window, |this, _, ev, window, cx| match ev {
                ToolsTabEvent::ReturnToTabBar => {
                    this.focus_tab_bar_from_content(window, cx);
                }
                ToolsTabEvent::Notice(msg) => {
                    cx.emit(SettingsViewEvent::Notice(msg.clone()));
                }
                ToolsTabEvent::ErrorMessage(msg) => {
                    cx.emit(SettingsViewEvent::ErrorMessage(msg.clone()));
                }
            }),
        );
        subs.push(cx.observe(&tools_tab, |_, _, cx| {
            cx.notify();
        }));
        subs.push(
            cx.subscribe_in(&capture_tab, window, |this, _, ev, window, cx| match ev {
                CaptureTabEvent::ReturnToTabBar => {
                    this.focus_tab_bar_from_content(window, cx);
                }
                CaptureTabEvent::Notice(msg) => {
                    cx.emit(SettingsViewEvent::Notice(msg.clone()));
                }
                CaptureTabEvent::ErrorMessage(msg) => {
                    cx.emit(SettingsViewEvent::ErrorMessage(msg.clone()));
                }
            }),
        );
        subs.push(cx.observe(&capture_tab, |_, _, cx| {
            cx.notify();
        }));
        subs.push(
            cx.subscribe_in(&voice_tab, window, |this, _, ev, window, cx| match ev {
                VoiceTabEvent::ReturnToTabBar => {
                    this.focus_tab_bar_from_content(window, cx);
                }
                VoiceTabEvent::Notice(msg) => {
                    cx.emit(SettingsViewEvent::Notice(msg.clone()));
                }
                VoiceTabEvent::ErrorMessage(msg) => {
                    cx.emit(SettingsViewEvent::ErrorMessage(msg.clone()));
                }
            }),
        );
        subs.push(cx.observe(&voice_tab, |_, _, cx| {
            cx.notify();
        }));
        subs.push(cx.on_focus(&tab_bar_focus, window, |this, window, cx| {
            let suppressed = this
                .suppress_focus_kbd_for
                .take()
                .is_some_and(|h| h == this.tab_bar_focus);
            if !suppressed {
                this.tab_kbd_active = true;
                this.tab_last_pointer = Some(window.mouse_position());
            }
            cx.notify();
        }));
        subs.push(cx.on_blur(&tab_bar_focus, window, |this, _, cx| {
            if this.tab_kbd_active {
                this.tab_kbd_active = false;
                cx.notify();
            }
        }));
        subs.push(cx.on_focus(&general_focus, window, |this, window, cx| {
            let suppressed = this
                .suppress_focus_kbd_for
                .take()
                .is_some_and(|h| h == this.general_focus);
            if !suppressed {
                this.general_kbd_active = true;
                this.general_last_pointer = Some(window.mouse_position());
            }
            cx.notify();
        }));
        subs.push(cx.on_blur(&general_focus, window, |this, _, cx| {
            let mut changed = false;
            if this.general_kbd_active {
                this.general_kbd_active = false;
                changed = true;
            }
            if this.auto_naming_menu_kbd_active {
                this.auto_naming_menu_kbd_active = false;
                changed = true;
            }
            if changed {
                cx.notify();
            }
        }));
        subs.push(cx.on_focus(&shortcuts_focus, window, |this, window, cx| {
            let suppressed = this
                .suppress_focus_kbd_for
                .take()
                .is_some_and(|h| h == this.shortcuts_focus);
            if !suppressed {
                this.shortcuts_kbd_active = true;
                this.shortcuts_last_pointer = Some(window.mouse_position());
            }
            cx.notify();
        }));
        subs.push(cx.on_blur(&shortcuts_focus, window, |this, _, cx| {
            let mut changed = false;
            if this.shortcuts_kbd_active {
                this.shortcuts_kbd_active = false;
                changed = true;
            }
            if this.recording_hotkey.take().is_some() {
                changed = true;
            }
            if changed {
                cx.notify();
            }
        }));

        let initial_models_ptr = client
            .snapshot()
            .models
            .as_ref()
            .map_or(0, |a| Arc::as_ptr(a) as usize);

        Self {
            client,
            category: SettingsCategory::General,
            page_slide: motion::PageSlide::default(),
            body_scroll,
            body_smooth_scroll: SmoothWheelController::new(),
            tab_rects: Rc::new(Default::default()),
            tab_bar_focus,
            tab_kbd_active: false,
            suppress_focus_kbd_for: None,
            tab_last_pointer: None,
            general_focus,
            general_row_idx: 0,
            general_kbd_active: false,
            general_last_pointer: None,
            general_tracker: KbdDynamicBoundsTracker::new(),
            logs_fallback_path: None,
            logs_opener: default_logs_directory_opener(),
            logs_layout_override: None,
            shortcuts_focus,
            shortcuts_kbd_active: false,
            shortcuts_idx: 0,
            shortcuts_last_pointer: None,
            shortcuts_tracker: KbdDynamicBoundsTracker::new(),
            recording_hotkey: None,
            providers_tab,
            preferences_tab,
            tools_tab,
            capture_tab,
            voice_tab,
            optimistic_theme: None,
            optimistic_keyboard_style: None,
            keyboard_style_saving: false,
            pending_keyboard_style: None,
            optimistic_default_view: None,
            default_view_saving: false,
            pending_default_view: None,
            auto_naming_settings: AutoNamingSettingsDto::default(),
            auto_naming_loaded: false,
            auto_naming_load_error: None,
            auto_naming_loaded_rev: None,
            auto_naming_models_ptr: initial_models_ptr,
            auto_naming_loading: false,
            auto_naming_dirty: false,
            auto_naming_saving: false,
            optimistic_auto_naming: None,
            pending_auto_naming: None,
            auto_naming_dropdown_open: false,
            auto_naming_menu_idx: 0,
            auto_naming_menu_kbd_active: false,
            auto_naming_menu_last_pointer: None,
            auto_naming_menu_tracker: KbdDynamicBoundsTracker::new(),
            auto_naming_menu_scroll: ScrollHandle::new(),
            auto_naming_menu_smooth_scroll: SmoothWheelController::new(),
            optimistic_update_channel: None,
            update_channel_saving: false,
            pending_update_channel: None,
            _subscriptions: subs,
        }
    }

    pub fn category(&self) -> SettingsCategory {
        self.category
    }

    pub fn is_tab_kbd_active(&self) -> bool {
        self.tab_kbd_active
    }

    pub fn is_general_kbd_active(&self) -> bool {
        self.general_kbd_active
    }

    pub fn general_row_index(&self) -> usize {
        self.general_row_idx
    }

    pub fn body_scroll_offset_y(&self) -> f32 {
        f32::from(self.body_scroll.offset().y)
    }

    pub fn providers_tab(&self) -> &Entity<ProvidersTabView> {
        &self.providers_tab
    }

    pub fn preferences_tab(&self) -> &Entity<PreferencesTabView> {
        &self.preferences_tab
    }

    pub fn tools_tab(&self) -> &Entity<ToolsTabView> {
        &self.tools_tab
    }

    pub fn voice_tab(&self) -> &Entity<VoiceTabView> {
        &self.voice_tab
    }

    pub fn is_recording_hotkey(&self, cx: &gpui::App) -> bool {
        (self.category == SettingsCategory::Shortcuts && self.recording_hotkey.is_some())
            || (self.category == SettingsCategory::Capture
                && self.capture_tab.read(cx).is_recording_hotkey())
            || (self.category == SettingsCategory::Voice
                && self.voice_tab.read(cx).is_recording_hotkey())
    }

    pub fn handle_modifiers_changed(
        &mut self,
        ev: &gpui::ModifiersChangedEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.category == SettingsCategory::Voice && self.voice_tab.read(cx).is_recording_hotkey()
        {
            return self
                .voice_tab
                .update(cx, |tab, cx| tab.handle_recorded_modifiers(ev, cx));
        }
        false
    }

    pub fn focus_on_enter(
        &mut self,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.body_scroll.set_offset(point(px(0.0), px(0.0)));
        self.general_kbd_active = false;
        self.shortcuts_kbd_active = false;
        self.recording_hotkey = None;
        self.suppress_focus_kbd_for = (!from_keyboard && !self.tab_bar_focus.is_focused(window))
            .then(|| self.tab_bar_focus.clone());
        self.tab_kbd_active = from_keyboard;
        self.tab_last_pointer = from_keyboard.then(|| window.mouse_position());
        self.tab_bar_focus.focus(window, cx);
        self.refresh_entered_category(cx);
        cx.notify();
    }

    fn refresh_entered_category(&mut self, cx: &mut Context<Self>) {
        match self.category {
            SettingsCategory::General => {
                self.sync_update_status(cx);
                self.load_auto_naming_settings(true, cx);
            }
            SettingsCategory::Tools => {
                self.tools_tab.update(cx, |tab, cx| tab.reload_settings(cx));
            }
            SettingsCategory::Capture => {
                self.capture_tab.update(cx, CaptureTabView::sync_if_stale);
            }
            SettingsCategory::Shortcuts => {
                self.capture_tab.update(cx, CaptureTabView::sync_if_stale);
                self.voice_tab.update(cx, VoiceTabView::sync_if_stale);
            }
            SettingsCategory::Voice => {
                self.voice_tab.update(cx, VoiceTabView::enter);
            }
            _ => {}
        }
    }

    fn sync_update_status(&self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            if client.refresh_update_status().await.is_ok() {
                let _ = weak.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
    }

    fn available_auto_naming_models(&self, snap: &ClientSnapshot) -> Vec<ModelChoiceDto> {
        snap.models
            .as_ref()
            .map(|m| {
                m.models
                    .iter()
                    .filter(|item| item.credential_ready && item.catalog_present)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    fn effective_auto_naming_settings(&self, snap: &ClientSnapshot) -> AutoNamingSettingsDto {
        let Some(ref pending) = self.optimistic_auto_naming else {
            return self.auto_naming_settings.clone();
        };
        let available = self.available_auto_naming_models(snap);
        match pending {
            None => {
                let def = snap.models.as_ref().and_then(|m| m.default_model.as_ref());
                let effective_model = match def {
                    Some(m) => AutoNamingEffectiveModelDto {
                        provider: m.provider.clone(),
                        model_id: m.id.clone(),
                        name: if m.name.trim().is_empty() {
                            m.id.clone()
                        } else {
                            m.name.clone()
                        },
                        provider_name: m
                            .provider_name
                            .clone()
                            .unwrap_or_else(|| m.provider.clone()),
                        available: m.credential_ready && m.catalog_present,
                    },
                    None => self.auto_naming_settings.effective_model.clone(),
                };
                AutoNamingSettingsDto {
                    model: None,
                    following_default: true,
                    effective_model,
                }
            }
            Some(model_ref) => {
                let found = available
                    .iter()
                    .find(|m| m.provider == model_ref.provider && m.id == model_ref.model_id);
                let effective_model = match found {
                    Some(m) => AutoNamingEffectiveModelDto {
                        provider: m.provider.clone(),
                        model_id: m.id.clone(),
                        name: if m.name.trim().is_empty() {
                            m.id.clone()
                        } else {
                            m.name.clone()
                        },
                        provider_name: m
                            .provider_name
                            .clone()
                            .unwrap_or_else(|| m.provider.clone()),
                        available: true,
                    },
                    None => AutoNamingEffectiveModelDto {
                        provider: model_ref.provider.clone(),
                        model_id: model_ref.model_id.clone(),
                        name: model_ref.model_id.clone(),
                        provider_name: model_ref.provider.clone(),
                        available: false,
                    },
                };
                AutoNamingSettingsDto {
                    model: Some(model_ref.clone()),
                    following_default: false,
                    effective_model,
                }
            }
        }
    }

    fn current_auto_naming_menu_index(
        &self,
        settings: &AutoNamingSettingsDto,
        models: &[ModelChoiceDto],
    ) -> usize {
        match &settings.model {
            None => 0,
            Some(model_ref) => models
                .iter()
                .position(|m| m.provider == model_ref.provider && m.id == model_ref.model_id)
                .map_or(0, |i| i + 1),
        }
    }

    fn auto_naming_menu_scroll_index(idx: usize) -> usize {
        if idx == 0 { 0 } else { idx + 1 }
    }

    fn load_auto_naming_settings(&mut self, force: bool, cx: &mut Context<Self>) {
        let snap = self.client.snapshot();
        let rev = snap.auto_naming_settings_revision;
        if self.auto_naming_loading {
            if force || self.auto_naming_loaded_rev != Some(rev) {
                self.auto_naming_dirty = true;
            }
            return;
        }
        if !force && self.auto_naming_loaded && self.auto_naming_loaded_rev == Some(rev) {
            return;
        }
        self.auto_naming_loading = true;
        self.auto_naming_dirty = false;
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let result = client.get_auto_naming_settings().await;
            let _ = weak.update(cx, |this, cx| {
                this.auto_naming_loading = false;
                match result {
                    Ok(dto) => {
                        this.auto_naming_loaded = true;
                        this.auto_naming_load_error = None;
                        this.auto_naming_loaded_rev = Some(rev);
                        this.auto_naming_settings = dto;
                        if !this.auto_naming_saving
                            && this.optimistic_auto_naming.as_ref()
                                == Some(&this.auto_naming_settings.model)
                        {
                            this.optimistic_auto_naming = None;
                        }
                    }
                    Err(err) => {
                        this.auto_naming_load_error = Some(err.to_string());
                        this.auto_naming_dropdown_open = false;
                        this.auto_naming_menu_kbd_active = false;
                    }
                }
                cx.notify();
                let latest_rev = this.client.snapshot().auto_naming_settings_revision;
                let needs_reload = this.auto_naming_dirty || latest_rev != rev;
                this.auto_naming_dirty = false;
                if needs_reload {
                    this.load_auto_naming_settings(true, cx);
                }
            });
        })
        .detach();
    }

    fn save_auto_naming_model(
        &mut self,
        model: Option<AutoNamingModelRefDto>,
        cx: &mut Context<Self>,
    ) {
        self.auto_naming_dropdown_open = false;
        self.auto_naming_menu_kbd_active = false;
        self.optimistic_auto_naming = Some(model.clone());
        self.emit_desktop_setting_changed("autoNamingModel");
        cx.notify();
        if self.auto_naming_saving {
            self.pending_auto_naming = Some(model);
            return;
        }
        self.auto_naming_saving = true;
        let rev_before = self.client.snapshot().auto_naming_settings_revision;
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let result = client.patch_auto_naming_settings(model.clone()).await;
            let _ = weak.update(cx, |this, cx| {
                this.auto_naming_saving = false;
                if let Some(next) = this.pending_auto_naming.take() {
                    this.save_auto_naming_model(next, cx);
                } else {
                    match result {
                        Ok(dto) => {
                            let latest_rev = this.client.snapshot().auto_naming_settings_revision;
                            if this.optimistic_auto_naming.as_ref() == Some(&model) {
                                this.optimistic_auto_naming = None;
                            }
                            if latest_rev == rev_before {
                                this.auto_naming_loaded = true;
                                this.auto_naming_load_error = None;
                                this.auto_naming_settings = dto;
                                this.auto_naming_loaded_rev = Some(rev_before);
                            } else {
                                // A concurrent update changed the server revision while our PATCH
                                // was in flight; re-read canonical settings instead of stamping
                                // this response as current.
                                this.load_auto_naming_settings(true, cx);
                            }
                        }
                        Err(err) => {
                            this.optimistic_auto_naming = None;
                            cx.emit(SettingsViewEvent::ErrorMessage(err.to_string()));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn sync_from_snapshot(&mut self, cx: &mut Context<Self>) {
        let snap = self.client.snapshot();
        let models_ptr = snap.models.as_ref().map_or(0, |a| Arc::as_ptr(a) as usize);
        let models_changed = models_ptr != self.auto_naming_models_ptr;
        if models_changed {
            self.auto_naming_models_ptr = models_ptr;
        }
        if self.auto_naming_loaded_rev != Some(snap.auto_naming_settings_revision) || models_changed
        {
            self.load_auto_naming_settings(models_changed, cx);
        }
        self.preferences_tab.update(cx, |tab, cx| {
            tab.sync_from_snapshot();
            cx.notify();
        });
        self.providers_tab.update(cx, |_, cx| cx.notify());
        self.voice_tab.update(cx, VoiceTabView::sync_from_snapshot);
        cx.notify();
    }

    pub fn focus_on_return(
        &mut self,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.category == SettingsCategory::Providers {
            self.providers_tab
                .update(cx, |pt, cx| pt.focus_return_row(from_keyboard, window, cx));
            cx.notify();
            return;
        }
        self.focus_on_enter(from_keyboard, window, cx);
    }

    fn focus_tab_bar_from_content(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.general_kbd_active = false;
        self.shortcuts_kbd_active = false;
        self.recording_hotkey = None;
        self.suppress_focus_kbd_for = None;
        self.tab_kbd_active = true;
        self.tab_last_pointer = Some(window.mouse_position());
        self.body_scroll.set_offset(point(px(0.0), px(0.0)));
        self.tab_bar_focus.focus(window, cx);
        cx.notify();
    }

    pub fn is_any_input_composing(&self, window: &mut Window, cx: &mut gpui::App) -> bool {
        match self.category {
            SettingsCategory::Providers => self
                .providers_tab
                .update(cx, |tab, cx| tab.is_any_input_composing(window, cx)),
            SettingsCategory::Preferences => self
                .preferences_tab
                .update(cx, |tab, cx| tab.is_any_input_composing(window, cx)),
            SettingsCategory::Tools => self
                .tools_tab
                .update(cx, |tab, cx| tab.is_any_input_composing(window, cx)),
            SettingsCategory::General
            | SettingsCategory::Capture
            | SettingsCategory::Voice
            | SettingsCategory::Shortcuts => false,
        }
    }

    pub fn consume_composing_escape(&self, window: &mut Window, cx: &mut gpui::App) {
        match self.category {
            SettingsCategory::Providers => {
                self.providers_tab
                    .update(cx, |tab, cx| tab.consume_composing_escape(window, cx));
            }
            SettingsCategory::Preferences => {
                self.preferences_tab
                    .update(cx, |tab, cx| tab.consume_composing_escape(window, cx));
            }
            SettingsCategory::Tools => {
                self.tools_tab
                    .update(cx, |tab, cx| tab.consume_composing_escape(window, cx));
            }
            SettingsCategory::General
            | SettingsCategory::Capture
            | SettingsCategory::Voice
            | SettingsCategory::Shortcuts => {}
        }
    }

    pub fn set_logs_opener(&mut self, opener: LogsDirectoryOpenerFn) {
        self.logs_opener = opener;
    }

    pub fn set_logs_layout_override(&mut self, layout: cst_os::KitLayout) {
        self.logs_layout_override = Some(layout);
    }

    pub fn logs_fallback_path(&self) -> Option<&str> {
        self.logs_fallback_path.as_deref()
    }

    fn emit_desktop_setting_changed(&self, key: &str) {
        if let Some(hub) = self.client.collection_hub() {
            cst_collect::emit_collected!(
                hub,
                cst_collect::EventDomain::Desktop,
                cst_collect::SeverityLevel::Info,
                "desktop.settings_changed",
                format!("桌面端偏好已更新：{key}") => |d| d.with_attributes(
                    cst_collect::CollectedPayload::desktop(cst_collect::DesktopAttributes {
                        setting_key: Some(key.to_owned()),
                        ..Default::default()
                    })
                )
            );
        }
    }

    fn select_theme(&mut self, theme: ThemeModeDto, cx: &mut Context<Self>) {
        self.optimistic_theme = Some(theme);
        self.emit_desktop_setting_changed("theme");
        cx.emit(SettingsViewEvent::ThemeChanged(theme));
        cx.notify();
    }

    pub fn clear_optimistic_theme(&mut self, cx: &mut Context<Self>) {
        if self.optimistic_theme.take().is_some() {
            cx.notify();
        }
    }

    fn save_keyboard_style(&mut self, style: KeyboardFocusStyleDto, cx: &mut Context<Self>) {
        self.optimistic_keyboard_style = Some(style);
        self.emit_desktop_setting_changed("keyboardFocusStyle");
        cx.notify();
        if self.keyboard_style_saving {
            self.pending_keyboard_style = Some(style);
            return;
        }
        self.keyboard_style_saving = true;
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let result = client
                .patch_desktop_settings(DesktopSettingsPatchDto {
                    keyboard_focus_style: Some(style),
                    ..DesktopSettingsPatchDto::default()
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.keyboard_style_saving = false;
                if let Some(next) = this.pending_keyboard_style.take() {
                    this.save_keyboard_style(next, cx);
                } else {
                    if let Err(err) = result {
                        this.optimistic_keyboard_style = None;
                        cx.emit(SettingsViewEvent::ErrorMessage(err.to_string()));
                    } else if this.optimistic_keyboard_style == Some(style) {
                        this.optimistic_keyboard_style = None;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_default_view(&mut self, view: DefaultViewDto, cx: &mut Context<Self>) {
        self.optimistic_default_view = Some(view);
        self.emit_desktop_setting_changed("defaultView");
        cx.notify();
        if self.default_view_saving {
            self.pending_default_view = Some(view);
            return;
        }
        self.default_view_saving = true;
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let result = client
                .patch_desktop_settings(DesktopSettingsPatchDto {
                    default_view: Some(view),
                    ..DesktopSettingsPatchDto::default()
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.default_view_saving = false;
                if let Some(next) = this.pending_default_view.take() {
                    this.save_default_view(next, cx);
                } else {
                    if let Err(err) = result {
                        this.optimistic_default_view = None;
                        cx.emit(SettingsViewEvent::ErrorMessage(err.to_string()));
                    } else if this.optimistic_default_view == Some(view) {
                        this.optimistic_default_view = None;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_update_channel(&mut self, channel: UpdateChannelDto, cx: &mut Context<Self>) {
        self.optimistic_update_channel = Some(channel);
        self.emit_desktop_setting_changed("updateChannel");
        cx.notify();
        if self.update_channel_saving {
            self.pending_update_channel = Some(channel);
            return;
        }
        self.update_channel_saving = true;
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let result = client
                .patch_desktop_settings(DesktopSettingsPatchDto {
                    update_channel: Some(channel),
                    ..DesktopSettingsPatchDto::default()
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.update_channel_saving = false;
                if let Some(next) = this.pending_update_channel.take() {
                    this.save_update_channel(next, cx);
                } else {
                    if let Err(err) = result {
                        this.optimistic_update_channel = None;
                        cx.emit(SettingsViewEvent::ErrorMessage(err.to_string()));
                    } else if this.optimistic_update_channel == Some(channel) {
                        this.optimistic_update_channel = None;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn set_category(&mut self, category: SettingsCategory, cx: &mut Context<Self>) {
        if self.category == category {
            return;
        }
        match (self.category, category) {
            (SettingsCategory::Providers, SettingsCategory::Preferences) => {
                if let Some(scope) = self.providers_tab.read(cx).current_scope() {
                    self.preferences_tab
                        .update(cx, |tab, cx| tab.mirror_external_scope(scope, cx));
                }
            }
            (SettingsCategory::Preferences, SettingsCategory::Providers) => {
                if let Some(scope) = self.preferences_tab.read(cx).current_scope() {
                    self.providers_tab
                        .update(cx, |tab, cx| tab.mirror_external_scope(scope, cx));
                }
            }
            _ => {}
        }
        #[cfg(feature = "test-support")]
        crate::ux_probe::mark_input("settings_tab");
        // Only dismiss transient popovers when switching between settings tabs; preserve any
        // in-progress custom provider form so returning to `提供商` never discards unsaved edits.
        if self.category == SettingsCategory::Voice {
            self.voice_tab.update(cx, VoiceTabView::leave);
        }
        self.dismiss_click_outside_dropdowns(cx);
        self.recording_hotkey = None;
        self.body_scroll.set_offset(point(px(0.0), px(0.0)));
        let old_idx = self.category.index();
        let new_idx = category.index();
        self.page_slide
            .start(if new_idx > old_idx { 1.0 } else { -1.0 }, cx);
        self.category = category;
        self.refresh_entered_category(cx);
        cx.notify();
    }

    pub fn open_custom_gateway_creator(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_category(SettingsCategory::Providers, cx);
        self.providers_tab
            .update(cx, |pt, cx| pt.open_new_custom_provider(window, cx));
        cx.notify();
    }

    pub fn leave(&mut self, cx: &mut Context<Self>) {
        self.page_slide = motion::PageSlide::default();
        self.suppress_focus_kbd_for = None;
        self.recording_hotkey = None;
        self.auto_naming_dropdown_open = false;
        self.auto_naming_menu_kbd_active = false;
        self.general_tracker.cancel_pending_scroll();
        self.close_tab_surfaces(cx);
    }

    fn close_tab_surfaces(&mut self, cx: &mut Context<Self>) {
        self.providers_tab.update(cx, ProvidersTabView::leave);
        self.preferences_tab.update(cx, PreferencesTabView::leave);
        self.tools_tab.update(cx, ToolsTabView::leave);
        self.capture_tab.update(cx, CaptureTabView::leave);
        self.voice_tab.update(cx, VoiceTabView::leave);
    }

    pub fn dismiss_dropdowns_on_scroll(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut closed = false;
        if self.auto_naming_dropdown_open {
            self.auto_naming_dropdown_open = false;
            self.auto_naming_menu_kbd_active = false;
            closed = true;
            cx.notify();
        }
        let a = self
            .preferences_tab
            .update(cx, |pt, cx| pt.dismiss_dropdowns_on_scroll(window, cx));
        let b = self
            .providers_tab
            .update(cx, |pt, cx| pt.dismiss_dropdowns_on_scroll(window, cx));
        let c = self
            .tools_tab
            .update(cx, |tt, cx| tt.dismiss_dropdowns_on_scroll(window, cx));
        let d = self
            .capture_tab
            .update(cx, |ct, cx| ct.dismiss_dropdowns_on_scroll(window, cx));
        let e = self
            .voice_tab
            .update(cx, |vt, cx| vt.dismiss_dropdowns_on_scroll(window, cx));
        closed || a || b || c || d || e
    }

    pub fn has_dropdown(&self, cx: &gpui::App) -> bool {
        match self.category {
            SettingsCategory::General => self.auto_naming_dropdown_open,
            SettingsCategory::Preferences => self.preferences_tab.read(cx).has_dropdown(),
            SettingsCategory::Providers => self.providers_tab.read(cx).has_dropdown(),
            SettingsCategory::Tools => self.tools_tab.read(cx).has_dropdown(),
            SettingsCategory::Capture => self.capture_tab.read(cx).has_dropdown(),
            SettingsCategory::Voice => self.voice_tab.read(cx).has_dropdown(),
            _ => false,
        }
    }

    pub fn dismiss_topmost_surface(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.category {
            SettingsCategory::General if self.auto_naming_dropdown_open => {
                let was_kbd = self.auto_naming_menu_kbd_active;
                self.auto_naming_dropdown_open = false;
                self.auto_naming_menu_kbd_active = false;
                if was_kbd {
                    self.general_kbd_active = true;
                    self.general_last_pointer = Some(window.mouse_position());
                    self.general_focus.focus(window, cx);
                }
                cx.notify();
                true
            }
            SettingsCategory::Preferences => self
                .preferences_tab
                .update(cx, |pt, cx| pt.dismiss_topmost(window, cx)),
            SettingsCategory::Providers => self
                .providers_tab
                .update(cx, |pt, cx| pt.dismiss_topmost(window, cx)),
            SettingsCategory::Tools => self
                .tools_tab
                .update(cx, |tt, cx| tt.dismiss_topmost(window, cx)),
            SettingsCategory::Capture => self
                .capture_tab
                .update(cx, |ct, cx| ct.dismiss_topmost(window, cx)),
            SettingsCategory::Voice => self
                .voice_tab
                .update(cx, |vt, cx| vt.dismiss_topmost(window, cx)),
            SettingsCategory::Shortcuts if self.recording_hotkey.is_some() => {
                self.recording_hotkey = None;
                cx.notify();
                true
            }
            _ => false,
        }
    }

    fn enter_active_category_content(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tab_kbd_active = false;
        self.suppress_focus_kbd_for = None;
        match self.category {
            SettingsCategory::General => {
                self.general_row_idx = 0;
                self.general_kbd_active = true;
                self.general_last_pointer = Some(window.mouse_position());
                self.general_focus.focus(window, cx);
            }
            SettingsCategory::Providers => {
                self.providers_tab
                    .update(cx, |pt, cx| pt.focus_from_tabbar(window, cx));
            }
            SettingsCategory::Preferences => {
                self.preferences_tab
                    .update(cx, |pt, cx| pt.focus_from_tabbar(window, cx));
            }
            SettingsCategory::Tools => {
                self.tools_tab
                    .update(cx, |tt, cx| tt.focus_from_tabbar(window, cx));
            }
            SettingsCategory::Capture => {
                self.capture_tab
                    .update(cx, |ct, cx| ct.focus_from_tabbar(window, cx));
            }
            SettingsCategory::Voice => {
                self.voice_tab
                    .update(cx, |vt, cx| vt.focus_from_tabbar(window, cx));
            }
            SettingsCategory::Shortcuts => {
                self.shortcuts_kbd_active = true;
                self.shortcuts_focus.focus(window, cx);
            }
        }
        cx.notify();
    }

    fn handle_tab_bar_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.tab_bar_focus.is_focused(window) {
            return;
        }
        if event.keystroke.modifiers == gpui::Modifiers::default()
            && event.keystroke.key.as_str() == "down"
        {
            self.enter_active_category_content(window, cx);
            cx.stop_propagation();
            return;
        }
        let cur = self.category.index();
        match resolve_dialog_nav_key(
            event.keystroke.key.as_str(),
            event.keystroke.modifiers,
            event.is_held,
            cur,
            SettingsCategory::ALL.len(),
        ) {
            DialogNavStep::Move(next) => {
                self.tab_kbd_active = true;
                self.tab_last_pointer = Some(window.mouse_position());
                self.set_category(SettingsCategory::ALL[next], cx);
                cx.stop_propagation();
            }
            DialogNavStep::Activate(_) => {
                self.enter_active_category_content(window, cx);
                cx.stop_propagation();
            }
            DialogNavStep::TabActivated => {
                self.tab_kbd_active = true;
                self.tab_last_pointer = Some(window.mouse_position());
                cx.notify();
            }
            DialogNavStep::Ignore => {}
        }
    }

    fn handle_shortcuts_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(field) = self.recording_hotkey {
            cx.stop_propagation();
            if event.is_held || event.keystroke.modifiers.platform {
                return;
            }
            if event.keystroke.key.as_str() == "escape" {
                self.recording_hotkey = None;
                cx.notify();
                return;
            }
            if let Some(spec) = keystroke_to_hotkey_spec(&event.keystroke) {
                self.recording_hotkey = None;
                self.capture_tab.update(cx, |tab, cx| {
                    tab.patch_settings_external(
                        serde_json::json!({ field: spec }),
                        Some(format!("快捷键已更新为 {spec}")),
                        cx,
                    );
                });
                cx.notify();
            }
            return;
        }
        if !self.shortcuts_focus.is_focused(window)
            || event.keystroke.modifiers != gpui::Modifiers::default()
        {
            return;
        }
        let targets = {
            let t = self.capture_tab.read(cx);
            shortcuts_targets(t.settings())
        };
        if !targets.is_empty() {
            self.shortcuts_idx = self.shortcuts_idx.min(targets.len() - 1);
        } else {
            self.shortcuts_idx = 0;
        }
        let vp_h = f32::from(self.body_scroll.bounds().size.height).max(240.0);
        let page_step = (vp_h - 64.0).max(120.0);
        let scrolled_down = f32::from(self.body_scroll.offset().y) < -1.0;
        match event.keystroke.key.as_str() {
            "up" => {
                self.shortcuts_kbd_active = true;
                self.shortcuts_last_pointer = Some(window.mouse_position());
                if scrolled_down {
                    scroll_step_y(&self.body_scroll, 48.0);
                } else if self.shortcuts_idx > 0 {
                    self.shortcuts_idx -= 1;
                    if let Some(target) = targets.get(self.shortcuts_idx) {
                        scroll_dynamic_target_into_view(
                            &self.body_scroll,
                            &self.shortcuts_tracker,
                            target.track_key(),
                            16.0,
                            window,
                        );
                    }
                } else {
                    self.focus_tab_bar_from_content(window, cx);
                }
                cx.stop_propagation();
                cx.notify();
            }
            "down" => {
                self.shortcuts_kbd_active = true;
                self.shortcuts_last_pointer = Some(window.mouse_position());
                if self.shortcuts_idx + 1 < targets.len() {
                    self.shortcuts_idx += 1;
                    if let Some(target) = targets.get(self.shortcuts_idx) {
                        scroll_dynamic_target_into_view(
                            &self.body_scroll,
                            &self.shortcuts_tracker,
                            target.track_key(),
                            16.0,
                            window,
                        );
                    }
                } else {
                    let _ = scroll_step_y(&self.body_scroll, -48.0);
                }
                cx.stop_propagation();
                cx.notify();
            }
            "enter" | "space" if !event.is_held => {
                self.shortcuts_kbd_active = true;
                self.shortcuts_last_pointer = Some(window.mouse_position());
                if let Some(&target) = targets.get(self.shortcuts_idx) {
                    match target {
                        ShortcutsTarget::ResetDefaults => {
                            self.recording_hotkey = None;
                            self.shortcuts_idx = 0;
                            self.capture_tab.update(cx, |tab, cx| {
                                tab.patch_settings_external(
                                    serde_json::json!({
                                        "regionHotkey": "F1",
                                        "quickHotkey": "LCtrl+RCtrl",
                                    }),
                                    Some("已恢复默认截图快捷键。".to_owned()),
                                    cx,
                                );
                            });
                        }
                        ShortcutsTarget::RegionHotkey => {
                            self.recording_hotkey = Some("regionHotkey");
                        }
                        ShortcutsTarget::QuickHotkey => {
                            self.recording_hotkey = Some("quickHotkey");
                        }
                    }
                }
                cx.stop_propagation();
                cx.notify();
            }
            "pageup" => {
                self.shortcuts_kbd_active = true;
                self.shortcuts_last_pointer = Some(window.mouse_position());
                if !scrolled_down && self.shortcuts_idx == 0 {
                    self.focus_tab_bar_from_content(window, cx);
                } else if !scrolled_down {
                    self.shortcuts_idx = 0;
                } else {
                    scroll_step_y(&self.body_scroll, page_step);
                }
                cx.stop_propagation();
                cx.notify();
            }
            "pagedown" => {
                self.shortcuts_kbd_active = true;
                self.shortcuts_last_pointer = Some(window.mouse_position());
                if !targets.is_empty() {
                    self.shortcuts_idx = targets.len() - 1;
                }
                let _ = scroll_step_y(&self.body_scroll, -page_step);
                cx.stop_propagation();
                cx.notify();
            }
            "home" => {
                self.shortcuts_kbd_active = true;
                self.shortcuts_last_pointer = Some(window.mouse_position());
                self.shortcuts_idx = 0;
                self.body_scroll.set_offset(point(px(0.0), px(0.0)));
                cx.stop_propagation();
                cx.notify();
            }
            "end" => {
                self.shortcuts_kbd_active = true;
                self.shortcuts_last_pointer = Some(window.mouse_position());
                if !targets.is_empty() {
                    self.shortcuts_idx = targets.len() - 1;
                }
                let max_y = f32::from(self.body_scroll.max_offset().y).max(0.0);
                self.body_scroll.set_offset(point(px(0.0), px(-max_y)));
                cx.stop_propagation();
                cx.notify();
            }
            _ => {}
        }
    }

    fn trigger_update_check_or_open(&mut self, cx: &mut Context<Self>) {
        let cur_status = self.client.snapshot().update_state.clone();
        let cur_phase = cur_status.as_ref().map(|u| u.status.phase);
        let manual_upgrade_required = cur_status
            .as_ref()
            .and_then(|u| u.status.error_kind.as_deref())
            == Some("manual_upgrade_required");
        if manual_upgrade_required
            || matches!(
                cur_phase,
                Some(
                    UpdatePhaseDto::Unavailable
                        | UpdatePhaseDto::Launching
                        | UpdatePhaseDto::ExitRequired
                )
            )
        {
            return;
        }
        if matches!(
            cur_phase,
            Some(UpdatePhaseDto::Available | UpdatePhaseDto::Ready)
        ) {
            cx.emit(SettingsViewEvent::OpenUpdateDialog);
            return;
        }
        let c = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let res = c.check_update().await;
            let _ = c.refresh_globals().await;
            let _ = weak.update(cx, |_, cx| {
                match res {
                    Ok(st)
                        if matches!(
                            st.phase,
                            UpdatePhaseDto::Available
                                | UpdatePhaseDto::Preparing
                                | UpdatePhaseDto::Ready
                        ) =>
                    {
                        cx.emit(SettingsViewEvent::OpenUpdateDialog);
                    }
                    Ok(st) if st.phase == UpdatePhaseDto::Failed => {
                        let msg = if st.message.is_empty() {
                            "检查更新失败，请稍后重试。".to_owned()
                        } else {
                            st.message
                        };
                        cx.emit(SettingsViewEvent::ErrorMessage(msg));
                    }
                    Ok(st) if st.phase == UpdatePhaseDto::Current => {
                        let msg = if st.message.is_empty() {
                            "当前已是最新版本。".to_owned()
                        } else {
                            st.message
                        };
                        cx.emit(SettingsViewEvent::Notice(msg));
                    }
                    Ok(_) => {}
                    Err(err) => {
                        cx.emit(SettingsViewEvent::ErrorMessage(err.to_string()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn open_logs_folder(&mut self, cx: &mut Context<Self>) {
        let resolved_layout = self
            .logs_layout_override
            .clone()
            .or_else(|| {
                cx.try_global::<crate::DesktopRuntimeObservabilityGlobal>()
                    .map(|g| g.layout.clone())
            })
            .or_else(|| cst_os::KitLayout::new(self.client.kit_root()).ok());
        let Some(layout) = resolved_layout else {
            cx.emit(SettingsViewEvent::ErrorMessage(
                "日志目录路径无法解析。".to_owned(),
            ));
            return;
        };
        let target = match resolve_logs_open_target(&layout) {
            Ok(p) => p,
            Err(err) => {
                cx.emit(SettingsViewEvent::ErrorMessage(err));
                return;
            }
        };
        match (self.logs_opener)(&target) {
            Ok(LogsOpenOutcome::OpenedExplorer(_)) => {
                if self.logs_fallback_path.take().is_some() {
                    cx.notify();
                }
            }
            Ok(LogsOpenOutcome::FallbackCopyPath(path)) => {
                let path_str = path.to_string_lossy().into_owned();
                self.logs_fallback_path = Some(path_str);
                cx.emit(SettingsViewEvent::Notice(
                    "当前环境不支持直接打开普通桌面文件夹，请按需复制下方日志目录路径。".to_owned(),
                ));
                cx.notify();
            }
            Err(err) => {
                cx.emit(SettingsViewEvent::ErrorMessage(err));
            }
        }
    }

    fn copy_logs_fallback_path(&mut self, cx: &mut Context<Self>) {
        if let Some(ref path_str) = self.logs_fallback_path {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(path_str.clone()));
            cx.emit(SettingsViewEvent::Notice("已复制日志目录路径。".to_owned()));
        }
    }

    fn handle_general_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snap = self.client.snapshot();
        let phase = snap
            .update_state
            .as_ref()
            .map(|u| u.status.phase)
            .unwrap_or(UpdatePhaseDto::Idle);
        let update_actionable = is_update_row_actionable(snap.update_state.as_deref());
        let update_channel_actionable = is_update_channel_actionable(snap.update_state.as_deref());
        let rows = general_focusable_rows(
            update_actionable,
            update_channel_actionable,
            self.logs_fallback_path.is_some(),
        );
        let max_row = rows.len().saturating_sub(1);
        self.general_row_idx = self.general_row_idx.min(max_row);
        let current_row = rows[self.general_row_idx];

        let alt_down = !event.is_held
            && event.keystroke.key.as_str() == "down"
            && event.keystroke.modifiers.alt
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.shift
            && !event.keystroke.modifiers.platform;
        if alt_down && current_row == GeneralControlRow::AutoNamingModel {
            if self.auto_naming_load_error.is_some() {
                self.load_auto_naming_settings(true, cx);
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if !self.auto_naming_loaded {
                cx.stop_propagation();
                return;
            }
            let models = self.available_auto_naming_models(&snap);
            let effective = self.effective_auto_naming_settings(&snap);
            self.auto_naming_dropdown_open = true;
            self.auto_naming_menu_idx = self.current_auto_naming_menu_index(&effective, &models);
            self.auto_naming_menu_kbd_active = true;
            self.auto_naming_menu_last_pointer = Some(window.mouse_position());
            self.auto_naming_menu_scroll
                .scroll_to_item(Self::auto_naming_menu_scroll_index(
                    self.auto_naming_menu_idx,
                ));
            cx.stop_propagation();
            cx.notify();
            return;
        }

        if event.keystroke.modifiers != gpui::Modifiers::default() {
            return;
        }

        if self.auto_naming_dropdown_open {
            let models = self.available_auto_naming_models(&snap);
            let count = 1 + models.len();
            match event.keystroke.key.as_str() {
                "escape" if !event.is_held => {
                    self.auto_naming_dropdown_open = false;
                    self.auto_naming_menu_kbd_active = false;
                    self.general_kbd_active = true;
                    self.general_last_pointer = Some(window.mouse_position());
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "up" | "down" | "home" | "end" => {
                    if move_picker_cursor(
                        event,
                        &mut self.auto_naming_menu_idx,
                        count,
                        &self.auto_naming_menu_scroll,
                    ) {
                        self.auto_naming_menu_scroll.scroll_to_item(
                            if self.auto_naming_menu_idx == 0 {
                                0
                            } else {
                                self.auto_naming_menu_idx + 1
                            },
                        );
                        self.auto_naming_menu_kbd_active = true;
                        self.auto_naming_menu_last_pointer = Some(window.mouse_position());
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                }
                "enter" | "space" if !event.is_held => {
                    let idx = self.auto_naming_menu_idx.min(count.saturating_sub(1));
                    let chosen = if idx == 0 {
                        None
                    } else {
                        models.get(idx - 1).map(|m| AutoNamingModelRefDto {
                            provider: m.provider.clone(),
                            model_id: m.id.clone(),
                        })
                    };
                    self.general_kbd_active = true;
                    self.general_last_pointer = Some(window.mouse_position());
                    self.save_auto_naming_model(chosen, cx);
                    cx.stop_propagation();
                    return;
                }
                _ => return,
            }
        }

        let themes = [
            ThemeModeDto::System,
            ThemeModeDto::Light,
            ThemeModeDto::Dark,
        ];
        match event.keystroke.key.as_str() {
            "up" => {
                if self.general_row_idx == 0 {
                    self.focus_tab_bar_from_content(window, cx);
                } else {
                    self.general_row_idx = self.general_row_idx.saturating_sub(1);
                    self.general_kbd_active = true;
                    self.general_last_pointer = Some(window.mouse_position());
                    self.scroll_general_row_into_view(&rows, &snap.desktop_settings, window);
                }
                cx.stop_propagation();
                cx.notify();
            }
            "down" => {
                self.general_row_idx = (self.general_row_idx + 1).min(max_row);
                self.general_kbd_active = true;
                self.general_last_pointer = Some(window.mouse_position());
                self.scroll_general_row_into_view(&rows, &snap.desktop_settings, window);
                cx.stop_propagation();
                cx.notify();
            }
            "home" => {
                self.general_row_idx = 0;
                self.general_kbd_active = true;
                self.general_last_pointer = Some(window.mouse_position());
                self.body_scroll.set_offset(point(px(0.0), px(0.0)));
                cx.stop_propagation();
                cx.notify();
            }
            "end" => {
                self.general_row_idx = max_row;
                self.general_kbd_active = true;
                self.general_last_pointer = Some(window.mouse_position());
                self.scroll_general_row_into_view(&rows, &snap.desktop_settings, window);
                cx.stop_propagation();
                cx.notify();
            }
            "left" | "right" => {
                let forward = event.keystroke.key.as_str() == "right";
                self.general_kbd_active = true;
                self.general_last_pointer = Some(window.mouse_position());
                match current_row {
                    GeneralControlRow::Theme => {
                        let effective_theme =
                            self.optimistic_theme.unwrap_or(snap.desktop_settings.theme);
                        let cur = themes
                            .iter()
                            .position(|&t| t == effective_theme)
                            .unwrap_or(0);
                        let next = if forward {
                            (cur + 1).min(themes.len() - 1)
                        } else {
                            cur.saturating_sub(1)
                        };
                        if next != cur {
                            self.select_theme(themes[next], cx);
                        }
                    }
                    GeneralControlRow::KeyboardFocusStyle => {
                        let effective_style = self
                            .optimistic_keyboard_style
                            .unwrap_or(snap.desktop_settings.keyboard_focus_style);
                        let next = if forward {
                            KeyboardFocusStyleDto::Rail
                        } else {
                            KeyboardFocusStyleDto::Brackets
                        };
                        if next != effective_style {
                            self.save_keyboard_style(next, cx);
                        }
                    }
                    GeneralControlRow::DefaultView => {
                        let effective_view = self
                            .optimistic_default_view
                            .unwrap_or(snap.desktop_settings.default_view);
                        let next = if forward {
                            DefaultViewDto::Tui
                        } else {
                            DefaultViewDto::Gui
                        };
                        if next != effective_view {
                            self.save_default_view(next, cx);
                        }
                    }
                    GeneralControlRow::UpdateChannel => {
                        let effective_channel = self
                            .optimistic_update_channel
                            .unwrap_or(snap.desktop_settings.update_channel);
                        let next = if forward {
                            UpdateChannelDto::Beta
                        } else {
                            UpdateChannelDto::Stable
                        };
                        if next != effective_channel {
                            self.save_update_channel(next, cx);
                        }
                    }
                    GeneralControlRow::AutoNamingModel
                    | GeneralControlRow::RuntimeLogs
                    | GeneralControlRow::CopyLogsPath
                    | GeneralControlRow::SoftwareUpdate => {}
                }
                cx.stop_propagation();
                cx.notify();
            }
            "enter" | "space" if !event.is_held => {
                self.general_kbd_active = true;
                self.general_last_pointer = Some(window.mouse_position());
                match current_row {
                    GeneralControlRow::Theme => {
                        let effective_theme =
                            self.optimistic_theme.unwrap_or(snap.desktop_settings.theme);
                        let cur = themes
                            .iter()
                            .position(|&t| t == effective_theme)
                            .unwrap_or(0);
                        let next = (cur + 1) % themes.len();
                        self.select_theme(themes[next], cx);
                    }
                    GeneralControlRow::KeyboardFocusStyle => {
                        let effective_style = self
                            .optimistic_keyboard_style
                            .unwrap_or(snap.desktop_settings.keyboard_focus_style);
                        let next = match effective_style {
                            KeyboardFocusStyleDto::Brackets => KeyboardFocusStyleDto::Rail,
                            KeyboardFocusStyleDto::Rail => KeyboardFocusStyleDto::Brackets,
                        };
                        self.save_keyboard_style(next, cx);
                    }
                    GeneralControlRow::DefaultView => {
                        let effective_view = self
                            .optimistic_default_view
                            .unwrap_or(snap.desktop_settings.default_view);
                        let next = match effective_view {
                            DefaultViewDto::Gui => DefaultViewDto::Tui,
                            DefaultViewDto::Tui => DefaultViewDto::Gui,
                        };
                        self.save_default_view(next, cx);
                    }
                    GeneralControlRow::AutoNamingModel => {
                        if self.auto_naming_load_error.is_some() {
                            self.load_auto_naming_settings(true, cx);
                        } else if self.auto_naming_loaded {
                            let models = self.available_auto_naming_models(&snap);
                            let effective = self.effective_auto_naming_settings(&snap);
                            self.auto_naming_dropdown_open = true;
                            self.auto_naming_menu_idx =
                                self.current_auto_naming_menu_index(&effective, &models);
                            self.auto_naming_menu_kbd_active = true;
                            self.auto_naming_menu_last_pointer = Some(window.mouse_position());
                            self.auto_naming_menu_scroll.scroll_to_item(
                                Self::auto_naming_menu_scroll_index(self.auto_naming_menu_idx),
                            );
                        }
                    }
                    GeneralControlRow::RuntimeLogs => {
                        self.open_logs_folder(cx);
                    }
                    GeneralControlRow::CopyLogsPath => {
                        self.copy_logs_fallback_path(cx);
                    }
                    GeneralControlRow::UpdateChannel => {
                        let effective_channel = self
                            .optimistic_update_channel
                            .unwrap_or(snap.desktop_settings.update_channel);
                        let next = match effective_channel {
                            UpdateChannelDto::Stable => UpdateChannelDto::Beta,
                            UpdateChannelDto::Beta => UpdateChannelDto::Stable,
                        };
                        self.save_update_channel(next, cx);
                    }
                    GeneralControlRow::SoftwareUpdate => {
                        if phase == UpdatePhaseDto::Preparing {
                            cx.emit(SettingsViewEvent::CancelUpdate);
                        } else {
                            self.trigger_update_check_or_open(cx);
                        }
                    }
                }
                cx.stop_propagation();
                cx.notify();
            }
            _ => {}
        }
    }

    fn scroll_general_row_into_view(
        &self,
        rows: &[GeneralControlRow],
        desktop_settings: &cst_client::DesktopSettingsDto,
        window: &mut Window,
    ) {
        let mut effective = desktop_settings.clone();
        if let Some(t) = self.optimistic_theme {
            effective.theme = t;
        }
        if let Some(s) = self.optimistic_keyboard_style {
            effective.keyboard_focus_style = s;
        }
        if let Some(v) = self.optimistic_default_view {
            effective.default_view = v;
        }
        if let Some(ch) = self.optimistic_update_channel {
            effective.update_channel = ch;
        }
        let target_row = rows
            .get(self.general_row_idx)
            .copied()
            .unwrap_or(GeneralControlRow::Theme);
        let (key, _) = general_row_track_key(target_row, &effective);
        scroll_dynamic_target_into_view(
            &self.body_scroll,
            &self.general_tracker,
            key,
            16.0,
            window,
        );
    }

    pub fn dismiss_click_outside_dropdowns(&mut self, cx: &mut Context<Self>) -> bool {
        let mut closed = false;
        if self.auto_naming_dropdown_open {
            self.auto_naming_dropdown_open = false;
            self.auto_naming_menu_kbd_active = false;
            closed = true;
            cx.notify();
        }
        closed |= self
            .preferences_tab
            .update(cx, |pt, cx| pt.dismiss_dropdowns_on_outside_click(cx));
        closed |= self
            .providers_tab
            .update(cx, |pt, cx| pt.dismiss_click_outside_dropdowns(cx));
        closed |= self
            .tools_tab
            .update(cx, |tt, cx| tt.dismiss_click_outside_dropdowns(cx));
        closed |= self
            .capture_tab
            .update(cx, |ct, cx| ct.dismiss_click_outside_dropdowns(cx));
        closed |= self
            .voice_tab
            .update(cx, |vt, cx| vt.dismiss_click_outside_dropdowns(cx));
        closed
    }

    /// Settings forms are selected with arrow keys and activated via Enter rather than `Ctrl+J`.
    pub fn focus_primary_input(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        false
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme_global = DesktopThemeGlobal::current(cx);
        let palette = theme_global.palette;
        let mono_family = theme_global.mono_font_family;
        let snap = self.client.snapshot();
        if self.optimistic_theme == Some(snap.desktop_settings.theme) {
            self.optimistic_theme = None;
        }
        if !self.keyboard_style_saving
            && self.optimistic_keyboard_style == Some(snap.desktop_settings.keyboard_focus_style)
        {
            self.optimistic_keyboard_style = None;
        }
        if !self.default_view_saving
            && self.optimistic_default_view == Some(snap.desktop_settings.default_view)
        {
            self.optimistic_default_view = None;
        }
        if !self.update_channel_saving
            && self.optimistic_update_channel == Some(snap.desktop_settings.update_channel)
        {
            self.optimistic_update_channel = None;
        }
        let mut effective_desktop_settings = snap.desktop_settings.clone();
        if let Some(theme) = self.optimistic_theme {
            effective_desktop_settings.theme = theme;
        }
        if let Some(style) = self.optimistic_keyboard_style {
            effective_desktop_settings.keyboard_focus_style = style;
        }
        if let Some(view) = self.optimistic_default_view {
            effective_desktop_settings.default_view = view;
        }
        if let Some(channel) = self.optimistic_update_channel {
            effective_desktop_settings.update_channel = channel;
        }
        let kbd_style = effective_desktop_settings.keyboard_focus_style;

        let rects = [
            self.tab_rects[0].get(),
            self.tab_rects[1].get(),
            self.tab_rects[2].get(),
            self.tab_rects[3].get(),
            self.tab_rects[4].get(),
            self.tab_rects[5].get(),
            self.tab_rects[6].get(),
        ];
        let tabs_measured = rects.iter().all(|&(_, w)| w > 0.0);
        let active_rect = rects[self.category.index()];
        let rects_capture = Rc::clone(&self.tab_rects);

        let mut tab_bar = div()
            .on_children_prepainted(move |bounds, window, _| {
                // Seven in-flow tabs, optionally followed by the absolute indicator.
                let [first, second, third, fourth, fifth, sixth, seventh, ..] = bounds.as_slice()
                else {
                    return;
                };
                let mut changed = false;
                for (rect, tab) in rects_capture
                    .iter()
                    .zip([first, second, third, fourth, fifth, sixth, seventh])
                {
                    let next = (
                        f32::from(tab.origin.x - first.origin.x),
                        f32::from(tab.size.width),
                    );
                    changed |= rect.replace(next) != next;
                }
                if changed {
                    window.request_animation_frame();
                }
            })
            .id("settings-tabbar-vpwaf")
            .test_support()
            .role(gpui_kit::Role::TabList)
            .accessibility_id("settings-tabbar-vpwaf")
            .aria_label("设置分类标签栏")
            .track_focus(&self.tab_bar_focus)
            .relative()
            .w_full()
            .h(height::FIELD)
            .border_b_1()
            .border_color(palette.border_subtle)
            .flex()
            .items_center()
            .gap(space::GROUP)
            .on_key_down(cx.listener(Self::handle_tab_bar_key))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                let mut changed = false;
                if this.tab_kbd_active
                    && pointer_moved_past_threshold(&mut this.tab_last_pointer, ev.position)
                {
                    this.tab_kbd_active = false;
                    changed = true;
                }
                if this.shortcuts_kbd_active
                    && pointer_moved_past_threshold(&mut this.shortcuts_last_pointer, ev.position)
                {
                    this.shortcuts_kbd_active = false;
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
            }));

        let scale_factor = window.scale_factor();
        let tab_kbd_active = self.tab_kbd_active && self.tab_bar_focus.is_focused(window);
        for cat in SettingsCategory::ALL {
            let active = self.category == cat;
            let active_t = motion::animated_state_progress(
                format!("settings-tab-active-{:?}", cat),
                active,
                window,
                cx,
            );
            let fg = motion::lerp_hsla(palette.text_secondary, palette.text_primary, active_t);
            let mut text_el = apply_scale(div(), scale::BODY_MEDIUM)
                .text_color(fg)
                .child(cjk_inline_label(cat.label()));
            if !active {
                text_el = text_el.hover(move |s| {
                    if tab_kbd_active {
                        s
                    } else {
                        s.text_color(palette.text_primary)
                    }
                });
            }

            tab_bar = tab_bar.child(
                div()
                    .id(SharedString::from(format!("settings-tab-{:?}", cat)))
                    .test_support()
                    .a11y_tab(cat.a11y_id(), cat.label(), active)
                    .relative()
                    .h_full()
                    .flex()
                    .items_center()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let was_kbd = std::mem::replace(&mut this.tab_kbd_active, false);
                        if this.category == cat {
                            if was_kbd {
                                cx.notify();
                            }
                        } else {
                            this.set_category(cat, cx);
                        }
                    }))
                    .child(text_el)
                    .children((active && !tabs_measured).then(|| {
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom(px(-1.0))
                            .h(px(2.0))
                            .bg(palette.accent_solid)
                    })),
            );
        }

        if tabs_measured {
            let ind_x = motion::snap_device_px(
                transition(
                    "settings-tab-ind-x",
                    active_rect.0,
                    Transition::new(motion::NORMAL).ease(motion::ease_in_out()),
                    window,
                    cx,
                ),
                scale_factor,
            );
            let ind_w = motion::snap_device_px(
                transition(
                    "settings-tab-ind-w",
                    active_rect.1,
                    Transition::new(motion::NORMAL).ease(motion::ease_in_out()),
                    window,
                    cx,
                ),
                scale_factor,
            );
            tab_bar = tab_bar.child(
                div()
                    .absolute()
                    .left(px(ind_x))
                    .bottom(px(-1.0))
                    .w(px(ind_w))
                    .h(px(2.0))
                    .bg(palette.accent_solid),
            );
        }

        let entity = cx.entity();
        let e_theme = entity.clone();
        let e_kbd_style = entity.clone();
        let e_default_view = entity.clone();
        let e_update_channel = entity.clone();
        let e_open_logs = entity.clone();
        let e_copy_logs = entity.clone();
        let e_check = entity.clone();
        let e_cancel = entity.clone();
        let e_gen_key = entity.clone();
        let e_gen_move = entity.clone();
        let clamped_general_row = {
            let max_idx = general_focusable_rows(
                is_update_row_actionable(snap.update_state.as_deref()),
                is_update_channel_actionable(snap.update_state.as_deref()),
                self.logs_fallback_path.is_some(),
            )
            .len()
            .saturating_sub(1);
            self.general_row_idx.min(max_idx)
        };

        let content_el = match self.category {
            SettingsCategory::General => {
                let auto_naming_models = self.available_auto_naming_models(&snap);
                let effective_auto_naming = self.effective_auto_naming_settings(&snap);
                let fallback_default_name = snap
                    .models
                    .as_ref()
                    .and_then(|m| m.default_model.as_ref())
                    .map(|m| {
                        if m.name.trim().is_empty() {
                            m.id.clone()
                        } else {
                            m.name.clone()
                        }
                    })
                    .unwrap_or_default();
                let e_an_toggle = entity.clone();
                let e_an_select = entity.clone();
                let e_an_move = entity.clone();
                render_general_tab(
                    &effective_desktop_settings,
                    &snap.version,
                    snap.update_state.as_deref(),
                    self.logs_fallback_path.as_deref(),
                    AutoNamingControlProps {
                        settings: &effective_auto_naming,
                        loaded: self.auto_naming_loaded,
                        loading: self.auto_naming_loading,
                        load_error: self.auto_naming_load_error.as_deref(),
                        available_models: &auto_naming_models,
                        fallback_default_name: SharedString::from(fallback_default_name),
                        dropdown_open: self.auto_naming_dropdown_open,
                        menu_idx: self.auto_naming_menu_idx,
                        menu_kbd_active: self.auto_naming_menu_kbd_active,
                        menu_tracker: self.auto_naming_menu_tracker.clone(),
                        menu_scroll: self.auto_naming_menu_scroll.clone(),
                        menu_smooth_scroll: self.auto_naming_menu_smooth_scroll.clone(),
                        on_toggle_dropdown: Rc::new(move |from_kbd, w, cx| {
                            e_an_toggle.update(cx, |this, cx| {
                                this.general_kbd_active = false;
                                if this.auto_naming_load_error.is_some() {
                                    this.auto_naming_dropdown_open = false;
                                    this.auto_naming_menu_kbd_active = false;
                                    this.load_auto_naming_settings(true, cx);
                                    cx.notify();
                                    return;
                                }
                                if !this.auto_naming_loaded {
                                    return;
                                }
                                this.auto_naming_dropdown_open = !this.auto_naming_dropdown_open;
                                this.auto_naming_menu_kbd_active =
                                    from_kbd && this.auto_naming_dropdown_open;
                                this.auto_naming_menu_last_pointer = Some(w.mouse_position());
                                if this.auto_naming_dropdown_open {
                                    let snap = this.client.snapshot();
                                    let rows = general_focusable_rows(
                                        is_update_row_actionable(snap.update_state.as_deref()),
                                        is_update_channel_actionable(snap.update_state.as_deref()),
                                        this.logs_fallback_path.is_some(),
                                    );
                                    if let Some(pos) = rows
                                        .iter()
                                        .position(|row| *row == GeneralControlRow::AutoNamingModel)
                                    {
                                        this.general_row_idx = pos;
                                    }
                                    let models = this.available_auto_naming_models(&snap);
                                    let eff = this.effective_auto_naming_settings(&snap);
                                    this.auto_naming_menu_idx =
                                        this.current_auto_naming_menu_index(&eff, &models);
                                    this.auto_naming_menu_scroll.scroll_to_item(
                                        Self::auto_naming_menu_scroll_index(
                                            this.auto_naming_menu_idx,
                                        ),
                                    );
                                    this.suppress_focus_kbd_for = Some(this.general_focus.clone());
                                    this.general_focus.focus(w, cx);
                                }
                                cx.notify();
                            });
                        }),
                        on_select_model: Rc::new(move |model, _, cx| {
                            e_an_select.update(cx, |this, cx| {
                                this.general_kbd_active = false;
                                this.save_auto_naming_model(model, cx);
                            });
                        }),
                        on_menu_mouse_move: Rc::new(move |ev, _, cx| {
                            e_an_move.update(cx, |this, cx| {
                                if this.auto_naming_menu_kbd_active
                                    && pointer_moved_past_threshold(
                                        &mut this.auto_naming_menu_last_pointer,
                                        ev.position,
                                    )
                                {
                                    this.auto_naming_menu_kbd_active = false;
                                    cx.notify();
                                }
                            });
                        }),
                    },
                    mono_family,
                    &palette,
                    GeneralTabKbdProps {
                        focus_handle: self.general_focus.clone(),
                        kbd_active: self.general_kbd_active
                            && self.general_focus.is_focused(window),
                        row_idx: clamped_general_row,
                        tracker: self.general_tracker.clone(),
                        on_key_down: Rc::new(move |ev, w, cx| {
                            e_gen_key.update(cx, |this, cx| this.handle_general_key(ev, w, cx));
                        }),
                        on_mouse_move: Rc::new(move |ev, _w, cx| {
                            e_gen_move.update(cx, |this, cx| {
                                if this.general_kbd_active
                                    && pointer_moved_past_threshold(
                                        &mut this.general_last_pointer,
                                        ev.position,
                                    )
                                {
                                    this.general_kbd_active = false;
                                    cx.notify();
                                }
                            });
                        }),
                    },
                    window,
                    cx,
                    Rc::new(move |theme: ThemeModeDto, _, cx| {
                        e_theme.update(cx, |this, cx| {
                            this.general_kbd_active = false;
                            this.select_theme(theme, cx);
                        });
                    }),
                    Rc::new(move |style: KeyboardFocusStyleDto, _, cx| {
                        e_kbd_style.update(cx, |this, cx| {
                            this.general_kbd_active = false;
                            this.save_keyboard_style(style, cx);
                        });
                    }),
                    Rc::new(move |view: DefaultViewDto, _, cx| {
                        e_default_view.update(cx, |this, cx| {
                            this.general_kbd_active = false;
                            this.save_default_view(view, cx);
                        });
                    }),
                    Rc::new(move |channel: UpdateChannelDto, _, cx| {
                        e_update_channel.update(cx, |this, cx| {
                            this.general_kbd_active = false;
                            this.save_update_channel(channel, cx);
                        });
                    }),
                    Rc::new(move |_, cx| {
                        e_open_logs.update(cx, |this, cx| {
                            this.general_kbd_active = false;
                            this.open_logs_folder(cx);
                        });
                    }),
                    Rc::new(move |_, cx| {
                        e_copy_logs.update(cx, |this, cx| {
                            this.general_kbd_active = false;
                            this.copy_logs_fallback_path(cx);
                        });
                    }),
                    Rc::new(move |_, cx| {
                        e_check.update(cx, |this, cx| {
                            this.general_kbd_active = false;
                            this.trigger_update_check_or_open(cx);
                        });
                    }),
                    Rc::new(move |_, cx| {
                        e_cancel.update(cx, |this, cx| {
                            this.general_kbd_active = false;
                            cx.emit(SettingsViewEvent::CancelUpdate);
                        });
                    }),
                )
                .into_any_element()
            }
            SettingsCategory::Providers => self.providers_tab.clone().into_any_element(),
            SettingsCategory::Preferences => self.preferences_tab.clone().into_any_element(),
            SettingsCategory::Tools => self.tools_tab.clone().into_any_element(),
            SettingsCategory::Capture => self.capture_tab.clone().into_any_element(),
            SettingsCategory::Voice => self.voice_tab.clone().into_any_element(),
            SettingsCategory::Shortcuts => {
                // 跨端修改热键后停留在快捷键页也能即时同步最新配置（P1-26）
                self.capture_tab.update(cx, |tab, cx| {
                    tab.sync_if_stale(cx);
                });
                let e_short_key = entity.clone();
                let e_record = entity.clone();
                let e_reset = entity.clone();
                let (cap_settings, cap_status) = {
                    let t = self.capture_tab.read(cx);
                    (t.settings().clone(), t.status().clone())
                };
                let targets = shortcuts_targets(&cap_settings);
                let active_target = targets
                    .get(self.shortcuts_idx.min(targets.len().saturating_sub(1)))
                    .copied();
                let voice_hotkey_label = crate::voice::hotkey::format_voice_hotkey_label(
                    &self.voice_tab.read(cx).settings().hotkey,
                );
                render_shortcuts_tab(
                    ShortcutsCaptureProps {
                        settings: &cap_settings,
                        status: &cap_status,
                        recording_field: self.recording_hotkey,
                        on_toggle_record: Rc::new(move |field, w, cx| {
                            e_record.update(cx, |this, cx| {
                                this.shortcuts_kbd_active = false;
                                if this.recording_hotkey == Some(field) {
                                    this.recording_hotkey = None;
                                } else {
                                    this.recording_hotkey = Some(field);
                                    this.suppress_focus_kbd_for =
                                        Some(this.shortcuts_focus.clone());
                                    this.shortcuts_focus.focus(w, cx);
                                }
                                cx.notify();
                            });
                        }),
                        on_reset_defaults: Rc::new(move |_, cx| {
                            e_reset.update(cx, |this, cx| {
                                this.shortcuts_kbd_active = false;
                                this.recording_hotkey = None;
                                this.shortcuts_idx = 0;
                                this.capture_tab.update(cx, |tab, cx| {
                                    tab.patch_settings_external(
                                        serde_json::json!({
                                            "regionHotkey": "F1",
                                            "quickHotkey": "LCtrl+RCtrl",
                                        }),
                                        Some("已恢复默认截图快捷键。".to_owned()),
                                        cx,
                                    );
                                });
                                cx.notify();
                            });
                        }),
                        tracker: self.shortcuts_tracker.clone(),
                        active_target,
                    },
                    &voice_hotkey_label,
                    mono_family,
                    &palette,
                    &self.shortcuts_focus,
                    self.shortcuts_kbd_active && self.shortcuts_focus.is_focused(window),
                    kbd_style,
                    Rc::new(move |ev, w, cx| {
                        e_short_key.update(cx, |this, cx| this.handle_shortcuts_key(ev, w, cx));
                    }),
                    window,
                    cx,
                )
                .into_any_element()
            }
        };

        let (opacity, offset) = self.page_slide.sample(window, cx);
        let content_wrap = div()
            .relative()
            .left(offset)
            .w_full()
            .opacity(opacity)
            .child(content_el);

        let e_back = entity.clone();
        div()
            .id("settings-view-vpwaf")
            .test_support()
            .a11y_region("settings-view", "设置")
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                this.consume_composing_escape(window, cx);
            }))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if this.category == SettingsCategory::Shortcuts && this.recording_hotkey.is_some() {
                    window.prevent_default();
                    this.handle_shortcuts_key(ev, window, cx);
                    return;
                }
                if this.category == SettingsCategory::Capture
                    && this.capture_tab.read(cx).is_recording_hotkey()
                {
                    let handled = this
                        .capture_tab
                        .update(cx, |tab, cx| tab.handle_recorded_hotkey(ev, window, cx));
                    if handled {
                        cx.stop_propagation();
                        window.prevent_default();
                        return;
                    }
                }
                if this.category == SettingsCategory::Voice
                    && this.voice_tab.read(cx).is_recording_hotkey()
                {
                    let handled = this
                        .voice_tab
                        .update(cx, |tab, cx| tab.handle_recorded_hotkey(ev, window, cx));
                    if handled {
                        cx.stop_propagation();
                        window.prevent_default();
                        return;
                    }
                }
                if ev.keystroke.key.as_str() == "tab"
                    && !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.alt
                    && !ev.keystroke.modifiers.platform
                {
                    if this.is_any_input_composing(window, cx) {
                        cx.stop_propagation();
                        window.prevent_default();
                    } else {
                        this.suppress_focus_kbd_for = None;
                    }
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                let mut changed = false;
                if this.tab_kbd_active
                    && pointer_moved_past_threshold(&mut this.tab_last_pointer, ev.position)
                {
                    this.tab_kbd_active = false;
                    changed = true;
                }
                if this.shortcuts_kbd_active
                    && pointer_moved_past_threshold(&mut this.shortcuts_last_pointer, ev.position)
                {
                    this.shortcuts_kbd_active = false;
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
            }))
            .child(render_subpage_header_xwjof(
                "settings-subpage-header",
                IconName::Settings,
                "设置",
                None,
                Some(Rc::new(move |_, cx| {
                    e_back.update(cx, |_, cx| cx.emit(SettingsViewEvent::NavigateBack));
                })),
                &palette,
                window,
                cx,
            ))
            .child(smooth_wheel_scroll(
                &self.body_scroll,
                &self.body_smooth_scroll,
                cx.reduce_motion(),
                div()
                    .id("settings-scroll-body")
                    .track_scroll(&self.body_scroll)
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .on_scroll(cx.listener(|this, _, window, cx| {
                        this.dismiss_dropdowns_on_scroll(window, cx);
                    }))
                    .px(layout::SUBPAGE_HORIZONTAL_INSET)
                    .py(space::GROUP)
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(
                        div()
                            .w_full()
                            .max_w(layout::CENTER_COLUMN_MAX_WIDTH)
                            .flex()
                            .flex_col()
                            .gap(px(20.0))
                            .child(tab_bar)
                            .child(content_wrap),
                    ),
            ))
    }
}
