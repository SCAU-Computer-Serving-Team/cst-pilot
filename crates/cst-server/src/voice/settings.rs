use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex as AsyncMutex;

use crate::locks::{StorageError, atomic_write_json};
use crate::settings::SettingsError;

pub const DEFAULT_VOICE_HOTKEY: &str = "RAlt";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VoiceTriggerMode {
    #[default]
    Toggle,
    Hold,
}

impl VoiceTriggerMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hold => "hold",
            Self::Toggle => "toggle",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "hold" => Some(Self::Hold),
            "toggle" => Some(Self::Toggle),
            _ => None,
        }
    }
}

/// Cloud AI text polish model selection: `"auto"` (CSTOA DeepSeek non-thinking preferred) or
/// an explicit configured `{ provider, modelId }`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum VoicePolishModel {
    #[default]
    Auto,
    Explicit {
        provider: String,
        model_id: String,
    },
}

impl VoicePolishModel {
    pub fn from_json_value(value: &Value) -> Result<Self, SettingsError> {
        if let Some(s) = value.as_str() {
            if s.trim().eq_ignore_ascii_case("auto") {
                return Ok(Self::Auto);
            }
            return Err(SettingsError::InvalidInput(
                "语音整理模型配置无效，应为 auto 或指定提供商与模型标识。".to_owned(),
            ));
        }
        if let Some(obj) = value.as_object() {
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
            if let (Some(provider), Some(model_id)) = (provider, model_id) {
                return Ok(Self::Explicit {
                    provider: provider.to_owned(),
                    model_id: model_id.to_owned(),
                });
            }
        }
        Err(SettingsError::InvalidInput(
            "语音整理模型配置无效，应为 auto 或指定提供商与模型标识。".to_owned(),
        ))
    }

    pub fn to_json_value(&self) -> Value {
        match self {
            Self::Auto => Value::String("auto".to_owned()),
            Self::Explicit { provider, model_id } => serde_json::json!({
                "provider": provider,
                "modelId": model_id,
            }),
        }
    }
}

