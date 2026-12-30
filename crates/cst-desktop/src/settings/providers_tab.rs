mod builtin_auth;
mod catalog;
mod configured;
mod custom_form;
mod detail;
mod detail_api_view;
mod detail_auth_view;
mod detail_models;
mod editor;
mod focus;
mod init;
mod model_scope;
mod navigation;
#[cfg(test)]
mod tests;
mod view;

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
    DesktopPalette, DesktopThemeGlobal, apply_scale, cjk_inline_label, height, icon, layout,
    motion, radius, scale, space,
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
                .size(icon::XS)
                .text_color(palette.text_on_accent)
        }))
}

struct ProvidersFrame<'a> {
    snap: &'a cst_client::ClientSnapshot,
    palette: DesktopPalette,
    mono_family: SharedString,
    kbd_style: cst_client::KeyboardFocusStyleDto,
    slide_opacity: f32,
    slide_dx: Pixels,
}

struct CredentialDetail<'a> {
    palette: DesktopPalette,
    mono_family: &'a SharedString,
    detail_kbd: bool,
    prov_entry: Option<&'a cst_client::ProviderStatusDto>,
    is_dual_auth: bool,
    is_configured: bool,
    is_cloudflare: bool,
    is_cf_gateway: bool,
    has_stale_override: bool,
    use_oauth: bool,
    endpoint_mode: &'a str,
    configured_base_url: &'a Option<String>,
    endpoint_summary: &'a Option<String>,
    has_detail_models: bool,
    first_model_stop_idx: usize,
    acc_focused: bool,
    gw_focused: bool,
    url_focused: bool,
    key_focused: bool,
    cur_key_empty: bool,
    url_differs_from_default: bool,
    url_differs_from_effective: bool,
    is_env_only_cred: bool,
}

#[derive(Clone, Copy)]
struct DetailKeyState {
    first_model_stop_idx: usize,
    is_dual_auth: bool,
    is_configured: bool,
    can_remove: bool,
    has_saved_api_key: bool,
}

#[derive(Clone, Copy)]
struct DetailModelsFrame<'a> {
    catalog_models: &'a [cst_client::ModelChoiceDto],
    is_configured: bool,
    enabled_set: &'a HashSet<String>,
    palette: DesktopPalette,
    detail_kbd: bool,
    total_models_count: usize,
    enabled_in_provider: usize,
    first_model_stop_idx: usize,
}

type ProvidersTabRoot = gpui_kit::base::ObservedElement<gpui::Stateful<gpui::Div>>;
