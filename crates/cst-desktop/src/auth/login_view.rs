use std::{sync::Arc, time::Duration};

use cst_client::{ClientError, ClientHandle};
use gpui_kit::assets::IconName;
use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::Icon;
use gpui_kit::component::input::{Input, InputContentType, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, BoxShadow, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, TestSupportExt, Window, div, point, px,
};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::accessibility::A11yElementExt as _;
use crate::auth::cstoa_qr::{
    QrMatrix, encode_qr_matrix_offline, extract_cstoa_oauth_error, now_epoch_ms,
    parse_cstoa_oauth_payload,
};
use crate::background::{
    FrostedGlassSpec, SkyPreset, render_frosted_surface, render_login_9_stop_fade,
    render_sky_background_rounded,
};
use crate::settings::providers_tab::CustomApiProtocol;
use crate::shell::open_url_in_trusted_browser;
use crate::theme::{
    DesktopPalette, DesktopThemeGlobal, apply_scale, cjk_inline_label, height, layout, motion,
    radius, scale, space,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginMethodTab {
    Entry,
    CstoaQr,
    CstoaApiKey,
    ApiKey,
    OAuth,
    CustomGateway,
}

#[derive(Debug, Clone)]
pub enum LoginViewEvent {
    NavigateToAccount,
    NavigateToCustomGatewaySettings,
    CredentialsSavedReturn,
    ErrorMessage(String),
}

fn current_oauth_request(
    generation: u64,
    requested: u64,
    active_provider: Option<&str>,
    provider: &str,
) -> bool {
    generation == requested && active_provider == Some(provider)
}

#[test]
fn obsolete_login_cannot_launch_a_browser() {
    assert!(!current_oauth_request(2, 1, Some("a"), "a"));
    assert!(!current_oauth_request(1, 1, None, "a"));
    assert!(!current_oauth_request(1, 1, Some("b"), "a"));
    assert!(current_oauth_request(1, 1, Some("a"), "a"));
}

fn primary_action_shadow(palette: &DesktopPalette) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: palette.shadow_panel_sm,
        offset: point(px(0.0), px(2.0)),
        blur_radius: px(6.0),
        spread_radius: px(0.0),
        inset: false,
    }]
}

fn outline_action_shadow(palette: &DesktopPalette) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: palette.shadow_panel_sm,
        offset: point(px(0.0), px(1.0)),
        blur_radius: px(2.0),
        spread_radius: px(0.0),
        inset: false,
    }]
}

