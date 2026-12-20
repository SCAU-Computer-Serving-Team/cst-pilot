use fast_image_resize::images::{Image as FirImage, ImageRef as FirImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};

use crate::codec::is_fully_opaque;
use crate::config::ImageError;

/// Computes scaled `(width, height)` fitting within `max_edge` while preserving aspect ratio.
/// Never upscales.
pub fn fit_within_max_edge(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    if width == 0 || height == 0 || max_edge == 0 {
        return (width, height);
    }
    let long = width.max(height);
    if long <= max_edge {
        return (width, height);
    }
    let scale = f64::from(max_edge) / f64::from(long);
    let new_w = ((f64::from(width) * scale).round() as u32).max(1);
    let new_h = ((f64::from(height) * scale).round() as u32).max(1);
    (new_w, new_h)
}

/// Resizes an RGBA8 pixel buffer using SIMD-accelerated Lanczos3 filtering (zero-copy source,
/// skipping alpha premultiplication when opaque, parallel stripe execution for 4K/8K frames).
pub fn resize_rgba_lanczos3(
    rgba: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Result<Vec<u8>, ImageError> {
    resize_rgba_with_filter(rgba, src_w, src_h, dst_w, dst_h, FilterType::Lanczos3)
}

/// Fast sharp downscaler (`CatmullRom` 4-tap bicubic, zero-copy source, parallel stripe SIMD)
/// tuned for high-DPI 4K/8K desktop screenshots with crisp UI typography.
pub(crate) fn resize_rgba_fast(
    rgba: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Result<Vec<u8>, ImageError> {
    resize_rgba_with_filter(rgba, src_w, src_h, dst_w, dst_h, FilterType::CatmullRom)
}

fn resize_rgba_with_filter(
    rgba: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    filter: FilterType,
) -> Result<Vec<u8>, ImageError> {
    validate_rgba(rgba, src_w, src_h)?;
    if dst_w == 0 || dst_h == 0 || u64::from(dst_w) * u64::from(dst_h) > (isize::MAX as u64) / 4 {
        return Err(ImageError::InvalidDimensions {
            width: dst_w,
            height: dst_h,
        });
    }
    if src_w == dst_w && src_h == dst_h {
        return Ok(rgba.to_vec());
    }

    let use_alpha = !is_fully_opaque(rgba);
    let src_ref = FirImageRef::new(src_w, src_h, rgba, PixelType::U8x4)
        .map_err(|e| ImageError::Resize(e.to_string()))?;

    let src_pixels = (src_w as usize).saturating_mul(src_h as usize);
    let workers = if src_pixels >= 1_500_000 && dst_h >= 64 {
        std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 8))
            .unwrap_or(4)
            .min((dst_h / 32) as usize)
    } else {
        1
    };

    if workers <= 1 {
        let mut dst = FirImage::new(dst_w, dst_h, PixelType::U8x4);
        let mut resizer = Resizer::new();
        let options = ResizeOptions::new()
            .resize_alg(ResizeAlg::Convolution(filter))
            .use_alpha(use_alpha);
        resizer
            .resize(&src_ref, &mut dst, Some(&options))
            .map_err(|e| ImageError::Resize(e.to_string()))?;
        return Ok(dst.into_vec());
    }

    let dst_row_bytes = (dst_w as usize) * 4;
    let mut dst_buf = vec![0u8; dst_row_bytes * (dst_h as usize)];
    let rows_per_band = (dst_h as usize).div_ceil(workers);
    let scale_y = f64::from(src_h) / f64::from(dst_h);

    let first_err: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
    std::thread::scope(|scope| {
        for (band_idx, band_slice) in dst_buf
            .chunks_mut(rows_per_band * dst_row_bytes)
            .enumerate()
        {
            let y0 = (band_idx * rows_per_band) as u32;
            let band_h = (band_slice.len() / dst_row_bytes) as u32;
            if band_h == 0 {
                continue;
            }
            let src_top = f64::from(y0) * scale_y;
            let src_band_h = (f64::from(band_h) * scale_y).min(f64::from(src_h) - src_top);
            let err_ref = &first_err;
            scope.spawn(move || {
                let mut resizer = Resizer::new();
                let options = ResizeOptions::new()
                    .resize_alg(ResizeAlg::Convolution(filter))
                    .use_alpha(use_alpha)
                    .crop(0.0, src_top, f64::from(src_w), src_band_h.max(1.0));
                let res = FirImage::from_slice_u8(dst_w, band_h, band_slice, PixelType::U8x4)
                    .map_err(|e| e.to_string())
                    .and_then(|mut dst_band| {
                        resizer
                            .resize(&src_ref, &mut dst_band, Some(&options))
                            .map_err(|e| e.to_string())
                    });
                if let Err(msg) = res {
                    let mut guard = err_ref.lock().unwrap();
                    if guard.is_none() {
                        *guard = Some(msg);
                    }
                }
            });
        }
    });

    if let Some(err) = first_err.into_inner().unwrap() {
        return Err(ImageError::Resize(err));
    }
    Ok(dst_buf)
}

pub(crate) fn validate_rgba(rgba: &[u8], width: u32, height: u32) -> Result<(), ImageError> {
    if width == 0 || height == 0 {
        return Err(ImageError::InvalidDimensions { width, height });
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or(ImageError::InvalidDimensions { width, height })?;
    if rgba.len() != expected {
        return Err(ImageError::BufferLengthMismatch {
            expected,
            actual: rgba.len(),
        });
    }
    Ok(())
}
