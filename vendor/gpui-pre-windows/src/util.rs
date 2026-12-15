use std::sync::OnceLock;

use anyhow::Context;
use gpui_util::ResultExt;
use windows::{
    UI::{
        Color,
        ViewManagement::{UIColorType, UISettings},
    },
    Win32::{
        Foundation::*, Graphics::Dwm::*, Graphics::Gdi::*, System::LibraryLoader::LoadLibraryA,
        UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        UI::WindowsAndMessaging::*,
    },
    core::{BOOL, PCSTR},
};

use crate::*;
use gpui::*;

pub(crate) trait HiLoWord {
    fn hiword(&self) -> u16;
    fn loword(&self) -> u16;
    fn signed_hiword(&self) -> i16;
    fn signed_loword(&self) -> i16;
}

impl HiLoWord for WPARAM {
    fn hiword(&self) -> u16 {
        ((self.0 >> 16) & 0xFFFF) as u16
    }

    fn loword(&self) -> u16 {
        (self.0 & 0xFFFF) as u16
    }

    fn signed_hiword(&self) -> i16 {
        ((self.0 >> 16) & 0xFFFF) as i16
    }

    fn signed_loword(&self) -> i16 {
        (self.0 & 0xFFFF) as i16
    }
}

impl HiLoWord for LPARAM {
    fn hiword(&self) -> u16 {
        ((self.0 >> 16) & 0xFFFF) as u16
    }

    fn loword(&self) -> u16 {
        (self.0 & 0xFFFF) as u16
    }

    fn signed_hiword(&self) -> i16 {
        ((self.0 >> 16) & 0xFFFF) as i16
    }

    fn signed_loword(&self) -> i16 {
        (self.0 & 0xFFFF) as i16
    }
}

pub(crate) unsafe fn get_window_long(hwnd: HWND, nindex: WINDOW_LONG_PTR_INDEX) -> isize {
    #[cfg(target_pointer_width = "64")]
    unsafe {
        GetWindowLongPtrW(hwnd, nindex)
    }
    #[cfg(target_pointer_width = "32")]
    unsafe {
        GetWindowLongW(hwnd, nindex) as isize
    }
}

pub(crate) unsafe fn set_window_long(
    hwnd: HWND,
    nindex: WINDOW_LONG_PTR_INDEX,
    dwnewlong: isize,
) -> isize {
    #[cfg(target_pointer_width = "64")]
    unsafe {
        SetWindowLongPtrW(hwnd, nindex, dwnewlong)
    }
    #[cfg(target_pointer_width = "32")]
    unsafe {
        SetWindowLongW(hwnd, nindex, dwnewlong as i32) as isize
    }
}

pub(crate) fn windows_credentials_target_name(url: &str) -> String {
    format!("zed:url={}", url)
}

#[inline]
fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = (bax * bax + bay * bay).max(1e-6);
    let h = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
    (pax - bax * h).hypot(pay - bay * h)
}

#[inline]
fn sd_capsule(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32, r: f32) -> f32 {
    sd_segment(px, py, ax, ay, bx, by) - r
}

