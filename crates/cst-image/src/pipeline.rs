use std::borrow::Cow;
use std::io::Cursor;

use image::{DynamicImage, ImageDecoder, ImageReader, Limits};

use crate::codec::{
    encode_jpeg_420, encode_jpeg_444, encode_png_lossless_balanced, encode_png_lossless_fast,
    encode_png_quantized_balanced, encode_png_quantized_fast, encode_webp_lossless,
    encode_webp_quantized, optimize_png_bytes,
};
use crate::config::{
    CompressedImage, CompressionPreset, ExportCompressionConfig, ImageError, ImageFormat,
    ScreenshotCompressionConfig,
};
use crate::resize::{fit_within_max_edge, resize_rgba_fast, validate_rgba};

/// Step-down long-edge ladder used only by the internal multi-turn LLM context budget guard.
const BUDGET_EDGE_LADDER: &[u32] = &[1920, 1600, 1280, 1024];

fn decode_limits((width, height): (u32, u32), decoded_bytes: u64) -> image::ImageResult<Limits> {
    // Grayscale and RGB expand when converted to the RGBA8 output.
    let rgba_bytes = (u64::from(width) * u64::from(height)).saturating_mul(4);
    let mut limits = Limits::default();
    limits.reserve(decoded_bytes.max(rgba_bytes))?;
    Ok(limits)
}

/// Decodes any supported encoded image into RGBA8 in its display orientation.
pub fn decode_to_rgba(raw: &[u8]) -> Result<(Vec<u8>, u32, u32), ImageError> {
    let mut decoder = ImageReader::new(Cursor::new(raw))
        .with_guessed_format()
        .map_err(|err| ImageError::Decode(err.to_string()))?
        .into_decoder()
        .map_err(|err| ImageError::Decode(err.to_string()))?;
    let decode_error = |err: image::ImageError| ImageError::Decode(err.to_string());
    let limits =
        decode_limits(decoder.dimensions(), decoder.total_bytes()).map_err(decode_error)?;
    decoder.set_limits(limits).map_err(decode_error)?;
    let orientation = decoder.orientation().map_err(decode_error)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(decode_error)?;
    image.apply_orientation(orientation);
    let rgba = image.into_rgba8();
    let (w, h) = rgba.dimensions();
    Ok((rgba.into_raw(), w, h))
}

/// Palette color counts calibrated on real 2K/4K desktop screenshots for indexed PNG / WebP tiers.
const fn preset_palette_colors(preset: CompressionPreset) -> u16 {
    match preset {
        CompressionPreset::Low => 64,
        CompressionPreset::Medium => 160,
        CompressionPreset::High | CompressionPreset::Lossless => 256,
    }
}

/// Compresses raw RGBA8 pixels for screenshots according to `ScreenshotCompressionConfig`.
///
/// Guarantees:
/// - In `Lossless` mode, preserves original captured resolution (ignores `max_edge_px`) and always
///   outputs pixel-exact lossless `PNG` (ignores `format`).
/// - In `Low` / `Medium` / `High` modes, caps long edge to `cfg.max_edge_px` (`1280 / 1920 / 2560`)
///   and runs a single deterministic encode in `cfg.format`.
/// - Always strips redundant metadata and verifies output magic bytes.
pub fn compress_rgba_for_screenshot(
    rgba: &[u8],
    width: u32,
    height: u32,
    raw_cfg: &ScreenshotCompressionConfig,
) -> Result<CompressedImage, ImageError> {
    validate_rgba(rgba, width, height)?;
    let cfg = raw_cfg.normalized();
    let original_bytes = rgba.len();

    if cfg.preset == CompressionPreset::Lossless {
        let bytes = encode_png_lossless_balanced(rgba, width, height)?;
        return finish_image(
            bytes,
            ImageFormat::Png,
            width,
            height,
            original_bytes,
            false,
            false,
        );
    }

    let (cap_w, cap_h) = fit_within_max_edge(width, height, cfg.max_edge_px);
    let resized = cap_w != width || cap_h != height;
    let base_buf: Cow<'_, [u8]> = if resized {
        Cow::Owned(resize_rgba_fast(rgba, width, height, cap_w, cap_h)?)
    } else {
        Cow::Borrowed(rgba)
    };

    let (bytes, quantized) = encode_tier(&base_buf, cap_w, cap_h, cfg.format, cfg.preset)?;
    finish_image(
        bytes,
        cfg.format,
        cap_w,
        cap_h,
        original_bytes,
        quantized,
        resized,
    )
}

