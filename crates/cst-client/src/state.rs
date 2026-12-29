use std::collections::BTreeMap;
use std::sync::Arc;

use cst_os::{LaunchReceipt, UpdateReport};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::session_store::SessionViewSnapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ChannelModeDto {
    #[default]
    #[serde(rename = "app_active")]
    AppActive,
    #[serde(rename = "web_active")]
    WebActive,
}

impl ChannelModeDto {
    pub fn is_web_active(self) -> bool {
        matches!(self, Self::WebActive)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeModeDto {
    #[default]
    Light,
    Dark,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum KeyboardFocusStyleDto {
    #[default]
    Brackets,
    Rail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DefaultViewDto {
    #[default]
    Gui,
    Tui,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannelDto {
    #[default]
    Stable,
    Beta,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopSettingsDto {
    #[serde(default)]
    pub theme: ThemeModeDto,
    #[serde(default)]
    pub keyboard_focus_style: KeyboardFocusStyleDto,
    #[serde(default)]
    pub default_view: DefaultViewDto,
    #[serde(default)]
    pub update_channel: UpdateChannelDto,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_x: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_y: Option<i32>,
    #[serde(default)]
    pub window_maximized: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<Value>,
}

impl Default for DesktopSettingsDto {
    fn default() -> Self {
        Self {
            theme: ThemeModeDto::Light,
            keyboard_focus_style: KeyboardFocusStyleDto::Brackets,
            default_view: DefaultViewDto::Gui,
            update_channel: UpdateChannelDto::Stable,
            sidebar_collapsed: false,
            display_hint: None,
            window_width: None,
            window_height: None,
            window_x: None,
            window_y: None,
            window_maximized: false,
            terminal: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopSettingsPatchDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<ThemeModeDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keyboard_focus_style: Option<KeyboardFocusStyleDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_view: Option<DefaultViewDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_channel: Option<UpdateChannelDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidebar_collapsed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_hint: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_width: Option<Option<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_height: Option<Option<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_x: Option<Option<i32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_y: Option<Option<i32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_maximized: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal: Option<Option<Value>>,
}

pub const MIN_TUI_FONT_SIZE: u16 = 12;
pub const MAX_TUI_FONT_SIZE: u16 = 24;
pub const DEFAULT_TUI_FONT_SIZE: u16 = 16;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TuiSettingsDto {
    #[serde(default = "default_tui_theme")]
    pub theme: ThemeModeDto,
    #[serde(default = "default_tui_font_size")]
    pub font_size: u16,
}

fn default_tui_theme() -> ThemeModeDto {
    ThemeModeDto::System
}

fn default_tui_font_size() -> u16 {
    DEFAULT_TUI_FONT_SIZE
}

impl Default for TuiSettingsDto {
    fn default() -> Self {
        Self {
            theme: ThemeModeDto::System,
            font_size: DEFAULT_TUI_FONT_SIZE,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TuiSettingsPatchDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<ThemeModeDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub running: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelChoiceDto {
    pub provider: String,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub provider_name: Option<String>,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub credential_ready: bool,
    #[serde(default = "default_true")]
    pub catalog_present: bool,
    #[serde(default)]
    pub input: Vec<String>,
    #[serde(default)]
    pub thinking_levels: Vec<String>,
    #[serde(default)]
    pub thinking_level: Option<String>,
    #[serde(default)]
    pub context_window: Option<u64>,
    #[serde(default)]
    pub max_tokens: Option<u64>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelScopeMatchDto {
    pub id: String,
    pub pattern: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelScopeRuleDto {
    pub pattern: String,
    pub matches: Vec<ModelScopeMatchDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelsSnapshot {
    #[serde(default)]
    pub models: Vec<ModelChoiceDto>,
    #[serde(default)]
    pub catalog: Vec<ModelChoiceDto>,
    #[serde(default)]
    pub enabled: Option<Vec<String>>,
    #[serde(default)]
    pub unavailable_enabled: Vec<String>,
    #[serde(default)]
    pub scope_rules: Option<Vec<ModelScopeRuleDto>>,
    #[serde(default)]
    pub selected: Option<ModelChoiceDto>,
    #[serde(default)]
    pub default_model: Option<ModelChoiceDto>,
    #[serde(default)]
    pub thinking_levels: Vec<String>,
    #[serde(default)]
    pub context_usage: Option<Value>,
    #[serde(default)]
    pub usage: Option<Value>,
}

impl ModelsSnapshot {
    pub fn any_model_configured(&self) -> bool {
        self.catalog.iter().any(|m| m.credential_ready)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatusDto {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub supports_api_key: bool,
    #[serde(default)]
    pub supports_oauth: bool,
    #[serde(rename = "type", default)]
    pub auth_type: Option<String>,
    #[serde(default)]
    pub credential_source: Option<String>,
    #[serde(default)]
    pub requires_login: bool,
    #[serde(default)]
    pub configured: Option<bool>,
    #[serde(default)]
    pub custom: Option<bool>,
    #[serde(default)]
    pub endpoint_mode: Option<String>,
    #[serde(default)]
    pub default_base_url: Option<String>,
    #[serde(default)]
    pub configured_base_url: Option<String>,
    #[serde(default)]
    pub endpoint_summary: Option<String>,
    #[serde(default)]
    pub cloudflare_account_id: Option<String>,
    #[serde(default)]
    pub cloudflare_gateway_id: Option<String>,
    #[serde(default)]
    pub api_key_masked: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountProfileDto {
    #[serde(default)]
    pub supported: bool,
    #[serde(default)]
    pub student_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatusDto {
    pub provider_id: String,
    #[serde(default)]
    pub signed_in: bool,
    #[serde(default)]
    pub requires_login: bool,
    pub profile: AccountProfileDto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum UpdatePhaseDto {
    #[default]
    Unavailable,
    Idle,
    Checking,
    Current,
    Available,
    Preparing,
    Ready,
    Launching,
    ExitRequired,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatusDto {
    pub phase: UpdatePhaseDto,
    #[serde(default)]
    pub channel: UpdateChannelDto,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub archive_bytes: Option<u64>,
    #[serde(default)]
    pub downloaded_bytes: Option<u64>,
    #[serde(default)]
    pub release_notes: Option<String>,
    #[serde(default)]
    pub operation_id: Option<String>,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub error_kind: Option<String>,
    #[serde(default)]
    pub launch: Option<LaunchReceipt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStateDto {
    pub current_version: String,
    pub status: UpdateStatusDto,
    #[serde(default)]
    pub last_report: Option<UpdateReport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppHealthDto {
    pub connected: bool,
    pub stopping: bool,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub process_created: Option<u64>,
    #[serde(default)]
    pub kit_root: Option<String>,
    #[serde(default)]
    pub data_dir: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub elevated: Option<bool>,
    #[serde(default)]
    pub runbook_exec_available: Option<bool>,
    #[serde(default)]
    pub active_shells: usize,
    #[serde(default)]
    pub pwsh_capabilities: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PwshShellLaunchDto {
    pub pid: u32,
    pub active_shells: usize,
    pub elevated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PwshShellCloseAllDto {
    pub closed: usize,
    pub active_shells: usize,
}

#[test]
fn pwsh_shell_actions_require_complete_receipts() {
    assert!(serde_json::from_str::<PwshShellLaunchDto>(r#"{"pid":7}"#).is_err());
    assert!(serde_json::from_str::<PwshShellCloseAllDto>("{}").is_err());
    let opened: PwshShellLaunchDto =
        serde_json::from_str(r#"{"pid":7,"activeShells":1,"elevated":false}"#).unwrap();
    assert_eq!(opened.active_shells, 1);
    assert!(!opened.elevated);
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleSessionDto {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub pending_inbox_count: usize,
    #[serde(default)]
    pub active_runbook_runs: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleReportDto {
    #[serde(default)]
    pub stopping: bool,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub active_exports: usize,
    #[serde(default)]
    pub active_runbook_runs: usize,
    #[serde(default)]
    pub active_shells: usize,
    #[serde(default)]
    pub sessions: Vec<LifecycleSessionDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunbookExecutionDto {
    pub run_id: String,
    pub runbook_id: String,
    pub version: u64,
    pub step_index: usize,
    #[serde(default)]
    pub entry_id: Option<String>,
    #[serde(default)]
    pub tool_call_id: Option<String>,
    #[serde(default)]
    pub shell: String,
    #[serde(default)]
    pub command: String,
    pub status: String,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub finished_at: String,
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub full_output_path: Option<String>,
    #[serde(default)]
    pub error_summary: Option<String>,
    #[serde(default)]
    pub status_note: Option<String>,
}

impl RunbookExecutionDto {
    pub fn matches_card(
        &self,
        entry_id: &str,
        call_id: &str,
        plan_id: Option<&str>,
        version: Option<u64>,
    ) -> bool {
        plan_id == Some(self.runbook_id.as_str())
            && version == Some(self.version)
            && self.entry_id.as_deref().is_none_or(|id| id == entry_id)
            && self.tool_call_id.as_deref().is_none_or(|id| id == call_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct UiHintsDto {
    #[serde(default)]
    pub missing_key_prompted_at_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingKeyClaimDto {
    pub claimed: bool,
    #[serde(default)]
    pub missing_key_prompted_at_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebOpenDto {
    pub url: String,
    pub mode: ChannelModeDto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentExportFileDto {
    pub name: String,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentExportSummary {
    pub id: String,
    pub session_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub captured_at: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub options: Value,
    #[serde(default)]
    pub files: Vec<RecentExportFileDto>,
}

impl RecentExportSummary {
    pub fn format(&self) -> &str {
        self.options
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("html")
    }

    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.bytes).sum()
    }

    pub fn page_count(&self) -> usize {
        self.files.len()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionProbeResultDto {
    pub ok: bool,
    #[serde(default)]
    pub latency_ms: u64,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchSsrfDto {
    #[serde(default)]
    pub allow_ranges: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExaSettingsDto {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub has_api_key: bool,
    #[serde(default)]
    pub api_key_tail: Option<String>,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub deep_search_enabled: bool,
    #[serde(default)]
    pub deep_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeepSeekSearchSettingsDto {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub has_api_key: bool,
    #[serde(default)]
    pub api_key_tail: Option<String>,
    #[serde(default)]
    pub reuse_model_api_key: bool,
    #[serde(default)]
    pub resolved_model_api_key: bool,
    #[serde(default)]
    pub base_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchProvidersDto {
    #[serde(default)]
    pub exa: ExaSettingsDto,
    #[serde(default)]
    pub deepseek: DeepSeekSearchSettingsDto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchSettingsDto {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub provider_order: Vec<String>,
    #[serde(default)]
    pub default_provider: String,
    #[serde(default = "default_deep_timeout_ms")]
    pub deep_timeout_ms: u64,
    #[serde(default)]
    pub ssrf: WebSearchSsrfDto,
    #[serde(default)]
    pub providers: WebSearchProvidersDto,
}

fn default_deep_timeout_ms() -> u64 {
    60_000
}

fn default_codemode_enabled() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodemodeSettingsDto {
    #[serde(default = "default_codemode_enabled")]
    pub enabled: bool,
}

impl Default for CodemodeSettingsDto {
    fn default() -> Self {
        Self { enabled: true }
    }
}

impl Default for WebSearchSettingsDto {
    fn default() -> Self {
        Self {
            enabled: true,
            provider_order: vec!["exa".to_owned(), "deepseek".to_owned()],
            default_provider: "exa".to_owned(),
            deep_timeout_ms: 60_000,
            ssrf: WebSearchSsrfDto {
                allow_ranges: vec!["198.18.0.0/15".to_owned()],
            },
            providers: WebSearchProvidersDto {
                exa: ExaSettingsDto {
                    enabled: true,
                    has_api_key: false,
                    api_key_tail: None,
                    base_url: "https://api.exa.ai".to_owned(),
                    deep_search_enabled: false,
                    deep_type: "deep".to_owned(),
                },
                deepseek: DeepSeekSearchSettingsDto {
                    enabled: true,
                    has_api_key: false,
                    api_key_tail: None,
                    reuse_model_api_key: true,
                    resolved_model_api_key: false,
                    base_url: "https://api.deepseek.com".to_owned(),
                },
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VoiceTriggerModeDto {
    #[default]
    Toggle,
    Hold,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum VoicePolishModelDto {
    #[default]
    Auto,
    Explicit {
        provider: String,
        model_id: String,
    },
}

impl Serialize for VoicePolishModelDto {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::Auto => serializer.serialize_str("auto"),
            Self::Explicit { provider, model_id } => serde_json::json!({
                "provider": provider,
                "modelId": model_id,
            })
            .serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for VoicePolishModelDto {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        if value
            .as_str()
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("auto"))
        {
            return Ok(Self::Auto);
        }
        if let Some(obj) = value.as_object()
            && let (Some(provider), Some(model_id)) = (
                obj.get("provider").and_then(Value::as_str).map(str::trim),
                obj.get("modelId").and_then(Value::as_str).map(str::trim),
            )
            && !provider.is_empty()
            && !model_id.is_empty()
        {
            return Ok(Self::Explicit {
                provider: provider.to_owned(),
                model_id: model_id.to_owned(),
            });
        }
        Ok(Self::Auto)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoicePolishModelOptionDto {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub provider_name: String,
    #[serde(default)]
    pub supports_non_thinking: bool,
    #[serde(default)]
    pub is_cstoa_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceSettingsDto {
    #[serde(default = "default_voice_true")]
    pub enabled: bool,
    #[serde(default)]
    pub desktop_microphone_id: String,
    #[serde(default)]
    pub web_microphone_id: String,
    #[serde(default = "default_voice_hotkey")]
    pub hotkey: String,
    #[serde(default)]
    pub trigger_mode: VoiceTriggerModeDto,
    #[serde(default = "default_voice_true")]
    pub ai_polish: bool,
    #[serde(default)]
    pub polish_model: VoicePolishModelDto,
}

impl VoiceSettingsDto {
    pub fn effective_desktop_microphone_id(&self) -> &str {
        self.desktop_microphone_id.trim()
    }
}

fn default_voice_true() -> bool {
    true
}

fn default_voice_hotkey() -> String {
    "RAlt".to_owned()
}

impl Default for VoiceSettingsDto {
    fn default() -> Self {
        Self {
            enabled: true,
            desktop_microphone_id: String::new(),
            web_microphone_id: String::new(),
            hotkey: "RAlt".to_owned(),
            trigger_mode: VoiceTriggerModeDto::Toggle,
            ai_polish: true,
            polish_model: VoicePolishModelDto::Auto,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VoicePackageStateDto {
    #[default]
    Uninstalled,
    Checking,
    Downloading,
    Verifying,
    Ready,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoicePackageStatusDto {
    #[serde(default)]
    pub state: VoicePackageStateDto,
    #[serde(default)]
    pub installed: bool,
    #[serde(default)]
    pub installed_version: Option<String>,
    #[serde(default)]
    pub available_version: Option<String>,
    #[serde(default)]
    pub update_available: bool,
    #[serde(default)]
    pub model_name: Option<String>,
    #[serde(default)]
    pub installed_bytes: Option<u64>,
    #[serde(default)]
    pub archive_bytes: Option<u64>,
    #[serde(default)]
    pub downloaded_bytes: Option<u64>,
    #[serde(default)]
    pub operation_id: Option<String>,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub error_kind: Option<String>,
    #[serde(default)]
    pub worker_running: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceTranscribeResultDto {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub raw_text: String,
    #[serde(default)]
    pub speech_detected: bool,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub decode_ms: u64,
    #[serde(default)]
    pub segments: Vec<String>,
    #[serde(default)]
    pub speculative_polished: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoicePolishRequestDto {
    pub raw_text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op_id: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoicePolishResponseDto {
    #[serde(default)]
    pub polished: bool,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub polish_ms: u64,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub speculative_hit: bool,
    #[serde(default)]
    pub fallback_reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoicePolishTestResponseDto {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub latency_ms: u64,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub provider_name: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub model_name: Option<String>,
    #[serde(default)]
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStreamStartDto {
    #[serde(default)]
    pub stream_id: String,
    #[serde(default)]
    pub streaming: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStreamChunkDto {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub raw_text: String,
    #[serde(default)]
    pub is_final: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoNamingModelRefDto {
    pub provider: String,
    pub model_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoNamingEffectiveModelDto {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub provider_name: String,
    #[serde(default)]
    pub available: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoNamingSettingsDto {
    #[serde(default)]
    pub model: Option<AutoNamingModelRefDto>,
    #[serde(default)]
    pub following_default: bool,
    #[serde(default)]
    pub effective_model: AutoNamingEffectiveModelDto,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetSessionTitleResultDto {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub retried: bool,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TitleGenerationFailedEventDto {
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub automatic: bool,
}

/// Immutable, `Arc`-shared client state snapshot published by the background Tokio reducer.
#[derive(Debug, Clone)]
pub struct ClientSnapshot {
    pub revision: u64,
    pub web_search_revision: u64,
    pub capture_settings_revision: u64,
    pub voice_settings_revision: u64,
    pub auto_naming_settings_revision: u64,
    pub title_failure_revision: u64,
    pub voice_package_revision: u64,
    pub voice_package_status: Option<Arc<VoicePackageStatusDto>>,
    pub capture_revision: u64,
    pub connected: bool,
    pub reconnecting: bool,
    pub channel_mode: ChannelModeDto,
    pub channel_mode_revision: u64,
    pub version: String,
    pub elevated: Option<bool>,
    pub commands: Arc<Vec<String>>,
    pub sessions: Arc<Vec<SessionSummary>>,
    pub loaded_sessions: Arc<BTreeMap<String, Arc<SessionViewSnapshot>>>,
    pub models: Option<Arc<ModelsSnapshot>>,
    pub auth_providers: Option<Arc<Vec<ProviderStatusDto>>>,
    pub account: Option<Arc<AccountStatusDto>>,
    pub desktop_settings: DesktopSettingsDto,
    pub desktop_settings_corrupt: bool,
    pub(crate) tui_settings_op_revision: u64,
    pub tui_settings: TuiSettingsDto,
    pub tui_settings_corrupt: bool,
    pub update_state: Option<Arc<UpdateStateDto>>,
    pub last_oauth_event: Option<Arc<Value>>,
    /// Bounded FIFO queue `(seq, event)` of recent capture SSE events so rapid consecutive
    /// dual-Ctrl shots never overwrite each other before the UI loop wakes (`P1-16`).
    pub capture_events: Arc<Vec<(u64, Arc<Value>)>>,
    pub last_capture_event: Option<Arc<Value>>,
    /// Bounded FIFO queue of background `title_generation_failed` SSE notifications.
    pub title_generation_failures: Arc<Vec<TitleGenerationFailedEventDto>>,
}

impl Default for ClientSnapshot {
    fn default() -> Self {
        Self {
            revision: 0,
            web_search_revision: 0,
            capture_settings_revision: 0,
            voice_settings_revision: 0,
            auto_naming_settings_revision: 0,
            title_failure_revision: 0,
            voice_package_revision: 0,
            voice_package_status: None,
            capture_revision: 0,
            connected: false,
            reconnecting: false,
            channel_mode: ChannelModeDto::AppActive,
            channel_mode_revision: 0,
            version: String::new(),
            elevated: None,
            commands: Arc::new(Vec::new()),
            sessions: Arc::new(Vec::new()),
            loaded_sessions: Arc::new(BTreeMap::new()),
            models: None,
            auth_providers: None,
            account: None,
            desktop_settings: DesktopSettingsDto::default(),
            desktop_settings_corrupt: false,
            tui_settings_op_revision: 0,
            tui_settings: TuiSettingsDto::default(),
            tui_settings_corrupt: false,
            update_state: None,
            last_oauth_event: None,
            capture_events: Arc::new(Vec::new()),
            last_capture_event: None,
            title_generation_failures: Arc::new(Vec::new()),
        }
    }
}
