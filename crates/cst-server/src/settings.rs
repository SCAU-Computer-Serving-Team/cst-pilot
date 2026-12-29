use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex as AsyncMutex;

use crate::locks::{StorageError, atomic_write_json};
pub(crate) use cst_kit::update::service::UpdateChannel;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Light,
    Dark,
    System,
}

impl ThemeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::System => "system",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            "system" => Some(Self::System),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesktopViewMode {
    #[default]
    Gui,
    Tui,
}

impl DesktopViewMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gui => "gui",
            Self::Tui => "tui",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "gui" => Some(Self::Gui),
            "tui" => Some(Self::Tui),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyboardFocusStyle {
    #[default]
    Brackets,
    Rail,
}

impl KeyboardFocusStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Brackets => "brackets",
            Self::Rail => "rail",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "brackets" => Some(Self::Brackets),
            "rail" => Some(Self::Rail),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSettingsData {
    pub theme: ThemeMode,
    #[serde(default)]
    pub keyboard_focus_style: KeyboardFocusStyle,
    #[serde(default)]
    pub empty_model_scope: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopSettingsData {
    #[serde(default)]
    pub theme: ThemeMode,
    #[serde(default)]
    pub keyboard_focus_style: KeyboardFocusStyle,
    #[serde(default)]
    pub default_view: DesktopViewMode,
    #[serde(default)]
    pub update_channel: UpdateChannel,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_x: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_y: Option<i32>,
    #[serde(default)]
    pub window_maximized: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal: Option<serde_json::Map<String, Value>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DesktopSettingsPatch {
    pub theme: Option<ThemeMode>,
    pub keyboard_focus_style: Option<KeyboardFocusStyle>,
    pub default_view: Option<DesktopViewMode>,
    pub update_channel: Option<UpdateChannel>,
    pub sidebar_collapsed: Option<bool>,
    pub display_hint: Option<String>,
    pub window_width: Option<u32>,
    pub window_height: Option<u32>,
    pub window_x: Option<i32>,
    pub window_y: Option<i32>,
    pub window_maximized: Option<bool>,
    pub terminal: Option<serde_json::Map<String, Value>>,
}

pub(crate) const MIN_TUI_FONT_SIZE: u16 = 12;
pub(crate) const MAX_TUI_FONT_SIZE: u16 = 24;
pub(crate) const DEFAULT_TUI_FONT_SIZE: u16 = 16;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TuiSettingsData {
    #[serde(default = "default_tui_theme")]
    pub theme: ThemeMode,
    #[serde(default = "default_tui_font_size")]
    pub font_size: u16,
}

fn default_tui_theme() -> ThemeMode {
    ThemeMode::System
}

fn default_tui_font_size() -> u16 {
    DEFAULT_TUI_FONT_SIZE
}

impl Default for TuiSettingsData {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            font_size: DEFAULT_TUI_FONT_SIZE,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TuiSettingsPatch {
    pub theme: Option<ThemeMode>,
    pub font_size: Option<u16>,
}

#[derive(Debug, Clone)]
pub enum SettingsError {
    InvalidInput(String),
    ConfigurationUnavailable(String),
    Storage(StorageError),
}

impl SettingsError {
    pub fn status_code(&self) -> u16 {
        match self {
            Self::InvalidInput(_) => 400,
            Self::ConfigurationUnavailable(_) => 503,
            Self::Storage(s) => s.status_code(),
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidInput(_) => "invalid_request",
            Self::ConfigurationUnavailable(_) => "configuration_unavailable",
            Self::Storage(s) => s.code(),
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::InvalidInput(m) | Self::ConfigurationUnavailable(m) => m.as_str(),
            Self::Storage(s) => &s.message,
        }
    }
}

impl std::fmt::Display for SettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for SettingsError {}

/// Manages `data/config/web.json` (`theme` and `emptyModelScope`), isolated from TUI and Desktop themes.
#[derive(Clone)]
pub struct WebSettingsStore {
    file: PathBuf,
    serial: Arc<AsyncMutex<()>>,
}

impl WebSettingsStore {
    pub fn new(config_dir: impl AsRef<Path>) -> Self {
        Self {
            file: config_dir.as_ref().join("web.json"),
            serial: Arc::new(AsyncMutex::new(())),
        }
    }

    pub async fn read(&self) -> Result<WebSettingsData, SettingsError> {
        self.read_internal(None).await
    }

    async fn read_internal(
        &self,
        replacement_theme: Option<ThemeMode>,
    ) -> Result<WebSettingsData, SettingsError> {
        let path = self.file.clone();
        tokio::task::spawn_blocking(move || match fs::read(&path) {
            Ok(bytes) => {
                let value: Value = serde_json::from_slice(&bytes).map_err(|_| {
                    SettingsError::ConfigurationUnavailable(
                        "Web外观配置无法读取，请检查 web.json 后重试。".to_owned(),
                    )
                })?;
                let Some(obj) = value.as_object() else {
                    return Err(SettingsError::ConfigurationUnavailable(
                        "Web外观配置无法读取，请检查 web.json 后重试。".to_owned(),
                    ));
                };
                let parsed_theme = obj
                    .get("theme")
                    .and_then(Value::as_str)
                    .and_then(ThemeMode::parse);
                let theme = match (parsed_theme, replacement_theme) {
                    (Some(t), _) => t,
                    (None, Some(rep)) => rep,
                    (None, None) => {
                        return Err(SettingsError::ConfigurationUnavailable(
                            "Web外观配置无法读取，请检查 web.json 后重试。".to_owned(),
                        ));
                    }
                };
                let keyboard_focus_style = obj
                    .get("keyboardFocusStyle")
                    .and_then(Value::as_str)
                    .and_then(KeyboardFocusStyle::parse)
                    .unwrap_or_default();
                let empty_model_scope = obj
                    .get("emptyModelScope")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Ok(WebSettingsData {
                    theme,
                    keyboard_focus_style,
                    empty_model_scope,
                })
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(WebSettingsData {
                theme: replacement_theme.unwrap_or(ThemeMode::Light),
                keyboard_focus_style: KeyboardFocusStyle::default(),
                empty_model_scope: false,
            }),
            Err(err) => Err(SettingsError::Storage(StorageError::from_io(
                &err,
                "读取 Web 设置",
            ))),
        })
        .await
        .map_err(|_| {
            SettingsError::ConfigurationUnavailable("读取 Web 设置任务异常结束".to_owned())
        })?
    }

    pub async fn save_theme(&self, theme: ThemeMode) -> Result<WebSettingsData, SettingsError> {
        self.save_preferences(Some(theme), None).await
    }

    pub async fn save_preferences(
        &self,
        theme: Option<ThemeMode>,
        keyboard_focus_style: Option<KeyboardFocusStyle>,
    ) -> Result<WebSettingsData, SettingsError> {
        let _guard = self.serial.lock().await;
        let mut current = self.read_internal(theme).await?;
        if let Some(t) = theme {
            current.theme = t;
        }
        if let Some(style) = keyboard_focus_style {
            current.keyboard_focus_style = style;
        }
        atomic_write_json(&self.file, &current, "保存 Web 设置")
            .await
            .map_err(SettingsError::Storage)?;
        Ok(current)
    }

    pub async fn save_empty_model_scope(
        &self,
        empty_model_scope: bool,
    ) -> Result<WebSettingsData, SettingsError> {
        let _guard = self.serial.lock().await;
        let mut current = self.read_internal(None).await?;
        current.empty_model_scope = empty_model_scope;
        atomic_write_json(&self.file, &current, "保存 Web 设置")
            .await
            .map_err(SettingsError::Storage)?;
        Ok(current)
    }
}

/// Manages `data/config/desktop.json` (`theme`, `defaultView`, sidebar state, and window geometry),
/// isolated from Web (`web-settings.json`) and TUI (`tui.json`).
/// Preserves unknown top-level keys and unmodified unrecognized enum values on disk.
#[derive(Clone)]
pub struct DesktopSettingsStore {
    file: PathBuf,
    serial: Arc<AsyncMutex<()>>,
}

fn decode_desktop_map(map: &serde_json::Map<String, Value>) -> DesktopSettingsData {
    let theme = map
        .get("theme")
        .and_then(Value::as_str)
        .and_then(ThemeMode::parse)
        .unwrap_or_default();
    let keyboard_focus_style = map
        .get("keyboardFocusStyle")
        .and_then(Value::as_str)
        .and_then(KeyboardFocusStyle::parse)
        .unwrap_or_default();
    let default_view = map
        .get("defaultView")
        .and_then(Value::as_str)
        .and_then(DesktopViewMode::parse)
        .unwrap_or_default();
    let update_channel = map
        .get("updateChannel")
        .and_then(Value::as_str)
        .and_then(UpdateChannel::parse)
        .unwrap_or_default();
    let sidebar_collapsed = map
        .get("sidebarCollapsed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let display_hint = map
        .get("displayHint")
        .and_then(Value::as_str)
        .filter(|s| is_valid_display_hint(s))
        .map(str::to_owned);
    let window_width = map
        .get("windowWidth")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|w| (320..=16384).contains(w));
    let window_height = map
        .get("windowHeight")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|h| (240..=16384).contains(h));
    let window_x = map
        .get("windowX")
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())
        .filter(|x| (-32768..=32768).contains(x));
    let window_y = map
        .get("windowY")
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())
        .filter(|y| (-32768..=32768).contains(y));
    let window_maximized = map
        .get("windowMaximized")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let terminal = map.get("terminal").and_then(Value::as_object).cloned();

    DesktopSettingsData {
        theme,
        keyboard_focus_style,
        default_view,
        update_channel,
        sidebar_collapsed,
        display_hint,
        window_width,
        window_height,
        window_x,
        window_y,
        window_maximized,
        terminal,
    }
}

fn is_valid_display_hint(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl DesktopSettingsStore {
    pub fn new(agent_dir: impl AsRef<Path>) -> Self {
        Self {
            file: agent_dir.as_ref().join("desktop.json"),
            serial: Arc::new(AsyncMutex::new(())),
        }
    }

    async fn read_raw_map(&self) -> Result<Option<serde_json::Map<String, Value>>, SettingsError> {
        let path = self.file.clone();
        tokio::task::spawn_blocking(move || match fs::read(&path) {
            Ok(bytes) => {
                let value: Value = serde_json::from_slice(&bytes).map_err(|_| {
                    SettingsError::ConfigurationUnavailable(
                        "桌面端外观配置无法读取，请检查 desktop.json 后重试。".to_owned(),
                    )
                })?;
                let Some(obj) = value.as_object() else {
                    return Err(SettingsError::ConfigurationUnavailable(
                        "桌面端外观配置无法读取，请检查 desktop.json 后重试。".to_owned(),
                    ));
                };
                Ok(Some(obj.clone()))
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(SettingsError::Storage(StorageError::from_io(
                &err,
                "读取桌面端设置",
            ))),
        })
        .await
        .map_err(|_| {
            SettingsError::ConfigurationUnavailable("读取桌面端设置任务异常结束".to_owned())
        })?
    }

    pub async fn read(&self) -> Result<DesktopSettingsData, SettingsError> {
        match self.read_raw_map().await? {
            Some(map) => Ok(decode_desktop_map(&map)),
            None => Ok(DesktopSettingsData::default()),
        }
    }

    pub async fn patch(
        &self,
        patch: DesktopSettingsPatch,
    ) -> Result<DesktopSettingsData, SettingsError> {
        if patch
            .window_width
            .is_some_and(|w| !(320..=16384).contains(&w))
            || patch
                .window_height
                .is_some_and(|h| !(240..=16384).contains(&h))
            || patch
                .window_x
                .is_some_and(|x| !(-32768..=32768).contains(&x))
            || patch
                .window_y
                .is_some_and(|y| !(-32768..=32768).contains(&y))
        {
            return Err(SettingsError::InvalidInput("请求的窗口尺寸无效".to_owned()));
        }
        if patch
            .display_hint
            .as_deref()
            .is_some_and(|hint| !is_valid_display_hint(hint))
        {
            return Err(SettingsError::InvalidInput(
                "请求的显示器标识提示无效".to_owned(),
            ));
        }

        let _guard = self.serial.lock().await;
        let mut map = match self.read_raw_map().await? {
            Some(existing) => existing,
            None => {
                let mut init = serde_json::Map::new();
                init.insert(
                    "theme".to_owned(),
                    Value::String(ThemeMode::Light.as_str().to_owned()),
                );
                init.insert(
                    "defaultView".to_owned(),
                    Value::String(DesktopViewMode::Gui.as_str().to_owned()),
                );
                init.insert("sidebarCollapsed".to_owned(), Value::Bool(false));
                init.insert("windowMaximized".to_owned(), Value::Bool(false));
                init
            }
        };

        if let Some(theme) = patch.theme {
            map.insert("theme".to_owned(), Value::String(theme.as_str().to_owned()));
        } else if !map.contains_key("theme") {
            map.insert(
                "theme".to_owned(),
                Value::String(ThemeMode::Light.as_str().to_owned()),
            );
        }

        if let Some(style) = patch.keyboard_focus_style {
            map.insert(
                "keyboardFocusStyle".to_owned(),
                Value::String(style.as_str().to_owned()),
            );
        } else if !map.contains_key("keyboardFocusStyle") {
            map.insert(
                "keyboardFocusStyle".to_owned(),
                Value::String(KeyboardFocusStyle::default().as_str().to_owned()),
            );
        }

        if let Some(default_view) = patch.default_view {
            map.insert(
                "defaultView".to_owned(),
                Value::String(default_view.as_str().to_owned()),
            );
        } else if !map.contains_key("defaultView") {
            map.insert(
                "defaultView".to_owned(),
                Value::String(DesktopViewMode::Gui.as_str().to_owned()),
            );
        }

        if let Some(update_channel) = patch.update_channel {
            map.insert(
                "updateChannel".to_owned(),
                Value::String(update_channel.as_str().to_owned()),
            );
        }

        if let Some(collapsed) = patch.sidebar_collapsed {
            map.insert("sidebarCollapsed".to_owned(), Value::Bool(collapsed));
        } else if !map.contains_key("sidebarCollapsed") {
            map.insert("sidebarCollapsed".to_owned(), Value::Bool(false));
        }

        if let Some(hint) = patch.display_hint {
            map.insert("displayHint".to_owned(), Value::String(hint));
        }
        if let Some(w) = patch.window_width {
            map.insert("windowWidth".to_owned(), Value::Number(w.into()));
        }
        if let Some(h) = patch.window_height {
            map.insert("windowHeight".to_owned(), Value::Number(h.into()));
        }
        if let Some(x) = patch.window_x {
            map.insert("windowX".to_owned(), Value::Number(x.into()));
        }
        if let Some(y) = patch.window_y {
            map.insert("windowY".to_owned(), Value::Number(y.into()));
        }
        if let Some(maximized) = patch.window_maximized {
            map.insert("windowMaximized".to_owned(), Value::Bool(maximized));
        } else if !map.contains_key("windowMaximized") {
            map.insert("windowMaximized".to_owned(), Value::Bool(false));
        }
        if let Some(terminal) = patch.terminal {
            map.insert("terminal".to_owned(), Value::Object(terminal));
        }

        atomic_write_json(&self.file, &Value::Object(map.clone()), "保存桌面端设置")
            .await
            .map_err(SettingsError::Storage)?;
        Ok(decode_desktop_map(&map))
    }
}

/// Manages `data/config/tui.json` (`theme` and `fontSize`), isolated from Desktop (`desktop.json`)
/// and Web (`web.json`). Preserves unknown top-level keys and unmodified unrecognized values on disk.
#[derive(Clone)]
pub struct TuiSettingsStore {
    file: PathBuf,
    serial: Arc<AsyncMutex<()>>,
}

fn decode_tui_map(map: &serde_json::Map<String, Value>) -> TuiSettingsData {
    let theme = map
        .get("theme")
        .and_then(Value::as_str)
        .and_then(ThemeMode::parse)
        .unwrap_or(ThemeMode::System);
    let font_size = map
        .get("fontSize")
        .and_then(Value::as_u64)
        .and_then(|v| u16::try_from(v).ok())
        .filter(|sz| (MIN_TUI_FONT_SIZE..=MAX_TUI_FONT_SIZE).contains(sz))
        .unwrap_or(DEFAULT_TUI_FONT_SIZE);
    TuiSettingsData { theme, font_size }
}

impl TuiSettingsStore {
    pub fn new(config_dir: impl AsRef<Path>) -> Self {
        Self {
            file: config_dir.as_ref().join("tui.json"),
            serial: Arc::new(AsyncMutex::new(())),
        }
    }

    async fn read_raw_map(&self) -> Result<Option<serde_json::Map<String, Value>>, SettingsError> {
        let path = self.file.clone();
        tokio::task::spawn_blocking(move || match fs::read(&path) {
            Ok(bytes) => {
                let value: Value = serde_json::from_slice(&bytes).map_err(|_| {
                    SettingsError::ConfigurationUnavailable(
                        "终端外观配置无法读取，请检查 tui.json 后重试。".to_owned(),
                    )
                })?;
                let Some(obj) = value.as_object() else {
                    return Err(SettingsError::ConfigurationUnavailable(
                        "终端外观配置无法读取，请检查 tui.json 后重试。".to_owned(),
                    ));
                };
                Ok(Some(obj.clone()))
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(SettingsError::Storage(StorageError::from_io(
                &err,
                "读取终端设置",
            ))),
        })
        .await
        .map_err(|_| {
            SettingsError::ConfigurationUnavailable("读取终端设置任务异常结束".to_owned())
        })?
    }

    pub async fn read(&self) -> Result<TuiSettingsData, SettingsError> {
        match self.read_raw_map().await? {
            Some(map) => Ok(decode_tui_map(&map)),
            None => Ok(TuiSettingsData::default()),
        }
    }

    pub async fn patch(&self, patch: TuiSettingsPatch) -> Result<TuiSettingsData, SettingsError> {
        if patch
            .font_size
            .is_some_and(|sz| !(MIN_TUI_FONT_SIZE..=MAX_TUI_FONT_SIZE).contains(&sz))
        {
            return Err(SettingsError::InvalidInput(format!(
                "请求的终端字号无效，允许范围为 {MIN_TUI_FONT_SIZE}–{MAX_TUI_FONT_SIZE}。"
            )));
        }

        let _guard = self.serial.lock().await;
        let mut map = match self.read_raw_map().await? {
            Some(existing) => existing,
            None => {
                let mut init = serde_json::Map::new();
                init.insert(
                    "theme".to_owned(),
                    Value::String(ThemeMode::System.as_str().to_owned()),
                );
                init.insert(
                    "fontSize".to_owned(),
                    Value::Number(DEFAULT_TUI_FONT_SIZE.into()),
                );
                init
            }
        };

        if let Some(theme) = patch.theme {
            map.insert("theme".to_owned(), Value::String(theme.as_str().to_owned()));
        } else if !map.contains_key("theme") {
            map.insert(
                "theme".to_owned(),
                Value::String(ThemeMode::System.as_str().to_owned()),
            );
        }

        if let Some(font_size) = patch.font_size {
            map.insert("fontSize".to_owned(), Value::Number(font_size.into()));
        } else if !map.contains_key("fontSize") {
            map.insert(
                "fontSize".to_owned(),
                Value::Number(DEFAULT_TUI_FONT_SIZE.into()),
            );
        }

        atomic_write_json(&self.file, &Value::Object(map.clone()), "保存终端设置")
            .await
            .map_err(SettingsError::Storage)?;
        Ok(decode_tui_map(&map))
    }
}

pub(crate) const MISSING_KEY_PROMPT_COOLDOWN_MS: u64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiHintsData {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing_key_prompted_at_ms: Option<u64>,
    pub cooldown_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingKeyPromptClaimResult {
    pub claimed: bool,
    pub missing_key_prompted_at_ms: u64,
}

/// Manages `.state/ui-hints.json` shared across Web, Desktop, and TUI for runtime noise suppression
/// (such as the 24-hour missing-key initial prompt cooldown).
#[derive(Clone)]
pub struct UiHintsStore {
    file: PathBuf,
    serial: Arc<AsyncMutex<()>>,
}

impl UiHintsStore {
    pub fn new(kit_root: impl AsRef<Path>) -> Self {
        Self {
            file: kit_root.as_ref().join(".state").join("ui-hints.json"),
            serial: Arc::new(AsyncMutex::new(())),
        }
    }

    async fn read_map(&self) -> serde_json::Map<String, Value> {
        let path = self.file.clone();
        tokio::task::spawn_blocking(move || {
            fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .and_then(|val| val.as_object().cloned())
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default()
    }

    pub async fn read(&self) -> UiHintsData {
        let map = self.read_map().await;
        let ts = map
            .get("missingKeyPromptedAtMs")
            .and_then(Value::as_u64)
            .filter(|&v| v > 0);
        UiHintsData {
            missing_key_prompted_at_ms: ts,
            cooldown_ms: MISSING_KEY_PROMPT_COOLDOWN_MS,
        }
    }

    pub async fn claim_missing_key_prompt(
        &self,
        client_last_prompted_at_ms: Option<u64>,
        now_ms: u64,
    ) -> Result<MissingKeyPromptClaimResult, SettingsError> {
        let _guard = self.serial.lock().await;
        let mut map = self.read_map().await;
        let disk_last = map
            .get("missingKeyPromptedAtMs")
            .and_then(Value::as_u64)
            .filter(|&v| v > 0 && v <= now_ms);
        let client_last = client_last_prompted_at_ms.filter(|&v| v > 0 && v <= now_ms);
        let merged_last = match (disk_last, client_last) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };

        if let Some(last) = merged_last
            && now_ms.saturating_sub(last) < MISSING_KEY_PROMPT_COOLDOWN_MS
        {
            if merged_last != disk_last {
                map.insert(
                    "missingKeyPromptedAtMs".to_owned(),
                    Value::Number(last.into()),
                );
                atomic_write_json(&self.file, &Value::Object(map), "保存运行态界面提示")
                    .await
                    .map_err(SettingsError::Storage)?;
            }
            return Ok(MissingKeyPromptClaimResult {
                claimed: false,
                missing_key_prompted_at_ms: last,
            });
        }

        map.insert(
            "missingKeyPromptedAtMs".to_owned(),
            Value::Number(now_ms.into()),
        );
        atomic_write_json(&self.file, &Value::Object(map), "保存运行态界面提示")
            .await
            .map_err(SettingsError::Storage)?;
        Ok(MissingKeyPromptClaimResult {
            claimed: true,
            missing_key_prompted_at_ms: now_ms,
        })
    }
}

/// Manages `data/config/web-search.json` v2 with masked reads and atomic updates.
#[derive(Clone)]
pub struct WebSearchSettingsStore {
    file: PathBuf,
    auth: cst_kit::auth::AuthRuntime,
    serial: Arc<AsyncMutex<()>>,
}

impl WebSearchSettingsStore {
    pub fn new(config_dir: impl AsRef<Path>, auth: cst_kit::auth::AuthRuntime) -> Self {
        let dir = config_dir.as_ref().to_path_buf();
        Self {
            file: dir.join("web-search.json"),
            auth,
            serial: Arc::new(AsyncMutex::new(())),
        }
    }

    pub async fn read_config(
        &self,
    ) -> Result<cst_kit::tools::web_access::WebSearchConfig, SettingsError> {
        let path = self.file.clone();
        tokio::task::spawn_blocking(move || {
            cst_kit::tools::web_access::WebSearchConfig::load_from_file(&path)
                .map_err(SettingsError::ConfigurationUnavailable)
        })
        .await
        .map_err(|_| {
            SettingsError::ConfigurationUnavailable("读取联网检索配置任务异常结束".to_owned())
        })?
    }

    pub async fn read_masked(&self) -> Result<Value, SettingsError> {
        let cfg = self.read_config().await?;
        Ok(cfg.masked_view_with_auth(&self.auth))
    }

    pub async fn patch(&self, patch: Value) -> Result<Value, SettingsError> {
        let _guard = self.serial.lock().await;
        let mut cfg = self.read_config().await?;
        cfg.apply_patch(patch)
            .map_err(SettingsError::InvalidInput)?;
        let encoded = serde_json::to_vec_pretty(&cfg)
            .map_err(|_| SettingsError::InvalidInput("联网检索配置序列化失败。".to_owned()))?;
        if encoded.len() > cst_kit::tools::web_access::MAX_CONFIG_BYTES {
            return Err(SettingsError::InvalidInput(
                "保存后的联网检索配置超过 64 KiB 上限。".to_owned(),
            ));
        }
        atomic_write_json(&self.file, &cfg, "保存联网检索配置")
            .await
            .map_err(SettingsError::Storage)?;
        Ok(cfg.masked_view_with_auth(&self.auth))
    }

    pub async fn probe(
        &self,
        provider: cst_kit::tools::web_access::WebSearchProvider,
        candidate_api_key: Option<String>,
        candidate_base_url: Option<String>,
        candidate_reuse_model_key: Option<bool>,
        candidate_clear_api_key: bool,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<Value, SettingsError> {
        let web = cst_kit::tools::web_access::WebAccess::from_config_with_auth(
            &self.file,
            self.auth.clone(),
        )
        .map_err(SettingsError::ConfigurationUnavailable)?;
        Ok(web
            .probe_provider(
                provider,
                candidate_api_key,
                candidate_base_url,
                candidate_reuse_model_key,
                candidate_clear_api_key,
                cancel,
            )
            .await)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoNamingModelRef {
    pub provider: String,
    pub model_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoNamingSettingsData {
    pub model: Option<AutoNamingModelRef>,
}

fn parse_auto_naming_model_value(
    value: &Value,
) -> Result<Option<AutoNamingModelRef>, SettingsError> {
    if value.is_null() {
        return Ok(None);
    }
    let Some(obj) = value.as_object() else {
        return Err(SettingsError::InvalidInput(
            "请求的自动命名模型配置无效".to_owned(),
        ));
    };
    if obj.keys().any(|k| k != "provider" && k != "modelId") {
        return Err(SettingsError::InvalidInput(
            "请求的自动命名模型配置包含不支持的字段".to_owned(),
        ));
    }
    let provider = obj
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control));
    let model_id = obj
        .get("modelId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control));
    match (provider, model_id) {
        (Some(p), Some(m)) => Ok(Some(AutoNamingModelRef {
            provider: p.to_owned(),
            model_id: m.to_owned(),
        })),
        _ => Err(SettingsError::InvalidInput(
            "请求的自动命名模型配置无效".to_owned(),
        )),
    }
}

/// Manages `data/config/auto-naming.json` shared across Desktop, Web, and TUI.
/// `model: null` follows the global default model; an explicit `{ provider, modelId }` overrides it.
#[derive(Clone)]
pub struct AutoNamingSettingsStore {
    file: PathBuf,
    serial: Arc<AsyncMutex<()>>,
}

impl AutoNamingSettingsStore {
    pub fn new(config_dir: impl AsRef<Path>) -> Self {
        Self {
            file: config_dir.as_ref().join("auto-naming.json"),
            serial: Arc::new(AsyncMutex::new(())),
        }
    }

    async fn read_raw_map(&self) -> Result<Option<serde_json::Map<String, Value>>, SettingsError> {
        let path = self.file.clone();
        tokio::task::spawn_blocking(move || match fs::read(&path) {
            Ok(bytes) => {
                let value: Value = serde_json::from_slice(&bytes).map_err(|_| {
                    SettingsError::ConfigurationUnavailable(
                        "自动命名配置无法读取，请检查 auto-naming.json 后重试。".to_owned(),
                    )
                })?;
                let Some(obj) = value.as_object() else {
                    return Err(SettingsError::ConfigurationUnavailable(
                        "自动命名配置无法读取，请检查 auto-naming.json 后重试。".to_owned(),
                    ));
                };
                Ok(Some(obj.clone()))
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(SettingsError::Storage(StorageError::from_io(
                &err,
                "读取自动命名配置",
            ))),
        })
        .await
        .map_err(|_| {
            SettingsError::ConfigurationUnavailable("读取自动命名配置任务异常结束".to_owned())
        })?
    }

    pub async fn read(&self) -> Result<AutoNamingSettingsData, SettingsError> {
        let Some(map) = self.read_raw_map().await? else {
            return Ok(AutoNamingSettingsData::default());
        };
        let model = match map.get("model") {
            None | Some(Value::Null) => None,
            Some(v) => parse_auto_naming_model_value(v).map_err(|_| {
                SettingsError::ConfigurationUnavailable(
                    "自动命名配置损坏，请检查 auto-naming.json 后重试。".to_owned(),
                )
            })?,
        };
        Ok(AutoNamingSettingsData { model })
    }

    pub async fn save_model(
        &self,
        model: Option<AutoNamingModelRef>,
    ) -> Result<AutoNamingSettingsData, SettingsError> {
        if let Some(ref m) = model {
            let p = m.provider.trim();
            let id = m.model_id.trim();
            if p.is_empty()
                || p.len() > 128
                || p.chars().any(char::is_control)
                || id.is_empty()
                || id.len() > 256
                || id.chars().any(char::is_control)
            {
                return Err(SettingsError::InvalidInput(
                    "请求的自动命名模型配置无效".to_owned(),
                ));
            }
        }
        let normalized = model.map(|m| AutoNamingModelRef {
            provider: m.provider.trim().to_owned(),
            model_id: m.model_id.trim().to_owned(),
        });
        let _guard = self.serial.lock().await;
        let mut map = self.read_raw_map().await?.unwrap_or_default();
        match &normalized {
            Some(m) => {
                map.insert(
                    "model".to_owned(),
                    serde_json::json!({
                        "provider": m.provider,
                        "modelId": m.model_id,
                    }),
                );
            }
            None => {
                map.insert("model".to_owned(), Value::Null);
            }
        }
        atomic_write_json(&self.file, &Value::Object(map), "保存自动命名配置")
            .await
            .map_err(SettingsError::Storage)?;
        Ok(AutoNamingSettingsData { model: normalized })
    }

    pub fn parse_patch_body(body: &Value) -> Result<Option<AutoNamingModelRef>, SettingsError> {
        let Some(obj) = body.as_object() else {
            return Err(SettingsError::InvalidInput(
                "请求的自动命名配置无效".to_owned(),
            ));
        };
        if obj.len() != 1 || !obj.contains_key("model") {
            return Err(SettingsError::InvalidInput(
                "自动命名配置仅接受 model 字段".to_owned(),
            ));
        }
        parse_auto_naming_model_value(obj.get("model").expect("checked contains_key"))
    }
}

#[cfg(test)]
mod tui_settings_tests {
    use super::*;

    #[tokio::test]
    async fn tui_settings_store_merges_fields_preserves_unknown_keys_and_protects_corrupt_file() {
        let dir = std::env::temp_dir().join(format!("cst-tui-settings-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let store = TuiSettingsStore::new(&dir);

        // Missing file -> defaults (`system`, `16`)
        let initial = store.read().await.unwrap();
        assert_eq!(initial.theme, ThemeMode::System);
        assert_eq!(initial.font_size, DEFAULT_TUI_FONT_SIZE);

        // Seed unknown key & partial patch -> preserves unknown key (supports up to 24px)
        let file = dir.join("tui.json");
        fs::write(&file, r#"{"customField": 42, "theme": "dark"}"#).unwrap();
        let updated = store
            .patch(TuiSettingsPatch {
                theme: None,
                font_size: Some(24),
            })
            .await
            .unwrap();
        assert_eq!(updated.theme, ThemeMode::Dark);
        assert_eq!(updated.font_size, 24);

        let raw: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(raw["customField"], 42);
        assert_eq!(raw["theme"], "dark");
        assert_eq!(raw["fontSize"], 24);

        // Invalid font size rejected with 400
        let err = store
            .patch(TuiSettingsPatch {
                theme: None,
                font_size: Some(99),
            })
            .await
            .unwrap_err();
        assert_eq!(err.status_code(), 400);

        // Corrupt JSON returns 503 and never overwrites original bytes
        fs::write(&file, "{broken json").unwrap();
        let read_err = store.read().await.unwrap_err();
        assert_eq!(read_err.status_code(), 503);
        let patch_err = store
            .patch(TuiSettingsPatch {
                theme: Some(ThemeMode::Light),
                font_size: None,
            })
            .await
            .unwrap_err();
        assert_eq!(patch_err.status_code(), 503);
        assert_eq!(fs::read_to_string(&file).unwrap(), "{broken json");

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn auto_naming_settings_store_persists_preserves_unknown_and_guards_corrupt_file() {
        let dir =
            std::env::temp_dir().join(format!("cst-auto-naming-settings-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let store = AutoNamingSettingsStore::new(&dir);

        // Missing file -> follows default (`model: None`)
        assert_eq!(store.read().await.unwrap().model, None);

        // Unknown keys preserved across updates
        let file = dir.join("auto-naming.json");
        fs::write(&file, r#"{"extra": 7}"#).unwrap();
        let saved = store
            .save_model(Some(AutoNamingModelRef {
                provider: "cstoa".to_owned(),
                model_id: "deepseek-v4.1-flash".to_owned(),
            }))
            .await
            .unwrap();
        assert_eq!(
            saved.model,
            Some(AutoNamingModelRef {
                provider: "cstoa".to_owned(),
                model_id: "deepseek-v4.1-flash".to_owned(),
            })
        );
        let raw: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(raw["extra"], 7);
        assert_eq!(raw["model"]["provider"], "cstoa");
        assert_eq!(raw["model"]["modelId"], "deepseek-v4.1-flash");

        // Reset to follow default (`model: null`)
        let cleared = store.save_model(None).await.unwrap();
        assert_eq!(cleared.model, None);

        // Corrupt JSON returns 503 and does not overwrite file
        fs::write(&file, "{corrupt").unwrap();
        assert_eq!(store.read().await.unwrap_err().status_code(), 503);
        assert_eq!(store.save_model(None).await.unwrap_err().status_code(), 503);
        assert_eq!(fs::read_to_string(&file).unwrap(), "{corrupt");

        let _ = fs::remove_dir_all(&dir);
    }
}
