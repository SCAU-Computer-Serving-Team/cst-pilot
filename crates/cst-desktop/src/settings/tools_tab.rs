use std::rc::Rc;

use cst_client::{ClientHandle, WebSearchSettingsDto};
use gpui::{FocusHandle, KeyDownEvent, MouseMoveEvent, Pixels, Point, ScrollHandle, point};
use gpui_kit::assets::IconName;
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::Icon;
use gpui_kit::component::input::{Input, InputContentType, InputEvent, InputState};
use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Subscription,
    TestSupportExt, Window, div, px,
};
use serde_json::{Map, Value, json};
use zeroize::Zeroizing;

use crate::accessibility::A11yElementExt as _;
use crate::theme::kbd_focus::{
    KbdDynamicBoundsTracker, KbdDynamicSpec, KbdRailPlacement, KbdTone,
    pointer_moved_past_threshold, render_gliding_dynamic_indicator,
    scroll_dynamic_target_into_view,
};
use crate::theme::{
    DesktopPalette, DesktopThemeGlobal, apply_scale, cjk_inline_label, height, motion, radius,
    scale, space,
};

const DEEP_TIMEOUT_OPTIONS: [(u64, &str); 4] = [
    (45_000, "45s"),
    (60_000, "60s"),
    (90_000, "90s"),
    (120_000, "120s"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolsSubpage {
    Exa,
    Deepseek,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolsMainTarget {
    EnabledChip,
    TunChip,
    ProviderRow(usize),
    ProviderUp(usize),
    ProviderDown(usize),
    ProviderConfig(usize),
    CodemodeChip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolsSubTarget {
    Back,
    BaseUrlInput,
    ReuseModelKey,
    ApiKeyInput,
    TestKey,
    EditKeyToggle,
    ClearKey,
    ExaDeepToggle,
    ExaDeepType,
    ExaDeepTimeout,
    CancelBtn,
    SaveBtn,
}

#[derive(Debug, Clone)]
pub enum ToolsTabEvent {
    ReturnToTabBar,
    Notice(String),
    ErrorMessage(String),
}

pub struct ToolsTabView {
    client: ClientHandle,
    body_scroll: ScrollHandle,
    settings: WebSearchSettingsDto,
    codemode_enabled: bool,
    loaded: bool,
    loading: bool,
    load_error: Option<SharedString>,
    saving: bool,
    testing: bool,
    observed_ws_rev: u64,
    subpage: Option<ToolsSubpage>,
    return_provider_idx: usize,
    base_url_input: Entity<InputState>,
    api_key_input: Entity<InputState>,
    editing_key: bool,
    clear_api_key: bool,
    exa_deep_enabled: bool,
    exa_deep_type: String,
    exa_deep_timeout_ms: u64,
    ds_reuse_model_key: bool,
    form_error: Option<SharedString>,
    main_focus: FocusHandle,
    main_selected_target: ToolsMainTarget,
    main_kbd_active: bool,
    main_last_pointer: Option<Point<Pixels>>,
    main_tracker: KbdDynamicBoundsTracker,
    sub_focus: FocusHandle,
    sub_selected_target: ToolsSubTarget,
    sub_kbd_active: bool,
    sub_last_pointer: Option<Point<Pixels>>,
    sub_tracker: KbdDynamicBoundsTracker,
    page_slide: motion::PageSlide,
    generation: u64,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ToolsTabEvent> for ToolsTabView {}

impl ToolsTabView {
    pub fn new(
        client: ClientHandle,
        body_scroll: ScrollHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let base_url_input = cx.new(|cx| InputState::new(window, cx).placeholder("https://..."));
        let api_key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("输入 API 密钥…")
                .masked(true)
        });
        let main_focus = cx.focus_handle().tab_stop(true);
        let sub_focus = cx.focus_handle().tab_stop(true);
        let observed_ws_rev = client.snapshot().web_search_revision;

        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(
            &api_key_input,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    if !this.api_key_input.read(cx).value().trim().is_empty() {
                        this.clear_api_key = false;
                    }
                    this.form_error = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. }
                    if this.subpage.is_some()
                        && !crate::sessions::input_is_composing(
                            &this.api_key_input,
                            window,
                            cx,
                        ) =>
                {
                    this.exit_sub_input_mode(ToolsSubTarget::ApiKeyInput, window, cx);
                }
                _ => {}
            },
        ));
        subs.push(cx.subscribe_in(
            &base_url_input,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    if this.subpage == Some(ToolsSubpage::Deepseek)
                        && !is_official_deepseek_url(this.base_url_input.read(cx).value().trim())
                    {
                        this.ds_reuse_model_key = false;
                    }
                    this.form_error = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. }
                    if this.subpage.is_some()
                        && !crate::sessions::input_is_composing(
                            &this.base_url_input,
                            window,
                            cx,
                        ) =>
                {
                    this.exit_sub_input_mode(ToolsSubTarget::BaseUrlInput, window, cx);
                }
                _ => {}
            },
        ));
        subs.push(cx.on_blur(&main_focus, window, |this, _, cx| {
            if this.main_kbd_active {
                this.main_kbd_active = false;
                cx.notify();
            }
        }));
        subs.push(cx.on_blur(&sub_focus, window, |this, _, cx| {
            if this.sub_kbd_active {
                this.sub_kbd_active = false;
                cx.notify();
            }
        }));

        Self {
            client,
            body_scroll,
            settings: WebSearchSettingsDto::default(),
            codemode_enabled: true,
            loaded: false,
            loading: false,
            load_error: None,
            saving: false,
            testing: false,
            observed_ws_rev,
            subpage: None,
            return_provider_idx: 0,
            base_url_input,
            api_key_input,
            editing_key: false,
            clear_api_key: false,
            exa_deep_enabled: false,
            exa_deep_type: "deep".to_owned(),
            exa_deep_timeout_ms: 60_000,
            ds_reuse_model_key: true,
            form_error: None,
            main_focus,
            main_selected_target: ToolsMainTarget::EnabledChip,
            main_kbd_active: false,
            main_last_pointer: None,
            main_tracker: KbdDynamicBoundsTracker::new(),
            sub_focus,
            sub_selected_target: ToolsSubTarget::Back,
            sub_kbd_active: false,
            sub_last_pointer: None,
            sub_tracker: KbdDynamicBoundsTracker::new(),
            page_slide: motion::PageSlide::default(),
            generation: 0,
            _subscriptions: subs,
        }
    }

    pub fn reload_settings(&mut self, cx: &mut Context<Self>) {
        if self.loading || self.saving {
            return;
        }
        self.loading = true;
        self.observed_ws_rev = self.client.snapshot().web_search_revision;
        self.load_error = None;
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let (ws_res, cm_res) = tokio::join!(
                client.get_web_search_settings(),
                client.get_codemode_settings()
            );
            let _ = weak.update(cx, |this, cx| {
                this.loading = false;
                match (ws_res, cm_res) {
                    (Ok(dto), Ok(cm)) => {
                        this.settings = normalize_dto(dto);
                        this.codemode_enabled = cm.enabled;
                        this.loaded = true;
                    }
                    (Err(error), _) | (_, Err(error)) => {
                        this.load_error = Some(error.to_string().into())
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    #[cfg(feature = "test-support")]
    pub fn has_pending_settings_request(&self) -> bool {
        self.loading || self.saving
    }

    pub fn is_main_kbd_active(&self) -> bool {
        self.main_kbd_active
    }

    pub fn is_sub_kbd_active(&self) -> bool {
        self.sub_kbd_active
    }

    pub fn active_subpage(&self) -> Option<ToolsSubpage> {
        self.subpage
    }

    pub fn focus_from_tabbar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.subpage.is_some() {
            self.sub_selected_target = ToolsSubTarget::Back;
            self.sub_kbd_active = true;
            self.sub_last_pointer = Some(window.mouse_position());
            self.sub_focus.focus(window, cx);
        } else {
            self.main_selected_target = ToolsMainTarget::EnabledChip;
            self.main_kbd_active = true;
            self.main_last_pointer = Some(window.mouse_position());
            self.main_focus.focus(window, cx);
        }
        cx.notify();
    }

    pub fn is_any_input_composing(&self, window: &mut Window, cx: &mut gpui::App) -> bool {
        if self.subpage.is_none() {
            return false;
        }
        crate::sessions::input_is_composing(&self.base_url_input, window, cx)
            || crate::sessions::input_is_composing(&self.api_key_input, window, cx)
    }

    pub fn consume_composing_escape(&self, window: &mut Window, cx: &mut gpui::App) {
        if self.subpage.is_some() {
            crate::sessions::consume_composing_escape(&self.base_url_input, window, cx);
            crate::sessions::consume_composing_escape(&self.api_key_input, window, cx);
        }
    }

    fn exit_sub_input_mode(
        &mut self,
        target: ToolsSubTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if target == ToolsSubTarget::ApiKeyInput
            && self.api_key_input.read(cx).value().trim().is_empty()
        {
            self.editing_key = false;
        }
        self.sub_selected_target = target;
        self.sub_kbd_active = true;
        self.sub_last_pointer = Some(window.mouse_position());
        self.sub_focus.focus(window, cx);
        cx.notify();
    }

    pub fn dismiss_topmost(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.subpage.is_some() {
            if self
                .base_url_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            {
                self.exit_sub_input_mode(ToolsSubTarget::BaseUrlInput, window, cx);
                return true;
            }
            if self
                .api_key_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            {
                self.exit_sub_input_mode(ToolsSubTarget::ApiKeyInput, window, cx);
                return true;
            }
            self.close_subpage_with_mode(true, window, cx);
            return true;
        }
        false
    }

    fn open_subpage_with_mode(
        &mut self,
        page: ToolsSubpage,
        from_keyboard: bool,
        provider_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.generation = self.generation.wrapping_add(1);
        self.subpage = Some(page);
        self.return_provider_idx = provider_idx;
        self.editing_key = false;
        self.clear_api_key = false;
        self.testing = false;
        self.form_error = None;
        self.main_kbd_active = false;
        self.sub_selected_target = ToolsSubTarget::BaseUrlInput;
        self.sub_kbd_active = from_keyboard;
        self.sub_last_pointer = from_keyboard.then(|| window.mouse_position());
        self.page_slide.start(1.0, cx);
        self.body_scroll.set_offset(point(px(0.0), px(0.0)));

        let base_url = match page {
            ToolsSubpage::Exa => {
                self.exa_deep_enabled = self.settings.providers.exa.deep_search_enabled
                    && self.settings.providers.exa.has_api_key;
                self.exa_deep_type = if self.settings.providers.exa.deep_type == "deep-lite" {
                    "deep-lite".to_owned()
                } else {
                    "deep".to_owned()
                };
                self.exa_deep_timeout_ms = self.settings.deep_timeout_ms;
                if self.settings.providers.exa.base_url.trim().is_empty() {
                    "https://api.exa.ai".to_owned()
                } else {
                    self.settings.providers.exa.base_url.clone()
                }
            }
            ToolsSubpage::Deepseek => {
                self.ds_reuse_model_key = self.settings.providers.deepseek.reuse_model_api_key;
                if self.settings.providers.deepseek.base_url.trim().is_empty() {
                    "https://api.deepseek.com".to_owned()
                } else {
                    self.settings.providers.deepseek.base_url.clone()
                }
            }
        };
        self.base_url_input
            .update(cx, |i, cx| i.set_value(base_url, window, cx));
        self.api_key_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.sub_focus.focus(window, cx);
        cx.notify();
    }

    fn close_subpage_with_mode(
        &mut self,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.generation = self.generation.wrapping_add(1);
        self.subpage = None;
        self.editing_key = false;
        self.clear_api_key = false;
        self.testing = false;
        self.form_error = None;
        self.sub_kbd_active = false;
        self.api_key_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.page_slide.start(-1.0, cx);
        self.body_scroll.set_offset(point(px(0.0), px(0.0)));
        let max_p = self.settings.provider_order.len().saturating_sub(1);
        self.main_selected_target =
            ToolsMainTarget::ProviderRow(self.return_provider_idx.min(max_p));
        self.main_kbd_active = from_keyboard;
        self.main_last_pointer = from_keyboard.then(|| window.mouse_position());
        self.main_focus.focus(window, cx);
        cx.notify();
    }

    fn patch_immediate(
        &mut self,
        patch: Value,
        notice: Option<&'static str>,
        rollback: Option<WebSearchSettingsDto>,
        cx: &mut Context<Self>,
    ) {
        if self.saving {
            return;
        }
        self.saving = true;
        cx.notify();
        let client = self.client.clone();
        let notice = notice.map(str::to_owned);
        cx.spawn(async move |weak, cx| {
            let res = client.patch_web_search_settings(patch).await;
            let _ = weak.update(cx, |this, cx| {
                this.saving = false;
                match res {
                    Ok(saved) => {
                        this.settings = normalize_dto(saved);
                        this.loaded = true;
                        if let Some(msg) = notice {
                            cx.emit(ToolsTabEvent::Notice(msg));
                        }
                    }
                    Err(err) => {
                        if let Some(prev) = rollback {
                            this.settings = prev;
                        }
                        cx.emit(ToolsTabEvent::ErrorMessage(err.to_string()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.saving || self.settings.enabled == enabled {
            return;
        }
        let prev = self.settings.clone();
        self.settings.enabled = enabled;
        self.patch_immediate(json!({ "enabled": enabled }), None, Some(prev), cx);
    }

    fn toggle_codemode_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.saving
            || self.loading
            || self.load_error.is_some()
            || self.codemode_enabled == enabled
        {
            return;
        }
        let prev = self.codemode_enabled;
        self.codemode_enabled = enabled;
        self.saving = true;
        cx.notify();
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let res = client.patch_codemode_settings(enabled).await;
            let _ = weak.update(cx, |this, cx| {
                this.saving = false;
                match res {
                    Ok(saved) => {
                        this.codemode_enabled = saved.enabled;
                    }
                    Err(err) => {
                        this.codemode_enabled = prev;
                        cx.emit(ToolsTabEvent::ErrorMessage(err.to_string()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_tun_allow(&mut self, allow: bool, cx: &mut Context<Self>) {
        let currently_allowed = !self.settings.ssrf.allow_ranges.is_empty();
        if self.saving || currently_allowed == allow {
            return;
        }
        let prev = self.settings.clone();
        let ranges: Vec<String> = if allow {
            vec!["198.18.0.0/15".to_owned()]
        } else {
            Vec::new()
        };
        self.settings.ssrf.allow_ranges = ranges.clone();
        self.patch_immediate(
            json!({ "ssrf": { "allowRanges": ranges } }),
            None,
            Some(prev),
            cx,
        );
    }

    fn toggle_provider_enabled(&mut self, provider_id: &str, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let prev = self.settings.clone();
        let next = match provider_id {
            "exa" => {
                self.settings.providers.exa.enabled = !self.settings.providers.exa.enabled;
                self.settings.providers.exa.enabled
            }
            "deepseek" => {
                self.settings.providers.deepseek.enabled =
                    !self.settings.providers.deepseek.enabled;
                self.settings.providers.deepseek.enabled
            }
            _ => return,
        };
        self.patch_immediate(
            json!({ "providers": { provider_id: { "enabled": next } } }),
            None,
            Some(prev),
            cx,
        );
    }

    fn move_provider(&mut self, idx: usize, delta: isize, cx: &mut Context<Self>) -> Option<usize> {
        if self.saving {
            return None;
        }
        let len = self.settings.provider_order.len();
        let target = idx as isize + delta;
        if target < 0 || (target as usize) >= len {
            return None;
        }
        let target = target as usize;
        let prev = self.settings.clone();
        self.settings.provider_order.swap(idx, target);
        let order = self.settings.provider_order.clone();
        self.patch_immediate(json!({ "providerOrder": order }), None, Some(prev), cx);
        Some(target)
    }

    fn has_effective_exa_key(&self, cx: &gpui::App) -> bool {
        let draft_non_empty = !self.api_key_input.read(cx).value().trim().is_empty();
        if draft_non_empty {
            true
        } else if self.clear_api_key {
            false
        } else {
            self.settings.providers.exa.has_api_key
        }
    }

    fn has_saved_subpage_key(&self, page: ToolsSubpage) -> bool {
        match page {
            ToolsSubpage::Exa => self.settings.providers.exa.has_api_key && !self.clear_api_key,
            ToolsSubpage::Deepseek => {
                self.settings.providers.deepseek.has_api_key && !self.clear_api_key
            }
        }
    }

    fn test_subpage_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.testing || self.saving {
            return;
        }
        let Some(page) = self.subpage else {
            return;
        };
        let provider = match page {
            ToolsSubpage::Exa => "exa",
            ToolsSubpage::Deepseek => "deepseek",
        };
        let raw_key = Zeroizing::new(self.api_key_input.read(cx).value().trim().to_owned());
        let key_opt = (!raw_key.is_empty()).then_some(raw_key);
        let clear_key = self.clear_api_key && key_opt.is_none();
        let base_url = self.base_url_input.read(cx).value().trim().to_owned();
        let base_opt = (!base_url.is_empty()).then_some(base_url);
        let reuse_opt = (page == ToolsSubpage::Deepseek).then_some(self.ds_reuse_model_key);

        self.form_error = None;
        self.testing = true;
        cx.notify();
        let generation = self.generation;
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let res = client
                .test_web_search_provider(
                    provider.to_owned(),
                    key_opt,
                    base_opt,
                    reuse_opt,
                    clear_key,
                )
                .await;
            let _ = weak.update_in(cx, |this, _w, cx| {
                this.testing = false;
                if this.generation != generation {
                    cx.notify();
                    return;
                }
                match res {
                    Ok(probe) if probe.ok => {
                        this.form_error = None;
                        cx.emit(ToolsTabEvent::Notice(format!(
                            "{}（{} ms）",
                            probe.message, probe.latency_ms
                        )));
                    }
                    Ok(probe) => {
                        this.form_error = Some(
                            if probe.message.is_empty() {
                                "连接测试失败，请检查配置。".to_owned()
                            } else {
                                probe.message
                            }
                            .into(),
                        );
                    }
                    Err(err) => {
                        this.form_error = Some(err.to_string().into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_subpage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let Some(page) = self.subpage else {
            return;
        };
        let from_kbd = self.sub_kbd_active;
        let base_url = self.base_url_input.read(cx).value().trim().to_owned();
        let new_key = Zeroizing::new(self.api_key_input.read(cx).value().trim().to_owned());

        let mut root = Map::new();
        let mut provider_obj = Map::new();
        if !base_url.is_empty() {
            provider_obj.insert("baseUrl".into(), json!(base_url));
        }
        if self.clear_api_key {
            provider_obj.insert("clearApiKey".into(), json!(true));
        } else if !new_key.is_empty() {
            provider_obj.insert("apiKey".into(), json!(new_key.as_str()));
        }

        match page {
            ToolsSubpage::Exa => {
                let effective_has_key = self.has_effective_exa_key(cx);
                let deep_enabled = effective_has_key && self.exa_deep_enabled;
                provider_obj.insert("deepSearchEnabled".into(), json!(deep_enabled));
                if deep_enabled {
                    provider_obj.insert("deepType".into(), json!(self.exa_deep_type.as_str()));
                    root.insert("deepTimeoutMs".into(), json!(self.exa_deep_timeout_ms));
                }
                root.insert(
                    "providers".into(),
                    json!({ "exa": Value::Object(provider_obj) }),
                );
            }
            ToolsSubpage::Deepseek => {
                let official = is_official_deepseek_url(&base_url);
                let reuse = official && self.ds_reuse_model_key;
                provider_obj.insert("reuseModelApiKey".into(), json!(reuse));
                root.insert(
                    "providers".into(),
                    json!({ "deepseek": Value::Object(provider_obj) }),
                );
            }
        }
        drop(new_key);

        self.form_error = None;
        self.saving = true;
        cx.notify();
        let generation = self.generation;
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let res = client.patch_web_search_settings(Value::Object(root)).await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.saving = false;
                if this.generation != generation {
                    cx.notify();
                    return;
                }
                match res {
                    Ok(saved) => {
                        this.settings = normalize_dto(saved);
                        this.loaded = true;
                        this.close_subpage_with_mode(from_kbd, window, cx);
                        cx.emit(ToolsTabEvent::Notice("工具配置已保存。".into()));
                    }
                    Err(err) => {
                        this.form_error = Some(err.to_string().into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn build_main_stops(&self) -> Vec<(usize, ToolsMainTarget)> {
        let mut stops = vec![
            (0, ToolsMainTarget::EnabledChip),
            (1, ToolsMainTarget::TunChip),
        ];
        let total = self.settings.provider_order.len();
        for idx in 0..total {
            let g = 2 + idx;
            stops.push((g, ToolsMainTarget::ProviderRow(idx)));
            if idx > 0 {
                stops.push((g, ToolsMainTarget::ProviderUp(idx)));
            }
            if idx + 1 < total {
                stops.push((g, ToolsMainTarget::ProviderDown(idx)));
            }
            stops.push((g, ToolsMainTarget::ProviderConfig(idx)));
        }
        stops.push((2 + total, ToolsMainTarget::CodemodeChip));
        stops
    }

    fn main_spec_for_target(&self, target: ToolsMainTarget) -> KbdDynamicSpec {
        let allow_tun = !self.settings.ssrf.allow_ranges.is_empty();
        match target {
            ToolsMainTarget::EnabledChip => KbdDynamicSpec::control(
                if self.settings.enabled {
                    "tools-enabled-on"
                } else {
                    "tools-enabled-off"
                },
                KbdRailPlacement::BottomCenter,
            ),
            ToolsMainTarget::TunChip => KbdDynamicSpec::control(
                if allow_tun {
                    "tools-tun-on"
                } else {
                    "tools-tun-off"
                },
                KbdRailPlacement::BottomCenter,
            ),
            ToolsMainTarget::ProviderRow(idx) => {
                KbdDynamicSpec::hairline_row(format!("tools-row-prov-{idx}"))
            }
            ToolsMainTarget::ProviderUp(idx) => KbdDynamicSpec::control(
                format!("tools-prov-up-{idx}"),
                KbdRailPlacement::BottomCenter,
            ),
            ToolsMainTarget::ProviderDown(idx) => KbdDynamicSpec::control(
                format!("tools-prov-down-{idx}"),
                KbdRailPlacement::BottomCenter,
            ),
            ToolsMainTarget::ProviderConfig(idx) => KbdDynamicSpec::control(
                format!("tools-prov-cfg-{idx}"),
                KbdRailPlacement::LeftOutside,
            ),
            ToolsMainTarget::CodemodeChip => KbdDynamicSpec::control(
                if self.codemode_enabled {
                    "tools-codemode-on"
                } else {
                    "tools-codemode-off"
                },
                KbdRailPlacement::BottomCenter,
            ),
        }
    }

    fn main_scroll_key(&self, target: ToolsMainTarget) -> String {
        match target {
            ToolsMainTarget::EnabledChip => "tools-row-enabled".to_owned(),
            ToolsMainTarget::TunChip => "tools-row-tun".to_owned(),
            ToolsMainTarget::ProviderRow(idx)
            | ToolsMainTarget::ProviderUp(idx)
            | ToolsMainTarget::ProviderDown(idx)
            | ToolsMainTarget::ProviderConfig(idx) => format!("tools-row-prov-{idx}"),
            ToolsMainTarget::CodemodeChip => "tools-row-codemode".to_owned(),
        }
    }

    fn handle_main_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.main_focus.is_focused(window) {
            return;
        }
        let key = ev.keystroke.key.as_str();
        let alt_only = ev.keystroke.modifiers.alt
            && !ev.keystroke.modifiers.control
            && !ev.keystroke.modifiers.shift
            && !ev.keystroke.modifiers.platform;
        if alt_only && matches!(key, "up" | "down") && !ev.is_held {
            let p_idx = match self.main_selected_target {
                ToolsMainTarget::ProviderRow(i)
                | ToolsMainTarget::ProviderUp(i)
                | ToolsMainTarget::ProviderDown(i)
                | ToolsMainTarget::ProviderConfig(i) => Some(i),
                _ => None,
            };
            if let Some(idx) = p_idx {
                let delta = if key == "up" { -1 } else { 1 };
                if let Some(next_idx) = self.move_provider(idx, delta, cx) {
                    self.main_selected_target = ToolsMainTarget::ProviderRow(next_idx);
                    self.main_kbd_active = true;
                    self.main_last_pointer = Some(window.mouse_position());
                    scroll_dynamic_target_into_view(
                        &self.body_scroll,
                        &self.main_tracker,
                        self.main_scroll_key(self.main_selected_target),
                        16.0,
                        window,
                    );
                }
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }
        if ev.keystroke.modifiers != gpui::Modifiers::default() {
            return;
        }

        let stops = self.build_main_stops();
        if stops.is_empty() {
            return;
        }
        let cur = stops
            .iter()
            .position(|(_, t)| *t == self.main_selected_target)
            .unwrap_or(0);
        let (cur_group, cur_target) = stops[cur];

        let move_to =
            |this: &mut Self, target: ToolsMainTarget, w: &mut Window, cx: &mut Context<Self>| {
                this.main_selected_target = target;
                this.main_kbd_active = true;
                this.main_last_pointer = Some(w.mouse_position());
                scroll_dynamic_target_into_view(
                    &this.body_scroll,
                    &this.main_tracker,
                    this.main_scroll_key(target),
                    16.0,
                    w,
                );
                cx.stop_propagation();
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
                    self.main_kbd_active = false;
                    cx.stop_propagation();
                    cx.emit(ToolsTabEvent::ReturnToTabBar);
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
            "left" => match cur_target {
                ToolsMainTarget::EnabledChip => {
                    self.main_kbd_active = true;
                    self.main_last_pointer = Some(window.mouse_position());
                    self.toggle_enabled(true, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
                ToolsMainTarget::TunChip => {
                    self.main_kbd_active = true;
                    self.main_last_pointer = Some(window.mouse_position());
                    self.toggle_tun_allow(true, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
                ToolsMainTarget::CodemodeChip => {
                    self.main_kbd_active = true;
                    self.main_last_pointer = Some(window.mouse_position());
                    self.toggle_codemode_enabled(true, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
                _ => {
                    if cur > 0 && stops[cur - 1].0 == cur_group {
                        move_to(self, stops[cur - 1].1, window, cx);
                    }
                }
            },
            "right" => match cur_target {
                ToolsMainTarget::EnabledChip => {
                    self.main_kbd_active = true;
                    self.main_last_pointer = Some(window.mouse_position());
                    self.toggle_enabled(false, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
                ToolsMainTarget::TunChip => {
                    self.main_kbd_active = true;
                    self.main_last_pointer = Some(window.mouse_position());
                    self.toggle_tun_allow(false, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
                ToolsMainTarget::CodemodeChip => {
                    self.main_kbd_active = true;
                    self.main_last_pointer = Some(window.mouse_position());
                    self.toggle_codemode_enabled(false, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
                _ => {
                    if cur + 1 < stops.len() && stops[cur + 1].0 == cur_group {
                        move_to(self, stops[cur + 1].1, window, cx);
                    }
                }
            },
            "home" => {
                move_to(self, stops[0].1, window, cx);
            }
            "end" => {
                move_to(self, stops[stops.len() - 1].1, window, cx);
            }
            "enter" | "space" if !ev.is_held => {
                let is_space = key == "space";
                self.main_kbd_active = true;
                self.main_last_pointer = Some(window.mouse_position());
                match cur_target {
                    ToolsMainTarget::EnabledChip => {
                        self.toggle_enabled(!self.settings.enabled, cx);
                    }
                    ToolsMainTarget::TunChip => {
                        self.toggle_tun_allow(self.settings.ssrf.allow_ranges.is_empty(), cx);
                    }
                    ToolsMainTarget::CodemodeChip => {
                        self.toggle_codemode_enabled(!self.codemode_enabled, cx);
                    }
                    ToolsMainTarget::ProviderRow(idx) => {
                        if let Some(pid) = self.settings.provider_order.get(idx).cloned() {
                            if is_space {
                                self.toggle_provider_enabled(&pid, cx);
                            } else {
                                let page = if pid == "deepseek" {
                                    ToolsSubpage::Deepseek
                                } else {
                                    ToolsSubpage::Exa
                                };
                                self.open_subpage_with_mode(page, true, idx, window, cx);
                            }
                        }
                    }
                    ToolsMainTarget::ProviderUp(idx) => {
                        if let Some(next_idx) = self.move_provider(idx, -1, cx) {
                            self.main_selected_target = if next_idx > 0 {
                                ToolsMainTarget::ProviderUp(next_idx)
                            } else {
                                ToolsMainTarget::ProviderRow(next_idx)
                            };
                        }
                    }
                    ToolsMainTarget::ProviderDown(idx) => {
                        let total = self.settings.provider_order.len();
                        if let Some(next_idx) = self.move_provider(idx, 1, cx) {
                            self.main_selected_target = if next_idx + 1 < total {
                                ToolsMainTarget::ProviderDown(next_idx)
                            } else {
                                ToolsMainTarget::ProviderRow(next_idx)
                            };
                        }
                    }
                    ToolsMainTarget::ProviderConfig(idx) => {
                        if let Some(pid) = self.settings.provider_order.get(idx).cloned() {
                            let page = if pid == "deepseek" {
                                ToolsSubpage::Deepseek
                            } else {
                                ToolsSubpage::Exa
                            };
                            self.open_subpage_with_mode(page, true, idx, window, cx);
                        }
                    }
                }
                cx.stop_propagation();
                cx.notify();
            }
            _ => {}
        }
    }

    fn build_sub_stops(&self, page: ToolsSubpage, cx: &gpui::App) -> Vec<(usize, ToolsSubTarget)> {
        let mut stops = Vec::new();
        let mut g = 0usize;
        let mut push_group = |items: &[ToolsSubTarget]| {
            if !items.is_empty() {
                let group = g;
                g += 1;
                for &item in items {
                    stops.push((group, item));
                }
            }
        };

        push_group(&[ToolsSubTarget::Back]);
        push_group(&[ToolsSubTarget::BaseUrlInput]);
        if page == ToolsSubpage::Deepseek {
            push_group(&[ToolsSubTarget::ReuseModelKey]);
        }
        let mut key_group = vec![
            ToolsSubTarget::ApiKeyInput,
            ToolsSubTarget::TestKey,
            ToolsSubTarget::EditKeyToggle,
        ];
        if self.has_saved_subpage_key(page) {
            key_group.push(ToolsSubTarget::ClearKey);
        }
        push_group(&key_group);

        if page == ToolsSubpage::Exa {
            push_group(&[ToolsSubTarget::ExaDeepToggle]);
            if self.has_effective_exa_key(cx) && self.exa_deep_enabled {
                push_group(&[ToolsSubTarget::ExaDeepType]);
                push_group(&[ToolsSubTarget::ExaDeepTimeout]);
            }
        }
        push_group(&[ToolsSubTarget::CancelBtn, ToolsSubTarget::SaveBtn]);
        stops
    }

    fn sub_spec_for_target(&self, target: ToolsSubTarget) -> KbdDynamicSpec {
        match target {
            ToolsSubTarget::Back => {
                KbdDynamicSpec::control("tools-sub-back", KbdRailPlacement::BottomCenter)
            }
            ToolsSubTarget::BaseUrlInput => KbdDynamicSpec::hairline_row("tools-sub-url-row"),
            ToolsSubTarget::ReuseModelKey => KbdDynamicSpec::hairline_row("tools-sub-reuse-row"),
            ToolsSubTarget::ApiKeyInput => KbdDynamicSpec::hairline_row("tools-sub-key-row"),
            ToolsSubTarget::TestKey => {
                KbdDynamicSpec::control("tools-sub-test", KbdRailPlacement::LeftOutside)
            }
            ToolsSubTarget::EditKeyToggle => {
                KbdDynamicSpec::control("tools-sub-edit", KbdRailPlacement::LeftOutside)
            }
            ToolsSubTarget::ClearKey => {
                KbdDynamicSpec::control("tools-sub-clear", KbdRailPlacement::LeftOutside)
                    .with_tone(KbdTone::Danger)
            }
            ToolsSubTarget::ExaDeepToggle => KbdDynamicSpec::hairline_row("tools-sub-deep-row"),
            ToolsSubTarget::ExaDeepType => KbdDynamicSpec::control(
                if self.exa_deep_type == "deep-lite" {
                    "tools-sub-deep-lite"
                } else {
                    "tools-sub-deep-std"
                },
                KbdRailPlacement::BottomCenter,
            ),
            ToolsSubTarget::ExaDeepTimeout => KbdDynamicSpec::control(
                format!("tools-sub-to-{}", self.exa_deep_timeout_ms),
                KbdRailPlacement::BottomCenter,
            ),
            ToolsSubTarget::CancelBtn => {
                KbdDynamicSpec::control("tools-sub-cancel", KbdRailPlacement::BottomCenter)
            }
            ToolsSubTarget::SaveBtn => {
                KbdDynamicSpec::control("tools-sub-save", KbdRailPlacement::BottomCenter)
                    .with_tone(KbdTone::Accent)
            }
        }
    }

    fn sub_scroll_key(&self, target: ToolsSubTarget) -> String {
        match target {
            ToolsSubTarget::Back => "tools-sub-back".to_owned(),
            ToolsSubTarget::BaseUrlInput => "tools-sub-url-row".to_owned(),
            ToolsSubTarget::ReuseModelKey => "tools-sub-reuse-row".to_owned(),
            ToolsSubTarget::ApiKeyInput
            | ToolsSubTarget::TestKey
            | ToolsSubTarget::EditKeyToggle
            | ToolsSubTarget::ClearKey => "tools-sub-key-row".to_owned(),
            ToolsSubTarget::ExaDeepToggle => "tools-sub-deep-row".to_owned(),
            ToolsSubTarget::ExaDeepType => "tools-sub-deep-std".to_owned(),
            ToolsSubTarget::ExaDeepTimeout => format!("tools-sub-to-{}", self.exa_deep_timeout_ms),
            ToolsSubTarget::CancelBtn => "tools-sub-cancel".to_owned(),
            ToolsSubTarget::SaveBtn => "tools-sub-save".to_owned(),
        }
    }

    fn handle_sub_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.subpage else {
            return;
        };
        if !self.sub_focus.is_focused(window)
            || ev.keystroke.modifiers != gpui::Modifiers::default()
        {
            return;
        }
        let key = ev.keystroke.key.as_str();
        if !ev.is_held && key == "backspace" {
            cx.stop_propagation();
            self.close_subpage_with_mode(true, window, cx);
            return;
        }

        let stops = self.build_sub_stops(page, cx);
        if stops.is_empty() {
            return;
        }
        let cur = stops
            .iter()
            .position(|(_, t)| *t == self.sub_selected_target)
            .unwrap_or(0);
        let (cur_group, cur_target) = stops[cur];

        let move_to =
            |this: &mut Self, target: ToolsSubTarget, w: &mut Window, cx: &mut Context<Self>| {
                this.sub_selected_target = target;
                this.sub_kbd_active = true;
                this.sub_last_pointer = Some(w.mouse_position());
                scroll_dynamic_target_into_view(
                    &this.body_scroll,
                    &this.sub_tracker,
                    this.sub_scroll_key(target),
                    16.0,
                    w,
                );
                cx.stop_propagation();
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
                    self.sub_kbd_active = false;
                    cx.stop_propagation();
                    cx.emit(ToolsTabEvent::ReturnToTabBar);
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
            "left" => match cur_target {
                ToolsSubTarget::ExaDeepType => {
                    self.exa_deep_type = "deep".to_owned();
                    self.sub_kbd_active = true;
                    self.sub_last_pointer = Some(window.mouse_position());
                    cx.stop_propagation();
                    cx.notify();
                }
                ToolsSubTarget::ExaDeepTimeout => {
                    let idx = DEEP_TIMEOUT_OPTIONS
                        .iter()
                        .position(|(ms, _)| *ms == self.exa_deep_timeout_ms)
                        .unwrap_or(1);
                    if idx > 0 {
                        self.exa_deep_timeout_ms = DEEP_TIMEOUT_OPTIONS[idx - 1].0;
                    }
                    self.sub_kbd_active = true;
                    self.sub_last_pointer = Some(window.mouse_position());
                    cx.stop_propagation();
                    cx.notify();
                }
                _ => {
                    if cur > 0 && stops[cur - 1].0 == cur_group {
                        move_to(self, stops[cur - 1].1, window, cx);
                    }
                }
            },
            "right" => match cur_target {
                ToolsSubTarget::ExaDeepType => {
                    self.exa_deep_type = "deep-lite".to_owned();
                    self.sub_kbd_active = true;
                    self.sub_last_pointer = Some(window.mouse_position());
                    cx.stop_propagation();
                    cx.notify();
                }
                ToolsSubTarget::ExaDeepTimeout => {
                    let idx = DEEP_TIMEOUT_OPTIONS
                        .iter()
                        .position(|(ms, _)| *ms == self.exa_deep_timeout_ms)
                        .unwrap_or(1);
                    if idx + 1 < DEEP_TIMEOUT_OPTIONS.len() {
                        self.exa_deep_timeout_ms = DEEP_TIMEOUT_OPTIONS[idx + 1].0;
                    }
                    self.sub_kbd_active = true;
                    self.sub_last_pointer = Some(window.mouse_position());
                    cx.stop_propagation();
                    cx.notify();
                }
                _ => {
                    if cur + 1 < stops.len() && stops[cur + 1].0 == cur_group {
                        move_to(self, stops[cur + 1].1, window, cx);
                    }
                }
            },
            "home" => {
                move_to(self, stops[0].1, window, cx);
            }
            "end" => {
                move_to(self, stops[stops.len() - 1].1, window, cx);
            }
            "enter" | "space" if !ev.is_held => {
                let is_enter = key == "enter";
                cx.stop_propagation();
                match cur_target {
                    ToolsSubTarget::Back | ToolsSubTarget::CancelBtn => {
                        self.close_subpage_with_mode(true, window, cx);
                    }
                    ToolsSubTarget::BaseUrlInput if is_enter => {
                        self.sub_kbd_active = false;
                        self.base_url_input.update(cx, |i, cx| i.focus(window, cx));
                        cx.notify();
                    }
                    ToolsSubTarget::ReuseModelKey => {
                        if is_official_deepseek_url(self.base_url_input.read(cx).value().trim()) {
                            self.ds_reuse_model_key = !self.ds_reuse_model_key;
                        }
                        self.sub_kbd_active = true;
                        self.sub_last_pointer = Some(window.mouse_position());
                        cx.notify();
                    }
                    ToolsSubTarget::ApiKeyInput if is_enter => {
                        self.editing_key = true;
                        self.sub_kbd_active = false;
                        self.api_key_input.update(cx, |i, cx| i.focus(window, cx));
                        cx.notify();
                    }
                    ToolsSubTarget::TestKey => {
                        self.test_subpage_connection(window, cx);
                    }
                    ToolsSubTarget::EditKeyToggle => {
                        self.editing_key = !self.editing_key;
                        if self.editing_key {
                            self.sub_kbd_active = false;
                            self.sub_selected_target = ToolsSubTarget::ApiKeyInput;
                            self.api_key_input.update(cx, |i, cx| i.focus(window, cx));
                        } else {
                            self.api_key_input
                                .update(cx, |i, cx| i.set_value("", window, cx));
                            self.sub_kbd_active = true;
                            self.sub_last_pointer = Some(window.mouse_position());
                        }
                        cx.notify();
                    }
                    ToolsSubTarget::ClearKey => {
                        self.clear_api_key = true;
                        self.editing_key = false;
                        self.exa_deep_enabled = false;
                        self.api_key_input
                            .update(cx, |i, cx| i.set_value("", window, cx));
                        self.sub_selected_target = ToolsSubTarget::ApiKeyInput;
                        self.sub_kbd_active = true;
                        self.sub_last_pointer = Some(window.mouse_position());
                        cx.notify();
                    }
                    ToolsSubTarget::ExaDeepToggle => {
                        if self.has_effective_exa_key(cx) {
                            self.exa_deep_enabled = !self.exa_deep_enabled;
                        }
                        self.sub_kbd_active = true;
                        self.sub_last_pointer = Some(window.mouse_position());
                        cx.notify();
                    }
                    ToolsSubTarget::ExaDeepType => {
                        self.exa_deep_type = if self.exa_deep_type == "deep-lite" {
                            "deep".to_owned()
                        } else {
                            "deep-lite".to_owned()
                        };
                        self.sub_kbd_active = true;
                        self.sub_last_pointer = Some(window.mouse_position());
                        cx.notify();
                    }
                    ToolsSubTarget::ExaDeepTimeout => {
                        let idx = DEEP_TIMEOUT_OPTIONS
                            .iter()
                            .position(|(ms, _)| *ms == self.exa_deep_timeout_ms)
                            .unwrap_or(1);
                        self.exa_deep_timeout_ms =
                            DEEP_TIMEOUT_OPTIONS[(idx + 1) % DEEP_TIMEOUT_OPTIONS.len()].0;
                        self.sub_kbd_active = true;
                        self.sub_last_pointer = Some(window.mouse_position());
                        cx.notify();
                    }
                    ToolsSubTarget::SaveBtn => {
                        self.save_subpage(window, cx);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn render_chip_pair(
        &self,
        id_prefix: &'static str,
        active_on: bool,
        kbd_active: bool,
        tracker: KbdDynamicBoundsTracker,
        palette: &DesktopPalette,
        on_change: ToggleCallback,
    ) -> impl IntoElement {
        let on_enable = on_change.clone();
        let on_disable = on_change;
        let on_key = SharedString::from(format!("{id_prefix}-on"));
        let off_key = SharedString::from(format!("{id_prefix}-off"));
        div()
            .flex()
            .items_center()
            .gap(space::XS)
            .child(render_light_chip(
                on_key.clone(),
                on_key,
                "开启",
                active_on,
                kbd_active,
                palette,
                tracker.clone(),
                Rc::new(move |w, cx| (on_enable)(true, w, cx)),
            ))
            .child(render_light_chip(
                off_key.clone(),
                off_key,
                "关闭",
                !active_on,
                kbd_active,
                palette,
                tracker,
                Rc::new(move |w, cx| (on_disable)(false, w, cx)),
            ))
    }

    fn render_main_view(
        &mut self,
        palette: &DesktopPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.main_tracker.clear();
        let kbd_active = self.main_kbd_active && self.main_focus.is_focused(window);
        let kbd_style = self.client.snapshot().desktop_settings.keyboard_focus_style;
        let entity = cx.entity();
        let tr_en = self.main_tracker.clone();
        let tr_tun = self.main_tracker.clone();
        let allow_tun = !self.settings.ssrf.allow_ranges.is_empty();

        let e_en = entity.clone();
        let e_tun = entity.clone();

        let mut provider_rows = div().w_full().flex().flex_col();
        let order = self.settings.provider_order.clone();
        let total = order.len();
        for (idx, pid) in order.iter().enumerate() {
            let (title, status, enabled, page) = match pid.as_str() {
                "exa" => {
                    let exa = &self.settings.providers.exa;
                    let st = if !exa.enabled {
                        "已停用"
                    } else if exa.has_api_key && exa.deep_search_enabled {
                        "已配置密钥 · 深度检索已启用"
                    } else if exa.has_api_key {
                        "已配置密钥 · 常规检索"
                    } else {
                        "免费托管 · 免配可用"
                    };
                    ("Exa", st, exa.enabled, ToolsSubpage::Exa)
                }
                "deepseek" => {
                    let ds = &self.settings.providers.deepseek;
                    let st = if !ds.enabled {
                        "已停用"
                    } else if ds.has_api_key {
                        "已配置独立密钥 · 已就绪"
                    } else if ds.reuse_model_api_key && ds.resolved_model_api_key {
                        "复用模型密钥 · 已就绪"
                    } else if ds.reuse_model_api_key {
                        "复用模型密钥 · 未检测到模型密钥"
                    } else {
                        "未配置密钥"
                    };
                    ("DeepSeek 联网搜索", st, ds.enabled, ToolsSubpage::Deepseek)
                }
                _ => continue,
            };

            let is_first = idx == 0;
            let is_last = idx + 1 >= total;
            let tr_row = self.main_tracker.clone();
            let tr_up = self.main_tracker.clone();
            let tr_down = self.main_tracker.clone();
            let tr_cfg = self.main_tracker.clone();
            let row_key = SharedString::from(format!("tools-row-prov-{idx}"));
            let up_key = SharedString::from(format!("tools-prov-up-{idx}"));
            let down_key = SharedString::from(format!("tools-prov-down-{idx}"));
            let cfg_key = SharedString::from(format!("tools-prov-cfg-{idx}"));
            let pid_chk = pid.clone();
            let chk_mark = motion::animated_checkbox_mark(
                format!("tools-prov-chk-{pid}"),
                enabled,
                px(11.0),
                palette.text_on_accent,
                window,
                cx,
            );
            let (chk_bg, chk_border) = motion::animated_checkbox_colors(
                format!("tools-prov-chk-box-{pid}"),
                enabled,
                false,
                palette,
                window,
                cx,
            );
            let flip_scope = SharedString::from("main");
            let flip_y = px(motion::snap_device_px(
                f32::from(motion::flip_row_offset_y(
                    "tools-provider-order",
                    pid,
                    &flip_scope,
                    px(64.0) * idx as f32,
                    window,
                    cx,
                )),
                window.scale_factor(),
            ));
            let (hovered, hover_flag) =
                motion::hairline_hover_state(format!("tools-prov-row-{pid}"), window, cx);
            let hover_t = motion::hairline_hover_progress(
                format!("tools-prov-row-{pid}"),
                hovered && !kbd_active,
                window,
                cx,
            );
            let row_border = if kbd_active {
                palette.border_subtle
            } else {
                motion::lerp_hsla(palette.border_subtle, palette.accent_solid, hover_t)
            };
            let is_row_selected = kbd_active
                && matches!(
                    self.main_selected_target,
                    ToolsMainTarget::ProviderRow(i) | ToolsMainTarget::ProviderConfig(i) if i == idx
                );
            let action_fg = if is_row_selected {
                palette.text_primary
            } else if kbd_active {
                palette.text_secondary
            } else {
                motion::lerp_hsla(palette.text_secondary, palette.text_primary, hover_t)
            };

            provider_rows = provider_rows.child(
                div()
                    .id(SharedString::from(format!("tools-provider-row-{pid}")))
                    .test_support()
                    .a11y_listitem(
                        SharedString::from(format!("tools-provider-row-{pid}")),
                        format!("{title}（{status}）"),
                        enabled,
                    )
                    .relative()
                    .top(flip_y)
                    .w_full()
                    .h(px(64.0))
                    .border_b_1()
                    .border_color(row_border)
                    .flex()
                    .items_center()
                    .gap(space::MD)
                    .on_hover(move |&h, _, cx| {
                        motion::PointerFlag::set(&hover_flag, h, cx);
                    })
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.main_kbd_active = false;
                        this.open_subpage_with_mode(page, false, idx, w, cx);
                    }))
                    .on_prepaint(move |bounds, _, _| tr_row.set(row_key.clone(), bounds))
                    .child(
                        div()
                            .id(SharedString::from(format!("tools-provider-chk-{pid}")))
                            .test_support()
                            .a11y_checkbox(
                                SharedString::from(format!("tools-provider-chk-{pid}")),
                                format!("启用 {title}"),
                                enabled,
                            )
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
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.main_kbd_active = false;
                                this.toggle_provider_enabled(&pid_chk, cx);
                                cx.stop_propagation();
                            }))
                            .children(chk_mark),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(space::XS)
                            .child(
                                apply_scale(div(), scale::BODY_MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child(SharedString::from(title)),
                            )
                            .child(
                                apply_scale(div(), scale::UI)
                                    .text_color(palette.text_secondary)
                                    .child(cjk_inline_label(status)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::LG)
                            .flex_shrink_0()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(space::XS)
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "tools-provider-up-{pid}"
                                            )))
                                            .test_support()
                                            .a11y_button(
                                                SharedString::from(format!(
                                                    "tools-provider-up-{pid}"
                                                )),
                                                format!("上移 {title}"),
                                            )
                                            .w(px(28.0))
                                            .h(px(28.0))
                                            .rounded(radius::CONTROL)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .opacity(if is_first { 0.35 } else { 1.0 })
                                            .hover(move |s| {
                                                if is_first || kbd_active {
                                                    s
                                                } else {
                                                    s.bg(palette.bg_item_hover)
                                                }
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if !is_first {
                                                    this.main_kbd_active = false;
                                                    this.move_provider(idx, -1, cx);
                                                }
                                                cx.stop_propagation();
                                            }))
                                            .on_prepaint(move |bounds, _, _| {
                                                tr_up.set(up_key.clone(), bounds)
                                            })
                                            .child(
                                                Icon::new(IconName::ArrowUp)
                                                    .size(px(14.0))
                                                    .text_color(palette.text_muted),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "tools-provider-down-{pid}"
                                            )))
                                            .test_support()
                                            .a11y_button(
                                                SharedString::from(format!(
                                                    "tools-provider-down-{pid}"
                                                )),
                                                format!("下移 {title}"),
                                            )
                                            .w(px(28.0))
                                            .h(px(28.0))
                                            .rounded(radius::CONTROL)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .opacity(if is_last { 0.35 } else { 1.0 })
                                            .hover(move |s| {
                                                if is_last || kbd_active {
                                                    s
                                                } else {
                                                    s.bg(palette.bg_item_hover)
                                                }
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if !is_last {
                                                    this.main_kbd_active = false;
                                                    this.move_provider(idx, 1, cx);
                                                }
                                                cx.stop_propagation();
                                            }))
                                            .on_prepaint(move |bounds, _, _| {
                                                tr_down.set(down_key.clone(), bounds)
                                            })
                                            .child(
                                                Icon::new(IconName::ArrowDown)
                                                    .size(px(14.0))
                                                    .text_color(palette.text_muted),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("tools-provider-cfg-{pid}")))
                                    .test_support()
                                    .a11y_button(
                                        SharedString::from(format!("tools-provider-cfg-{pid}")),
                                        format!("配置 {title}"),
                                    )
                                    .h(px(28.0))
                                    .px(space::XS)
                                    .mr(px(-4.0))
                                    .rounded(radius::CONTROL)
                                    .flex()
                                    .items_center()
                                    .gap(space::SM)
                                    .text_color(action_fg)
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        this.main_kbd_active = false;
                                        this.open_subpage_with_mode(page, false, idx, w, cx);
                                        cx.stop_propagation();
                                    }))
                                    .on_prepaint(move |bounds, _, _| {
                                        tr_cfg.set(cfg_key.clone(), bounds)
                                    })
                                    .child(
                                        apply_scale(div(), scale::UI)
                                            .child(cjk_inline_label("配置")),
                                    )
                                    .child(
                                        Icon::new(IconName::ChevronRight)
                                            .size(px(14.0))
                                            .text_color(action_fg),
                                    ),
                            ),
                    ),
            );
        }

        let active_spec = kbd_active.then(|| self.main_spec_for_target(self.main_selected_target));

        div()
            .id("settings-tools-tab")
            .test_support()
            .a11y_region("settings-tools-tab", "工具配置")
            .relative()
            .w_full()
            .track_focus(&self.main_focus)
            .tab_index(0)
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, w, cx| {
                if ev.keystroke.key.as_str() == "tab"
                    && !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.alt
                    && !ev.keystroke.modifiers.platform
                {
                    this.main_kbd_active = true;
                    this.main_last_pointer = Some(w.mouse_position());
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(Self::handle_main_key))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                if this.main_kbd_active
                    && pointer_moved_past_threshold(&mut this.main_last_pointer, ev.position)
                {
                    this.main_kbd_active = false;
                    cx.notify();
                }
            }))
            .flex()
            .flex_col()
            // 区块 1 · 联网检索
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::SM)
                    .child(
                        div().w_full().h(px(28.0)).flex().items_end().child(
                            apply_scale(div(), scale::BODY_SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child("联网检索"),
                        ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .id("tools-row-enabled")
                                    .w_full()
                                    .h(px(52.0))
                                    .border_b_1()
                                    .border_color(palette.border_subtle)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .on_prepaint(move |bounds, _, _| {
                                        tr_en.set("tools-row-enabled", bounds)
                                    })
                                    .child(
                                        apply_scale(div(), scale::BODY)
                                            .text_color(palette.text_primary)
                                            .child(cjk_inline_label("启用联网检索")),
                                    )
                                    .child(self.render_chip_pair(
                                        "tools-enabled",
                                        self.settings.enabled,
                                        kbd_active,
                                        self.main_tracker.clone(),
                                        palette,
                                        Rc::new(move |val, _, cx| {
                                            e_en.update(cx, |this, cx| {
                                                this.main_kbd_active = false;
                                                this.toggle_enabled(val, cx)
                                            });
                                        }),
                                    )),
                            )
                            .child(
                                div()
                                    .id("tools-row-tun")
                                    .w_full()
                                    .h(px(52.0))
                                    .border_b_1()
                                    .border_color(palette.border_subtle)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .on_prepaint(move |bounds, _, _| {
                                        tr_tun.set("tools-row-tun", bounds)
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .items_end()
                                            .gap(space::MD)
                                            .child(
                                                apply_scale(div(), scale::BODY)
                                                    .text_color(palette.text_primary)
                                                    .child("放行 TUN 代理网段"),
                                            )
                                            .child(
                                                apply_scale(div(), scale::UI)
                                                    .pb(px(1.0))
                                                    .text_color(palette.text_muted)
                                                    .child("198.18.0.0/15"),
                                            ),
                                    )
                                    .child(self.render_chip_pair(
                                        "tools-tun",
                                        allow_tun,
                                        kbd_active,
                                        self.main_tracker.clone(),
                                        palette,
                                        Rc::new(move |val, _, cx| {
                                            e_tun.update(cx, |this, cx| {
                                                this.main_kbd_active = false;
                                                this.toggle_tun_allow(val, cx)
                                            });
                                        }),
                                    )),
                            ),
                    ),
            )
            // 区块 2 · 检索提供商
            .child(
                div()
                    .w_full()
                    .pt(px(40.0))
                    .flex()
                    .flex_col()
                    .gap(space::SM)
                    .child(
                        div()
                            .w_full()
                            .h(px(28.0))
                            .flex()
                            .items_end()
                            .gap(space::SM)
                            .child(
                                apply_scale(div(), scale::BODY_SEMIBOLD)
                                    .text_color(palette.text_primary)
                                    .child("检索提供商"),
                            )
                            .child(
                                apply_scale(div(), scale::UI)
                                    .pb(px(1.0))
                                    .text_color(palette.text_muted)
                                    .child("按顺序调用，失败时自动顺延"),
                            ),
                    )
                    .child(provider_rows),
            )
            // 区块 3 · 脚本沙箱 (`jjBif` / `nBMBo`)
            .child({
                let e_cm = entity.clone();
                let tr_cm = self.main_tracker.clone();
                div()
                    .w_full()
                    .pt(px(40.0))
                    .flex()
                    .flex_col()
                    .gap(space::SM)
                    .child(
                        div().w_full().h(px(28.0)).flex().items_end().child(
                            apply_scale(div(), scale::BODY_SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child("脚本沙箱"),
                        ),
                    )
                    .child(
                        div()
                            .id("tools-row-codemode")
                            .w_full()
                            .h(px(52.0))
                            .border_b_1()
                            .border_color(palette.border_subtle)
                            .flex()
                            .items_center()
                            .justify_between()
                            .on_prepaint(move |bounds, _, _| {
                                tr_cm.set("tools-row-codemode", bounds)
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_end()
                                    .gap(space::MD)
                                    .child(
                                        apply_scale(div(), scale::BODY)
                                            .text_color(palette.text_primary)
                                            .child(cjk_inline_label("启用只读脚本沙箱")),
                                    )
                                    .child(
                                        apply_scale(div(), scale::UI)
                                            .pb(px(1.0))
                                            .text_color(palette.text_muted)
                                            .child("codemode · QuickJS"),
                                    ),
                            )
                            .child(self.render_chip_pair(
                                "tools-codemode",
                                self.codemode_enabled,
                                kbd_active,
                                self.main_tracker.clone(),
                                palette,
                                Rc::new(move |val, _, cx| {
                                    e_cm.update(cx, |this, cx| {
                                        this.main_kbd_active = false;
                                        this.toggle_codemode_enabled(val, cx)
                                    });
                                }),
                            )),
                    )
            })
            .child(render_gliding_dynamic_indicator(
                "settings-tools-kbd-ind",
                kbd_style,
                active_spec,
                self.main_tracker.clone(),
                palette,
                window,
                cx,
            ))
    }

    fn render_subpage(
        &mut self,
        page: ToolsSubpage,
        mono_family: SharedString,
        palette: &DesktopPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.sub_tracker.clear();
        let sub_kbd = self.sub_kbd_active && self.sub_focus.is_focused(window);
        let kbd_style = self.client.snapshot().desktop_settings.keyboard_focus_style;
        let entity = cx.entity();
        let url_focused = self
            .base_url_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let key_focused = self
            .api_key_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);

        let (title, status_text, status_color) = match page {
            ToolsSubpage::Exa => {
                if self.has_effective_exa_key(cx) {
                    ("Exa", "已就绪", palette.status_success)
                } else {
                    ("Exa", "免费托管", palette.text_muted)
                }
            }
            ToolsSubpage::Deepseek => {
                let ds = &self.settings.providers.deepseek;
                let ready = (!self.clear_api_key && ds.has_api_key)
                    || !self.api_key_input.read(cx).value().trim().is_empty()
                    || (self.ds_reuse_model_key && ds.resolved_model_api_key);
                if ready {
                    ("DeepSeek 联网搜索", "已就绪", palette.status_success)
                } else {
                    ("DeepSeek 联网搜索", "未配置密钥", palette.text_muted)
                }
            }
        };

        let key_row_label = match page {
            ToolsSubpage::Exa => "API 密钥",
            ToolsSubpage::Deepseek => "独立 API 密钥",
        };
        let (has_saved_key, saved_tail) = match page {
            ToolsSubpage::Exa => (
                self.settings.providers.exa.has_api_key && !self.clear_api_key,
                self.settings.providers.exa.api_key_tail.clone(),
            ),
            ToolsSubpage::Deepseek => (
                self.settings.providers.deepseek.has_api_key && !self.clear_api_key,
                self.settings.providers.deepseek.api_key_tail.clone(),
            ),
        };
        let masked_display = if has_saved_key {
            let prefix = if page == ToolsSubpage::Exa {
                "exa-"
            } else {
                "sk-"
            };
            let tail = saved_tail.as_deref().unwrap_or("••••");
            format!("{prefix}••••••••{tail}")
        } else if page == ToolsSubpage::Exa {
            "未配置，当前使用免费托管".to_owned()
        } else if self.ds_reuse_model_key {
            "未配置，当前复用模型密钥".to_owned()
        } else {
            "未配置".to_owned()
        };

        let ds_official_url = is_official_deepseek_url(self.base_url_input.read(cx).value().trim());
        let ds_reuse_active = ds_official_url && self.ds_reuse_model_key;
        let ds_reuse_label = if !ds_official_url {
            "仅官方服务地址支持复用模型密钥"
        } else if self.settings.providers.deepseek.resolved_model_api_key {
            "复用「提供商 · DeepSeek」密钥（已检测到可用密钥）"
        } else {
            "复用「提供商 · DeepSeek」密钥（未检测到模型密钥）"
        };

        let exa_has_key = self.has_effective_exa_key(cx);
        let exa_deep_checked = exa_has_key && self.exa_deep_enabled;

        let tr_back = self.sub_tracker.clone();
        let tr_url = self.sub_tracker.clone();
        let tr_reuse = self.sub_tracker.clone();
        let tr_key = self.sub_tracker.clone();
        let tr_test = self.sub_tracker.clone();
        let tr_edit = self.sub_tracker.clone();
        let tr_clear = self.sub_tracker.clone();
        let tr_deep = self.sub_tracker.clone();
        let tr_cancel = self.sub_tracker.clone();
        let tr_save = self.sub_tracker.clone();

        let mut cred_rows = div()
            .w_full()
            .pt(px(24.0))
            .flex()
            .flex_col()
            // 服务地址
            .child(
                div()
                    .w_full()
                    .h(px(52.0))
                    .border_b_1()
                    .border_color(if url_focused {
                        palette.accent_solid
                    } else {
                        palette.border_subtle
                    })
                    .flex()
                    .items_center()
                    .gap(space::GROUP)
                    .on_prepaint(move |bounds, _, _| tr_url.set("tools-sub-url-row", bounds))
                    .child(
                        apply_scale(div(), scale::UI)
                            .w(px(184.0))
                            .flex_shrink_0()
                            .text_color(if url_focused {
                                palette.accent_ink
                            } else {
                                palette.text_secondary
                            })
                            .child(cjk_inline_label("服务地址")),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.base_url_input)
                                .accessibility_id("tools-baseurl-input")
                                .aria_label("服务地址")
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .p_0(),
                        ),
                    ),
            );

        // DeepSeek 复用模型密钥行
        if page == ToolsSubpage::Deepseek {
            let chk_mark = motion::animated_checkbox_mark(
                "tools-ds-reuse-chk",
                ds_reuse_active,
                px(11.0),
                palette.text_on_accent,
                window,
                cx,
            );
            let (chk_bg, chk_border) = motion::animated_checkbox_colors(
                "tools-ds-reuse-chk-box",
                ds_reuse_active,
                false,
                palette,
                window,
                cx,
            );
            cred_rows = cred_rows.child(
                div()
                    .id("tools-ds-reuse-row")
                    .w_full()
                    .h(px(52.0))
                    .border_b_1()
                    .border_color(palette.border_subtle)
                    .opacity(if ds_official_url { 1.0 } else { 0.45 })
                    .flex()
                    .items_center()
                    .gap(space::GROUP)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.sub_kbd_active = false;
                        if ds_official_url {
                            this.ds_reuse_model_key = !this.ds_reuse_model_key;
                            cx.notify();
                        }
                    }))
                    .on_prepaint(move |bounds, _, _| tr_reuse.set("tools-sub-reuse-row", bounds))
                    .child(
                        apply_scale(div(), scale::UI)
                            .w(px(184.0))
                            .flex_shrink_0()
                            .text_color(palette.text_secondary)
                            .child(cjk_inline_label("复用模型密钥")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(space::SM)
                            .child(
                                div()
                                    .id("tools-ds-reuse-checkbox")
                                    .test_support()
                                    .a11y_checkbox(
                                        "tools-ds-reuse-checkbox",
                                        "复用模型密钥",
                                        ds_reuse_active,
                                    )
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
                            )
                            .child(
                                apply_scale(div(), scale::UI)
                                    .text_color(if ds_official_url {
                                        palette.text_primary
                                    } else {
                                        palette.text_secondary
                                    })
                                    .child(cjk_inline_label(ds_reuse_label)),
                            ),
                    ),
            );
        }

        // API 密钥行
        cred_rows = cred_rows.child(
            div()
                .w_full()
                .h(px(52.0))
                .border_b_1()
                .border_color(if self.form_error.is_some() {
                    palette.status_danger
                } else if key_focused {
                    palette.accent_solid
                } else {
                    palette.border_subtle
                })
                .flex()
                .items_center()
                .gap(space::GROUP)
                .on_prepaint(move |bounds, _, _| tr_key.set("tools-sub-key-row", bounds))
                .child(
                    apply_scale(div(), scale::UI)
                        .w(px(184.0))
                        .flex_shrink_0()
                        .text_color(if key_focused {
                            palette.accent_ink
                        } else {
                            palette.text_secondary
                        })
                        .child(cjk_inline_label(key_row_label)),
                )
                .child(if self.editing_key {
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            Input::new(&self.api_key_input)
                                .accessibility_id("tools-apikey-input")
                                .content_type(InputContentType::Password)
                                .aria_label(key_row_label)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .p_0()
                                .mask_toggle(),
                        )
                        .into_any_element()
                } else {
                    let mut masked_el = apply_scale(div(), scale::UI)
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(if has_saved_key {
                            palette.text_primary
                        } else {
                            palette.text_muted
                        });
                    if has_saved_key {
                        masked_el = masked_el.font_family(mono_family.clone());
                    }
                    masked_el
                        .child(SharedString::from(masked_display))
                        .into_any_element()
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(20.0))
                        .flex_shrink_0()
                        .child(
                            apply_scale(div(), scale::UI)
                                .id("tools-subpage-test-btn")
                                .test_support()
                                .a11y_button(
                                    "tools-subpage-test-btn",
                                    if self.testing {
                                        "测试中"
                                    } else {
                                        "测试连接"
                                    },
                                )
                                .h(height::COMPACT)
                                .px(space::XS)
                                .rounded(radius::CONTROL)
                                .text_color(palette.text_secondary)
                                .flex()
                                .items_center()
                                .hover(move |s| {
                                    if sub_kbd {
                                        s
                                    } else {
                                        s.bg(palette.bg_item_hover).text_color(palette.text_primary)
                                    }
                                })
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.sub_kbd_active = false;
                                    this.test_subpage_connection(w, cx);
                                }))
                                .on_prepaint(move |bounds, _, _| {
                                    tr_test.set("tools-sub-test", bounds)
                                })
                                .child(cjk_inline_label(if self.testing {
                                    "测试中…"
                                } else {
                                    "测试连接"
                                })),
                        )
                        .child({
                            let label = if self.editing_key {
                                "取消输入"
                            } else if has_saved_key {
                                "更换密钥"
                            } else {
                                "配置密钥"
                            };
                            apply_scale(div(), scale::UI_MEDIUM)
                                .id("tools-subpage-edit-key-btn")
                                .test_support()
                                .a11y_button("tools-subpage-edit-key-btn", label)
                                .h(height::COMPACT)
                                .px(space::XS)
                                .rounded(radius::CONTROL)
                                .text_color(palette.text_primary)
                                .flex()
                                .items_center()
                                .hover(move |s| {
                                    if sub_kbd {
                                        s
                                    } else {
                                        s.bg(palette.bg_item_hover)
                                    }
                                })
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.sub_kbd_active = false;
                                    this.editing_key = !this.editing_key;
                                    if this.editing_key {
                                        this.api_key_input.update(cx, |i, cx| i.focus(w, cx));
                                    } else {
                                        this.api_key_input
                                            .update(cx, |i, cx| i.set_value("", w, cx));
                                    }
                                    cx.notify();
                                }))
                                .on_prepaint(move |bounds, _, _| {
                                    tr_edit.set("tools-sub-edit", bounds)
                                })
                                .child(cjk_inline_label(label))
                        })
                        .children(has_saved_key.then(|| {
                            apply_scale(div(), scale::UI)
                                .id("tools-subpage-clear-key-btn")
                                .test_support()
                                .a11y_button("tools-subpage-clear-key-btn", "清除")
                                .h(height::COMPACT)
                                .px(space::XS)
                                .rounded(radius::CONTROL)
                                .text_color(palette.text_secondary)
                                .flex()
                                .items_center()
                                .hover(move |s| {
                                    if sub_kbd {
                                        s
                                    } else {
                                        s.bg(palette.bg_item_hover).text_color(palette.text_primary)
                                    }
                                })
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.sub_kbd_active = false;
                                    this.clear_api_key = true;
                                    this.editing_key = false;
                                    this.exa_deep_enabled = false;
                                    this.api_key_input
                                        .update(cx, |i, cx| i.set_value("", w, cx));
                                    cx.notify();
                                }))
                                .on_prepaint(move |bounds, _, _| {
                                    tr_clear.set("tools-sub-clear", bounds)
                                })
                                .child(cjk_inline_label("清除"))
                        })),
                ),
        );

        let exa_deep_section = (page == ToolsSubpage::Exa).then(|| {
            let chk_mark = motion::animated_checkbox_mark(
                "tools-exa-deep-chk",
                exa_deep_checked,
                px(11.0),
                palette.text_on_accent,
                window,
                cx,
            );
            let (chk_bg, chk_border) = motion::animated_checkbox_colors(
                "tools-exa-deep-chk-box",
                exa_deep_checked,
                false,
                palette,
                window,
                cx,
            );
            let e_deep_std = entity.clone();
            let e_deep_lite = entity.clone();
            let mut deep_rows = div().w_full().flex().flex_col().child(
                div()
                    .id("tools-exa-deep-toggle-row")
                    .w_full()
                    .h(px(52.0))
                    .border_b_1()
                    .border_color(palette.border_subtle)
                    .opacity(if exa_has_key { 1.0 } else { 0.45 })
                    .flex()
                    .items_center()
                    .gap(space::GROUP)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.sub_kbd_active = false;
                        if exa_has_key {
                            this.exa_deep_enabled = !this.exa_deep_enabled;
                            cx.notify();
                        }
                    }))
                    .on_prepaint(move |bounds, _, _| tr_deep.set("tools-sub-deep-row", bounds))
                    .child(
                        apply_scale(div(), scale::UI)
                            .w(px(184.0))
                            .flex_shrink_0()
                            .text_color(palette.text_secondary)
                            .child(cjk_inline_label("启用深度检索")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(space::SM)
                            .child(
                                div()
                                    .id("tools-exa-deep-checkbox")
                                    .test_support()
                                    .a11y_checkbox(
                                        "tools-exa-deep-checkbox",
                                        "启用深度检索",
                                        exa_deep_checked,
                                    )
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
                            )
                            .child(
                                apply_scale(div(), scale::UI)
                                    .text_color(if exa_has_key {
                                        palette.text_primary
                                    } else {
                                        palette.text_secondary
                                    })
                                    .child(cjk_inline_label("允许调用 Exa 深度检索模式")),
                            ),
                    ),
            );

            if exa_deep_checked {
                let is_lite = self.exa_deep_type == "deep-lite";
                deep_rows = deep_rows
                    .child(
                        div()
                            .w_full()
                            .h(px(52.0))
                            .border_b_1()
                            .border_color(palette.border_subtle)
                            .flex()
                            .items_center()
                            .gap(space::GROUP)
                            .child(
                                apply_scale(div(), scale::UI)
                                    .w(px(184.0))
                                    .flex_shrink_0()
                                    .text_color(palette.text_secondary)
                                    .child(cjk_inline_label("深度档位")),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(space::XS)
                                    .child(render_light_chip(
                                        "tools-exa-deep-std".into(),
                                        "tools-sub-deep-std".into(),
                                        "标准深度",
                                        !is_lite,
                                        sub_kbd,
                                        palette,
                                        self.sub_tracker.clone(),
                                        Rc::new(move |_, cx| {
                                            e_deep_std.update(cx, |this, cx| {
                                                this.sub_kbd_active = false;
                                                this.exa_deep_type = "deep".to_owned();
                                                cx.notify();
                                            });
                                        }),
                                    ))
                                    .child(render_light_chip(
                                        "tools-exa-deep-lite".into(),
                                        "tools-sub-deep-lite".into(),
                                        "轻量深度",
                                        is_lite,
                                        sub_kbd,
                                        palette,
                                        self.sub_tracker.clone(),
                                        Rc::new(move |_, cx| {
                                            e_deep_lite.update(cx, |this, cx| {
                                                this.sub_kbd_active = false;
                                                this.exa_deep_type = "deep-lite".to_owned();
                                                cx.notify();
                                            });
                                        }),
                                    )),
                            ),
                    )
                    .child({
                        let mut timeout_chips = div().flex().items_center().gap(space::XS);
                        for (ms, label) in DEEP_TIMEOUT_OPTIONS {
                            let e_to = entity.clone();
                            timeout_chips = timeout_chips.child(render_light_chip(
                                SharedString::from(format!("tools-exa-timeout-{ms}")),
                                SharedString::from(format!("tools-sub-to-{ms}")),
                                label,
                                self.exa_deep_timeout_ms == ms,
                                sub_kbd,
                                palette,
                                self.sub_tracker.clone(),
                                Rc::new(move |_, cx| {
                                    e_to.update(cx, |this, cx| {
                                        this.sub_kbd_active = false;
                                        this.exa_deep_timeout_ms = ms;
                                        cx.notify();
                                    });
                                }),
                            ));
                        }
                        div()
                            .w_full()
                            .h(px(52.0))
                            .border_b_1()
                            .border_color(palette.border_subtle)
                            .flex()
                            .items_center()
                            .gap(space::GROUP)
                            .child(
                                apply_scale(div(), scale::UI)
                                    .w(px(184.0))
                                    .flex_shrink_0()
                                    .text_color(palette.text_secondary)
                                    .child(cjk_inline_label("深度超时")),
                            )
                            .child(timeout_chips)
                    });
            }

            div()
                .w_full()
                .pt(px(40.0))
                .flex()
                .flex_col()
                .gap(space::SM)
                .child(
                    div()
                        .w_full()
                        .h(px(28.0))
                        .flex()
                        .items_end()
                        .gap(space::SM)
                        .child(
                            apply_scale(div(), scale::BODY_SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child("深度检索"),
                        )
                        .children((!exa_has_key).then(|| {
                            apply_scale(div(), scale::UI)
                                .pb(px(1.0))
                                .text_color(palette.text_muted)
                                .child("配置 API 密钥后可启用")
                        })),
                )
                .child(deep_rows)
        });

        let active_sub_spec = sub_kbd.then(|| self.sub_spec_for_target(self.sub_selected_target));

        div()
            .id("settings-tools-subpage")
            .test_support()
            .a11y_region("settings-tools-subpage", title)
            .relative()
            .w_full()
            .track_focus(&self.sub_focus)
            .tab_index(0)
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, w, cx| {
                if ev.keystroke.key.as_str() == "tab"
                    && !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.alt
                    && !ev.keystroke.modifiers.platform
                {
                    this.sub_kbd_active = true;
                    this.sub_last_pointer = Some(w.mouse_position());
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(Self::handle_sub_key))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                if this.sub_kbd_active
                    && pointer_moved_past_threshold(&mut this.sub_last_pointer, ev.position)
                {
                    this.sub_kbd_active = false;
                    cx.notify();
                }
            }))
            .flex()
            .flex_col()
            // 返回与标题组
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::MD)
                    .child(
                        div().w_full().flex().items_center().child(
                            div()
                                .id("tools-subpage-back-btn")
                                .test_support()
                                .a11y_button("tools-subpage-back-btn", "返回工具配置")
                                .h(px(24.0))
                                .px(space::XS)
                                .ml(px(-4.0))
                                .rounded(radius::CONTROL)
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_color(palette.text_secondary)
                                .hover(move |s| {
                                    if sub_kbd {
                                        s
                                    } else {
                                        s.text_color(palette.text_primary)
                                    }
                                })
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.close_subpage_with_mode(false, w, cx);
                                }))
                                .on_prepaint(move |bounds, _, _| {
                                    tr_back.set("tools-sub-back", bounds)
                                })
                                .child(
                                    Icon::new(IconName::ArrowLeft)
                                        .size(px(14.0))
                                        .text_color(palette.text_muted),
                                )
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .child(cjk_inline_label("工具配置")),
                                ),
                        ),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(28.0))
                            .flex()
                            .items_end()
                            .gap(space::MD)
                            .child(
                                apply_scale(div(), scale::TITLE)
                                    .text_color(palette.text_primary)
                                    .child(SharedString::from(title)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .w(px(6.0))
                                            .h(px(6.0))
                                            .rounded(radius::FULL)
                                            .bg(status_color),
                                    )
                                    .child(
                                        apply_scale(div(), scale::UI)
                                            .pb(px(1.0))
                                            .text_color(palette.text_secondary)
                                            .child(SharedString::from(status_text)),
                                    ),
                            ),
                    ),
            )
            .child(cred_rows)
            .children(self.form_error.clone().map(|err| {
                apply_scale(div(), scale::CAPTION)
                    .id("tools-subpage-error")
                    .test_support()
                    .a11y_status("tools-subpage-error", err.clone())
                    .mt(space::SM)
                    .text_color(palette.status_danger)
                    .child(err)
            }))
            .children(exa_deep_section)
            // 提交栏
            .child(
                div()
                    .w_full()
                    .pt(px(24.0))
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(space::SM)
                    .child(
                        apply_scale(div(), scale::UI)
                            .id("tools-subpage-cancel-btn")
                            .test_support()
                            .a11y_button("tools-subpage-cancel-btn", "取消")
                            .h(height::CONTROL)
                            .px(space::MD)
                            .rounded(radius::CONTROL)
                            .border_1()
                            .border_color(palette.border_subtle)
                            .bg(palette.bg_surface)
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .hover(move |s| {
                                if sub_kbd {
                                    s
                                } else {
                                    s.bg(palette.bg_item_hover)
                                }
                            })
                            .active(|s| s.bg(palette.bg_active_press))
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.close_subpage_with_mode(false, w, cx);
                            }))
                            .on_prepaint(move |bounds, _, _| {
                                tr_cancel.set("tools-sub-cancel", bounds)
                            })
                            .child(cjk_inline_label("取消")),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("tools-subpage-save-btn")
                            .test_support()
                            .a11y_button(
                                "tools-subpage-save-btn",
                                if self.saving {
                                    "正在保存"
                                } else {
                                    "保存变更"
                                },
                            )
                            .h(height::CONTROL)
                            .px(space::MD)
                            .rounded(radius::CONTROL)
                            .bg(palette.accent_solid)
                            .text_color(palette.text_on_accent)
                            .flex()
                            .items_center()
                            .hover(move |s| {
                                if sub_kbd {
                                    s
                                } else {
                                    s.bg(palette.accent_hover)
                                }
                            })
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.sub_kbd_active = false;
                                this.save_subpage(w, cx);
                            }))
                            .on_prepaint(move |bounds, _, _| tr_save.set("tools-sub-save", bounds))
                            .child(cjk_inline_label(if self.saving {
                                "保存中…"
                            } else {
                                "保存变更"
                            })),
                    ),
            )
            .child(render_gliding_dynamic_indicator(
                "settings-tools-sub-kbd-ind",
                kbd_style,
                active_sub_spec,
                self.sub_tracker.clone(),
                palette,
                window,
                cx,
            ))
    }
}