/// Decodes an encoded image buffer and runs the screenshot compression pipeline.
pub fn compress_encoded_for_screenshot(
    raw: &[u8],
    cfg: &ScreenshotCompressionConfig,
) -> Result<CompressedImage, ImageError> {
    let (rgba, w, h) = decode_to_rgba(raw)?;
    let mut out = compress_rgba_for_screenshot(&rgba, w, h, cfg)?;
    out.original_bytes = raw.len();
    Ok(out)
}

/// Compresses a rendered session export PNG using the shared 4-tier codec algorithms.
///
/// Unlike screenshots, session export images NEVER resize rendered pages.
pub fn compress_for_export(
    raw_png: &[u8],
    cfg: &ExportCompressionConfig,
) -> Result<CompressedImage, ImageError> {
    if cfg.preset == CompressionPreset::Lossless && cfg.format == ImageFormat::Jpeg {
        return Err(ImageError::Encode(
            "JPEG 不支持无损图像质量，请改用 PNG/WebP 或切换图像质量".to_owned(),
        ));
    }
    let original_bytes = raw_png.len();
    let (rgba, w, h) = decode_to_rgba(raw_png)?;
    match cfg.format {
        ImageFormat::Png => {
            if cfg.preset == CompressionPreset::Lossless {
                let lossless = optimize_png_bytes(raw_png, 1)?;
                return finish_image(
                    lossless,
                    ImageFormat::Png,
                    w,
                    h,
                    original_bytes,
                    false,
                    false,
                );
            }
            let colors = preset_palette_colors(cfg.preset);
            let quantized = encode_png_quantized_balanced(&rgba, w, h, colors)?;
            if quantized.len() < raw_png.len() {
                finish_image(
                    quantized,
                    ImageFormat::Png,
                    w,
                    h,
                    original_bytes,
                    true,
                    false,
                )
            } else {
                let lossless = optimize_png_bytes(raw_png, 1)?;
                if quantized.len() < lossless.len() {
                    finish_image(
                        quantized,
                        ImageFormat::Png,
                        w,
                        h,
                        original_bytes,
                        true,
                        false,
                    )
                } else {
                    finish_image(
                        lossless,
                        ImageFormat::Png,
                        w,
                        h,
                        original_bytes,
                        false,
                        false,
                    )
                }
            }
        }
        ImageFormat::Webp => {
            if cfg.preset == CompressionPreset::Lossless {
                let lossless = encode_webp_lossless(&rgba, w, h)?;
                return finish_image(
                    lossless,
                    ImageFormat::Webp,
                    w,
                    h,
                    original_bytes,
                    false,
                    false,
                );
            }
            let colors = preset_palette_colors(cfg.preset);
            let quantized = encode_webp_quantized(&rgba, w, h, colors)?;
            finish_image(
                quantized,
                ImageFormat::Webp,
                w,
                h,
                original_bytes,
                true,
                false,
            )
        }
        ImageFormat::Jpeg => {
            let bytes = encode_jpeg_tier(&rgba, w, h, cfg.preset)?;
            finish_image(bytes, ImageFormat::Jpeg, w, h, original_bytes, false, false)
        }
    }
}

/// Protective in-memory recompression used only when multi-turn conversation history approaches
/// an upstream provider's `maxRequestBytes` limit. Never mutates persisted session files.
pub fn compress_for_context_budget(
    raw: &[u8],
    mime_type: &str,
    target_bytes: usize,
) -> Result<CompressedImage, ImageError> {
    let format = ImageFormat::from_mime(mime_type).unwrap_or(ImageFormat::Png);
    let (rgba, w, h) = decode_to_rgba(raw)?;
    let (cap_w, cap_h) = fit_within_max_edge(w, h, 1920);
    let initial_resized = cap_w != w || cap_h != h;
    let base_buf: Cow<'_, [u8]> = if initial_resized {
        Cow::Owned(resize_rgba_fast(&rgba, w, h, cap_w, cap_h)?)
    } else {
        Cow::Borrowed(&rgba)
    };
    let mut out = compress_within_budget(
        &base_buf,
        cap_w,
        cap_h,
        raw.len(),
        initial_resized,
        format,
        target_bytes.max(128 * 1024),
    )?;
    out.original_bytes = raw.len();
    Ok(out)
}

