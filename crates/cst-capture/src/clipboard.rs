use crate::config::CaptureError;

/// Writes an image to the system clipboard (both `CF_DIB` and registered `"PNG"` format on Windows)
/// from a unified pixel source so pasting yields identical dimensions across browsers, WeChat, Word,
/// Paint, and CST Pilot itself.
pub fn write_image_to_clipboard(
    png_bytes: Option<&[u8]>,
    rgba: &[u8],
    width: u32,
    height: u32,
) -> Result<(), CaptureError> {
    #[cfg(windows)]
    {
        let encoded;
        let png = match png_bytes.filter(|p| !p.is_empty()) {
            Some(bytes) => bytes,
            None => {
                encoded = cst_image::encode_png_lossless(rgba, width, height, 1)?;
                &encoded
            }
        };
        win_clipboard::write_image(None, Some(png), rgba, width, height)
    }
    #[cfg(not(windows))]
    {
        let _ = (png_bytes, rgba, width, height);
        Err(CaptureError::Clipboard(
            "剪贴板写入仅支持 Windows".to_owned(),
        ))
    }
}

/// Compresses an RGBA8 image through the shared 2K-capped screenshot pipeline and writes BOTH
/// `CF_DIB` and `PNG` from that exact same compressed pixel source (`D4`).
pub fn write_screenshot_to_clipboard(
    rgba: &[u8],
    width: u32,
    height: u32,
    compression: &cst_image::ScreenshotCompressionConfig,
) -> Result<cst_image::CompressedImage, CaptureError> {
    let compressed = clipboard_png(rgba, width, height, compression)?;
    let pixels = clipboard_pixels(&compressed, rgba, width, height)?;
    write_image_to_clipboard(
        Some(&compressed.bytes),
        &pixels,
        compressed.width,
        compressed.height,
    )?;
    Ok(compressed)
}

fn clipboard_png(
    rgba: &[u8],
    width: u32,
    height: u32,
    compression: &cst_image::ScreenshotCompressionConfig,
) -> Result<cst_image::CompressedImage, CaptureError> {
    let mut png_cfg = compression.normalized();
    // Always produce a crisp 2K-capped PNG for clipboard `"PNG"` format + matching DIB dimensions.
    png_cfg.format = cst_image::ImageFormat::Png;
    Ok(cst_image::compress_rgba_for_screenshot(
        rgba, width, height, &png_cfg,
    )?)
}

fn clipboard_pixels<'a>(
    compressed: &cst_image::CompressedImage,
    rgba: &'a [u8],
    width: u32,
    height: u32,
) -> Result<std::borrow::Cow<'a, [u8]>, CaptureError> {
    if compressed.quantized
        || compressed.resized
        || (compressed.width, compressed.height) != (width, height)
    {
        let (decoded, w, h) = cst_image::decode_to_rgba(&compressed.bytes)?;
        if (w, h) != (compressed.width, compressed.height) {
            return Err(CaptureError::Clipboard("PNG 尺寸不一致".into()));
        }
        Ok(std::borrow::Cow::Owned(decoded))
    } else {
        Ok(std::borrow::Cow::Borrowed(rgba))
    }
}

#[cfg(windows)]
pub(crate) fn write_screenshot_with_owner(
    owner: windows::Win32::Foundation::HWND,
    rgba: &[u8],
    width: u32,
    height: u32,
    compression: &cst_image::ScreenshotCompressionConfig,
) -> Result<(), CaptureError> {
    let compressed = clipboard_png(rgba, width, height, compression)?;
    let pixels = clipboard_pixels(&compressed, rgba, width, height)?;
    win_clipboard::write_image(
        Some(owner),
        Some(&compressed.bytes),
        &pixels,
        compressed.width,
        compressed.height,
    )
}

#[cfg(test)]
#[test]
fn same_size_quantization_matches_clipboard_png() {
    let pixels: Vec<u8> = (0..64u8)
        .flat_map(|y| (0..64u8).flat_map(move |x| [4 * x, 4 * y, 4 * (x ^ y), 255]))
        .collect();
    let cfg = cst_image::ScreenshotCompressionConfig {
        preset: cst_image::CompressionPreset::Medium,
        ..Default::default()
    };
    let png = clipboard_png(&pixels, 64, 64, &cfg).unwrap();
    assert!(png.quantized && !png.resized);
    let dib = clipboard_pixels(&png, &pixels, 64, 64).unwrap();
    assert_eq!(
        dib.as_ref(),
        cst_image::decode_to_rgba(&png.bytes).unwrap().0
    );
    assert_ne!(dib.as_ref(), pixels);
}