#[inline]
fn sd_round_box(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

/// Evaluates normalized 24×24 signed distance to grab (`closed = false`) or grabbing (`closed = true`) hand.
fn hand_cursor_sdf(x: f32, y: f32, closed: bool) -> (f32, f32) {
    if !closed {
        // Open palm grab hand (4 extended fingers + angled thumb + palm + wrist)
        let palm = sd_round_box(x, y, 12.7, 15.6, 5.1, 4.1, 2.8);
        let wrist = sd_round_box(x, y, 12.6, 19.6, 3.6, 1.8, 1.1);
        let thumb = sd_capsule(x, y, 8.2, 16.5, 4.3, 12.1, 1.6);
        let index = sd_capsule(x, y, 8.5, 12.2, 8.2, 5.2, 1.42);
        let middle = sd_capsule(x, y, 11.4, 11.6, 11.4, 3.8, 1.46);
        let ring = sd_capsule(x, y, 14.3, 12.0, 14.5, 4.9, 1.42);
        let pinky = sd_capsule(x, y, 16.9, 13.0, 17.3, 7.6, 1.32);
        let body = palm
            .min(wrist)
            .min(thumb)
            .min(index)
            .min(middle)
            .min(ring)
            .min(pinky);
        let crease = sd_segment(x, y, 9.9, 11.4, 9.8, 8.2)
            .min(sd_segment(x, y, 12.85, 11.2, 12.85, 7.8))
            .min(sd_segment(x, y, 15.65, 11.8, 15.85, 8.8));
        (body, crease)
    } else {
        // Closed grabbing fist (4 curled knuckles + tucked thumb + compact palm)
        let palm = sd_round_box(x, y, 12.6, 15.1, 4.9, 3.9, 2.7);
        let wrist = sd_round_box(x, y, 12.6, 19.1, 3.5, 1.6, 1.0);
        let thumb = sd_capsule(x, y, 8.4, 16.1, 5.6, 13.0, 1.6);
        let index = sd_capsule(x, y, 8.6, 12.3, 8.6, 9.3, 1.52);
        let middle = sd_capsule(x, y, 11.4, 11.9, 11.4, 8.7, 1.56);
        let ring = sd_capsule(x, y, 14.2, 12.1, 14.2, 9.1, 1.52);
        let pinky = sd_capsule(x, y, 16.7, 12.9, 16.7, 10.3, 1.40);
        let body = palm
            .min(wrist)
            .min(thumb)
            .min(index)
            .min(middle)
            .min(ring)
            .min(pinky);
        let crease = sd_segment(x, y, 10.0, 12.6, 10.0, 9.8)
            .min(sd_segment(x, y, 12.8, 12.4, 12.8, 9.4))
            .min(sd_segment(x, y, 15.5, 12.8, 15.5, 10.0));
        (body, crease)
    }
}

/// Computes cursor bitmap size matched to the monitor currently under the pointer (P2-03).
fn cursor_size_for_pointer_monitor() -> usize {
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_ok() {
        let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
        if !hmon.is_invalid() {
            let mut dpi_x = 0u32;
            let mut dpi_y = 0u32;
            if unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_ok()
                && dpi_x >= 72
            {
                return ((32 * dpi_x + 48) / 96).clamp(24, 96) as usize;
            }
        }
    }
    unsafe { GetSystemMetrics(SM_CXCURSOR) }.clamp(24, 96) as usize
}

/// Synthesizes a DPI-matched ARGB Win32 cursor for `OpenHand` (`grab`) or `ClosedHand` (`grabbing`).
fn create_hand_cursor(closed: bool, size: usize) -> Option<HCURSOR> {
    let size = size.clamp(24, 96);
    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = size as i32;
    bmi.bmiHeader.biHeight = -(size as i32); // top-down DIB
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB.0;

    let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    let hbm_color = unsafe {
        CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0).ok()?
    };
    if bits_ptr.is_null() {
        let _ = unsafe { DeleteObject(hbm_color.into()) };
        return None;
    }

    let pixels = unsafe { std::slice::from_raw_parts_mut(bits_ptr as *mut u32, size * size) };
    let scale = 24.0 / size as f32;
    const SUB: usize = 3;
    const INV_SUB: f32 = 1.0 / SUB as f32;
    const INV_SAMPLES: f32 = 1.0 / (SUB * SUB) as f32;

    for py in 0..size {
        for px in 0..size {
            let mut acc_r = 0.0_f32;
            let mut acc_g = 0.0_f32;
            let mut acc_b = 0.0_f32;
            let mut acc_a = 0.0_f32;
            for sy in 0..SUB {
                for sx in 0..SUB {
                    let ux = (px as f32 + (sx as f32 + 0.5) * INV_SUB) * scale;
                    let uy = (py as f32 + (sy as f32 + 0.5) * INV_SUB) * scale;
                    let (body, crease) = hand_cursor_sdf(ux, uy, closed);
                    let (sr, sg, sb, sa) = if body <= 0.0 {
                        // Crisp white hand interior with subtle dark finger separation lines
                        if crease <= 0.42 && body <= -0.35 {
                            (24.0, 24.0, 28.0, 1.0)
                        } else {
                            (255.0, 255.0, 255.0, 1.0)
                        }
                    } else if body <= 1.15 {
                        // Crisp dark outline matching Windows cursor visibility on both light & dark themes
                        (18.0, 18.0, 22.0, 1.0)
                    } else {
                        // Soft subtle drop shadow underneath
                        let (sh_body, _) = hand_cursor_sdf(ux - 0.45, uy - 0.8, closed);
                        if sh_body <= 1.35 {
                            let falloff = (1.0 - (sh_body - 0.5).max(0.0) / 0.85).clamp(0.0, 1.0);
                            (0.0, 0.0, 0.0, 0.28 * falloff)
                        } else {
                            (0.0, 0.0, 0.0, 0.0)
                        }
                    };
                    acc_r += sr * sa;
                    acc_g += sg * sa;
                    acc_b += sb * sa;
                    acc_a += sa;
                }
            }
            let a = (acc_a * INV_SAMPLES).clamp(0.0, 1.0);
            if a <= 1e-4 {
                pixels[py * size + px] = 0;
            } else {
                let r = ((acc_r * INV_SAMPLES) / a).clamp(0.0, 255.0).round() as u32;
                let g = ((acc_g * INV_SAMPLES) / a).clamp(0.0, 255.0).round() as u32;
                let b = ((acc_b * INV_SAMPLES) / a).clamp(0.0, 255.0).round() as u32;
                let a_u8 = (a * 255.0).round() as u32;
                pixels[py * size + px] = (a_u8 << 24) | (r << 16) | (g << 8) | b;
            }
        }
    }

    // Explicit zero-filled 1-bit AND mask (row stride aligned to 16-bit word boundary)
    // so Windows alpha-blends purely via the 32-bit BGRA color DIB with deterministic bits (P2-03).
    let mask_stride = ((size + 15) / 16) * 2;
    let zero_mask = vec![0u8; mask_stride * size];
    let hbm_mask = unsafe {
        CreateBitmap(
            size as i32,
            size as i32,
            1,
            1,
            Some(zero_mask.as_ptr() as *const std::ffi::c_void),
        )
    };
    if hbm_mask.is_invalid() {
        let _ = unsafe { DeleteObject(hbm_color.into()) };
        return None;
    }

    let hotspot = (size / 2) as u32;
    let info = ICONINFO {
        fIcon: BOOL(0),
        xHotspot: hotspot,
        yHotspot: hotspot,
        hbmMask: hbm_mask,
        hbmColor: hbm_color,
    };
    let hicon = unsafe { CreateIconIndirect(&info) }.ok();
    let _ = unsafe { DeleteObject(hbm_color.into()) };
    let _ = unsafe { DeleteObject(hbm_mask.into()) };
    hicon.map(|icon| HCURSOR(icon.0))
}