/// Login View (`cst-pilot-desktop.pen` 「04 · 账号与登录」 `tM7YQ` / `jiQRy` / `q6DJ3u` / `KpugI` / `Zv9yf` / `d32l3` / `G29ESA`):
/// Full-bleed `$bg-workspace` with left proportional sky shader canvas + 9-stop horizontal fade,
/// and right centered login sub-views (`300px` form stack or `268px` CSTOA QR column).
pub struct LoginView {
    client: ClientHandle,
    tab: LoginMethodTab,
    navigated_from_entry: bool,
    sky_time_secs: f32,
    qr_matrix: Option<Arc<QrMatrix>>,
    active: bool,
    generation: u64,
    qr_generation: u64,
    qr_running: bool,
    qr_poll_task: Option<gpui::Task<()>>,
    active_qr_flow_id: Option<String>,
    // Dedicated CSTOA API Key (`KpugI`)
    cstoa_api_key_input: Entity<InputState>,
    cstoa_api_key_error: Option<SharedString>,
    // Third-party OAuth (`d32l3`)
    selected_oauth_provider_id: String,
    oauth_dropdown_open: bool,
    oauth_trigger_focus: FocusHandle,
    oauth_menu_focus: FocusHandle,
    oauth_provider_index: usize,
    oauth_scroll: gpui::ScrollHandle,
    oauth_smooth_scroll: crate::theme::smooth_scroll::SmoothWheelController,
    oauth_pending: bool,
    oauth_active_provider: Option<String>,
    oauth_flow_id: Option<String>,
    oauth_auth_url: Option<String>,
    oauth_user_code: Option<SharedString>,
    oauth_prompt_id: Option<String>,
    oauth_prompt_label: Option<SharedString>,
    oauth_prompt_input: Entity<InputState>,
    oauth_submitting: bool,
    oauth_error: Option<SharedString>,
    window: gpui::AnyWindowHandle,
    qr_expires_at_ms: u64,
    qr_loading: bool,
    qr_error: Option<SharedString>,
    // Generic API Key (`Zv9yf`)
    selected_provider_id: String,
    api_key_input: Entity<InputState>,
    base_url_input: Entity<InputState>,
    account_id_input: Entity<InputState>,
    gateway_id_input: Entity<InputState>,
    override_base_url: bool,
    api_key_error: Option<SharedString>,
    provider_dropdown_open: bool,
    provider_trigger_focus: FocusHandle,
    provider_menu_focus: FocusHandle,
    provider_index: usize,
    provider_scroll: gpui::ScrollHandle,
    provider_smooth_scroll: crate::theme::smooth_scroll::SmoothWheelController,
    saving_key: bool,
    // Embedded Custom Gateway (`G29ESA`)
    custom_service_id_input: Entity<InputState>,
    custom_protocol: CustomApiProtocol,
    custom_protocol_dropdown_open: bool,
    custom_protocol_trigger_focus: FocusHandle,
    custom_protocol_menu_focus: FocusHandle,
    custom_protocol_index: usize,
    custom_protocol_scroll: gpui::ScrollHandle,
    custom_protocol_smooth_scroll: crate::theme::smooth_scroll::SmoothWheelController,
    custom_base_url_input: Entity<InputState>,
    custom_model_id_input: Entity<InputState>,
    custom_api_key_input: Entity<InputState>,
    custom_gateway_error: Option<SharedString>,
    saving_custom_gateway: bool,
    enter_opacity: f32,
    enter_dx: gpui::Pixels,
    enter_dy: gpui::Pixels,
    tab_slide: motion::PageSlide,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<LoginViewEvent> for LoginView {}

impl LoginView {
    pub fn new(client: ClientHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let cstoa_api_key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("输入 CSTOA 个人密钥")
                .masked(true)
        });
        let api_key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("输入 API Key")
                .masked(true)
        });
        let base_url_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://api.deepseek.com"));
        let account_id_input = cx.new(|cx| InputState::new(window, cx).placeholder("Account ID"));
        let gateway_id_input = cx.new(|cx| InputState::new(window, cx).placeholder("Gateway ID"));
        let oauth_prompt_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("粘贴授权码或回调 URL（如果有）"));
        let custom_service_id_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("my-gateway"));
        let custom_base_url_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://llm-gateway.local/v1"));
        let custom_model_id_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("deepseek-v4.1-flash"));
        let custom_api_key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("sk-...")
                .masked(true)
        });

        let mut subscriptions: Vec<Subscription> =
            [&base_url_input, &account_id_input, &gateway_id_input]
                .into_iter()
                .map(|input| {
                    cx.subscribe(input, |this, _, event: &InputEvent, cx| match event {
                        InputEvent::Change => {
                            if this.api_key_error.take().is_some() {
                                cx.notify();
                            }
                        }
                        InputEvent::Focus => {
                            this.dismiss_dropdowns_on_outside_click(cx);
                        }
                        _ => {}
                    })
                })
                .collect();

        subscriptions.push(cx.subscribe_in(
            &api_key_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if this.api_key_error.take().is_some() {
                        cx.notify();
                    }
                }
                InputEvent::Focus => {
                    this.dismiss_dropdowns_on_outside_click(cx);
                }
                InputEvent::PressEnter { .. }
                    if !crate::sessions::input_is_composing(&this.api_key_input, window, cx) =>
                {
                    this.submit_api_key(window, cx);
                }
                _ => {}
            },
        ));

        subscriptions.push(cx.subscribe_in(
            &cstoa_api_key_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if this.cstoa_api_key_error.take().is_some() {
                        cx.notify();
                    }
                }
                InputEvent::Focus => {
                    this.dismiss_dropdowns_on_outside_click(cx);
                }
                InputEvent::PressEnter { .. }
                    if !crate::sessions::input_is_composing(
                        &this.cstoa_api_key_input,
                        window,
                        cx,
                    ) =>
                {
                    this.submit_cstoa_api_key(window, cx);
                }
                _ => {}
            },
        ));

        subscriptions.push(cx.subscribe_in(
            &oauth_prompt_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let cleared_key = this.api_key_error.take().is_some();
                    let cleared_oauth = this.oauth_error.take().is_some();
                    if cleared_key || cleared_oauth {
                        cx.notify();
                    }
                }
                InputEvent::Focus => {
                    this.dismiss_dropdowns_on_outside_click(cx);
                }
                InputEvent::PressEnter { .. }
                    if !crate::sessions::input_is_composing(
                        &this.oauth_prompt_input,
                        window,
                        cx,
                    ) =>
                {
                    this.submit_oauth_prompt(window, cx);
                }
                _ => {}
            },
        ));

        for custom_inp in [
            &custom_service_id_input,
            &custom_base_url_input,
            &custom_model_id_input,
        ] {
            subscriptions.push(cx.subscribe(custom_inp, |this, _, event: &InputEvent, cx| {
                match event {
                    InputEvent::Change => {
                        if this.custom_gateway_error.take().is_some() {
                            cx.notify();
                        }
                    }
                    InputEvent::Focus => {
                        this.dismiss_dropdowns_on_outside_click(cx);
                    }
                    _ => {}
                }
            }));
        }

        subscriptions.push(cx.subscribe_in(
            &custom_api_key_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if this.custom_gateway_error.take().is_some() {
                        cx.notify();
                    }
                }
                InputEvent::Focus => {
                    this.dismiss_dropdowns_on_outside_click(cx);
                }
                InputEvent::PressEnter { .. }
                    if !crate::sessions::input_is_composing(
                        &this.custom_api_key_input,
                        window,
                        cx,
                    ) =>
                {
                    this.submit_custom_gateway(window, cx);
                }
                _ => {}
            },
        ));

        let default_protocol = CustomApiProtocol::OpenaiResponses;
        let default_protocol_idx = CustomApiProtocol::ALL
            .iter()
            .position(|p| *p == default_protocol)
            .unwrap_or(0);

        Self {
            client,
            tab: LoginMethodTab::Entry,
            navigated_from_entry: false,
            sky_time_secs: 0.0,
            qr_matrix: None,
            active: false,
            generation: 0,
            qr_generation: 0,
            qr_running: false,
            qr_poll_task: None,
            active_qr_flow_id: None,
            cstoa_api_key_input,
            cstoa_api_key_error: None,
            selected_oauth_provider_id: "anthropic".into(),
            oauth_dropdown_open: false,
            oauth_trigger_focus: cx.focus_handle().tab_stop(true),
            oauth_menu_focus: cx.focus_handle(),
            oauth_provider_index: 0,
            oauth_scroll: gpui::ScrollHandle::new(),
            oauth_smooth_scroll: crate::theme::smooth_scroll::SmoothWheelController::new(),
            oauth_pending: false,
            oauth_active_provider: None,
            oauth_flow_id: None,
            oauth_auth_url: None,
            oauth_user_code: None,
            oauth_prompt_id: None,
            oauth_prompt_label: None,
            oauth_prompt_input,
            oauth_submitting: false,
            oauth_error: None,
            window: window.window_handle(),
            qr_expires_at_ms: 0,
            qr_loading: false,
            qr_error: None,
            selected_provider_id: "deepseek".into(),
            api_key_input,
            base_url_input,
            account_id_input,
            gateway_id_input,
            override_base_url: false,
            api_key_error: None,
            provider_dropdown_open: false,
            provider_trigger_focus: cx.focus_handle().tab_stop(true),
            provider_menu_focus: cx.focus_handle(),
            provider_index: 0,
            provider_scroll: gpui::ScrollHandle::new(),
            provider_smooth_scroll: crate::theme::smooth_scroll::SmoothWheelController::new(),
            saving_key: false,
            custom_service_id_input,
            custom_protocol: default_protocol,
            custom_protocol_dropdown_open: false,
            custom_protocol_trigger_focus: cx.focus_handle().tab_stop(true),
            custom_protocol_menu_focus: cx.focus_handle(),
            custom_protocol_index: default_protocol_idx,
            custom_protocol_scroll: gpui::ScrollHandle::new(),
            custom_protocol_smooth_scroll: crate::theme::smooth_scroll::SmoothWheelController::new(
            ),
            custom_base_url_input,
            custom_model_id_input,
            custom_api_key_input,
            custom_gateway_error: None,
            saving_custom_gateway: false,
            enter_opacity: 1.0,
            enter_dx: px(0.0),
            enter_dy: px(0.0),
            tab_slide: motion::PageSlide::default(),
            _subscriptions: subscriptions,
        }
    }

    pub fn set_active(&mut self, active: bool, cx: &mut Context<Self>) {
        self.active = active;
        self.tab_slide = motion::PageSlide::default();
        if !active {
            self.enter_opacity = 1.0;
            self.enter_dx = px(0.0);
            self.enter_dy = px(0.0);
            self.navigated_from_entry = false;
            self.selected_provider_id = "deepseek".into();
            self.provider_index = 0;
            self.set_tab_inner(LoginMethodTab::Entry, false, cx);
        } else if self.tab == LoginMethodTab::CstoaQr {
            self.start_cstoa_qr_flow(cx);
        }
        cx.notify();
    }

    pub fn open_provider(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let snapshot = self.client.snapshot();
        let Some(provider) = snapshot
            .auth_providers
            .as_ref()
            .and_then(|providers| providers.iter().find(|p| p.id.eq_ignore_ascii_case(id)))
        else {
            return;
        };
        if provider.id == "cstoa" {
            self.open_tab_without_slide(LoginMethodTab::CstoaQr, cx);
        } else if provider.supports_api_key {
            self.open_tab_without_slide(LoginMethodTab::ApiKey, cx);
            self.select_api_key_provider(&provider.id, window, cx);
        } else if provider.supports_oauth {
            self.open_tab_without_slide(LoginMethodTab::OAuth, cx);
            self.select_oauth_provider(&provider.id, window, cx);
        }
    }

    pub fn open_tab_without_slide(&mut self, tab: LoginMethodTab, cx: &mut Context<Self>) {
        self.navigated_from_entry = false;
        self.tab_slide = motion::PageSlide::default();
        self.set_tab_inner(tab, false, cx);
    }

    pub fn set_tab(&mut self, tab: LoginMethodTab, cx: &mut Context<Self>) {
        self.set_tab_inner(tab, self.active, cx);
    }

    fn navigate_from_entry(&mut self, tab: LoginMethodTab, cx: &mut Context<Self>) {
        self.navigated_from_entry = true;
        self.set_tab_inner(tab, self.active, cx);
    }

    fn set_tab_inner(&mut self, tab: LoginMethodTab, animate_slide: bool, cx: &mut Context<Self>) {
        if animate_slide && self.tab != tab {
            let tab_order = |t: LoginMethodTab| match t {
                LoginMethodTab::Entry => 0,
                LoginMethodTab::CstoaQr => 1,
                LoginMethodTab::CstoaApiKey => 2,
                LoginMethodTab::ApiKey => 3,
                LoginMethodTab::OAuth => 4,
                LoginMethodTab::CustomGateway => 5,
            };
            let dir = if tab_order(tab) >= tab_order(self.tab) {
                1.0
            } else {
                -1.0
            };
            self.tab_slide.start(dir, cx);
        }
        self.generation += 1;
        self.reset_qr(cx);
        if self.oauth_pending
            && let Some(pid) = self.oauth_active_provider.take()
        {
            let fid = self.oauth_flow_id.take();
            let client = self.client.clone();
            cx.background_executor()
                .spawn(async move {
                    let _ = client.cancel_auth_flow(pid, "oauth".into(), fid).await;
                })
                .detach();
        }
        self.tab = tab;
        if tab == LoginMethodTab::Entry {
            self.navigated_from_entry = false;
        }
        self.provider_dropdown_open = false;
        self.oauth_dropdown_open = false;
        self.custom_protocol_dropdown_open = false;
        self.cstoa_api_key_error = None;
        self.api_key_error = None;
        self.custom_gateway_error = None;
        self.oauth_pending = false;
        self.oauth_active_provider = None;
        self.oauth_flow_id = None;
        self.oauth_auth_url = None;
        self.oauth_user_code = None;
        self.oauth_prompt_id = None;
        self.oauth_prompt_label = None;
        self.oauth_submitting = false;
        self.oauth_error = None;

        let snap = self.client.snapshot();
        let api_choices =
            Self::available_api_key_providers(snap.auth_providers.as_deref().map(Vec::as_slice));
        if !api_choices
            .iter()
            .any(|(id, _)| id == &self.selected_provider_id)
            && let Some((first_id, _)) = api_choices.first()
        {
            self.selected_provider_id = first_id.clone();
            self.provider_index = 0;
        } else if let Some(pos) = api_choices
            .iter()
            .position(|(id, _)| id == &self.selected_provider_id)
        {
            self.provider_index = pos;
        }

        let oauth_choices =
            Self::available_oauth_providers(snap.auth_providers.as_deref().map(Vec::as_slice));
        if !oauth_choices
            .iter()
            .any(|(id, _)| id == &self.selected_oauth_provider_id)
            && let Some((first_id, _)) = oauth_choices.first()
        {
            self.selected_oauth_provider_id = first_id.clone();
            self.oauth_provider_index = 0;
        } else if let Some(pos) = oauth_choices
            .iter()
            .position(|(id, _)| id == &self.selected_oauth_provider_id)
        {
            self.oauth_provider_index = pos;
        }

        let selected_pid = self.selected_provider_id.clone();
        let sel_entry = snap
            .auth_providers
            .as_ref()
            .and_then(|list| list.iter().find(|p| p.id == selected_pid));
        let default_url = sel_entry
            .and_then(|p| p.default_base_url.clone())
            .unwrap_or_default();
        let configured_url = sel_entry.and_then(|p| p.configured_base_url.clone());
        self.override_base_url = configured_url.as_deref().is_some_and(|u| {
            !u.trim().is_empty() && u.trim_end_matches('/') != default_url.trim_end_matches('/')
        });
        let initial_url = configured_url.unwrap_or(default_url);
        let initial_acc = sel_entry
            .and_then(|p| p.cloudflare_account_id.clone())
            .unwrap_or_default();
        let initial_gw = sel_entry
            .and_then(|p| p.cloudflare_gateway_id.clone())
            .unwrap_or_default();

        let cstoa_key = self.cstoa_api_key_input.downgrade();
        let key = self.api_key_input.downgrade();
        let url = self.base_url_input.downgrade();
        let acc = self.account_id_input.downgrade();
        let gw = self.gateway_id_input.downgrade();
        let oauth_inp = self.oauth_prompt_input.downgrade();
        let c_id = self.custom_service_id_input.downgrade();
        let c_url = self.custom_base_url_input.downgrade();
        let c_model = self.custom_model_id_input.downgrade();
        let c_key = self.custom_api_key_input.downgrade();
        let clear_custom = tab == LoginMethodTab::Entry;
        let window = self.window;
        cx.spawn(async move |_, cx| {
            let _ = window.update(cx, |_, window, cx| {
                let _ = cstoa_key.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.set_masked(true, window, cx);
                });
                let _ = key.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.set_masked(true, window, cx);
                });
                let _ = url.update(cx, |input, cx| input.set_value(initial_url, window, cx));
                let _ = acc.update(cx, |input, cx| input.set_value(initial_acc, window, cx));
                let _ = gw.update(cx, |input, cx| input.set_value(initial_gw, window, cx));
                let _ = oauth_inp.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.set_masked(false, window, cx);
                });
                if clear_custom {
                    let _ = c_id.update(cx, |input, cx| input.set_value("", window, cx));
                    let _ = c_url.update(cx, |input, cx| input.set_value("", window, cx));
                    let _ = c_model.update(cx, |input, cx| input.set_value("", window, cx));
                    let _ = c_key.update(cx, |input, cx| {
                        input.set_value("", window, cx);
                        input.set_masked(true, window, cx);
                    });
                }
            });
        })
        .detach();
        if self.active && tab == LoginMethodTab::CstoaQr {
            self.start_cstoa_qr_flow(cx);
        }
        cx.notify();
    }

    pub fn has_dropdown(&self) -> bool {
        self.provider_dropdown_open
            || self.oauth_dropdown_open
            || self.custom_protocol_dropdown_open
    }

    pub fn focus_primary_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.has_dropdown() {
            return false;
        }
        match self.tab {
            LoginMethodTab::Entry | LoginMethodTab::CstoaQr => return false,
            LoginMethodTab::CstoaApiKey => {
                self.cstoa_api_key_input
                    .update(cx, |inp, cx| inp.focus(window, cx));
            }
            LoginMethodTab::ApiKey => {
                if matches!(
                    self.selected_provider_id.as_str(),
                    "cloudflare-workers-ai" | "cloudflare-ai-gateway"
                ) {
                    self.account_id_input
                        .update(cx, |inp, cx| inp.focus(window, cx));
                } else {
                    self.api_key_input
                        .update(cx, |inp, cx| inp.focus(window, cx));
                }
            }
            LoginMethodTab::OAuth => {
                self.oauth_prompt_input
                    .update(cx, |inp, cx| inp.focus(window, cx));
            }
            LoginMethodTab::CustomGateway => {
                self.custom_service_id_input
                    .update(cx, |inp, cx| inp.focus(window, cx));
            }
        }
        cx.notify();
        true
    }

    fn close_open_dropdowns(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.provider_dropdown_open {
            self.provider_dropdown_open = false;
            self.provider_trigger_focus.focus(window, cx);
            cx.notify();
            return true;
        }
        if self.oauth_dropdown_open {
            self.oauth_dropdown_open = false;
            self.oauth_trigger_focus.focus(window, cx);
            cx.notify();
            return true;
        }
        if self.custom_protocol_dropdown_open {
            self.custom_protocol_dropdown_open = false;
            self.custom_protocol_trigger_focus.focus(window, cx);
            cx.notify();
            return true;
        }
        false
    }

    pub fn dismiss_dropdown(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.close_open_dropdowns(window, cx) {
            return true;
        }
        if self.tab != LoginMethodTab::Entry && self.navigated_from_entry {
            self.set_tab(LoginMethodTab::Entry, cx);
            return true;
        }
        false
    }

    pub fn dismiss_dropdowns_on_outside_click(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.has_dropdown() {
            return false;
        }
        self.provider_dropdown_open = false;
        self.oauth_dropdown_open = false;
        self.custom_protocol_dropdown_open = false;
        cx.notify();
        true
    }

    pub fn set_sky_time(&mut self, sky_time_secs: f32) {
        self.sky_time_secs = sky_time_secs;
    }

    pub fn set_enter_transition(&mut self, opacity: f32, dx: gpui::Pixels, dy: gpui::Pixels) {
        self.enter_opacity = opacity.clamp(0.0, 1.0);
        self.enter_dx = dx;
        self.enter_dy = dy;
    }

    fn reset_qr(&mut self, cx: &mut Context<Self>) {
        self.qr_generation += 1;
        // Dropping the poll task immediately cancels any sleeping 1500ms background wait
        // so refreshes and tab switches never stall behind an old generation.
        self.qr_poll_task = None;
        self.qr_running = false;
        // Cancel any active server-side QR flow immediately when leaving or switching tabs
        // so existing CSTOA credentials remain untouched and provider locks release at once.
        if let Some(flow_id) = self.active_qr_flow_id.take() {
            let client = self.client.clone();
            cx.background_executor()
                .spawn(async move {
                    let _ = client
                        .cancel_auth_flow("cstoa".into(), "oauth".into(), Some(flow_id))
                        .await;
                })
                .detach();
        }
        self.qr_matrix = None;
        self.qr_error = None;
        self.qr_expires_at_ms = 0;
        self.qr_loading = false;
        cx.notify();
    }

    pub fn refresh_cstoa_qr_flow(&mut self, cx: &mut Context<Self>) {
        self.reset_qr(cx);
        self.start_cstoa_qr_flow(cx);
    }

    pub fn start_cstoa_qr_flow(&mut self, cx: &mut Context<Self>) {
        if !self.active
            || self.tab != LoginMethodTab::CstoaQr
            || self.qr_running
            || self.qr_matrix.is_some()
            || self.qr_error.is_some()
            || self.qr_expires_at_ms != 0
        {
            return;
        }
        self.qr_running = true;
        self.qr_loading = true;
        cx.notify();

        let client = self.client.clone();
        let generation = self.qr_generation;
        self.qr_poll_task = Some(cx.spawn(async move |weak, cx| {
            let started = client
                .start_auth_flow("cstoa".into(), "oauth".into(), None)
                .await;
            let flow_id = started
                .as_ref()
                .ok()
                .and_then(|val| val.get("flowId").or_else(|| val.get("id")))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let started_state = started
                .as_ref()
                .ok()
                .and_then(|val| val.get("state").or_else(|| val.get("status")))
                .and_then(Value::as_str);
            let mut succeeded = matches!(started_state, Some("succeeded" | "completed" | "done"));
            let started_terminal =
                succeeded || matches!(started_state, Some("failed" | "cancelled" | "idle"));
            let live = weak
                .update(cx, |this, cx| {
                    if this.qr_generation != generation {
                        return false;
                    }
                    this.qr_loading = false;
                    match &started {
                        Ok(_) if succeeded => {}
                        Ok(val) if !started_terminal => match parse_cstoa_oauth_payload(val) {
                            Some(parsed) if flow_id.is_some() => {
                                this.active_qr_flow_id = flow_id.clone();
                                this.qr_expires_at_ms = parsed.expires_at_ms;
                                match encode_qr_matrix_offline(&parsed.verification_uri_complete) {
                                    Ok(matrix) => this.qr_matrix = Some(matrix),
                                    Err(err) => this.qr_error = Some(err.into()),
                                }
                            }
                            _ => {
                                let msg = extract_cstoa_oauth_error(val)
                                    .unwrap_or_else(|| "未能获取扫码登录地址，请重试。".into());
                                this.qr_error = Some(msg.into());
                            }
                        },
                        Ok(val) => {
                            let msg = extract_cstoa_oauth_error(val)
                                .unwrap_or_else(|| "未能获取扫码登录地址，请重试。".into());
                            this.qr_error = Some(msg.into());
                        }
                        Err(err) => {
                            this.qr_error = Some(err.to_string().into());
                        }
                    }
                    cx.notify();
                    this.qr_matrix.is_some()
                })
                .unwrap_or(false);

            let mut already_terminal = started_terminal;
            let mut last_remaining_sec: Option<u64> = None;
            if live && let Some(id) = flow_id.as_deref() {
                loop {
                    let current = weak
                        .update(cx, |this, _| {
                            this.qr_generation == generation
                                && this.active_qr_flow_id.as_deref() == Some(id)
                                && now_epoch_ms() < this.qr_expires_at_ms
                        })
                        .unwrap_or(false);
                    if !current {
                        break;
                    }
                    // Retry transient failures until expiry.
                    if let Ok(status) = client
                        .get_auth_flow_status("cstoa".into(), "oauth".into())
                        .await
                    {
                        let is_current = status
                            .get("flowId")
                            .or_else(|| status.get("id"))
                            .and_then(Value::as_str)
                            == Some(id);
                        let state = status
                            .get("state")
                            .or_else(|| status.get("status"))
                            .and_then(Value::as_str);
                        if is_current && matches!(state, Some("succeeded" | "completed" | "done")) {
                            succeeded = true;
                            break;
                        }
                        if !is_current || matches!(state, Some("failed" | "cancelled" | "idle")) {
                            already_terminal = true;
                            let err_msg = is_current
                                .then(|| extract_cstoa_oauth_error(&status))
                                .flatten()
                                .unwrap_or_else(|| "扫码登录已结束，请重试。".into());
                            let _ = weak.update(cx, |this, cx| {
                                if this.qr_generation == generation {
                                    this.active_qr_flow_id = None;
                                    this.qr_matrix = None;
                                    this.qr_expires_at_ms = 0;
                                    this.qr_loading = false;
                                    this.qr_error = Some(err_msg.into());
                                    cx.notify();
                                }
                            });
                            break;
                        }
                    }
                    let (window_active, rem_ms) = weak
                        .update(cx, |this, cx| {
                            if generation != this.qr_generation {
                                return (false, 0u64);
                            }
                            let active = this
                                .window
                                .update(cx, |_, window, _| {
                                    let vp = window.viewport_size();
                                    window.is_window_active()
                                        && window.is_visible()
                                        && f32::from(vp.width) > 1.0
                                        && f32::from(vp.height) > 1.0
                                })
                                .unwrap_or(false);
                            let remaining_ms = this.qr_expires_at_ms.saturating_sub(now_epoch_ms());
                            let rem_sec = remaining_ms.div_ceil(1000);
                            if active && last_remaining_sec != Some(rem_sec) {
                                last_remaining_sec = Some(rem_sec);
                                cx.notify();
                            }
                            (active, remaining_ms)
                        })
                        .unwrap_or((false, 0));
                    let base_ms = if window_active { 250 } else { 1500 };
                    let poll_interval_ms = if rem_ms > 0 {
                        base_ms.min(rem_ms.max(50))
                    } else {
                        base_ms
                    };
                    cx.background_executor()
                        .timer(Duration::from_millis(poll_interval_ms))
                        .await;
                }
            }
            if succeeded {
                let refresh_client = client.clone();
                cx.background_executor()
                    .spawn(async move {
                        let _ = refresh_client.refresh_globals().await;
                    })
                    .detach();
            }
            if !succeeded
                && !already_terminal
                && let Some(id) = flow_id
            {
                let _ = client
                    .cancel_auth_flow("cstoa".into(), "oauth".into(), Some(id))
                    .await;
            }
            let _ = weak.update(cx, |this, cx| {
                if this.qr_generation != generation {
                    return;
                }
                this.qr_running = false;
                this.qr_poll_task = None;
                this.active_qr_flow_id = None;
                if succeeded {
                    cx.emit(LoginViewEvent::NavigateToAccount);
                }
                cx.notify();
            });
        }));
    }

    fn submit_cstoa_api_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving_key || !self.active || self.tab != LoginMethodTab::CstoaApiKey {
            return;
        }
        let text = Zeroizing::new(self.cstoa_api_key_input.read(cx).text().to_string());
        let raw_key = Zeroizing::new(text.trim().to_owned());
        if raw_key.is_empty() {
            self.cstoa_api_key_error = Some("请输入有效的 CSTOA 个人密钥。".into());
            cx.notify();
            return;
        }
        self.cstoa_api_key_error = None;
        self.saving_key = true;
        cx.notify();

        let generation = self.generation;
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let res = client
                .save_provider_api_key_with_cloudflare("cstoa".into(), raw_key, None, None, None)
                .await;
            if res.is_ok() {
                let _ = client.refresh_globals().await;
                let _ = client.refresh_models(None).await;
            }
            let _ = weak.update_in(cx, |this, window, cx| {
                this.saving_key = false;
                cx.notify();
                if this.generation != generation {
                    return;
                }
                match res {
                    Ok(_) => {
                        this.cstoa_api_key_input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        cx.emit(LoginViewEvent::NavigateToAccount);
                    }
                    Err(ClientError::BadRequest { message, .. }) => {
                        this.cstoa_api_key_error = Some(if message.is_empty() {
                            "密钥格式无效，请检查后重试。".into()
                        } else {
                            message.into()
                        });
                    }
                    Err(_) => cx.emit(LoginViewEvent::ErrorMessage(
                        "保存 CSTOA 密钥失败，请重试。".into(),
                    )),
                }
            });
        })
        .detach();
    }

    fn available_oauth_providers(
        snap_providers: Option<&[cst_client::ProviderStatusDto]>,
    ) -> Vec<(String, String)> {
        match snap_providers {
            None => vec![
                ("anthropic".into(), "Anthropic".into()),
                ("openai-codex".into(), "OpenAI Codex".into()),
                ("github-copilot".into(), "GitHub Copilot".into()),
            ],
            Some(list) => list
                .iter()
                .filter(|p| p.supports_oauth && p.id != "cstoa")
                .map(|p| (p.id.clone(), p.name.clone()))
                .collect(),
        }
    }

    fn reconcile_oauth_provider(
        &mut self,
        snap_providers: Option<&[cst_client::ProviderStatusDto]>,
    ) -> Vec<(String, String)> {
        let choices = Self::available_oauth_providers(snap_providers);
        if choices.is_empty() {
            self.oauth_dropdown_open = false;
            self.oauth_provider_index = 0;
            return choices;
        }
        if !choices
            .iter()
            .any(|(id, _)| id == &self.selected_oauth_provider_id)
        {
            self.selected_oauth_provider_id = choices[0].0.clone();
            self.oauth_provider_index = 0;
            self.oauth_dropdown_open = false;
        } else if self.oauth_provider_index >= choices.len() {
            self.oauth_provider_index = choices
                .iter()
                .position(|(id, _)| id == &self.selected_oauth_provider_id)
                .unwrap_or(0);
        }
        choices
    }

    fn toggle_oauth_menu(
        &mut self,
        choices: &[(String, String)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.oauth_submitting || self.close_open_dropdowns(window, cx) {
            return;
        }
        self.oauth_provider_index = choices
            .iter()
            .position(|(id, _)| id == &self.selected_oauth_provider_id)
            .unwrap_or(0);
        self.oauth_scroll.scroll_to_item(self.oauth_provider_index);
        self.oauth_dropdown_open = true;
        self.oauth_menu_focus.focus(window, cx);
        cx.notify();
    }

    fn select_oauth_provider(
        &mut self,
        provider: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.oauth_submitting {
            return;
        }
        if self.selected_oauth_provider_id != provider {
            self.cancel_provider_oauth(cx);
            self.selected_oauth_provider_id = provider.to_owned();
            self.oauth_prompt_input.update(cx, |inp, cx| {
                inp.set_value("", window, cx);
                inp.set_masked(false, window, cx);
            });
        }
        self.close_open_dropdowns(window, cx);
    }

    fn start_provider_oauth(
        &mut self,
        provider_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.oauth_pending {
            if self.oauth_active_provider.as_deref() == Some(provider_id.as_str())
                && let Some(ref url) = self.oauth_auth_url
            {
                open_url_in_trusted_browser(url);
                return;
            }
            self.cancel_provider_oauth(cx);
        }
        self.oauth_pending = true;
        self.oauth_active_provider = Some(provider_id.clone());
        self.oauth_flow_id = None;
        self.oauth_auth_url = None;
        self.oauth_user_code = None;
        self.oauth_prompt_id = None;
        self.oauth_prompt_label = None;
        self.oauth_submitting = false;
        self.oauth_error = None;
        self.oauth_prompt_input.update(cx, |inp, cx| {
            inp.set_value("", window, cx);
            inp.set_masked(false, window, cx);
        });
        cx.notify();

        let generation = self.generation;
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let res = client
                .start_auth_flow(provider_id.clone(), "oauth".into(), None)
                .await;
            let flow_id = match res {
                Ok(val) => {
                    let url_opt = val
                        .get("authUrl")
                        .and_then(|a| a.get("url"))
                        .or_else(|| val.get("url"))
                        .or_else(|| val.get("verificationUriComplete"))
                        .or_else(|| val.get("deviceCode").and_then(|d| d.get("verificationUri")))
                        .and_then(Value::as_str)
                        .map(str::to_owned);

                    let code_opt = val
                        .get("deviceCode")
                        .and_then(|d| d.get("userCode"))
                        .or_else(|| val.get("userCode"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(|s| SharedString::from(format!("授权码：{s}")));
                    let fid = val.get("flowId").and_then(Value::as_str).map(str::to_owned);
                    let _ = weak.update_in(cx, |this, window, cx| {
                        if current_oauth_request(
                            this.generation,
                            generation,
                            this.oauth_active_provider.as_deref(),
                            &provider_id,
                        ) {
                            if let Some(ref url) = url_opt {
                                open_url_in_trusted_browser(url);
                            }
                            this.oauth_flow_id = fid.clone();
                            this.oauth_auth_url = url_opt;
                            this.oauth_user_code = code_opt;
                            this.sync_oauth_prompt_from_status(&val, window, cx);
                            cx.notify();
                        }
                    });
                    fid
                }
                Err(err) => {
                    let _ = weak.update(cx, |this, cx| {
                        if this.generation == generation {
                            this.oauth_pending = false;
                            this.oauth_error = Some(err.to_string().into());
                            cx.notify();
                        }
                    });
                    return;
                }
            };

            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let still_alive = weak
                    .update(cx, |this, _| {
                        this.tab == LoginMethodTab::OAuth
                            && current_oauth_request(
                                this.generation,
                                generation,
                                this.oauth_active_provider.as_deref(),
                                &provider_id,
                            )
                    })
                    .unwrap_or(false);
                if !still_alive {
                    return;
                }
                let Ok(st) = client
                    .get_auth_flow_status(provider_id.clone(), "oauth".into())
                    .await
                else {
                    continue;
                };
                if let Some(ref expected) = flow_id
                    && st
                        .get("flowId")
                        .and_then(Value::as_str)
                        .is_some_and(|actual| actual != expected)
                {
                    let _ = weak.update(cx, |this, cx| {
                        if this.generation == generation {
                            this.oauth_pending = false;
                            cx.notify();
                        }
                    });
                    break;
                }
                let state = st
                    .get("state")
                    .or_else(|| st.get("status"))
                    .and_then(Value::as_str);
                if matches!(state, Some("succeeded" | "completed" | "done")) {
                    let _ = client.refresh_globals().await;
                    let _ = client.refresh_models(None).await;
                    let _ = weak.update(cx, |this, cx| {
                        if this.generation == generation {
                            this.oauth_pending = false;
                            this.oauth_active_provider = None;
                            this.oauth_flow_id = None;
                            cx.emit(LoginViewEvent::CredentialsSavedReturn);
                            cx.notify();
                        }
                    });
                    break;
                }
                if matches!(state, Some("failed" | "cancelled" | "idle")) {
                    let msg = st
                        .get("error")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("授权未完成")
                        .to_owned();
                    let _ = weak.update(cx, |this, cx| {
                        if this.generation == generation {
                            this.oauth_pending = false;
                            this.oauth_error = Some(msg.into());
                            cx.notify();
                        }
                    });
                    break;
                }
                let _ = weak.update_in(cx, |this, window, cx| {
                    if this.generation == generation {
                        if this.oauth_auth_url.is_none()
                            && let Some(url) = st
                                .get("authUrl")
                                .and_then(|a| a.get("url"))
                                .or_else(|| {
                                    st.get("deviceCode").and_then(|d| d.get("verificationUri"))
                                })
                                .and_then(Value::as_str)
                        {
                            this.oauth_auth_url = Some(url.to_owned());
                            open_url_in_trusted_browser(url);
                        }
                        if this.oauth_user_code.is_none()
                            && let Some(code) = st
                                .get("deviceCode")
                                .and_then(|d| d.get("userCode"))
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                        {
                            this.oauth_user_code =
                                Some(SharedString::from(format!("授权码：{code}")));
                        }
                        this.sync_oauth_prompt_from_status(&st, window, cx);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn sync_oauth_prompt_from_status(
        &mut self,
        status: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(prompt) = status.get("prompt").and_then(Value::as_object) else {
            self.oauth_prompt_id = None;
            self.oauth_prompt_label = None;
            return;
        };
        let Some(pid) = prompt.get("id").and_then(Value::as_str) else {
            return;
        };
        if self.oauth_prompt_id.as_deref() == Some(pid) {
            return;
        }
        let ptype = prompt.get("type").and_then(Value::as_str).unwrap_or("text");
        let label = if ptype == "manual_code" {
            "授权码或回调地址".to_owned()
        } else {
            prompt
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("授权码或回调地址")
                .to_owned()
        };
        let is_secret = ptype == "secret";
        self.oauth_prompt_id = Some(pid.to_owned());
        self.oauth_prompt_label = Some(label.into());
        self.oauth_prompt_input.update(cx, |inp, cx| {
            inp.set_masked(is_secret, window, cx);
            inp.focus(window, cx);
        });
    }

    fn submit_oauth_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.oauth_submitting {
            return;
        }
        let val = self.oauth_prompt_input.read(cx).value().trim().to_owned();
        let (Some(provider), Some(flow_id), Some(prompt_id)) = (
            self.oauth_active_provider.clone(),
            self.oauth_flow_id.clone(),
            self.oauth_prompt_id.clone(),
        ) else {
            if !self.oauth_pending {
                self.oauth_error = Some("请先点击上方按钮在浏览器中打开授权页面。".into());
            } else if val.is_empty() {
                self.oauth_error = Some("正在等待浏览器完成授权，请勿关闭授权窗口。".into());
            } else {
                self.oauth_error =
                    Some("当前服务支持浏览器自动回调，请在浏览器中确认授权。".into());
            }
            cx.notify();
            return;
        };
        if val.is_empty() {
            self.oauth_error = Some("请粘贴授权码或回调地址。".into());
            cx.notify();
            return;
        }
        self.oauth_submitting = true;
        self.oauth_error = None;
        cx.notify();
        let generation = self.generation;
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let res = client
                .respond_auth_flow(provider, "oauth".into(), flow_id, prompt_id, val)
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.oauth_submitting = false;
                if this.generation != generation {
                    return;
                }
                match res {
                    Ok(_) => {
                        this.oauth_prompt_id = None;
                        this.oauth_prompt_label = None;
                        this.oauth_prompt_input
                            .update(cx, |inp, cx| inp.set_value("", window, cx));
                    }
                    Err(err) => {
                        this.oauth_error = Some(err.to_string().into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn cancel_provider_oauth(&mut self, cx: &mut Context<Self>) {
        let provider = self.oauth_active_provider.take();
        let flow_id = self.oauth_flow_id.take();
        self.generation += 1;
        self.oauth_pending = false;
        self.oauth_auth_url = None;
        self.oauth_user_code = None;
        self.oauth_prompt_id = None;
        self.oauth_prompt_label = None;
        self.oauth_submitting = false;
        self.oauth_error = None;
        if let Some(pid) = provider {
            let client = self.client.clone();
            cx.spawn(async move |_, _| {
                let _ = client.cancel_auth_flow(pid, "oauth".into(), flow_id).await;
            })
            .detach();
        }
        cx.notify();
    }

    fn toggle_provider_menu(
        &mut self,
        choices: &[(String, String)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving_key || self.close_open_dropdowns(window, cx) {
            return;
        }
        self.provider_index = choices
            .iter()
            .position(|(id, _)| id == &self.selected_provider_id)
            .unwrap_or(0);
        self.provider_scroll.scroll_to_item(self.provider_index);
        self.provider_dropdown_open = true;
        self.provider_menu_focus.focus(window, cx);
        cx.notify();
    }

    fn select_api_key_provider(
        &mut self,
        provider: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving_key {
            return;
        }
        if self.selected_provider_id != provider {
            self.selected_provider_id = provider.to_owned();
            let snap = self.client.snapshot();
            let entry = snap
                .auth_providers
                .as_ref()
                .and_then(|list| list.iter().find(|p| p.id == provider));
            let default_url = entry
                .and_then(|p| p.default_base_url.clone())
                .unwrap_or_default();
            let configured_url = entry.and_then(|p| p.configured_base_url.clone());
            self.override_base_url = configured_url.as_deref().is_some_and(|u| {
                !u.trim().is_empty() && u.trim_end_matches('/') != default_url.trim_end_matches('/')
            });
            let initial_url = configured_url.unwrap_or(default_url);
            let initial_acc = entry
                .and_then(|p| p.cloudflare_account_id.clone())
                .unwrap_or_default();
            let initial_gw = entry
                .and_then(|p| p.cloudflare_gateway_id.clone())
                .unwrap_or_default();
            self.api_key_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.set_masked(true, window, cx);
            });
            self.base_url_input
                .update(cx, |input, cx| input.set_value(initial_url, window, cx));
            self.account_id_input
                .update(cx, |input, cx| input.set_value(initial_acc, window, cx));
            self.gateway_id_input
                .update(cx, |input, cx| input.set_value(initial_gw, window, cx));
            self.api_key_error = None;
        }
        self.close_open_dropdowns(window, cx);
    }

    fn available_api_key_providers(
        snap_providers: Option<&[cst_client::ProviderStatusDto]>,
    ) -> Vec<(String, String)> {
        match snap_providers {
            None => vec![
                ("deepseek".into(), "DeepSeek".into()),
                ("openai".into(), "OpenAI".into()),
                ("anthropic".into(), "Anthropic".into()),
                ("cstoa".into(), "计维CSTOA".into()),
            ],
            Some(list) => {
                let mut out: Vec<(String, String)> = list
                    .iter()
                    .filter(|p| p.supports_api_key && !p.custom.unwrap_or(false))
                    .map(|p| (p.id.clone(), p.name.clone()))
                    .collect();
                if let Some(pos) = out.iter().position(|(id, _)| id == "deepseek") {
                    let ds = out.remove(pos);
                    out.insert(0, ds);
                }
                out
            }
        }
    }

    fn reconcile_api_key_provider(
        &mut self,
        snap_providers: Option<&[cst_client::ProviderStatusDto]>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<(String, String)> {
        let choices = Self::available_api_key_providers(snap_providers);
        if choices.is_empty() {
            self.provider_dropdown_open = false;
            self.provider_index = 0;
            return choices;
        }
        if !choices
            .iter()
            .any(|(id, _)| id == &self.selected_provider_id)
        {
            let next_id = choices[0].0.clone();
            self.selected_provider_id = next_id.clone();
            self.provider_index = 0;
            self.provider_dropdown_open = false;
            let entry = snap_providers.and_then(|list| list.iter().find(|p| p.id == next_id));
            let default_url = entry
                .and_then(|p| p.default_base_url.clone())
                .unwrap_or_default();
            let configured_url = entry.and_then(|p| p.configured_base_url.clone());
            self.override_base_url = configured_url.as_deref().is_some_and(|u| {
                !u.trim().is_empty() && u.trim_end_matches('/') != default_url.trim_end_matches('/')
            });
            let initial_url = configured_url.unwrap_or(default_url);
            let initial_acc = entry
                .and_then(|p| p.cloudflare_account_id.clone())
                .unwrap_or_default();
            let initial_gw = entry
                .and_then(|p| p.cloudflare_gateway_id.clone())
                .unwrap_or_default();
            self.base_url_input
                .update(cx, |input, cx| input.set_value(initial_url, window, cx));
            self.account_id_input
                .update(cx, |input, cx| input.set_value(initial_acc, window, cx));
            self.gateway_id_input
                .update(cx, |input, cx| input.set_value(initial_gw, window, cx));
        } else if self.provider_index >= choices.len() {
            self.provider_index = choices
                .iter()
                .position(|(id, _)| id == &self.selected_provider_id)
                .unwrap_or(0);
        }
        choices
    }

    fn submit_api_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving_key || !self.active || self.tab != LoginMethodTab::ApiKey {
            return;
        }
        let snap = self.client.snapshot();
        let choices = self.reconcile_api_key_provider(
            snap.auth_providers.as_deref().map(Vec::as_slice),
            window,
            cx,
        );
        if choices.is_empty()
            || !choices
                .iter()
                .any(|(id, _)| id == &self.selected_provider_id)
        {
            self.api_key_error = Some("当前无支持 API Key 的提供商。".into());
            cx.notify();
            return;
        }
        let provider = self.selected_provider_id.clone();
        let is_cf_workers = provider == "cloudflare-workers-ai";
        let is_cf_gateway = provider == "cloudflare-ai-gateway";
        let account_id = if is_cf_workers || is_cf_gateway {
            let v = self.account_id_input.read(cx).value().trim().to_owned();
            if v.is_empty() {
                self.api_key_error = Some("请输入 Account ID。".into());
                cx.notify();
                return;
            }
            Some(v)
        } else {
            None
        };
        let gateway_id = if is_cf_gateway {
            let v = self.gateway_id_input.read(cx).value().trim().to_owned();
            if v.is_empty() {
                self.api_key_error = Some("请输入 Gateway ID。".into());
                cx.notify();
                return;
            }
            Some(v)
        } else {
            None
        };
        let text = Zeroizing::new(self.api_key_input.read(cx).text().to_string());
        let raw_key = Zeroizing::new(text.trim().to_owned());
        if raw_key.is_empty() {
            self.api_key_error = Some("请输入有效的 API Key。".into());
            cx.notify();
            return;
        }
        self.close_open_dropdowns(window, cx);
        self.api_key_error = None;
        let sel_entry = snap
            .auth_providers
            .as_ref()
            .and_then(|list| list.iter().find(|p| p.id == provider));
        let endpoint_mode = sel_entry
            .and_then(|p| p.endpoint_mode.as_deref())
            .unwrap_or(if is_cf_workers || is_cf_gateway {
                "cloudflare_template"
            } else if matches!(
                provider.as_str(),
                "opencode-go" | "opencode" | "openrouter" | "fireworks"
            ) {
                "multi_endpoint"
            } else if matches!(
                provider.as_str(),
                "cstoa"
                    | "openai-codex"
                    | "github-copilot"
                    | "google-gemini-cli"
                    | "google-antigravity"
            ) {
                "managed_oauth"
            } else {
                "single"
            });
        let base_url = if endpoint_mode == "single" {
            let def = sel_entry
                .and_then(|p| p.default_base_url.as_deref())
                .unwrap_or("");
            let has_override = sel_entry
                .and_then(|p| p.configured_base_url.as_deref())
                .is_some();
            if self.override_base_url {
                let b = self.base_url_input.read(cx).value().trim().to_owned();
                if !b.is_empty() && b.trim_end_matches('/') != def.trim_end_matches('/') {
                    Some(b)
                } else if has_override && !def.is_empty() {
                    Some(def.to_owned())
                } else {
                    None
                }
            } else if has_override && !def.is_empty() {
                Some(def.to_owned())
            } else {
                None
            }
        } else {
            None
        };
        self.saving_key = true;
        cx.notify();

        let generation = self.generation;
        let client = self.client.clone();
        let is_cstoa = provider == "cstoa";
        cx.spawn_in(window, async move |weak, cx| {
            let res = client
                .save_provider_api_key_with_cloudflare(
                    provider, raw_key, base_url, account_id, gateway_id,
                )
                .await;
            if res.is_ok() {
                let _ = client.refresh_globals().await;
                let _ = client.refresh_models(None).await;
            }
            let _ = weak.update_in(cx, |this, window, cx| {
                this.saving_key = false;
                cx.notify();
                if this.generation != generation {
                    return;
                }
                match res {
                    Ok(_) => {
                        this.api_key_input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        this.account_id_input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        this.gateway_id_input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        if is_cstoa {
                            cx.emit(LoginViewEvent::NavigateToAccount);
                        } else {
                            cx.emit(LoginViewEvent::CredentialsSavedReturn);
                        }
                    }
                    Err(ClientError::BadRequest { message, .. }) => {
                        this.api_key_error = Some(if message.is_empty() {
                            "凭据格式无效，请检查后重试。".into()
                        } else {
                            message.into()
                        });
                    }
                    Err(_) => cx.emit(LoginViewEvent::ErrorMessage(
                        "保存凭据失败，请重试。".into(),
                    )),
                }
            });
        })
        .detach();
    }

    fn toggle_custom_protocol_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving_custom_gateway || self.close_open_dropdowns(window, cx) {
            return;
        }
        self.custom_protocol_index = CustomApiProtocol::ALL
            .iter()
            .position(|p| *p == self.custom_protocol)
            .unwrap_or(0);
        self.custom_protocol_scroll
            .scroll_to_item(self.custom_protocol_index);
        self.custom_protocol_dropdown_open = true;
        self.custom_protocol_menu_focus.focus(window, cx);
        cx.notify();
    }

    fn select_custom_protocol(
        &mut self,
        protocol: CustomApiProtocol,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving_custom_gateway {
            return;
        }
        self.custom_protocol = protocol;
        self.custom_gateway_error = None;
        self.close_open_dropdowns(window, cx);
    }

    fn submit_custom_gateway(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving_custom_gateway || !self.active || self.tab != LoginMethodTab::CustomGateway {
            return;
        }
        let service_id = self
            .custom_service_id_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let base_url = self
            .custom_base_url_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let model_id = self
            .custom_model_id_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let raw_key_text = Zeroizing::new(self.custom_api_key_input.read(cx).text().to_string());
        let raw_key = Zeroizing::new(raw_key_text.trim().to_owned());

        if service_id.is_empty() || base_url.is_empty() || model_id.is_empty() {
            self.custom_gateway_error = Some("请完整填写服务 ID、Base URL 与默认模型 ID。".into());
            cx.notify();
            return;
        }

        self.close_open_dropdowns(window, cx);
        self.custom_gateway_error = None;
        self.saving_custom_gateway = true;
        cx.notify();

        let mut payload = serde_json::Map::new();
        payload.insert("id".into(), Value::String(service_id.clone()));
        payload.insert("name".into(), Value::String(service_id));
        payload.insert("baseUrl".into(), Value::String(base_url));
        payload.insert(
            "api".into(),
            Value::String(self.custom_protocol.wire_value().to_owned()),
        );
        payload.insert(
            "models".into(),
            Value::Array(vec![json!({
                "id": model_id,
                "name": model_id,
                "contextWindow": 128_000_u64,
                "maxTokens": 16_384_u64,
                "reasoning": false,
                "image": false,
            })]),
        );
        let key = (!raw_key.is_empty()).then_some(raw_key);

        let generation = self.generation;
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let res = client.save_custom_provider(payload, key).await;
            if res.is_ok() {
                let _ = client.refresh_globals().await;
                let _ = client.refresh_models(None).await;
            }
            let _ = weak.update_in(cx, |this, window, cx| {
                this.saving_custom_gateway = false;
                cx.notify();
                if this.generation != generation {
                    return;
                }
                match res {
                    Ok(_) => {
                        this.custom_service_id_input
                            .update(cx, |i, cx| i.set_value("", window, cx));
                        this.custom_base_url_input
                            .update(cx, |i, cx| i.set_value("", window, cx));
                        this.custom_model_id_input
                            .update(cx, |i, cx| i.set_value("", window, cx));
                        this.custom_api_key_input.update(cx, |i, cx| {
                            i.set_value("", window, cx);
                            i.set_masked(true, window, cx);
                        });
                        cx.emit(LoginViewEvent::CredentialsSavedReturn);
                    }
                    Err(ClientError::BadRequest { message, .. }) => {
                        this.custom_gateway_error = Some(if message.is_empty() {
                            "无法保存自定义网关，请检查填写内容。".into()
                        } else {
                            message.into()
                        });
                    }
                    Err(_) => cx.emit(LoginViewEvent::ErrorMessage(
                        "保存自定义网关失败，请重试。".into(),
                    )),
                }
            });
        })
        .detach();
    }

    fn render_entry_pane(
        &mut self,
        palette: &DesktopPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let entry_secondary_btn =
            |id: &'static str, icon: IconName, label: &'static str, palette: &DesktopPalette| {
                apply_scale(div(), scale::UI_MEDIUM)
                    .id(id)
                    .test_support()
                    .a11y_button(id, label)
                    .w_full()
                    .h(height::FIELD)
                    .px(space::COMPONENT)
                    .rounded(radius::CONTROL)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .bg(palette.bg_elevated)
                    .shadow(outline_action_shadow(palette))
                    .text_color(palette.text_primary)
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(space::INLINE)
                    .hover(|s| s.bg(palette.bg_surface))
                    .child(
                        Icon::new(icon)
                            .size(px(14.0))
                            .text_color(palette.text_primary),
                    )
                    .child(cjk_inline_label(label))
            };

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(space::SECTION)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::DETAIL)
                    .child(
                        apply_scale(div(), scale::TITLE)
                            .text_color(palette.text_primary)
                            .child(cjk_inline_label("登录 CST Pilot")),
                    )
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .line_height(px(18.0))
                            .text_color(palette.text_secondary)
                            .child("选择登录方式"),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::INLINE)
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("login-entry-cstoa-qr-btn")
                            .test_support()
                            .a11y_button("login-entry-cstoa-qr-btn", "使用 CSTOA 扫码登录")
                            .w_full()
                            .h(height::FIELD)
                            .px(space::COMPONENT)
                            .rounded(radius::CONTROL)
                            .bg(palette.accent_solid)
                            .shadow(primary_action_shadow(palette))
                            .text_color(palette.text_on_accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(space::INLINE)
                            .hover(|s| s.bg(palette.accent_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.navigate_from_entry(LoginMethodTab::CstoaQr, cx);
                            }))
                            .child(
                                Icon::new(IconName::QrCode)
                                    .size(px(14.0))
                                    .text_color(palette.text_on_accent),
                            )
                            .child(cjk_inline_label("使用 CSTOA 扫码登录")),
                    )
                    .child(
                        entry_secondary_btn(
                            "login-entry-apikey-btn",
                            IconName::KeyRound,
                            "API Key 登录",
                            palette,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.navigate_from_entry(LoginMethodTab::ApiKey, cx);
                        })),
                    )
                    .child(
                        entry_secondary_btn(
                            "login-entry-oauth-btn",
                            IconName::ShieldCheck,
                            "OAuth 登录",
                            palette,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.navigate_from_entry(LoginMethodTab::OAuth, cx);
                        })),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(height::INLINE)
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .child(div().flex_1().h(px(1.0)).bg(palette.border_subtle))
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .text_color(palette.text_muted)
                            .child(cjk_inline_label("其他连接方式")),
                    )
                    .child(div().flex_1().h(px(1.0)).bg(palette.border_subtle)),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::INLINE)
                    .child(
                        entry_secondary_btn(
                            "login-goto-custom-gateway-btn",
                            IconName::SlidersHorizontal,
                            "自定义网关",
                            palette,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.navigate_from_entry(LoginMethodTab::CustomGateway, cx);
                        })),
                    )
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .id("login-skip-to-home-btn")
                            .test_support()
                            .a11y_button("login-skip-to-home-btn", "跳过，直接进入主页")
                            .w_full()
                            .h(height::COMPACT)
                            .px(space::COMPONENT)
                            .rounded(radius::CONTROL)
                            .text_color(palette.text_secondary)
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(space::INLINE)
                            .hover(|s| s.bg(palette.bg_item_hover).text_color(palette.text_primary))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(LoginViewEvent::CredentialsSavedReturn);
                            }))
                            .child(cjk_inline_label("跳过，直接进入主页"))
                            .child(
                                Icon::new(IconName::ArrowRight)
                                    .size(px(12.0))
                                    .text_color(palette.text_secondary),
                            ),
                    ),
            )
    }

    fn render_cstoa_qr_pane(
        &mut self,
        palette: &DesktopPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if self.active
            && self.qr_matrix.is_none()
            && !self.qr_running
            && self.qr_error.is_none()
            && self.qr_expires_at_ms == 0
        {
            let ent = cx.entity();
            cx.defer(move |cx| ent.update(cx, |this, cx| this.start_cstoa_qr_flow(cx)));
        }

        let now = now_epoch_ms();
        let expired = self.qr_expires_at_ms > 0 && now >= self.qr_expires_at_ms;
        let rem_secs = if self.qr_expires_at_ms > now {
            Some(self.qr_expires_at_ms.saturating_sub(now).div_ceil(1000))
        } else {
            None
        };

        let has_live_qr = self.qr_matrix.is_some() && !expired;
        let qr_pending =
            self.qr_loading || (self.qr_running && self.qr_error.is_none() && !expired);
        let qr_dark_ink = DesktopPalette::light().text_primary;
        let is_dark_theme = palette.mode.is_dark();

        let qr_box = if let Some(ref qr_matrix) = self.qr_matrix
            && !expired
        {
            let matrix = Arc::clone(qr_matrix);
            let qr_canvas = gpui::canvas(
                |_, _, _| {},
                move |bounds, _, window, _cx| {
                    let n = matrix.width;
                    if n == 0 {
                        return;
                    }
                    let side = f32::from(bounds.size.width).min(f32::from(bounds.size.height));
                    let scale = window.scale_factor().max(1.0);
                    let origin_x =
                        f32::from(bounds.origin.x) + (f32::from(bounds.size.width) - side) * 0.5;
                    let origin_y =
                        f32::from(bounds.origin.y) + (f32::from(bounds.size.height) - side) * 0.5;
                    let edge = |idx: usize| -> f32 {
                        ((idx as f32 * side * scale) / (n as f32)).round() / scale
                    };
                    for row in 0..n {
                        let y0 = origin_y + edge(row);
                        let y1 = origin_y + edge(row + 1);
                        let h = (y1 - y0).max(1.0 / scale);
                        let mut col = 0;
                        while col < n {
                            if !matrix.dark[row * n + col] {
                                col += 1;
                                continue;
                            }
                            let start_col = col;
                            while col < n && matrix.dark[row * n + col] {
                                col += 1;
                            }
                            let x0 = origin_x + edge(start_col);
                            let x1 = origin_x + edge(col);
                            let w = (x1 - x0).max(1.0 / scale);
                            window.paint_quad(gpui::fill(
                                gpui::Bounds::new(
                                    gpui::point(px(x0), px(y0)),
                                    gpui::size(px(w), px(h)),
                                ),
                                qr_dark_ink,
                            ));
                        }
                    }
                },
            )
            .size_full();

            // `PidTB` (`148×148`) inside `kzCcS` (`172×172`, `$bg-elevated`).
            // In dark theme the inner `148×148` plate keeps a light scanning background (`$text-welcome`).
            let qr_plate = div()
                .w(px(148.0))
                .h(px(148.0))
                .when(is_dark_theme, |el| {
                    el.p(px(6.0))
                        .rounded(radius::CONTROL)
                        .bg(palette.text_welcome)
                })
                .child(qr_canvas);

            div()
                .id("cstoa-qr-image-box")
                .test_support()
                .a11y_image("cstoa-qr-image-box", "CSTOA 扫码登录二维码")
                .w(px(172.0))
                .h(px(172.0))
                .rounded(radius::ROW)
                .border_1()
                .border_color(palette.border_subtle)
                .bg(palette.bg_elevated)
                .shadow(palette.craft_stack_shadows())
                .flex()
                .items_center()
                .justify_center()
                .child(qr_plate)
                .into_any_element()
        } else {
            let placeholder_msg = if qr_pending {
                SharedString::from("正在生成本地二维码…")
            } else if expired {
                SharedString::from("二维码已过期")
            } else if let Some(ref err) = self.qr_error {
                err.clone()
            } else {
                SharedString::from("点击下方刷新获取二维码")
            };
            div()
                .id("cstoa-qr-refresh-placeholder")
                .test_support()
                .a11y_status("cstoa-qr-refresh-placeholder", placeholder_msg.clone())
                .w(px(172.0))
                .h(px(172.0))
                .px(space::COMPONENT)
                .rounded(radius::ROW)
                .border_1()
                .border_color(palette.border_subtle)
                .bg(palette.bg_surface)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(space::INLINE)
                .child(
                    apply_scale(div(), scale::CAPTION)
                        .text_color(if self.qr_error.is_some() {
                            palette.status_danger
                        } else {
                            palette.text_secondary
                        })
                        .child(placeholder_msg),
                )
                .into_any_element()
        };

        let countdown_text = match rem_secs {
            Some(s) => {
                let mins = s / 60;
                let secs = s % 60;
                SharedString::from(format!("{mins:02}:{secs:02}"))
            }
            None if qr_pending => SharedString::from("加载中"),
            None if expired => SharedString::from("00:00"),
            None => SharedString::from("待刷新"),
        };

        let dot_color = if has_live_qr {
            palette.status_success
        } else if qr_pending {
            palette.status_warning
        } else {
            palette.text_muted
        };

        div()
            .w_full()
            .flex()
            .flex_col()
            .items_start()
            .gap(space::SECTION)
            // `NOsAI > DpDFp`: left-aligned title inside unified 300px column
            .child(
                apply_scale(div(), scale::TITLE)
                    .w_full()
                    .text_color(palette.text_primary)
                    .child(cjk_inline_label("扫码登录 CSTOA")),
            )
            // `fYIuf`: `172×172` QR box + `N1Rfg` status row
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(space::COMPONENT)
                    .child(qr_box)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(space::INLINE)
                            .child(
                                div()
                                    .w(px(6.0))
                                    .h(px(6.0))
                                    .rounded(radius::FULL)
                                    .bg(dot_color),
                            )
                            .children(has_live_qr.then(|| {
                                apply_scale(div(), scale::CAPTION)
                                    .text_color(palette.text_secondary)
                                    .child(cjk_inline_label("等待扫码 ·"))
                            }))
                            .child(
                                apply_scale(div(), scale::CAPTION)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .font_features(motion::tabular_nums_features())
                                    .text_color(if has_live_qr {
                                        palette.text_primary
                                    } else {
                                        palette.text_secondary
                                    })
                                    .child(countdown_text),
                            )
                            .child(div().w(px(1.0)).h(px(12.0)).bg(palette.border_strong))
                            .child(
                                apply_scale(div(), scale::CAPTION_MEDIUM)
                                    .id("cstoa-qr-refresh-btn")
                                    .test_support()
                                    .a11y_button("cstoa-qr-refresh-btn", "刷新二维码")
                                    .h(height::INLINE)
                                    .px(space::TIGHT)
                                    .rounded(radius::CONTROL)
                                    .text_color(palette.accent_ink)
                                    .flex()
                                    .items_center()
                                    .gap(space::TIGHT)
                                    .hover(|s| s.bg(palette.bg_item_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if !this.qr_loading {
                                            this.refresh_cstoa_qr_flow(cx);
                                            cx.notify();
                                        }
                                    }))
                                    .child(motion::animated_spin_icon(
                                        "cstoa-qr-refresh",
                                        IconName::RefreshCw,
                                        px(12.0),
                                        palette.accent_ink,
                                        self.qr_loading,
                                        window,
                                        cx,
                                    ))
                                    .child(cjk_inline_label("刷新")),
                            ),
                    ),
            )
            // `xdopY > uVCh3`: `40px` outline button switching to dedicated CSTOA API Key (`KpugI`)
            .child(
                apply_scale(div(), scale::UI_MEDIUM)
                    .id("login-cstoa-switch-apikey-btn")
                    .test_support()
                    .a11y_button("login-cstoa-switch-apikey-btn", "改用 CSTOA API Key")
                    .w_full()
                    .h(height::FIELD)
                    .px(space::COMPONENT)
                    .rounded(radius::CONTROL)
                    .border_1()
                    .border_color(palette.border_strong)
                    .bg(palette.bg_workspace)
                    .shadow(outline_action_shadow(palette))
                    .text_color(palette.text_primary)
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(space::INLINE)
                    .hover(|s| s.bg(palette.bg_surface))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_tab(LoginMethodTab::CstoaApiKey, cx);
                    }))
                    .child(
                        Icon::new(IconName::KeyRound)
                            .size(px(14.0))
                            .text_color(palette.text_primary),
                    )
                    .child(cjk_inline_label("改用 CSTOA API Key")),
            )
    }

    fn render_cstoa_apikey_pane(
        &mut self,
        mono_family: SharedString,
        palette: &DesktopPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let key_focused = self
            .cstoa_api_key_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let focus_t =
            motion::animated_state_progress("login-cstoa-apikey-focus", key_focused, window, cx);
        let err_t = motion::animated_state_progress(
            "login-cstoa-apikey-error",
            self.cstoa_api_key_error.is_some(),
            window,
            cx,
        );
        let key_border = motion::lerp_hsla(
            motion::lerp_hsla(palette.border_strong, palette.border_focus, focus_t),
            palette.status_danger,
            err_t,
        );

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(space::SECTION)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::DETAIL)
                    .child(
                        apply_scale(div(), scale::TITLE)
                            .text_color(palette.text_primary)
                            .child(cjk_inline_label("使用 CSTOA API Key 登录")),
                    )
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .line_height(px(18.0))
                            .text_color(palette.text_secondary)
                            .child(
                                "填写在 CSTOA AI Console 创建的个人密钥，登录后自动同步团队模型与可用积分。",
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::DETAIL)
                    .child(
                        apply_scale(div(), scale::CAPTION_MEDIUM)
                            .text_color(palette.text_primary)
                            .child(cjk_inline_label("CSTOA 个人密钥")),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(height::FIELD)
                            .px(space::COMPONENT)
                            .rounded(radius::CONTROL)
                            .border_1()
                            .border_color(key_border)
                            .bg(palette.bg_workspace)
                            .shadow(palette.inline_edit_shadows(focus_t * (1.0 - err_t)))
                            .flex()
                            .items_center()
                            .child(
                                div().flex_1().min_w_0().font_family(mono_family).child(
                                    Input::new(&self.cstoa_api_key_input)
                                        .accessibility_id("login-cstoa-apikey-input")
                                        .content_type(InputContentType::Password)
                                        .disabled(self.saving_key)
                                        .aria_label("CSTOA 个人密钥")
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .p_0()
                                        .mask_toggle(),
                                ),
                            ),
                    )
                    .children(self.cstoa_api_key_error.clone().map(|err_msg| {
                        apply_scale(div(), scale::CAPTION)
                            .id("login-cstoa-apikey-error-text")
                            .test_support()
                            .a11y_status("login-cstoa-apikey-error-text", err_msg.clone())
                            .text_color(palette.status_danger)
                            .child(err_msg)
                    })),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::INLINE)
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("login-cstoa-apikey-save-btn")
                            .test_support()
                            .a11y_button(
                                "login-cstoa-apikey-save-btn",
                                if self.saving_key {
                                    "正在验证"
                                } else {
                                    "验证密钥并登录"
                                },
                            )
                            .w_full()
                            .h(height::FIELD)
                            .px(space::COMPONENT)
                            .rounded(radius::CONTROL)
                            .bg(palette.accent_solid)
                            .shadow(primary_action_shadow(palette))
                            .text_color(palette.text_on_accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(palette.accent_hover))
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.submit_cstoa_api_key(w, cx);
                            }))
                            .child(cjk_inline_label(if self.saving_key {
                                "正在验证…"
                            } else {
                                "验证密钥并登录"
                            })),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("login-cstoa-switch-qr-btn")
                            .test_support()
                            .a11y_button("login-cstoa-switch-qr-btn", "改用手机扫码登录")
                            .w_full()
                            .h(height::FIELD)
                            .px(space::COMPONENT)
                            .rounded(radius::CONTROL)
                            .border_1()
                            .border_color(palette.border_strong)
                            .bg(palette.bg_workspace)
                            .shadow(outline_action_shadow(palette))
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(space::INLINE)
                            .hover(|s| s.bg(palette.bg_surface))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_tab(LoginMethodTab::CstoaQr, cx);
                            }))
                            .child(
                                Icon::new(IconName::QrCode)
                                    .size(px(14.0))
                                    .text_color(palette.text_primary),
                            )
                            .child(cjk_inline_label("改用手机扫码登录")),
                    ),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_oauth_pane(
        &mut self,
        snap_providers: Option<&[cst_client::ProviderStatusDto]>,
        mono_family: SharedString,
        palette: &DesktopPalette,
        transparency_enabled: bool,
        scale_factor: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let oauth_choices = self.reconcile_oauth_provider(snap_providers);
        let selected_name = oauth_choices
            .iter()
            .find(|(id, _)| id == &self.selected_oauth_provider_id)
            .map(|(_, name)| name.clone())
            .unwrap_or_else(|| "暂无可用授权服务".to_owned());

        let menu_p = motion::surface_presence(
            "login-oauth-provider-pop-p",
            self.oauth_dropdown_open,
            motion::POPOVER_OPEN,
            window,
            cx,
        );
        let menu_interactive = self.oauth_dropdown_open;
        let oauth_menu_opt =
            (menu_interactive || menu_p > 0.001).then(|| {
                let mut list_rows = div().w_full().flex().flex_col().gap(space::MICRO);
                for (idx, (pid, pname)) in oauth_choices.iter().enumerate() {
                    let active = self.oauth_provider_index == idx;
                    let opt_label = SharedString::from(pname.clone());
                    let base_item = apply_scale(div(), scale::UI)
                        .relative()
                        .flex_shrink_0()
                        .h(height::CONTROL)
                        .px(space::INLINE)
                        .rounded(radius::CONTROL)
                        .bg(if active {
                            palette.bg_item_active
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .text_color(palette.text_primary)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(space::INLINE)
                        .child(div().min_w_0().truncate().child(opt_label.clone()))
                        .children(active.then(|| {
                            Icon::new(IconName::Check)
                                .size(px(14.0))
                                .text_color(palette.accent_ink)
                        }));
                    let item = if menu_interactive {
                        let pid_click = pid.clone();
                        let opt_id = SharedString::from(format!("login-oauth-provider-{pid}"));
                        let hover_bg = if active {
                            palette.bg_item_active
                        } else {
                            palette.bg_item_hover
                        };
                        base_item
                            .id(opt_id.clone())
                            .test_support()
                            .a11y_listitem(opt_id, opt_label, active)
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select_oauth_provider(&pid_click, window, cx);
                            }))
                            .into_any_element()
                    } else {
                        base_item.into_any_element()
                    };
                    list_rows = list_rows.child(item);
                }

                let list = if menu_interactive {
                    crate::theme::smooth_scroll::smooth_wheel_scroll(
                        &self.oauth_scroll,
                        &self.oauth_smooth_scroll,
                        cx.reduce_motion(),
                        div()
                            .id("login-oauth-provider-menu-scroll")
                            .track_scroll(&self.oauth_scroll)
                            .w_full()
                            .max_h(px(220.0))
                            .overflow_y_scroll()
                            .child(list_rows),
                    )
                    .into_any_element()
                } else {
                    let offset_y = self.oauth_scroll.offset().y;
                    div()
                        .w_full()
                        .max_h(px(220.0))
                        .overflow_hidden()
                        .child(div().relative().top(offset_y).child(list_rows))
                        .into_any_element()
                };

                let popover_panel = render_frosted_surface(
                    if menu_interactive {
                        "login-oauth-provider-popover"
                    } else {
                        "login-oauth-provider-popover-exit"
                    },
                    FrostedGlassSpec::popover(palette).with_opacity(menu_p),
                    palette.bg_glass,
                    transparency_enabled,
                    scale_factor,
                )
                .p(space::TIGHT)
                .rounded(radius::ROW)
                .border_1()
                .border_color(palette.border_hairline);

                let popover_panel = if menu_interactive {
                    popover_panel
                        .test_support()
                        .a11y_dialog("login-oauth-provider-popover", "选择授权服务")
                        .occlude()
                        .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            div()
                                .relative()
                                .w_full()
                                .focus_trap("login-oauth-provider-focus", &self.oauth_menu_focus)
                                .on_key_down(cx.listener({
                                    let choices = oauth_choices.clone();
                                    move |this, event: &gpui::KeyDownEvent, window, cx| {
                                        if crate::settings::move_picker_cursor(
                                            event,
                                            &mut this.oauth_provider_index,
                                            choices.len(),
                                            &this.oauth_scroll,
                                        ) {
                                            cx.notify();
                                            cx.stop_propagation();
                                        } else if crate::settings::activates_button(event) {
                                            if let Some((id, _)) =
                                                choices.get(this.oauth_provider_index)
                                            {
                                                this.select_oauth_provider(id, window, cx);
                                            }
                                            cx.stop_propagation();
                                        }
                                    }
                                }))
                                .child(list),
                        )
                        .into_any_element()
                } else {
                    popover_panel
                        .child(div().relative().w_full().child(list))
                        .into_any_element()
                };

                div().absolute().top(px(66.0)).left_0().right_0().child(
                    motion::apply_popover_motion(
                        div().rounded(radius::ROW).child(popover_panel),
                        menu_p,
                        -6.0,
                        scale_factor,
                        Vec::new(),
                    ),
                )
            });

        let prompt_focused = self
            .oauth_prompt_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let prompt_focus_t =
            motion::animated_state_progress("login-oauth-prompt-focus", prompt_focused, window, cx);
        let prompt_err_t = motion::animated_state_progress(
            "login-oauth-prompt-error",
            self.oauth_error.is_some(),
            window,
            cx,
        );
        let prompt_border = motion::lerp_hsla(
            motion::lerp_hsla(palette.border_strong, palette.border_focus, prompt_focus_t),
            palette.status_danger,
            prompt_err_t,
        );

        let selected_pid_for_open = self.selected_oauth_provider_id.clone();
        let has_oauth_choices = !oauth_choices.is_empty();
        let prompt_label = self
            .oauth_prompt_label
            .clone()
            .unwrap_or_else(|| SharedString::from("授权码或回调地址"));

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(space::SECTION)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::DETAIL)
                    .child(
                        apply_scale(div(), scale::TITLE)
                            .text_color(palette.text_primary)
                            .child(cjk_inline_label("第三方 OAuth 授权")),
                    )
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .line_height(px(18.0))
                            .text_color(palette.text_secondary)
                            .child("在系统浏览器完成官方登录授权后，回贴页面显示的授权码。"),
                    ),
            )
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::COMPONENT)
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(space::DETAIL)
                            .child(
                                apply_scale(div(), scale::CAPTION_MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child(cjk_inline_label("授权服务")),
                            )
                            .child(
                                apply_scale(div(), scale::UI)
                                    .id("login-oauth-provider-trigger")
                                    .test_support()
                                    .a11y_toggle_button(
                                        "login-oauth-provider-trigger",
                                        format!("授权服务：{selected_name}"),
                                        self.oauth_dropdown_open,
                                    )
                                    .track_focus(&self.oauth_trigger_focus)
                                    .tab_index(0)
                                    .on_key_down(cx.listener({
                                        let choices = oauth_choices.clone();
                                        move |this, event: &gpui::KeyDownEvent, window, cx| {
                                            if crate::settings::activates_button(event) {
                                                this.toggle_oauth_menu(&choices, window, cx);
                                                cx.stop_propagation();
                                            }
                                        }
                                    }))
                                    .w_full()
                                    .h(height::FIELD)
                                    .px(space::COMPONENT)
                                    .rounded(radius::CONTROL)
                                    .border_1()
                                    .border_color(palette.border_strong)
                                    .bg(if self.oauth_dropdown_open {
                                        palette.bg_item_active
                                    } else {
                                        palette.bg_workspace
                                    })
                                    .text_color(palette.text_primary)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(space::INLINE)
                                    .hover(|s| s.bg(palette.bg_surface))
                                    .capture_any_mouse_down(
                                        crate::shell::keep_popover_open_on_mouse_down,
                                    )
                                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.toggle_oauth_menu(&oauth_choices, window, cx);
                                    }))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .child(SharedString::from(selected_name)),
                                    )
                                    .child(motion::animated_chevron(
                                        "login-oauth-provider",
                                        self.oauth_dropdown_open,
                                        true,
                                        px(14.0),
                                        palette.text_secondary,
                                        window,
                                        cx,
                                    )),
                            ),
                    )
                    .child(
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("login-oauth-open-url-btn")
                            .test_support()
                            .a11y_button("login-oauth-open-url-btn", "在浏览器打开授权页面")
                            .w_full()
                            .h(height::FIELD)
                            .px(space::COMPONENT)
                            .rounded(radius::CONTROL)
                            .border_1()
                            .border_color(palette.border_strong)
                            .bg(palette.bg_elevated)
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(space::INLINE)
                            .when(!has_oauth_choices, |el| el.opacity(0.5))
                            .when(has_oauth_choices, |el| {
                                el.hover(|s| s.bg(palette.bg_surface)).on_click(cx.listener(
                                    move |this, _, w, cx| {
                                        if !selected_pid_for_open.is_empty() {
                                            this.start_provider_oauth(
                                                selected_pid_for_open.clone(),
                                                w,
                                                cx,
                                            );
                                        }
                                    },
                                ))
                            })
                            .child(cjk_inline_label("在浏览器打开授权页面"))
                            .child(
                                Icon::new(IconName::ExternalLink)
                                    .size(px(14.0))
                                    .text_color(palette.text_secondary),
                            ),
                    )
                    .children(self.oauth_user_code.clone().map(|code_hint| {
                        apply_scale(div(), scale::UI_MEDIUM)
                            .font_family(mono_family)
                            .text_color(palette.text_primary)
                            .child(code_hint)
                    }))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(space::DETAIL)
                            .child(
                                apply_scale(div(), scale::CAPTION_MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child(cjk_inline_label(prompt_label.clone())),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(height::FIELD)
                                    .px(space::COMPONENT)
                                    .rounded(radius::CONTROL)
                                    .border_1()
                                    .border_color(prompt_border)
                                    .bg(palette.bg_workspace)
                                    .shadow(
                                        palette.inline_edit_shadows(
                                            prompt_focus_t * (1.0 - prompt_err_t),
                                        ),
                                    )
                                    .flex()
                                    .items_center()
                                    .gap(space::INLINE)
                                    .child(
                                        div().flex_1().min_w_0().child(
                                            Input::new(&self.oauth_prompt_input)
                                                .accessibility_id("login-oauth-prompt-input")
                                                .disabled(self.oauth_submitting)
                                                .aria_label(prompt_label)
                                                .appearance(false)
                                                .bordered(false)
                                                .focus_bordered(false)
                                                .p_0(),
                                        ),
                                    )
                                    .child(
                                        div()
                                            .id("login-oauth-paste-btn")
                                            .test_support()
                                            .a11y_button("login-oauth-paste-btn", "从剪贴板粘贴")
                                            .w(height::INLINE)
                                            .h(height::INLINE)
                                            .rounded(radius::CONTROL)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .hover(|s| s.bg(palette.bg_item_hover))
                                            .on_click(cx.listener(|this, _, w, cx| {
                                                if let Some(clip) = cx.read_from_clipboard()
                                                    && let Some(raw) = clip.text()
                                                {
                                                    let trimmed = raw.trim().to_owned();
                                                    this.oauth_prompt_input.update(
                                                        cx,
                                                        |inp, cx| {
                                                            inp.set_value(trimmed, w, cx);
                                                            inp.focus(w, cx);
                                                        },
                                                    );
                                                    this.oauth_error = None;
                                                    cx.notify();
                                                }
                                            }))
                                            .child(
                                                Icon::new(IconName::ClipboardPaste)
                                                    .size(px(14.0))
                                                    .text_color(palette.text_secondary),
                                            ),
                                    ),
                            )
                            .children(self.oauth_error.clone().map(|err_msg| {
                                apply_scale(div(), scale::CAPTION)
                                    .text_color(palette.status_danger)
                                    .child(err_msg)
                            })),
                    )
                    .children(oauth_menu_opt),
            )
            .child(
                apply_scale(div(), scale::UI_MEDIUM)
                    .id("login-oauth-prompt-submit-btn")
                    .test_support()
                    .a11y_button("login-oauth-prompt-submit-btn", "完成授权并登录")
                    .w_full()
                    .h(height::FIELD)
                    .px(space::COMPONENT)
                    .rounded(radius::CONTROL)
                    .bg(palette.accent_solid)
                    .shadow(primary_action_shadow(palette))
                    .text_color(palette.text_on_accent)
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(palette.accent_hover))
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.submit_oauth_prompt(w, cx);
                    }))
                    .child(cjk_inline_label(if self.oauth_submitting {
                        "正在验证…"
                    } else {
                        "完成授权并登录"
                    })),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_apikey_pane(
        &mut self,
        snap_providers: Option<&[cst_client::ProviderStatusDto]>,
        mono_family: SharedString,
        palette: &DesktopPalette,
        transparency_enabled: bool,
        scale_factor: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let providers = snap_providers.unwrap_or(&[]);
        let key_providers = self.reconcile_api_key_provider(snap_providers, window, cx);
        let selected_provider_name = key_providers
            .iter()
            .find(|(pid, _)| pid == &self.selected_provider_id)
            .map(|(_, pname)| pname.clone())
            .unwrap_or_else(|| "无可用提供商".to_owned());

        let provider_menu_p = motion::surface_presence(
            "login-apikey-provider-pop-p",
            self.provider_dropdown_open,
            motion::POPOVER_OPEN,
            window,
            cx,
        );
        let provider_interactive = self.provider_dropdown_open;
        let provider_menu_opt = (provider_interactive || provider_menu_p > 0.001).then(|| {
            let mut list_rows = div().w_full().flex().flex_col().gap(space::MICRO);

            for (idx, (pid, pname)) in key_providers.iter().enumerate() {
                let active = self.provider_index == idx;
                let opt_label = SharedString::from(pname.clone());
                let base_item = apply_scale(div(), scale::UI)
                    .relative()
                    .flex_shrink_0()
                    .h(height::CONTROL)
                    .px(space::INLINE)
                    .rounded(radius::CONTROL)
                    .bg(if active {
                        palette.bg_item_active
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .text_color(palette.text_primary)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(space::INLINE)
                    .child(div().min_w_0().truncate().child(opt_label.clone()))
                    .children(active.then(|| {
                        Icon::new(IconName::Check)
                            .size(px(14.0))
                            .text_color(palette.accent_ink)
                    }));
                let item = if provider_interactive {
                    let pid_click = pid.clone();
                    let opt_id = SharedString::from(format!("login-apikey-provider-{pid}"));
                    let hover_bg = if active {
                        palette.bg_item_active
                    } else {
                        palette.bg_item_hover
                    };
                    base_item
                        .id(opt_id.clone())
                        .test_support()
                        .a11y_listitem(opt_id, opt_label, active)
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.select_api_key_provider(&pid_click, window, cx);
                        }))
                        .into_any_element()
                } else {
                    base_item.into_any_element()
                };
                list_rows = list_rows.child(item);
            }

            let list = if provider_interactive {
                crate::theme::smooth_scroll::smooth_wheel_scroll(
                    &self.provider_scroll,
                    &self.provider_smooth_scroll,
                    cx.reduce_motion(),
                    div()
                        .id("login-apikey-provider-menu-scroll")
                        .track_scroll(&self.provider_scroll)
                        .w_full()
                        .max_h(px(220.0))
                        .overflow_y_scroll()
                        .child(list_rows),
                )
                .into_any_element()
            } else {
                let offset_y = self.provider_scroll.offset().y;
                div()
                    .w_full()
                    .max_h(px(220.0))
                    .overflow_hidden()
                    .child(div().relative().top(offset_y).child(list_rows))
                    .into_any_element()
            };

            let popover_panel = render_frosted_surface(
                if provider_interactive {
                    "login-apikey-provider-popover"
                } else {
                    "login-apikey-provider-popover-exit"
                },
                FrostedGlassSpec::popover(palette).with_opacity(provider_menu_p),
                palette.bg_glass,
                transparency_enabled,
                scale_factor,
            )
            .p(space::TIGHT)
            .rounded(radius::ROW)
            .border_1()
            .border_color(palette.border_hairline);

            let popover_panel = if provider_interactive {
                popover_panel
                    .test_support()
                    .a11y_dialog("login-apikey-provider-popover", "选择提供商")
                    .occlude()
                    .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .focus_trap("login-apikey-provider-focus", &self.provider_menu_focus)
                            .on_key_down(cx.listener({
                                let choices = key_providers.clone();
                                move |this, event: &gpui::KeyDownEvent, window, cx| {
                                    if crate::settings::move_picker_cursor(
                                        event,
                                        &mut this.provider_index,
                                        choices.len(),
                                        &this.provider_scroll,
                                    ) {
                                        cx.notify();
                                        cx.stop_propagation();
                                    } else if crate::settings::activates_button(event) {
                                        if let Some((id, _)) = choices.get(this.provider_index) {
                                            this.select_api_key_provider(id, window, cx);
                                        }
                                        cx.stop_propagation();
                                    }
                                }
                            }))
                            .child(list),
                    )
                    .into_any_element()
            } else {
                popover_panel
                    .child(div().relative().w_full().child(list))
                    .into_any_element()
            };

            div()
                .absolute()
                .top(px(66.0))
                .left_0()
                .right_0()
                .child(motion::apply_popover_motion(
                    div().rounded(radius::ROW).child(popover_panel),
                    provider_menu_p,
                    -6.0,
                    scale_factor,
                    Vec::new(),
                ))
        });

        let sel_prov = providers.iter().find(|p| p.id == self.selected_provider_id);
        let is_cf_workers = self.selected_provider_id == "cloudflare-workers-ai";
        let is_cf_gateway = self.selected_provider_id == "cloudflare-ai-gateway";
        let is_cloudflare = is_cf_workers || is_cf_gateway;
        let endpoint_mode =
            sel_prov
                .and_then(|p| p.endpoint_mode.as_deref())
                .unwrap_or(if is_cloudflare {
                    "cloudflare_template"
                } else if matches!(
                    self.selected_provider_id.as_str(),
                    "opencode-go" | "opencode" | "openrouter" | "fireworks"
                ) {
                    "multi_endpoint"
                } else if matches!(
                    self.selected_provider_id.as_str(),
                    "cstoa"
                        | "openai-codex"
                        | "github-copilot"
                        | "google-gemini-cli"
                        | "google-antigravity"
                ) {
                    "managed_oauth"
                } else {
                    "single"
                });
        let default_base_url = sel_prov
            .and_then(|p| p.default_base_url.clone())
            .unwrap_or_default();
        let current_url_val = self.base_url_input.read(cx).value().trim().to_owned();
        let show_reset_url = !default_base_url.is_empty()
            && current_url_val.trim_end_matches('/') != default_base_url.trim_end_matches('/');
        let readonly_summary: Option<SharedString> = if endpoint_mode == "multi_endpoint" {
            Some(
                sel_prov
                    .and_then(|p| p.endpoint_summary.clone())
                    .unwrap_or_else(|| "官方默认".to_owned())
                    .into(),
            )
        } else {
            None
        };

        let account_focused = self
            .account_id_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let gateway_focused = self
            .gateway_id_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let apikey_focused = self
            .api_key_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let baseurl_focused = self
            .base_url_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let account_focus_t =
            motion::animated_state_progress("login-accountid-focus", account_focused, window, cx);
        let gateway_focus_t =
            motion::animated_state_progress("login-gatewayid-focus", gateway_focused, window, cx);
        let account_border =
            motion::lerp_hsla(palette.border_strong, palette.border_focus, account_focus_t);
        let gateway_border =
            motion::lerp_hsla(palette.border_strong, palette.border_focus, gateway_focus_t);
        let apikey_focus_t =
            motion::animated_state_progress("login-apikey-focus", apikey_focused, window, cx);
        let apikey_err_t = motion::animated_state_progress(
            "login-apikey-error",
            self.api_key_error.is_some(),
            window,
            cx,
        );
        let apikey_border = motion::lerp_hsla(
            motion::lerp_hsla(palette.border_strong, palette.border_focus, apikey_focus_t),
            palette.status_danger,
            apikey_err_t,
        );
        let baseurl_focus_t =
            motion::animated_state_progress("login-baseurl-focus", baseurl_focused, window, cx);
        let baseurl_border =
            motion::lerp_hsla(palette.border_strong, palette.border_focus, baseurl_focus_t);

        let override_checked = self.override_base_url;

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(space::SECTION)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::DETAIL)
                    .child(
                        apply_scale(div(), scale::TITLE)
                            .text_color(palette.text_primary)
                            .child(cjk_inline_label("使用 API Key 登录")),
                    )
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .line_height(px(18.0))
                            .text_color(palette.text_secondary)
                            .child("密钥仅加密保存在本机，直接连接所选官方模型接口。"),
                    ),
            )
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::COMPONENT)
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(space::DETAIL)
                            .child(
                                apply_scale(div(), scale::CAPTION_MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child(cjk_inline_label("服务提供商")),
                            )
                            .child(
                                apply_scale(div(), scale::UI)
                                    .id("login-apikey-provider-trigger")
                                    .test_support()
                                    .a11y_toggle_button(
                                        "login-apikey-provider-trigger",
                                        format!("服务提供商：{selected_provider_name}"),
                                        self.provider_dropdown_open,
                                    )
                                    .track_focus(&self.provider_trigger_focus)
                                    .tab_index(0)
                                    .on_key_down(cx.listener({
                                        let choices = key_providers.clone();
                                        move |this, event: &gpui::KeyDownEvent, window, cx| {
                                            if crate::settings::activates_button(event) {
                                                this.toggle_provider_menu(&choices, window, cx);
                                                cx.stop_propagation();
                                            }
                                        }
                                    }))
                                    .w_full()
                                    .h(height::FIELD)
                                    .px(space::COMPONENT)
                                    .rounded(radius::CONTROL)
                                    .border_1()
                                    .border_color(palette.border_strong)
                                    .bg(if self.provider_dropdown_open {
                                        palette.bg_item_active
                                    } else {
                                        palette.bg_workspace
                                    })
                                    .text_color(palette.text_primary)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(space::INLINE)
                                    .hover(|s| s.bg(palette.bg_surface))
                                    .capture_any_mouse_down(
                                        crate::shell::keep_popover_open_on_mouse_down,
                                    )
                                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.toggle_provider_menu(&key_providers, window, cx);
                                    }))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .child(SharedString::from(selected_provider_name)),
                                    )
                                    .child(motion::animated_chevron(
                                        "login-apikey-provider",
                                        self.provider_dropdown_open,
                                        true,
                                        px(14.0),
                                        palette.text_secondary,
                                        window,
                                        cx,
                                    )),
                            ),
                    )
                    .children(is_cloudflare.then(|| {
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(space::DETAIL)
                            .child(
                                apply_scale(div(), scale::CAPTION_MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child("Account ID"),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(height::FIELD)
                                    .px(space::COMPONENT)
                                    .rounded(radius::CONTROL)
                                    .border_1()
                                    .border_color(account_border)
                                    .bg(palette.bg_workspace)
                                    .shadow(palette.inline_edit_shadows(account_focus_t))
                                    .flex()
                                    .items_center()
                                    .child(
                                        div().flex_1().min_w_0().child(
                                            Input::new(&self.account_id_input)
                                                .accessibility_id("login-accountid-input")
                                                .disabled(self.saving_key)
                                                .aria_label("Account ID")
                                                .appearance(false)
                                                .bordered(false)
                                                .focus_bordered(false)
                                                .p_0(),
                                        ),
                                    ),
                            )
                    }))
                    .children(is_cf_gateway.then(|| {
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(space::DETAIL)
                            .child(
                                apply_scale(div(), scale::CAPTION_MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child("Gateway ID"),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(height::FIELD)
                                    .px(space::COMPONENT)
                                    .rounded(radius::CONTROL)
                                    .border_1()
                                    .border_color(gateway_border)
                                    .bg(palette.bg_workspace)
                                    .shadow(palette.inline_edit_shadows(gateway_focus_t))
                                    .flex()
                                    .items_center()
                                    .child(
                                        div().flex_1().min_w_0().child(
                                            Input::new(&self.gateway_id_input)
                                                .accessibility_id("login-gatewayid-input")
                                                .disabled(self.saving_key)
                                                .aria_label("Gateway ID")
                                                .appearance(false)
                                                .bordered(false)
                                                .focus_bordered(false)
                                                .p_0(),
                                        ),
                                    ),
                            )
                    }))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(space::DETAIL)
                            .child(
                                apply_scale(div(), scale::CAPTION_MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child("API Key"),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(height::FIELD)
                                    .px(space::COMPONENT)
                                    .rounded(radius::CONTROL)
                                    .border_1()
                                    .border_color(apikey_border)
                                    .bg(palette.bg_workspace)
                                    .shadow(
                                        palette.inline_edit_shadows(
                                            apikey_focus_t * (1.0 - apikey_err_t),
                                        ),
                                    )
                                    .flex()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .font_family(mono_family.clone())
                                            .child(
                                                Input::new(&self.api_key_input)
                                                    .accessibility_id("login-apikey-input")
                                                    .content_type(InputContentType::Password)
                                                    .disabled(self.saving_key)
                                                    .aria_label("API Key 密钥")
                                                    .appearance(false)
                                                    .bordered(false)
                                                    .focus_bordered(false)
                                                    .p_0()
                                                    .mask_toggle(),
                                            ),
                                    ),
                            )
                            .children(self.api_key_error.clone().map(|err_msg| {
                                apply_scale(div(), scale::CAPTION)
                                    .id("login-apikey-error-text")
                                    .test_support()
                                    .a11y_status("login-apikey-error-text", err_msg.clone())
                                    .text_color(palette.status_danger)
                                    .child(err_msg)
                            })),
                    )
                    .children(readonly_summary.map(|summary| {
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(space::INLINE)
                            .child(
                                apply_scale(div(), scale::CAPTION_MEDIUM)
                                    .text_color(palette.text_secondary)
                                    .child(cjk_inline_label("服务地址")),
                            )
                            .child(
                                apply_scale(div(), scale::CAPTION)
                                    .font_family(mono_family.clone())
                                    .truncate()
                                    .text_color(palette.text_muted)
                                    .child(summary),
                            )
                    }))
                    // `oBtlR`: `20px` optional base URL override checkbox (collapsed by default)
                    .children((endpoint_mode == "single").then(|| {
                        let def_reset = default_base_url.clone();
                        let mono_url = mono_family.clone();
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(space::INLINE)
                            .child(
                                div()
                                    .id("login-apikey-override-url-row")
                                    .test_support()
                                    .a11y_toggle_button(
                                        "login-apikey-override-url-row",
                                        "覆盖默认服务地址（可选）",
                                        override_checked,
                                    )
                                    .w_full()
                                    .h(height::INLINE)
                                    .flex()
                                    .items_center()
                                    .gap(space::INLINE)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.override_base_url = !this.override_base_url;
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .w(px(16.0))
                                            .h(px(16.0))
                                            .flex_shrink_0()
                                            .rounded(radius::CONTROL)
                                            .border_1()
                                            .border_color(if override_checked {
                                                palette.accent_solid
                                            } else {
                                                palette.border_strong
                                            })
                                            .bg(if override_checked {
                                                palette.accent_solid
                                            } else {
                                                palette.bg_workspace
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .children(override_checked.then(|| {
                                                Icon::new(IconName::Check)
                                                    .size(px(12.0))
                                                    .text_color(palette.text_on_accent)
                                            })),
                                    )
                                    .child(
                                        apply_scale(div(), scale::CAPTION)
                                            .text_color(palette.text_secondary)
                                            .child(cjk_inline_label("覆盖默认服务地址（可选）")),
                                    ),
                            )
                            .children(override_checked.then(|| {
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .gap(space::DETAIL)
                                    .child(
                                        div()
                                            .w_full()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                apply_scale(div(), scale::CAPTION_MEDIUM)
                                                    .text_color(palette.text_primary)
                                                    .child(cjk_inline_label("服务地址")),
                                            )
                                            .children(show_reset_url.then(|| {
                                                apply_scale(div(), scale::CAPTION_MEDIUM)
                                                    .id("login-baseurl-reset-btn")
                                                    .test_support()
                                                    .a11y_button(
                                                        "login-baseurl-reset-btn",
                                                        "恢复默认",
                                                    )
                                                    .px(space::TIGHT)
                                                    .rounded(radius::CONTROL)
                                                    .text_color(palette.accent_ink)
                                                    .hover(|s| s.bg(palette.bg_item_hover))
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            let d = def_reset.clone();
                                                            this.base_url_input.update(
                                                                cx,
                                                                |inp, cx| {
                                                                    inp.set_value(d, window, cx);
                                                                },
                                                            );
                                                            this.api_key_error = None;
                                                            cx.notify();
                                                        },
                                                    ))
                                                    .child(cjk_inline_label("恢复默认"))
                                            })),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .h(height::FIELD)
                                            .px(space::COMPONENT)
                                            .rounded(radius::CONTROL)
                                            .border_1()
                                            .border_color(baseurl_border)
                                            .bg(palette.bg_workspace)
                                            .shadow(palette.inline_edit_shadows(baseurl_focus_t))
                                            .flex()
                                            .items_center()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .font_family(mono_url)
                                                    .child(
                                                        Input::new(&self.base_url_input)
                                                            .accessibility_id("login-baseurl-input")
                                                            .disabled(self.saving_key)
                                                            .aria_label("服务地址")
                                                            .appearance(false)
                                                            .bordered(false)
                                                            .focus_bordered(false)
                                                            .p_0(),
                                                    ),
                                            ),
                                    )
                            }))
                    }))
                    .children(provider_menu_opt),
            )
            .child(
                apply_scale(div(), scale::UI_MEDIUM)
                    .id("login-apikey-save-btn")
                    .test_support()
                    .a11y_button(
                        "login-apikey-save-btn",
                        if self.saving_key {
                            "正在保存"
                        } else {
                            "保存并登录"
                        },
                    )
                    .w_full()
                    .h(height::FIELD)
                    .px(space::COMPONENT)
                    .rounded(radius::CONTROL)
                    .bg(palette.accent_solid)
                    .shadow(primary_action_shadow(palette))
                    .text_color(palette.text_on_accent)
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(palette.accent_hover))
                    .on_click(cx.listener(|this, _, w, cx| this.submit_api_key(w, cx)))
                    .child(cjk_inline_label(if self.saving_key {
                        "正在保存…"
                    } else {
                        "保存并登录"
                    })),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_custom_gateway_pane(
        &mut self,
        mono_family: SharedString,
        palette: &DesktopPalette,
        transparency_enabled: bool,
        scale_factor: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let proto_menu_p = motion::surface_presence(
            "login-custom-proto-pop-p",
            self.custom_protocol_dropdown_open,
            motion::POPOVER_OPEN,
            window,
            cx,
        );
        let proto_interactive = self.custom_protocol_dropdown_open;
        let proto_menu_opt = (proto_interactive || proto_menu_p > 0.001).then(|| {
            let mut list_rows = div().w_full().flex().flex_col().gap(space::MICRO);
            for (idx, proto) in CustomApiProtocol::ALL.iter().copied().enumerate() {
                let active = self.custom_protocol_index == idx;
                let opt_label = SharedString::from(proto.label());
                let base_item = apply_scale(div(), scale::UI)
                    .relative()
                    .flex_shrink_0()
                    .h(height::CONTROL)
                    .px(space::INLINE)
                    .rounded(radius::CONTROL)
                    .bg(if active {
                        palette.bg_item_active
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .text_color(palette.text_primary)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(space::INLINE)
                    .child(div().min_w_0().truncate().child(opt_label.clone()))
                    .children(active.then(|| {
                        Icon::new(IconName::Check)
                            .size(px(14.0))
                            .text_color(palette.accent_ink)
                    }));
                let item = if proto_interactive {
                    let opt_id =
                        SharedString::from(format!("login-custom-proto-{}", proto.wire_value()));
                    let hover_bg = if active {
                        palette.bg_item_active
                    } else {
                        palette.bg_item_hover
                    };
                    base_item
                        .id(opt_id.clone())
                        .test_support()
                        .a11y_listitem(opt_id, opt_label, active)
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.select_custom_protocol(proto, window, cx);
                        }))
                        .into_any_element()
                } else {
                    base_item.into_any_element()
                };
                list_rows = list_rows.child(item);
            }

            let list = if proto_interactive {
                crate::theme::smooth_scroll::smooth_wheel_scroll(
                    &self.custom_protocol_scroll,
                    &self.custom_protocol_smooth_scroll,
                    cx.reduce_motion(),
                    div()
                        .id("login-custom-proto-menu-scroll")
                        .track_scroll(&self.custom_protocol_scroll)
                        .w_full()
                        .max_h(px(220.0))
                        .overflow_y_scroll()
                        .child(list_rows),
                )
                .into_any_element()
            } else {
                let offset_y = self.custom_protocol_scroll.offset().y;
                div()
                    .w_full()
                    .max_h(px(220.0))
                    .overflow_hidden()
                    .child(div().relative().top(offset_y).child(list_rows))
                    .into_any_element()
            };

            let popover_panel = render_frosted_surface(
                if proto_interactive {
                    "login-custom-proto-popover"
                } else {
                    "login-custom-proto-popover-exit"
                },
                FrostedGlassSpec::popover(palette).with_opacity(proto_menu_p),
                palette.bg_glass,
                transparency_enabled,
                scale_factor,
            )
            .p(space::TIGHT)
            .rounded(radius::ROW)
            .border_1()
            .border_color(palette.border_hairline);

            let popover_panel = if proto_interactive {
                popover_panel
                    .test_support()
                    .a11y_dialog("login-custom-proto-popover", "选择接口协议")
                    .occlude()
                    .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .focus_trap(
                                "login-custom-proto-focus",
                                &self.custom_protocol_menu_focus,
                            )
                            .on_key_down(cx.listener(
                                move |this, event: &gpui::KeyDownEvent, window, cx| {
                                    if crate::settings::move_picker_cursor(
                                        event,
                                        &mut this.custom_protocol_index,
                                        CustomApiProtocol::ALL.len(),
                                        &this.custom_protocol_scroll,
                                    ) {
                                        cx.notify();
                                        cx.stop_propagation();
                                    } else if crate::settings::activates_button(event) {
                                        if let Some(proto) = CustomApiProtocol::ALL
                                            .get(this.custom_protocol_index)
                                            .copied()
                                        {
                                            this.select_custom_protocol(proto, window, cx);
                                        }
                                        cx.stop_propagation();
                                    }
                                },
                            ))
                            .child(list),
                    )
                    .into_any_element()
            } else {
                popover_panel
                    .child(div().relative().w_full().child(list))
                    .into_any_element()
            };

            div().absolute().top(px(66.0)).right_0().w(px(220.0)).child(
                motion::apply_popover_motion(
                    div().rounded(radius::ROW).child(popover_panel),
                    proto_menu_p,
                    -6.0,
                    scale_factor,
                    Vec::new(),
                ),
            )
        });

        let sid_focused = self
            .custom_service_id_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let url_focused = self
            .custom_base_url_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let model_focused = self
            .custom_model_id_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let key_focused = self
            .custom_api_key_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);

        let sid_focus_t =
            motion::animated_state_progress("login-custom-sid-focus", sid_focused, window, cx);
        let url_focus_t =
            motion::animated_state_progress("login-custom-url-focus", url_focused, window, cx);
        let model_focus_t =
            motion::animated_state_progress("login-custom-model-focus", model_focused, window, cx);
        let key_focus_t =
            motion::animated_state_progress("login-custom-key-focus", key_focused, window, cx);

        let sid_border =
            motion::lerp_hsla(palette.border_strong, palette.border_focus, sid_focus_t);
        let url_border =
            motion::lerp_hsla(palette.border_strong, palette.border_focus, url_focus_t);
        let model_border =
            motion::lerp_hsla(palette.border_strong, palette.border_focus, model_focus_t);
        let key_border =
            motion::lerp_hsla(palette.border_strong, palette.border_focus, key_focus_t);

        let protocol_label = SharedString::from(self.custom_protocol.label());

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(space::SECTION)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::DETAIL)
                    .child(
                        apply_scale(div(), scale::TITLE)
                            .text_color(palette.text_primary)
                            .child(cjk_inline_label("接入自定义网关")),
                    )
                    .child(
                        apply_scale(div(), scale::CAPTION)
                            .line_height(px(18.0))
                            .text_color(palette.text_secondary)
                            .child("连接兼容 OpenAI、Anthropic 或 Gemini 协议的提供商，保存至本地配置。"),
                    ),
            )
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(space::COMPONENT)
                    // `WrZ06`: 2-col row (`116px` Service ID + flex Protocol dropdown)
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_start()
                            .gap(space::INLINE)
                            .child(
                                div()
                                    .w(px(116.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .flex_col()
                                    .gap(space::DETAIL)
                                    .child(
                                        apply_scale(div(), scale::CAPTION_MEDIUM)
                                            .text_color(palette.text_primary)
                                            .child(cjk_inline_label("服务 ID")),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .h(height::FIELD)
                                            .px(space::COMPONENT)
                                            .rounded(radius::CONTROL)
                                            .border_1()
                                            .border_color(sid_border)
                                            .bg(palette.bg_workspace)
                                            .shadow(palette.inline_edit_shadows(sid_focus_t))
                                            .flex()
                                            .items_center()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .font_family(mono_family.clone())
                                                    .child(
                                                        Input::new(&self.custom_service_id_input)
                                                            .accessibility_id(
                                                                "login-custom-service-id-input",
                                                            )
                                                            .disabled(self.saving_custom_gateway)
                                                            .aria_label("服务 ID")
                                                            .appearance(false)
                                                            .bordered(false)
                                                            .focus_bordered(false)
                                                            .p_0(),
                                                    ),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(space::DETAIL)
                                    .child(
                                        apply_scale(div(), scale::CAPTION_MEDIUM)
                                            .text_color(palette.text_primary)
                                            .child(cjk_inline_label("接口协议")),
                                    )
                                    .child(
                                        apply_scale(div(), scale::UI)
                                            .id("login-custom-proto-trigger")
                                            .test_support()
                                            .a11y_toggle_button(
                                                "login-custom-proto-trigger",
                                                format!("接口协议：{protocol_label}"),
                                                self.custom_protocol_dropdown_open,
                                            )
                                            .track_focus(&self.custom_protocol_trigger_focus)
                                            .tab_index(0)
                                            .on_key_down(cx.listener(
                                                |this, event: &gpui::KeyDownEvent, window, cx| {
                                                    if crate::settings::activates_button(event) {
                                                        this.toggle_custom_protocol_menu(
                                                            window, cx,
                                                        );
                                                        cx.stop_propagation();
                                                    }
                                                },
                                            ))
                                            .w_full()
                                            .h(height::FIELD)
                                            .px(space::COMPONENT)
                                            .rounded(radius::CONTROL)
                                            .border_1()
                                            .border_color(palette.border_strong)
                                            .bg(if self.custom_protocol_dropdown_open {
                                                palette.bg_item_active
                                            } else {
                                                palette.bg_workspace
                                            })
                                            .text_color(palette.text_primary)
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(space::INLINE)
                                            .hover(|s| s.bg(palette.bg_surface))
                                            .capture_any_mouse_down(
                                                crate::shell::keep_popover_open_on_mouse_down,
                                            )
                                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.toggle_custom_protocol_menu(window, cx);
                                            }))
                                            .child(
                                                div().min_w_0().truncate().child(protocol_label),
                                            )
                                            .child(motion::animated_chevron(
                                                "login-custom-proto",
                                                self.custom_protocol_dropdown_open,
                                                true,
                                                px(14.0),
                                                palette.text_secondary,
                                                window,
                                                cx,
                                            )),
                                    ),
                            ),
                    )
                    // `hDtEC`: Base URL
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(space::DETAIL)
                            .child(
                                apply_scale(div(), scale::CAPTION_MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child("Base URL"),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(height::FIELD)
                                    .px(space::COMPONENT)
                                    .rounded(radius::CONTROL)
                                    .border_1()
                                    .border_color(url_border)
                                    .bg(palette.bg_workspace)
                                    .shadow(palette.inline_edit_shadows(url_focus_t))
                                    .flex()
                                    .items_center()
                                    .gap(space::INLINE)
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .font_family(mono_family.clone())
                                            .child(
                                                Input::new(&self.custom_base_url_input)
                                                    .accessibility_id("login-custom-base-url-input")
                                                    .disabled(self.saving_custom_gateway)
                                                    .aria_label("Base URL")
                                                    .appearance(false)
                                                    .bordered(false)
                                                    .focus_bordered(false)
                                                    .p_0(),
                                            ),
                                    )
                                    .child(
                                        Icon::new(IconName::Globe)
                                            .size(px(14.0))
                                            .text_color(palette.text_secondary),
                                    ),
                            ),
                    )
                    // `dYexf`: Default Model ID
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(space::DETAIL)
                            .child(
                                apply_scale(div(), scale::CAPTION_MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child(cjk_inline_label("默认模型 ID")),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(height::FIELD)
                                    .px(space::COMPONENT)
                                    .rounded(radius::CONTROL)
                                    .border_1()
                                    .border_color(model_border)
                                    .bg(palette.bg_workspace)
                                    .shadow(palette.inline_edit_shadows(model_focus_t))
                                    .flex()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .font_family(mono_family.clone())
                                            .child(
                                                Input::new(&self.custom_model_id_input)
                                                    .accessibility_id(
                                                        "login-custom-model-id-input",
                                                    )
                                                    .disabled(self.saving_custom_gateway)
                                                    .aria_label("默认模型 ID")
                                                    .appearance(false)
                                                    .bordered(false)
                                                    .focus_bordered(false)
                                                    .p_0(),
                                            ),
                                    ),
                            ),
                    )
                    // `wgBSd`: Optional API Key
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(space::DETAIL)
                            .child(
                                apply_scale(div(), scale::CAPTION_MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child(cjk_inline_label("API Key（可选）")),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(height::FIELD)
                                    .px(space::COMPONENT)
                                    .rounded(radius::CONTROL)
                                    .border_1()
                                    .border_color(key_border)
                                    .bg(palette.bg_workspace)
                                    .shadow(palette.inline_edit_shadows(key_focus_t))
                                    .flex()
                                    .items_center()
                                    .child(
                                        div().flex_1().min_w_0().font_family(mono_family).child(
                                            Input::new(&self.custom_api_key_input)
                                                .accessibility_id("login-custom-apikey-input")
                                                .content_type(InputContentType::Password)
                                                .disabled(self.saving_custom_gateway)
                                                .aria_label("API Key（可选）")
                                                .appearance(false)
                                                .bordered(false)
                                                .focus_bordered(false)
                                                .p_0()
                                                .mask_toggle(),
                                        ),
                                    ),
                            )
                            .children(self.custom_gateway_error.clone().map(|err_msg| {
                                apply_scale(div(), scale::CAPTION)
                                    .id("login-custom-gateway-error-text")
                                    .test_support()
                                    .a11y_status("login-custom-gateway-error-text", err_msg.clone())
                                    .text_color(palette.status_danger)
                                    .child(err_msg)
                            })),
                    )
                    .children(proto_menu_opt),
            )
            .child(
                apply_scale(div(), scale::UI_MEDIUM)
                    .id("login-custom-gateway-save-btn")
                    .test_support()
                    .a11y_button(
                        "login-custom-gateway-save-btn",
                        if self.saving_custom_gateway {
                            "正在保存"
                        } else {
                            "保存并接入"
                        },
                    )
                    .w_full()
                    .h(height::FIELD)
                    .px(space::COMPONENT)
                    .rounded(radius::CONTROL)
                    .bg(palette.accent_solid)
                    .shadow(primary_action_shadow(palette))
                    .text_color(palette.text_on_accent)
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(palette.accent_hover))
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.submit_custom_gateway(w, cx);
                    }))
                    .child(cjk_inline_label(if self.saving_custom_gateway {
                        "正在保存…"
                    } else {
                        "保存并接入"
                    })),
            )
    }
}