fn encode_jpeg_tier(
    rgba: &[u8],
    width: u32,
    height: u32,
    preset: CompressionPreset,
) -> Result<Vec<u8>, ImageError> {
    match preset {
        CompressionPreset::Low => encode_jpeg_420(rgba, width, height, 60),
        CompressionPreset::Medium => encode_jpeg_444(rgba, width, height, 78),
        CompressionPreset::High | CompressionPreset::Lossless => {
            encode_jpeg_444(rgba, width, height, 90)
        }
    }
}

fn encode_tier(
    rgba: &[u8],
    width: u32,
    height: u32,
    format: ImageFormat,
    preset: CompressionPreset,
) -> Result<(Vec<u8>, bool), ImageError> {
    match format {
        ImageFormat::Png => {
            let colors = preset_palette_colors(preset);
            let quantized = encode_png_quantized_balanced(rgba, width, height, colors)?;
            // For tiny images where palette overhead can exceed lossless RGB, pick the smaller one.
            if (width as u64) * (height as u64) <= 512 * 512 {
                let lossless = encode_png_lossless_fast(rgba, width, height)?;
                if lossless.len() < quantized.len() {
                    return Ok((lossless, false));
                }
            }
            Ok((quantized, true))
        }
        ImageFormat::Webp => {
            let colors = preset_palette_colors(preset);
            Ok((encode_webp_quantized(rgba, width, height, colors)?, true))
        }
        ImageFormat::Jpeg => Ok((encode_jpeg_tier(rgba, width, height, preset)?, false)),
    }
}

fn compress_within_budget(
    base_rgba: &[u8],
    base_w: u32,
    base_h: u32,
    original_bytes: usize,
    initial_resized: bool,
    format: ImageFormat,
    target: usize,
) -> Result<CompressedImage, ImageError> {
    let mut best: Option<(Vec<u8>, u32, u32, bool, bool)> = None;

    let mut record_candidate =
        |bytes: Vec<u8>, w: u32, h: u32, quantized: bool, resized: bool| -> bool {
            let len = bytes.len();
            let is_better = best.as_ref().is_none_or(|(b, _, _, _, _)| len < b.len());
            if is_better {
                best = Some((bytes, w, h, quantized, resized));
            }
            len <= target
        };

    let current_long = base_w.max(base_h);
    let mut edges = vec![current_long];
    for &step in BUDGET_EDGE_LADDER {
        if step < current_long {
            edges.push(step);
        }
    }

    for (idx, &edge) in edges.iter().enumerate() {
        let (w, h) = if idx == 0 {
            (base_w, base_h)
        } else {
            fit_within_max_edge(base_w, base_h, edge)
        };
        let resized = initial_resized || idx > 0;
        let frame: Cow<'_, [u8]> = if idx == 0 {
            Cow::Borrowed(base_rgba)
        } else {
            Cow::Owned(resize_rgba_fast(base_rgba, base_w, base_h, w, h)?)
        };

        match format {
            ImageFormat::Png => {
                if idx == 0 {
                    let lossless = encode_png_lossless_fast(&frame, w, h)?;
                    if record_candidate(lossless, w, h, false, resized) {
                        break;
                    }
                }
                let q160 = encode_png_quantized_fast(&frame, w, h, 160)?;
                if record_candidate(q160, w, h, true, resized) {
                    break;
                }
                let q64 = encode_png_quantized_fast(&frame, w, h, 64)?;
                if record_candidate(q64, w, h, true, resized) {
                    break;
                }
            }
            ImageFormat::Webp => {
                if idx == 0 {
                    let lossless = encode_webp_lossless(&frame, w, h)?;
                    if record_candidate(lossless, w, h, false, resized) {
                        break;
                    }
                }
                let mut hit = false;
                for colors in [160u16, 64] {
                    let q = encode_webp_quantized(&frame, w, h, colors)?;
                    if record_candidate(q, w, h, true, resized) {
                        hit = true;
                        break;
                    }
                }
                if hit {
                    break;
                }
            }
            ImageFormat::Jpeg => {
                let mut hit = false;
                for (q, low) in [(78u8, false), (60u8, true)] {
                    let jpg = if low {
                        encode_jpeg_420(&frame, w, h, q)?
                    } else {
                        encode_jpeg_444(&frame, w, h, q)?
                    };
                    if record_candidate(jpg, w, h, false, resized) {
                        hit = true;
                        break;
                    }
                }
                if hit {
                    break;
                }
            }
        }
    }

    let (bytes, w, h, quantized, resized) =
        best.ok_or_else(|| ImageError::Encode("上下文预算重压未产出有效图像结果".to_owned()))?;
    finish_image(bytes, format, w, h, original_bytes, quantized, resized)
}