pub(crate) fn load_cursor(style: CursorStyle) -> Option<HCURSOR> {
    static ARROW: OnceLock<SafeCursor> = OnceLock::new();
    static IBEAM: OnceLock<SafeCursor> = OnceLock::new();
    static CROSS: OnceLock<SafeCursor> = OnceLock::new();
    static HAND: OnceLock<SafeCursor> = OnceLock::new();
    static HAND_CACHE: OnceLock<parking_lot::Mutex<Vec<(bool, usize, SafeCursor)>>> =
        OnceLock::new();
    static SIZEWE: OnceLock<SafeCursor> = OnceLock::new();
    static SIZENS: OnceLock<SafeCursor> = OnceLock::new();
    static SIZENWSE: OnceLock<SafeCursor> = OnceLock::new();
    static SIZENESW: OnceLock<SafeCursor> = OnceLock::new();
    static NO: OnceLock<SafeCursor> = OnceLock::new();

    if matches!(style, CursorStyle::OpenHand | CursorStyle::ClosedHand) {
        let closed = style == CursorStyle::ClosedHand;
        let size = cursor_size_for_pointer_monitor();
        let cache = HAND_CACHE.get_or_init(|| parking_lot::Mutex::new(Vec::new()));
        let mut guard = cache.lock();
        if let Some((_, _, cached)) = guard.iter().find(|(c, sz, _)| *c == closed && *sz == size) {
            return Some(**cached);
        }
        if guard.len() >= 12
            && let Some((_, _, nearest)) = guard
                .iter()
                .filter(|(c, _, _)| *c == closed)
                .min_by_key(|(_, sz, _)| sz.abs_diff(size))
        {
            return Some(**nearest);
        }
        if let Some(created) = create_hand_cursor(closed, size) {
            let safe: SafeCursor = created.into();
            guard.push((closed, size, safe));
            return Some(created);
        }
        drop(guard);
        return Some(
            *(*HAND.get_or_init(|| {
                HCURSOR(
                    unsafe {
                        LoadImageW(
                            None,
                            IDC_HAND,
                            IMAGE_CURSOR,
                            0,
                            0,
                            LR_DEFAULTSIZE | LR_SHARED,
                        )
                    }
                    .log_err()
                    .unwrap_or_default()
                    .0,
                )
                .into()
            })),
        );
    }

    let (lock, name) = match style {
        CursorStyle::IBeam | CursorStyle::IBeamCursorForVerticalLayout => (&IBEAM, IDC_IBEAM),
        CursorStyle::Crosshair => (&CROSS, IDC_CROSS),
        CursorStyle::PointingHand | CursorStyle::DragLink => (&HAND, IDC_HAND),
        CursorStyle::ResizeLeft
        | CursorStyle::ResizeRight
        | CursorStyle::ResizeLeftRight
        | CursorStyle::ResizeColumn => (&SIZEWE, IDC_SIZEWE),
        CursorStyle::ResizeUp
        | CursorStyle::ResizeDown
        | CursorStyle::ResizeUpDown
        | CursorStyle::ResizeRow => (&SIZENS, IDC_SIZENS),
        CursorStyle::ResizeUpLeftDownRight => (&SIZENWSE, IDC_SIZENWSE),
        CursorStyle::ResizeUpRightDownLeft => (&SIZENESW, IDC_SIZENESW),
        CursorStyle::OperationNotAllowed => (&NO, IDC_NO),
        _ => (&ARROW, IDC_ARROW),
    };
    Some(
        *(*lock.get_or_init(|| {
            HCURSOR(
                unsafe { LoadImageW(None, name, IMAGE_CURSOR, 0, 0, LR_DEFAULTSIZE | LR_SHARED) }
                    .log_err()
                    .unwrap_or_default()
                    .0,
            )
            .into()
        })),
    )
}