impl Render for LoginView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme_global = DesktopThemeGlobal::current(cx);
        let palette = theme_global.palette;
        let transparency_enabled = theme_global.transparency_enabled;
        let mono_family = theme_global.mono_font_family;
        let scale_factor = window.scale_factor();
        let viewport_w = f32::from(window.viewport_size().width).max(640.0);
        let left_w = motion::snap_device_px(
            (viewport_w * 0.675).clamp(480.0, f32::from(layout::LOGIN_SHADER_WIDTH)),
            scale_factor,
        );
        let inner_sky_w = (left_w - 8.0).max(320.0);
        let right_w = motion::snap_device_px(
            (viewport_w * layout::LOGIN_RIGHT_PANEL_RATIO).max(layout::LOGIN_RIGHT_PANEL_MIN_WIDTH),
            scale_factor,
        );

        // Left sky canvas (`tM7YQ` / `jiQRy`): `864×800` at `1280px`, scaling proportionally down to `1024×640`
        // along with its 9-stop horizontal feather mask so the right `300px`/`268px` column stays in the solid zone.
        let left_canvas = div()
            .id("login-sky-canvas-864")
            .test_support()
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .w(px(left_w))
            .h_full()
            .overflow_hidden()
            .bg(palette.bg_workspace)
            .child(div().w(px(inner_sky_w)).h_full().overflow_hidden().child(
                render_sky_background_rounded(
                    SkyPreset::login_for_theme(palette.mode),
                    self.sky_time_secs,
                    self.enter_opacity,
                    [0.0; 4],
                    scale_factor,
                ),
            ))
            .child(render_login_9_stop_fade(&palette, left_w));

        let snap = self.client.snapshot();
        let snap_providers = snap.auth_providers.as_deref().map(Vec::as_slice);

        let pane_content = match self.tab {
            LoginMethodTab::Entry => self.render_entry_pane(&palette, cx).into_any_element(),
            LoginMethodTab::CstoaQr => self
                .render_cstoa_qr_pane(&palette, window, cx)
                .into_any_element(),
            LoginMethodTab::CstoaApiKey => self
                .render_cstoa_apikey_pane(mono_family, &palette, window, cx)
                .into_any_element(),
            LoginMethodTab::ApiKey => self
                .render_apikey_pane(
                    snap_providers,
                    mono_family,
                    &palette,
                    transparency_enabled,
                    scale_factor,
                    window,
                    cx,
                )
                .into_any_element(),
            LoginMethodTab::OAuth => self
                .render_oauth_pane(
                    snap_providers,
                    mono_family,
                    &palette,
                    transparency_enabled,
                    scale_factor,
                    window,
                    cx,
                )
                .into_any_element(),
            LoginMethodTab::CustomGateway => self
                .render_custom_gateway_pane(
                    mono_family,
                    &palette,
                    transparency_enabled,
                    scale_factor,
                    window,
                    cx,
                )
                .into_any_element(),
        };

        let (tab_op, tab_dx) = self.tab_slide.sample(window, cx);
        let content_op = (self.enter_opacity * tab_op).clamp(0.0, 1.0);
        let content_dx = px(motion::snap_device_px(
            f32::from(self.enter_dx + tab_dx),
            scale_factor,
        ));
        let content_dy = px(motion::snap_device_px(
            f32::from(self.enter_dy),
            scale_factor,
        ));
        let col_w = layout::LOGIN_FORM_WIDTH;

        let right_viewport = div()
            .relative()
            .ml_auto()
            .w(px(right_w))
            .h_full()
            .flex()
            .items_start()
            .justify_center()
            .pt(layout::LOGIN_TOP_BASELINE)
            .px(space::GROUP)
            .pb(space::INLINE)
            .child(
                div()
                    .id("login-viewport-300")
                    .test_support()
                    .relative()
                    .left(content_dx)
                    .top(content_dy)
                    .opacity(content_op)
                    .w(col_w)
                    .flex_shrink_0()
                    .child(pane_content),
            );

        div()
            .id("login-view-tm7yq")
            .test_support()
            .a11y_region("login-view", "登录提供商")
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(palette.bg_workspace)
            .flex()
            .flex_row()
            .child(left_canvas)
            .child(right_viewport)
    }
}
