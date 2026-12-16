use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Hard maximum long-edge resolution for non-lossless screenshots (2K).
pub const SCREENSHOT_MAX_EDGE_PX: u32 = 2560;

/// Minimum allowed long-edge resolution for screenshot settings (720p).
pub const SCREENSHOT_MIN_EDGE_PX: u32 = 1280;

/// Supported compressed image formats shared by screenshots and session exports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ImageFormat {
    #[default]
    Png,
    Webp,
    Jpeg,
}

impl ImageFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Webp => "webp",
            Self::Jpeg => "jpeg",
        }
    }

    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Webp => "webp",
            Self::Jpeg => "jpg",
        }
    }

    pub const fn mime_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Webp => "image/webp",
            Self::Jpeg => "image/jpeg",
        }
    }

    pub fn from_name(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "png" => Some(Self::Png),
            "webp" => Some(Self::Webp),
            "jpeg" | "jpg" => Some(Self::Jpeg),
            _ => None,
        }
    }

    pub fn from_mime(mime: &str) -> Option<Self> {
        match mime.trim().to_ascii_lowercase().as_str() {
            "image/png" => Some(Self::Png),
            "image/webp" => Some(Self::Webp),
            "image/jpeg" | "image/jpg" => Some(Self::Jpeg),
            _ => None,
        }
    }

    /// Validates output magic bytes for the target format.
    pub fn validate_magic(self, bytes: &[u8]) -> bool {
        match self {
            Self::Png => bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n",
            Self::Webp => bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
            Self::Jpeg => {
                bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF
            }
        }
    }
}

/// Four-tier deterministic image quality preset shared across screenshots and session exports.
///
/// Ordered from lowest to highest fidelity: `Low < Medium < High < Lossless`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CompressionPreset {
    /// Strongest compression / smallest footprint (64-color indexed PNG/WebP, JPEG Q60 4:2:0).
    Low,
    /// Balanced default for everyday desktop & UI captures (160-color PNG/WebP, JPEG Q78 4:4:4).
    #[default]
    Medium,
    /// High fidelity with light compression (256-color PNG/WebP, JPEG Q90 4:4:4).
    High,
    /// Pixel-exact lossless encoding. For screenshots, preserves original resolution as lossless PNG;
    /// for exports, supports PNG and WebP (disallowed with JPEG).
    Lossless,
}

impl CompressionPreset {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Lossless => "lossless",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "lossless" => Some(Self::Lossless),
            _ => None,
        }
    }
}

/// Configuration for screenshot image quality and resize cap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotCompressionConfig {
    #[serde(default)]
    pub preset: CompressionPreset,
    #[serde(default)]
    pub format: ImageFormat,
    #[serde(default = "default_max_edge_px")]
    pub max_edge_px: u32,
}

const fn default_max_edge_px() -> u32 {
    SCREENSHOT_MAX_EDGE_PX
}

impl Default for ScreenshotCompressionConfig {
    fn default() -> Self {
        Self {
            preset: CompressionPreset::Medium,
            format: ImageFormat::Png,
            max_edge_px: SCREENSHOT_MAX_EDGE_PX,
        }
    }
}

impl ScreenshotCompressionConfig {
    /// Normalizes settings without erasing saved `format` / `max_edge_px` when `preset == Lossless`,
    /// so toggling `Lossless` on and off restores the user's prior format and max edge cleanly.
    pub fn normalized(&self) -> Self {
        let max_edge_px = [1280u32, 1920, 2560]
            .into_iter()
            .min_by_key(|v| v.abs_diff(self.max_edge_px))
            .unwrap_or(SCREENSHOT_MAX_EDGE_PX);
        Self {
            preset: self.preset,
            format: self.format,
            max_edge_px,
        }
    }
}

/// Configuration for session image export compression (never resizes rendered pages).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportCompressionConfig {
    #[serde(default)]
    pub format: ImageFormat,
    #[serde(default)]
    pub preset: CompressionPreset,
}

impl Default for ExportCompressionConfig {
    fn default() -> Self {
        Self {
            format: ImageFormat::Png,
            preset: CompressionPreset::Medium,
        }
    }
}

/// Output of the shared image compression pipeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressedImage {
    pub bytes: Vec<u8>,
    pub format: ImageFormat,
    pub mime_type: &'static str,
    pub width: u32,
    pub height: u32,
    pub original_bytes: usize,
    pub quantized: bool,
    pub resized: bool,
}

#[derive(Debug, Error)]
pub enum ImageError {
    #[error("无效的图像尺寸：{width}x{height}")]
    InvalidDimensions { width: u32, height: u32 },
    #[error("像素缓冲区长度与尺寸不匹配：期望 {expected} 字节，实际 {actual} 字节")]
    BufferLengthMismatch { expected: usize, actual: usize },
    #[error("图像解码失败：{0}")]
    Decode(String),
    #[error("图像缩放失败：{0}")]
    Resize(String),
    #[error("图像编码失败：{0}")]
    Encode(String),
    #[error("图像量化失败：{0}")]
    Quantize(String),
    #[error("输出图像魔数校验失败（目标格式 {0:?}）")]
    MagicValidation(ImageFormat),
}