#[cfg(windows)]
mod win_clipboard {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
    use windows::Win32::Graphics::Gdi::{BI_RGB, BITMAPINFOHEADER};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
    };
    use windows::core::PCWSTR;

    use crate::config::CaptureError;

    const CF_DIB: u32 = 8;

    /// RAII guard for movable `HGLOBAL` blocks before ownership transfers to `SetClipboardData`.
    struct GlobalMemGuard(Option<HGLOBAL>);

    impl GlobalMemGuard {
        fn alloc_and_copy(data: &[u8]) -> Result<Self, CaptureError> {
            // SAFETY: Allocates movable global memory of `data.len()` bytes.
            let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE, data.len()) }
                .map_err(|e| CaptureError::Clipboard(format!("GlobalAlloc 失败：{e}")))?;
            let guard = Self(Some(hmem));
            // SAFETY: `hmem` is valid and exclusively owned by `guard`.
            let ptr = unsafe { GlobalLock(hmem) };
            if ptr.is_null() {
                return Err(CaptureError::Clipboard("GlobalLock 返回空指针".to_owned()));
            }
            // SAFETY: `ptr` points to at least `data.len()` writable bytes and does not overlap `data`.
            unsafe {
                std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast::<u8>(), data.len());
                let _ = GlobalUnlock(hmem);
            }
            Ok(guard)
        }

        fn into_clipboard(mut self, format: u32) -> Result<(), CaptureError> {
            let hmem = self
                .0
                .expect("GlobalMemGuard always holds an allocation before transfer");
            // SAFETY: Clipboard is open and owned by a valid HWND; on success the OS assumes ownership.
            unsafe { SetClipboardData(format, Some(HANDLE(hmem.0))) }
                .map_err(|e| CaptureError::Clipboard(format!("SetClipboardData 失败：{e}")))?;
            // Ownership successfully transferred to Windows clipboard; disarm free-on-drop.
            self.0 = None;
            Ok(())
        }
    }

    impl Drop for GlobalMemGuard {
        fn drop(&mut self) {
            if let Some(hmem) = self.0.take() {
                // SAFETY: Allocation was never handed to the OS clipboard and is freed once.
                unsafe {
                    let _ = GlobalFree(Some(hmem));
                }
            }
        }
    }

    struct TempOwnerWindow(Option<HWND>);

    impl TempOwnerWindow {
        fn create() -> Result<Self, CaptureError> {
            let cls: Vec<u16> = OsStr::new("STATIC").encode_wide().chain([0]).collect();
            // SAFETY: Creating a thread-local message-only STATIC window as valid clipboard owner.
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    PCWSTR(cls.as_ptr()),
                    PCWSTR::null(),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    None,
                    None,
                )
            }
            .map_err(|e| CaptureError::Clipboard(format!("无法创建剪贴板宿主窗口：{e}")))?;
            Ok(Self(Some(hwnd)))
        }

        fn hwnd(&self) -> HWND {
            self.0.unwrap_or_default()
        }
    }

    impl Drop for TempOwnerWindow {
        fn drop(&mut self) {
            if let Some(hwnd) = self.0.take() {
                // SAFETY: `hwnd` was created on this thread above and is destroyed once after CloseClipboard.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
        }
    }

    pub(super) fn write_image(
        caller_owner: Option<HWND>,
        png_bytes: Option<&[u8]>,
        rgba: &[u8],
        width: u32,
        height: u32,
    ) -> Result<(), CaptureError> {
        let expected_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| CaptureError::Clipboard("剪贴板图像尺寸溢出".to_owned()))?;
        if width == 0 || height == 0 || rgba.len() != expected_len {
            return Err(CaptureError::Clipboard(
                "剪贴板图像尺寸或缓冲区无效".to_owned(),
            ));
        }

        let hdr_size = std::mem::size_of::<BITMAPINFOHEADER>();
        let mut dib = Vec::with_capacity(hdr_size + rgba.len());
        let header = BITMAPINFOHEADER {
            biSize: hdr_size as u32,
            biWidth: width as i32,
            biHeight: height as i32, // positive = bottom-up DIB (widest app compatibility)
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: rgba.len() as u32,
            ..Default::default()
        };
        // SAFETY: `BITMAPINFOHEADER` is plain old data with all fields initialized via `Default`.
        let hdr_bytes = unsafe {
            std::slice::from_raw_parts((&header as *const BITMAPINFOHEADER).cast::<u8>(), hdr_size)
        };
        dib.extend_from_slice(hdr_bytes);
        let row_len = (width as usize) * 4;
        for row in (0..height as usize).rev() {
            let start = row * row_len;
            let (pixels, _) = rgba[start..start + row_len].as_chunks::<4>();
            for px in pixels {
                dib.push(px[2]); // B
                dib.push(px[1]); // G
                dib.push(px[0]); // R
                dib.push(px[3]); // A
            }
        }

        let png = png_bytes
            .filter(|p| !p.is_empty())
            .ok_or_else(|| CaptureError::Clipboard("缺少 PNG 数据".into()))?;
        let name: Vec<u16> = OsStr::new("PNG").encode_wide().chain([0]).collect();
        // SAFETY: `name` is NUL-terminated and remains live for this call.
        let png_format = unsafe { RegisterClipboardFormatW(PCWSTR(name.as_ptr())) };
        if png_format == 0 {
            return Err(CaptureError::Clipboard("注册 PNG 格式失败".into()));
        }
        // Prepare BOTH global memory allocations before opening/emptying the clipboard so any
        // preparation error preserves existing clipboard contents untouched (P2-06).
        let dib_guard = GlobalMemGuard::alloc_and_copy(&dib)?;
        let png_guard = GlobalMemGuard::alloc_and_copy(png)?;

        // Always open clipboard with a valid non-NULL owner window per `EmptyClipboard` / `SetClipboardData` contract.
        let temp_owner = if caller_owner.is_some_and(|h| !h.0.is_null()) {
            None
        } else {
            Some(TempOwnerWindow::create()?)
        };
        let owner = caller_owner
            .filter(|h| !h.0.is_null())
            .unwrap_or_else(|| temp_owner.as_ref().expect("created above").hwnd());

        let mut opened = false;
        for _ in 0..8 {
            // SAFETY: `owner` is a live HWND created on this thread.
            if unsafe { OpenClipboard(Some(owner)) }.is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(12));
        }
        if !opened {
            return Err(CaptureError::Clipboard(
                "系统剪贴板正被其他程序占用".to_owned(),
            ));
        }

        let res = (|| {
            // SAFETY: Clipboard is open and associated with non-NULL `owner`.
            unsafe {
                EmptyClipboard()
                    .map_err(|e| CaptureError::Clipboard(format!("EmptyClipboard 失败：{e}")))?;
            }
            // Place highest-fidelity compressed `"PNG"` first so format-enumerating readers
            // (including GPUI, Chromium, Office) pick PNG directly, while legacy Win32 consumers
            // requesting `CF_DIB` still get matching bitmap pixels.
            png_guard.into_clipboard(png_format)?;
            dib_guard.into_clipboard(CF_DIB).map_err(|e| {
                CaptureError::Clipboard(format!("剪贴板仅完成 PNG 写入，DIB 写入失败：{e}"))
            })
        })();

        // SAFETY: Always close the opened clipboard before destroying any transient owner window.
        unsafe {
            let _ = CloseClipboard();
        }
        drop(temp_owner);
        res
    }
}

#[cfg(all(test, windows))]
mod prep_tests {
    use super::*;

    #[test]
    fn write_image_rejects_missing_png_and_bad_dimensions_before_touching_clipboard() {
        let rgba = vec![255u8; 4 * 4 * 4];
        let err = win_clipboard::write_image(None, None, &rgba, 4, 4).unwrap_err();
        assert!(err.to_string().contains("PNG"));

        let empty_err = win_clipboard::write_image(None, Some(&[]), &rgba, 4, 4).unwrap_err();
        assert!(empty_err.to_string().contains("PNG"));

        let dim_err =
            win_clipboard::write_image(None, Some(b"\x89PNG\r\n\x1a\n"), &rgba, 0, 4).unwrap_err();
        assert!(dim_err.to_string().contains("尺寸"));

        let short_err =
            win_clipboard::write_image(None, Some(b"\x89PNG\r\n\x1a\n"), &[0u8; 8], 4, 4)
                .unwrap_err();
        assert!(short_err.to_string().contains("缓冲区"));
    }
}