/// This function is used to configure the dark mode for the window built-in title bar.
pub(crate) fn configure_dwm_dark_mode(hwnd: HWND, appearance: WindowAppearance) {
    let dark_mode_enabled: BOOL = match appearance {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => true.into(),
        WindowAppearance::Light | WindowAppearance::VibrantLight => false.into(),
    };
    let value = &dark_mode_enabled as *const BOOL as _;
    let size = std::mem::size_of::<BOOL>() as u32;
    let result = unsafe { DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, value, size) };
    let result = match result {
        Err(error) if error.code() == E_INVALIDARG => {
            // Some Windows 10 builds recognize the undocumented attribute 19.
            const LEGACY_IMMERSIVE_DARK_MODE: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(19);
            unsafe { DwmSetWindowAttribute(hwnd, LEGACY_IMMERSIVE_DARK_MODE, value, size) }
        }
        result => result,
    };
    if !matches!(&result, Err(error) if error.code() == E_INVALIDARG) {
        result.log_err();
    }
}

#[inline]
pub(crate) fn logical_point(x: f32, y: f32, scale_factor: f32) -> Point<Pixels> {
    Point {
        x: px(x / scale_factor),
        y: px(y / scale_factor),
    }
}

// https://learn.microsoft.com/en-us/windows/apps/desktop/modernize/apply-windows-themes
#[inline]
pub(crate) fn system_appearance() -> Result<WindowAppearance> {
    let ui_settings = UISettings::new()?;
    let foreground_color = ui_settings.GetColorValue(UIColorType::Foreground)?;
    // If the foreground is light, then is_color_light will evaluate to true,
    // meaning Dark mode is enabled.
    if is_color_light(&foreground_color) {
        Ok(WindowAppearance::Dark)
    } else {
        Ok(WindowAppearance::Light)
    }
}

#[inline(always)]
fn is_color_light(color: &Color) -> bool {
    ((5 * color.G as u32) + (2 * color.R as u32) + color.B as u32) > (8 * 128)
}

pub(crate) fn with_dll_library<R, F>(dll_name: PCSTR, f: F) -> Result<R>
where
    F: FnOnce(HMODULE) -> Result<R>,
{
    let library = unsafe {
        LoadLibraryA(dll_name).with_context(|| format!("Loading dll: {}", dll_name.display()))?
    };
    let result = f(library);
    unsafe {
        FreeLibrary(library)
            .with_context(|| format!("Freeing dll: {}", dll_name.display()))
            .log_err();
    }
    result
}