impl Render for ToolsTabView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let latest = self.client.snapshot().web_search_revision;
        let settings_changed = latest != self.observed_ws_rev;
        if (!self.loaded && self.load_error.is_none())
            || (settings_changed && self.subpage.is_none())
        {
            self.reload_settings(cx);
        }
        let theme = DesktopThemeGlobal::current(cx);
        let palette = theme.palette;
        let mono_family = theme.mono_font_family.clone();
        let (slide_opacity, slide_dx) = self.page_slide.sample(window, cx);
        let body = match self.subpage {
            Some(page) => self
                .render_subpage(page, mono_family, &palette, window, cx)
                .into_any_element(),
            None => self
                .render_main_view(&palette, window, cx)
                .into_any_element(),
        };
        let load_status = self.load_error.clone().map(|error| {
            let id = "tools-settings-retry";
            apply_scale(div(), scale::CAPTION)
                .flex()
                .items_center()
                .gap(space::SM)
                .text_color(palette.status_danger)
                .child(error)
                .child(
                    div()
                        .id(id)
                        .test_support()
                        .a11y_button(id, "重新读取工具设置")
                        .tab_index(0)
                        .text_color(palette.text_primary)
                        .on_click(cx.listener(|this, _, _, cx| this.reload_settings(cx)))
                        .child("重试"),
                )
        });
        let mut root = div()
            .relative()
            .left(slide_dx)
            .opacity(slide_opacity)
            .w_full();
        if let Some(status) = load_status {
            root = root.child(status);
        }
        if self.loaded || self.load_error.is_none() {
            root = root.child(body);
        }
        root
    }
}

