#![cfg_attr(not(windows), allow(dead_code))]

use std::path::Path;

use crate::config::{CaptureError, CaptureSettings, RegionCaptureMode};
use crate::screen::{CapturedFrame, WindowRectInfo};

/// Result returned when the interactive region selection & annotation overlay closes.
#[derive(Debug)]
pub enum OverlayOutcome {
    /// User completed region selection (for `ReturnForComposer` mode).
    Completed {
        rgba: Vec<u8>,
        width: u32,
        height: u32,
        /// Selection center in virtual screen coordinates.
        selection_center: (i32, i32),
        /// Preserved for compatibility; always `false` under simplified F1/scissors flow.
        attach_env: bool,
    },
    /// User completed F1 copy (`Ctrl+C`, `Enter`, double-click, or "复制") and image was copied to clipboard.
    CopiedOnly,
    /// User cancelled via `Esc`, right-click, or Cancel button.
    Cancelled,
}

/// Pure helper computing an inflated dirty rectangle guaranteed to cover borders, AA fringes,
/// elevation shadows, and resize handles so pointer motion never leaves trails on high-DPI screens.
pub(crate) fn inflate_bounds(
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    pad: i32,
) -> (i32, i32, i32, i32) {
    let p = pad.max(0);
    (left - p, top - p, right + p, bottom + p)
}

pub(crate) type RectBox = (i32, i32, i32, i32);

#[inline]
pub(crate) fn boxes_intersect(a: RectBox, b: RectBox) -> bool {
    a.0 < b.2 && a.2 > b.0 && a.1 < b.3 && a.3 > b.1
}

/// Exact set-difference `a \ b` partitioned into at most 4 disjoint non-empty rectangles.
pub(crate) fn subtract_rect_box(a: RectBox, b: RectBox) -> Vec<RectBox> {
    let (al, at, ar, ab) = a;
    if ar <= al || ab <= at {
        return Vec::new();
    }
    let (bl, bt, br, bb) = b;
    let il = al.max(bl);
    let it = at.max(bt);
    let ir = ar.min(br);
    let ib = ab.min(bb);
    if ir <= il || ib <= it {
        return vec![a];
    }
    let mut out = Vec::with_capacity(4);
    if at < it {
        out.push((al, at, ar, it));
    }
    if ib < ab {
        out.push((al, ib, ar, ab));
    }
    if al < il {
        out.push((al, it, il, ib));
    }
    if ir < ar {
        out.push((ir, it, ar, ib));
    }
    out
}

/// Decomposes a selection/hover rectangle's border + handle perimeter into at most 4 thin
/// strips (or 1 inflated box if tiny), avoiding interior pixel copies on 4K/8K screens.
pub(crate) fn border_strip_boxes(r: RectBox, in_pad: i32, out_pad: i32) -> Vec<RectBox> {
    let (l, t, right, b) = r;
    if right <= l || b <= t {
        return Vec::new();
    }
    let inp = in_pad.max(1);
    let outp = out_pad.max(0);
    let ol = l - outp;
    let ot = t - outp;
    let or = right + outp;
    let ob = b + outp;
    let il = l + inp;
    let it = t + inp;
    let ir = right - inp;
    let ib = b - inp;
    if ir <= il || ib <= it {
        return vec![(ol, ot, or, ob)];
    }
    vec![
        (ol, ot, or, it),
        (ol, ib, or, ob),
        (ol, it, il, ib),
        (ir, it, or, ib),
    ]
}

/// Computes minimal dirty rectangles when transitioning the bright region from `prev` to `cur`
/// (including border & resize-handle strips), skipping the unchanged intersection `prev ∩ cur`.
pub(crate) fn diff_bright_region_boxes(
    prev: Option<RectBox>,
    cur: Option<RectBox>,
    border_in_pad: i32,
    border_out_pad: i32,
    handles_changed: bool,
) -> Vec<RectBox> {
    let mut out = Vec::with_capacity(16);
    match (prev, cur) {
        (None, None) => {}
        (Some(p), None) => {
            out.push(inflate_bounds(p.0, p.1, p.2, p.3, border_out_pad));
        }
        (None, Some(c)) => {
            out.push(inflate_bounds(c.0, c.1, c.2, c.3, border_out_pad));
        }
        (Some(p), Some(c)) if p == c => {
            if handles_changed {
                out.extend(border_strip_boxes(c, border_in_pad, border_out_pad));
            }
        }
        (Some(p), Some(c)) => {
            out.extend(subtract_rect_box(p, c));
            out.extend(subtract_rect_box(c, p));
            out.extend(border_strip_boxes(p, border_in_pad, border_out_pad));
            out.extend(border_strip_boxes(c, border_in_pad, border_out_pad));
        }
    }
    out
}

/// Clamps and merges overlapping/adjacent dirty rectangles only when doing so adds <= 25% area
/// bloat, preventing perpendicular border strips from collapsing into a full-screen 8K transfer.
pub(crate) fn compact_dirty_boxes(rects: &[RectBox], max_w: i32, max_h: i32) -> Vec<RectBox> {
    let mut out: Vec<RectBox> = Vec::with_capacity(rects.len());
    for &(l, t, r, b) in rects {
        let cl = l.clamp(0, max_w);
        let ct = t.clamp(0, max_h);
        let cr = r.clamp(cl, max_w);
        let cb = b.clamp(ct, max_h);
        if cr <= cl || cb <= ct {
            continue;
        }
        let mut merged = false;
        for existing in &mut out {
            let (el, et, er, eb) = *existing;
            let touches = cl <= er && cr >= el && ct <= eb && cb >= et;
            if touches {
                let ul = el.min(cl);
                let ut = et.min(ct);
                let ur = er.max(cr);
                let ub = eb.max(cb);
                let area_e = i64::from(er - el) * i64::from(eb - et);
                let area_c = i64::from(cr - cl) * i64::from(cb - ct);
                let area_u = i64::from(ur - ul) * i64::from(ub - ut);
                let sum = area_e + area_c;
                if area_u <= sum + sum / 4 {
                    *existing = (ul, ut, ur, ub);
                    merged = true;
                    break;
                }
            }
        }
        if !merged {
            out.push((cl, ct, cr, cb));
        }
    }
    out
}

/// Runs the interactive F1 freeze-and-annotate overlay with default `CopyToClipboard` mode.
pub fn run_f1_overlay(
    frame: &CapturedFrame,
    windows: &[WindowRectInfo],
    settings: &CaptureSettings,
    fonts_dir: Option<&Path>,
) -> Result<OverlayOutcome, CaptureError> {
    run_f1_overlay_with_options(
        frame,
        windows,
        settings,
        RegionCaptureMode::CopyToClipboard,
        false,
        fonts_dir,
    )
}

/// Runs the interactive freeze-and-annotate overlay synchronously on the calling thread.
///
/// Hosts directly inside `cst-server.exe --overlay` (high-integrity Admin process when elevated,
/// able to capture Admin windows and hide/restore the Medium-IL desktop window) or inside
/// `cst-pilot.exe` when delegated.
pub fn run_f1_overlay_with_options(
    frame: &CapturedFrame,
    windows: &[WindowRectInfo],
    settings: &CaptureSettings,
    mode: RegionCaptureMode,
    dark_mode: bool,
    fonts_dir: Option<&Path>,
) -> Result<OverlayOutcome, CaptureError> {
    #[cfg(windows)]
    {
        win_overlay::run_overlay(frame, windows, settings, mode, dark_mode, fonts_dir)
    }
    #[cfg(not(windows))]
    {
        let _ = (frame, windows, settings, mode, dark_mode, fonts_dir);
        Err(CaptureError::GraphicsUnavailable(
            "F1 框选叠加层仅支持 Windows".to_owned(),
        ))
    }
}

