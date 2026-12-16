use cst_image::{CompressionPreset, ImageFormat, ScreenshotCompressionConfig};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Scope captured by the quick hotkey (`LCtrl+RCtrl`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QuickCaptureScope {
    /// Captures the full monitor currently containing the mouse cursor (default).
    #[default]
    CursorMonitor,
    /// Captures only the current foreground window rectangle.
    ForegroundWindow,
}

impl QuickCaptureScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CursorMonitor => "cursorMonitor",
            Self::ForegroundWindow => "foregroundWindow",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "cursorMonitor" => Some(Self::CursorMonitor),
            "foregroundWindow" => Some(Self::ForegroundWindow),
            _ => None,
        }
    }
}

/// Shared capture and image compression settings synchronized across Desktop and Web.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_region_hotkey")]
    pub region_hotkey: String,
    #[serde(default = "default_quick_hotkey")]
    pub quick_hotkey: String,
    #[serde(default)]
    pub quick_scope: QuickCaptureScope,

    #[serde(default)]
    pub include_cursor: bool,
    /// Show a Windows system notification when Dual-Ctrl quick capture succeeds.
    #[serde(default = "default_true")]
    pub quick_notify: bool,
    /// Desktop-only option: hide desktop window when clicking the composer capture button.
    #[serde(default = "default_true")]
    pub hide_window_on_button: bool,
    #[serde(default)]
    pub compression: ScreenshotCompressionConfig,
    #[serde(default = "default_true")]
    pub export_compress_enabled: bool,
}

const fn default_true() -> bool {
    true
}

fn default_region_hotkey() -> String {
    "F1".to_owned()
}

fn default_quick_hotkey() -> String {
    "LCtrl+RCtrl".to_owned()
}

impl Default for CaptureSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            region_hotkey: default_region_hotkey(),
            quick_hotkey: default_quick_hotkey(),
            quick_scope: QuickCaptureScope::CursorMonitor,

            include_cursor: false,
            quick_notify: true,
            hide_window_on_button: true,
            compression: ScreenshotCompressionConfig {
                preset: CompressionPreset::Medium,
                format: ImageFormat::Png,
                max_edge_px: cst_image::SCREENSHOT_MAX_EDGE_PX,
            },
            export_compress_enabled: true,
        }
    }
}

impl CaptureSettings {
    pub fn normalized(&self) -> Self {
        Self {
            enabled: self.enabled,
            region_hotkey: normalize_hotkey_or_default(&self.region_hotkey, "F1"),
            quick_hotkey: normalize_hotkey_or_default(&self.quick_hotkey, "LCtrl+RCtrl"),
            quick_scope: self.quick_scope,

            include_cursor: self.include_cursor,
            quick_notify: self.quick_notify,
            hide_window_on_button: self.hide_window_on_button,
            compression: self.compression.normalized(),
            export_compress_enabled: self.export_compress_enabled,
        }
    }
}

fn normalize_hotkey_or_default(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 48 {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Live hotkey registration and privilege status reported to Settings UI (inline, never a cold-start banner).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HotkeyStatus {
    pub enabled: bool,
    pub available: bool,
    pub elevated: bool,
    pub region_registered: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region_conflict: Option<String>,
    pub quick_registered: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quick_conflict: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

/// Destination mode for interactive region capture (`F1` vs composer scissors button).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RegionCaptureMode {
    /// Global `F1`: standard screenshot tool — writes compressed 2K-capped image to clipboard only.
    #[default]
    CopyToClipboard,
    /// Composer scissors button: returns plain compressed image directly to the invoking composer.
    ReturnForComposer,
}

/// Trigger source emitted by the background hotkey daemon or explicit UI capture button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CaptureTrigger {
    Region,
    Quick,
}

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("当前环境不支持图形屏幕捕获：{0}")]
    GraphicsUnavailable(String),
    #[error("检测到密码输入焦点，已拦截静默快速截图以保护敏感信息")]
    PasswordFocusBlocked,
    #[error("截屏失败：{0}")]
    ScreenCapture(String),
    #[error("叠加层取消")]
    Cancelled,
    #[error("图像压缩失败：{0}")]
    Compression(#[from] cst_image::ImageError),
    #[error("剪贴板操作失败：{0}")]
    Clipboard(String),
    #[error("热键服务失败：{0}")]
    Hotkey(String),
    #[error("{0}")]
    ConfigUnavailable(String),
}