type ToggleCallback = Rc<dyn Fn(bool, &mut Window, &mut gpui::App)>;
type ClickCallback = Rc<dyn Fn(&mut Window, &mut gpui::App)>;

#[allow(clippy::too_many_arguments)]
fn render_light_chip(
    id: SharedString,
    track_key: SharedString,
    label: &'static str,
    active: bool,
    kbd_active: bool,
    palette: &DesktopPalette,
    tracker: KbdDynamicBoundsTracker,
    on_click: ClickCallback,
) -> impl IntoElement {
    apply_scale(div(), scale::UI_MEDIUM)
        .id(id.clone())
        .test_support()
        .a11y_button(id, label)
        .h(px(28.0))
        .px(px(10.0))
        .rounded(radius::CONTROL)
        .border_1()
        .border_color(if active {
            palette.border_subtle
        } else {
            gpui_kit::transparent_black()
        })
        .bg(if active {
            palette.bg_surface
        } else {
            gpui_kit::transparent_black()
        })
        .flex()
        .items_center()
        .text_color(if active {
            palette.text_primary
        } else {
            palette.text_secondary
        })
        .hover(move |s| {
            if active || kbd_active {
                s
            } else {
                s.bg(palette.bg_item_hover).text_color(palette.text_primary)
            }
        })
        .on_click(move |_, w, cx| (on_click)(w, cx))
        .on_prepaint(move |bounds, _, _| tracker.set(track_key.clone(), bounds))
        .child(cjk_inline_label(label))
}

fn normalize_dto(mut dto: WebSearchSettingsDto) -> WebSearchSettingsDto {
    let mut order = Vec::new();
    for p in dto.provider_order {
        if matches!(p.as_str(), "exa" | "deepseek") && !order.contains(&p) {
            order.push(p);
        }
    }
    for known in ["exa", "deepseek"] {
        if !order.iter().any(|p| p == known) {
            order.push(known.to_owned());
        }
    }
    dto.provider_order = order;
    dto
}

fn is_official_deepseek_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("HTTPS://"))
    else {
        return false;
    };
    let host_part = rest.split('/').next().unwrap_or("");
    host_part.eq_ignore_ascii_case("api.deepseek.com")
}
