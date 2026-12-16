#![warn(unreachable_pub)]

//! Shared pure-Rust image compression pipeline for CST Pilot screenshots and session exports.
//!
//! Zero Win32, zero external CLI, and zero dynamic CRT dependencies.

pub mod codec;
pub mod config;
pub mod pipeline;
pub mod resize;

pub use codec::{
    encode_jpeg_444, encode_png_lossless, encode_png_quantized, encode_webp_lossless,
    encode_webp_quantized, optimize_png_bytes,
};
pub use config::{
    CompressedImage, CompressionPreset, ExportCompressionConfig, ImageError, ImageFormat,
    SCREENSHOT_MAX_EDGE_PX, SCREENSHOT_MIN_EDGE_PX, ScreenshotCompressionConfig,
};
pub use pipeline::{
    compress_encoded_for_screenshot, compress_for_context_budget, compress_for_export,
    compress_rgba_for_screenshot, decode_to_rgba,
};
pub use resize::{fit_within_max_edge, resize_rgba_lanczos3};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_lossless_keeps_png_and_webp_pixels_exact() {
        let mut seed = 1u32;
        let rgba: Vec<_> = (0..512 * 512)
            .flat_map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let [r, g, b, _] = seed.to_le_bytes();
                [r, g, b, 255]
            })
            .collect();
        let raw_png = encode_png_lossless(&rgba, 512, 512, 1).unwrap();
        let png_out = compress_for_export(
            &raw_png,
            &ExportCompressionConfig {
                format: ImageFormat::Png,
                preset: CompressionPreset::Lossless,
            },
        )
        .unwrap();
        assert!(!png_out.quantized);
        assert_eq!(decode_to_rgba(&png_out.bytes).unwrap().0, rgba);

        let webp_out = compress_for_export(
            &raw_png,
            &ExportCompressionConfig {
                format: ImageFormat::Webp,
                preset: CompressionPreset::Lossless,
            },
        )
        .unwrap();
        assert!(!webp_out.quantized);
        assert_eq!(decode_to_rgba(&webp_out.bytes).unwrap().0, rgba);
    }

    fn synthetic_ui_rgba(width: u32, height: u32) -> Vec<u8> {
        let mut buf = vec![0u8; (width * height * 4) as usize];
        for y in 0..height {
            for x in 0..width {
                let idx = ((y * width + x) * 4) as usize;
                let (r, g, b) = if y < 48 {
                    (244, 245, 247)
                } else if x < 240 {
                    (248, 249, 251)
                } else if (x / 16 + y / 16) % 7 == 0 && y % 20 < 12 {
                    (31, 35, 41)
                } else if x > 300 && x < 500 && y > 120 && y < 160 {
                    (37, 99, 235)
                } else {
                    (255, 255, 255)
                };
                buf[idx] = r;
                buf[idx + 1] = g;
                buf[idx + 2] = b;
                buf[idx + 3] = 255;
            }
        }
        buf
    }

    fn synthetic_rich_photo_rgba(width: u32, height: u32) -> Vec<u8> {
        let mut buf = vec![0u8; (width * height * 4) as usize];
        let mut state: u32 = 0x1234_5678;
        for y in 0..height {
            for x in 0..width {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = (state >> 24) as u8;
                let idx = ((y * width + x) * 4) as usize;
                buf[idx] = ((x * 255 / width.max(1)) as u8).wrapping_add(noise / 3);
                buf[idx + 1] = ((y * 255 / height.max(1)) as u8).wrapping_add(noise / 2);
                buf[idx + 2] =
                    (((x + y) * 255 / (width + height).max(1)) as u8).wrapping_add(noise / 4);
                buf[idx + 3] = 255;
            }
        }
        buf
    }

    #[test]
    fn screenshot_medium_caps_4k_to_2k_and_keeps_format() {
        let rgba = synthetic_ui_rgba(3840, 2160);
        let cfg = ScreenshotCompressionConfig::default();
        assert_eq!(cfg.preset, CompressionPreset::Medium);
        let out = compress_rgba_for_screenshot(&rgba, 3840, 2160, &cfg).expect("compress 4k ui");
        assert_eq!(out.format, ImageFormat::Png);
        assert_eq!(out.mime_type, "image/png");
        assert_eq!(out.width, 2560);
        assert_eq!(out.height, 1440);
        assert!(out.resized);
        assert!(out.quantized);
        assert!(ImageFormat::Png.validate_magic(&out.bytes));
    }

    #[test]
    fn lossless_screenshot_ignores_max_edge_and_format_and_preserves_pixels() {
        let rgba = synthetic_ui_rgba(3000, 1600);
        let cfg = ScreenshotCompressionConfig {
            preset: CompressionPreset::Lossless,
            format: ImageFormat::Jpeg,
            max_edge_px: 1280,
        };
        let out = compress_rgba_for_screenshot(&rgba, 3000, 1600, &cfg).expect("lossless");
        assert_eq!(out.format, ImageFormat::Png);
        assert_eq!(out.width, 3000);
        assert_eq!(out.height, 1600);
        assert!(!out.resized);
        assert!(!out.quantized);
        assert_eq!(decode_to_rgba(&out.bytes).unwrap().0, rgba);
    }

    #[test]
    fn jpeg_and_webp_tiers_preserve_format_and_scale_with_quality() {
        let rgba = synthetic_rich_photo_rgba(1920, 1080);

        let jpg_low = compress_rgba_for_screenshot(
            &rgba,
            1920,
            1080,
            &ScreenshotCompressionConfig {
                preset: CompressionPreset::Low,
                format: ImageFormat::Jpeg,
                max_edge_px: 1920,
            },
        )
        .expect("jpeg low");
        let jpg_mid = compress_rgba_for_screenshot(
            &rgba,
            1920,
            1080,
            &ScreenshotCompressionConfig {
                preset: CompressionPreset::Medium,
                format: ImageFormat::Jpeg,
                max_edge_px: 1920,
            },
        )
        .expect("jpeg mid");
        let jpg_high = compress_rgba_for_screenshot(
            &rgba,
            1920,
            1080,
            &ScreenshotCompressionConfig {
                preset: CompressionPreset::High,
                format: ImageFormat::Jpeg,
                max_edge_px: 1920,
            },
        )
        .expect("jpeg high");
        assert_eq!(jpg_low.format, ImageFormat::Jpeg);
        assert!(jpg_low.bytes.len() < jpg_mid.bytes.len());
        assert!(jpg_mid.bytes.len() < jpg_high.bytes.len());

        let webp = compress_rgba_for_screenshot(
            &rgba,
            1920,
            1080,
            &ScreenshotCompressionConfig {
                preset: CompressionPreset::Medium,
                format: ImageFormat::Webp,
                max_edge_px: 1920,
            },
        )
        .expect("webp mid");
        assert_eq!(webp.format, ImageFormat::Webp);
        assert!(ImageFormat::Webp.validate_magic(&webp.bytes));
    }

    #[test]
    fn preset_parse_accepts_only_four_tiers() {
        assert_eq!(
            CompressionPreset::parse("low"),
            Some(CompressionPreset::Low)
        );
        assert_eq!(
            CompressionPreset::parse("medium"),
            Some(CompressionPreset::Medium)
        );
        assert_eq!(
            CompressionPreset::parse("high"),
            Some(CompressionPreset::High)
        );
        assert_eq!(
            CompressionPreset::parse("lossless"),
            Some(CompressionPreset::Lossless)
        );
        assert_eq!(CompressionPreset::parse("auto"), None);
        assert_eq!(CompressionPreset::parse("custom"), None);
        assert_eq!(CompressionPreset::parse("unknown"), None);
    }

    #[test]
    fn export_preserves_full_resolution_across_all_four_tiers() {
        let rgba = synthetic_rich_photo_rgba(1240, 2400);
        let raw_png = encode_png_lossless(&rgba, 1240, 2400, 1).expect("raw export png");
        for preset in [
            CompressionPreset::Low,
            CompressionPreset::Medium,
            CompressionPreset::High,
            CompressionPreset::Lossless,
        ] {
            let cfg = ExportCompressionConfig {
                format: ImageFormat::Png,
                preset,
            };
            let out = compress_for_export(&raw_png, &cfg).expect("compress export");
            assert_eq!(out.width, 1240);
            assert_eq!(out.height, 2400);
            assert!(!out.resized);
            assert!(out.bytes.len() <= raw_png.len());
        }
    }

    #[test]
    fn export_rejects_lossless_jpeg() {
        let rgba = synthetic_ui_rgba(128, 128);
        let raw_png = encode_png_lossless(&rgba, 128, 128, 1).expect("raw export png");
        let cfg = ExportCompressionConfig {
            format: ImageFormat::Jpeg,
            preset: CompressionPreset::Lossless,
        };
        assert!(compress_for_export(&raw_png, &cfg).is_err());
    }

    #[test]
    fn screenshot_handles_8k_and_4k_downscale_deterministically() {
        let cfg = ScreenshotCompressionConfig::default();

        let ui_4k = synthetic_ui_rgba(3840, 2160);
        let out_ui4k =
            compress_rgba_for_screenshot(&ui_4k, 3840, 2160, &cfg).expect("compress 4k ui");
        assert_eq!(out_ui4k.format, ImageFormat::Png);
        assert_eq!(out_ui4k.width, 2560);
        assert_eq!(out_ui4k.height, 1440);
        assert!(ImageFormat::Png.validate_magic(&out_ui4k.bytes));

        let ui_8k = synthetic_ui_rgba(7680, 4320);
        let out_8k =
            compress_rgba_for_screenshot(&ui_8k, 7680, 4320, &cfg).expect("compress 8k ui");
        assert_eq!(out_8k.format, ImageFormat::Png);
        assert_eq!(out_8k.width, 2560);
        assert_eq!(out_8k.height, 1440);
        assert!(out_8k.resized);
        assert!(ImageFormat::Png.validate_magic(&out_8k.bytes));
    }
}
