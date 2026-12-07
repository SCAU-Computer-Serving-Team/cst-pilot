mod editor;

use std::collections::HashSet;
use std::sync::Arc;

use cst_client::{AccountStatusDto, ClientError, ClientHandle, ModelsSnapshot};
use gpui::{KeyDownEvent, MouseDownEvent, MouseMoveEvent, Pixels, Point, ScrollHandle, point};
use gpui_kit::assets::IconName;
use gpui_kit::base::{ElementExt as _, FocusTrapElement as _};
use gpui_kit::component::Icon;
use gpui_kit::component::input::{
    Input, InputContentType, InputEvent, InputState, MoveDown, MoveUp,
};
use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled,
    Subscription, TestSupportExt, Window, div, px,
};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::accessibility::A11yElementExt as _;
use crate::settings::preferences_tab::scope::ModelScope;
use crate::theme::kbd_focus::{
    DialogNavStep, KbdDynamicBoundsTracker, KbdDynamicSpec, KbdMenuStep, KbdRailPlacement, KbdTone,
    pointer_moved_past_threshold, render_gliding_dynamic_indicator, resolve_dialog_nav_key,
    resolve_menu_nav_key, scroll_dynamic_target_into_view,
};
use crate::theme::{
    DesktopPalette, DesktopThemeGlobal, apply_scale, cjk_inline_label, height, motion, radius,
    scale, space,
};