impl Serialize for VoicePolishModel {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.to_json_value().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for VoicePolishModel {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Self::from_json_value(&value).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Desktop (WASAPI) explicit endpoint ID; empty string means follow system default.
    #[serde(default)]
    pub desktop_microphone_id: String,
    /// Browser (Web Audio) explicit `MediaDeviceInfo.deviceId`; empty string means follow default.
    #[serde(default)]
    pub web_microphone_id: String,
    #[serde(default = "default_hotkey")]
    pub hotkey: String,
    #[serde(default)]
    pub trigger_mode: VoiceTriggerMode,
    /// Whether cloud AI text polishing runs after local streaming recognition.
    #[serde(default = "default_true")]
    pub ai_polish: bool,
    /// Model selection for cloud AI text polishing (`"auto"` or `{ provider, modelId }`).
    #[serde(default)]
    pub polish_model: VoicePolishModel,
}

fn default_true() -> bool {
    true
}

fn default_hotkey() -> String {
    DEFAULT_VOICE_HOTKEY.to_owned()
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            desktop_microphone_id: String::new(),
            web_microphone_id: String::new(),
            hotkey: DEFAULT_VOICE_HOTKEY.to_owned(),
            trigger_mode: VoiceTriggerMode::Toggle,
            ai_polish: true,
            polish_model: VoicePolishModel::Auto,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VoiceSettingsPatch {
    pub enabled: Option<bool>,
    pub desktop_microphone_id: Option<String>,
    pub web_microphone_id: Option<String>,
    pub hotkey: Option<String>,
    pub trigger_mode: Option<VoiceTriggerMode>,
    pub ai_polish: Option<bool>,
    pub polish_model: Option<VoicePolishModel>,
    pub reset: Option<bool>,
}

/// Normalizes and validates a focused voice-input trigger hotkey.
/// Accepts standalone right/left Alt/Ctrl (`RAlt`, `LAlt`, `RCtrl`, `LCtrl`) or standard hotkey specs.
pub fn normalize_voice_hotkey(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err("语音快捷键不能为空或超过 64 个字符。".into());
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "ralt" | "altright" | "rightalt" | "右 alt" => return Ok("RAlt".to_owned()),
        "lalt" | "altleft" | "leftalt" | "左 alt" => return Ok("LAlt".to_owned()),
        "rctrl" | "controlright" | "rightctrl" | "右 ctrl" => return Ok("RCtrl".to_owned()),
        "lctrl" | "controlleft" | "leftctrl" | "左 ctrl" => return Ok("LCtrl".to_owned()),
        _ => {}
    }
    if trimmed.split('+').any(|p| {
        matches!(
            p.trim().to_ascii_lowercase().as_str(),
            "win" | "meta" | "super" | "platform"
        )
    }) {
        return Err("语音快捷键不支持 Windows 徽标键组合。".into());
    }
    let invalid = || "不支持该语音快捷键组合，请使用右 Alt、功能键或组合键。".to_owned();
    let cst_capture::HotkeySpec::Standard { modifiers, vk } =
        cst_capture::HotkeySpec::parse(trimmed).map_err(|_| invalid())?
    else {
        return Err(invalid());
    };
    // Both focused hotkey recorders require a modifier except for function/system keys.
    if modifiers & 7 == 0 && !matches!(vk, 0x70..=0x87 | 0x2c | 0x13 | 0x91) {
        return Err(invalid());
    }
    let mut canonical = String::new();
    for (bit, label) in [(2, "Ctrl+"), (1, "Alt+"), (4, "Shift+")] {
        if modifiers & bit != 0 {
            canonical.push_str(label);
        }
    }
    match vk {
        0x70..=0x87 => canonical.push_str(&format!("F{}", vk - 0x70 + 1)),
        0x30..=0x39 | 0x41..=0x5a => canonical.push(vk as u8 as char),
        0x20 => canonical.push_str("Space"),

        0x21 => canonical.push_str("PageUp"),
        0x22 => canonical.push_str("PageDown"),
        0x23 => canonical.push_str("End"),
        0x24 => canonical.push_str("Home"),
        0x2c => canonical.push_str("PrtSc"),
        0x2d => canonical.push_str("Insert"),
        0x2e => canonical.push_str("Delete"),
        0x13 => canonical.push_str("Pause"),
        0x91 => canonical.push_str("ScrollLock"),
        _ => return Err(invalid()),
    }
    Ok(canonical)
}

fn validate_mic_id(mic: &str) -> Result<(), SettingsError> {
    if mic.len() > 256 || mic.chars().any(char::is_control) {
        return Err(SettingsError::InvalidInput("麦克风设备标识无效".to_owned()));
    }
    Ok(())
}

fn decode_voice_map(map: &serde_json::Map<String, Value>) -> Result<VoiceSettings, SettingsError> {
    let enabled = match map.get("enabled") {
        None => true,
        Some(v) => v.as_bool().ok_or_else(|| {
            SettingsError::ConfigurationUnavailable(
                "语音输入配置 voice.json 中的 enabled 字段类型无效。".to_owned(),
            )
        })?,
    };
    let desktop_microphone_id = map
        .get("desktopMicrophoneId")
        .and_then(Value::as_str)
        .filter(|s| s.len() <= 256 && !s.chars().any(char::is_control))
        .unwrap_or("")
        .to_owned();
    let web_microphone_id = map
        .get("webMicrophoneId")
        .and_then(Value::as_str)
        .filter(|s| s.len() <= 256 && !s.chars().any(char::is_control))
        .unwrap_or("")
        .to_owned();
    let hotkey = map
        .get("hotkey")
        .and_then(Value::as_str)
        .and_then(|s| normalize_voice_hotkey(s).ok())
        .unwrap_or_else(|| DEFAULT_VOICE_HOTKEY.to_owned());
    let trigger_mode = map
        .get("triggerMode")
        .and_then(Value::as_str)
        .and_then(VoiceTriggerMode::parse)
        .unwrap_or_default();
    let ai_polish = match map.get("aiPolish") {
        None => true,
        Some(v) => v.as_bool().ok_or_else(|| {
            SettingsError::ConfigurationUnavailable(
                "语音输入配置 voice.json 中的 aiPolish 字段类型无效。".to_owned(),
            )
        })?,
    };
    let polish_model = match map.get("polishModel") {
        None => VoicePolishModel::Auto,
        Some(v) => VoicePolishModel::from_json_value(v).map_err(|_| {
            SettingsError::ConfigurationUnavailable(
                "语音输入配置 voice.json 中的 polishModel 字段格式无效。".to_owned(),
            )
        })?,
    };
    Ok(VoiceSettings {
        enabled,
        desktop_microphone_id,
        web_microphone_id,
        hotkey,
        trigger_mode,
        ai_polish,
        polish_model,
    })
}

/// Manages `data/config/voice.json`, shared across Desktop and Web views.
#[derive(Clone)]
pub struct VoiceSettingsStore {
    file: PathBuf,
    serial: Arc<AsyncMutex<()>>,
}

impl VoiceSettingsStore {
    pub fn new(config_dir: impl AsRef<Path>) -> Self {
        Self {
            file: config_dir.as_ref().join("voice.json"),
            serial: Arc::new(AsyncMutex::new(())),
        }
    }