#[cfg(windows)]
mod win_overlay {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use cst_image::ScreenshotCompressionConfig;
    use windows::Win32::Foundation::{
        COLORREF, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{
        AddFontMemResourceEx, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt,
        CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection, CreateFontW,
        CreateSolidBrush, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER, DT_LEFT, DT_NOCLIP,
        DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, EndPaint, FW_MEDIUM,
        FW_NORMAL, FW_SEMIBOLD, GdiFlush, GetTextExtentPoint32W, HBITMAP, HBRUSH, HDC, HFONT,
        InvalidateRect, OUT_DEFAULT_PRECIS, PAINTSTRUCT, RemoveFontMemResourceEx, SRCCOPY,
        SelectObject, SetBkColor, SetBkMode, SetTextColor, TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_CONTROL, VK_ESCAPE, VK_RETURN,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CS_DBLCLKS, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EN_CHANGE,
        ES_AUTOHSCROLL, ES_LEFT, GWLP_USERDATA, GetCursorPos, GetMessageW, GetWindowLongPtrW,
        GetWindowTextW, IDC_ARROW, IDC_CROSS, IDC_IBEAM, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS,
        IDC_SIZENWSE, IDC_SIZEWE, LoadCursorW, MSG, MoveWindow, PostQuitMessage, RegisterClassW,
        SW_SHOW, SWP_SHOWWINDOW, SendMessageW, SetCursor, SetForegroundWindow, SetWindowLongPtrW,
        SetWindowPos, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_COMMAND,
        WM_CTLCOLOREDIT, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_SETFONT,
        WNDCLASSW, WS_CHILD, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
    };
    use windows::core::PCWSTR;

    use super::{
        OverlayOutcome, RectBox, boxes_intersect, compact_dirty_boxes, diff_bright_region_boxes,
        inflate_bounds,
    };
    use crate::annotate::{
        Annotation, AnnotationStack, ArrowStyle, BrushStyle, MosaicShape, MosaicStyle,
        PALETTE_COLORS, ShapeStyle, TextBoxStyle, ToolKind, ToolOptions,
        composite_single_annotation_rgba,
    };
    use crate::clipboard::write_screenshot_with_owner;
    use crate::config::{CaptureError, CaptureSettings, RegionCaptureMode};
    use crate::screen::{CapturedFrame, WindowRectInfo, crop_rgba};
    use crate::sdf2d::{GlyphKind, PixelOrder, Surface, draw_toolbar_glyph, text_box_colors};

    const FONT_FAMILY_SOURCE_HAN_VF: &str = "Source Han Sans CN VF";
    const FONT_FAMILY_SOURCE_HAN: &str = "Source Han Sans CN";

    type FinalCropResult = Result<(Vec<u8>, u32, u32, (i32, i32)), CaptureError>;

    #[derive(Debug, Clone, Copy)]
    struct ToolbarPalette {
        bar_bg: [u8; 4],
        bar_border: [u8; 4],
        surface_bg: [u8; 4],
        border_strong: [u8; 4],
        hover_bg: [u8; 4],
        active_bg: [u8; 4],
        active_fg: [u8; 4],
        text_primary: [u8; 4],
        text_secondary: [u8; 4],
        text_muted: [u8; 4],
        divider: [u8; 4],
        swatch_ring: [u8; 4],
        swatch_border: [u8; 4],
        danger_hover_bg: [u8; 4],
        danger_fg: [u8; 4],
        primary_bg: [u8; 4],
        primary_hover_bg: [u8; 4],
    }

    impl ToolbarPalette {
        fn for_theme(dark: bool) -> Self {
            if dark {
                Self {
                    bar_bg: [24, 24, 28, 255],
                    bar_border: [54, 54, 62, 255],
                    surface_bg: [33, 33, 44, 255],
                    border_strong: [57, 57, 72, 255],
                    hover_bg: [38, 38, 44, 255],
                    active_bg: [29, 44, 86, 255],
                    active_fg: [104, 143, 248, 255],
                    text_primary: [242, 242, 244, 255],
                    text_secondary: [161, 161, 170, 255],
                    text_muted: [88, 88, 96, 255],
                    divider: [54, 54, 62, 255],
                    swatch_ring: [148, 163, 184, 255],
                    swatch_border: [72, 72, 82, 255],
                    danger_hover_bg: [62, 26, 30, 255],
                    danger_fg: [248, 113, 113, 255],
                    primary_bg: [37, 99, 235, 255],
                    primary_hover_bg: [29, 78, 216, 255],
                }
            } else {
                Self {
                    bar_bg: [255, 255, 255, 255],
                    bar_border: [228, 228, 231, 255],
                    surface_bg: [244, 244, 245, 255],
                    border_strong: [212, 212, 216, 255],
                    hover_bg: [244, 244, 245, 255],
                    active_bg: [238, 242, 255, 255],
                    active_fg: [26, 75, 224, 255],
                    text_primary: [17, 17, 17, 255],
                    text_secondary: [107, 107, 107, 255],
                    text_muted: [161, 161, 170, 255],
                    divider: [228, 228, 231, 255],
                    swatch_ring: [196, 198, 206, 255],
                    swatch_border: [212, 212, 216, 255],
                    danger_hover_bg: [254, 226, 226, 255],
                    danger_fg: [220, 38, 38, 255],
                    primary_bg: [26, 75, 224, 255],
                    primary_hover_bg: [22, 64, 194, 255],
                }
            }
        }
    }

    #[inline]
    fn sc(dp: i32, scale: f32) -> i32 {
        ((dp as f32) * scale).round().max(1.0) as i32
    }

    #[inline]
    fn rgba_to_colorref(c: [u8; 4]) -> COLORREF {
        COLORREF(u32::from(c[0]) | (u32::from(c[1]) << 8) | (u32::from(c[2]) << 16))
    }

    #[inline]
    fn push_dirty_box(dirty: &mut Vec<RectBox>, r: RECT, pad: i32) -> RectBox {
        let b = inflate_bounds(r.left, r.top, r.right, r.bottom, pad);
        dirty.push(b);
        b
    }

    #[inline]
    fn push_dirty(dirty: &mut Vec<RectBox>, r: RECT, pad: i32) {
        let _ = push_dirty_box(dirty, r, pad);
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct SelRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    impl SelRect {
        fn normalized(x0: i32, y0: i32, x1: i32, y1: i32, max_w: i32, max_h: i32) -> Self {
            Self {
                left: x0.min(x1).clamp(0, max_w),
                top: y0.min(y1).clamp(0, max_h),
                right: x0.max(x1).clamp(0, max_w),
                bottom: y0.max(y1).clamp(0, max_h),
            }
        }

        fn width(self) -> i32 {
            (self.right - self.left).max(0)
        }

        fn height(self) -> i32 {
            (self.bottom - self.top).max(0)
        }

        fn contains(self, x: i32, y: i32) -> bool {
            x >= self.left && y >= self.top && x <= self.right && y <= self.bottom
        }

        fn to_box(self) -> RectBox {
            (self.left, self.top, self.right, self.bottom)
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum DragMode {
        None,
        Selecting {
            anchor_x: i32,
            anchor_y: i32,
        },
        MovingSelection {
            start_x: i32,
            start_y: i32,
            orig: SelRect,
        },
        ResizingHandle {
            handle: usize,
            orig: SelRect,
        },
        DrawingAnnotation {
            start_x: i32,
            start_y: i32,
        },
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum UiHitAction {
        Tool(ToolKind),
        Undo,
        Redo,
        Cancel,
        Done,
        SetShapeStyle(ShapeStyle),
        SetArrowStyle(ArrowStyle),
        SetBrushStyle(BrushStyle),
        SetMosaicStyle(MosaicStyle),
        SetMosaicShape(MosaicShape),
        SetMosaicStrength(u8),
        SetStrokeWidth(u8),
        SetTextSize(u8),
        SetTextBox(TextBoxStyle),
        SetColor(usize),
    }

    #[derive(Debug, Clone, Copy)]
    struct ButtonHit {
        rect: RECT,
        action: UiHitAction,
    }

    /// Deferred ClearType GDI text command executed strictly AFTER all direct pixel-buffer SDF
    /// drawing completes so GDI and DIB writes never interleave.
    struct TextDrawCmd {
        rect: RECT,
        text: String,
        color: COLORREF,
        font: HFONT,
        centered: bool,
    }

    struct BundledFontGuard {
        handles: Vec<HANDLE>,
        family_name: String,
    }

    impl BundledFontGuard {
        fn load(fonts_dir: Option<&Path>) -> Self {
            let mut handles = Vec::new();
            let mut loaded_vf = false;
            let mut loaded_static = false;
            if let Some(dir) = fonts_dir {
                for (name, is_vf) in [
                    ("SourceHanSansCN-VF.otf", true),
                    ("SourceHanSansCN-Regular.otf", false),
                    ("SourceHanSansCN-Medium.otf", false),
                    ("SourceHanSansCN-Bold.otf", false),
                    ("SourceHanSansCN-Regular.ttf", false),
                ] {
                    let path = dir.join(name);
                    if let Ok(bytes) = std::fs::read(&path)
                        && !bytes.is_empty()
                    {
                        let mut count = 0u32;
                        // SAFETY: `bytes` stays live while `AddFontMemResourceEx` copies font bytes into GDI.
                        let h = unsafe {
                            AddFontMemResourceEx(
                                bytes.as_ptr().cast(),
                                bytes.len() as u32,
                                None,
                                &raw mut count,
                            )
                        };
                        if !h.is_invalid() && count > 0 {
                            handles.push(h);
                            if is_vf {
                                loaded_vf = true;
                            } else {
                                loaded_static = true;
                            }
                        }
                    }
                }
            }
            Self {
                handles,
                family_name: if loaded_vf {
                    FONT_FAMILY_SOURCE_HAN_VF.to_owned()
                } else if loaded_static {
                    FONT_FAMILY_SOURCE_HAN.to_owned()
                } else {
                    "Microsoft YaHei UI".to_owned()
                },
            }
        }
    }

    impl Drop for BundledFontGuard {
        fn drop(&mut self) {
            for h in self.handles.drain(..) {
                // SAFETY: Each handle came from `AddFontMemResourceEx` above.
                unsafe {
                    let _ = RemoveFontMemResourceEx(h);
                }
            }
        }
    }

    /// Reusable top-down 32-bit DIB section kept for the lifetime of the overlay.
    struct PaintSurface {
        mem_dc: HDC,
        hbm: HBITMAP,
        old_obj: windows::Win32::Graphics::Gdi::HGDIOBJ,
        bits: *mut u8,
        byte_len: usize,
    }

    impl PaintSurface {
        fn create(ref_dc: HDC, width: u32, height: u32) -> Option<Self> {
            let byte_len = (width as usize)
                .checked_mul(height as usize)?
                .checked_mul(4)?;
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            // SAFETY: Allocates compatible DC + top-down 32-bit DIB section of `byte_len` bytes.
            unsafe {
                let mem_dc = CreateCompatibleDC(Some(ref_dc));
                if mem_dc.0.is_null() {
                    return None;
                }
                let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
                let Ok(hbm) =
                    CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                else {
                    let _ = DeleteDC(mem_dc);
                    return None;
                };
                if bits.is_null() {
                    let _ = DeleteObject(hbm.into());
                    let _ = DeleteDC(mem_dc);
                    return None;
                }
                let old_obj = SelectObject(mem_dc, hbm.into());
                if old_obj.is_invalid() {
                    let _ = DeleteObject(hbm.into());
                    let _ = DeleteDC(mem_dc);
                    return None;
                }
                Some(Self {
                    mem_dc,
                    hbm,
                    old_obj,
                    bits: bits.cast::<u8>(),
                    byte_len,
                })
            }
        }
    }

    impl Drop for PaintSurface {
        fn drop(&mut self) {
            // SAFETY: Restores original bitmap and releases GDI handles created in `create`.
            unsafe {
                let _ = SelectObject(self.mem_dc, self.old_obj);
                let _ = DeleteObject(self.hbm.into());
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }

    #[derive(Default)]
    struct PendingWinOps {
        capture: Option<bool>,
        commit_edit_and_restore_focus: bool,
        cancel_edit_and_restore_focus: bool,
        sync_live_edit: bool,
        open_edit_at: Option<(i32, i32)>,
        copy_to_clipboard: bool,
        finish_complete: bool,
        finish_cancel: bool,
        invalidate: bool,
    }

    /// DPI-keyed cached GDI fonts and toolbar label widths so mouse-move frames perform
    /// zero `CreateFontW` / `GetTextExtentPoint32W` / `DeleteObject` calls.
    struct CachedUiMetrics {
        scale_key: u32,
        small_font: HFONT,
        mono_font: HFONT,
        done_font: HFONT,
        done_text_w: i32,
        chip_widths: ToolbarChipWidths,
    }

    impl Drop for CachedUiMetrics {
        fn drop(&mut self) {
            // SAFETY: Releases cached GDI font handles owned by `CachedUiMetrics`.
            unsafe {
                let _ = DeleteObject(self.small_font.into());
                let _ = DeleteObject(self.mono_font.into());
                let _ = DeleteObject(self.done_font.into());
            }
        }
    }

    struct CachedLoupeMetrics {
        scale_key: u32,
        loupe_font: HFONT,
    }

    impl Drop for CachedLoupeMetrics {
        fn drop(&mut self) {
            // SAFETY: Releases cached GDI loupe font handle owned by `CachedLoupeMetrics`.
            unsafe {
                let _ = DeleteObject(self.loupe_font.into());
            }
        }
    }

    struct OverlayState<'a> {
        frame: &'a CapturedFrame,
        windows: &'a [WindowRectInfo],
        mode: RegionCaptureMode,
        dark_mode: bool,
        compression: ScreenshotCompressionConfig,
        font_family: String,
        cursor_x: i32,
        cursor_y: i32,
        hover_window: Option<SelRect>,
        selection: Option<SelRect>,
        drag: DragMode,
        opts: ToolOptions,
        stack: AnnotationStack,
        active_annotation: Option<Annotation>,
        hits: Vec<ButtonHit>,
        hovered_action: Option<UiHitAction>,
        text_edit_hwnd: Option<HWND>,
        text_edit_font: Option<HFONT>,
        text_edit_bg_brush: Option<HBRUSH>,
        text_edit_pos: (i32, i32),
        text_edit_scale: f32,
        text_edit_rect: Option<RECT>,
        edit_height: u8,
        preview: Option<(SelRect, u64, Vec<u8>)>,
        initialized: bool,
        previous: Option<SelRect>,
        prev_had_handles: bool,
        prev_preview_key: Option<(SelRect, u64, bool)>,
        internal_invalidate: bool,
        full_present_needed: bool,
        dirty: Vec<RectBox>,
        error_banner: Option<String>,
        outcome: OverlayOutcome,
        orig_bgra: Vec<u8>,
        dim_bgra: Vec<u8>,
        paint_surface: Option<PaintSurface>,
        ui_metrics: Option<CachedUiMetrics>,
        loupe_metrics: Option<CachedLoupeMetrics>,
        pill_measure_cache: Option<(i32, i32, u32, String, i32)>,
    }

    impl<'a> OverlayState<'a> {
        fn new(
            frame: &'a CapturedFrame,
            windows: &'a [WindowRectInfo],
            settings: &CaptureSettings,
            mode: RegionCaptureMode,
            dark_mode: bool,
            font_family: String,
        ) -> Self {
            let rgba = frame.rgba();
            let len = rgba.len();
            let mut orig_bgra = vec![0u8; len];
            let mut dim_bgra = vec![0u8; len];
            let fill_stripe = |src: &[u8], orig: &mut [u8], dim: &mut [u8]| {
                for ((s, o), d) in src
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(orig.as_chunks_mut::<4>().0)
                    .zip(dim.as_chunks_mut::<4>().0)
                {
                    let r = s[0];
                    let g = s[1];
                    let b = s[2];
                    o[0] = b;
                    o[1] = g;
                    o[2] = r;
                    o[3] = 255;

                    d[0] = ((u16::from(b) * 148) >> 8) as u8;
                    d[1] = ((u16::from(g) * 148) >> 8) as u8;
                    d[2] = ((u16::from(r) * 148) >> 8) as u8;
                    d[3] = 255;
                }
            };
            let threads = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1)
                .clamp(1, 16);
            if threads > 1 && len >= 1_000_000 {
                let pixels_per_chunk = (len / 4).div_ceil(threads);
                let byte_chunk = pixels_per_chunk * 4;
                std::thread::scope(|s| {
                    for ((src, orig), dim) in rgba
                        .chunks(byte_chunk)
                        .zip(orig_bgra.chunks_mut(byte_chunk))
                        .zip(dim_bgra.chunks_mut(byte_chunk))
                    {
                        s.spawn(move || fill_stripe(src, orig, dim));
                    }
                });
            } else {
                fill_stripe(rgba, &mut orig_bgra, &mut dim_bgra);
            }

            let mut pt = POINT::default();
            // SAFETY: `pt` is writable.
            let _ = unsafe { GetCursorPos(&mut pt) };
            let cx = (pt.x - frame.origin_x()).clamp(0, frame.width() as i32 - 1);
            let cy = (pt.y - frame.origin_y()).clamp(0, frame.height() as i32 - 1);

            let mut st = Self {
                frame,
                windows,
                mode,
                dark_mode,
                compression: settings.compression.clone(),
                font_family,
                cursor_x: cx,
                cursor_y: cy,
                hover_window: None,
                selection: None,
                drag: DragMode::None,
                opts: ToolOptions::default(),
                stack: AnnotationStack::default(),
                active_annotation: None,
                hits: Vec::new(),
                hovered_action: None,
                text_edit_hwnd: None,
                text_edit_font: None,
                text_edit_bg_brush: None,
                text_edit_pos: (0, 0),
                text_edit_scale: 1.0,
                text_edit_rect: None,
                edit_height: 0,
                preview: None,
                initialized: false,
                previous: None,
                prev_had_handles: false,
                prev_preview_key: None,
                internal_invalidate: false,
                full_present_needed: true,
                dirty: Vec::new(),
                error_banner: None,
                outcome: OverlayOutcome::Cancelled,
                orig_bgra,
                dim_bgra,
                paint_surface: None,
                ui_metrics: None,
                loupe_metrics: None,
                pill_measure_cache: None,
            };
            st.update_hover_window();
            st
        }

        fn ensure_ui_metrics(
            &mut self,
            mem_dc: HDC,
            ui_scale: f32,
            primary_label: &str,
        ) -> (HFONT, HFONT, HFONT, i32, ToolbarChipWidths) {
            let scale_key = (ui_scale * 100.0).round() as u32;
            let needs_rebuild = self
                .ui_metrics
                .as_ref()
                .is_none_or(|m| m.scale_key != scale_key);
            if needs_rebuild {
                let small_font =
                    create_gdi_font(&self.font_family, sc(12, ui_scale), FW_NORMAL.0 as i32);
                let mono_font = create_gdi_font("Consolas", sc(12, ui_scale), FW_MEDIUM.0 as i32);
                let done_font =
                    create_gdi_font(&self.font_family, sc(13, ui_scale), FW_SEMIBOLD.0 as i32);
                let done_text_w = measure_text_w(mem_dc, primary_label, done_font);
                let chip_widths = ToolbarChipWidths {
                    solid: measure_text_w(mem_dc, "实心", small_font) + sc(16, ui_scale),
                    thin: measure_text_w(mem_dc, "细线", small_font) + sc(16, ui_scale),
                    pen: measure_text_w(mem_dc, "画笔", small_font) + sc(16, ui_scale),
                    highlighter: measure_text_w(mem_dc, "荧光", small_font) + sc(16, ui_scale),
                    pixelate: measure_text_w(mem_dc, "马赛克", small_font) + sc(16, ui_scale),
                    blur: measure_text_w(mem_dc, "模糊", small_font) + sc(16, ui_scale),
                    sz14: measure_text_w(mem_dc, "14", small_font) + sc(16, ui_scale),
                    sz18: measure_text_w(mem_dc, "18", small_font) + sc(16, ui_scale),
                    sz24: measure_text_w(mem_dc, "24", small_font) + sc(16, ui_scale),
                    plain: measure_text_w(mem_dc, "无底", small_font) + sc(16, ui_scale),
                    boxed: measure_text_w(mem_dc, "底框", small_font) + sc(16, ui_scale),
                };
                self.ui_metrics = Some(CachedUiMetrics {
                    scale_key,
                    small_font,
                    mono_font,
                    done_font,
                    done_text_w,
                    chip_widths,
                });
            }
            let m = self.ui_metrics.as_ref().expect("ui_metrics initialized");
            (
                m.small_font,
                m.mono_font,
                m.done_font,
                m.done_text_w,
                m.chip_widths,
            )
        }

        fn ensure_loupe_font(&mut self, loupe_scale: f32) -> HFONT {
            let scale_key = (loupe_scale * 100.0).round() as u32;
            let needs_rebuild = self
                .loupe_metrics
                .as_ref()
                .is_none_or(|m| m.scale_key != scale_key);
            if needs_rebuild {
                let loupe_font =
                    create_gdi_font("Consolas", sc(11, loupe_scale), FW_MEDIUM.0 as i32);
                self.loupe_metrics = Some(CachedLoupeMetrics {
                    scale_key,
                    loupe_font,
                });
            }
            self.loupe_metrics
                .as_ref()
                .expect("loupe_metrics initialized")
                .loupe_font
        }

        fn update_hover_window(&mut self) {
            if self.selection.is_some() {
                self.hover_window = None;
                return;
            }
            let vx = self.frame.origin_x() + self.cursor_x;
            let vy = self.frame.origin_y() + self.cursor_y;
            let hit = self.windows.iter().find(|w| w.contains(vx, vy));
            self.hover_window = hit.map(|w| {
                SelRect::normalized(
                    w.x - self.frame.origin_x(),
                    w.y - self.frame.origin_y(),
                    w.x + w.width - self.frame.origin_x(),
                    w.y + w.height - self.frame.origin_y(),
                    self.frame.width() as i32,
                    self.frame.height() as i32,
                )
            });
        }

        fn handle_points(sel: SelRect) -> [(i32, i32); 8] {
            let mx = (sel.left + sel.right) / 2;
            let my = (sel.top + sel.bottom) / 2;
            [
                (sel.left, sel.top),
                (mx, sel.top),
                (sel.right, sel.top),
                (sel.right, my),
                (sel.right, sel.bottom),
                (mx, sel.bottom),
                (sel.left, sel.bottom),
                (sel.left, my),
            ]
        }

        fn dpi_scale_at(&self, x: i32, y: i32) -> f32 {
            let pct = self.frame.scale_percent_at_local(x, y);
            (pct as f32 / 100.0).clamp(1.0, 3.0)
        }

        fn hit_handle(&self, sel: SelRect, x: i32, y: i32) -> Option<usize> {
            let scale = self.dpi_scale_at((sel.left + sel.right) / 2, (sel.top + sel.bottom) / 2);
            let r = sc(8, scale);
            for (idx, (hx, hy)) in Self::handle_points(sel).iter().enumerate() {
                if (x - hx).abs() <= r && (y - hy).abs() <= r {
                    return Some(idx);
                }
            }
            None
        }

        fn hit_button_at(&self, x: i32, y: i32) -> Option<UiHitAction> {
            self.hits
                .iter()
                .find(|h| {
                    x >= h.rect.left && x <= h.rect.right && y >= h.rect.top && y <= h.rect.bottom
                })
                .map(|h| h.action)
        }

        /// Builds cropped + strictly ordered annotated RGBA8 buffer (pure Rust + isolated offscreen GDI).
        fn build_final_rgba(&self) -> FinalCropResult {
            let sel = self.selection.ok_or(CaptureError::Cancelled)?;
            let w = sel.width() as u32;
            let h = sel.height() as u32;
            if w < 2 || h < 2 {
                return Err(CaptureError::Cancelled);
            }
            let (mut cropped, cw, ch) = crop_rgba(
                self.frame.rgba(),
                self.frame.width(),
                self.frame.height(),
                sel.left as u32,
                sel.top as u32,
                w,
                h,
            )?;

            // Composite annotations strictly in stack order so later mosaics occlude earlier text.
            for ann in self.stack.items() {
                match ann {
                    Annotation::Text { .. } => {
                        composite_single_text_gdi(
                            &mut cropped,
                            cw,
                            ch,
                            sel.left,
                            sel.top,
                            ann,
                            &self.font_family,
                        );
                    }
                    other => {
                        composite_single_annotation_rgba(
                            &mut cropped,
                            cw,
                            ch,
                            sel.left,
                            sel.top,
                            other,
                        );
                    }
                }
            }

            let center = (
                self.frame.origin_x() + (sel.left + sel.right) / 2,
                self.frame.origin_y() + (sel.top + sel.bottom) / 2,
            );
            Ok((cropped, cw, ch, center))
        }
    }

    fn request_overlay_repaint(hwnd: HWND) {
        with_live_state(hwnd, |st| {
            st.internal_invalidate = true;
        });
        // SAFETY: Requests repaint on live overlay window.
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }

    fn with_live_state<R>(hwnd: HWND, f: impl FnOnce(&mut OverlayState<'_>) -> R) -> Option<R> {
        // SAFETY: `GWLP_USERDATA` stores either 0 or the pinned `*mut OverlayState` on this thread,
        // cleared in `WM_NCDESTROY` before stack drop. Closure is non-reentrant so `&mut` is unique.
        unsafe {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayState<'_>;
            if ptr.is_null() {
                return None;
            }
            Some(f(&mut *ptr))
        }
    }

    fn live_text_edit_colors(
        chosen: [u8; 4],
        box_style: TextBoxStyle,
        dark_mode: bool,
    ) -> ([u8; 4], [u8; 4], Option<[u8; 4]>) {
        match box_style {
            TextBoxStyle::Boxed => {
                let (fg, bg_opt, border) = text_box_colors(chosen, true);
                (fg, bg_opt.unwrap_or(chosen), border)
            }
            TextBoxStyle::Plain => {
                let luma = u32::from(chosen[0]) * 299
                    + u32::from(chosen[1]) * 587
                    + u32::from(chosen[2]) * 114;
                let edit_bg = if luma >= 186_000 {
                    [24, 24, 28, 255]
                } else if luma <= 55_000 {
                    [255, 255, 255, 255]
                } else if dark_mode {
                    [24, 24, 28, 255]
                } else {
                    [255, 255, 255, 255]
                };
                (chosen, edit_bg, Some([59, 130, 246, 255]))
            }
        }
    }

    fn text_box_padding(font_px: i32) -> (i32, i32, f32) {
        let pad_x = ((font_px as f32) * 0.44).round().max(8.0) as i32;
        let pad_y = ((font_px as f32) * 0.24).round().max(4.0) as i32;
        let radius = ((font_px as f32) * 0.30).max(5.0);
        (pad_x, pad_y, radius)
    }

    fn measure_text_extent(hdc: HDC, text: &str, font: HFONT) -> (i32, i32) {
        let wide: Vec<u16> = OsStr::new(text).encode_wide().collect();
        let mut sz = SIZE::default();
        // SAFETY: Selects font, measures UTF-16 text extent, restores previous font.
        unsafe {
            let old_f = SelectObject(hdc, font.into());
            let _ = GetTextExtentPoint32W(hdc, &wide, &mut sz);
            let _ = SelectObject(hdc, old_f);
        }
        (sz.cx, sz.cy)
    }

    fn read_edit_text(edit_hwnd: HWND) -> String {
        let mut buf = [0u16; 512];
        // SAFETY: Reading text from live child EDIT control.
        let len = unsafe { GetWindowTextW(edit_hwnd, &mut buf) };
        if len > 0 {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        }
    }

    /// Synchronizes the active child `EDIT` control's font, brush, and tight bounding rectangle
    /// whenever text changes or the user clicks font size / `无底` / `底框` / color swatches.
    fn sync_live_text_edit(hwnd: HWND, refocus: bool) {
        let Some((
            edit_hwnd,
            font_family,
            text_size,
            scale,
            pos,
            chosen,
            box_style,
            dark_mode,
            max_right,
            max_bottom,
        )) = with_live_state(hwnd, |st| {
            let edit = st.text_edit_hwnd?;
            let (max_r, max_b) = if let Some(sel) = st.selection {
                (sel.right, sel.bottom)
            } else {
                (st.frame.width() as i32, st.frame.height() as i32)
            };
            Some((
                edit,
                st.font_family.clone(),
                st.opts.text_size,
                st.text_edit_scale,
                st.text_edit_pos,
                st.opts.color(),
                st.opts.text_box,
                st.dark_mode,
                max_r,
                max_b,
            ))
        })
        .flatten()
        else {
            return;
        };

        let text = read_edit_text(edit_hwnd);
        let physical = sc(i32::from(text_size) + 2, scale).clamp(12, 120);
        let new_font = create_gdi_font(&font_family, physical, FW_MEDIUM.0 as i32);
        let (_fg, bg, _border) = live_text_edit_colors(chosen, box_style, dark_mode);
        // SAFETY: Creating solid brush for live EDIT control background.
        let new_brush = unsafe { CreateSolidBrush(rgba_to_colorref(bg)) };

        // Measure current text via a temporary memory DC so the box hugs the typed text tightly.
        let (meas_w, meas_h) = {
            // SAFETY: Lightweight DC solely for `GetTextExtentPoint32W` font measurement.
            unsafe {
                let dc = CreateCompatibleDC(None);
                if dc.0.is_null() {
                    (
                        (text.chars().count() as i32 * physical).max(physical * 2),
                        physical,
                    )
                } else {
                    let probe = if text.is_empty() {
                        "示例"
                    } else {
                        text.as_str()
                    };
                    let (w, h) = measure_text_extent(dc, probe, new_font);
                    let _ = DeleteDC(dc);
                    (w, h.max(physical))
                }
            }
        };
        let (pad_x, pad_y, _) = text_box_padding(physical);
        let min_inner_w = sc(52, scale);
        let caret_room = sc(14, scale);
        let avail_w = (max_right - pos.0 - pad_x * 2).max(min_inner_w);
        let inner_w = if text.is_empty() {
            min_inner_w.min(avail_w)
        } else {
            (meas_w + caret_room).clamp(min_inner_w, avail_w)
        };
        let inner_h = (meas_h + sc(2, scale)).min((max_bottom - pos.1 - pad_y * 2).max(physical));
        let outer_rect = RECT {
            left: pos.0,
            top: pos.1,
            right: pos.0 + inner_w + pad_x * 2,
            bottom: pos.1 + inner_h + pad_y * 2,
        };

        let old_handles = with_live_state(hwnd, |st| {
            if let Some(prev) = st.text_edit_rect {
                push_dirty(&mut st.dirty, prev, sc(16, scale));
            }
            push_dirty(&mut st.dirty, outer_rect, sc(16, scale));
            st.text_edit_rect = Some(outer_rect);
            st.edit_height = physical as u8;
            let old_font = st.text_edit_font.replace(new_font);
            let old_brush = st.text_edit_bg_brush.replace(new_brush);
            (old_font, old_brush)
        });

        if let Some((old_font, old_brush)) = old_handles {
            // SAFETY: Updates font, moves child EDIT snugly inside outer pill, repaints, and frees old handles.
            unsafe {
                let _ = SendMessageW(
                    edit_hwnd,
                    WM_SETFONT,
                    Some(WPARAM(new_font.0 as usize)),
                    Some(LPARAM(1)),
                );
                let _ = MoveWindow(
                    edit_hwnd,
                    pos.0 + pad_x,
                    pos.1 + pad_y,
                    inner_w,
                    inner_h,
                    true,
                );
                let _ = InvalidateRect(Some(edit_hwnd), None, true);
                if refocus {
                    let _ = SetFocus(Some(edit_hwnd));
                }
                if let Some(f) = old_font {
                    let _ = DeleteObject(f.into());
                }
                if let Some(b) = old_brush {
                    let _ = DeleteObject(b.into());
                }
            }
            request_overlay_repaint(hwnd);
        } else {
            // SAFETY: Cleanup handles if overlay closed mid-sync.
            unsafe {
                let _ = DeleteObject(new_font.into());
                let _ = DeleteObject(new_brush.into());
            }
        }
    }

    fn commit_or_cancel_text_edit(hwnd: HWND, commit: bool) {
        let taken = with_live_state(hwnd, |st| {
            let edit = st.text_edit_hwnd.take()?;
            let font = st.text_edit_font.take();
            let brush = st.text_edit_bg_brush.take();
            if let Some(prev) = st.text_edit_rect.take() {
                push_dirty(&mut st.dirty, prev, sc(16, st.text_edit_scale));
            }
            let pos = st.text_edit_pos;
            let size = st.edit_height;
            let box_style = st.opts.text_box;
            let color = st.opts.color();
            Some((edit, font, brush, pos, size, box_style, color))
        })
        .flatten();
        let Some((edit_hwnd, edit_font, edit_brush, pos, size, box_style, color)) = taken else {
            return;
        };

        let text = if commit {
            read_edit_text(edit_hwnd).trim().to_owned()
        } else {
            String::new()
        };

        // SAFETY: Destroying child EDIT control and its GDI handles, then restoring parent focus.
        unsafe {
            let _ = DestroyWindow(edit_hwnd);
            if let Some(f) = edit_font {
                let _ = DeleteObject(f.into());
            }
            if let Some(b) = edit_brush {
                let _ = DeleteObject(b.into());
            }
            let _ = SetFocus(Some(hwnd));
        }

        if commit && !text.is_empty() {
            with_live_state(hwnd, |st| {
                st.stack.push(Annotation::Text {
                    x: pos.0,
                    y: pos.1,
                    text,
                    size,
                    box_style,
                    color,
                });
            });
        }
    }

    fn open_text_edit(hwnd: HWND, x: i32, y: i32) {
        commit_or_cancel_text_edit(hwnd, true);
        let Some(scale) = with_live_state(hwnd, |st| {
            let scale = st.dpi_scale_at(x, y);
            let physical = sc(i32::from(st.opts.text_size) + 2, scale).clamp(12, 120);
            let (pad_x, pad_y, _) = text_box_padding(physical);
            // Center the text baseline roughly around the clicked point, clamped inside selection.
            let mut ax = x - pad_x;
            let mut ay = y - (physical / 2) - pad_y;
            if let Some(sel) = st.selection {
                let min_w = sc(52, scale) + pad_x * 2;
                let min_h = physical + pad_y * 2;
                ax = ax.clamp(sel.left, (sel.right - min_w).max(sel.left));
                ay = ay.clamp(sel.top, (sel.bottom - min_h).max(sel.top));
            }
            st.text_edit_pos = (ax, ay);
            st.text_edit_scale = scale;
            scale
        }) else {
            return;
        };

        let cls: Vec<u16> = OsStr::new("EDIT").encode_wide().chain([0]).collect();
        let style =
            WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | ES_LEFT as u32 | ES_AUTOHSCROLL as u32);
        // SAFETY: Creates a child EDIT control outside any `&mut OverlayState` borrow.
        if let Ok(edit) = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(cls.as_ptr()),
                PCWSTR::null(),
                style,
                x,
                y,
                sc(60, scale),
                sc(28, scale),
                Some(hwnd),
                None,
                None,
                None,
            )
        } {
            let stored = with_live_state(hwnd, |st| {
                st.text_edit_hwnd = Some(edit);
            });
            if stored.is_none() {
                // SAFETY: Clean up orphan EDIT if overlay closed mid-creation.
                unsafe {
                    let _ = DestroyWindow(edit);
                }
                return;
            }
            sync_live_text_edit(hwnd, true);
        }
    }

    fn execute_pending_ops(hwnd: HWND, ops: PendingWinOps) {
        if let Some(capture) = ops.capture {
            if capture {
                // SAFETY: Captures mouse input for drag outside any `&mut OverlayState` borrow.
                unsafe {
                    let _ = SetCapture(hwnd);
                }
            } else {
                // SAFETY: Releases mouse capture outside any `&mut OverlayState` borrow.
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
        }

        if ops.commit_edit_and_restore_focus {
            commit_or_cancel_text_edit(hwnd, true);
        } else if ops.cancel_edit_and_restore_focus {
            commit_or_cancel_text_edit(hwnd, false);
        } else if ops.sync_live_edit {
            sync_live_text_edit(hwnd, true);
        }

        if let Some((x, y)) = ops.open_edit_at {
            open_text_edit(hwnd, x, y);
        }

        if ops.finish_cancel {
            commit_or_cancel_text_edit(hwnd, false);
            with_live_state(hwnd, |st| {
                st.outcome = OverlayOutcome::Cancelled;
            });
            // SAFETY: Closes overlay window outside any `&mut OverlayState` borrow.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        }

        if ops.copy_to_clipboard {
            commit_or_cancel_text_edit(hwnd, true);
            let Some(crop_and_cfg) = with_live_state(hwnd, |st| {
                st.error_banner = None;
                (st.build_final_rgba(), st.compression.clone())
            }) else {
                return;
            };
            match crop_and_cfg.0 {
                Ok((rgba, width, height, _)) => {
                    match write_screenshot_with_owner(hwnd, &rgba, width, height, &crop_and_cfg.1) {
                        Ok(()) => {
                            with_live_state(hwnd, |st| {
                                st.outcome = OverlayOutcome::CopiedOnly;
                            });
                            // SAFETY: Destroy overlay window after clipboard write succeeds.
                            unsafe {
                                let _ = DestroyWindow(hwnd);
                            }
                            return;
                        }
                        Err(err) => {
                            with_live_state(hwnd, |st| {
                                st.error_banner = Some(format!("复制失败：{err}，请重试"));
                            });
                            request_overlay_repaint(hwnd);
                            return;
                        }
                    }
                }
                Err(_) => {
                    with_live_state(hwnd, |st| {
                        st.outcome = OverlayOutcome::Cancelled;
                    });
                    // SAFETY: Destroy overlay window when no valid selection exists.
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                    return;
                }
            }
        }

        if ops.finish_complete {
            commit_or_cancel_text_edit(hwnd, true);
            if let Some(res) = with_live_state(hwnd, |st| st.build_final_rgba()) {
                with_live_state(hwnd, |st| {
                    st.outcome = match res {
                        Ok((rgba, width, height, selection_center)) => OverlayOutcome::Completed {
                            rgba,
                            width,
                            height,
                            selection_center,
                            attach_env: false,
                        },
                        Err(_) => OverlayOutcome::Cancelled,
                    };
                });
            }
            // SAFETY: Destroy overlay window outside any `&mut OverlayState` borrow.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        }

        if ops.invalidate {
            request_overlay_repaint(hwnd);
        }
    }

    fn create_gdi_font(family: &str, height_px: i32, weight: i32) -> HFONT {
        let mut face = [0u16; 32];
        for (idx, u) in OsStr::new(family).encode_wide().take(31).enumerate() {
            face[idx] = u;
        }
        // SAFETY: Standard GDI font creation with valid NUL-terminated face buffer.
        unsafe {
            CreateFontW(
                -height_px,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                PCWSTR(face.as_ptr()),
            )
        }
    }

    fn flush_text_cmds(hdc: HDC, cmds: &[TextDrawCmd]) {
        for cmd in cmds {
            let mut rect = cmd.rect;
            let mut wide: Vec<u16> = OsStr::new(&cmd.text).encode_wide().collect();
            let flags = if cmd.centered {
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP
            } else {
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP
            };
            // SAFETY: Selects font, renders ClearType text into `rect`, restores previous font.
            unsafe {
                let old_f = SelectObject(hdc, cmd.font.into());
                let _ = SetBkMode(hdc, TRANSPARENT);
                let _ = SetTextColor(hdc, cmd.color);
                let _ = DrawTextW(hdc, &mut wide, &mut rect, flags);
                let _ = SelectObject(hdc, old_f);
            }
        }
    }

    fn measure_text_w(hdc: HDC, text: &str, font: HFONT) -> i32 {
        measure_text_extent(hdc, text, font).0
    }

    /// Renders a single committed text annotation onto an RGBA8 buffer:
    /// - Exact tight bounding pill measured via `GetTextExtentPoint32W`.
    /// - Anti-aliased SDF rounded pill for `TextBoxStyle::Boxed` with high-contrast text color.
    /// - Crisp ClearType GDI text rendered on top via isolated DIB section + `GdiFlush`.
    fn composite_single_text_gdi(
        rgba: &mut [u8],
        width: u32,
        height: u32,
        crop_x: i32,
        crop_y: i32,
        ann: &Annotation,
        font_family: &str,
    ) {
        let Annotation::Text {
            x,
            y,
            text,
            size,
            box_style,
            color,
        } = ann
        else {
            return;
        };
        if text.is_empty() {
            return;
        }
        let Some(expected_len) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return;
        };
        if rgba.len() != expected_len || width == 0 || height == 0 {
            return;
        }

        let font_px = i32::from((*size).max(10));
        let font = create_gdi_font(font_family, font_px, FW_MEDIUM.0 as i32);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        // SAFETY: Allocates top-down 32-bit DIB section, measures exact text dimensions,
        // draws SDF anti-aliased pill (if Boxed), renders ClearType text, flushes via `GdiFlush`,
        // copies back to `rgba`, and cleans up all GDI objects.
        unsafe {
            let mem_dc = CreateCompatibleDC(None);
            if mem_dc.0.is_null() {
                let _ = DeleteObject(font.into());
                return;
            }
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let Ok(hbm) = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteObject(font.into());
                let _ = DeleteDC(mem_dc);
                return;
            };
            if bits.is_null() {
                let _ = DeleteObject(font.into());
                let _ = DeleteObject(hbm.into());
                let _ = DeleteDC(mem_dc);
                return;
            }
            let old = SelectObject(mem_dc, hbm.into());
            if old.is_invalid() {
                let _ = DeleteObject(font.into());
                let _ = DeleteObject(hbm.into());
                let _ = DeleteDC(mem_dc);
                return;
            }

            let (tw, th) = measure_text_extent(mem_dc, text, font);
            let text_w = tw.max(8);
            let text_h = th.max(font_px);
            let (pad_x, pad_y, radius) = text_box_padding(font_px);
            let lx = x - crop_x;
            let ly = y - crop_y;
            let (fg_color, bg_fill, bg_border) =
                text_box_colors(*color, *box_style == TextBoxStyle::Boxed);

            {
                let dst = std::slice::from_raw_parts_mut(bits.cast::<u8>(), expected_len);
                for i in (0..expected_len).step_by(4) {
                    dst[i] = rgba[i + 2];
                    dst[i + 1] = rgba[i + 1];
                    dst[i + 2] = rgba[i];
                    dst[i + 3] = 255;
                }
                if let Some(fill) = bg_fill {
                    let mut surf = Surface::new(dst, width, height, PixelOrder::Bgra);
                    let border_spec = bg_border.map(|b| (b, 1.2));
                    surf.fill_rounded_rect(
                        lx as f32,
                        ly as f32,
                        (lx + text_w + pad_x * 2) as f32,
                        (ly + text_h + pad_y * 2) as f32,
                        radius,
                        fill,
                        border_spec,
                    );
                }
            }

            let text_rect = RECT {
                left: lx + pad_x,
                top: ly + pad_y,
                right: lx + pad_x + text_w + 4,
                bottom: ly + pad_y + text_h + 2,
            };
            let cmd = TextDrawCmd {
                rect: text_rect,
                text: text.clone(),
                color: rgba_to_colorref(fg_color),
                font,
                centered: false,
            };
            flush_text_cmds(mem_dc, &[cmd]);

            if GdiFlush().as_bool() {
                let dst = std::slice::from_raw_parts(bits.cast::<u8>(), expected_len);
                for i in (0..expected_len).step_by(4) {
                    rgba[i] = dst[i + 2];
                    rgba[i + 1] = dst[i + 1];
                    rgba[i + 2] = dst[i];
                    rgba[i + 3] = 255;
                }
            }
            let _ = SelectObject(mem_dc, old);
            let _ = DeleteObject(font.into());
            let _ = DeleteObject(hbm.into());
            let _ = DeleteDC(mem_dc);
        }
    }

    fn paint_overlay(hwnd: HWND, st: &mut OverlayState<'_>) {
        let mut ps = PAINTSTRUCT::default();
        // SAFETY: Paired `BeginPaint` / `EndPaint` on `WM_PAINT`.
        let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
        if hdc.0.is_null() {
            return;
        }

        let fw = st.frame.width();
        let fh = st.frame.height();
        if st.paint_surface.is_none() {
            st.paint_surface = PaintSurface::create(hdc, fw, fh);
        }
        let (mem_dc, surface_bits, surface_byte_len) = {
            let Some(surface) = st.paint_surface.as_ref() else {
                // SAFETY: Paired with `BeginPaint` above.
                unsafe {
                    let _ = EndPaint(hwnd, &ps);
                }
                return;
            };
            if surface.byte_len != st.dim_bgra.len() || surface.byte_len != st.orig_bgra.len() {
                // SAFETY: Paired with `BeginPaint` above.
                unsafe {
                    let _ = EndPaint(hwnd, &ps);
                }
                return;
            }
            (surface.mem_dc, surface.bits, surface.byte_len)
        };

        let was_internal = st.internal_invalidate;
        st.internal_invalidate = false;
        let bright_rect = st.selection.or(st.hover_window);
        let cur_has_handles = st.selection.is_some();

        if let Some(sel) = st.selection
            && sel.width() > 1
            && sel.height() > 1
            && (!st.stack.items().is_empty() || st.active_annotation.is_some())
        {
            let rev = st.stack.revision();
            if st
                .preview
                .as_ref()
                .is_none_or(|(r, v, _)| (*r, *v) != (sel, rev))
            {
                st.preview = st
                    .build_final_rgba()
                    .ok()
                    .map(|(pixels, ..)| (sel, rev, pixels));
            }
        } else {
            st.preview = None;
        }
        let cur_preview_key = st
            .preview
            .as_ref()
            .map(|(sel, rev, _)| (*sel, *rev, st.active_annotation.is_some()));

        let ui_scale = match bright_rect {
            Some(sr) => {
                let (x, y, ..) =
                    st.frame
                        .selection_monitor_bounds(sr.left, sr.top, sr.width(), sr.height());
                st.dpi_scale_at(x, y)
            }
            None => st.dpi_scale_at(st.cursor_x, st.cursor_y),
        };
        let loupe_scale = st.dpi_scale_at(st.cursor_x, st.cursor_y);

        let primary_label = match st.mode {
            RegionCaptureMode::CopyToClipboard => "复制",
            RegionCaptureMode::ReturnForComposer => "插入",
        };
        let (small_font, mono_font, done_font, done_text_w, chip_widths) =
            st.ensure_ui_metrics(mem_dc, ui_scale, primary_label);
        let loupe_font = st.ensure_loupe_font(loupe_scale);

        let pill_measure = bright_rect
            .filter(|sr| sr.width() > 2 && sr.height() > 2)
            .map(|sr| {
                let dpi_pct = (ui_scale * 100.0).round() as u32;
                let rw = sr.width();
                let rh = sr.height();
                if let Some((cw, ch, cdpi, ref cached_text, cached_tw)) = st.pill_measure_cache
                    && cw == rw
                    && ch == rh
                    && cdpi == dpi_pct
                {
                    return (cached_text.clone(), cached_tw);
                }
                let text = format!("{rw} × {rh} · DPI {dpi_pct}%");
                let tw = measure_text_w(mem_dc, &text, mono_font);
                st.pill_measure_cache = Some((rw, rh, dpi_pct, text.clone(), tw));
                (text, tw)
            });

        let mut active_pixels = Vec::new();
        let preview = st.preview.as_ref().map(|(sel, _, pixels)| {
            if let Some(ann) = &st.active_annotation {
                active_pixels.clone_from(pixels);
                composite_single_annotation_rgba(
                    &mut active_pixels,
                    sel.width() as u32,
                    sel.height() as u32,
                    sel.left,
                    sel.top,
                    ann,
                );
                active_pixels.as_slice()
            } else {
                pixels.as_slice()
            }
        });

        st.hits.clear();
        let mut text_cmds: Vec<TextDrawCmd> = Vec::with_capacity(24);
        let mut present_rects: Vec<RectBox> = Vec::with_capacity(24);

        // SAFETY: Flush any prior GDI draws, write background + SDF vector chrome directly into
        // the DIB slice, release the slice completely, then issue ClearType text draws on `mem_dc`.
        unsafe {
            if !GdiFlush().as_bool() {
                let _ = EndPaint(hwnd, &ps);
                return;
            }
            let dst = std::slice::from_raw_parts_mut(surface_bits, surface_byte_len);
            let stride = fw as usize * 4;
            let first_frame = !st.initialized;
            if first_frame {
                dst.copy_from_slice(&st.dim_bgra);
                st.initialized = true;
                st.full_present_needed = true;
            }

            let bw = sc(2, ui_scale);
            let border_in_pad = bw + sc(10, ui_scale);
            let border_out_pad = sc(12, ui_scale);
            let handles_changed = st.prev_had_handles != cur_has_handles;
            let preview_changed =
                st.active_annotation.is_some() || cur_preview_key != st.prev_preview_key;

            let mut restore_raw: Vec<RectBox> = Vec::with_capacity(st.dirty.len() + 16);
            restore_raw.append(&mut st.dirty);

            if first_frame {
                if let Some(cur) = bright_rect {
                    restore_raw.push(inflate_bounds(
                        cur.left,
                        cur.top,
                        cur.right,
                        cur.bottom,
                        border_out_pad,
                    ));
                }
            } else {
                restore_raw.extend(diff_bright_region_boxes(
                    st.previous.map(SelRect::to_box),
                    bright_rect.map(SelRect::to_box),
                    border_in_pad,
                    border_out_pad,
                    handles_changed,
                ));
                if preview_changed {
                    if let Some(sel) = st.selection {
                        restore_raw.push(sel.to_box());
                    } else if let Some((old_sel, _, _)) = st.prev_preview_key {
                        restore_raw.push(old_sel.to_box());
                    }
                }
            }

            let handle_pad = sc(10, ui_scale);
            let mut draw_handles = false;
            if cur_has_handles
                && let Some(sr) = bright_rect
                && sr.width() > 2
                && sr.height() > 2
            {
                let handle_boxes: [RectBox; 8] = OverlayState::handle_points(sr).map(|(hx, hy)| {
                    (
                        hx - handle_pad,
                        hy - handle_pad,
                        hx + handle_pad,
                        hy + handle_pad,
                    )
                });
                let any_handle_touched = first_frame
                    || st.previous != bright_rect
                    || handles_changed
                    || preview_changed
                    || restore_raw
                        .iter()
                        .any(|&rr| handle_boxes.iter().any(|&hb| boxes_intersect(rr, hb)));
                if any_handle_touched {
                    draw_handles = true;
                    restore_raw.extend(handle_boxes);
                }
            }

            let restore_rects = compact_dirty_boxes(&restore_raw, fw as i32, fh as i32);
            present_rects.extend_from_slice(&restore_rects);
            if !was_internal {
                present_rects.push((
                    ps.rcPaint.left,
                    ps.rcPaint.top,
                    ps.rcPaint.right,
                    ps.rcPaint.bottom,
                ));
            }

            for &(left, top, right, bottom) in &restore_rects {
                let left_b = left as usize * 4;
                let right_b = right as usize * 4;
                for y in top..bottom {
                    let off = y as usize * stride;
                    if let Some(sel) = bright_rect
                        && y >= sel.top
                        && y < sel.bottom
                    {
                        let l = left.max(sel.left);
                        let r = right.min(sel.right);
                        if r > l {
                            if l > left {
                                let rng = off + left_b..off + l as usize * 4;
                                dst[rng.clone()].copy_from_slice(&st.dim_bgra[rng]);
                            }
                            let mid_rng = off + l as usize * 4..off + r as usize * 4;
                            if let Some(rgba) = preview {
                                let start =
                                    (((y - sel.top) * sel.width() + l - sel.left) as usize) * 4;
                                for (d, s) in dst[mid_rng]
                                    .as_chunks_mut::<4>()
                                    .0
                                    .iter_mut()
                                    .zip(rgba[start..].as_chunks::<4>().0)
                                {
                                    d.copy_from_slice(&[s[2], s[1], s[0], 255]);
                                }
                            } else {
                                dst[mid_rng.clone()].copy_from_slice(&st.orig_bgra[mid_rng]);
                            }
                            if r < right {
                                let rng = off + r as usize * 4..off + right_b;
                                dst[rng.clone()].copy_from_slice(&st.dim_bgra[rng]);
                            }
                            continue;
                        }
                    }
                    let rng = off + left_b..off + right_b;
                    dst[rng.clone()].copy_from_slice(&st.dim_bgra[rng]);
                }
            }

            st.previous = bright_rect;
            st.prev_had_handles = cur_has_handles;
            st.prev_preview_key = cur_preview_key;

            let mut surf = Surface::new(dst, fw, fh, PixelOrder::Bgra);

            if let Some(sr) = bright_rect
                && sr.width() > 2
                && sr.height() > 2
            {
                let blue = [26, 75, 224, 255];
                surf.fill_rect(sr.left, sr.top, sr.right, sr.top + bw, blue);
                surf.fill_rect(sr.left, sr.bottom - bw, sr.right, sr.bottom, blue);
                surf.fill_rect(sr.left, sr.top, sr.left + bw, sr.bottom, blue);
                surf.fill_rect(sr.right - bw, sr.top, sr.right, sr.bottom, blue);

                if draw_handles {
                    let hr = (3.0 * ui_scale).round();
                    let hbw = (1.5 * ui_scale).max(1.5);
                    let handle_fill = if st.dark_mode {
                        [22, 22, 29, 255]
                    } else {
                        [255, 255, 255, 255]
                    };
                    for (hx, hy) in OverlayState::handle_points(sr) {
                        surf.fill_rounded_rect(
                            hx as f32 - hr,
                            hy as f32 - hr,
                            hx as f32 + hr,
                            hy as f32 + hr,
                            0.0,
                            handle_fill,
                            Some((blue, hbw)),
                        );
                    }
                }

                if let Some((pill_text, tw)) = pill_measure {
                    let pad_x = sc(10, ui_scale);
                    let pill_w = tw + pad_x * 2;
                    let pill_h = sc(24, ui_scale);
                    let gap = sc(8, ui_scale);
                    let pill_y = if sr.top >= pill_h + gap + sc(4, ui_scale) {
                        sr.top - pill_h - gap
                    } else {
                        sr.top + gap
                    };
                    let pill_left = sr.left.clamp(gap, (fw as i32 - pill_w - gap).max(gap));
                    let pill_rect = RECT {
                        left: pill_left,
                        top: pill_y,
                        right: pill_left + pill_w,
                        bottom: pill_y + pill_h,
                    };
                    let dirty_box = push_dirty_box(&mut st.dirty, pill_rect, sc(14, ui_scale));
                    present_rects.push(dirty_box);
                    surf.fill_rounded_shadow(
                        pill_rect.left as f32,
                        pill_rect.top as f32,
                        pill_rect.right as f32,
                        pill_rect.bottom as f32,
                        7.0 * ui_scale,
                        6.0 * ui_scale,
                        2.0 * ui_scale,
                        64,
                    );
                    surf.fill_rounded_rect(
                        pill_rect.left as f32,
                        pill_rect.top as f32,
                        pill_rect.right as f32,
                        pill_rect.bottom as f32,
                        7.0 * ui_scale,
                        [17, 17, 20, 242],
                        Some(([63, 63, 70, 255], (1.0 * ui_scale).max(1.0))),
                    );
                    text_cmds.push(TextDrawCmd {
                        rect: pill_rect,
                        text: pill_text,
                        color: rgba_to_colorref([244, 244, 245, 255]),
                        font: mono_font,
                        centered: true,
                    });
                }
            }

            // Live WYSIWYG backdrop pill / subtle focus box behind active text EDIT control.
            if let Some(edit_r) = st.text_edit_rect
                && st.text_edit_hwnd.is_some()
            {
                let dirty_box = push_dirty_box(&mut st.dirty, edit_r, sc(16, st.text_edit_scale));
                present_rects.push(dirty_box);
                let (_fg, bg, border) =
                    live_text_edit_colors(st.opts.color(), st.opts.text_box, st.dark_mode);
                let (_, _, radius) = text_box_padding(i32::from(st.edit_height.max(12)));
                surf.fill_rounded_rect(
                    edit_r.left as f32,
                    edit_r.top as f32,
                    edit_r.right as f32,
                    edit_r.bottom as f32,
                    radius,
                    bg,
                    border.map(|b| (b, (1.25 * st.text_edit_scale).max(1.2))),
                );
            }

            if st.selection.is_none() || matches!(st.drag, DragMode::Selecting { .. }) {
                draw_loupe_sdf(
                    &mut surf,
                    st,
                    loupe_scale,
                    loupe_font,
                    &mut text_cmds,
                    &mut present_rects,
                );
            }

            if let Some(sel) = st.selection
                && !matches!(st.drag, DragMode::Selecting { .. })
                && sel.width() >= 4
                && sel.height() >= 4
            {
                draw_toolbar_sdf(
                    &mut surf,
                    st,
                    sel,
                    ui_scale,
                    primary_label,
                    done_text_w,
                    done_font,
                    small_font,
                    &chip_widths,
                    &mut text_cmds,
                    &mut present_rects,
                );
            }
        }

        // Render ClearType text labels cleanly on top of the finished SDF surface.
        flush_text_cmds(mem_dc, &text_cmds);

        // SAFETY: Present only the modified dirty rectangles via BitBlt (or full frame on first paint),
        // then end paint cleanly. Cached fonts stay alive in `OverlayState` across frames.
        unsafe {
            if st.full_present_needed {
                let _ = BitBlt(hdc, 0, 0, fw as i32, fh as i32, Some(mem_dc), 0, 0, SRCCOPY);
                st.full_present_needed = false;
            } else {
                let blits = compact_dirty_boxes(&present_rects, fw as i32, fh as i32);
                for (l, t, r, b) in blits {
                    let _ = BitBlt(hdc, l, t, r - l, b - t, Some(mem_dc), l, t, SRCCOPY);
                }
            }
            let _ = EndPaint(hwnd, &ps);
        }
    }

    #[derive(Clone, Copy)]
    struct ToolbarChipWidths {
        solid: i32,
        thin: i32,
        pen: i32,
        highlighter: i32,
        pixelate: i32,
        blur: i32,
        sz14: i32,
        sz18: i32,
        sz24: i32,
        plain: i32,
        boxed: i32,
    }

    fn draw_loupe_sdf(
        surf: &mut Surface<'_>,
        st: &mut OverlayState<'_>,
        scale: f32,
        loupe_font: HFONT,
        text_cmds: &mut Vec<TextDrawCmd>,
        present_rects: &mut Vec<RectBox>,
    ) {
        let fw = st.frame.width() as i32;
        let fh = st.frame.height() as i32;
        let (ml, mt, mr, mb) = st.frame.monitor_local_bounds(st.cursor_x, st.cursor_y);

        let cell = sc(8, scale);
        let half_cols = 7;
        let half_rows = 4;
        let grid_w = (half_cols * 2 + 1) * cell;
        let grid_h = (half_rows * 2 + 1) * cell;
        let pad = sc(6, scale);
        let footer_h = sc(40, scale);
        let box_w = grid_w + pad * 2;
        let box_h = grid_h + pad * 2 + footer_h;
        let offset = sc(18, scale);
        let margin = sc(8, scale);

        let lx = if st.cursor_x + offset + box_w < mr - margin {
            st.cursor_x + offset
        } else {
            (st.cursor_x - offset - box_w).max(ml + margin)
        };
        let ly = if st.cursor_y + offset + box_h < mb - margin {
            st.cursor_y + offset
        } else {
            (st.cursor_y - offset - box_h).max(mt + margin)
        };

        let container = RECT {
            left: lx,
            top: ly,
            right: lx + box_w,
            bottom: ly + box_h,
        };
        // Always inflate dirty rect to cover border + soft elevation shadow cleanly (zero trails!).
        let dirty_box = push_dirty_box(&mut st.dirty, container, sc(16, scale));
        present_rects.push(dirty_box);

        surf.fill_rounded_shadow(
            container.left as f32,
            container.top as f32,
            container.right as f32,
            container.bottom as f32,
            9.0 * scale,
            8.0 * scale,
            3.0 * scale,
            72,
        );
        surf.fill_rounded_rect(
            container.left as f32,
            container.top as f32,
            container.right as f32,
            container.bottom as f32,
            9.0 * scale,
            [17, 17, 20, 248],
            Some(([63, 63, 70, 255], (1.0 * scale).max(1.0))),
        );

        let grid_x = lx + pad;
        let grid_y = ly + pad;
        let rgba = st.frame.rgba();
        for dy in -half_rows..=half_rows {
            for dx in -half_cols..=half_cols {
                let sx = (st.cursor_x + dx).clamp(0, fw - 1) as usize;
                let sy = (st.cursor_y + dy).clamp(0, fh - 1) as usize;
                let idx = (sy * (st.frame.width() as usize) + sx) * 4;
                let px = grid_x + (dx + half_cols) * cell;
                let py = grid_y + (dy + half_rows) * cell;
                surf.fill_rect(
                    px,
                    py,
                    px + cell,
                    py + cell,
                    [rgba[idx], rgba[idx + 1], rgba[idx + 2], 255],
                );
            }
        }

        // Crosshair intersecting center pixel.
        let cx_cell = grid_x + half_cols * cell;
        let cy_cell = grid_y + half_rows * cell;
        let cross_w = sc(1, scale);
        let cross_blue = [37, 99, 235, 220];
        surf.fill_rect(
            grid_x,
            cy_cell + cell / 2 - cross_w / 2,
            grid_x + grid_w,
            cy_cell + cell / 2 - cross_w / 2 + cross_w,
            cross_blue,
        );
        surf.fill_rect(
            cx_cell + cell / 2 - cross_w / 2,
            grid_y,
            cx_cell + cell / 2 - cross_w / 2 + cross_w,
            grid_y + grid_h,
            cross_blue,
        );

        let pidx =
            ((st.cursor_y as usize) * (st.frame.width() as usize) + (st.cursor_x as usize)) * 4;
        let cr = rgba[pidx];
        let cg = rgba[pidx + 1];
        let cb = rgba[pidx + 2];

        surf.fill_rounded_rect(
            (cx_cell - 1) as f32,
            (cy_cell - 1) as f32,
            (cx_cell + cell + 1) as f32,
            (cy_cell + cell + 1) as f32,
            1.5 * scale,
            [cr, cg, cb, 255],
            Some(([26, 75, 224, 255], (1.25 * scale).max(1.0))),
        );

        let foot_top = grid_y + grid_h + sc(4, scale);
        let line_h = sc(17, scale);
        let pos_line = format!(
            "POS ({}, {})",
            st.frame.origin_x() + st.cursor_x,
            st.frame.origin_y() + st.cursor_y
        );
        let rgb_line = format!("RGB {}, {}, {}", cr, cg, cb);

        text_cmds.push(TextDrawCmd {
            rect: RECT {
                left: grid_x,
                top: foot_top,
                right: grid_x + grid_w,
                bottom: foot_top + line_h,
            },
            text: pos_line,
            color: rgba_to_colorref([228, 228, 231, 255]),
            font: loupe_font,
            centered: false,
        });

        let sw = sc(9, scale);
        let sw_y = foot_top + line_h + (line_h - sw) / 2;
        surf.fill_rounded_rect(
            grid_x as f32,
            sw_y as f32,
            (grid_x + sw) as f32,
            (sw_y + sw) as f32,
            2.0 * scale,
            [cr, cg, cb, 255],
            Some(([161, 161, 170, 255], 1.0)),
        );
        text_cmds.push(TextDrawCmd {
            rect: RECT {
                left: grid_x + sw + sc(6, scale),
                top: foot_top + line_h,
                right: grid_x + grid_w,
                bottom: foot_top + line_h * 2,
            },
            text: rgb_line,
            color: rgba_to_colorref([161, 161, 170, 255]),
            font: loupe_font,
            centered: false,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_toolbar_sdf(
        surf: &mut Surface<'_>,
        st: &mut OverlayState<'_>,
        sel: SelRect,
        scale: f32,
        primary_label: &str,
        done_text_w: i32,
        done_font: HFONT,
        small_font: HFONT,
        chip_widths: &ToolbarChipWidths,
        text_cmds: &mut Vec<TextDrawCmd>,
        present_rects: &mut Vec<RectBox>,
    ) {
        let pal = ToolbarPalette::for_theme(st.dark_mode);
        let (ml, mt, mr, mb) =
            st.frame
                .selection_monitor_bounds(sel.left, sel.top, sel.width(), sel.height());

        let pad_x = sc(8, scale);
        let btn_w = sc(32, scale);
        let btn_h = sc(32, scale);
        let btn_gap = sc(4, scale);
        let sep_gap = sc(6, scale);
        let sep_w = sc(1, scale);
        let done_w = sc(12, scale) + sc(14, scale) + sc(5, scale) + done_text_w + sc(12, scale);

        let bar_w = pad_x * 2
            + 5 * btn_w
            + 4 * btn_gap
            + (sep_gap * 2 + sep_w)
            + 2 * btn_w
            + btn_gap
            + (sep_gap * 2 + sep_w)
            + btn_w
            + btn_gap
            + done_w;
        let bar_h = sc(44, scale);
        let sub_h = sc(36, scale);
        let sub_gap = sc(6, scale);
        let has_sub = st.opts.tool != ToolKind::None;
        let total_h = if has_sub {
            bar_h + sub_gap + sub_h
        } else {
            bar_h
        };
        let margin = sc(8, scale);
        let offset = sc(10, scale);

        let bar_x = (sel.right - bar_w).clamp(ml + margin, (mr - bar_w - margin).max(ml + margin));
        let place_below = sel.bottom + offset + total_h <= mb - margin;
        let place_above = !place_below && sel.top - offset - total_h >= mt + margin;
        let bar_y = if place_below {
            sel.bottom + offset
        } else if place_above {
            sel.top - offset - bar_h
        } else {
            (sel.bottom - total_h - offset)
                .clamp(mt + margin, (mb - total_h - margin).max(mt + margin))
        };
        let sub_y = if place_above {
            bar_y - sub_gap - sub_h
        } else {
            bar_y + bar_h + sub_gap
        };

        if let Some(ref err_msg) = st.error_banner {
            let err_h = sc(28, scale);
            let err_top = (bar_y - err_h - sc(6, scale)).max(mt + margin);
            let err_r = RECT {
                left: bar_x,
                top: err_top,
                right: bar_x + bar_w,
                bottom: err_top + err_h,
            };
            let dirty_box = push_dirty_box(&mut st.dirty, err_r, sc(12, scale));
            present_rects.push(dirty_box);
            surf.fill_rounded_rect(
                err_r.left as f32,
                err_r.top as f32,
                err_r.right as f32,
                err_r.bottom as f32,
                8.0 * scale,
                [254, 242, 242, 255],
                Some(([220, 38, 38, 255], (1.0 * scale).max(1.0))),
            );
            text_cmds.push(TextDrawCmd {
                rect: RECT {
                    left: err_r.left + sc(10, scale),
                    top: err_r.top,
                    right: err_r.right - sc(10, scale),
                    bottom: err_r.bottom,
                },
                text: err_msg.clone(),
                color: rgba_to_colorref([185, 28, 28, 255]),
                font: small_font,
                centered: false,
            });
        }

        let bar_rect = RECT {
            left: bar_x,
            top: bar_y,
            right: bar_x + bar_w,
            bottom: bar_y + bar_h,
        };
        let bar_dirty = push_dirty_box(&mut st.dirty, bar_rect, sc(16, scale));
        present_rects.push(bar_dirty);
        let bar_r = 8.0 * scale;
        surf.fill_rounded_shadow(
            bar_rect.left as f32,
            bar_rect.top as f32,
            bar_rect.right as f32,
            bar_rect.bottom as f32,
            bar_r,
            9.0 * scale,
            3.0 * scale,
            if st.dark_mode { 92 } else { 52 },
        );
        surf.fill_rounded_rect(
            bar_rect.left as f32,
            bar_rect.top as f32,
            bar_rect.right as f32,
            bar_rect.bottom as f32,
            bar_r,
            pal.bar_bg,
            Some((pal.bar_border, (1.0 * scale).max(1.0))),
        );

        let mut x = bar_x + pad_x;
        let btn_y = bar_y + (bar_h - btn_h) / 2;
        let btn_r = 4.0 * scale;
        let div_top = bar_y + sc(13, scale);
        let div_bot = bar_y + bar_h - sc(13, scale);

        let tools: &[(ToolKind, GlyphKind)] = &[
            (ToolKind::Shape, GlyphKind::Square),
            (ToolKind::Arrow, GlyphKind::ArrowUpRight),
            (ToolKind::Brush, GlyphKind::Pencil),
            (ToolKind::Mosaic, GlyphKind::MosaicGrid),
            (ToolKind::Text, GlyphKind::TypeT),
        ];

        for &(kind, glyph) in tools {
            let action = UiHitAction::Tool(kind);
            let active = st.opts.tool == kind;
            let hovered = st.hovered_action == Some(action);
            let r = RECT {
                left: x,
                top: btn_y,
                right: x + btn_w,
                bottom: btn_y + btn_h,
            };
            if active {
                surf.fill_rounded_rect(
                    r.left as f32,
                    r.top as f32,
                    r.right as f32,
                    r.bottom as f32,
                    btn_r,
                    pal.active_bg,
                    None,
                );
            } else if hovered {
                surf.fill_rounded_rect(
                    r.left as f32,
                    r.top as f32,
                    r.right as f32,
                    r.bottom as f32,
                    btn_r,
                    pal.hover_bg,
                    None,
                );
            }
            draw_toolbar_glyph(
                surf,
                (r.left, r.top, r.right, r.bottom),
                glyph,
                if active {
                    pal.active_fg
                } else {
                    pal.text_primary
                },
                scale,
            );
            st.hits.push(ButtonHit { rect: r, action });
            x += btn_w + btn_gap;
        }

        x = x - btn_gap + sep_gap;
        surf.fill_rect(x, div_top, x + sep_w, div_bot, pal.divider);
        x += sep_w + sep_gap;

        for (glyph, enabled, action) in [
            (GlyphKind::Undo, st.stack.can_undo(), UiHitAction::Undo),
            (GlyphKind::Redo, st.stack.can_redo(), UiHitAction::Redo),
        ] {
            let hovered = enabled && st.hovered_action == Some(action);
            let r = RECT {
                left: x,
                top: btn_y,
                right: x + btn_w,
                bottom: btn_y + btn_h,
            };
            if hovered {
                surf.fill_rounded_rect(
                    r.left as f32,
                    r.top as f32,
                    r.right as f32,
                    r.bottom as f32,
                    btn_r,
                    pal.hover_bg,
                    None,
                );
            }
            draw_toolbar_glyph(
                surf,
                (r.left, r.top, r.right, r.bottom),
                glyph,
                if enabled {
                    if hovered {
                        pal.text_primary
                    } else {
                        pal.text_secondary
                    }
                } else {
                    pal.text_muted
                },
                scale,
            );
            st.hits.push(ButtonHit { rect: r, action });
            x += btn_w + btn_gap;
        }

        x = x - btn_gap + sep_gap;
        surf.fill_rect(x, div_top, x + sep_w, div_bot, pal.divider);
        x += sep_w + sep_gap;

        let cancel_hovered = st.hovered_action == Some(UiHitAction::Cancel);
        let cancel_r = RECT {
            left: x,
            top: btn_y,
            right: x + btn_w,
            bottom: btn_y + btn_h,
        };
        if cancel_hovered {
            surf.fill_rounded_rect(
                cancel_r.left as f32,
                cancel_r.top as f32,
                cancel_r.right as f32,
                cancel_r.bottom as f32,
                btn_r,
                pal.danger_hover_bg,
                None,
            );
        }
        draw_toolbar_glyph(
            surf,
            (cancel_r.left, cancel_r.top, cancel_r.right, cancel_r.bottom),
            GlyphKind::CancelX,
            if cancel_hovered {
                pal.danger_fg
            } else {
                pal.text_secondary
            },
            scale,
        );
        st.hits.push(ButtonHit {
            rect: cancel_r,
            action: UiHitAction::Cancel,
        });
        x += btn_w + btn_gap;

        let done_hovered = st.hovered_action == Some(UiHitAction::Done);
        let done_r = RECT {
            left: x,
            top: btn_y,
            right: x + done_w,
            bottom: btn_y + btn_h,
        };
        let done_bg = if done_hovered {
            pal.primary_hover_bg
        } else {
            pal.primary_bg
        };
        surf.fill_rounded_rect(
            done_r.left as f32,
            done_r.top as f32,
            done_r.right as f32,
            done_r.bottom as f32,
            btn_r,
            done_bg,
            None,
        );
        draw_toolbar_glyph(
            surf,
            (
                done_r.left + sc(9, scale),
                done_r.top,
                done_r.left + sc(23, scale),
                done_r.bottom,
            ),
            GlyphKind::Check,
            [255, 255, 255, 255],
            scale * 0.9,
        );
        text_cmds.push(TextDrawCmd {
            rect: RECT {
                left: done_r.left + sc(27, scale),
                top: done_r.top,
                right: done_r.right - sc(8, scale),
                bottom: done_r.bottom,
            },
            text: primary_label.to_owned(),
            color: rgba_to_colorref([255, 255, 255, 255]),
            font: done_font,
            centered: false,
        });
        st.hits.push(ButtonHit {
            rect: done_r,
            action: UiHitAction::Done,
        });

        if has_sub {
            draw_sub_option_bar_sdf(
                surf,
                st,
                pal,
                bar_x,
                sub_y,
                scale,
                small_font,
                chip_widths,
                ml,
                mr,
                text_cmds,
                present_rects,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_sub_option_bar_sdf(
        surf: &mut Surface<'_>,
        st: &mut OverlayState<'_>,
        pal: ToolbarPalette,
        anchor_x: i32,
        y0: i32,
        scale: f32,
        font: HFONT,
        cw: &ToolbarChipWidths,
        mon_left: i32,
        mon_right: i32,
        text_cmds: &mut Vec<TextDrawCmd>,
        present_rects: &mut Vec<RectBox>,
    ) {
        let pad_x = sc(6, scale);
        let sub_h = sc(36, scale);
        let bh = sc(26, scale);
        let by = y0 + (sub_h - bh) / 2;
        let btn_r = 4.0 * scale;
        let gap = sc(4, scale);
        let sep_gap = sc(6, scale);
        let sep_w = sc(1, scale);
        let icon_w = sc(28, scale);
        let dot_btn_w = sc(28, scale);
        let swatch_step = sc(24, scale);
        let swatches_w = 5 * swatch_step - sc(2, scale);

        let opts = st.opts;
        let content_w = match opts.tool {
            ToolKind::Shape => {
                2 * icon_w
                    + gap
                    + (sep_gap * 2 + sep_w)
                    + 3 * dot_btn_w
                    + 2 * gap
                    + (sep_gap * 2 + sep_w)
                    + swatches_w
            }
            ToolKind::Arrow => {
                cw.solid
                    + gap
                    + cw.thin
                    + (sep_gap * 2 + sep_w)
                    + 3 * dot_btn_w
                    + 2 * gap
                    + (sep_gap * 2 + sep_w)
                    + swatches_w
            }
            ToolKind::Brush => {
                cw.pen
                    + gap
                    + cw.highlighter
                    + (sep_gap * 2 + sep_w)
                    + 3 * dot_btn_w
                    + 2 * gap
                    + (sep_gap * 2 + sep_w)
                    + swatches_w
            }
            ToolKind::Mosaic => {
                cw.pixelate
                    + gap
                    + cw.blur
                    + (sep_gap * 2 + sep_w)
                    + 2 * icon_w
                    + gap
                    + (sep_gap * 2 + sep_w)
                    + 3 * dot_btn_w
                    + 2 * gap
            }
            ToolKind::Text => {
                cw.sz14
                    + gap
                    + cw.sz18
                    + gap
                    + cw.sz24
                    + (sep_gap * 2 + sep_w)
                    + cw.plain
                    + gap
                    + cw.boxed
                    + (sep_gap * 2 + sep_w)
                    + swatches_w
            }
            ToolKind::None => return,
        };

        let sub_w = pad_x * 2 + content_w;
        let margin = sc(8, scale);
        let x0 = anchor_x.clamp(
            mon_left + margin,
            (mon_right - sub_w - margin).max(mon_left + margin),
        );

        let sub_rect = RECT {
            left: x0,
            top: y0,
            right: x0 + sub_w,
            bottom: y0 + sub_h,
        };
        let sub_dirty = push_dirty_box(&mut st.dirty, sub_rect, sc(16, scale));
        present_rects.push(sub_dirty);

        let sub_r = 8.0 * scale;
        surf.fill_rounded_shadow(
            x0 as f32,
            y0 as f32,
            (x0 + sub_w) as f32,
            (y0 + sub_h) as f32,
            sub_r,
            8.0 * scale,
            3.0 * scale,
            if st.dark_mode { 84 } else { 46 },
        );
        surf.fill_rounded_rect(
            x0 as f32,
            y0 as f32,
            (x0 + sub_w) as f32,
            (y0 + sub_h) as f32,
            sub_r,
            pal.bar_bg,
            Some((pal.bar_border, (1.0 * scale).max(1.0))),
        );

        let mut x = x0 + pad_x;
        let div_top = y0 + sc(9, scale);
        let div_bot = y0 + sub_h - sc(9, scale);
        let hovered_action = st.hovered_action;

        let push_chip = |surf: &mut Surface<'_>,
                         hits: &mut Vec<ButtonHit>,
                         cmds: &mut Vec<TextDrawCmd>,
                         x: &mut i32,
                         w: i32,
                         label: &str,
                         active: bool,
                         action: UiHitAction| {
            let r = RECT {
                left: *x,
                top: by,
                right: *x + w,
                bottom: by + bh,
            };
            let hovered = hovered_action == Some(action);
            if active {
                surf.fill_rounded_rect(
                    r.left as f32,
                    r.top as f32,
                    r.right as f32,
                    r.bottom as f32,
                    btn_r,
                    pal.active_bg,
                    None,
                );
            } else if hovered {
                surf.fill_rounded_rect(
                    r.left as f32,
                    r.top as f32,
                    r.right as f32,
                    r.bottom as f32,
                    btn_r,
                    pal.hover_bg,
                    None,
                );
            }
            cmds.push(TextDrawCmd {
                rect: r,
                text: label.to_owned(),
                color: rgba_to_colorref(if active {
                    pal.active_fg
                } else if hovered {
                    pal.text_primary
                } else {
                    pal.text_secondary
                }),
                font,
                centered: true,
            });
            hits.push(ButtonHit { rect: r, action });
            *x += w + gap;
        };

        let push_icon = |surf: &mut Surface<'_>,
                         hits: &mut Vec<ButtonHit>,
                         x: &mut i32,
                         glyph: GlyphKind,
                         active: bool,
                         action: UiHitAction| {
            let r = RECT {
                left: *x,
                top: by,
                right: *x + icon_w,
                bottom: by + bh,
            };
            let hovered = hovered_action == Some(action);
            if active {
                surf.fill_rounded_rect(
                    r.left as f32,
                    r.top as f32,
                    r.right as f32,
                    r.bottom as f32,
                    btn_r,
                    pal.active_bg,
                    None,
                );
            } else if hovered {
                surf.fill_rounded_rect(
                    r.left as f32,
                    r.top as f32,
                    r.right as f32,
                    r.bottom as f32,
                    btn_r,
                    pal.hover_bg,
                    None,
                );
            }
            draw_toolbar_glyph(
                surf,
                (r.left, r.top, r.right, r.bottom),
                glyph,
                if active {
                    pal.active_fg
                } else if hovered {
                    pal.text_primary
                } else {
                    pal.text_secondary
                },
                scale * 0.88,
            );
            hits.push(ButtonHit { rect: r, action });
            *x += icon_w + gap;
        };

        let push_size_dots = |surf: &mut Surface<'_>,
                              hits: &mut Vec<ButtonHit>,
                              x: &mut i32,
                              current: u8,
                              levels: [(u8, f32); 3],
                              selected_dot_color: [u8; 4],
                              make_action: fn(u8) -> UiHitAction| {
            for (val, diam_dp) in levels {
                let action = make_action(val);
                let active = current == val;
                let hovered = hovered_action == Some(action);
                let r = RECT {
                    left: *x,
                    top: by,
                    right: *x + dot_btn_w,
                    bottom: by + bh,
                };
                if active {
                    surf.fill_rounded_rect(
                        r.left as f32,
                        r.top as f32,
                        r.right as f32,
                        r.bottom as f32,
                        btn_r,
                        pal.surface_bg,
                        Some((pal.border_strong, (1.0 * scale).max(1.0))),
                    );
                } else if hovered {
                    surf.fill_rounded_rect(
                        r.left as f32,
                        r.top as f32,
                        r.right as f32,
                        r.bottom as f32,
                        btn_r,
                        pal.hover_bg,
                        None,
                    );
                }
                let dot_color = if active {
                    selected_dot_color
                } else if hovered {
                    pal.text_primary
                } else {
                    pal.text_secondary
                };
                let dot_border = (active && dot_color == [255, 255, 255, 255])
                    .then_some((pal.swatch_border, (1.0 * scale).max(1.0)));
                surf.fill_circle(
                    (r.left + r.right) as f32 * 0.5,
                    (r.top + r.bottom) as f32 * 0.5,
                    (diam_dp * 0.5 * scale).max(1.5),
                    dot_color,
                    dot_border,
                );
                hits.push(ButtonHit { rect: r, action });
                *x += dot_btn_w + gap;
            }
        };

        let emit_sep = |surf: &mut Surface<'_>, x: &mut i32| {
            *x = *x - gap + sep_gap;
            surf.fill_rect(*x, div_top, *x + sep_w, div_bot, pal.divider);
            *x += sep_w + sep_gap;
        };

        match opts.tool {
            ToolKind::Shape => {
                push_icon(
                    surf,
                    &mut st.hits,
                    &mut x,
                    GlyphKind::Square,
                    opts.shape_style == ShapeStyle::Rect,
                    UiHitAction::SetShapeStyle(ShapeStyle::Rect),
                );
                push_icon(
                    surf,
                    &mut st.hits,
                    &mut x,
                    GlyphKind::Circle,
                    opts.shape_style == ShapeStyle::Ellipse,
                    UiHitAction::SetShapeStyle(ShapeStyle::Ellipse),
                );
                emit_sep(surf, &mut x);
                push_size_dots(
                    surf,
                    &mut st.hits,
                    &mut x,
                    opts.stroke_width,
                    [(2, 4.5), (4, 7.5), (6, 10.5)],
                    opts.color(),
                    UiHitAction::SetStrokeWidth,
                );
                emit_sep(surf, &mut x);
                draw_color_swatches_sdf(surf, st, pal, x, y0 + sub_h / 2, scale);
            }
            ToolKind::Arrow => {
                push_chip(
                    surf,
                    &mut st.hits,
                    text_cmds,
                    &mut x,
                    cw.solid,
                    "实心",
                    opts.arrow_style == ArrowStyle::Solid,
                    UiHitAction::SetArrowStyle(ArrowStyle::Solid),
                );
                push_chip(
                    surf,
                    &mut st.hits,
                    text_cmds,
                    &mut x,
                    cw.thin,
                    "细线",
                    opts.arrow_style == ArrowStyle::Thin,
                    UiHitAction::SetArrowStyle(ArrowStyle::Thin),
                );
                emit_sep(surf, &mut x);
                push_size_dots(
                    surf,
                    &mut st.hits,
                    &mut x,
                    opts.stroke_width,
                    [(2, 4.5), (4, 7.5), (6, 10.5)],
                    opts.color(),
                    UiHitAction::SetStrokeWidth,
                );
                emit_sep(surf, &mut x);
                draw_color_swatches_sdf(surf, st, pal, x, y0 + sub_h / 2, scale);
            }
            ToolKind::Brush => {
                push_chip(
                    surf,
                    &mut st.hits,
                    text_cmds,
                    &mut x,
                    cw.pen,
                    "画笔",
                    opts.brush_style == BrushStyle::Pen,
                    UiHitAction::SetBrushStyle(BrushStyle::Pen),
                );
                push_chip(
                    surf,
                    &mut st.hits,
                    text_cmds,
                    &mut x,
                    cw.highlighter,
                    "荧光",
                    opts.brush_style == BrushStyle::Highlighter,
                    UiHitAction::SetBrushStyle(BrushStyle::Highlighter),
                );
                emit_sep(surf, &mut x);
                push_size_dots(
                    surf,
                    &mut st.hits,
                    &mut x,
                    opts.stroke_width,
                    [(2, 4.5), (4, 7.5), (6, 10.5)],
                    opts.color(),
                    UiHitAction::SetStrokeWidth,
                );
                emit_sep(surf, &mut x);
                draw_color_swatches_sdf(surf, st, pal, x, y0 + sub_h / 2, scale);
            }
            ToolKind::Mosaic => {
                push_chip(
                    surf,
                    &mut st.hits,
                    text_cmds,
                    &mut x,
                    cw.pixelate,
                    "马赛克",
                    opts.mosaic_style == MosaicStyle::Pixelate,
                    UiHitAction::SetMosaicStyle(MosaicStyle::Pixelate),
                );
                push_chip(
                    surf,
                    &mut st.hits,
                    text_cmds,
                    &mut x,
                    cw.blur,
                    "模糊",
                    opts.mosaic_style == MosaicStyle::Blur,
                    UiHitAction::SetMosaicStyle(MosaicStyle::Blur),
                );
                emit_sep(surf, &mut x);
                push_icon(
                    surf,
                    &mut st.hits,
                    &mut x,
                    GlyphKind::Square,
                    opts.mosaic_shape == MosaicShape::Box,
                    UiHitAction::SetMosaicShape(MosaicShape::Box),
                );
                push_icon(
                    surf,
                    &mut st.hits,
                    &mut x,
                    GlyphKind::Pencil,
                    opts.mosaic_shape == MosaicShape::Brush,
                    UiHitAction::SetMosaicShape(MosaicShape::Brush),
                );
                emit_sep(surf, &mut x);
                push_size_dots(
                    surf,
                    &mut st.hits,
                    &mut x,
                    opts.mosaic_strength,
                    [(1, 4.5), (2, 7.5), (3, 10.5)],
                    pal.text_primary,
                    UiHitAction::SetMosaicStrength,
                );
            }
            ToolKind::Text => {
                for (sz, lbl, w) in [
                    (14u8, "14", cw.sz14),
                    (18, "18", cw.sz18),
                    (24, "24", cw.sz24),
                ] {
                    push_chip(
                        surf,
                        &mut st.hits,
                        text_cmds,
                        &mut x,
                        w,
                        lbl,
                        opts.text_size == sz,
                        UiHitAction::SetTextSize(sz),
                    );
                }
                emit_sep(surf, &mut x);
                push_chip(
                    surf,
                    &mut st.hits,
                    text_cmds,
                    &mut x,
                    cw.plain,
                    "无底",
                    opts.text_box == TextBoxStyle::Plain,
                    UiHitAction::SetTextBox(TextBoxStyle::Plain),
                );
                push_chip(
                    surf,
                    &mut st.hits,
                    text_cmds,
                    &mut x,
                    cw.boxed,
                    "底框",
                    opts.text_box == TextBoxStyle::Boxed,
                    UiHitAction::SetTextBox(TextBoxStyle::Boxed),
                );
                emit_sep(surf, &mut x);
                draw_color_swatches_sdf(surf, st, pal, x, y0 + sub_h / 2, scale);
            }
            ToolKind::None => {}
        }
    }

    fn draw_color_swatches_sdf(
        surf: &mut Surface<'_>,
        st: &mut OverlayState<'_>,
        pal: ToolbarPalette,
        mut x: i32,
        cy: i32,
        scale: f32,
    ) {
        // 5 semantic swatches matching `hjDAt`: Red / Amber / Green / Blue / Ink (light) or White (dark).
        let indices = [0usize, 1, 2, 3, if st.dark_mode { 5 } else { 4 }];
        let dot_r = 7.0 * scale;
        let ring_r = 10.0 * scale;
        let hit_r = sc(11, scale);
        let step = sc(24, scale);
        let ring_w = (1.8 * scale).max(1.5);

        for idx in indices {
            let c = PALETTE_COLORS[idx];
            let cx = x + hit_r;
            let selected = st.opts.color_index == idx;
            let hovered = st.hovered_action == Some(UiHitAction::SetColor(idx));
            if selected {
                surf.stroke_circle(cx as f32, cy as f32, ring_r, ring_w, pal.swatch_ring);
            } else if hovered {
                surf.fill_circle(cx as f32, cy as f32, ring_r, pal.hover_bg, None);
            }
            let border = if idx == 5 {
                Some((pal.swatch_border, (1.0 * scale).max(1.0)))
            } else {
                None
            };
            surf.fill_circle(cx as f32, cy as f32, dot_r, c, border);
            st.hits.push(ButtonHit {
                rect: RECT {
                    left: cx - hit_r,
                    top: cy - hit_r,
                    right: cx + hit_r,
                    bottom: cy + hit_r,
                },
                action: UiHitAction::SetColor(idx),
            });
            x += step;
        }
    }

    fn loword_i32(lp: LPARAM) -> i32 {
        (lp.0 as u16) as i16 as i32
    }

    fn hiword_i32(lp: LPARAM) -> i32 {
        ((lp.0 >> 16) as u16) as i16 as i32
    }

    unsafe extern "system" fn overlay_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_CTLCOLOREDIT => {
                let target_hwnd = HWND(lparam.0 as *mut _);
                if let Some((fg, bg, brush)) = with_live_state(hwnd, |st| {
                    if st.text_edit_hwnd != Some(target_hwnd) {
                        return None;
                    }
                    let brush = st.text_edit_bg_brush?;
                    let (fg, bg, _) =
                        live_text_edit_colors(st.opts.color(), st.opts.text_box, st.dark_mode);
                    Some((fg, bg, brush))
                })
                .flatten()
                {
                    let edit_dc = HDC(wparam.0 as *mut _);
                    // SAFETY: Setting text & background colors on child EDIT DC per `WM_CTLCOLOREDIT`.
                    unsafe {
                        let _ = SetTextColor(edit_dc, rgba_to_colorref(fg));
                        let _ = SetBkColor(edit_dc, rgba_to_colorref(bg));
                    }
                    return LRESULT(brush.0 as isize);
                }
            }
            WM_COMMAND => {
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                let ctrl = HWND(lparam.0 as *mut _);
                if code == EN_CHANGE
                    && with_live_state(hwnd, |st| st.text_edit_hwnd == Some(ctrl)).unwrap_or(false)
                {
                    sync_live_text_edit(hwnd, false);
                    return LRESULT(0);
                }
            }
            WM_SETCURSOR => {
                if let Some(cursor_id) = with_live_state(hwnd, |st| {
                    let x = st.cursor_x;
                    let y = st.cursor_y;
                    if st.hit_button_at(x, y).is_some() {
                        return IDC_ARROW;
                    }
                    if let Some(sel) = st.selection {
                        if let Some(handle) = st.hit_handle(sel, x, y) {
                            return match handle {
                                0 | 4 => IDC_SIZENWSE,
                                2 | 6 => IDC_SIZENESW,
                                1 | 5 => IDC_SIZENS,
                                3 | 7 => IDC_SIZEWE,
                                _ => IDC_ARROW,
                            };
                        }
                        if sel.contains(x, y) {
                            return match st.opts.tool {
                                ToolKind::None => IDC_SIZEALL,
                                ToolKind::Text => IDC_IBEAM,
                                _ => IDC_CROSS,
                            };
                        }
                    }
                    IDC_CROSS
                }) {
                    // SAFETY: Sets standard Win32 cursor for current hit zone.
                    unsafe {
                        if let Ok(cur) = LoadCursorW(None, cursor_id) {
                            let _ = SetCursor(Some(cur));
                        }
                    }
                    return LRESULT(1);
                }
            }
            WM_PAINT => {
                if with_live_state(hwnd, |st| paint_overlay(hwnd, st)).is_some() {
                    return LRESULT(0);
                }
            }
            WM_KEYDOWN => {
                let vk = wparam.0 as u16;
                // SAFETY: `GetKeyState` queries synchronous keyboard modifier state.
                let ctrl_down =
                    (unsafe { GetKeyState(i32::from(VK_CONTROL.0)) } & 0x8000u16 as i16) != 0;
                if let Some((true, ops)) = with_live_state(hwnd, |st| {
                    let mut ops = PendingWinOps::default();
                    if vk == VK_ESCAPE.0 {
                        if st.text_edit_hwnd.is_some() {
                            ops.cancel_edit_and_restore_focus = true;
                            ops.invalidate = true;
                        } else if st.selection.is_some() {
                            st.selection = None;
                            st.opts.tool = ToolKind::None;
                            st.stack.clear();
                            st.error_banner = None;
                            st.update_hover_window();
                            ops.invalidate = true;
                        } else {
                            ops.finish_cancel = true;
                        }
                        return (true, ops);
                    }
                    if vk == VK_RETURN.0 {
                        if st.text_edit_hwnd.is_some() {
                            ops.commit_edit_and_restore_focus = true;
                            ops.invalidate = true;
                        } else if st.selection.is_some() {
                            match st.mode {
                                RegionCaptureMode::CopyToClipboard => {
                                    ops.copy_to_clipboard = true;
                                }
                                RegionCaptureMode::ReturnForComposer => {
                                    ops.finish_complete = true;
                                }
                            }
                        }
                        return (true, ops);
                    }
                    if ctrl_down && vk == b'C' as u16 && st.selection.is_some() {
                        ops.copy_to_clipboard = true;
                        return (true, ops);
                    }
                    if ctrl_down && vk == b'Z' as u16 {
                        st.stack.undo();
                        ops.invalidate = true;
                        return (true, ops);
                    }
                    if ctrl_down && vk == b'Y' as u16 {
                        st.stack.redo();
                        ops.invalidate = true;
                        return (true, ops);
                    }
                    (false, ops)
                }) {
                    execute_pending_ops(hwnd, ops);
                    return LRESULT(0);
                }
            }
            WM_LBUTTONDOWN => {
                let x = loword_i32(lparam);
                let y = hiword_i32(lparam);
                if let Some(ops) = with_live_state(hwnd, |st| {
                    let mut ops = PendingWinOps::default();
                    st.cursor_x = x;
                    st.cursor_y = y;

                    if let Some(hit) = st.hits.iter().find(|h| {
                        x >= h.rect.left
                            && x <= h.rect.right
                            && y >= h.rect.top
                            && y <= h.rect.bottom
                    }) {
                        let action = hit.action;
                        let is_live_text_style_change = st.text_edit_hwnd.is_some()
                            && matches!(
                                action,
                                UiHitAction::SetTextSize(_)
                                    | UiHitAction::SetTextBox(_)
                                    | UiHitAction::SetColor(_)
                            );
                        if is_live_text_style_change {
                            ops.sync_live_edit = true;
                        } else if st.text_edit_hwnd.is_some() {
                            ops.commit_edit_and_restore_focus = true;
                        }
                        match action {
                            UiHitAction::Tool(kind) => {
                                st.opts.tool = if st.opts.tool == kind {
                                    ToolKind::None
                                } else {
                                    kind
                                };
                                ops.invalidate = true;
                            }
                            UiHitAction::Undo => {
                                st.stack.undo();
                                ops.invalidate = true;
                            }
                            UiHitAction::Redo => {
                                st.stack.redo();
                                ops.invalidate = true;
                            }
                            UiHitAction::Cancel => {
                                ops.finish_cancel = true;
                            }
                            UiHitAction::Done => match st.mode {
                                RegionCaptureMode::CopyToClipboard => {
                                    ops.copy_to_clipboard = true;
                                }
                                RegionCaptureMode::ReturnForComposer => {
                                    ops.finish_complete = true;
                                }
                            },
                            UiHitAction::SetShapeStyle(s) => {
                                st.opts.shape_style = s;
                                ops.invalidate = true;
                            }
                            UiHitAction::SetArrowStyle(s) => {
                                st.opts.arrow_style = s;
                                ops.invalidate = true;
                            }
                            UiHitAction::SetBrushStyle(s) => {
                                st.opts.brush_style = s;
                                ops.invalidate = true;
                            }
                            UiHitAction::SetMosaicStyle(s) => {
                                st.opts.mosaic_style = s;
                                ops.invalidate = true;
                            }
                            UiHitAction::SetMosaicShape(s) => {
                                st.opts.mosaic_shape = s;
                                ops.invalidate = true;
                            }
                            UiHitAction::SetMosaicStrength(v) => {
                                st.opts.mosaic_strength = v;
                                ops.invalidate = true;
                            }
                            UiHitAction::SetStrokeWidth(w) => {
                                st.opts.stroke_width = w;
                                ops.invalidate = true;
                            }
                            UiHitAction::SetTextSize(sz) => {
                                st.opts.text_size = sz;
                                ops.invalidate = true;
                            }
                            UiHitAction::SetTextBox(b) => {
                                st.opts.text_box = b;
                                ops.invalidate = true;
                            }
                            UiHitAction::SetColor(idx) => {
                                st.opts.color_index = idx;
                                ops.invalidate = true;
                            }
                        }
                        return ops;
                    }

                    if st.text_edit_hwnd.is_some() {
                        ops.commit_edit_and_restore_focus = true;
                    }

                    if let Some(sel) = st.selection {
                        if st.opts.tool == ToolKind::Text && sel.contains(x, y) {
                            ops.open_edit_at = Some((x, y));
                            ops.invalidate = true;
                            return ops;
                        }
                        if st.opts.tool != ToolKind::None && sel.contains(x, y) {
                            let scale = st.dpi_scale_at(x, y);
                            let phys_stroke =
                                sc(i32::from(st.opts.stroke_width), scale).clamp(2, 24) as u8;
                            st.drag = DragMode::DrawingAnnotation {
                                start_x: x,
                                start_y: y,
                            };
                            st.active_annotation = match st.opts.tool {
                                ToolKind::Shape => Some(Annotation::Shape {
                                    style: st.opts.shape_style,
                                    x0: x,
                                    y0: y,
                                    x1: x,
                                    y1: y,
                                    width: phys_stroke,
                                    color: st.opts.color(),
                                }),
                                ToolKind::Arrow => Some(Annotation::Arrow {
                                    style: st.opts.arrow_style,
                                    x0: x,
                                    y0: y,
                                    x1: x,
                                    y1: y,
                                    width: phys_stroke,
                                    color: st.opts.color(),
                                }),
                                ToolKind::Brush => Some(Annotation::Brush {
                                    style: st.opts.brush_style,
                                    points: vec![(x, y)],
                                    width: phys_stroke,
                                    color: st.opts.color(),
                                }),
                                ToolKind::Mosaic => match st.opts.mosaic_shape {
                                    MosaicShape::Box => Some(Annotation::MosaicBox {
                                        style: st.opts.mosaic_style,
                                        x0: x,
                                        y0: y,
                                        x1: x,
                                        y1: y,
                                        strength: st.opts.mosaic_strength,
                                    }),
                                    MosaicShape::Brush => Some(Annotation::MosaicStroke {
                                        style: st.opts.mosaic_style,
                                        points: vec![(x, y)],
                                        strength: st.opts.mosaic_strength,
                                    }),
                                },
                                ToolKind::None | ToolKind::Text => None,
                            };
                            ops.capture = Some(true);
                            return ops;
                        }
                        if let Some(handle) = st.hit_handle(sel, x, y) {
                            st.drag = DragMode::ResizingHandle { handle, orig: sel };
                            ops.capture = Some(true);
                            return ops;
                        }
                        if sel.contains(x, y) {
                            st.drag = DragMode::MovingSelection {
                                start_x: x,
                                start_y: y,
                                orig: sel,
                            };
                            ops.capture = Some(true);
                            return ops;
                        }
                    }

                    st.drag = DragMode::Selecting {
                        anchor_x: x,
                        anchor_y: y,
                    };
                    st.selection = Some(SelRect::normalized(
                        x,
                        y,
                        x,
                        y,
                        st.frame.width() as i32,
                        st.frame.height() as i32,
                    ));
                    ops.capture = Some(true);
                    ops.invalidate = true;
                    ops
                }) {
                    execute_pending_ops(hwnd, ops);
                    return LRESULT(0);
                }
            }
            WM_MOUSEMOVE => {
                let raw_x = loword_i32(lparam);
                let raw_y = hiword_i32(lparam);
                if let Some(ops) = with_live_state(hwnd, |st| {
                    let mut ops = PendingWinOps::default();
                    let x = raw_x.clamp(0, st.frame.width() as i32 - 1);
                    let y = raw_y.clamp(0, st.frame.height() as i32 - 1);
                    let moved = x != st.cursor_x || y != st.cursor_y;
                    st.cursor_x = x;
                    st.cursor_y = y;

                    match st.drag {
                        DragMode::None => {
                            if st.selection.is_none() {
                                if moved {
                                    st.update_hover_window();
                                    ops.invalidate = true;
                                }
                            } else {
                                let next_hover = st.hit_button_at(x, y);
                                if next_hover != st.hovered_action {
                                    st.hovered_action = next_hover;
                                    ops.invalidate = true;
                                }
                            }
                        }
                        DragMode::Selecting { anchor_x, anchor_y } => {
                            st.selection = Some(SelRect::normalized(
                                anchor_x,
                                anchor_y,
                                x,
                                y,
                                st.frame.width() as i32,
                                st.frame.height() as i32,
                            ));
                            ops.invalidate = true;
                        }
                        DragMode::MovingSelection {
                            start_x,
                            start_y,
                            orig,
                        } => {
                            let dx = x - start_x;
                            let dy = y - start_y;
                            let w = orig.width();
                            let h = orig.height();
                            let left =
                                (orig.left + dx).clamp(0, (st.frame.width() as i32 - w).max(0));
                            let top =
                                (orig.top + dy).clamp(0, (st.frame.height() as i32 - h).max(0));
                            st.selection = Some(SelRect {
                                left,
                                top,
                                right: left + w,
                                bottom: top + h,
                            });
                            ops.invalidate = true;
                        }
                        DragMode::ResizingHandle { handle, orig } => {
                            let (mut l, mut t, mut r, mut b) =
                                (orig.left, orig.top, orig.right, orig.bottom);
                            match handle {
                                0 => {
                                    l = x;
                                    t = y;
                                }
                                1 => t = y,
                                2 => {
                                    r = x;
                                    t = y;
                                }
                                3 => r = x,
                                4 => {
                                    r = x;
                                    b = y;
                                }
                                5 => b = y,
                                6 => {
                                    l = x;
                                    b = y;
                                }
                                7 => l = x,
                                _ => {}
                            }
                            st.selection = Some(SelRect::normalized(
                                l,
                                t,
                                r,
                                b,
                                st.frame.width() as i32,
                                st.frame.height() as i32,
                            ));
                            ops.invalidate = true;
                        }
                        DragMode::DrawingAnnotation { .. } => {
                            if let Some(ref mut ann) = st.active_annotation {
                                match ann {
                                    Annotation::Shape { x1, y1, .. }
                                    | Annotation::Arrow { x1, y1, .. }
                                    | Annotation::MosaicBox { x1, y1, .. } => {
                                        *x1 = x;
                                        *y1 = y;
                                    }
                                    Annotation::Brush { points, .. }
                                    | Annotation::MosaicStroke { points, .. } => {
                                        if points.last().is_none_or(|&(lx, ly)| {
                                            (x - lx).abs() >= 2 || (y - ly).abs() >= 2
                                        }) {
                                            points.push((x, y));
                                        }
                                    }
                                    Annotation::Text { .. } => {}
                                }
                                ops.invalidate = true;
                            }
                        }
                    }
                    ops
                }) {
                    execute_pending_ops(hwnd, ops);
                    return LRESULT(0);
                }
            }
            WM_LBUTTONUP => {
                let x = loword_i32(lparam);
                let y = hiword_i32(lparam);
                if let Some(ops) = with_live_state(hwnd, |st| {
                    let mut ops = PendingWinOps::default();
                    let prev = st.drag;
                    st.drag = DragMode::None;
                    ops.capture = Some(false);
                    match prev {
                        DragMode::Selecting { anchor_x, anchor_y } => {
                            if (x - anchor_x).abs() < 4 && (y - anchor_y).abs() < 4 {
                                st.selection = st.hover_window;
                            }
                            ops.invalidate = true;
                        }
                        DragMode::DrawingAnnotation { .. } => {
                            if let Some(ann) = st.active_annotation.take() {
                                st.stack.push(ann);
                            }
                            ops.invalidate = true;
                        }
                        DragMode::MovingSelection { .. } | DragMode::ResizingHandle { .. } => {
                            ops.invalidate = true;
                        }
                        DragMode::None => {}
                    }
                    ops
                }) {
                    execute_pending_ops(hwnd, ops);
                    return LRESULT(0);
                }
            }
            WM_LBUTTONDBLCLK => {
                let x = loword_i32(lparam);
                let y = hiword_i32(lparam);
                if let Some((true, ops)) = with_live_state(hwnd, |st| {
                    let mut ops = PendingWinOps::default();
                    if st.opts.tool == ToolKind::None
                        && st.selection.is_some_and(|s| s.contains(x, y))
                    {
                        match st.mode {
                            RegionCaptureMode::CopyToClipboard => {
                                ops.copy_to_clipboard = true;
                            }
                            RegionCaptureMode::ReturnForComposer => {
                                ops.finish_complete = true;
                            }
                        }
                        return (true, ops);
                    }
                    (false, ops)
                }) {
                    execute_pending_ops(hwnd, ops);
                    return LRESULT(0);
                }
            }
            WM_RBUTTONUP => {
                if let Some(ops) = with_live_state(hwnd, |st| {
                    let mut ops = PendingWinOps::default();
                    if st.text_edit_hwnd.is_some() {
                        ops.commit_edit_and_restore_focus = true;
                        ops.invalidate = true;
                    } else if st.selection.is_some() {
                        st.selection = None;
                        st.opts.tool = ToolKind::None;
                        st.hovered_action = None;
                        st.stack.clear();
                        st.error_banner = None;
                        st.update_hover_window();
                        ops.invalidate = true;
                    } else {
                        ops.finish_cancel = true;
                    }
                    ops
                }) {
                    execute_pending_ops(hwnd, ops);
                    return LRESULT(0);
                }
            }
            WM_DESTROY => {
                // SAFETY: Terminates the modal overlay message loop.
                unsafe { PostQuitMessage(0) };
                return LRESULT(0);
            }
            WM_NCDESTROY => {
                with_live_state(hwnd, |st| {
                    st.paint_surface = None;
                    st.ui_metrics = None;
                    st.loupe_metrics = None;
                    if let Some(f) = st.text_edit_font.take() {
                        // SAFETY: Delete owned GDI font handle on teardown.
                        unsafe {
                            let _ = DeleteObject(f.into());
                        }
                    }
                    if let Some(b) = st.text_edit_bg_brush.take() {
                        // SAFETY: Delete owned GDI brush handle on teardown.
                        unsafe {
                            let _ = DeleteObject(b.into());
                        }
                    }
                });
                // SAFETY: Clears `GWLP_USERDATA` strictly on `WM_NCDESTROY` before stack drop.
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
                return LRESULT(0);
            }
            _ => {}
        }

        // SAFETY: Forwarding unhandled messages to default Win32 window procedure outside borrow.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    pub(super) fn run_overlay(
        frame: &CapturedFrame,
        windows: &[WindowRectInfo],
        settings: &CaptureSettings,
        mode: RegionCaptureMode,
        dark_mode: bool,
        fonts_dir: Option<&Path>,
    ) -> Result<OverlayOutcome, CaptureError> {
        let font_guard = BundledFontGuard::load(fonts_dir);
        let mut state = OverlayState::new(
            frame,
            windows,
            settings,
            mode,
            dark_mode,
            font_guard.family_name.clone(),
        );

        let class_name: Vec<u16> = OsStr::new("CstPilotCaptureOverlayWindow")
            .encode_wide()
            .chain([0])
            .collect();
        // SAFETY: Querying current module HINSTANCE.
        let hinstance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
        // SAFETY: Loading standard system crosshair/arrow cursors.
        let cursor = unsafe { LoadCursorW(None, IDC_CROSS) }
            .or_else(|_| {
                // SAFETY: Fallback standard arrow cursor.
                unsafe { LoadCursorW(None, IDC_ARROW) }
            })
            .unwrap_or_default();
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: cursor,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        // SAFETY: Valid class registration (`CS_DBLCLKS` enables double-click confirm).
        let _ = unsafe { RegisterClassW(&wc) };

        // Record the previously foreground window so overlay exit restores focus cleanly
        // unless the user actively switched to another app (P2-04).
        // SAFETY: Querying current system foreground HWND before creating overlay popup.
        let prior_foreground =
            unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };

        // SAFETY: Creates full-virtual-screen borderless topmost popup window.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                PCWSTR(class_name.as_ptr()),
                PCWSTR::null(),
                WS_POPUP | WS_VISIBLE,
                frame.origin_x(),
                frame.origin_y(),
                frame.width() as i32,
                frame.height() as i32,
                None,
                None,
                Some(hinstance.into()),
                None,
            )
        }
        .map_err(|e| CaptureError::ScreenCapture(format!("无法创建 F1 选框叠加层窗口：{e}")))?;

        struct LiveWindow(HWND, isize);
        impl Drop for LiveWindow {
            fn drop(&mut self) {
                cst_os::overlay_control::set_wake(None);
                // SAFETY: Only detach our own live window, before stack state goes away.
                unsafe {
                    if GetWindowLongPtrW(self.0, GWLP_USERDATA) == self.1 {
                        SetWindowLongPtrW(self.0, GWLP_USERDATA, 0);
                        let _ = DestroyWindow(self.0);
                    }
                }
            }
        }
        let state_ptr = &raw mut state;
        let window = LiveWindow(hwnd, state_ptr as isize);
        // SAFETY: `state` stays pinned on stack until after the modal message loop finishes and
        // `WM_NCDESTROY` clears `GWLP_USERDATA`.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND(-1isize as *mut _)), // HWND_TOPMOST
                frame.origin_x(),
                frame.origin_y(),
                frame.width() as i32,
                frame.height() as i32,
                SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }

        let window_id = hwnd.0 as isize;
        cst_os::overlay_control::set_wake(Some(Box::new(move || {
            use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_NULL};
            // SAFETY: Wake the overlay without reentrant dispatch. The request
            // drops this callback before the window guard releases its handle.
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(window_id as *mut _)),
                    WM_NULL,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        })));
        let mut msg = MSG::default();
        loop {
            if cst_os::overlay_control::cancelled() {
                break;
            }
            // SAFETY: Standard modal Win32 message loop checking `> 0` (message) vs `0`/`-1`.
            let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) }.0;
            if ret < 0 {
                return Err(CaptureError::ScreenCapture("叠加层消息读取失败".into()));
            }
            if ret == 0 || cst_os::overlay_control::cancelled() {
                break;
            }
            if msg.message == WM_KEYDOWN
                && with_live_state(hwnd, |st| st.text_edit_hwnd).flatten() == Some(msg.hwnd)
            {
                let vk = msg.wParam.0 as u16;
                if vk == VK_RETURN.0 {
                    commit_or_cancel_text_edit(hwnd, true);
                    request_overlay_repaint(hwnd);
                    continue;
                }
                if vk == VK_ESCAPE.0 {
                    commit_or_cancel_text_edit(hwnd, false);
                    request_overlay_repaint(hwnd);
                    continue;
                }
            }
            // SAFETY: `msg` was populated by `GetMessageW`.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        // Check if our overlay still holds foreground right before destroying it so we never
        // steal focus if the user switched away to another application during capture (P2-04).
        // SAFETY: Querying current foreground HWND while overlay is still alive.
        let overlay_held_foreground =
            unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() } == hwnd;
        drop(window);
        if overlay_held_foreground && !prior_foreground.0.is_null() {
            // SAFETY: Verifying `prior_foreground` is still a valid visible window before restoring focus.
            unsafe {
                if windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(prior_foreground))
                    .as_bool()
                    && windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(prior_foreground)
                        .as_bool()
                {
                    let _ = SetForegroundWindow(prior_foreground);
                }
            }
        }
        if let Some(font) = state.text_edit_font.take() {
            // SAFETY: Any surviving EDIT has already been destroyed by the window guard.
            unsafe {
                let _ = DeleteObject(font.into());
            }
        }
        if let Some(brush) = state.text_edit_bg_brush.take() {
            // SAFETY: Free surviving GDI brush handle if any.
            unsafe {
                let _ = DeleteObject(brush.into());
            }
        }
        drop(font_guard);
        Ok(state.outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        RectBox, border_strip_boxes, compact_dirty_boxes, diff_bright_region_boxes, inflate_bounds,
        subtract_rect_box,
    };
    use crate::annotate::{Annotation, BrushStyle, composite_annotations_rgba};
    use crate::sdf2d::{smooth_brush_points, text_box_colors};

    fn total_box_area(boxes: &[RectBox]) -> i64 {
        boxes
            .iter()
            .map(|&(l, t, r, b)| i64::from((r - l).max(0)) * i64::from((b - t).max(0)))
            .sum()
    }

    #[test]
    fn subtract_rect_box_partitions_difference_without_overlap() {
        // Overlapping 8K windows shifted by 40px.
        let a = (0, 0, 7680, 4320);
        let b = (40, 40, 7680, 4320);
        let diff = subtract_rect_box(a, b);
        assert_eq!(diff.len(), 2);
        let expected_area = 7680 * 4320 - 7640 * 4280;
        assert_eq!(total_box_area(&diff), expected_area);
        // Identical rects produce zero dirty pixels.
        assert!(subtract_rect_box(a, a).is_empty());
        // Disjoint rects return `a` unchanged.
        assert_eq!(
            subtract_rect_box((0, 0, 100, 100), (200, 200, 300, 300)),
            vec![(0, 0, 100, 100)]
        );
    }

    #[test]
    fn overlay_8k_dirty_diff_skips_unchanged_interior_and_keeps_hover_sub_percent() {
        let w = 7680;
        let h = 4320;
        let full_8k = i64::from(w) * i64::from(h);

        // Case 1: Mouse moves inside the same hovered 8K window — bright region diff is empty;
        // only old loupe + new loupe (~260x250 @ 200% DPI) + small pill are touched.
        let win_a = (0, 0, 7680, 4240);
        let same_diff = diff_bright_region_boxes(Some(win_a), Some(win_a), 24, 24, false);
        assert!(same_diff.is_empty());
        let hover_dirty = compact_dirty_boxes(
            &[
                (1200, 1200, 1460, 1450),
                (1208, 1204, 1468, 1454),
                (0, 0, 380, 72),
            ],
            w,
            h,
        );
        let hover_area = total_box_area(&hover_dirty);
        assert!(
            hover_area * 200 < full_8k,
            "8K hover dirty area {hover_area} must be < 0.5% of {full_8k}"
        );

        // Case 2: Hover switches between two overlapping 8K windows shifted by 48px.
        // Interior `win_a ∩ win_b` (~97% of 8K) is NEVER copied or blitted.
        let win_b = (48, 48, 7680, 4320);
        let switch_raw = diff_bright_region_boxes(Some(win_a), Some(win_b), 24, 24, false);
        let switch_dirty = compact_dirty_boxes(&switch_raw, w, h);
        let switch_area = total_box_area(&switch_dirty);
        assert!(
            switch_area * 10 < full_8k,
            "8K overlapping window switch area {switch_area} must stay < 10% of 8K ({full_8k})"
        );
        // Perpendicular border strips must NEVER collapse into a full-screen 8K blit!
        let strips = border_strip_boxes((0, 0, 7680, 4320), 24, 24);
        let compacted_strips = compact_dirty_boxes(&strips, w, h);
        assert!(
            total_box_area(&compacted_strips) * 20 < full_8k,
            "8K border strips must stay thin after compaction"
        );
    }

    #[test]
    fn dirty_rect_inflation_covers_high_dpi_borders_and_shadows() {
        let (l, t, r, b) = inflate_bounds(100, 200, 340, 420, 32);
        assert_eq!((l, t, r, b), (68, 168, 372, 452));
        // Negative padding clamps to 0.
        assert_eq!(inflate_bounds(10, 20, 30, 40, -5), (10, 20, 30, 40));
    }

    #[test]
    fn text_box_colors_guarantees_contrast_for_white_and_dark_swatches() {
        // White pill gets dark ink text + subtle border (never white-on-white).
        let (fg_w, bg_w, border_w) = text_box_colors([255, 255, 255, 255], true);
        assert_eq!(fg_w, [17, 24, 39, 255]);
        assert_eq!(bg_w, Some([255, 255, 255, 255]));
        assert!(border_w.is_some());

        // Red pill gets crisp white text on red fill.
        let (fg_r, bg_r, border_r) = text_box_colors([220, 38, 38, 255], true);
        assert_eq!(fg_r, [255, 255, 255, 255]);
        assert_eq!(bg_r, Some([220, 38, 38, 255]));
        assert!(border_r.is_none());

        // Plain text keeps exact selected color with no background box.
        let (fg_p, bg_p, border_p) = text_box_colors([37, 99, 235, 255], false);
        assert_eq!(fg_p, [37, 99, 235, 255]);
        assert!(bg_p.is_none());
        assert!(border_p.is_none());
    }

    #[test]
    fn brush_smoothing_and_unified_highlighter_produce_smooth_antialiased_strokes() {
        let raw = vec![(10, 50), (40, 10), (70, 50), (40, 90), (10, 50)];
        let smooth = smooth_brush_points(&raw);
        assert!(
            smooth.len() > raw.len() * 3,
            "Bezier subdivision should densify sparse turns"
        );

        let mut rgba = vec![255u8; 100 * 100 * 4];
        composite_annotations_rgba(
            &mut rgba,
            100,
            100,
            0,
            0,
            &[Annotation::Brush {
                style: BrushStyle::Highlighter,
                points: vec![(10, 50), (50, 50), (90, 50)],
                width: 4,
                color: [220, 38, 38, 255],
            }],
        );
        // Joint at (50, 50) must have IDENTICAL blended channel value as segment midpoint (30, 50)
        // (proving unified SDF coverage eliminates highlighter overlap dot darkening!).
        let mid_g = rgba[(50 * 100 + 30) * 4 + 1];
        let joint_g = rgba[(50 * 100 + 50) * 4 + 1];
        assert_eq!(mid_g, joint_g);
        assert!(mid_g < 255 && mid_g > 100);
    }

    #[test]
    fn sdf_toolbar_and_annotations_render_crisp_at_200_dpi() {
        use crate::annotate::{ArrowStyle, ShapeStyle};
        use crate::sdf2d::{GlyphKind, PixelOrder, Surface, draw_toolbar_glyph};

        let w = 960u32;
        let h = 520u32;
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        // Neutral light-gray background (#E5E7EB) matching user's reference canvas
        for px in rgba.as_chunks_mut::<4>().0 {
            *px = [229, 231, 235, 255];
        }

        // 1. Render main toolbar + sub-toolbar at 200% DPI (`scale = 2.0`)
        {
            let mut surf = Surface::new(&mut rgba, w, h, PixelOrder::Rgba);
            let scale = 2.0f32;
            // Main bar pill
            surf.fill_rounded_shadow(36.0, 28.0, 916.0, 112.0, 24.0, 16.0, 6.0, 28);
            surf.fill_rounded_rect(
                36.0,
                28.0,
                916.0,
                112.0,
                24.0,
                [255, 255, 255, 255],
                Some(([226, 232, 240, 255], 2.0)),
            );
            // Active highlight behind Square icon
            surf.fill_rounded_rect(54.0, 42.0, 114.0, 98.0, 14.0, [239, 246, 255, 255], None);
            let glyphs = [
                (GlyphKind::Square, [37, 99, 235, 255]),
                (GlyphKind::ArrowUpRight, [24, 24, 27, 255]),
                (GlyphKind::Pencil, [24, 24, 27, 255]),
                (GlyphKind::MosaicGrid, [24, 24, 27, 255]),
                (GlyphKind::TypeT, [24, 24, 27, 255]),
                (GlyphKind::Undo, [100, 116, 139, 255]),
                (GlyphKind::Redo, [148, 163, 184, 255]),
                (GlyphKind::CancelX, [100, 116, 139, 255]),
            ];
            for (i, (g, col)) in glyphs.into_iter().enumerate() {
                let x = 54 + (i as i32) * 76;
                draw_toolbar_glyph(&mut surf, (x, 42, x + 60, 98), g, col, scale);
            }
            // Done blue pill button
            surf.fill_rounded_rect(706.0, 42.0, 892.0, 98.0, 14.0, [37, 99, 235, 255], None);
            draw_toolbar_glyph(
                &mut surf,
                (726, 42, 774, 98),
                GlyphKind::Check,
                [255, 255, 255, 255],
                scale,
            );

            // Sub-toolbar pill (dots + color swatches matching reference screenshot)
            surf.fill_rounded_shadow(36.0, 132.0, 760.0, 212.0, 22.0, 14.0, 5.0, 26);
            surf.fill_rounded_rect(
                36.0,
                132.0,
                760.0,
                212.0,
                22.0,
                [255, 255, 255, 255],
                Some(([226, 232, 240, 255], 2.0)),
            );
            surf.fill_rounded_rect(126.0, 144.0, 184.0, 200.0, 12.0, [239, 246, 255, 255], None);
            surf.fill_circle(84.0, 172.0, 5.0, [100, 116, 139, 255], None);
            surf.fill_circle(155.0, 172.0, 8.0, [37, 99, 235, 255], None);
            surf.fill_circle(226.0, 172.0, 11.0, [100, 116, 139, 255], None);
            surf.fill_rect(274, 154, 276, 190, [226, 232, 240, 255]);
            let swatches = [
                [220, 38, 38, 255],
                [217, 119, 6, 255],
                [22, 163, 74, 255],
                [37, 99, 235, 255],
                [17, 24, 39, 255],
                [255, 255, 255, 255],
            ];
            for (i, sw) in swatches.into_iter().enumerate() {
                let cx = 326.0 + (i as f32) * 70.0;
                if i == 0 {
                    surf.stroke_circle(cx, 172.0, 21.0, 4.0, [203, 213, 225, 255]);
                }
                let border = (sw == [255, 255, 255, 255]).then_some(([203, 213, 225, 255], 2.0));
                surf.fill_circle(cx, 172.0, 16.0, sw, border);
            }
        }

        // 2. Render anti-aliased annotations below the toolbar (Rect, Ellipse, Arrow, Brush, Highlighter)
        composite_annotations_rgba(
            &mut rgba,
            w,
            h,
            0,
            0,
            &[
                Annotation::Shape {
                    style: ShapeStyle::Rect,
                    x0: 60,
                    y0: 260,
                    x1: 220,
                    y1: 380,
                    width: 6,
                    color: [220, 38, 38, 255],
                },
                Annotation::Shape {
                    style: ShapeStyle::Ellipse,
                    x0: 260,
                    y0: 260,
                    x1: 420,
                    y1: 380,
                    width: 6,
                    color: [37, 99, 235, 255],
                },
                Annotation::Arrow {
                    style: ArrowStyle::Solid,
                    x0: 460,
                    y0: 365,
                    x1: 630,
                    y1: 270,
                    width: 6,
                    color: [220, 38, 38, 255],
                },
                Annotation::Brush {
                    style: BrushStyle::Pen,
                    points: vec![
                        (670, 360),
                        (710, 275),
                        (775, 255),
                        (840, 300),
                        (825, 385),
                        (745, 420),
                        (690, 385),
                    ],
                    width: 6,
                    color: [220, 38, 38, 255],
                },
                Annotation::Brush {
                    style: BrushStyle::Highlighter,
                    points: vec![(60, 445), (200, 445), (340, 445), (460, 445)],
                    width: 6,
                    color: [217, 119, 6, 255],
                },
            ],
        );

        // Verify intermediate anti-aliased edge pixels exist (not jagged 1-bit binary pixels)
        let has_aa_fringe = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[0] > 50 && p[0] < 220 && p[1] > 50 && p[1] < 220);
        assert!(
            has_aa_fringe,
            "SDF rasterizer must emit smooth anti-aliased edge pixels"
        );

        if let Ok(path) = std::env::var("CST_DUMP_SDF_PREVIEW") {
            let png = cst_image::encode_png_lossless(&rgba, w, h, 1).expect("encode SDF preview");
            std::fs::write(path, png).expect("write SDF preview PNG");
        }
    }
}