pub(crate) fn format_cstoa_status(
    account: Option<&AccountStatusDto>,
    requires_login: bool,
) -> (String, bool) {
    let signed_in = account.is_some_and(|a| a.signed_in);
    if signed_in && !requires_login {
        let profile = account.map(|a| &a.profile);
        let name = profile
            .and_then(|p| p.name.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "--");
        let student_id = profile
            .and_then(|p| p.student_id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "--");
        let text = match (name, student_id) {
            (Some(nm), Some(sid)) => format!("{nm}（{sid}） · 已登录"),
            (Some(nm), None) => format!("{nm} · 已登录"),
            (None, Some(sid)) => format!("{sid} · 已登录"),
            (None, None) => "账号授权 · 已登录".to_owned(),
        };
        (text, false)
    } else if requires_login {
        ("凭据已失效，请重新登录".to_owned(), true)
    } else {
        ("账号授权 · 未登录".to_owned(), true)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomApiProtocol {
    OpenaiCompletions,
    OpenaiResponses,
    OpenaiCodexResponses,
    AnthropicMessages,
    GoogleGenerativeAi,
    GoogleVertex,
}

impl CustomApiProtocol {
    pub const ALL: [Self; 6] = [
        Self::OpenaiCompletions,
        Self::OpenaiResponses,
        Self::OpenaiCodexResponses,
        Self::AnthropicMessages,
        Self::GoogleGenerativeAi,
        Self::GoogleVertex,
    ];

    pub fn wire_value(self) -> &'static str {
        match self {
            Self::OpenaiCompletions => "openai-completions",
            Self::OpenaiResponses => "openai-responses",
            Self::OpenaiCodexResponses => "openai-codex-responses",
            Self::AnthropicMessages => "anthropic-messages",
            Self::GoogleGenerativeAi => "google-generative-ai",
            Self::GoogleVertex => "google-vertex",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::OpenaiCompletions => "OpenAI Chat Completions",
            Self::OpenaiResponses => "OpenAI Responses",
            Self::OpenaiCodexResponses => "OpenAI Codex Responses",
            Self::AnthropicMessages => "Anthropic Messages",
            Self::GoogleGenerativeAi => "Google Gemini",
            Self::GoogleVertex => "Google Vertex AI",
        }
    }

    pub fn from_wire(raw: &str) -> Self {
        match raw {
            "openai-responses" => Self::OpenaiResponses,
            "openai-codex-responses" => Self::OpenaiCodexResponses,
            "anthropic-messages" => Self::AnthropicMessages,
            "google-generative-ai" => Self::GoogleGenerativeAi,
            "google-vertex" => Self::GoogleVertex,
            _ => Self::OpenaiCompletions,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TokenFieldKind {
    ContextWindow,
    MaxTokens,
}

pub(super) const CONTEXT_WINDOW_PRESETS: &[(&str, u64)] = &[
    ("128K", 128_000),
    ("256K", 256_000),
    ("512K", 512_000),
    ("1M", 1_000_000),
];

pub(super) const MAX_OUTPUT_PRESETS: &[(&str, u64)] = &[
    ("16K", 16_384),
    ("32K", 32_768),
    ("64K", 65_536),
    ("128K", 128_000),
    ("256K", 256_000),
    ("384K", 384_000),
];

pub struct EditableModelRow {
    pub id_input: Entity<InputState>,
    pub name_input: Entity<InputState>,
    pub cw_focus: FocusHandle,
    pub mt_focus: FocusHandle,
    pub reasoning_focus: FocusHandle,
    pub image_focus: FocusHandle,
    pub remove_focus: FocusHandle,
    pub context_window: u64,
    pub max_tokens: u64,
    pub reasoning: bool,
    pub image: bool,
    pub is_new: bool,
    pub _subs: Vec<Subscription>,
}

fn format_token_window(n: u64) -> String {
    if n >= 1_000_000 && n.is_multiple_of(1_000_000) {
        format!("{}M", n / 1_000_000)
    } else if n >= 16_384 && n.is_multiple_of(1_024) {
        format!("{}K", n / 1_024)
    } else if n >= 1_000 {
        format!("{}K", n / 1_000)
    } else {
        n.to_string()
    }
}

pub(super) fn cycle_token_preset(current: u64, presets: &[(&str, u64)]) -> u64 {
    if let Some(pos) = presets.iter().position(|&(_, v)| v == current) {
        presets[(pos + 1) % presets.len()].1
    } else {
        presets
            .iter()
            .find(|&&(_, v)| v > current)
            .unwrap_or(&presets[0])
            .1
    }
}

fn parse_token_window_input(raw: &str) -> Option<u64> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !matches!(c, ',' | '_' | ' '))
        .collect();
    if cleaned.is_empty() {
        return None;
    }
    let lower = cleaned.to_ascii_lowercase();
    let (num_part, mult) = if let Some(s) = lower.strip_suffix('m') {
        (s, 1_000_000.0_f64)
    } else if let Some(s) = lower.strip_suffix('k') {
        (s, 1_000.0_f64)
    } else {
        (lower.as_str(), 1.0_f64)
    };
    let val = num_part.parse::<f64>().ok()?;
    if !val.is_finite() || val <= 0.0 {
        return None;
    }
    let out = (val * mult).round() as u64;
    (out > 0).then_some(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DetailTarget {
    Back,
    AuthMethod,
    AccountIdInput,
    GatewayIdInput,
    BaseUrlInput,
    ResetUrl,
    SaveUrl,
    ApiKeyInput,
    CancelEditKey,
    TestApiKey,
    SaveApiKey,
    OAuthAction,
    OAuthPromptInput,
    OAuthPromptSubmit,
    ModelSearchBtn,
    ModelRefreshBtn,
    ModelSearchInput,
    Model(String),
    RemoveCredentials,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EditorTarget {
    Back,
    ProviderNameInput,
    ProviderIdInput,
    ProtocolTrigger,
    BaseUrlInput,
    ApiKeyInput,
    TestApiKey,
    EditKeyToggle,
    ModelSearchBtn,
    ModelRefreshBtn,
    ModelAddBtn,
    ModelSearchInput,
    RowIdInput(usize),
    RowNameInput(usize),
    RowContextWindow(usize),
    RowMaxTokens(usize),
    RowReasoning(usize),
    RowImage(usize),
    RowRemove(usize),
    CancelBtn,
    SaveBtn,
    RemoveProvider,
}

#[derive(Debug, Clone)]
pub enum ProvidersTabEvent {
    OpenLoginOrAccount { signed_in: bool },
    CredentialsSaved,
    ReturnToTabBar,
    Notice(String),
    ErrorMessage(String),
}

pub struct ProvidersTabView {
    client: ClientHandle,
    body_scroll: ScrollHandle,
    active_provider_id: Option<String>,
    adding_provider: bool,
    creating_new_custom: bool,
    inline_edit_mode: bool,
    search_visible: bool,
    search_input: Entity<InputState>,
    add_search_input: Entity<InputState>,
    provider_id_input: Entity<InputState>,
    provider_name_input: Entity<InputState>,
    base_url_input: Entity<InputState>,
    account_id_input: Entity<InputState>,
    gateway_id_input: Entity<InputState>,
    api_key_input: Entity<InputState>,
    protocol: CustomApiProtocol,
    protocol_dropdown_open: bool,
    protocol_dropdown_index: usize,
    protocol_kbd_active: bool,
    protocol_last_pointer: Option<Point<Pixels>>,
    protocol_tracker: KbdDynamicBoundsTracker,
    protocol_focus: FocusHandle,
    protocol_trigger_focus: FocusHandle,
    back_btn_focus: FocusHandle,
    add_refresh_focus: FocusHandle,
    test_key_btn_focus: FocusHandle,
    save_key_btn_focus: FocusHandle,
    save_url_btn_focus: FocusHandle,
    reset_url_btn_focus: FocusHandle,
    oauth_btn_focus: FocusHandle,
    oauth_prompt_submit_focus: FocusHandle,
    hdr_search_btn_focus: FocusHandle,
    hdr_refresh_btn_focus: FocusHandle,
    hdr_add_model_btn_focus: FocusHandle,
    editor_cancel_focus: FocusHandle,
    editor_save_focus: FocusHandle,
    editor_nav_focus: FocusHandle,
    editor_selected_target: EditorTarget,
    editor_kbd_active: bool,
    suppress_focus_kbd_for: Option<FocusHandle>,
    editor_last_pointer: Option<Point<Pixels>>,
    editor_tracker: KbdDynamicBoundsTracker,
    detail_list_focus: FocusHandle,
    detail_selected_idx: usize,
    detail_selected_target: Option<DetailTarget>,
    detail_kbd_active: bool,
    detail_last_pointer: Option<Point<Pixels>>,
    detail_tracker: KbdDynamicBoundsTracker,
    list_focus: FocusHandle,
    list_kbd_active: bool,
    list_selected_idx: usize,
    return_focus_idx: usize,
    list_last_pointer: Option<Point<Pixels>>,
    list_tracker: KbdDynamicBoundsTracker,
    confirm_remove: bool,
    remove_trigger_focus: FocusHandle,
    remove_cancel_focus: FocusHandle,
    remove_confirm_focus: FocusHandle,
    remove_confirm_kbd_active: bool,
    remove_confirm_last_pointer: Option<Point<Pixels>>,
    remove_confirm_tracker: KbdDynamicBoundsTracker,
    inline_token_edit: Option<(usize, TokenFieldKind)>,
    inline_token_input: Entity<InputState>,
    revision: Option<String>,
    editable_rows: Vec<EditableModelRow>,
    saving: bool,
    testing_connection: bool,
    editing_key: bool,
    custom_api_key_set: bool,
    custom_api_key_masked: Option<String>,
    endpoint_saving: bool,
    auth_method_oauth: bool,
    oauth_pending: bool,
    oauth_flow_id: Option<String>,
    oauth_code_hint: Option<SharedString>,
    oauth_prompt_id: Option<String>,
    oauth_prompt_input: Entity<InputState>,
    loading: bool,
    generation: u64,
    window: gpui::AnyWindowHandle,
    key_error: Option<SharedString>,
    form_error: Option<SharedString>,
    providers_expanded: bool,
    enabled_scope: ModelScope,
    confirmed_scope: ModelScope,
    observed_models: Option<Arc<ModelsSnapshot>>,
    scope_saving: bool,
    scope_pending: bool,
    scope_revision: u64,
    page_slide: motion::PageSlide,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ProvidersTabEvent> for ProvidersTabView {}

impl ProvidersTabView {
    pub fn new(
        client: ClientHandle,
        body_scroll: ScrollHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("筛选模型…"));
        let add_search_input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索提供商…"));
        let provider_id_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("如 my-gateway"));
        let provider_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("如 本地网关"));
        let base_url_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://api.example.com/v1"));
        let account_id_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入 Account ID"));
        let gateway_id_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入 Gateway ID"));
        let api_key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("输入 API Key")
                .masked(true)
        });
        let inline_token_input = cx.new(|cx| InputState::new(window, cx).placeholder("128K"));
        let oauth_prompt_input = cx.new(|cx| InputState::new(window, cx).placeholder("输入授权码"));

        let mut subs = vec![
            cx.subscribe_in(
                &search_input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.detail_selected_idx = 0;
                        cx.notify();
                    }
                    InputEvent::Focus => {
                        this.dismiss_click_outside_dropdowns(cx);
                    }
                    InputEvent::PressEnter { .. }
                        if !crate::sessions::input_is_composing(&this.search_input, window, cx) =>
                    {
                        if this.creating_new_custom || this.inline_edit_mode {
                            this.exit_editor_input_mode(EditorTarget::ModelSearchInput, window, cx);
                        } else if this.active_provider_id.is_some() {
                            this.exit_detail_input_mode(DetailTarget::ModelSearchInput, window, cx);
                        }
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &add_search_input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.list_selected_idx = 0;
                        cx.notify();
                    }
                    InputEvent::Focus => {
                        this.dismiss_click_outside_dropdowns(cx);
                    }
                    InputEvent::PressEnter { .. }
                        if this.adding_provider
                            && !crate::sessions::input_is_composing(
                                &this.add_search_input,
                                window,
                                cx,
                            ) =>
                    {
                        this.list_selected_idx = 1;
                        this.list_kbd_active = true;
                        this.list_last_pointer = Some(window.mouse_position());
                        this.list_focus.focus(window, cx);
                        cx.notify();
                    }
                    _ => {}
                },
            ),
        ];
        subs.push(
            cx.subscribe(&inline_token_input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Blur) {
                    this.commit_inline_token_edit(cx);
                }
            }),
        );
        for (inp, target) in [
            (&provider_id_input, EditorTarget::ProviderIdInput),
            (&provider_name_input, EditorTarget::ProviderNameInput),
        ] {
            let inp_clone = inp.clone();
            subs.push(cx.subscribe_in(
                inp,
                window,
                move |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.form_error = None;
                        this.key_error = None;
                        cx.notify();
                    }
                    InputEvent::Focus => {
                        this.dismiss_click_outside_dropdowns(cx);
                    }
                    InputEvent::PressEnter { .. }
                        if (this.creating_new_custom || this.inline_edit_mode)
                            && !crate::sessions::input_is_composing(&inp_clone, window, cx) =>
                    {
                        this.exit_editor_input_mode(target, window, cx);
                    }
                    _ => {}
                },
            ));
        }
        subs.push(cx.subscribe_in(
            &base_url_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.form_error = None;
                    this.key_error = None;
                    cx.notify();
                }
                InputEvent::Focus => {
                    this.dismiss_click_outside_dropdowns(cx);
                }
                InputEvent::PressEnter { .. }
                    if !crate::sessions::input_is_composing(&this.base_url_input, window, cx) =>
                {
                    if this.creating_new_custom || this.inline_edit_mode {
                        this.exit_editor_input_mode(EditorTarget::BaseUrlInput, window, cx);
                    } else if this.active_provider_id.is_some() {
                        if this.read_key(cx).is_empty() {
                            this.save_builtin_endpoint(false, window, cx);
                        } else {
                            this.save_builtin_api_key(window, cx);
                        }
                    }
                }
                _ => {}
            },
        ));
        for cf_inp in [&account_id_input, &gateway_id_input] {
            let cf_clone = cf_inp.clone();
            subs.push(cx.subscribe_in(
                cf_inp,
                window,
                move |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.form_error = None;
                        this.key_error = None;
                        cx.notify();
                    }
                    InputEvent::Focus => {
                        this.dismiss_click_outside_dropdowns(cx);
                    }
                    InputEvent::PressEnter { .. }
                        if !this.inline_edit_mode
                            && this.active_provider_id.is_some()
                            && !crate::sessions::input_is_composing(&cf_clone, window, cx) =>
                    {
                        this.save_builtin_api_key(window, cx);
                    }
                    _ => {}
                },
            ));
        }
        subs.push(cx.subscribe_in(
            &api_key_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.form_error = None;
                    this.key_error = None;
                    cx.notify();
                }
                InputEvent::Focus => {
                    this.dismiss_click_outside_dropdowns(cx);
                }
                InputEvent::PressEnter { .. }
                    if !crate::sessions::input_is_composing(&this.api_key_input, window, cx) =>
                {
                    if this.creating_new_custom || this.inline_edit_mode {
                        this.exit_editor_input_mode(EditorTarget::ApiKeyInput, window, cx);
                    } else if this.active_provider_id.is_some() {
                        this.save_builtin_api_key(window, cx);
                    }
                }
                _ => {}
            },
        ));
        subs.push(cx.subscribe_in(
            &oauth_prompt_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.form_error = None;
                    this.key_error = None;
                    cx.notify();
                }
                InputEvent::Focus => {
                    this.dismiss_click_outside_dropdowns(cx);
                }
                InputEvent::PressEnter { .. }
                    if !this.inline_edit_mode
                        && this.active_provider_id.is_some()
                        && !crate::sessions::input_is_composing(
                            &this.oauth_prompt_input,
                            window,
                            cx,
                        ) =>
                {
                    this.submit_builtin_oauth_prompt(window, cx);
                }
                _ => {}
            },
        ));

        let protocol_trigger_focus = cx.focus_handle().tab_stop(true);
        let back_btn_focus = cx.focus_handle().tab_stop(true);
        let add_refresh_focus = cx.focus_handle().tab_stop(true);
        let test_key_btn_focus = cx.focus_handle().tab_stop(true);
        let save_key_btn_focus = cx.focus_handle().tab_stop(true);
        let save_url_btn_focus = cx.focus_handle().tab_stop(true);
        let reset_url_btn_focus = cx.focus_handle().tab_stop(true);
        let oauth_btn_focus = cx.focus_handle().tab_stop(true);
        let oauth_prompt_submit_focus = cx.focus_handle().tab_stop(true);
        let hdr_search_btn_focus = cx.focus_handle().tab_stop(true);
        let hdr_refresh_btn_focus = cx.focus_handle().tab_stop(true);
        let hdr_add_model_btn_focus = cx.focus_handle().tab_stop(true);
        let editor_cancel_focus = cx.focus_handle().tab_stop(true);
        let editor_save_focus = cx.focus_handle().tab_stop(true);
        let remove_trigger_focus = cx.focus_handle().tab_stop(true);

        for handle in [
            &protocol_trigger_focus,
            &back_btn_focus,
            &add_refresh_focus,
            &test_key_btn_focus,
            &save_key_btn_focus,
            &save_url_btn_focus,
            &reset_url_btn_focus,
            &oauth_btn_focus,
            &oauth_prompt_submit_focus,
            &hdr_search_btn_focus,
            &hdr_refresh_btn_focus,
            &hdr_add_model_btn_focus,
            &editor_cancel_focus,
            &editor_save_focus,
            &remove_trigger_focus,
        ] {
            let expected = handle.clone();
            subs.push(cx.on_focus(handle, window, move |this, window, cx| {
                let suppressed = this
                    .suppress_focus_kbd_for
                    .take()
                    .is_some_and(|h| h == expected);
                if suppressed {
                    return;
                }
                if this.creating_new_custom || this.inline_edit_mode {
                    this.editor_kbd_active = true;
                    this.editor_last_pointer = Some(window.mouse_position());
                } else if this.adding_provider {
                    this.list_kbd_active = true;
                    this.list_last_pointer = Some(window.mouse_position());
                } else if this.active_provider_id.is_some() {
                    this.detail_kbd_active = true;
                    this.detail_last_pointer = Some(window.mouse_position());
                }
                cx.notify();
            }));
        }

        Self {
            client,
            body_scroll,
            active_provider_id: None,
            adding_provider: false,
            creating_new_custom: false,
            inline_edit_mode: false,
            search_visible: false,
            search_input,
            add_search_input,
            provider_id_input,
            provider_name_input,
            base_url_input,
            account_id_input,
            gateway_id_input,
            api_key_input,
            protocol: CustomApiProtocol::OpenaiCompletions,
            protocol_dropdown_open: false,
            protocol_dropdown_index: 0,
            protocol_kbd_active: false,
            protocol_last_pointer: None,
            protocol_tracker: KbdDynamicBoundsTracker::new(),
            protocol_focus: cx.focus_handle(),
            protocol_trigger_focus,
            back_btn_focus,
            add_refresh_focus,
            test_key_btn_focus,
            save_key_btn_focus,
            save_url_btn_focus,
            reset_url_btn_focus,
            oauth_btn_focus,
            oauth_prompt_submit_focus,
            hdr_search_btn_focus,
            hdr_refresh_btn_focus,
            hdr_add_model_btn_focus,
            editor_cancel_focus,
            editor_save_focus,
            editor_nav_focus: cx.focus_handle().tab_stop(true),
            editor_selected_target: EditorTarget::ProviderNameInput,
            editor_kbd_active: false,
            suppress_focus_kbd_for: None,
            editor_last_pointer: None,
            editor_tracker: KbdDynamicBoundsTracker::new(),
            detail_list_focus: cx.focus_handle().tab_stop(true),
            detail_selected_idx: 0,
            detail_selected_target: None,
            detail_kbd_active: false,
            detail_last_pointer: None,
            detail_tracker: KbdDynamicBoundsTracker::new(),
            list_focus: cx.focus_handle().tab_stop(true),
            list_kbd_active: false,
            list_selected_idx: 1,
            return_focus_idx: 1,
            list_last_pointer: None,
            list_tracker: KbdDynamicBoundsTracker::new(),
            confirm_remove: false,
            remove_trigger_focus,
            remove_cancel_focus: cx.focus_handle().tab_stop(true),
            remove_confirm_focus: cx.focus_handle().tab_stop(true),
            remove_confirm_kbd_active: false,
            remove_confirm_last_pointer: None,
            remove_confirm_tracker: KbdDynamicBoundsTracker::new(),
            inline_token_edit: None,
            inline_token_input,
            revision: None,
            editable_rows: Vec::new(),
            saving: false,
            testing_connection: false,
            editing_key: false,
            custom_api_key_set: false,
            custom_api_key_masked: None,
            endpoint_saving: false,
            auth_method_oauth: false,
            oauth_pending: false,
            oauth_flow_id: None,
            oauth_code_hint: None,
            oauth_prompt_id: None,
            oauth_prompt_input,
            loading: false,
            generation: 0,
            window: window.window_handle(),
            key_error: None,
            form_error: None,
            providers_expanded: false,
            enabled_scope: ModelScope::default(),
            confirmed_scope: ModelScope::default(),
            observed_models: None,
            scope_saving: false,
            scope_pending: false,
            scope_revision: 0,
            page_slide: motion::PageSlide::default(),
            _subscriptions: subs,
        }
    }

    pub(super) fn focus_handle_silently(
        &mut self,
        handle: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !handle.is_focused(window) {
            self.suppress_focus_kbd_for = Some(handle.clone());
            handle.focus(window, cx);
        }
    }

    pub fn is_any_input_composing(&self, window: &mut Window, cx: &mut gpui::App) -> bool {
        for inp in [
            &self.search_input,
            &self.add_search_input,
            &self.provider_id_input,
            &self.provider_name_input,
            &self.base_url_input,
            &self.account_id_input,
            &self.gateway_id_input,
            &self.api_key_input,
            &self.inline_token_input,
            &self.oauth_prompt_input,
        ] {
            if crate::sessions::input_is_composing(inp, window, cx) {
                return true;
            }
        }
        for row in &self.editable_rows {
            if crate::sessions::input_is_composing(&row.id_input, window, cx)
                || crate::sessions::input_is_composing(&row.name_input, window, cx)
            {
                return true;
            }
        }
        false
    }

    pub fn consume_composing_escape(&self, window: &mut Window, cx: &mut gpui::App) {
        for inp in [
            &self.search_input,
            &self.add_search_input,
            &self.provider_id_input,
            &self.provider_name_input,
            &self.base_url_input,
            &self.account_id_input,
            &self.gateway_id_input,
            &self.api_key_input,
            &self.inline_token_input,
            &self.oauth_prompt_input,
        ] {
            crate::sessions::consume_composing_escape(inp, window, cx);
        }
        for row in &self.editable_rows {
            crate::sessions::consume_composing_escape(&row.id_input, window, cx);
            crate::sessions::consume_composing_escape(&row.name_input, window, cx);
        }
    }

    pub fn list_selected_index(&self) -> usize {
        self.list_selected_idx
    }

    pub fn is_list_kbd_active(&self) -> bool {
        self.list_kbd_active
    }

    pub fn detail_selected_index(&self) -> usize {
        self.detail_selected_idx
    }

    pub fn is_detail_kbd_active(&self) -> bool {
        self.detail_kbd_active
    }

    pub fn is_editor_kbd_active(&self) -> bool {
        self.editor_kbd_active
    }

    pub fn is_api_key_input_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        self.api_key_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    }

    pub fn is_provider_name_input_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        self.provider_name_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    }

    pub fn is_provider_id_input_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        self.provider_id_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    }

    pub fn api_key_draft_value(&self, cx: &gpui::App) -> String {
        self.api_key_input.read(cx).value().to_string()
    }

    pub fn provider_name_draft_value(&self, cx: &gpui::App) -> String {
        self.provider_name_input.read(cx).value().to_string()
    }

    pub fn provider_id_draft_value(&self, cx: &gpui::App) -> String {
        self.provider_id_input.read(cx).value().to_string()
    }

    pub fn open_new_custom_provider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_new_custom_provider_with_mode(true, window, cx);
    }

    pub fn open_new_custom_provider_with_mode(
        &mut self,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.page_slide.start(1.0, cx);
        self.body_scroll.set_offset(point(px(0.0), px(0.0)));
        self.cancel_builtin_oauth_if_pending(cx);
        self.reset_form();
        self.creating_new_custom = true;
        self.inline_edit_mode = true;
        self.editing_key = true;
        self.revision = None;
        self.key_error = None;
        self.form_error = None;
        self.protocol = CustomApiProtocol::OpenaiCompletions;
        self.provider_id_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.provider_name_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.base_url_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.clear_key(window, cx);
        self.search_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.append_blank_editable_row(false, window, cx);
        self.editor_selected_target = EditorTarget::ProviderNameInput;
        self.editor_kbd_active = from_keyboard;
        self.editor_last_pointer = from_keyboard.then(|| window.mouse_position());
        self.editor_nav_focus.focus(window, cx);
        cx.notify();
    }

    pub fn leave(&mut self, cx: &mut Context<Self>) {
        self.providers_expanded = false;
        self.cancel_builtin_oauth_if_pending(cx);
        self.reset_form();
        let key = self.api_key_input.downgrade();
        let window = self.window;
        cx.spawn(async move |_, cx| {
            let _ = window.update(cx, |_, window, cx| {
                let _ = key.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.set_masked(true, window, cx);
                });
            });
        })
        .detach();
        cx.notify();
    }

    fn return_to_provider_list(
        &mut self,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.page_slide.start(-1.0, cx);
        self.cancel_builtin_oauth_if_pending(cx);
        self.reset_form();
        self.clear_key(window, cx);
        self.list_selected_idx = self.return_focus_idx;
        self.list_kbd_active = from_keyboard;
        self.list_last_pointer = from_keyboard.then(|| window.mouse_position());
        self.list_focus.focus(window, cx);
        let return_key = if self.return_focus_idx == 0 {
            "cfg-row-add".to_owned()
        } else {
            format!("cfg-row-{}", self.return_focus_idx)
        };
        self.list_tracker
            .request_scroll(&self.body_scroll, return_key, 16.0);
        cx.notify();
    }

    pub fn focus_return_row(
        &mut self,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.creating_new_custom || self.inline_edit_mode {
            self.editor_kbd_active = from_keyboard;
            self.editor_last_pointer = from_keyboard.then(|| window.mouse_position());
            self.editor_nav_focus.focus(window, cx);
        } else if self.active_provider_id.is_some() {
            self.detail_kbd_active = from_keyboard;
            self.detail_last_pointer = from_keyboard.then(|| window.mouse_position());
            self.detail_list_focus.focus(window, cx);
        } else {
            self.list_kbd_active = from_keyboard;
            self.list_last_pointer = from_keyboard.then(|| window.mouse_position());
            self.list_focus.focus(window, cx);
            let key = if self.list_selected_idx == 0 {
                "cfg-row-add".to_owned()
            } else {
                format!("cfg-row-{}", self.list_selected_idx)
            };
            self.list_tracker
                .request_scroll(&self.body_scroll, key, 16.0);
        }
        cx.notify();
    }

    pub(super) fn remove_editable_row(
        &mut self,
        idx: usize,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if idx >= self.editable_rows.len() {
            return;
        }
        self.editable_rows.remove(idx);
        if self.inline_token_edit.is_some_and(|(r, _)| r >= idx) {
            self.inline_token_edit = None;
        }
        self.editor_kbd_active = from_keyboard;
        self.editor_last_pointer = from_keyboard.then(|| window.mouse_position());
        if !self.editable_rows.is_empty() {
            let next_idx = idx.min(self.editable_rows.len() - 1);
            self.editor_selected_target = EditorTarget::RowIdInput(next_idx);
        } else {
            self.editor_selected_target = EditorTarget::ModelAddBtn;
        }
        self.editor_nav_focus.focus(window, cx);
        cx.notify();
    }

    fn open_remove_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.loading || (self.inline_edit_mode && self.revision.is_none()) {
            return;
        }
        self.confirm_remove = true;
        self.remove_confirm_kbd_active = true;
        self.remove_confirm_last_pointer = Some(window.mouse_position());
        self.remove_cancel_focus.focus(window, cx);
        cx.notify();
    }

    fn cancel_remove_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        self.confirm_remove = false;
        self.remove_confirm_kbd_active = false;
        if self.creating_new_custom || self.inline_edit_mode {
            self.editor_selected_target = EditorTarget::RemoveProvider;
            self.editor_kbd_active = true;
            self.editor_last_pointer = Some(window.mouse_position());
            self.editor_nav_focus.focus(window, cx);
        } else if self.active_provider_id.is_some() {
            self.detail_selected_target = Some(DetailTarget::RemoveCredentials);
            self.detail_kbd_active = true;
            self.detail_last_pointer = Some(window.mouse_position());
            self.detail_list_focus.focus(window, cx);
        } else {
            self.remove_trigger_focus.focus(window, cx);
        }
        cx.notify();
    }

    fn clear_key(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.api_key_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.set_masked(true, window, cx);
        });
    }

    pub fn has_dropdown(&self) -> bool {
        self.protocol_dropdown_open || self.inline_token_edit.is_some() || self.confirm_remove
    }

    pub fn open_add_provider_catalog(
        &mut self,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.return_focus_idx = if from_keyboard {
            self.list_selected_idx
        } else {
            0
        };
        self.page_slide.start(1.0, cx);
        self.body_scroll.set_offset(point(px(0.0), px(0.0)));
        self.cancel_builtin_oauth_if_pending(cx);
        self.reset_form();
        self.adding_provider = true;
        self.providers_expanded = false;
        self.list_selected_idx = 0;
        self.list_kbd_active = from_keyboard;
        self.list_last_pointer = from_keyboard.then(|| window.mouse_position());
        self.add_search_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.list_focus.focus(window, cx);
        cx.notify();
    }

    pub fn focus_from_tabbar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.creating_new_custom || self.inline_edit_mode {
            self.editor_selected_target = EditorTarget::Back;
            self.editor_kbd_active = true;
            self.editor_last_pointer = Some(window.mouse_position());
            self.editor_nav_focus.focus(window, cx);
        } else if self.adding_provider {
            self.list_selected_idx = 0;
            self.list_kbd_active = true;
            self.list_last_pointer = Some(window.mouse_position());
            self.list_focus.focus(window, cx);
        } else if self.active_provider_id.is_some() {
            self.detail_selected_target = Some(DetailTarget::Back);
            self.detail_selected_idx = 0;
            self.detail_kbd_active = true;
            self.detail_last_pointer = Some(window.mouse_position());
            self.detail_list_focus.focus(window, cx);
        } else {
            // D2: Index 0 is `+ 添加提供商`, Index 1 is `计维CSTOA`; default landing from VPWAF `↓` is Index 1.
            self.list_selected_idx = 1;
            self.list_kbd_active = true;
            self.list_last_pointer = Some(window.mouse_position());
            self.list_focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn exit_editor_input_mode(
        &mut self,
        target: EditorTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if target == EditorTarget::ApiKeyInput
            && !self.creating_new_custom
            && self.custom_api_key_set
            && self.read_key(cx).is_empty()
        {
            self.editing_key = false;
        }
        self.editor_selected_target = target;
        self.editor_kbd_active = true;
        self.editor_last_pointer = Some(window.mouse_position());
        if target == EditorTarget::ProtocolTrigger {
            self.protocol_trigger_focus.focus(window, cx);
        } else {
            self.editor_nav_focus.focus(window, cx);
        }
        cx.notify();
    }

    fn exit_detail_input_mode(
        &mut self,
        target: DetailTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if target == DetailTarget::ApiKeyInput && self.read_key(cx).is_empty() {
            let is_configured = self.active_provider_id.as_deref().is_some_and(|pid| {
                self.client
                    .snapshot()
                    .auth_providers
                    .as_ref()
                    .and_then(|list| list.iter().find(|p| p.id == pid))
                    .and_then(|p| p.configured)
                    == Some(true)
            });
            if is_configured {
                self.editing_key = false;
            }
        }
        self.detail_selected_target = Some(target);
        self.detail_kbd_active = true;
        self.detail_last_pointer = Some(window.mouse_position());
        self.detail_list_focus.focus(window, cx);
        cx.notify();
    }

    fn focused_editor_input_target(&self, window: &Window, cx: &gpui::App) -> Option<EditorTarget> {
        if self
            .provider_name_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return Some(EditorTarget::ProviderNameInput);
        }
        if self
            .provider_id_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return Some(EditorTarget::ProviderIdInput);
        }
        if self
            .base_url_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return Some(EditorTarget::BaseUrlInput);
        }
        if self
            .api_key_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return Some(EditorTarget::ApiKeyInput);
        }
        if self.search_visible
            && self
                .search_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            return Some(EditorTarget::ModelSearchInput);
        }
        for (idx, row) in self.editable_rows.iter().enumerate() {
            if row.id_input.read(cx).focus_handle(cx).is_focused(window) {
                return Some(EditorTarget::RowIdInput(idx));
            }
            if row.name_input.read(cx).focus_handle(cx).is_focused(window) {
                return Some(EditorTarget::RowNameInput(idx));
            }
        }
        None
    }

    fn focused_detail_input_target(&self, window: &Window, cx: &gpui::App) -> Option<DetailTarget> {
        if self
            .account_id_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return Some(DetailTarget::AccountIdInput);
        }
        if self
            .gateway_id_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return Some(DetailTarget::GatewayIdInput);
        }
        if self
            .base_url_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return Some(DetailTarget::BaseUrlInput);
        }
        if self
            .api_key_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return Some(DetailTarget::ApiKeyInput);
        }
        if self.oauth_prompt_id.is_some()
            && self
                .oauth_prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            return Some(DetailTarget::OAuthPromptInput);
        }
        if self.search_visible
            && self
                .search_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            return Some(DetailTarget::ModelSearchInput);
        }
        None
    }

    pub fn dismiss_topmost(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.protocol_dropdown_open {
            self.protocol_dropdown_open = false;
            self.protocol_kbd_active = false;
            self.exit_editor_input_mode(EditorTarget::ProtocolTrigger, window, cx);
            return true;
        }
        if let Some((row_idx, kind)) = self.inline_token_edit.take() {
            self.focus_token_cell(row_idx, kind, window, cx);
            cx.notify();
            return true;
        }
        if self.confirm_remove {
            if !self.saving {
                self.cancel_remove_confirm(window, cx);
            }
            return true;
        }
        if self.adding_provider
            && self
                .add_search_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            self.list_selected_idx = 1;
            self.list_kbd_active = true;
            self.list_last_pointer = Some(window.mouse_position());
            self.list_focus.focus(window, cx);
            cx.notify();
            return true;
        }
        if (self.creating_new_custom || self.inline_edit_mode)
            && let Some(target) = self.focused_editor_input_target(window, cx)
        {
            self.exit_editor_input_mode(target, window, cx);
            return true;
        }
        if !self.inline_edit_mode
            && self.active_provider_id.is_some()
            && let Some(target) = self.focused_detail_input_target(window, cx)
        {
            self.exit_detail_input_mode(target, window, cx);
            return true;
        }
        if self.search_visible {
            self.search_visible = false;
            self.search_input
                .update(cx, |i, cx| i.set_value("", window, cx));
            if !self.inline_edit_mode && self.active_provider_id.is_some() {
                self.exit_detail_input_mode(DetailTarget::ModelSearchBtn, window, cx);
            } else {
                self.exit_editor_input_mode(EditorTarget::ModelSearchBtn, window, cx);
            }
            return true;
        }
        if self.creating_new_custom
            || self.inline_edit_mode
            || self.active_provider_id.is_some()
            || self.adding_provider
        {
            self.return_to_provider_list(true, window, cx);
            return true;
        }
        false
    }

    pub(super) fn focus_token_cell(
        &mut self,
        row_idx: usize,
        kind: TokenFieldKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if row_idx < self.editable_rows.len() {
            let target = match kind {
                TokenFieldKind::ContextWindow => EditorTarget::RowContextWindow(row_idx),
                TokenFieldKind::MaxTokens => EditorTarget::RowMaxTokens(row_idx),
            };
            self.exit_editor_input_mode(target, window, cx);
        }
    }

    /// Settings forms are activated via arrow-key selection + Enter rather than `Ctrl+J`.
    pub fn focus_primary_input(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        false
    }

    pub fn dismiss_dropdowns(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        if self.protocol_dropdown_open {
            self.protocol_dropdown_open = false;
            self.protocol_kbd_active = false;
            changed = true;
        }
        if self.inline_token_edit.take().is_some() {
            changed = true;
        }
        if changed {
            cx.notify();
        }
        changed
    }

    pub fn dismiss_click_outside_dropdowns(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.protocol_dropdown_open {
            return false;
        }
        self.protocol_dropdown_open = false;
        self.protocol_kbd_active = false;
        self.suppress_focus_kbd_for = None;
        cx.notify();
        true
    }

    pub fn dismiss_dropdowns_on_scroll(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.protocol_dropdown_open {
            return false;
        }
        let held_focus = self.protocol_focus.is_focused(window);
        self.protocol_dropdown_open = false;
        self.protocol_kbd_active = false;
        if held_focus {
            let trigger = self.protocol_trigger_focus.clone();
            self.focus_handle_silently(&trigger, window, cx);
        }
        cx.notify();
        true
    }

    pub(super) fn start_inline_token_edit(
        &mut self,
        row_idx: usize,
        kind: TokenFieldKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.editable_rows.get(row_idx) else {
            return;
        };
        self.protocol_dropdown_open = false;
        let current = match kind {
            TokenFieldKind::ContextWindow => row.context_window,
            TokenFieldKind::MaxTokens => row.max_tokens,
        };
        let initial = format_token_window(current);
        self.inline_token_edit = Some((row_idx, kind));
        self.inline_token_input.update(cx, |inp, cx| {
            inp.set_value(initial, window, cx);
            inp.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn commit_inline_token_edit(&mut self, cx: &mut Context<Self>) {
        let Some((row_idx, kind)) = self.inline_token_edit.take() else {
            return;
        };
        let raw = self.inline_token_input.read(cx).value().to_string();
        if let Some(parsed) = parse_token_window_input(&raw)
            && let Some(row) = self.editable_rows.get_mut(row_idx)
        {
            match kind {
                TokenFieldKind::ContextWindow => row.context_window = parsed,
                TokenFieldKind::MaxTokens => row.max_tokens = parsed,
            }
        }
        cx.notify();
    }

    fn cancel_builtin_oauth_if_pending(&mut self, cx: &mut Context<Self>) {
        if !self.oauth_pending {
            return;
        }
        self.generation += 1;
        self.oauth_pending = false;
        self.oauth_code_hint = None;
        self.oauth_prompt_id = None;
        let flow_id = self.oauth_flow_id.take();
        if let Some(pid) = self.active_provider_id.clone() {
            let client = self.client.clone();
            cx.background_executor()
                .spawn(async move {
                    let _ = client.cancel_auth_flow(pid, "oauth".into(), flow_id).await;
                })
                .detach();
        }
    }

    fn reset_form(&mut self) {
        self.generation += 1;
        self.loading = false;
        self.revision = None;
        self.editable_rows.clear();
        self.adding_provider = false;
        self.inline_edit_mode = false;
        self.creating_new_custom = false;
        self.active_provider_id = None;
        self.search_visible = false;
        self.protocol_dropdown_open = false;
        self.protocol_kbd_active = false;
        self.confirm_remove = false;
        self.remove_confirm_kbd_active = false;
        self.detail_selected_idx = 0;
        self.detail_selected_target = None;
        self.detail_kbd_active = false;
        self.editor_selected_target = EditorTarget::ProviderNameInput;
        self.editor_kbd_active = false;
        self.suppress_focus_kbd_for = None;
        self.list_tracker.cancel_pending_scroll();
        self.detail_tracker.cancel_pending_scroll();
        self.editor_tracker.cancel_pending_scroll();
        self.inline_token_edit = None;
        self.editing_key = false;
        self.custom_api_key_set = false;
        self.custom_api_key_masked = None;
        self.key_error = None;
        self.form_error = None;
    }

    pub(super) fn current_scope(&self) -> Option<ModelScope> {
        (self.observed_models.is_some() || self.scope_saving || self.scope_pending)
            .then(|| self.enabled_scope.clone())
    }

    pub(super) fn mirror_external_scope(&mut self, scope: ModelScope, cx: &mut Context<Self>) {
        if self.scope_saving || self.scope_pending {
            return;
        }
        if self.enabled_scope != scope {
            self.enabled_scope = scope;
            cx.notify();
        }
    }

    fn sync_scope_from_snapshot(&mut self) {
        if self.scope_saving || self.scope_pending {
            return;
        }
        let snap = self.client.snapshot();
        let Some(models) = snap.models.as_ref() else {
            return;
        };
        if self
            .observed_models
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, models))
        {
            return;
        }
        self.observed_models = Some(models.clone());
        let next = ModelScope::from_snapshot(models);
        self.confirmed_scope = next.clone();
        if next != self.enabled_scope {
            self.enabled_scope = next;
        }
    }

    fn compute_auto_default(
        &self,
        snap_models: Option<&ModelsSnapshot>,
    ) -> Option<(String, String)> {
        let ready_keys: HashSet<(&str, &str)> = snap_models
            .into_iter()
            .flat_map(|m| &m.models)
            .filter(|m| m.credential_ready && m.catalog_present)
            .map(|m| (m.provider.as_str(), m.id.as_str()))
            .collect();
        let enabled_pairs: Vec<(String, String)> = self
            .enabled_scope
            .model_rows()
            .filter_map(|(_, full_id)| {
                let (prov, mid) = full_id.split_once('/')?;
                ready_keys
                    .contains(&(prov, mid))
                    .then(|| (prov.to_owned(), mid.to_owned()))
            })
            .collect();
        let current_default = snap_models
            .and_then(|m| m.default_model.as_ref())
            .map(|d| (d.provider.clone(), d.id.clone()));
        match (current_default, enabled_pairs.first()) {
            (Some(cur), Some(first)) if !enabled_pairs.contains(&cur) => Some(first.clone()),
            (None, Some(first)) => Some(first.clone()),
            _ => None,
        }
    }

    fn toggle_builtin_model_enabled(&mut self, full_id: String, cx: &mut Context<Self>) {
        self.sync_scope_from_snapshot();
        self.enabled_scope.toggle(full_id);
        self.enqueue_scope_save(cx);
    }

    fn enqueue_scope_save(&mut self, cx: &mut Context<Self>) {
        self.scope_revision = self.scope_revision.wrapping_add(1);
        self.scope_pending = true;
        cx.notify();

        if self.scope_saving {
            return;
        }
        self.scope_saving = true;
        let client = self.client.clone();

        cx.spawn(async move |weak, cx| {
            loop {
                let step = weak.update(cx, |this, _| {
                    if !this.scope_pending {
                        return None;
                    }
                    this.scope_pending = false;
                    let rev = this.scope_revision;
                    let scope_snapshot = this.enabled_scope.clone();
                    let patterns = scope_snapshot.patterns();
                    let snap = this.client.snapshot();
                    let auto_default = this.compute_auto_default(snap.models.as_deref());
                    Some((rev, scope_snapshot, patterns, auto_default))
                });
                let Ok(Some((rev, saved_scope, patterns, auto_default))) = step else {
                    let _ = weak.update(cx, |this, cx| {
                        this.scope_saving = false;
                        cx.notify();
                    });
                    break;
                };

                let res = client.set_explicit_model_scope(patterns).await;
                let default_res = if res.is_ok() {
                    if let Some((prov, mid)) = auto_default {
                        Some(client.set_default_model(prov, mid).await)
                    } else {
                        None
                    }
                } else {
                    None
                };

                let action = weak
                    .update(cx, |this, cx| {
                        if res.is_ok() {
                            this.confirmed_scope = saved_scope;
                        }
                        if this.scope_pending || this.scope_revision != rev {
                            return 1u8;
                        }
                        if let Err(err) = res {
                            this.enabled_scope = this.confirmed_scope.clone();
                            this.scope_saving = false;
                            cx.emit(ProvidersTabEvent::ErrorMessage(format!(
                                "保存启用模型范围失败，已自动回滚：{err}"
                            )));
                            cx.notify();
                            return 0u8;
                        }
                        if let Some(Err(err)) = default_res {
                            cx.emit(ProvidersTabEvent::ErrorMessage(format!(
                                "同步默认模型失败：{err}"
                            )));
                        }
                        2u8
                    })
                    .unwrap_or(0);

                if action == 1 {
                    continue;
                }
                if action == 0 {
                    break;
                }

                let refreshed = client.refresh_models(None).await.is_ok();
                let again = weak
                    .update(cx, |this, cx| {
                        if this.scope_pending || this.scope_revision != rev {
                            return true;
                        }
                        this.scope_saving = false;
                        if refreshed {
                            this.sync_scope_from_snapshot();
                        }
                        cx.notify();
                        false
                    })
                    .unwrap_or(false);
                if !again {
                    break;
                }
            }
        })
        .detach();
    }

    fn select_provider(
        &mut self,
        provider_id: String,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snap = self.client.snapshot();
        let prov_entry = snap
            .auth_providers
            .as_ref()
            .and_then(|list| list.iter().find(|p| p.id == provider_id));
        let is_custom = prov_entry.and_then(|p| p.custom).unwrap_or(false);
        let is_configured = prov_entry.and_then(|p| p.configured) == Some(true);
        let supports_api_key = prov_entry.map(|p| p.supports_api_key).unwrap_or(true);
        let supports_oauth = prov_entry.map(|p| p.supports_oauth).unwrap_or(false);
        let use_oauth = !supports_api_key
            || (supports_oauth && prov_entry.and_then(|p| p.auth_type.as_deref()) == Some("oauth"));
        let initial_url = prov_entry
            .and_then(|p| {
                p.configured_base_url
                    .clone()
                    .or_else(|| p.default_base_url.clone())
            })
            .unwrap_or_default();
        let initial_acc = prov_entry
            .and_then(|p| p.cloudflare_account_id.clone())
            .unwrap_or_default();
        let initial_gw = prov_entry
            .and_then(|p| p.cloudflare_gateway_id.clone())
            .unwrap_or_default();

        self.page_slide.start(1.0, cx);
        self.body_scroll.set_offset(point(px(0.0), px(0.0)));
        self.cancel_builtin_oauth_if_pending(cx);
        self.reset_form();
        self.endpoint_saving = false;
        self.auth_method_oauth = use_oauth;
        self.oauth_pending = false;
        self.oauth_flow_id = None;
        self.oauth_code_hint = None;
        self.oauth_prompt_id = None;
        self.oauth_prompt_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.clear_key(window, cx);
        self.search_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.active_provider_id = Some(provider_id.clone());
        self.inline_edit_mode = is_custom;
        self.editing_key = !is_custom && !is_configured;
        self.provider_id_input
            .update(cx, |i, cx| i.set_value(provider_id.clone(), window, cx));
        let pname = prov_entry.map(|p| p.name.clone()).unwrap_or_default();
        self.provider_name_input
            .update(cx, |i, cx| i.set_value(pname, window, cx));
        self.base_url_input
            .update(cx, |i, cx| i.set_value(initial_url, window, cx));
        self.account_id_input
            .update(cx, |i, cx| i.set_value(initial_acc, window, cx));
        self.gateway_id_input
            .update(cx, |i, cx| i.set_value(initial_gw, window, cx));

        if is_custom {
            self.loading = true;
            self.editor_selected_target = EditorTarget::ProviderNameInput;
            self.editor_kbd_active = from_keyboard;
            self.editor_last_pointer = from_keyboard.then(|| window.mouse_position());
            self.editor_nav_focus.focus(window, cx);
            let generation = self.generation;
            let client = self.client.clone();
            cx.spawn_in(window, async move |weak, cx| {
                let result = client.get_custom_provider(provider_id.clone()).await;
                let _ = weak.update_in(cx, |this, window, cx| {
                    if this.generation != generation {
                        return;
                    }
                    this.loading = false;
                    match result {
                        Ok(val)
                            if val.get("id").and_then(Value::as_str)
                                == Some(provider_id.as_str())
                                && val.get("revision").and_then(Value::as_str).is_some() =>
                        {
                            this.populate_from_custom_json(&val, window, cx);
                        }
                        _ => this.form_error = Some("无法读取服务配置，请返回列表重试。".into()),
                    }
                    cx.notify();
                });
            })
            .detach();
        } else {
            self.detail_selected_idx = 0;
            self.detail_selected_target = if is_configured {
                snap.models
                    .as_ref()
                    .and_then(|m| {
                        m.catalog
                            .iter()
                            .find(|mc| mc.provider == provider_id)
                            .map(|mc| DetailTarget::Model(format!("{}/{}", mc.provider, mc.id)))
                    })
                    .or(if use_oauth {
                        Some(DetailTarget::OAuthAction)
                    } else {
                        Some(DetailTarget::ApiKeyInput)
                    })
            } else if use_oauth {
                Some(DetailTarget::OAuthAction)
            } else if matches!(
                provider_id.as_str(),
                "cloudflare-workers-ai" | "cloudflare-ai-gateway"
            ) {
                Some(DetailTarget::AccountIdInput)
            } else {
                Some(DetailTarget::ApiKeyInput)
            };
            self.detail_kbd_active = from_keyboard;
            self.detail_last_pointer = from_keyboard.then(|| window.mouse_position());
            self.detail_list_focus.focus(window, cx);
        }
        cx.notify();
    }

    fn populate_from_custom_json(
        &mut self,
        val: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pid = val.get("id").and_then(Value::as_str).unwrap_or("");
        let name = val.get("name").and_then(Value::as_str).unwrap_or("");
        let base_url = val.get("baseUrl").and_then(Value::as_str).unwrap_or("");
        let api = val
            .get("api")
            .and_then(Value::as_str)
            .unwrap_or("openai-completions");
        self.revision = val
            .get("revision")
            .and_then(Value::as_str)
            .map(str::to_owned);
        self.custom_api_key_set = val
            .get("apiKeySet")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.custom_api_key_masked = val
            .get("apiKeyMasked")
            .and_then(Value::as_str)
            .map(str::to_owned);
        self.editing_key = !self.custom_api_key_set;
        self.protocol = CustomApiProtocol::from_wire(api);
        self.provider_id_input
            .update(cx, |i, cx| i.set_value(pid.to_owned(), window, cx));
        self.provider_name_input
            .update(cx, |i, cx| i.set_value(name.to_owned(), window, cx));
        self.base_url_input
            .update(cx, |i, cx| i.set_value(base_url.to_owned(), window, cx));

        self.editable_rows.clear();
        if let Some(arr) = val.get("models").and_then(Value::as_array) {
            for m in arr {
                let mid = m.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                let mname = m
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(&mid)
                    .to_owned();
                let cw = m
                    .get("contextWindow")
                    .and_then(Value::as_u64)
                    .unwrap_or(128_000);
                let mt = m.get("maxTokens").and_then(Value::as_u64).unwrap_or(16_384);
                let reasoning = m.get("reasoning").and_then(Value::as_bool).unwrap_or(false);
                let image = m.get("image").and_then(Value::as_bool).unwrap_or(false);
                let id_inp = cx.new(|cx| {
                    let mut s = InputState::new(window, cx).placeholder("模型 ID");
                    s.set_value(mid, window, cx);
                    s
                });
                let name_inp = cx.new(|cx| {
                    let mut s = InputState::new(window, cx).placeholder("显示名称");
                    s.set_value(mname, window, cx);
                    s
                });
                let cw_focus = cx.focus_handle().tab_stop(true);
                let mt_focus = cx.focus_handle().tab_stop(true);
                let reasoning_focus = cx.focus_handle().tab_stop(true);
                let image_focus = cx.focus_handle().tab_stop(true);
                let remove_focus = cx.focus_handle().tab_stop(true);
                let mut row_subs = vec![
                    cx.subscribe_in(
                        &id_inp,
                        window,
                        |this, ent, event: &InputEvent, window, cx| {
                            if matches!(event, InputEvent::PressEnter { .. })
                                && !crate::sessions::input_is_composing(ent, window, cx)
                                && let Some(row_idx) =
                                    this.editable_rows.iter().position(|r| r.id_input == *ent)
                            {
                                this.exit_editor_input_mode(
                                    EditorTarget::RowIdInput(row_idx),
                                    window,
                                    cx,
                                );
                            }
                        },
                    ),
                    cx.subscribe_in(
                        &name_inp,
                        window,
                        |this, ent, event: &InputEvent, window, cx| {
                            if matches!(event, InputEvent::PressEnter { .. })
                                && !crate::sessions::input_is_composing(ent, window, cx)
                                && let Some(row_idx) =
                                    this.editable_rows.iter().position(|r| r.name_input == *ent)
                            {
                                this.exit_editor_input_mode(
                                    EditorTarget::RowNameInput(row_idx),
                                    window,
                                    cx,
                                );
                            }
                        },
                    ),
                ];
                row_subs.extend(Self::bind_editor_row_focus_subs(
                    [
                        &cw_focus,
                        &mt_focus,
                        &reasoning_focus,
                        &image_focus,
                        &remove_focus,
                    ],
                    window,
                    cx,
                ));
                self.editable_rows.push(EditableModelRow {
                    id_input: id_inp,
                    name_input: name_inp,
                    cw_focus,
                    mt_focus,
                    reasoning_focus,
                    image_focus,
                    remove_focus,
                    context_window: cw,
                    max_tokens: mt,
                    reasoning,
                    image,
                    is_new: false,
                    _subs: row_subs,
                });
            }
        }
        cx.notify();
    }

    fn bind_editor_row_focus_subs(
        handles: [&FocusHandle; 5],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        handles
            .into_iter()
            .map(|h| {
                let expected = h.clone();
                cx.on_focus(h, window, move |this, window, cx| {
                    let suppressed = this
                        .suppress_focus_kbd_for
                        .take()
                        .is_some_and(|fh| fh == expected);
                    if suppressed {
                        return;
                    }
                    this.editor_kbd_active = true;
                    this.editor_last_pointer = Some(window.mouse_position());
                    cx.notify();
                })
            })
            .collect()
    }

    pub(super) fn append_blank_editable_row(
        &mut self,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.inline_edit_mode || self.loading || self.saving {
            return;
        }
        self.form_error = None;

        let id_input = cx.new(|cx| InputState::new(window, cx).placeholder("模型 ID"));
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder("显示名称"));
        let cw_focus = cx.focus_handle().tab_stop(true);
        let mt_focus = cx.focus_handle().tab_stop(true);
        let reasoning_focus = cx.focus_handle().tab_stop(true);
        let image_focus = cx.focus_handle().tab_stop(true);
        let remove_focus = cx.focus_handle().tab_stop(true);
        let mut subs = vec![
            cx.subscribe_in(
                &id_input,
                window,
                |this, ent, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. }
                        if !crate::sessions::input_is_composing(ent, window, cx) =>
                    {
                        if let Some(row_idx) =
                            this.editable_rows.iter().position(|r| r.id_input == *ent)
                        {
                            this.exit_editor_input_mode(
                                EditorTarget::RowIdInput(row_idx),
                                window,
                                cx,
                            );
                        }
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &name_input,
                window,
                |this, ent, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. }
                        if !crate::sessions::input_is_composing(ent, window, cx) =>
                    {
                        if let Some(row_idx) =
                            this.editable_rows.iter().position(|r| r.name_input == *ent)
                        {
                            this.exit_editor_input_mode(
                                EditorTarget::RowNameInput(row_idx),
                                window,
                                cx,
                            );
                        }
                    }
                    _ => {}
                },
            ),
        ];
        subs.extend(Self::bind_editor_row_focus_subs(
            [
                &cw_focus,
                &mt_focus,
                &reasoning_focus,
                &image_focus,
                &remove_focus,
            ],
            window,
            cx,
        ));
        if !self.search_input.read(cx).value().is_empty() {
            self.search_input
                .update(cx, |i, cx| i.set_value("", window, cx));
        }
        let new_idx = self.editable_rows.len();
        self.editable_rows.push(EditableModelRow {
            id_input,
            name_input,
            cw_focus,
            mt_focus,
            reasoning_focus,
            image_focus,
            remove_focus,
            context_window: 128_000,
            max_tokens: 65_536,
            reasoning: true,
            image: false,
            is_new: true,
            _subs: subs,
        });
        if from_keyboard {
            self.exit_editor_input_mode(EditorTarget::RowIdInput(new_idx), window, cx);
        } else {
            cx.notify();
        }
    }

    fn trigger_refresh_models(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |weak, cx| {
            let res = client.refresh_models_catalog().await;
            let _ = client.refresh_models(None).await;
            let _ = weak.update(cx, |_, cx| {
                match res {
                    Ok(_) => cx.emit(ProvidersTabEvent::Notice("模型目录已更新。".into())),
                    Err(err) => cx.emit(ProvidersTabEvent::ErrorMessage(err.to_string())),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn remove_active_provider_credentials(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.loading || (self.inline_edit_mode && self.revision.is_none()) {
            return;
        }
        let Some(provider) = self.active_provider_id.clone() else {
            return;
        };
        let snap = self.client.snapshot();
        let entry = snap
            .auth_providers
            .as_ref()
            .and_then(|list| list.iter().find(|p| p.id == provider));
        let has_cred = entry.is_some_and(|p| p.auth_type.is_some() || p.requires_login);
        let has_url_override = entry.is_some_and(|p| p.configured_base_url.is_some());
        self.saving = true;
        self.key_error = None;
        cx.notify();

        let client = self.client.clone();
        let revision = self.revision.clone();
        let generation = self.generation;
        cx.spawn_in(window, async move |weak, cx| {
            let custom = revision.is_some();
            let res = match revision {
                Some(revision) => client.delete_custom_provider(provider, revision).await,
                None => {
                    let mut r = Ok(Value::Null);
                    if has_cred {
                        r = client.logout_provider(provider.clone()).await;
                    }
                    if r.is_ok() && has_url_override {
                        r = client.patch_provider_endpoint(provider, None).await;
                    }
                    r
                }
            };
            if res.is_ok() {
                let _ = client.refresh_globals().await;
                let _ = client.refresh_models(None).await;
            }
            let _ = weak.update_in(cx, |this, window, cx| {
                this.saving = false;
                cx.notify();
                if this.generation != generation {
                    return;
                }
                match res {
                    Ok(_) => {
                        this.return_to_provider_list(true, window, cx);
                        cx.emit(ProvidersTabEvent::Notice(if custom {
                            "已删除自定义提供商。".into()
                        } else {
                            "已移除服务凭据。".into()
                        }));
                    }
                    Err(err) => {
                        this.confirm_remove = false;
                        this.remove_confirm_kbd_active = false;
                        this.remove_trigger_focus.focus(window, cx);
                        cx.emit(ProvidersTabEvent::ErrorMessage(err.to_string()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_builtin_oauth(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.oauth_pending || self.inline_edit_mode {
            return;
        }
        let Some(provider) = self.active_provider_id.clone() else {
            return;
        };
        self.oauth_pending = true;
        self.oauth_code_hint = None;
        self.key_error = None;
        cx.notify();

        let generation = self.generation;
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let start_res = client
                .start_auth_flow(provider.clone(), "oauth".into(), None)
                .await;
            let flow_id = match start_res {
                Ok(val) => {
                    if let Some(url) = val
                        .get("authUrl")
                        .and_then(|a| a.get("url"))
                        .or_else(|| val.get("url"))
                        .or_else(|| val.get("verificationUriComplete"))
                        .or_else(|| val.get("deviceCode").and_then(|d| d.get("verificationUri")))
                        .and_then(Value::as_str)
                    {
                        crate::shell::open_url_in_trusted_browser(url);
                    }
                    let code_hint = val
                        .get("deviceCode")
                        .and_then(|d| d.get("userCode"))
                        .or_else(|| val.get("userCode"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(|s| SharedString::from(format!("授权码：{s}")));
                    let fid = val.get("flowId").and_then(Value::as_str).map(str::to_owned);
                    let prompt_id = val
                        .get("prompt")
                        .and_then(|p| p.get("id"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let _ = weak.update_in(cx, |this, window, cx| {
                        if this.generation == generation {
                            this.oauth_flow_id = fid.clone();
                            this.oauth_code_hint = code_hint;
                            if prompt_id.is_some() && this.oauth_prompt_id != prompt_id {
                                this.oauth_prompt_id = prompt_id;
                                this.oauth_prompt_input.update(cx, |i, cx| {
                                    i.set_value("", window, cx);
                                    i.focus(window, cx);
                                });
                            }
                            cx.notify();
                        }
                    });
                    fid
                }
                Err(err) => {
                    let _ = weak.update(cx, |this, cx| {
                        if this.generation == generation {
                            this.oauth_pending = false;
                            this.key_error = Some(err.to_string().into());
                            cx.notify();
                        }
                    });
                    return;
                }
            };

            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(600))
                    .await;
                let still_alive = weak
                    .update(cx, |this, _| {
                        this.generation == generation
                            && this.active_provider_id.as_deref() == Some(provider.as_str())
                    })
                    .unwrap_or(false);
                if !still_alive {
                    return;
                }
                let Ok(st) = client
                    .get_auth_flow_status(provider.clone(), "oauth".into())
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
                            this.oauth_code_hint = None;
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
                            this.oauth_flow_id = None;
                            this.oauth_code_hint = None;
                            this.oauth_prompt_id = None;
                            cx.emit(ProvidersTabEvent::CredentialsSaved);
                            cx.emit(ProvidersTabEvent::Notice("账号已授权".into()));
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
                            this.oauth_flow_id = None;
                            this.oauth_code_hint = None;
                            this.oauth_prompt_id = None;
                            this.key_error = Some(msg.into());
                            cx.notify();
                        }
                    });
                    break;
                }
                let next_prompt_id = st
                    .get("prompt")
                    .and_then(|p| p.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let _ = weak.update_in(cx, |this, window, cx| {
                    if this.generation == generation && this.oauth_prompt_id != next_prompt_id {
                        this.oauth_prompt_id = next_prompt_id.clone();
                        if next_prompt_id.is_some() {
                            this.oauth_prompt_input.update(cx, |i, cx| {
                                i.set_value("", window, cx);
                                i.focus(window, cx);
                            });
                        }
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn submit_builtin_oauth_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(provider), Some(flow_id), Some(prompt_id)) = (
            self.active_provider_id.clone(),
            self.oauth_flow_id.clone(),
            self.oauth_prompt_id.clone(),
        ) else {
            return;
        };
        let val = self.oauth_prompt_input.read(cx).value().trim().to_owned();
        if val.is_empty() {
            return;
        }
        let generation = self.generation;
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let res = client
                .respond_auth_flow(provider, "oauth".into(), flow_id, prompt_id, val)
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if this.generation == generation {
                    match res {
                        Ok(_) => {
                            this.oauth_prompt_id = None;
                            this.oauth_prompt_input
                                .update(cx, |i, cx| i.set_value("", window, cx));
                        }
                        Err(err) => {
                            this.key_error = Some(err.to_string().into());
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn save_builtin_endpoint(
        &mut self,
        reset_to_default: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.endpoint_saving || self.inline_edit_mode {
            return;
        }
        let Some(provider) = self.active_provider_id.clone() else {
            return;
        };
        let snap = self.client.snapshot();
        let entry = snap
            .auth_providers
            .as_ref()
            .and_then(|list| list.iter().find(|p| p.id == provider));
        let default_url = entry
            .and_then(|p| p.default_base_url.clone())
            .unwrap_or_default();
        let payload_url = if reset_to_default {
            self.base_url_input
                .update(cx, |i, cx| i.set_value(default_url.clone(), window, cx));
            if entry.and_then(|p| p.configured_base_url.as_ref()).is_none() {
                self.key_error = None;
                cx.notify();
                return;
            }
            None
        } else {
            let raw = self.base_url_input.read(cx).value().trim().to_owned();
            if raw.is_empty()
                || (!default_url.is_empty()
                    && raw.trim_end_matches('/') == default_url.trim_end_matches('/'))
            {
                None
            } else {
                Some(raw)
            }
        };
        self.endpoint_saving = true;
        self.key_error = None;
        cx.notify();
        let generation = self.generation;
        let client = self.client.clone();
        let provider_for_ui = provider.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let res = client.patch_provider_endpoint(provider, payload_url).await;
            if res.is_ok() {
                let _ = client.refresh_globals().await;
                let _ = client.refresh_models(None).await;
            }
            let _ = weak.update_in(cx, |this, window, cx| {
                this.endpoint_saving = false;
                if this.generation != generation {
                    return;
                }
                match res {
                    Ok(_) => {
                        let effective_url = this
                            .client
                            .snapshot()
                            .auth_providers
                            .as_ref()
                            .and_then(|list| list.iter().find(|p| p.id == provider_for_ui))
                            .and_then(|p| {
                                p.configured_base_url
                                    .clone()
                                    .or_else(|| p.default_base_url.clone())
                            })
                            .unwrap_or_default();
                        this.base_url_input
                            .update(cx, |i, cx| i.set_value(effective_url, window, cx));
                        cx.emit(ProvidersTabEvent::Notice("地址已保存".into()));
                    }
                    Err(ClientError::BadRequest { message, .. }) => {
                        this.key_error = Some(if message.is_empty() {
                            "地址无效".into()
                        } else {
                            message.into()
                        });
                    }
                    Err(err) => {
                        this.key_error = Some(err.to_string().into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_builtin_api_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.inline_edit_mode {
            return;
        }
        let Some(provider) = self.active_provider_id.clone() else {
            return;
        };
        let is_cf_workers = provider == "cloudflare-workers-ai";
        let is_cf_gateway = provider == "cloudflare-ai-gateway";
        let already_configured = self
            .client
            .snapshot()
            .auth_providers
            .as_ref()
            .and_then(|list| list.iter().find(|p| p.id == provider))
            .and_then(|p| p.configured)
            == Some(true);
        let account_id = if is_cf_workers || is_cf_gateway {
            let v = self.account_id_input.read(cx).value().trim().to_owned();
            if v.is_empty() && !already_configured {
                self.key_error = Some("缺少 Account ID".into());
                cx.notify();
                return;
            }
            (!v.is_empty()).then_some(v)
        } else {
            None
        };
        let gateway_id = if is_cf_gateway {
            let v = self.gateway_id_input.read(cx).value().trim().to_owned();
            if v.is_empty() && !already_configured {
                self.key_error = Some("缺少 Gateway ID".into());
                cx.notify();
                return;
            }
            (!v.is_empty()).then_some(v)
        } else {
            None
        };
        let raw_key = self.read_key(cx);
        if raw_key.is_empty() {
            self.key_error = Some("请输入要更新的 API Key。".into());
            cx.notify();
            return;
        }
        self.key_error = None;
        let snap = self.client.snapshot();
        let entry = snap
            .auth_providers
            .as_ref()
            .and_then(|list| list.iter().find(|p| p.id == provider));
        let endpoint_mode = entry.and_then(|p| p.endpoint_mode.as_deref()).unwrap_or(
            if is_cf_workers || is_cf_gateway {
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
            },
        );
        let base_url = if endpoint_mode == "single" {
            let b = self.base_url_input.read(cx).value().trim().to_owned();
            let def = entry
                .and_then(|p| p.default_base_url.as_deref())
                .unwrap_or("");
            let has_override = entry
                .and_then(|p| p.configured_base_url.as_deref())
                .is_some();
            if !b.is_empty() && b.trim_end_matches('/') != def.trim_end_matches('/') {
                Some(b)
            } else if has_override && !def.is_empty() {
                Some(def.to_owned())
            } else {
                None
            }
        } else {
            None
        };
        self.saving = true;
        cx.notify();

        let generation = self.generation;
        let client = self.client.clone();
        let provider_for_ui = provider.clone();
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
                this.saving = false;
                cx.notify();
                if this.generation != generation {
                    return;
                }
                match res {
                    Ok(_) => {
                        this.clear_key(window, cx);
                        this.editing_key = false;
                        let effective_url = this
                            .client
                            .snapshot()
                            .auth_providers
                            .as_ref()
                            .and_then(|list| list.iter().find(|p| p.id == provider_for_ui))
                            .and_then(|p| {
                                p.configured_base_url
                                    .clone()
                                    .or_else(|| p.default_base_url.clone())
                            })
                            .unwrap_or_default();
                        this.base_url_input
                            .update(cx, |i, cx| i.set_value(effective_url, window, cx));
                        cx.emit(ProvidersTabEvent::CredentialsSaved);
                        cx.emit(ProvidersTabEvent::Notice("服务凭据已保存。".into()));
                    }
                    Err(ClientError::BadRequest { message, .. }) => {
                        this.key_error = Some(if message.is_empty() {
                            "凭据格式无效，请检查后重试。".into()
                        } else {
                            message.into()
                        });
                    }
                    Err(_) => cx.emit(ProvidersTabEvent::ErrorMessage(
                        "保存凭据失败，请重试。".into(),
                    )),
                }
            });
        })
        .detach();
    }

    fn test_builtin_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.testing_connection || self.saving {
            return;
        }
        let Some(provider) = self.active_provider_id.clone() else {
            return;
        };
        let raw_key = self.read_key(cx);
        let key_opt = (!raw_key.is_empty()).then_some(raw_key);
        let is_cf_workers = provider == "cloudflare-workers-ai";
        let is_cf_gateway = provider == "cloudflare-ai-gateway";
        let account_id = if is_cf_workers || is_cf_gateway {
            let v = self.account_id_input.read(cx).value().trim().to_owned();
            (!v.is_empty()).then_some(v)
        } else {
            None
        };
        let gateway_id = if is_cf_gateway {
            let v = self.gateway_id_input.read(cx).value().trim().to_owned();
            (!v.is_empty()).then_some(v)
        } else {
            None
        };
        let snap = self.client.snapshot();
        let entry = snap
            .auth_providers
            .as_ref()
            .and_then(|list| list.iter().find(|p| p.id == provider));
        let endpoint_mode = entry
            .and_then(|p| p.endpoint_mode.as_deref())
            .unwrap_or("single");
        let base_url = if endpoint_mode == "single" {
            let b = self.base_url_input.read(cx).value().trim().to_owned();
            (!b.is_empty()).then_some(b)
        } else {
            None
        };
        self.key_error = None;
        self.testing_connection = true;
        cx.notify();

        let generation = self.generation;
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let res = client
                .test_provider_connection(
                    Some(provider),
                    None,
                    base_url,
                    key_opt,
                    account_id,
                    gateway_id,
                )
                .await;
            let _ = weak.update_in(cx, |this, _window, cx| {
                this.testing_connection = false;
                if this.generation != generation {
                    cx.notify();
                    return;
                }
                match res {
                    Ok(probe) if probe.ok => {
                        this.key_error = None;
                        cx.emit(ProvidersTabEvent::Notice(format!(
                            "{}（{} ms）",
                            probe.message, probe.latency_ms
                        )));
                    }
                    Ok(probe) => {
                        let msg = if probe.message.is_empty() {
                            "连接测试失败，请检查密钥与服务地址。".to_owned()
                        } else {
                            probe.message
                        };
                        this.key_error = Some(msg.into());
                    }
                    Err(err) => {
                        this.key_error = Some(err.to_string().into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn test_custom_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.testing_connection || self.saving || self.loading {
            return;
        }
        let base_url = self.base_url_input.read(cx).value().trim().to_owned();
        if base_url.is_empty() {
            self.form_error = Some("请先填写服务地址后再测试连接。".into());
            cx.notify();
            return;
        }
        let raw_key = self.read_key(cx);
        let key_opt = (!raw_key.is_empty()).then_some(raw_key);
        let provider_id = (!self.creating_new_custom)
            .then(|| self.active_provider_id.clone())
            .flatten();
        let api = Some(self.protocol.wire_value().to_owned());
        self.form_error = None;
        self.testing_connection = true;
        cx.notify();

        let generation = self.generation;
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let res = client
                .test_provider_connection(provider_id, api, Some(base_url), key_opt, None, None)
                .await;
            let _ = weak.update_in(cx, |this, _window, cx| {
                this.testing_connection = false;
                if this.generation != generation {
                    cx.notify();
                    return;
                }
                match res {
                    Ok(probe) if probe.ok => {
                        this.form_error = None;
                        cx.emit(ProvidersTabEvent::Notice(format!(
                            "{}（{} ms）",
                            probe.message, probe.latency_ms
                        )));
                    }
                    Ok(probe) => {
                        let msg = if probe.message.is_empty() {
                            "连接测试失败，请检查密钥与服务地址。".to_owned()
                        } else {
                            probe.message
                        };
                        this.form_error = Some(msg.into());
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

    fn read_key(&self, cx: &gpui::App) -> Zeroizing<String> {
        let input = Zeroizing::new(self.api_key_input.read(cx).text().to_string());
        Zeroizing::new(input.trim().to_owned())
    }

    fn save_inline_provider_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_inline_token_edit(cx);
        self.protocol_dropdown_open = false;
        if self.saving
            || self.loading
            || !self.inline_edit_mode
            || (!self.creating_new_custom && self.revision.is_none())
        {
            return;
        }
        let pid = self
            .active_provider_id
            .clone()
            .unwrap_or_else(|| self.provider_id_input.read(cx).value().trim().to_owned());
        let name = self.provider_name_input.read(cx).value().trim().to_owned();
        let base_url = self.base_url_input.read(cx).value().trim().to_owned();
        let raw_key = self.read_key(cx);

        if pid.is_empty() || name.is_empty() || base_url.is_empty() {
            self.form_error = Some("请完整填写服务标识、显示名称与 Base URL。".into());
            cx.notify();
            return;
        }
        self.form_error = None;

        let mut models_arr = Vec::new();
        for row in &self.editable_rows {
            let mid = row.id_input.read(cx).value().trim().to_owned();
            if mid.is_empty() {
                continue;
            }
            let mname = {
                let n = row.name_input.read(cx).value().trim().to_owned();
                if n.is_empty() { mid.clone() } else { n }
            };
            models_arr.push(json!({
                "id": mid,
                "name": mname,
                "contextWindow": row.context_window,
                "maxTokens": row.max_tokens,
                "reasoning": row.reasoning,
                "image": row.image,
            }));
        }

        if models_arr.is_empty() {
            cx.emit(ProvidersTabEvent::ErrorMessage(
                "请至少保留或填写一行有效的模型配置。".into(),
            ));
            return;
        }

        let mut payload = serde_json::Map::new();
        payload.insert("id".into(), Value::String(pid.clone()));
        payload.insert("name".into(), Value::String(name));
        payload.insert("baseUrl".into(), Value::String(base_url));
        payload.insert(
            "api".into(),
            Value::String(self.protocol.wire_value().to_owned()),
        );
        let key = (!raw_key.is_empty()).then_some(raw_key);
        payload.insert("models".into(), Value::Array(models_arr));
        if let Some(ref rev) = self.revision {
            payload.insert("revision".into(), Value::String(rev.clone()));
        }

        self.saving = true;
        cx.notify();

        let client = self.client.clone();
        let generation = self.generation;
        cx.spawn_in(window, async move |weak, cx| {
            let res = client.save_custom_provider(payload, key).await;
            if res.is_ok() {
                let _ = client.refresh_globals().await;
                let _ = client.refresh_models(None).await;
            }
            let _ = weak.update_in(cx, |this, window, cx| {
                this.saving = false;
                cx.notify();
                if this.generation != generation {
                    return;
                }
                match res {
                    Ok(saved) => {
                        this.clear_key(window, cx);
                        this.revision = saved
                            .get("revision")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        this.creating_new_custom = false;
                        this.active_provider_id = Some(pid);
                        cx.emit(ProvidersTabEvent::CredentialsSaved);
                        cx.emit(ProvidersTabEvent::Notice("提供商配置已保存。".into()));
                    }
                    Err(ClientError::BadRequest { .. }) => {
                        this.form_error = Some("无法保存提供商，请检查配置和密钥。".into());
                    }
                    Err(_) => cx.emit(ProvidersTabEvent::ErrorMessage(
                        "保存提供商失败，请重试。".into(),
                    )),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_back_bar(
        &self,
        tracker: Option<KbdDynamicBoundsTracker>,
        kbd_active: bool,
        palette: &DesktopPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let back_focused = self.back_btn_focus.is_focused(window);
        let (hovered, hover_state) =
            motion::hairline_hover_state("providers-back-to-list", window, cx);
        let fg = if back_focused && kbd_active {
            palette.text_primary
        } else {
            motion::hairline_hover_color(
                "providers-back-to-list",
                hovered && !kbd_active,
                palette.text_secondary,
                palette.text_primary,
                window,
                cx,
            )
        };
        let mut btn = apply_scale(div(), scale::UI_MEDIUM)
            .id("providers-back-to-list-btn")
            .test_support()
            .a11y_button("providers-back-to-list-btn", "返回提供商列表")
            .track_focus(&self.back_btn_focus)
            .ml(px(-8.0))
            .h(height::CONTROL)
            .px(space::SM)
            .rounded(radius::CONTROL)
            .text_color(fg)
            .flex()
            .items_center()
            .gap(space::XS)
            .hover(move |s| {
                if kbd_active {
                    s
                } else {
                    s.bg(palette.bg_item_hover)
                }
            })
            .active(|s| {
                s.bg(palette.bg_active_press)
                    .text_color(palette.text_primary)
            })
            .on_hover(move |&is_hovered, _, cx| {
                motion::PointerFlag::set(&hover_state, is_hovered, cx);
            })
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if !ev.is_held
                    && ev.keystroke.modifiers == gpui::Modifiers::default()
                    && ev.keystroke.key.as_str() == "backspace"
                {
                    cx.stop_propagation();
                    this.return_to_provider_list(true, window, cx);
                }
            }))
            .on_click(cx.listener(|this, ev: &gpui::ClickEvent, window, cx| {
                let from_kbd = matches!(ev, gpui::ClickEvent::Keyboard(_));
                this.return_to_provider_list(from_kbd, window, cx);
            }))
            .child(Icon::new(IconName::ArrowLeft).size(px(14.0)).text_color(fg))
            .child(cjk_inline_label("提供商"));
        if let Some(tr) = tracker {
            btn = btn.on_prepaint(move |bounds, _, _| tr.set("back-btn", bounds));
        }
        div().w_full().flex().items_center().child(btn)
    }
}

impl Render for ProvidersTabView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_scope_from_snapshot();
        let theme_global = DesktopThemeGlobal::current(cx);
        let palette = theme_global.palette;
        let mono_family = theme_global.mono_font_family;
        let snap = self.client.snapshot();
        let kbd_style = snap.desktop_settings.keyboard_focus_style;
        let (slide_opacity, slide_dx) = self.page_slide.sample(window, cx);
        self.list_tracker.clear();

        // 1. Custom / Inline Provider Editor Mode (`FxSIA`)
        if self.creating_new_custom || self.inline_edit_mode {
            self.editor_tracker.clear();
            let editor_kbd = self.editor_kbd_active;
            return div()
                .id("settings-providers-tab")
                .test_support()
                .a11y_region("settings-providers-tab", "提供商设置")
                .w_full()
                .relative()
                .left(slide_dx)
                .opacity(slide_opacity)
                .track_focus(&self.editor_nav_focus)
                .flex()
                .flex_col()
                .gap(space::GROUP)
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.protocol_dropdown_open = false;
                        this.protocol_kbd_active = false;
                        this.editor_kbd_active = false;
                        cx.notify();
                    }),
                )
                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                    if this.editor_kbd_active
                        && pointer_moved_past_threshold(&mut this.editor_last_pointer, ev.position)
                    {
                        this.editor_kbd_active = false;
                        cx.notify();
                    }
                }))
                .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                    if ev.keystroke.key.as_str() == "tab"
                        && !ev.keystroke.modifiers.control
                        && !ev.keystroke.modifiers.alt
                        && !ev.keystroke.modifiers.platform
                    {
                        this.editor_kbd_active = true;
                        this.editor_last_pointer = Some(window.mouse_position());
                        cx.notify();
                    }
                }))
                .on_key_down(cx.listener(Self::handle_editor_key_down))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(space::MD)
                        .child(self.render_back_bar(
                            Some(self.editor_tracker.clone()),
                            editor_kbd,
                            &palette,
                            window,
                            cx,
                        ))
                        .child(
                            apply_scale(div(), scale::TITLE)
                                .text_color(palette.text_primary)
                                .child("自定义提供商"),
                        ),
                )
                .child(self.render_custom_provider_editor(mono_family, &palette, window, cx))
                .child(render_gliding_dynamic_indicator(
                    "providers-custom-editor",
                    kbd_style,
                    self.active_editor_kbd_spec(window),
                    self.editor_tracker.clone(),
                    &palette,
                    window,
                    cx,
                ));
        }

        // 2. Add Provider Catalog Mode (`FRRjK`)
        if self.adding_provider {
            let providers = snap
                .auth_providers
                .as_ref()
                .map(|p| p.as_slice())
                .unwrap_or(&[]);
            let query = self.add_search_input.read(cx).value().trim().to_lowercase();
            let available: Vec<_> = providers
                .iter()
                .filter(|p| p.id != "cstoa" && p.configured != Some(true) && !p.requires_login)
                .filter(|p| {
                    query.is_empty()
                        || p.name.to_lowercase().contains(&query)
                        || p.id.to_lowercase().contains(&query)
                })
                .collect();
            let total_avail = available.len();
            const ADD_COLLAPSED_LIMIT: usize = 8;
            let can_collapse = query.is_empty() && total_avail > ADD_COLLAPSED_LIMIT;
            let visible_avail: Vec<_> = if can_collapse && !self.providers_expanded {
                available
                    .iter()
                    .take(ADD_COLLAPSED_LIMIT)
                    .copied()
                    .collect()
            } else {
                available
            };
            #[derive(Clone)]
            enum AddCatalogTarget {
                Custom,
                SearchInput,
                Provider(String),
                ToggleExpand,
            }
            // Keyboard nav list: 0 = 自定义提供商, 1 = 搜索输入框, 2.. = providers, trailing = 查看全部/收起
            let mut kbd_targets: Vec<AddCatalogTarget> =
                Vec::with_capacity(visible_avail.len() + 3);
            kbd_targets.push(AddCatalogTarget::Custom);
            kbd_targets.push(AddCatalogTarget::SearchInput);
            for p in &visible_avail {
                kbd_targets.push(AddCatalogTarget::Provider(p.id.clone()));
            }
            if can_collapse {
                kbd_targets.push(AddCatalogTarget::ToggleExpand);
            }
            let total_kbd_items = kbd_targets.len();
            let clamped_idx = self
                .list_selected_idx
                .min(total_kbd_items.saturating_sub(1));
            let list_focused = self.list_focus.is_focused(window);
            let back_focused = self.back_btn_focus.is_focused(window);
            let refresh_focused = self.add_refresh_focus.is_focused(window);
            let active_spec = if self.list_kbd_active && back_focused {
                Some(KbdDynamicSpec::control(
                    "back-btn",
                    KbdRailPlacement::BottomCenter,
                ))
            } else if self.list_kbd_active && refresh_focused {
                Some(KbdDynamicSpec::control(
                    "add-refresh-btn",
                    KbdRailPlacement::BottomCenter,
                ))
            } else if list_focused && self.list_kbd_active && total_kbd_items > 0 {
                let key = match kbd_targets[clamped_idx] {
                    AddCatalogTarget::Custom => "add-row-0".to_owned(),
                    AddCatalogTarget::SearchInput => "add-row-search".to_owned(),
                    AddCatalogTarget::Provider(_) => format!("add-row-{clamped_idx}"),
                    AddCatalogTarget::ToggleExpand => "add-row-expand".to_owned(),
                };
                Some(KbdDynamicSpec::hairline_row(key))
            } else {
                None
            };
            let kbd_active = self.list_kbd_active;
            let search_focused = self
                .add_search_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window);
            let search_focus_ent = self.add_search_input.clone();

            let tr_custom = self.list_tracker.clone();
            let custom_kbd_selected = list_focused && kbd_active && clamped_idx == 0;
            let (custom_hovered, custom_hover_state) =
                motion::hairline_hover_state("providers-add-custom", window, cx);
            let custom_t = motion::hairline_hover_progress(
                "providers-add-custom",
                custom_hovered && !kbd_active,
                window,
                cx,
            );
            let custom_border = if kbd_active {
                palette.border_subtle
            } else {
                motion::lerp_hsla(palette.border_subtle, palette.accent_solid, custom_t)
            };
            let custom_action_fg = if custom_kbd_selected {
                palette.text_primary
            } else if kbd_active {
                palette.text_secondary
            } else {
                motion::lerp_hsla(palette.text_secondary, palette.text_primary, custom_t)
            };
            let custom_row = div()
                .id("providers-add-custom-row")
                .test_support()
                .a11y_button(
                    "providers-add-custom-row",
                    "自定义提供商，兼容 OpenAI / Anthropic / Gemini API",
                )
                .w_full()
                .h(px(52.0))
                .border_b_1()
                .border_color(custom_border)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::LG)
                .active(|s| s.border_color(palette.accent_hover))
                .on_hover(move |&is_hovered, _, cx| {
                    motion::PointerFlag::set(&custom_hover_state, is_hovered, cx);
                })
                .on_click(cx.listener(|this, _, w, cx| {
                    this.list_kbd_active = false;
                    this.open_new_custom_provider_with_mode(false, w, cx);
                }))
                .on_prepaint(move |bounds, _, _| tr_custom.set("add-row-0", bounds))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::MD)
                        .min_w_0()
                        .child(
                            apply_scale(div(), scale::BODY)
                                .text_color(palette.text_primary)
                                .child("自定义提供商"),
                        )
                        .child(
                            apply_scale(div(), scale::CAPTION)
                                .pt(px(2.0))
                                .truncate()
                                .text_color(palette.text_muted)
                                .child("兼容 OpenAI / Anthropic / Gemini API"),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::XS)
                        .flex_shrink_0()
                        .text_color(custom_action_fg)
                        .child(apply_scale(div(), scale::UI).child(cjk_inline_label("配置")))
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .size(px(14.0))
                                .text_color(custom_action_fg),
                        ),
                );

            let mut avail_rows = div().w_full().flex().flex_col();
            if visible_avail.is_empty() {
                avail_rows = avail_rows.child(
                    apply_scale(div(), scale::UI)
                        .py(space::LG)
                        .text_color(palette.text_muted)
                        .child("暂无匹配的提供商"),
                );
            } else {
                for (idx, prov) in visible_avail.iter().enumerate() {
                    let pid = prov.id.clone();
                    let tr = self.list_tracker.clone();
                    let row_slot = idx + 2;
                    let track_key = SharedString::from(format!("add-row-{row_slot}"));
                    let row_id = SharedString::from(format!("provider-add-row-{pid}"));
                    let row_kbd_selected = list_focused && kbd_active && clamped_idx == row_slot;
                    let auth_hint = if prov.supports_oauth && prov.supports_api_key {
                        "OAuth · API Key"
                    } else if prov.supports_oauth {
                        "OAuth"
                    } else {
                        "API Key"
                    };
                    let (row_hovered, row_hover_state) =
                        motion::hairline_hover_state(format!("providers-add-{pid}"), window, cx);
                    let row_t = motion::hairline_hover_progress(
                        format!("providers-add-{pid}"),
                        row_hovered && !kbd_active,
                        window,
                        cx,
                    );
                    let row_border = if kbd_active {
                        palette.border_subtle
                    } else {
                        motion::lerp_hsla(palette.border_subtle, palette.accent_solid, row_t)
                    };
                    let row_action_fg = if row_kbd_selected {
                        palette.text_primary
                    } else if kbd_active {
                        palette.text_secondary
                    } else {
                        motion::lerp_hsla(palette.text_secondary, palette.text_primary, row_t)
                    };
                    avail_rows = avail_rows.child(
                        div()
                            .id(row_id.clone())
                            .test_support()
                            .a11y_listitem(row_id, format!("{}（{auth_hint}）", prov.name), false)
                            .w_full()
                            .h(px(48.0))
                            .border_b_1()
                            .border_color(row_border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(space::LG)
                            .active(|s| s.border_color(palette.accent_hover))
                            .on_hover(move |&is_hovered, _, cx| {
                                motion::PointerFlag::set(&row_hover_state, is_hovered, cx);
                            })
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.list_kbd_active = false;
                                this.select_provider(pid.clone(), false, w, cx);
                            }))
                            .on_prepaint(move |bounds, _, _| tr.set(track_key.clone(), bounds))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(space::MD)
                                    .min_w_0()
                                    .child(
                                        apply_scale(div(), scale::BODY)
                                            .truncate()
                                            .text_color(palette.text_primary)
                                            .child(SharedString::from(prov.name.clone())),
                                    )
                                    .child(
                                        apply_scale(div(), scale::CAPTION)
                                            .pt(px(2.0))
                                            .flex_shrink_0()
                                            .text_color(palette.text_muted)
                                            .child(auth_hint),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(space::XS)
                                    .flex_shrink_0()
                                    .text_color(row_action_fg)
                                    .child(
                                        apply_scale(div(), scale::UI)
                                            .child(cjk_inline_label("连接")),
                                    )
                                    .child(
                                        Icon::new(IconName::ChevronRight)
                                            .size(px(14.0))
                                            .text_color(row_action_fg),
                                    ),
                            ),
                    );
                }
                if can_collapse {
                    let expanded = self.providers_expanded;
                    let expand_slot = visible_avail.len() + 2;
                    let expand_kbd_selected =
                        list_focused && kbd_active && clamped_idx == expand_slot;
                    let tr_exp = self.list_tracker.clone();
                    let toggle_label = if expanded {
                        SharedString::from("收起列表")
                    } else {
                        SharedString::from(format!("查看全部提供商（{total_avail}）"))
                    };
                    let (exp_hovered, exp_hover_state) =
                        motion::hairline_hover_state("providers-add-expand", window, cx);
                    let exp_t = motion::hairline_hover_progress(
                        "providers-add-expand",
                        exp_hovered && !kbd_active,
                        window,
                        cx,
                    );
                    let exp_border = if kbd_active {
                        palette.border_subtle
                    } else {
                        motion::lerp_hsla(palette.border_subtle, palette.accent_solid, exp_t)
                    };
                    let exp_fg = if expand_kbd_selected {
                        palette.text_primary
                    } else if kbd_active {
                        palette.text_secondary
                    } else {
                        motion::lerp_hsla(palette.text_secondary, palette.text_primary, exp_t)
                    };
                    avail_rows = avail_rows.child(
                        apply_scale(div(), scale::UI)
                            .id("providers-toggle-expand-btn")
                            .test_support()
                            .a11y_button("providers-toggle-expand-btn", toggle_label.clone())
                            .w_full()
                            .h(height::HEADER)
                            .border_b_1()
                            .border_color(exp_border)
                            .text_color(exp_fg)
                            .flex()
                            .items_center()
                            .gap(space::SM)
                            .active(|s| {
                                s.border_color(palette.accent_hover)
                                    .text_color(palette.text_primary)
                            })
                            .on_hover(move |&is_hovered, _, cx| {
                                motion::PointerFlag::set(&exp_hover_state, is_hovered, cx);
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.list_kbd_active = false;
                                this.providers_expanded = !this.providers_expanded;
                                cx.notify();
                            }))
                            .on_prepaint(move |bounds, _, _| tr_exp.set("add-row-expand", bounds))
                            .child(cjk_inline_label(toggle_label))
                            .child(motion::animated_chevron(
                                "prov-add-expand-chevron",
                                expanded,
                                false,
                                px(14.0),
                                exp_fg,
                                window,
                                cx,
                            )),
                    );
                }
            }

            let has_visible_avail = !visible_avail.is_empty();
            let tr_refresh = self.list_tracker.clone();
            return div()
                .id("settings-providers-tab")
                .test_support()
                .a11y_region("settings-providers-tab", "添加提供商")
                .relative()
                .left(slide_dx)
                .opacity(slide_opacity)
                .track_focus(&self.list_focus)
                .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, w, cx| {
                    if ev.keystroke.key.as_str() == "tab"
                        && !ev.keystroke.modifiers.control
                        && !ev.keystroke.modifiers.alt
                        && !ev.keystroke.modifiers.platform
                    {
                        this.list_kbd_active = true;
                        this.list_last_pointer = Some(w.mouse_position());
                        cx.notify();
                    }
                }))
                .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, w, cx| {
                    if !this.list_focus.is_focused(w) {
                        return;
                    }
                    if !ev.is_held
                        && ev.keystroke.modifiers == gpui::Modifiers::default()
                        && ev.keystroke.key.as_str() == "backspace"
                    {
                        cx.stop_propagation();
                        this.return_to_provider_list(true, w, cx);
                        return;
                    }
                    let cur = this
                        .list_selected_idx
                        .min(kbd_targets.len().saturating_sub(1));
                    if ev.keystroke.modifiers == gpui::Modifiers::default()
                        && ev.keystroke.key.as_str() == "up"
                        && cur == 0
                    {
                        this.list_kbd_active = false;
                        cx.stop_propagation();
                        cx.emit(ProvidersTabEvent::ReturnToTabBar);
                        cx.notify();
                        return;
                    }
                    match resolve_menu_nav_key(
                        ev.keystroke.key.as_str(),
                        ev.keystroke.modifiers,
                        ev.is_held,
                        cur,
                        kbd_targets.len(),
                        false,
                    ) {
                        KbdMenuStep::Move(next) => {
                            this.list_selected_idx = next;
                            this.list_kbd_active = true;
                            this.list_last_pointer = Some(w.mouse_position());
                            let scroll_key = match kbd_targets.get(next) {
                                Some(AddCatalogTarget::SearchInput) => "add-row-search".to_owned(),
                                Some(AddCatalogTarget::ToggleExpand) => "add-row-expand".to_owned(),
                                _ => format!("add-row-{next}"),
                            };
                            scroll_dynamic_target_into_view(
                                &this.body_scroll,
                                &this.list_tracker,
                                scroll_key,
                                16.0,
                                w,
                            );
                            cx.stop_propagation();
                            cx.notify();
                        }
                        KbdMenuStep::Activate(idx) => {
                            cx.stop_propagation();
                            match kbd_targets.get(idx) {
                                Some(AddCatalogTarget::Custom) => {
                                    this.open_new_custom_provider_with_mode(true, w, cx)
                                }
                                Some(AddCatalogTarget::SearchInput) => {
                                    if ev.keystroke.key.as_str() == "enter" {
                                        this.list_kbd_active = false;
                                        this.add_search_input.update(cx, |i, cx| i.focus(w, cx));
                                        cx.notify();
                                    }
                                }
                                Some(AddCatalogTarget::Provider(pid)) => {
                                    this.select_provider(pid.clone(), true, w, cx)
                                }
                                Some(AddCatalogTarget::ToggleExpand) => {
                                    let expanding = !this.providers_expanded;
                                    this.providers_expanded = expanding;
                                    this.list_kbd_active = true;
                                    this.list_last_pointer = Some(w.mouse_position());
                                    if expanding {
                                        this.list_selected_idx = ADD_COLLAPSED_LIMIT + 2;
                                        scroll_dynamic_target_into_view(
                                            &this.body_scroll,
                                            &this.list_tracker,
                                            format!("add-row-{}", ADD_COLLAPSED_LIMIT + 2),
                                            16.0,
                                            w,
                                        );
                                    } else {
                                        this.list_selected_idx = ADD_COLLAPSED_LIMIT + 2;
                                        scroll_dynamic_target_into_view(
                                            &this.body_scroll,
                                            &this.list_tracker,
                                            "add-row-expand",
                                            16.0,
                                            w,
                                        );
                                    }
                                    cx.notify();
                                }
                                None => {}
                            }
                        }
                        _ => {}
                    }
                }))
                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                    if this.list_kbd_active
                        && pointer_moved_past_threshold(&mut this.list_last_pointer, ev.position)
                    {
                        this.list_kbd_active = false;
                        cx.notify();
                    }
                }))
                .w_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(space::MD)
                        .child(self.render_back_bar(
                            Some(self.list_tracker.clone()),
                            kbd_active,
                            &palette,
                            window,
                            cx,
                        ))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    apply_scale(div(), scale::TITLE)
                                        .text_color(palette.text_primary)
                                        .child("添加提供商"),
                                )
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .id("providers-add-refresh-btn")
                                        .test_support()
                                        .a11y_button("providers-add-refresh-btn", "更新模型")
                                        .track_focus(&self.add_refresh_focus)
                                        .mr(px(-8.0))
                                        .h(height::COMPACT)
                                        .px(space::SM)
                                        .rounded(radius::CONTROL)
                                        .text_color(palette.text_secondary)
                                        .flex()
                                        .items_center()
                                        .gap(space::XS)
                                        .hover(move |s| {
                                            if kbd_active {
                                                s
                                            } else {
                                                s.bg(palette.bg_item_hover)
                                                    .text_color(palette.text_primary)
                                            }
                                        })
                                        .active(|s| s.bg(palette.bg_active_press))
                                        .on_click(cx.listener(
                                            |this, ev: &gpui::ClickEvent, w, cx| {
                                                let from_kbd =
                                                    matches!(ev, gpui::ClickEvent::Keyboard(_));
                                                this.list_kbd_active = from_kbd;
                                                this.list_last_pointer =
                                                    from_kbd.then(|| w.mouse_position());
                                                this.trigger_refresh_models(cx);
                                            },
                                        ))
                                        .on_prepaint(move |bounds, _, _| {
                                            tr_refresh.set("add-refresh-btn", bounds)
                                        })
                                        .child(Icon::new(IconName::RefreshCw).size(px(13.0)))
                                        .child(cjk_inline_label("更新模型")),
                                ),
                        ),
                )
                .child(div().mt(space::MD).w_full().child(custom_row))
                .child(
                    div()
                        .mt(px(32.0))
                        .w_full()
                        .flex()
                        .flex_col()
                        .child(
                            apply_scale(div(), scale::BODY_SEMIBOLD)
                                .mb(space::SM)
                                .text_color(palette.text_primary)
                                .child("可添加的提供商"),
                        )
                        .child({
                            let tr_add_search = self.list_tracker.clone();
                            div()
                                .id("providers-add-search-box")
                                .w_full()
                                .h(px(40.0))
                                .border_b_1()
                                .border_color(if search_focused {
                                    palette.accent_solid
                                } else {
                                    palette.border_subtle
                                })
                                .flex()
                                .items_center()
                                .gap(space::SM)
                                .on_prepaint(move |bounds, _, _| {
                                    tr_add_search.set("add-row-search", bounds)
                                })
                                .capture_action(cx.listener(
                                    move |this, _: &MoveDown, window, cx| {
                                        if this
                                            .add_search_input
                                            .read(cx)
                                            .focus_handle(cx)
                                            .is_focused(window)
                                            && !crate::sessions::input_is_composing(
                                                &this.add_search_input,
                                                window,
                                                cx,
                                            )
                                        {
                                            let target_idx = if has_visible_avail { 2 } else { 1 };
                                            this.list_selected_idx = target_idx;
                                            this.list_kbd_active = true;
                                            this.list_last_pointer = Some(window.mouse_position());
                                            this.list_focus.focus(window, cx);
                                            scroll_dynamic_target_into_view(
                                                &this.body_scroll,
                                                &this.list_tracker,
                                                if has_visible_avail {
                                                    "add-row-2".to_owned()
                                                } else {
                                                    "add-row-search".to_owned()
                                                },
                                                16.0,
                                                window,
                                            );
                                            cx.stop_propagation();
                                            cx.notify();
                                        }
                                    },
                                ))
                                .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
                                    if this
                                        .add_search_input
                                        .read(cx)
                                        .focus_handle(cx)
                                        .is_focused(window)
                                        && !crate::sessions::input_is_composing(
                                            &this.add_search_input,
                                            window,
                                            cx,
                                        )
                                    {
                                        this.list_selected_idx = 0;
                                        this.list_kbd_active = true;
                                        this.list_last_pointer = Some(window.mouse_position());
                                        this.list_focus.focus(window, cx);
                                        scroll_dynamic_target_into_view(
                                            &this.body_scroll,
                                            &this.list_tracker,
                                            "add-row-0",
                                            16.0,
                                            window,
                                        );
                                        cx.stop_propagation();
                                        cx.notify();
                                    }
                                }))
                                .on_click(move |_, w, cx| {
                                    search_focus_ent.focus_handle(cx).focus(w, cx);
                                })
                                .child(
                                    Icon::new(IconName::Search)
                                        .size(px(14.0))
                                        .text_color(palette.text_muted),
                                )
                                .child(
                                    div().flex_1().min_w_0().child(
                                        Input::new(&self.add_search_input)
                                            .accessibility_id("providers-add-search-input")
                                            .aria_label("搜索提供商")
                                            .appearance(false)
                                            .bordered(false)
                                            .focus_bordered(false)
                                            .p_0(),
                                    ),
                                )
                        })
                        .child(avail_rows),
                )
                .child(render_gliding_dynamic_indicator(
                    "providers-add-list",
                    kbd_style,
                    active_spec,
                    self.list_tracker.clone(),
                    &palette,
                    window,
                    cx,
                ));
        }

        // 3. Built-in Provider Detail / Credential Management Mode (`QOtGr` / `J9tNX3` / `xogtT`)
        if let Some(ref pid) = self.active_provider_id {
            self.detail_tracker.clear();
            let pid_owned = pid.clone();
            let prov_entry = snap
                .auth_providers
                .as_ref()
                .and_then(|list| list.iter().find(|p| p.id == pid_owned));
            let prov_name = prov_entry
                .map(|p| p.name.clone())
                .unwrap_or_else(|| pid_owned.clone());
            let is_configured = prov_entry.and_then(|p| p.configured) == Some(true);
            let supports_api_key = prov_entry.map(|p| p.supports_api_key).unwrap_or(true);
            let supports_oauth = prov_entry.map(|p| p.supports_oauth).unwrap_or(false);
            let is_dual_auth = supports_api_key && supports_oauth;
            let use_oauth = !supports_api_key || (supports_oauth && self.auth_method_oauth);
            let can_remove = prov_entry.is_some_and(|p| {
                p.auth_type.is_some() || p.requires_login || p.configured_base_url.is_some()
            });
            let is_env_only_cred = prov_entry.is_some_and(|p| {
                p.credential_source.as_deref() == Some("env") && p.auth_type.is_none()
            });
            let endpoint_mode = prov_entry
                .and_then(|p| p.endpoint_mode.as_deref())
                .unwrap_or(
                    if matches!(
                        pid_owned.as_str(),
                        "cloudflare-workers-ai" | "cloudflare-ai-gateway"
                    ) {
                        "cloudflare_template"
                    } else if matches!(
                        pid_owned.as_str(),
                        "opencode-go" | "opencode" | "openrouter" | "fireworks"
                    ) {
                        "multi_endpoint"
                    } else if matches!(
                        pid_owned.as_str(),
                        "cstoa"
                            | "openai-codex"
                            | "github-copilot"
                            | "google-gemini-cli"
                            | "google-antigravity"
                    ) {
                        "managed_oauth"
                    } else {
                        "single"
                    },
                );
            let default_base_url = prov_entry
                .and_then(|p| p.default_base_url.clone())
                .unwrap_or_default();
            let configured_base_url = prov_entry.and_then(|p| p.configured_base_url.clone());
            let effective_base_url = configured_base_url
                .clone()
                .unwrap_or_else(|| default_base_url.clone());
            let endpoint_summary = prov_entry.and_then(|p| p.endpoint_summary.clone());
            let filter_q = self.search_input.read(cx).value().trim().to_lowercase();
            let all_provider_models: Vec<_> = snap
                .models
                .as_ref()
                .map(|m| {
                    m.catalog
                        .iter()
                        .filter(|mc| mc.provider == pid_owned)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            let total_models_count = all_provider_models.len();
            let enabled_set: HashSet<String> = self
                .enabled_scope
                .model_rows()
                .map(|(_, id)| id.to_owned())
                .collect();
            let enabled_in_provider = if is_configured {
                all_provider_models
                    .iter()
                    .filter(|m| enabled_set.contains(&format!("{}/{}", m.provider, m.id)))
                    .count()
            } else {
                0
            };
            let catalog_models: Vec<_> = all_provider_models
                .into_iter()
                .filter(|mc| {
                    filter_q.is_empty()
                        || mc.id.to_lowercase().contains(&filter_q)
                        || mc.name.to_lowercase().contains(&filter_q)
                })
                .collect();

            let is_cf_workers = pid_owned == "cloudflare-workers-ai";
            let is_cf_gateway = pid_owned == "cloudflare-ai-gateway";
            let is_cloudflare = is_cf_workers || is_cf_gateway;
            let cur_url_val = self.base_url_input.read(cx).value().trim().to_owned();
            let cur_key_empty = self.read_key(cx).is_empty();
            let url_differs_from_default = configured_base_url.is_some()
                || (!default_base_url.is_empty()
                    && cur_url_val.trim_end_matches('/') != default_base_url.trim_end_matches('/'));
            let url_differs_from_effective =
                cur_url_val.trim_end_matches('/') != effective_base_url.trim_end_matches('/');
            let has_stale_override = configured_base_url.is_some();

            // Build all interactive stops in exact top-to-bottom visual order: `(group_id, target)`.
            let has_saved_api_key =
                is_configured && prov_entry.and_then(|p| p.auth_type.as_deref()) != Some("oauth");
            let mut detail_stops: Vec<(usize, DetailTarget)> = Vec::new();
            let mut next_group = 0usize;
            let mut push_group = |items: &[DetailTarget]| {
                if !items.is_empty() {
                    let g = next_group;
                    next_group += 1;
                    for item in items {
                        detail_stops.push((g, item.clone()));
                    }
                }
            };

            push_group(&[DetailTarget::Back]);
            if is_dual_auth {
                push_group(&[DetailTarget::AuthMethod]);
            }
            let shows_readonly_url = matches!(
                endpoint_mode,
                "multi_endpoint" | "managed_oauth" | "cloudflare_template"
            ) && !(is_cloudflare && !use_oauth);
            if shows_readonly_url && has_stale_override {
                push_group(&[DetailTarget::ResetUrl]);
            }
            if use_oauth {
                push_group(&[DetailTarget::OAuthAction]);
                if self.oauth_prompt_id.is_some() {
                    push_group(&[
                        DetailTarget::OAuthPromptInput,
                        DetailTarget::OAuthPromptSubmit,
                    ]);
                }
            } else {
                if is_cloudflare {
                    push_group(&[DetailTarget::AccountIdInput]);
                    if is_cf_gateway {
                        push_group(&[DetailTarget::GatewayIdInput]);
                    }
                    if has_stale_override {
                        push_group(&[DetailTarget::ResetUrl]);
                    }
                }
                if endpoint_mode == "single" {
                    let mut url_row = vec![DetailTarget::BaseUrlInput];
                    if url_differs_from_default {
                        url_row.push(DetailTarget::ResetUrl);
                    }
                    if url_differs_from_effective && cur_key_empty {
                        url_row.push(DetailTarget::SaveUrl);
                    }
                    push_group(&url_row);
                }
                let mut key_row = vec![DetailTarget::ApiKeyInput];
                if has_saved_api_key && self.editing_key {
                    key_row.push(DetailTarget::CancelEditKey);
                }
                key_row.push(DetailTarget::TestApiKey);
                key_row.push(DetailTarget::SaveApiKey);
                push_group(&key_row);
            }
            push_group(&[DetailTarget::ModelSearchBtn, DetailTarget::ModelRefreshBtn]);
            if self.search_visible {
                push_group(&[DetailTarget::ModelSearchInput]);
            }
            for m in &catalog_models {
                push_group(&[DetailTarget::Model(format!("{}/{}", m.provider, m.id))]);
            }
            if can_remove {
                push_group(&[DetailTarget::RemoveCredentials]);
            }
            drop(push_group);
            let first_model_stop_idx = detail_stops
                .iter()
                .position(|(_, t)| matches!(t, DetailTarget::Model(_)))
                .unwrap_or(detail_stops.len());

            let detail_clamped_idx = if let Some(ref target) = self.detail_selected_target {
                detail_stops
                    .iter()
                    .position(|(_, t)| t == target)
                    .unwrap_or_else(|| {
                        self.detail_selected_idx
                            .min(detail_stops.len().saturating_sub(1))
                    })
            } else {
                self.detail_selected_idx
                    .min(detail_stops.len().saturating_sub(1))
            };
            self.detail_selected_idx = detail_clamped_idx;
            let detail_spec_for_target = |idx: usize, target: &DetailTarget| -> KbdDynamicSpec {
                match target {
                    DetailTarget::Back => {
                        KbdDynamicSpec::control("back-btn", KbdRailPlacement::BottomCenter)
                    }
                    DetailTarget::AuthMethod => KbdDynamicSpec::hairline_row("detail-auth-method"),
                    DetailTarget::AccountIdInput => KbdDynamicSpec::hairline_row("detail-acc-row"),
                    DetailTarget::GatewayIdInput => KbdDynamicSpec::hairline_row("detail-gw-row"),
                    DetailTarget::BaseUrlInput => KbdDynamicSpec::hairline_row("detail-url-row"),
                    DetailTarget::ResetUrl => {
                        KbdDynamicSpec::control("detail-reset-url", KbdRailPlacement::LeftOutside)
                    }
                    DetailTarget::SaveUrl => {
                        KbdDynamicSpec::control("detail-save-url", KbdRailPlacement::LeftOutside)
                            .with_tone(KbdTone::Accent)
                    }
                    DetailTarget::ApiKeyInput => KbdDynamicSpec::hairline_row("detail-key-row"),
                    DetailTarget::CancelEditKey => {
                        KbdDynamicSpec::control("detail-cancel-key", KbdRailPlacement::LeftOutside)
                    }
                    DetailTarget::TestApiKey => {
                        KbdDynamicSpec::control("detail-test-key", KbdRailPlacement::LeftOutside)
                    }
                    DetailTarget::SaveApiKey => {
                        KbdDynamicSpec::control("detail-save-key", KbdRailPlacement::LeftOutside)
                            .with_tone(KbdTone::Accent)
                    }
                    DetailTarget::OAuthAction => {
                        KbdDynamicSpec::control("detail-oauth-btn", KbdRailPlacement::LeftOutside)
                            .with_tone(KbdTone::Accent)
                    }
                    DetailTarget::OAuthPromptInput => {
                        KbdDynamicSpec::hairline_row("detail-oauth-prompt-row")
                    }
                    DetailTarget::OAuthPromptSubmit => KbdDynamicSpec::control(
                        "detail-oauth-prompt-submit",
                        KbdRailPlacement::LeftOutside,
                    )
                    .with_tone(KbdTone::Accent),
                    DetailTarget::ModelSearchBtn => {
                        KbdDynamicSpec::control("detail-hdr-search", KbdRailPlacement::BottomCenter)
                    }
                    DetailTarget::ModelRefreshBtn => KbdDynamicSpec::control(
                        "detail-hdr-refresh",
                        KbdRailPlacement::BottomCenter,
                    ),
                    DetailTarget::ModelSearchInput => {
                        KbdDynamicSpec::hairline_row("detail-search-row")
                    }
                    DetailTarget::Model(_) => {
                        let model_row_idx = idx.saturating_sub(first_model_stop_idx);
                        KbdDynamicSpec::hairline_row(format!("detail-row-{model_row_idx}"))
                    }
                    DetailTarget::RemoveCredentials => {
                        KbdDynamicSpec::control("rm-trigger", KbdRailPlacement::LeftOutside)
                            .with_tone(KbdTone::Danger)
                    }
                }
            };
            let detail_list_focused = self.detail_list_focus.is_focused(window);
            let detail_kbd = self.detail_kbd_active;
            let active_detail_spec = if !detail_kbd {
                None
            } else if self.back_btn_focus.is_focused(window) {
                Some(KbdDynamicSpec::control(
                    "back-btn",
                    KbdRailPlacement::BottomCenter,
                ))
            } else if self.test_key_btn_focus.is_focused(window) {
                Some(KbdDynamicSpec::control(
                    "detail-test-key",
                    KbdRailPlacement::LeftOutside,
                ))
            } else if self.save_key_btn_focus.is_focused(window) {
                Some(
                    KbdDynamicSpec::control("detail-save-key", KbdRailPlacement::LeftOutside)
                        .with_tone(KbdTone::Accent),
                )
            } else if self.save_url_btn_focus.is_focused(window) {
                Some(
                    KbdDynamicSpec::control("detail-save-url", KbdRailPlacement::LeftOutside)
                        .with_tone(KbdTone::Accent),
                )
            } else if self.reset_url_btn_focus.is_focused(window) {
                Some(KbdDynamicSpec::control(
                    "detail-reset-url",
                    KbdRailPlacement::LeftOutside,
                ))
            } else if self.oauth_btn_focus.is_focused(window) {
                Some(
                    KbdDynamicSpec::control("detail-oauth-btn", KbdRailPlacement::LeftOutside)
                        .with_tone(KbdTone::Accent),
                )
            } else if self.hdr_search_btn_focus.is_focused(window) {
                Some(KbdDynamicSpec::control(
                    "detail-hdr-search",
                    KbdRailPlacement::BottomCenter,
                ))
            } else if self.hdr_refresh_btn_focus.is_focused(window) {
                Some(KbdDynamicSpec::control(
                    "detail-hdr-refresh",
                    KbdRailPlacement::BottomCenter,
                ))
            } else if self.remove_trigger_focus.is_focused(window) && !self.confirm_remove {
                Some(
                    KbdDynamicSpec::control("rm-trigger", KbdRailPlacement::LeftOutside)
                        .with_tone(KbdTone::Danger),
                )
            } else if detail_list_focused && !detail_stops.is_empty() {
                Some(detail_spec_for_target(
                    detail_clamped_idx,
                    &detail_stops[detail_clamped_idx].1,
                ))
            } else {
                None
            };

            let url_focused = self
                .base_url_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window);
            let acc_focused = self
                .account_id_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window);
            let gw_focused = self
                .gateway_id_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window);
            let key_focused = self
                .api_key_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window);

            let mut model_rows = div().w_full().flex().flex_col();
            if catalog_models.is_empty() {
                model_rows = model_rows.child(
                    apply_scale(div(), scale::UI)
                        .py(space::LG)
                        .text_color(palette.text_muted)
                        .child("暂无匹配的可用模型"),
                );
            } else {
                for (row_idx, m) in catalog_models.iter().enumerate() {
                    let full_id = format!("{}/{}", m.provider, m.id);
                    let is_enabled = is_configured && enabled_set.contains(&full_id);
                    let fid_row = full_id.clone();
                    let fid_chk = full_id.clone();
                    let row_id = SharedString::from(format!("provider-model-row-{}", m.id));
                    let chk_id = SharedString::from(format!("provider-model-chk-{}", m.id));
                    let tr_row = self.detail_tracker.clone();
                    let row_track_key = SharedString::from(format!("detail-row-{row_idx}"));
                    let display_name = if m.name.trim().is_empty() {
                        m.id.clone()
                    } else {
                        m.name.clone()
                    };
                    let ctx_spec = format!(
                        "{} 上下文",
                        format_token_window(m.context_window.unwrap_or(128_000))
                    );
                    let chk_mark = motion::animated_checkbox_mark(
                        format!("prov-chk-{full_id}"),
                        is_enabled,
                        px(11.0),
                        palette.text_on_accent,
                        window,
                        cx,
                    );
                    let (chk_bg, chk_border) = motion::animated_checkbox_colors(
                        format!("prov-chk-box-{full_id}"),
                        is_enabled,
                        false,
                        &palette,
                        window,
                        cx,
                    );
                    let (row_hovered, row_hover_state) = motion::hairline_hover_state(
                        format!("provider-model-{full_id}"),
                        window,
                        cx,
                    );
                    let row_border = if detail_kbd {
                        palette.border_subtle
                    } else {
                        motion::hairline_hover_color(
                            format!("provider-model-{full_id}"),
                            is_configured && row_hovered,
                            palette.border_subtle,
                            palette.accent_solid,
                            window,
                            cx,
                        )
                    };
                    model_rows = model_rows.child(
                        div()
                            .id(row_id)
                            .w_full()
                            .h(px(52.0))
                            .border_b_1()
                            .border_color(row_border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(space::MD)
                            .active(move |s| {
                                if is_configured {
                                    s.border_color(palette.accent_hover)
                                } else {
                                    s
                                }
                            })
                            .on_hover(move |&is_hovered, _, cx| {
                                motion::PointerFlag::set(&row_hover_state, is_hovered, cx);
                            })
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.detail_kbd_active = false;
                                this.detail_selected_idx = first_model_stop_idx + row_idx;
                                this.detail_selected_target =
                                    Some(DetailTarget::Model(fid_row.clone()));
                                this.detail_list_focus.focus(w, cx);
                                if is_configured {
                                    this.toggle_builtin_model_enabled(fid_row.clone(), cx);
                                }
                            }))
                            .on_prepaint(move |bounds, _, _| {
                                tr_row.set(row_track_key.clone(), bounds)
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(space::MD)
                                    .child(
                                        div()
                                            .id(chk_id.clone())
                                            .test_support()
                                            .a11y_checkbox(
                                                chk_id,
                                                SharedString::from(format!(
                                                    "启用模型：{display_name}"
                                                )),
                                                is_enabled,
                                            )
                                            .w(px(16.0))
                                            .h(px(16.0))
                                            .rounded(radius::CONTROL)
                                            .border_1()
                                            .opacity(if is_configured { 1.0 } else { 0.45 })
                                            .border_color(chk_border)
                                            .bg(chk_bg)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .flex_shrink_0()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.detail_kbd_active = false;
                                                if is_configured {
                                                    this.toggle_builtin_model_enabled(
                                                        fid_chk.clone(),
                                                        cx,
                                                    );
                                                }
                                                cx.stop_propagation();
                                            }))
                                            .children(chk_mark),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(space::MD)
                                            .child(
                                                apply_scale(div(), scale::BODY)
                                                    .truncate()
                                                    .text_color(if is_enabled {
                                                        palette.text_primary
                                                    } else {
                                                        palette.text_secondary
                                                    })
                                                    .child(SharedString::from(display_name)),
                                            )
                                            .child(
                                                apply_scale(div(), scale::CAPTION)
                                                    .pt(px(2.0))
                                                    .truncate()
                                                    .text_color(palette.text_muted)
                                                    .child(SharedString::from(m.id.clone())),
                                            ),
                                    ),
                            )
                            .child(
                                apply_scale(div(), scale::CAPTION)
                                    .flex_shrink_0()
                                    .text_color(palette.text_muted)
                                    .child(SharedString::from(ctx_spec)),
                            ),
                    );
                }
            }

            let tr_test_key = self.detail_tracker.clone();
            let tr_save = self.detail_tracker.clone();
            let tr_hdr_search = self.detail_tracker.clone();
            let tr_hdr_refresh = self.detail_tracker.clone();
            let has_detail_models = !catalog_models.is_empty();

            return div()
                .id("settings-providers-tab")
                .test_support()
                .a11y_region("settings-providers-tab", "提供商设置")
                .w_full()
                .relative()
                .left(slide_dx)
                .opacity(slide_opacity)
                .track_focus(&self.detail_list_focus)
                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                    if this.detail_kbd_active
                        && pointer_moved_past_threshold(&mut this.detail_last_pointer, ev.position)
                    {
                        this.detail_kbd_active = false;
                        cx.notify();
                    }
                }))
                .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, w, cx| {
                    if ev.keystroke.key.as_str() == "tab"
                        && !ev.keystroke.modifiers.control
                        && !ev.keystroke.modifiers.alt
                        && !ev.keystroke.modifiers.platform
                    {
                        this.detail_kbd_active = true;
                        this.detail_last_pointer = Some(w.mouse_position());
                        cx.notify();
                    }
                }))
                .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, w, cx| {
                    if !this.detail_list_focus.is_focused(w)
                        || ev.keystroke.modifiers != gpui::Modifiers::default()
                    {
                        return;
                    }
                    let key = ev.keystroke.key.as_str();
                    if !ev.is_held && key == "backspace" {
                        cx.stop_propagation();
                        this.return_to_provider_list(true, w, cx);
                        return;
                    }
                    if detail_stops.is_empty() {
                        if key == "up" {
                            this.detail_kbd_active = false;
                            cx.stop_propagation();
                            cx.emit(ProvidersTabEvent::ReturnToTabBar);
                            cx.notify();
                        }
                        return;
                    }
                    let cur = this
                        .detail_selected_target
                        .as_ref()
                        .and_then(|target| detail_stops.iter().position(|(_, t)| t == target))
                        .unwrap_or_else(|| this.detail_selected_idx.min(detail_stops.len() - 1));
                    let (cur_group, ref cur_target) = detail_stops[cur];

                    let move_to = |this: &mut Self,
                                   next: usize,
                                   w: &mut Window,
                                   cx: &mut Context<Self>| {
                        let target = detail_stops[next].1.clone();
                        let scroll_key = match &target {
                            DetailTarget::Back => "back-btn".to_owned(),
                            DetailTarget::AuthMethod => "detail-auth-method".to_owned(),
                            DetailTarget::AccountIdInput => "detail-acc-row".to_owned(),
                            DetailTarget::GatewayIdInput => "detail-gw-row".to_owned(),
                            DetailTarget::BaseUrlInput => "detail-url-row".to_owned(),
                            DetailTarget::ResetUrl => "detail-reset-url".to_owned(),
                            DetailTarget::SaveUrl => "detail-save-url".to_owned(),
                            DetailTarget::ApiKeyInput => "detail-key-row".to_owned(),
                            DetailTarget::CancelEditKey => "detail-cancel-key".to_owned(),
                            DetailTarget::TestApiKey => "detail-test-key".to_owned(),
                            DetailTarget::SaveApiKey => "detail-save-key".to_owned(),
                            DetailTarget::OAuthAction => "detail-oauth-btn".to_owned(),
                            DetailTarget::OAuthPromptInput => "detail-oauth-prompt-row".to_owned(),
                            DetailTarget::OAuthPromptSubmit => {
                                "detail-oauth-prompt-submit".to_owned()
                            }
                            DetailTarget::ModelSearchBtn => "detail-hdr-search".to_owned(),
                            DetailTarget::ModelRefreshBtn => "detail-hdr-refresh".to_owned(),
                            DetailTarget::ModelSearchInput => "detail-search-row".to_owned(),
                            DetailTarget::Model(_) => {
                                format!("detail-row-{}", next.saturating_sub(first_model_stop_idx))
                            }
                            DetailTarget::RemoveCredentials => "rm-trigger".to_owned(),
                        };
                        this.detail_selected_idx = next;
                        this.detail_selected_target = Some(target);
                        this.detail_kbd_active = true;
                        this.detail_last_pointer = Some(w.mouse_position());
                        scroll_dynamic_target_into_view(
                            &this.body_scroll,
                            &this.detail_tracker,
                            scroll_key,
                            16.0,
                            w,
                        );
                        cx.stop_propagation();
                        cx.notify();
                    };

                    match key {
                        "up" => {
                            let prev_group_last = detail_stops[..cur]
                                .iter()
                                .rposition(|(g, _)| *g < cur_group);
                            if let Some(last_in_prev) = prev_group_last {
                                let prev_group = detail_stops[last_in_prev].0;
                                let first_in_prev = detail_stops
                                    .iter()
                                    .position(|(g, _)| *g == prev_group)
                                    .unwrap_or(last_in_prev);
                                move_to(this, first_in_prev, w, cx);
                            } else {
                                this.detail_kbd_active = false;
                                cx.stop_propagation();
                                cx.emit(ProvidersTabEvent::ReturnToTabBar);
                                cx.notify();
                            }
                        }
                        "down" => {
                            if let Some(next_idx) = detail_stops
                                .iter()
                                .enumerate()
                                .skip(cur + 1)
                                .find_map(|(i, (g, _))| (*g > cur_group).then_some(i))
                            {
                                move_to(this, next_idx, w, cx);
                            }
                        }
                        "left" => {
                            if matches!(cur_target, DetailTarget::AuthMethod) && is_dual_auth {
                                if !this.auth_method_oauth {
                                    this.auth_method_oauth = true;
                                    this.key_error = None;
                                    this.detail_kbd_active = true;
                                    this.detail_last_pointer = Some(w.mouse_position());
                                    cx.notify();
                                }
                                cx.stop_propagation();
                            } else if cur > 0 && detail_stops[cur - 1].0 == cur_group {
                                move_to(this, cur - 1, w, cx);
                            }
                        }
                        "right" => {
                            if matches!(cur_target, DetailTarget::AuthMethod) && is_dual_auth {
                                if this.auth_method_oauth {
                                    this.cancel_builtin_oauth_if_pending(cx);
                                    this.auth_method_oauth = false;
                                    this.key_error = None;
                                    this.detail_kbd_active = true;
                                    this.detail_last_pointer = Some(w.mouse_position());
                                    cx.notify();
                                }
                                cx.stop_propagation();
                            } else if cur + 1 < detail_stops.len()
                                && detail_stops[cur + 1].0 == cur_group
                            {
                                move_to(this, cur + 1, w, cx);
                            }
                        }
                        "home" => {
                            move_to(this, 0, w, cx);
                        }
                        "end" => {
                            move_to(this, detail_stops.len() - 1, w, cx);
                        }
                        "enter" | "space" if !ev.is_held => {
                            let is_enter = key == "enter";
                            cx.stop_propagation();
                            match cur_target {
                                DetailTarget::Back => {
                                    this.return_to_provider_list(true, w, cx);
                                }
                                DetailTarget::AuthMethod if is_dual_auth => {
                                    if this.auth_method_oauth {
                                        this.cancel_builtin_oauth_if_pending(cx);
                                        this.auth_method_oauth = false;
                                    } else {
                                        this.auth_method_oauth = true;
                                    }
                                    this.key_error = None;
                                    this.detail_kbd_active = true;
                                    this.detail_last_pointer = Some(w.mouse_position());
                                    cx.notify();
                                }
                                DetailTarget::AccountIdInput if is_enter => {
                                    this.detail_kbd_active = false;
                                    this.detail_selected_target =
                                        Some(DetailTarget::AccountIdInput);
                                    this.account_id_input.update(cx, |i, cx| i.focus(w, cx));
                                    cx.notify();
                                }
                                DetailTarget::GatewayIdInput if is_enter => {
                                    this.detail_kbd_active = false;
                                    this.detail_selected_target =
                                        Some(DetailTarget::GatewayIdInput);
                                    this.gateway_id_input.update(cx, |i, cx| i.focus(w, cx));
                                    cx.notify();
                                }
                                DetailTarget::BaseUrlInput if is_enter => {
                                    this.detail_kbd_active = false;
                                    this.detail_selected_target = Some(DetailTarget::BaseUrlInput);
                                    this.base_url_input.update(cx, |i, cx| i.focus(w, cx));
                                    cx.notify();
                                }
                                DetailTarget::ResetUrl => {
                                    this.save_builtin_endpoint(true, w, cx);
                                }
                                DetailTarget::SaveUrl => {
                                    this.save_builtin_endpoint(false, w, cx);
                                }
                                DetailTarget::ApiKeyInput if is_enter => {
                                    this.editing_key = true;
                                    this.detail_kbd_active = false;
                                    this.detail_selected_target = Some(DetailTarget::ApiKeyInput);
                                    this.api_key_input.update(cx, |i, cx| i.focus(w, cx));
                                    cx.notify();
                                }
                                DetailTarget::CancelEditKey => {
                                    this.editing_key = false;
                                    this.clear_key(w, cx);
                                    this.key_error = None;
                                    this.detail_selected_target = Some(DetailTarget::ApiKeyInput);
                                    this.detail_kbd_active = true;
                                    this.detail_last_pointer = Some(w.mouse_position());
                                    cx.notify();
                                }
                                DetailTarget::TestApiKey => {
                                    this.test_builtin_connection(w, cx);
                                }
                                DetailTarget::SaveApiKey => {
                                    if has_saved_api_key && !this.editing_key {
                                        this.editing_key = true;
                                        this.detail_kbd_active = false;
                                        this.detail_selected_target =
                                            Some(DetailTarget::ApiKeyInput);
                                        this.api_key_input.update(cx, |i, cx| i.focus(w, cx));
                                        cx.notify();
                                    } else {
                                        this.save_builtin_api_key(w, cx);
                                    }
                                }
                                DetailTarget::OAuthAction => {
                                    this.start_builtin_oauth(w, cx);
                                }
                                DetailTarget::OAuthPromptInput if is_enter => {
                                    this.detail_kbd_active = false;
                                    this.detail_selected_target =
                                        Some(DetailTarget::OAuthPromptInput);
                                    this.oauth_prompt_input.update(cx, |i, cx| i.focus(w, cx));
                                    cx.notify();
                                }
                                DetailTarget::OAuthPromptSubmit => {
                                    this.submit_builtin_oauth_prompt(w, cx);
                                }
                                DetailTarget::ModelSearchBtn => {
                                    this.search_visible = !this.search_visible;
                                    if this.search_visible {
                                        this.detail_kbd_active = false;
                                        this.detail_selected_target =
                                            Some(DetailTarget::ModelSearchInput);
                                        this.search_input.update(cx, |i, cx| i.focus(w, cx));
                                    } else {
                                        this.search_input
                                            .update(cx, |i, cx| i.set_value("", w, cx));
                                        this.detail_kbd_active = true;
                                        this.detail_last_pointer = Some(w.mouse_position());
                                    }
                                    cx.notify();
                                }
                                DetailTarget::ModelRefreshBtn => {
                                    this.trigger_refresh_models(cx);
                                }
                                DetailTarget::ModelSearchInput if is_enter => {
                                    this.detail_kbd_active = false;
                                    this.detail_selected_target =
                                        Some(DetailTarget::ModelSearchInput);
                                    this.search_input.update(cx, |i, cx| i.focus(w, cx));
                                    cx.notify();
                                }
                                DetailTarget::Model(fid) if is_configured => {
                                    this.detail_kbd_active = true;
                                    this.detail_last_pointer = Some(w.mouse_position());
                                    this.toggle_builtin_model_enabled(fid.clone(), cx);
                                }
                                DetailTarget::RemoveCredentials if can_remove => {
                                    this.open_remove_confirm(w, cx);
                                }
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }))
                .flex()
                .flex_col()
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(space::MD)
                        .child(self.render_back_bar(
                            Some(self.detail_tracker.clone()),
                            detail_kbd,
                            &palette,
                            window,
                            cx,
                        ))
                        .child(
                            div()
                                .flex()
                                .items_end()
                                .gap(space::MD)
                                .child(
                                    apply_scale(div(), scale::TITLE)
                                        .text_color(palette.text_primary)
                                        .child(SharedString::from(prov_name)),
                                )
                                .children(is_configured.then(|| {
                                    div()
                                        .pb(px(3.0))
                                        .flex()
                                        .items_center()
                                        .gap(space::TIGHT)
                                        .child(
                                            div()
                                                .w(px(6.0))
                                                .h(px(6.0))
                                                .rounded(radius::FULL)
                                                .bg(palette.status_success),
                                        )
                                        .child(
                                            apply_scale(div(), scale::CAPTION)
                                                .text_color(palette.text_secondary)
                                                .child(cjk_inline_label("已连接")),
                                        )
                                })),
                        ),
                )
                // 24px gap -> frameless 52px hairline rows (no `连接与凭据` heading)
                .child({
                    let tr_auth = self.detail_tracker.clone();
                    let tr_acc = self.detail_tracker.clone();
                    let tr_gw = self.detail_tracker.clone();
                    let tr_url = self.detail_tracker.clone();
                    let tr_key = self.detail_tracker.clone();
                    let tr_oauth = self.detail_tracker.clone();
                    let tr_oauth_prompt = self.detail_tracker.clone();
                    let tr_oauth_submit = self.detail_tracker.clone();
                    let tr_save_url = self.detail_tracker.clone();
                    let tr_reset_url = self.detail_tracker.clone();
                    let oauth_focused = self.oauth_btn_focus.is_focused(window);
                    let cur_acc = self.account_id_input.read(cx).value().trim().to_owned();
                    let cur_gw = self.gateway_id_input.read(cx).value().trim().to_owned();
                    let cf_preview = if is_cf_gateway {
                        let a = if cur_acc.is_empty() {
                            "{accountId}"
                        } else {
                            cur_acc.as_str()
                        };
                        let g = if cur_gw.is_empty() {
                            "{gatewayId}"
                        } else {
                            cur_gw.as_str()
                        };
                        format!("gateway.ai.cloudflare.com/v1/{a}/{g}/*")
                    } else {
                        let a = if cur_acc.is_empty() {
                            "{accountId}"
                        } else {
                            cur_acc.as_str()
                        };
                        format!("api.cloudflare.com/client/v4/accounts/{a}/ai/v1")
                    };
                    let readonly_url_text: SharedString = configured_base_url
                        .clone()
                        .or_else(|| {
                            if is_cloudflare {
                                Some(cf_preview)
                            } else {
                                endpoint_summary.clone()
                            }
                        })
                        .unwrap_or_else(|| "官方默认".to_owned())
                        .into();

                    div()
                        .mt(px(24.0))
                        .w_full()
                        .flex()
                        .flex_col()
                        .children(is_dual_auth.then(|| {
                            let oauth_sel = self.auth_method_oauth;
                            div()
                                .w_full()
                                .h(px(52.0))
                                .border_b_1()
                                .border_color(palette.border_subtle)
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(space::LG)
                                .on_prepaint(move |bounds, _, _| {
                                    tr_auth.set("detail-auth-method", bounds)
                                })
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .w(px(184.0))
                                        .flex_shrink_0()
                                        .text_color(palette.text_secondary)
                                        .child(cjk_inline_label("登录方式")),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(space::XS)
                                        .child(
                                            apply_scale(div(), scale::UI)
                                                .id("providers-method-oauth-chip")
                                                .test_support()
                                                .a11y_toggle_button(
                                                    "providers-method-oauth-chip",
                                                    "账号授权",
                                                    oauth_sel,
                                                )
                                                .h(height::COMPACT)
                                                .px(px(10.0))
                                                .rounded(radius::CONTROL)
                                                .border_1()
                                                .border_color(if oauth_sel {
                                                    palette.border_subtle
                                                } else {
                                                    gpui_kit::transparent_black()
                                                })
                                                .bg(if oauth_sel {
                                                    palette.bg_surface
                                                } else {
                                                    gpui_kit::transparent_black()
                                                })
                                                .text_color(if oauth_sel {
                                                    palette.text_primary
                                                } else {
                                                    palette.text_secondary
                                                })
                                                .flex()
                                                .items_center()
                                                .hover(move |s| {
                                                    if oauth_sel {
                                                        s
                                                    } else {
                                                        s.bg(palette.bg_item_hover)
                                                            .text_color(palette.text_primary)
                                                    }
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.auth_method_oauth = true;
                                                    this.key_error = None;
                                                    cx.notify();
                                                }))
                                                .child(cjk_inline_label("账号授权")),
                                        )
                                        .child(
                                            apply_scale(div(), scale::UI)
                                                .id("providers-method-apikey-chip")
                                                .test_support()
                                                .a11y_toggle_button(
                                                    "providers-method-apikey-chip",
                                                    "API Key",
                                                    !oauth_sel,
                                                )
                                                .h(height::COMPACT)
                                                .px(px(10.0))
                                                .rounded(radius::CONTROL)
                                                .border_1()
                                                .border_color(if !oauth_sel {
                                                    palette.border_subtle
                                                } else {
                                                    gpui_kit::transparent_black()
                                                })
                                                .bg(if !oauth_sel {
                                                    palette.bg_surface
                                                } else {
                                                    gpui_kit::transparent_black()
                                                })
                                                .text_color(if !oauth_sel {
                                                    palette.text_primary
                                                } else {
                                                    palette.text_secondary
                                                })
                                                .flex()
                                                .items_center()
                                                .hover(move |s| {
                                                    if !oauth_sel {
                                                        s
                                                    } else {
                                                        s.bg(palette.bg_item_hover)
                                                            .text_color(palette.text_primary)
                                                    }
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.cancel_builtin_oauth_if_pending(cx);
                                                    this.auth_method_oauth = false;
                                                    this.key_error = None;
                                                    cx.notify();
                                                }))
                                                .child("API Key"),
                                        ),
                                )
                        }))
                        .children(
                            (matches!(
                                endpoint_mode,
                                "multi_endpoint" | "managed_oauth" | "cloudflare_template"
                            ) && !(is_cloudflare && !use_oauth))
                                .then(|| {
                                    let tr_rst_ro = tr_reset_url.clone();
                                    div()
                                        .w_full()
                                        .h(px(52.0))
                                        .border_b_1()
                                        .border_color(palette.border_subtle)
                                        .flex()
                                        .items_center()
                                        .gap(space::LG)
                                        .child(
                                            apply_scale(div(), scale::UI)
                                                .w(px(184.0))
                                                .flex_shrink_0()
                                                .text_color(palette.text_secondary)
                                                .child(cjk_inline_label("服务地址")),
                                        )
                                        .child(
                                            apply_scale(div(), scale::UI)
                                                .font_family(mono_family.clone())
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_color(palette.text_secondary)
                                                .child(readonly_url_text.clone()),
                                        )
                                        .children(has_stale_override.then(|| {
                                            apply_scale(div(), scale::UI_MEDIUM)
                                                .id("providers-builtin-reset-url-btn")
                                                .test_support()
                                                .a11y_button(
                                                    "providers-builtin-reset-url-btn",
                                                    "恢复默认",
                                                )
                                                .track_focus(&self.reset_url_btn_focus)
                                                .mr(px(-8.0))
                                                .h(height::COMPACT)
                                                .px(space::SM)
                                                .rounded(radius::CONTROL)
                                                .text_color(palette.text_secondary)
                                                .flex()
                                                .items_center()
                                                .flex_shrink_0()
                                                .hover(|s| {
                                                    s.bg(palette.bg_item_hover)
                                                        .text_color(palette.text_primary)
                                                })
                                                .on_click(cx.listener(|this, _, w, cx| {
                                                    this.save_builtin_endpoint(true, w, cx);
                                                }))
                                                .on_prepaint(move |bounds, _, _| {
                                                    tr_rst_ro.set("detail-reset-url", bounds)
                                                })
                                                .child(cjk_inline_label("恢复默认"))
                                        }))
                                }),
                        )
                        .children(use_oauth.then(|| {
                            let status_label: SharedString =
                                self.oauth_code_hint.clone().unwrap_or_else(|| {
                                    if prov_entry
                                        .and_then(|p| p.auth_type.as_deref())
                                        .is_some_and(|t| t == "oauth")
                                    {
                                        "已授权".into()
                                    } else {
                                        "未授权".into()
                                    }
                                });
                            let action_label = if self.oauth_pending {
                                "授权中…"
                            } else if prov_entry
                                .and_then(|p| p.auth_type.as_deref())
                                .is_some_and(|t| t == "oauth")
                            {
                                "重新授权"
                            } else {
                                "开始授权"
                            };
                            div()
                                .w_full()
                                .h(px(52.0))
                                .border_b_1()
                                .border_color(if self.key_error.is_some() {
                                    palette.status_danger
                                } else if oauth_focused {
                                    palette.accent_solid
                                } else {
                                    palette.border_subtle
                                })
                                .flex()
                                .items_center()
                                .gap(space::LG)
                                .capture_action(cx.listener(
                                    move |this, _: &MoveDown, window, cx| {
                                        if has_detail_models
                                            && this.oauth_btn_focus.is_focused(window)
                                        {
                                            this.detail_selected_idx = first_model_stop_idx;
                                            this.detail_selected_target = None;
                                            this.detail_kbd_active = true;
                                            this.detail_last_pointer =
                                                Some(window.mouse_position());
                                            this.detail_list_focus.focus(window, cx);
                                            scroll_dynamic_target_into_view(
                                                &this.body_scroll,
                                                &this.detail_tracker,
                                                "detail-row-0",
                                                16.0,
                                                window,
                                            );
                                            cx.stop_propagation();
                                            cx.notify();
                                        }
                                    },
                                ))
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .w(px(184.0))
                                        .flex_shrink_0()
                                        .text_color(if oauth_focused {
                                            palette.accent_ink
                                        } else {
                                            palette.text_secondary
                                        })
                                        .child(cjk_inline_label("账号授权")),
                                )
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(if is_configured {
                                            palette.text_primary
                                        } else {
                                            palette.text_muted
                                        })
                                        .child(status_label),
                                )
                                .child(
                                    apply_scale(div(), scale::UI_MEDIUM)
                                        .id("providers-builtin-oauth-btn")
                                        .test_support()
                                        .a11y_button("providers-builtin-oauth-btn", action_label)
                                        .track_focus(&self.oauth_btn_focus)
                                        .mr(px(-8.0))
                                        .h(height::COMPACT)
                                        .px(space::SM)
                                        .rounded(radius::CONTROL)
                                        .text_color(palette.accent_ink)
                                        .flex()
                                        .items_center()
                                        .flex_shrink_0()
                                        .hover(move |s| {
                                            if detail_kbd {
                                                s
                                            } else {
                                                s.bg(palette.bg_item_hover)
                                            }
                                        })
                                        .active(|s| s.bg(palette.bg_active_press))
                                        .on_click(cx.listener(
                                            |this, ev: &gpui::ClickEvent, w, cx| {
                                                let from_kbd =
                                                    matches!(ev, gpui::ClickEvent::Keyboard(_));
                                                this.detail_kbd_active = from_kbd;
                                                this.detail_last_pointer =
                                                    from_kbd.then(|| w.mouse_position());
                                                this.start_builtin_oauth(w, cx);
                                            },
                                        ))
                                        .on_prepaint(move |bounds, _, _| {
                                            tr_oauth.set("detail-oauth-btn", bounds)
                                        })
                                        .child(cjk_inline_label(action_label)),
                                )
                        }))
                        .children((use_oauth && self.oauth_prompt_id.is_some()).then(|| {
                            div()
                                .w_full()
                                .h(px(52.0))
                                .border_b_1()
                                .border_color(palette.border_subtle)
                                .flex()
                                .items_center()
                                .gap(space::LG)
                                .on_prepaint(move |bounds, _, _| {
                                    tr_oauth_prompt.set("detail-oauth-prompt-row", bounds)
                                })
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .w(px(184.0))
                                        .flex_shrink_0()
                                        .text_color(palette.text_secondary)
                                        .child(cjk_inline_label("授权码")),
                                )
                                .child(
                                    div().flex_1().min_w_0().child(
                                        Input::new(&self.oauth_prompt_input)
                                            .accessibility_id("providers-oauth-prompt-input")
                                            .aria_label("授权码")
                                            .appearance(false)
                                            .bordered(false)
                                            .focus_bordered(false)
                                            .p_0(),
                                    ),
                                )
                                .child(
                                    apply_scale(div(), scale::UI_MEDIUM)
                                        .id("providers-oauth-prompt-submit-btn")
                                        .test_support()
                                        .a11y_button("providers-oauth-prompt-submit-btn", "提交")
                                        .track_focus(&self.oauth_prompt_submit_focus)
                                        .mr(px(-8.0))
                                        .h(height::COMPACT)
                                        .px(space::SM)
                                        .rounded(radius::CONTROL)
                                        .text_color(palette.accent_ink)
                                        .flex()
                                        .items_center()
                                        .hover(|s| s.bg(palette.bg_item_hover))
                                        .on_click(cx.listener(|this, _, w, cx| {
                                            this.submit_builtin_oauth_prompt(w, cx);
                                        }))
                                        .on_prepaint(move |bounds, _, _| {
                                            tr_oauth_submit
                                                .set("detail-oauth-prompt-submit", bounds)
                                        })
                                        .child(cjk_inline_label("提交")),
                                )
                        }))
                        .children((!use_oauth && is_cloudflare).then(|| {
                            div()
                                .w_full()
                                .h(px(52.0))
                                .border_b_1()
                                .border_color(if acc_focused {
                                    palette.accent_solid
                                } else {
                                    palette.border_subtle
                                })
                                .flex()
                                .items_center()
                                .gap(space::LG)
                                .on_prepaint(move |bounds, _, _| {
                                    tr_acc.set("detail-acc-row", bounds)
                                })
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .w(px(184.0))
                                        .flex_shrink_0()
                                        .text_color(if acc_focused {
                                            palette.accent_ink
                                        } else {
                                            palette.text_secondary
                                        })
                                        .child("Account ID"),
                                )
                                .child(
                                    div().flex_1().min_w_0().child(
                                        Input::new(&self.account_id_input)
                                            .accessibility_id("providers-accountid-input")
                                            .aria_label("Account ID")
                                            .appearance(false)
                                            .bordered(false)
                                            .focus_bordered(false)
                                            .p_0(),
                                    ),
                                )
                        }))
                        .children((!use_oauth && is_cf_gateway).then(|| {
                            div()
                                .w_full()
                                .h(px(52.0))
                                .border_b_1()
                                .border_color(if gw_focused {
                                    palette.accent_solid
                                } else {
                                    palette.border_subtle
                                })
                                .flex()
                                .items_center()
                                .gap(space::LG)
                                .on_prepaint(move |bounds, _, _| tr_gw.set("detail-gw-row", bounds))
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .w(px(184.0))
                                        .flex_shrink_0()
                                        .text_color(if gw_focused {
                                            palette.accent_ink
                                        } else {
                                            palette.text_secondary
                                        })
                                        .child("Gateway ID"),
                                )
                                .child(
                                    div().flex_1().min_w_0().child(
                                        Input::new(&self.gateway_id_input)
                                            .accessibility_id("providers-gatewayid-input")
                                            .aria_label("Gateway ID")
                                            .appearance(false)
                                            .bordered(false)
                                            .focus_bordered(false)
                                            .p_0(),
                                    ),
                                )
                        }))
                        .children((!use_oauth && is_cloudflare).then(|| {
                            let tr_rst_cf = tr_reset_url.clone();
                            div()
                                .w_full()
                                .h(px(52.0))
                                .border_b_1()
                                .border_color(palette.border_subtle)
                                .flex()
                                .items_center()
                                .gap(space::LG)
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .w(px(184.0))
                                        .flex_shrink_0()
                                        .text_color(palette.text_secondary)
                                        .child(cjk_inline_label("服务地址")),
                                )
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .font_family(mono_family.clone())
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(palette.text_secondary)
                                        .child(readonly_url_text.clone()),
                                )
                                .children(has_stale_override.then(|| {
                                    apply_scale(div(), scale::UI_MEDIUM)
                                        .id("providers-builtin-reset-url-btn")
                                        .test_support()
                                        .a11y_button("providers-builtin-reset-url-btn", "恢复默认")
                                        .track_focus(&self.reset_url_btn_focus)
                                        .mr(px(-8.0))
                                        .h(height::COMPACT)
                                        .px(space::SM)
                                        .rounded(radius::CONTROL)
                                        .text_color(palette.text_secondary)
                                        .flex()
                                        .items_center()
                                        .flex_shrink_0()
                                        .hover(|s| {
                                            s.bg(palette.bg_item_hover)
                                                .text_color(palette.text_primary)
                                        })
                                        .on_click(cx.listener(|this, _, w, cx| {
                                            this.save_builtin_endpoint(true, w, cx);
                                        }))
                                        .on_prepaint(move |bounds, _, _| {
                                            tr_rst_cf.set("detail-reset-url", bounds)
                                        })
                                        .child(cjk_inline_label("恢复默认"))
                                }))
                        }))
                        .children((!use_oauth && endpoint_mode == "single").then(|| {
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
                                .gap(space::LG)
                                .on_prepaint(move |bounds, _, _| {
                                    tr_url.set("detail-url-row", bounds)
                                })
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
                                            .accessibility_id("providers-baseurl-input")
                                            .aria_label("服务地址")
                                            .appearance(false)
                                            .bordered(false)
                                            .focus_bordered(false)
                                            .p_0(),
                                    ),
                                )
                                .children(url_differs_from_default.then(|| {
                                    apply_scale(div(), scale::UI_MEDIUM)
                                        .id("providers-builtin-reset-url-btn")
                                        .test_support()
                                        .a11y_button("providers-builtin-reset-url-btn", "恢复默认")
                                        .track_focus(&self.reset_url_btn_focus)
                                        .h(height::COMPACT)
                                        .px(space::SM)
                                        .rounded(radius::CONTROL)
                                        .text_color(palette.text_secondary)
                                        .flex()
                                        .items_center()
                                        .flex_shrink_0()
                                        .hover(|s| {
                                            s.bg(palette.bg_item_hover)
                                                .text_color(palette.text_primary)
                                        })
                                        .on_click(cx.listener(|this, _, w, cx| {
                                            this.save_builtin_endpoint(true, w, cx);
                                        }))
                                        .on_prepaint(move |bounds, _, _| {
                                            tr_reset_url.set("detail-reset-url", bounds)
                                        })
                                        .child(cjk_inline_label("恢复默认"))
                                }))
                                .children((url_differs_from_effective && cur_key_empty).then(
                                    || {
                                        apply_scale(div(), scale::UI_MEDIUM)
                                            .id("providers-builtin-save-url-btn")
                                            .test_support()
                                            .a11y_button(
                                                "providers-builtin-save-url-btn",
                                                "保存地址",
                                            )
                                            .track_focus(&self.save_url_btn_focus)
                                            .mr(px(-8.0))
                                            .h(height::COMPACT)
                                            .px(space::SM)
                                            .rounded(radius::CONTROL)
                                            .text_color(palette.accent_ink)
                                            .flex()
                                            .items_center()
                                            .flex_shrink_0()
                                            .hover(|s| s.bg(palette.bg_item_hover))
                                            .on_click(cx.listener(|this, _, w, cx| {
                                                this.save_builtin_endpoint(false, w, cx);
                                            }))
                                            .on_prepaint(move |bounds, _, _| {
                                                tr_save_url.set("detail-save-url", bounds)
                                            })
                                            .child(cjk_inline_label(if self.endpoint_saving {
                                                "保存中…"
                                            } else {
                                                "保存地址"
                                            }))
                                    },
                                ))
                        }))
                        .children((!use_oauth).then(|| {
                            let has_saved_api_key = is_configured
                                && prov_entry.and_then(|p| p.auth_type.as_deref()) != Some("oauth");
                            let show_key_input = !has_saved_api_key || self.editing_key;
                            let masked_key_text: SharedString = if let Some(masked) =
                                prov_entry.and_then(|p| p.api_key_masked.as_deref())
                            {
                                masked.to_owned().into()
                            } else if is_env_only_cred {
                                "已通过环境变量配置".into()
                            } else {
                                "已配置（••••••••）".into()
                            };
                            let tr_cancel_key = self.detail_tracker.clone();
                            div()
                                .w_full()
                                .h(px(52.0))
                                .border_b_1()
                                .border_color(if self.key_error.is_some() {
                                    palette.status_danger
                                } else if key_focused {
                                    palette.accent_solid
                                } else {
                                    palette.border_subtle
                                })
                                .flex()
                                .items_center()
                                .gap(space::LG)
                                .on_prepaint(move |bounds, _, _| {
                                    tr_key.set("detail-key-row", bounds)
                                })
                                .capture_action(cx.listener(
                                    move |this, _: &MoveDown, window, cx| {
                                        if has_detail_models
                                            && this
                                                .api_key_input
                                                .read(cx)
                                                .focus_handle(cx)
                                                .is_focused(window)
                                            && !crate::sessions::input_is_composing(
                                                &this.api_key_input,
                                                window,
                                                cx,
                                            )
                                        {
                                            this.detail_selected_idx = first_model_stop_idx;
                                            this.detail_selected_target = None;
                                            this.detail_kbd_active = true;
                                            this.detail_last_pointer =
                                                Some(window.mouse_position());
                                            this.detail_list_focus.focus(window, cx);
                                            scroll_dynamic_target_into_view(
                                                &this.body_scroll,
                                                &this.detail_tracker,
                                                "detail-row-0",
                                                16.0,
                                                window,
                                            );
                                            cx.stop_propagation();
                                            cx.notify();
                                        }
                                    },
                                ))
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .w(px(184.0))
                                        .flex_shrink_0()
                                        .text_color(if key_focused {
                                            palette.accent_ink
                                        } else {
                                            palette.text_secondary
                                        })
                                        .child(cjk_inline_label("API 密钥")),
                                )
                                .children((show_key_input && is_env_only_cred).then(|| {
                                    apply_scale(div(), scale::CAPTION)
                                        .flex_shrink_0()
                                        .text_color(palette.text_muted)
                                        .child(cjk_inline_label("环境变量"))
                                }))
                                .child(if show_key_input {
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            Input::new(&self.api_key_input)
                                                .accessibility_id("providers-apikey-input")
                                                .content_type(InputContentType::Password)
                                                .aria_label("服务 API Key")
                                                .appearance(false)
                                                .bordered(false)
                                                .focus_bordered(false)
                                                .p_0()
                                                .mask_toggle(),
                                        )
                                        .into_any_element()
                                } else {
                                    apply_scale(div(), scale::UI)
                                        .id("providers-builtin-masked-key")
                                        .test_support()
                                        .font_family(mono_family.clone())
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(if is_env_only_cred {
                                            palette.text_secondary
                                        } else {
                                            palette.text_primary
                                        })
                                        .on_click(cx.listener(|this, _, w, cx| {
                                            this.editing_key = true;
                                            this.detail_kbd_active = false;
                                            this.api_key_input.update(cx, |i, cx| i.focus(w, cx));
                                            cx.notify();
                                        }))
                                        .child(masked_key_text)
                                        .into_any_element()
                                })
                                .children((has_saved_api_key && self.editing_key).then(|| {
                                    apply_scale(div(), scale::UI)
                                        .id("providers-builtin-cancel-key-btn")
                                        .test_support()
                                        .a11y_button("providers-builtin-cancel-key-btn", "取消")
                                        .h(height::COMPACT)
                                        .px(space::SM)
                                        .rounded(radius::CONTROL)
                                        .text_color(palette.text_secondary)
                                        .flex()
                                        .items_center()
                                        .flex_shrink_0()
                                        .hover(move |s| {
                                            if detail_kbd {
                                                s
                                            } else {
                                                s.bg(palette.bg_item_hover)
                                                    .text_color(palette.text_primary)
                                            }
                                        })
                                        .active(|s| s.bg(palette.bg_active_press))
                                        .on_click(cx.listener(|this, _, w, cx| {
                                            this.editing_key = false;
                                            this.clear_key(w, cx);
                                            this.key_error = None;
                                            cx.notify();
                                        }))
                                        .on_prepaint(move |bounds, _, _| {
                                            tr_cancel_key.set("detail-cancel-key", bounds)
                                        })
                                        .child(cjk_inline_label("取消"))
                                }))
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .id("providers-builtin-test-key-btn")
                                        .test_support()
                                        .a11y_button(
                                            "providers-builtin-test-key-btn",
                                            if self.testing_connection {
                                                "测试中"
                                            } else {
                                                "测试连接"
                                            },
                                        )
                                        .track_focus(&self.test_key_btn_focus)
                                        .h(height::COMPACT)
                                        .px(space::SM)
                                        .rounded(radius::CONTROL)
                                        .text_color(palette.text_secondary)
                                        .flex()
                                        .items_center()
                                        .flex_shrink_0()
                                        .hover(move |s| {
                                            if detail_kbd {
                                                s
                                            } else {
                                                s.bg(palette.bg_item_hover)
                                                    .text_color(palette.text_primary)
                                            }
                                        })
                                        .active(|s| s.bg(palette.bg_active_press))
                                        .on_click(cx.listener(
                                            |this, ev: &gpui::ClickEvent, w, cx| {
                                                let from_kbd =
                                                    matches!(ev, gpui::ClickEvent::Keyboard(_));
                                                this.detail_kbd_active = from_kbd;
                                                this.detail_last_pointer =
                                                    from_kbd.then(|| w.mouse_position());
                                                this.test_builtin_connection(w, cx);
                                            },
                                        ))
                                        .on_prepaint(move |bounds, _, _| {
                                            tr_test_key.set("detail-test-key", bounds)
                                        })
                                        .child(cjk_inline_label(if self.testing_connection {
                                            "测试中…"
                                        } else {
                                            "测试连接"
                                        })),
                                )
                                .child(
                                    apply_scale(div(), scale::UI_MEDIUM)
                                        .id("providers-builtin-save-key-btn")
                                        .test_support()
                                        .a11y_button(
                                            "providers-builtin-save-key-btn",
                                            if !show_key_input {
                                                "更换密钥"
                                            } else if self.saving {
                                                "正在保存"
                                            } else {
                                                "保存密钥"
                                            },
                                        )
                                        .track_focus(&self.save_key_btn_focus)
                                        .mr(px(-8.0))
                                        .h(height::COMPACT)
                                        .px(space::SM)
                                        .rounded(radius::CONTROL)
                                        .text_color(if show_key_input {
                                            palette.accent_ink
                                        } else {
                                            palette.text_primary
                                        })
                                        .flex()
                                        .items_center()
                                        .flex_shrink_0()
                                        .hover(move |s| {
                                            if detail_kbd {
                                                s
                                            } else {
                                                s.bg(palette.bg_item_hover)
                                            }
                                        })
                                        .active(|s| s.bg(palette.bg_active_press))
                                        .on_click(cx.listener(
                                            move |this, ev: &gpui::ClickEvent, w, cx| {
                                                let from_kbd =
                                                    matches!(ev, gpui::ClickEvent::Keyboard(_));
                                                if !show_key_input {
                                                    this.editing_key = true;
                                                    this.detail_kbd_active = false;
                                                    this.detail_selected_target =
                                                        Some(DetailTarget::ApiKeyInput);
                                                    this.api_key_input
                                                        .update(cx, |i, cx| i.focus(w, cx));
                                                    cx.notify();
                                                } else {
                                                    this.detail_kbd_active = from_kbd;
                                                    this.detail_last_pointer =
                                                        from_kbd.then(|| w.mouse_position());
                                                    this.save_builtin_api_key(w, cx);
                                                }
                                            },
                                        ))
                                        .on_prepaint(move |bounds, _, _| {
                                            tr_save.set("detail-save-key", bounds)
                                        })
                                        .child(cjk_inline_label(if !show_key_input {
                                            "更换密钥"
                                        } else if self.saving {
                                            "正在保存…"
                                        } else {
                                            "保存密钥"
                                        })),
                                )
                        }))
                        .children(self.key_error.clone().map(|err| {
                            apply_scale(div(), scale::CAPTION)
                                .id("providers-apikey-error-text")
                                .test_support()
                                .a11y_status("providers-apikey-error-text", err.clone())
                                .mt(space::XS)
                                .text_color(palette.status_danger)
                                .child(err)
                        }))
                })
                // 40px gap -> 可用模型
                .child(
                    div()
                        .mt(px(40.0))
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(space::SM)
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(space::SM)
                                        .child(
                                            apply_scale(div(), scale::BODY_SEMIBOLD)
                                                .text_color(palette.text_primary)
                                                .child("可用模型"),
                                        )
                                        .child(
                                            apply_scale(div(), scale::CAPTION)
                                                .pt(px(2.0))
                                                .text_color(palette.text_muted)
                                                .child(SharedString::from(format!(
                                                    "{enabled_in_provider} / {total_models_count}"
                                                ))),
                                        ),
                                )
                                .child(
                                    div()
                                        .mr(px(-4.0))
                                        .flex()
                                        .items_center()
                                        .gap(space::XS)
                                        .child(
                                            div()
                                                .id("providers-hdr-search-btn")
                                                .test_support()
                                                .a11y_toggle_button(
                                                    "providers-hdr-search-btn",
                                                    "搜索模型",
                                                    self.search_visible,
                                                )
                                                .track_focus(&self.hdr_search_btn_focus)
                                                .w(height::COMPACT)
                                                .h(height::COMPACT)
                                                .rounded(radius::CONTROL)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .hover(move |s| {
                                                    if detail_kbd {
                                                        s
                                                    } else {
                                                        s.bg(palette.bg_item_hover)
                                                    }
                                                })
                                                .active(|s| s.bg(palette.bg_active_press))
                                                .on_click(cx.listener(
                                                    |this, ev: &gpui::ClickEvent, w, cx| {
                                                        let from_kbd = matches!(
                                                            ev,
                                                            gpui::ClickEvent::Keyboard(_)
                                                        );
                                                        this.detail_kbd_active = from_kbd;
                                                        this.detail_last_pointer =
                                                            from_kbd.then(|| w.mouse_position());
                                                        this.search_visible = !this.search_visible;
                                                        if this.search_visible {
                                                            this.search_input
                                                                .update(cx, |i, cx| i.focus(w, cx));
                                                        }
                                                        cx.notify();
                                                    },
                                                ))
                                                .on_prepaint(move |bounds, _, _| {
                                                    tr_hdr_search.set("detail-hdr-search", bounds)
                                                })
                                                .child(
                                                    Icon::new(IconName::Search)
                                                        .size(px(14.0))
                                                        .text_color(palette.text_secondary),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .id("providers-hdr-refresh-btn")
                                                .test_support()
                                                .a11y_button(
                                                    "providers-hdr-refresh-btn",
                                                    "刷新模型目录",
                                                )
                                                .track_focus(&self.hdr_refresh_btn_focus)
                                                .w(height::COMPACT)
                                                .h(height::COMPACT)
                                                .rounded(radius::CONTROL)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .hover(move |s| {
                                                    if detail_kbd {
                                                        s
                                                    } else {
                                                        s.bg(palette.bg_item_hover)
                                                    }
                                                })
                                                .active(|s| s.bg(palette.bg_active_press))
                                                .on_click(cx.listener(
                                                    |this, ev: &gpui::ClickEvent, w, cx| {
                                                        let from_kbd = matches!(
                                                            ev,
                                                            gpui::ClickEvent::Keyboard(_)
                                                        );
                                                        this.detail_kbd_active = from_kbd;
                                                        this.detail_last_pointer =
                                                            from_kbd.then(|| w.mouse_position());
                                                        this.trigger_refresh_models(cx);
                                                    },
                                                ))
                                                .on_prepaint(move |bounds, _, _| {
                                                    tr_hdr_refresh.set("detail-hdr-refresh", bounds)
                                                })
                                                .child(
                                                    Icon::new(IconName::RefreshCw)
                                                        .size(px(14.0))
                                                        .text_color(palette.text_secondary),
                                                ),
                                        ),
                                ),
                        )
                        .children(self.search_visible.then(|| {
                            let search_focused = self
                                .search_input
                                .read(cx)
                                .focus_handle(cx)
                                .is_focused(window);
                            let search_focus_ent = self.search_input.clone();
                            let tr_detail_search = self.detail_tracker.clone();
                            div()
                                .id("providers-builtin-search-box")
                                .w_full()
                                .h(px(40.0))
                                .border_b_1()
                                .border_color(if search_focused {
                                    palette.accent_solid
                                } else {
                                    palette.border_subtle
                                })
                                .flex()
                                .items_center()
                                .gap(space::SM)
                                .on_prepaint(move |bounds, _, _| {
                                    tr_detail_search.set("detail-search-row", bounds)
                                })
                                .capture_action(cx.listener(
                                    move |this, _: &MoveDown, window, cx| {
                                        if has_detail_models
                                            && this
                                                .search_input
                                                .read(cx)
                                                .focus_handle(cx)
                                                .is_focused(window)
                                            && !crate::sessions::input_is_composing(
                                                &this.search_input,
                                                window,
                                                cx,
                                            )
                                        {
                                            this.detail_selected_idx = first_model_stop_idx;
                                            this.detail_selected_target = None;
                                            this.detail_kbd_active = true;
                                            this.detail_last_pointer =
                                                Some(window.mouse_position());
                                            this.detail_list_focus.focus(window, cx);
                                            scroll_dynamic_target_into_view(
                                                &this.body_scroll,
                                                &this.detail_tracker,
                                                "detail-row-0",
                                                16.0,
                                                window,
                                            );
                                            cx.stop_propagation();
                                            cx.notify();
                                        }
                                    },
                                ))
                                .on_click(move |_, w, cx| {
                                    search_focus_ent.focus_handle(cx).focus(w, cx);
                                })
                                .child(
                                    Icon::new(IconName::Search)
                                        .size(px(14.0))
                                        .text_color(palette.text_muted),
                                )
                                .child(
                                    div().flex_1().min_w_0().child(
                                        Input::new(&self.search_input)
                                            .accessibility_id("providers-search-input")
                                            .aria_label("筛选模型")
                                            .appearance(false)
                                            .bordered(false)
                                            .focus_bordered(false)
                                            .p_0(),
                                    ),
                                )
                                .child(
                                    apply_scale(div(), scale::CAPTION)
                                        .text_color(palette.text_muted)
                                        .child(SharedString::from(format!(
                                            "{} / {total_models_count}",
                                            catalog_models.len()
                                        ))),
                                )
                                .child(
                                    div()
                                        .id("providers-builtin-search-close")
                                        .w(px(20.0))
                                        .h(px(20.0))
                                        .rounded(radius::CONTROL)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .hover(|s| s.bg(palette.bg_item_hover))
                                        .on_click(cx.listener(|this, _, w, cx| {
                                            this.search_input
                                                .update(cx, |i, cx| i.set_value("", w, cx));
                                            this.search_visible = false;
                                            cx.notify();
                                            cx.stop_propagation();
                                        }))
                                        .child(
                                            Icon::new(IconName::X)
                                                .size(px(13.0))
                                                .text_color(palette.text_muted),
                                        ),
                                )
                        }))
                        .child(model_rows),
                )
                .children(can_remove.then(|| {
                    div()
                        .mt(px(40.0))
                        .w_full()
                        .child(self.render_remove_credentials_section(
                            Some(self.detail_tracker.clone()),
                            detail_kbd,
                            &palette,
                            kbd_style,
                            window,
                            cx,
                        ))
                }))
                .child(render_gliding_dynamic_indicator(
                    "providers-detail-list",
                    kbd_style,
                    active_detail_spec,
                    self.detail_tracker.clone(),
                    &palette,
                    window,
                    cx,
                ));
        }

        // 4. Configured Providers List (`Q4QFim`) — frameless 64px hairline rows, no repeated H1
        let providers = snap
            .auth_providers
            .as_ref()
            .map(|p| p.as_slice())
            .unwrap_or(&[]);
        let cstoa_requires_login = providers
            .iter()
            .find(|p| p.id == "cstoa")
            .is_some_and(|p| p.requires_login);
        let cstoa_signed_in =
            snap.account.as_ref().is_some_and(|a| a.signed_in) && !cstoa_requires_login;
        let (cstoa_meta, cstoa_warning) =
            format_cstoa_status(snap.account.as_deref(), cstoa_requires_login);
        let cstoa_meta_color = if cstoa_warning {
            palette.status_warning
        } else {
            palette.text_secondary
        };

        let configured_others: Vec<_> = providers
            .iter()
            .filter(|p| p.id != "cstoa" && (p.configured == Some(true) || p.requires_login))
            .collect();
        #[derive(Clone)]
        enum ProviderListTarget {
            AddProvider,
            Cstoa,
            Configured(String),
        }
        // D2: Visual top-to-bottom order: [0: 添加提供商, 1: 计维CSTOA, 2..N: 已配置服务]
        let kbd_targets: Vec<ProviderListTarget> = std::iter::once(ProviderListTarget::AddProvider)
            .chain(std::iter::once(ProviderListTarget::Cstoa))
            .chain(
                configured_others
                    .iter()
                    .map(|p| ProviderListTarget::Configured(p.id.clone())),
            )
            .collect();
        let clamped_idx = self.list_selected_idx.min(kbd_targets.len() - 1);
        let list_focused = self.list_focus.is_focused(window);
        let active_spec =
            (list_focused && self.list_kbd_active && !kbd_targets.is_empty()).then(|| {
                match kbd_targets[clamped_idx] {
                    ProviderListTarget::AddProvider => {
                        KbdDynamicSpec::control("cfg-row-add", KbdRailPlacement::BottomCenter)
                    }
                    _ => KbdDynamicSpec::hairline_row(format!("cfg-row-{clamped_idx}")),
                }
            });
        let kbd_active = self.list_kbd_active;
        let tr_cstoa = self.list_tracker.clone();
        let cstoa_kbd_selected = list_focused && kbd_active && clamped_idx == 1;
        let (cstoa_hovered, cstoa_hover_state) =
            motion::hairline_hover_state("providers-cstoa-row", window, cx);
        let cstoa_t = motion::hairline_hover_progress(
            "providers-cstoa-row",
            cstoa_hovered && !kbd_active,
            window,
            cx,
        );
        let cstoa_border = if kbd_active {
            palette.border_subtle
        } else {
            motion::lerp_hsla(palette.border_subtle, palette.accent_solid, cstoa_t)
        };
        let cstoa_action_fg = if cstoa_kbd_selected {
            palette.text_primary
        } else if kbd_active {
            palette.text_secondary
        } else {
            motion::lerp_hsla(palette.text_secondary, palette.text_primary, cstoa_t)
        };

        let mut rows_list = div().w_full().flex().flex_col().child(
            div()
                .id("providers-cstoa-pinned-card")
                .test_support()
                .w_full()
                .h(px(64.0))
                .border_b_1()
                .border_color(cstoa_border)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::LG)
                .active(|s| s.border_color(palette.accent_hover))
                .on_hover(move |&is_hovered, _, cx| {
                    motion::PointerFlag::set(&cstoa_hover_state, is_hovered, cx);
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.list_kbd_active = false;
                    cx.emit(ProvidersTabEvent::OpenLoginOrAccount {
                        signed_in: cstoa_signed_in,
                    });
                }))
                .on_prepaint(move |bounds, _, _| tr_cstoa.set("cfg-row-1", bounds))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(space::MICRO)
                        .min_w_0()
                        .child(
                            apply_scale(div(), scale::BODY)
                                .text_color(palette.text_primary)
                                .child("计维CSTOA"),
                        )
                        .child(
                            apply_scale(div(), scale::CAPTION)
                                .text_color(cstoa_meta_color)
                                .child(SharedString::from(cstoa_meta)),
                        ),
                )
                .child(
                    div()
                        .id("providers-cstoa-action-btn")
                        .test_support()
                        .a11y_button(
                            "providers-cstoa-action-btn",
                            if cstoa_signed_in {
                                "管理 计维CSTOA 账号"
                            } else {
                                "扫码登录 计维CSTOA"
                            },
                        )
                        .flex()
                        .items_center()
                        .gap(space::XS)
                        .text_color(cstoa_action_fg)
                        .child(apply_scale(div(), scale::UI).child(cjk_inline_label(
                            if cstoa_signed_in {
                                "管理"
                            } else {
                                "扫码登录"
                            },
                        )))
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .size(px(14.0))
                                .text_color(cstoa_action_fg),
                        ),
                ),
        );

        for (idx, prov) in configured_others.iter().enumerate() {
            let pid = prov.id.clone();
            let pid_btn = pid.clone();
            let tr = self.list_tracker.clone();
            let row_slot = idx + 2;
            let track_key = SharedString::from(format!("cfg-row-{row_slot}"));
            let row_kbd_selected = list_focused && kbd_active && clamped_idx == row_slot;
            let (status_label, status_color, action_label) = if prov.requires_login {
                ("凭据已失效", palette.status_warning, "重新登录")
            } else if prov.credential_source.as_deref() == Some("env") && prov.auth_type.is_none() {
                ("环境变量", palette.text_secondary, "管理")
            } else {
                ("已连接", palette.text_secondary, "管理")
            };
            let row_id = SharedString::from(format!("provider-row-{pid}"));
            let manage_id = SharedString::from(format!("provider-manage-btn-{pid_btn}"));
            let (row_hovered, row_hover_state) =
                motion::hairline_hover_state(format!("provider-cfg-{pid}"), window, cx);
            let row_t = motion::hairline_hover_progress(
                format!("provider-cfg-{pid}"),
                row_hovered && !kbd_active,
                window,
                cx,
            );
            let row_border = if kbd_active {
                palette.border_subtle
            } else {
                motion::lerp_hsla(palette.border_subtle, palette.accent_solid, row_t)
            };
            let row_action_fg = if row_kbd_selected {
                palette.text_primary
            } else if kbd_active {
                palette.text_secondary
            } else {
                motion::lerp_hsla(palette.text_secondary, palette.text_primary, row_t)
            };
            rows_list = rows_list.child(
                div()
                    .id(row_id.clone())
                    .test_support()
                    .a11y_listitem(row_id, format!("{}（{status_label}）", prov.name), false)
                    .w_full()
                    .h(px(64.0))
                    .border_b_1()
                    .border_color(row_border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(space::LG)
                    .active(|s| s.border_color(palette.accent_hover))
                    .on_hover(move |&is_hovered, _, cx| {
                        motion::PointerFlag::set(&row_hover_state, is_hovered, cx);
                    })
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.list_kbd_active = false;
                        this.return_focus_idx = row_slot;
                        this.select_provider(pid.clone(), false, w, cx);
                    }))
                    .on_prepaint(move |bounds, _, _| tr.set(track_key.clone(), bounds))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(space::MICRO)
                            .min_w_0()
                            .child(
                                apply_scale(div(), scale::BODY)
                                    .text_color(palette.text_primary)
                                    .child(SharedString::from(prov.name.clone())),
                            )
                            .child(
                                apply_scale(div(), scale::CAPTION)
                                    .text_color(status_color)
                                    .child(status_label),
                            ),
                    )
                    .child(
                        div()
                            .id(manage_id.clone())
                            .test_support()
                            .a11y_button(manage_id, format!("{action_label} {}", prov.name))
                            .flex()
                            .items_center()
                            .gap(space::XS)
                            .text_color(row_action_fg)
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.list_kbd_active = false;
                                this.return_focus_idx = row_slot;
                                this.select_provider(pid_btn.clone(), false, w, cx);
                                cx.stop_propagation();
                            }))
                            .child(
                                apply_scale(div(), scale::UI).child(cjk_inline_label(action_label)),
                            )
                            .child(
                                Icon::new(IconName::ChevronRight)
                                    .size(px(14.0))
                                    .text_color(row_action_fg),
                            ),
                    ),
            );
        }

        div()
            .id("settings-providers-tab")
            .test_support()
            .a11y_region("settings-providers-tab", "提供商设置")
            .relative()
            .left(slide_dx)
            .opacity(slide_opacity)
            .track_focus(&self.list_focus)
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, w, cx| {
                if !this.list_focus.is_focused(w) {
                    return;
                }
                let cur = this.list_selected_idx.min(kbd_targets.len() - 1);
                if ev.keystroke.modifiers == gpui::Modifiers::default()
                    && ev.keystroke.key.as_str() == "up"
                    && cur == 0
                {
                    this.list_kbd_active = false;
                    cx.stop_propagation();
                    cx.emit(ProvidersTabEvent::ReturnToTabBar);
                    cx.notify();
                    return;
                }
                match resolve_menu_nav_key(
                    ev.keystroke.key.as_str(),
                    ev.keystroke.modifiers,
                    ev.is_held,
                    cur,
                    kbd_targets.len(),
                    false,
                ) {
                    KbdMenuStep::Move(next) => {
                        this.list_selected_idx = next;
                        this.list_kbd_active = true;
                        this.list_last_pointer = Some(w.mouse_position());
                        let scroll_key = match kbd_targets.get(next) {
                            Some(ProviderListTarget::AddProvider) => "cfg-row-add".to_owned(),
                            _ => format!("cfg-row-{next}"),
                        };
                        scroll_dynamic_target_into_view(
                            &this.body_scroll,
                            &this.list_tracker,
                            scroll_key,
                            16.0,
                            w,
                        );
                        cx.stop_propagation();
                        cx.notify();
                    }
                    KbdMenuStep::Activate(idx) => {
                        cx.stop_propagation();
                        this.return_focus_idx = idx;
                        match kbd_targets.get(idx) {
                            Some(ProviderListTarget::AddProvider) => {
                                this.open_add_provider_catalog(true, w, cx);
                            }
                            Some(ProviderListTarget::Cstoa) => {
                                cx.emit(ProvidersTabEvent::OpenLoginOrAccount {
                                    signed_in: cstoa_signed_in,
                                });
                            }
                            Some(ProviderListTarget::Configured(pid)) => {
                                this.select_provider(pid.clone(), true, w, cx);
                            }
                            None => {}
                        }
                    }
                    _ => {}
                }
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                if this.list_kbd_active
                    && pointer_moved_past_threshold(&mut this.list_last_pointer, ev.position)
                {
                    this.list_kbd_active = false;
                    cx.notify();
                }
            }))
            .w_full()
            .flex()
            .flex_col()
            .gap(space::SM)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        apply_scale(div(), scale::BODY_SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child("已配置"),
                    )
                    .child({
                        let tr_add = self.list_tracker.clone();
                        apply_scale(div(), scale::UI_MEDIUM)
                            .id("providers-new-custom-btn")
                            .test_support()
                            .a11y_button("providers-new-custom-btn", "添加提供商")
                            .mr(px(-8.0))
                            .h(height::COMPACT)
                            .px(space::SM)
                            .rounded(radius::CONTROL)
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .gap(space::XS)
                            .hover(move |s| {
                                if kbd_active {
                                    s
                                } else {
                                    s.bg(palette.bg_item_hover)
                                }
                            })
                            .active(|s| s.bg(palette.bg_active_press))
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.list_kbd_active = false;
                                this.open_add_provider_catalog(false, w, cx);
                            }))
                            .on_prepaint(move |bounds, _, _| tr_add.set("cfg-row-add", bounds))
                            .child(
                                Icon::new(IconName::Plus)
                                    .size(px(14.0))
                                    .text_color(palette.text_secondary),
                            )
                            .child(cjk_inline_label("添加提供商"))
                    }),
            )
            .child(rows_list)
            .child(render_gliding_dynamic_indicator(
                "providers-configured-list",
                kbd_style,
                active_spec,
                self.list_tracker.clone(),
                &palette,
                window,
                cx,
            ))
    }
}