    async fn read_raw_map(&self) -> Result<Option<serde_json::Map<String, Value>>, SettingsError> {
        let path = self.file.clone();
        tokio::task::spawn_blocking(move || match fs::read(&path) {
            Ok(bytes) => {
                let value: Value = serde_json::from_slice(&bytes).map_err(|_| {
                    SettingsError::ConfigurationUnavailable(
                        "语音输入配置无法读取，请检查 voice.json 后重试。".to_owned(),
                    )
                })?;
                let Some(obj) = value.as_object() else {
                    return Err(SettingsError::ConfigurationUnavailable(
                        "语音输入配置无法读取，请检查 voice.json 后重试。".to_owned(),
                    ));
                };
                Ok(Some(obj.clone()))
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(SettingsError::Storage(StorageError::from_io(
                &err,
                "读取语音输入设置",
            ))),
        })
        .await
        .map_err(|_| {
            SettingsError::ConfigurationUnavailable("读取语音输入设置任务异常结束".to_owned())
        })?
    }

    pub async fn read(&self) -> Result<VoiceSettings, SettingsError> {
        match self.read_raw_map().await? {
            Some(map) => decode_voice_map(&map),
            None => Ok(VoiceSettings::default()),
        }
    }

    pub async fn patch(&self, patch: VoiceSettingsPatch) -> Result<VoiceSettings, SettingsError> {
        let normalized_hotkey = match patch.hotkey.as_deref() {
            Some(raw) => Some(normalize_voice_hotkey(raw).map_err(SettingsError::InvalidInput)?),
            None => None,
        };
        if let Some(ref mic) = patch.desktop_microphone_id {
            validate_mic_id(mic)?;
        }
        if let Some(ref mic) = patch.web_microphone_id {
            validate_mic_id(mic)?;
        }

        let _guard = self.serial.lock().await;
        let mut map = if patch.reset == Some(true) {
            serde_json::Map::new()
        } else {
            self.read_raw_map().await?.unwrap_or_default()
        };

        let mut next = if patch.reset == Some(true) {
            VoiceSettings::default()
        } else {
            decode_voice_map(&map)?
        };
        if let Some(enabled) = patch.enabled {
            next.enabled = enabled;
        }
        if let Some(mic) = patch.desktop_microphone_id {
            next.desktop_microphone_id = mic;
        }
        if let Some(mic) = patch.web_microphone_id {
            next.web_microphone_id = mic;
        }
        if let Some(hotkey) = normalized_hotkey {
            next.hotkey = hotkey;
        }
        if let Some(mode) = patch.trigger_mode {
            next.trigger_mode = mode;
        }
        if let Some(ai_polish) = patch.ai_polish {
            next.ai_polish = ai_polish;
        }
        if let Some(polish_model) = patch.polish_model {
            next.polish_model = polish_model;
        }

        map.insert("enabled".to_owned(), Value::Bool(next.enabled));
        map.insert(
            "desktopMicrophoneId".to_owned(),
            Value::String(next.desktop_microphone_id.clone()),
        );
        map.insert(
            "webMicrophoneId".to_owned(),
            Value::String(next.web_microphone_id.clone()),
        );
        map.insert("hotkey".to_owned(), Value::String(next.hotkey.clone()));
        map.insert(
            "triggerMode".to_owned(),
            Value::String(next.trigger_mode.as_str().to_owned()),
        );
        map.insert("aiPolish".to_owned(), Value::Bool(next.ai_polish));
        map.insert("polishModel".to_owned(), next.polish_model.to_json_value());
        map.remove("microphoneId");
        map.remove("smartPolish");

        atomic_write_json(&self.file, &Value::Object(map), "保存语音输入设置")
            .await
            .map_err(SettingsError::Storage)?;
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_voice_hotkeys() {
        assert_eq!(normalize_voice_hotkey("RAlt").unwrap(), "RAlt");
        assert_eq!(normalize_voice_hotkey("AltRight").unwrap(), "RAlt");
        assert_eq!(normalize_voice_hotkey("F2").unwrap(), "F2");
        assert_eq!(
            normalize_voice_hotkey("Ctrl+Shift+V").unwrap(),
            "Ctrl+Shift+V"
        );
        assert_eq!(
            normalize_voice_hotkey("shift+Control+v").unwrap(),
            "Ctrl+Shift+V"
        );
        assert_eq!(normalize_voice_hotkey("v+alt+ctrl").unwrap(), "Ctrl+Alt+V");
        assert_eq!(normalize_voice_hotkey("PrintScreen").unwrap(), "PrtSc");
        assert!(normalize_voice_hotkey("V").is_err());
        assert!(normalize_voice_hotkey("Ctrl+Tab").is_err());
        assert!(normalize_voice_hotkey("LCtrl+RCtrl").is_err());
        assert!(normalize_voice_hotkey("").is_err());
        assert!(normalize_voice_hotkey("Win+V").is_err());
    }

    #[test]
    fn enabled_defaults_true_and_invalid_type_fails_closed() {
        let def = VoiceSettings::default();
        assert!(def.enabled);
        assert_eq!(def.trigger_mode, VoiceTriggerMode::Toggle);
        let mut bad = serde_json::Map::new();
        bad.insert("enabled".into(), Value::String("true".into()));
        assert!(decode_voice_map(&bad).is_err());
    }
}