fn finish_image(
    bytes: Vec<u8>,
    format: ImageFormat,
    width: u32,
    height: u32,
    original_bytes: usize,
    quantized: bool,
    resized: bool,
) -> Result<CompressedImage, ImageError> {
    if !format.validate_magic(&bytes) {
        return Err(ImageError::MagicValidation(format));
    }
    Ok(CompressedImage {
        bytes,
        format,
        mime_type: format.mime_type(),
        width,
        height,
        original_bytes,
        quantized,
        resized,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_expanded_rgba_and_resize_dimensions_before_allocation() {
        assert!(decode_limits((16384, 16384), 16384 * 16384).is_err());
        assert!(decode_limits((1, 1), 1).is_ok());
        assert!(matches!(
            crate::resize_rgba_lanczos3(&[0; 4], 1, 1, u32::MAX, u32::MAX),
            Err(ImageError::InvalidDimensions { .. })
        ));
    }

    #[test]
    fn decode_applies_jpeg_exif_rotation_to_pixels() {
        let img = image::RgbImage::from_fn(16, 8, |x, _| {
            image::Rgb(if x < 8 { [240, 0, 0] } else { [0, 0, 240] })
        });
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95)
            .encode_image(&img)
            .unwrap();
        // APP1 Exif, little-endian TIFF with a single Orientation SHORT (6 = 90° clockwise).
        jpeg.splice(
            2..2,
            *b"\xff\xe1\x00\x22Exif\x00\x00II\x2a\x00\x08\x00\x00\x00\x01\x00\x12\x01\x03\x00\x01\x00\x00\x00\x06\x00\x00\x00\x00\x00\x00\x00",
        );

        let (pixels, w, h) = decode_to_rgba(&jpeg).unwrap();
        assert_eq!((w, h), (8, 16));
        assert!(pixels[0] > 200 && pixels[2] < 40, "top pixel should be red");
        let last = &pixels[pixels.len() - 4..];
        assert!(last[2] > 200 && last[0] < 40, "bottom pixel should be blue");
    }

    #[test]
    fn lossless_png_export_preserves_exact_rgba_including_transparent_pixels() {
        let (w, h) = (32u32, 32u32);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                if (x + y) % 2 == 0 {
                    rgba.extend_from_slice(&[123, 45, 210, 0]);
                } else {
                    rgba.extend_from_slice(&[(x * 7) as u8, (y * 5) as u8, 200, 255]);
                }
            }
        }
        let raw_png = encode_png_lossless_fast(&rgba, w, h).expect("raw png");
        let exported = compress_for_export(
            &raw_png,
            &ExportCompressionConfig {
                format: ImageFormat::Png,
                preset: CompressionPreset::Lossless,
            },
        )
        .expect("lossless export");
        let (decoded, dw, dh) = decode_to_rgba(&exported.bytes).expect("decode exported png");
        assert_eq!((dw, dh), (w, h));
        assert_eq!(decoded, rgba, "lossless PNG must preserve exact RGBA bytes");
    }
}