impl ProvidersTabView {
    pub(super) fn render_remove_credentials_section(
        &self,
        parent_tracker: Option<KbdDynamicBoundsTracker>,
        parent_kbd_active: bool,
        palette: &DesktopPalette,
        kbd_style: cst_client::KeyboardFocusStyleDto,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.remove_confirm_tracker.clear();
        let cancel_focused = self.remove_cancel_focus.is_focused(window);
        let confirm_focused = self.remove_confirm_focus.is_focused(window);
        let confirm_kbd_active = self.confirm_remove
            && self.remove_confirm_kbd_active
            && (cancel_focused || confirm_focused);
        let active_spec = confirm_kbd_active.then(|| {
            if confirm_focused {
                KbdDynamicSpec::control("rm-confirm", KbdRailPlacement::BottomCenter)
                    .with_tone(KbdTone::Danger)
            } else {
                KbdDynamicSpec::control("rm-cancel", KbdRailPlacement::BottomCenter)
            }
        });
        let right_el = if self.confirm_remove {
            let tr_cancel = self.remove_confirm_tracker.clone();
            let tr_confirm = self.remove_confirm_tracker.clone();
            div()
                .relative()
                .flex()
                .items_center()
                .gap(space::SM)
                .flex_shrink_0()
                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, w, cx| {
                    let cur = usize::from(this.remove_confirm_focus.is_focused(w));
                    match resolve_dialog_nav_key(
                        ev.keystroke.key.as_str(),
                        ev.keystroke.modifiers,
                        ev.is_held,
                        cur,
                        2,
                    ) {
                        DialogNavStep::Move(next) => {
                            this.remove_confirm_kbd_active = true;
                            this.remove_confirm_last_pointer = Some(w.mouse_position());
                            if next == 0 {
                                this.remove_cancel_focus.focus(w, cx);
                            } else {
                                this.remove_confirm_focus.focus(w, cx);
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }
                        DialogNavStep::Activate(_) => {
                            // Handled natively via each button's `.on_click(ClickEvent::Keyboard)`
                            // so pressing Enter/Space never double-fires on KeyDown + KeyUp.
                        }
                        DialogNavStep::TabActivated => {
                            this.remove_confirm_kbd_active = true;
                            this.remove_confirm_last_pointer = Some(w.mouse_position());
                            cx.notify();
                        }
                        DialogNavStep::Ignore => {}
                    }
                }))
                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                    if this.remove_confirm_kbd_active
                        && pointer_moved_past_threshold(
                            &mut this.remove_confirm_last_pointer,
                            ev.position,
                        )
                    {
                        this.remove_confirm_kbd_active = false;
                        cx.notify();
                    }
                }))
                .child(
                    apply_scale(div(), scale::UI)
                        .id("providers-remove-cancel-btn")
                        .test_support()
                        .a11y_button("providers-remove-cancel-btn", "取消移除")
                        .track_focus(&self.remove_cancel_focus)
                        .tab_index(0)
                        .h(height::COMPACT)
                        .px(space::SM)
                        .rounded(radius::CONTROL)
                        .text_color(palette.text_secondary)
                        .flex()
                        .items_center()
                        .hover(move |s| {
                            if confirm_kbd_active {
                                s
                            } else {
                                s.bg(palette.bg_item_hover).text_color(palette.text_primary)
                            }
                        })
                        .active(|s| s.bg(palette.bg_active_press))
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.cancel_remove_confirm(w, cx);
                        }))
                        .on_prepaint(move |bounds, _, _| tr_cancel.set("rm-cancel", bounds))
                        .child(cjk_inline_label("取消")),
                )
                .child(
                    apply_scale(div(), scale::UI_MEDIUM)
                        .id("providers-remove-confirm-btn")
                        .test_support()
                        .a11y_button("providers-remove-confirm-btn", "确认移除")
                        .track_focus(&self.remove_confirm_focus)
                        .tab_index(0)
                        .mr(px(-8.0))
                        .h(height::COMPACT)
                        .px(space::SM)
                        .rounded(radius::CONTROL)
                        .text_color(palette.status_danger)
                        .flex()
                        .items_center()
                        .hover(move |s| {
                            if confirm_kbd_active {
                                s
                            } else {
                                s.bg(palette.status_danger_subtle)
                            }
                        })
                        .active(|s| s.bg(palette.status_danger_subtle).opacity(0.85))
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.remove_active_provider_credentials(w, cx);
                        }))
                        .on_prepaint(move |bounds, _, _| tr_confirm.set("rm-confirm", bounds))
                        .child(cjk_inline_label(if self.saving {
                            "移除中…"
                        } else {
                            "确认移除"
                        })),
                )
                .child(render_gliding_dynamic_indicator(
                    "providers-remove-confirm",
                    kbd_style,
                    active_spec,
                    self.remove_confirm_tracker.clone(),
                    palette,
                    window,
                    cx,
                ))
                .into_any_element()
        } else {
            let mut btn = apply_scale(div(), scale::UI)
                .id("providers-remove-cred-btn")
                .test_support()
                .a11y_button("providers-remove-cred-btn", "移除")
                .track_focus(&self.remove_trigger_focus)
                .mr(px(-8.0))
                .h(height::COMPACT)
                .px(space::SM)
                .rounded(radius::CONTROL)
                .text_color(palette.status_danger)
                .flex()
                .items_center()
                .gap(space::TIGHT)
                .flex_shrink_0()
                .hover(move |s| {
                    if parent_kbd_active {
                        s
                    } else {
                        s.bg(palette.status_danger_subtle)
                    }
                })
                .active(|s| s.bg(palette.status_danger_subtle).opacity(0.85))
                .on_click(cx.listener(|this, _, w, cx| {
                    this.open_remove_confirm(w, cx);
                }))
                .child(
                    Icon::new(IconName::Trash)
                        .size(px(14.0))
                        .text_color(palette.status_danger),
                )
                .child(cjk_inline_label("移除"));
            if let Some(tr) = parent_tracker {
                btn = btn.on_prepaint(move |bounds, _, _| tr.set("rm-trigger", bounds));
            }
            btn.into_any_element()
        };

        div()
            .id("providers-remove-credentials-card-gawme")
            .test_support()
            .w_full()
            .h(px(44.0))
            .border_t_1()
            .border_color(palette.border_subtle)
            .flex()
            .items_center()
            .justify_between()
            .gap(space::LG)
            .child(
                apply_scale(div(), scale::CAPTION)
                    .min_w_0()
                    .truncate()
                    .text_color(palette.text_muted)
                    .child("移除后将隐藏该服务下的关联模型"),
            )
            .child(right_el)
    }
}

#[allow(clippy::too_many_arguments)]
fn capability_checkbox<F>(
    id: SharedString,
    label: SharedString,
    checked: bool,
    focus: &FocusHandle,
    track_key: SharedString,
    tracker: KbdDynamicBoundsTracker,
    palette: &DesktopPalette,
    on_click: F,
) -> impl IntoElement
where
    F: Fn(&gpui::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
{
    div()
        .id(id.clone())
        .test_support()
        .a11y_checkbox(id, label, checked)
        .track_focus(focus)
        .w(px(16.0))
        .h(px(16.0))
        .rounded(radius::CONTROL)
        .border_1()
        .border_color(if checked {
            palette.accent_solid
        } else {
            palette.border_strong
        })
        .bg(if checked {
            palette.accent_solid
        } else {
            palette.bg_workspace
        })
        .flex()
        .items_center()
        .justify_center()
        .on_click(on_click)
        .on_prepaint(move |bounds, _, _| tracker.set(track_key.clone(), bounds))
        .children(checked.then(|| {
            Icon::new(IconName::Check)
                .size(px(11.0))
                .text_color(palette.text_on_accent)
        }))
}

#[cfg(test)]
mod tests {
    use cst_client::AccountStatusDto;
    use serde_json::json;

    use super::format_cstoa_status;

    fn account(signed_in: bool, name: Option<&str>, student_id: Option<&str>) -> AccountStatusDto {
        serde_json::from_value(json!({
            "providerId": "cstoa",
            "signedIn": signed_in,
            "profile": {
                "supported": true,
                "name": name,
                "studentId": student_id
            }
        }))
        .unwrap()
    }

    #[test]
    fn cstoa_status_omits_placeholder_dashes_and_redundant_ready_copy() {
        let missing = account(true, None, None);
        let (text, warn) = format_cstoa_status(Some(&missing), false);
        assert_eq!(text, "账号授权 · 已登录");
        assert!(!warn);
        assert!(!text.contains("--"));
        assert!(!text.contains("已就绪"));

        let dash_only = account(true, Some("--"), Some("  "));
        assert_eq!(
            format_cstoa_status(Some(&dash_only), false),
            ("账号授权 · 已登录".to_owned(), false)
        );

        let full = account(true, Some("张同学"), Some("20260888"));
        assert_eq!(
            format_cstoa_status(Some(&full), false),
            ("张同学（20260888） · 已登录".to_owned(), false)
        );

        let name_only = account(true, Some("张同学"), None);
        assert_eq!(
            format_cstoa_status(Some(&name_only), false),
            ("张同学 · 已登录".to_owned(), false)
        );

        let sid_only = account(true, None, Some("20260888"));
        assert_eq!(
            format_cstoa_status(Some(&sid_only), false),
            ("20260888 · 已登录".to_owned(), false)
        );

        let expired = account(true, Some("张同学"), Some("20260888"));
        assert_eq!(
            format_cstoa_status(Some(&expired), true),
            ("凭据已失效，请重新登录".to_owned(), true)
        );

        let signed_out = account(false, None, None);
        assert_eq!(
            format_cstoa_status(Some(&signed_out), false),
            ("账号授权 · 未登录".to_owned(), true)
        );
    }
}
