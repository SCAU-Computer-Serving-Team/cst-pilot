use crate::config::CaptureError;

/// Physical monitor geometry and DPI scale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorInfo {
    pub index: usize,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub is_primary: bool,
}

impl MonitorInfo {
    pub fn scale_percent(&self) -> u32 {
        ((f64::from(self.dpi_x.max(96)) / 96.0) * 100.0).round() as u32
    }

    pub fn contains_point(&self, px: i32, py: i32) -> bool {
        px >= self.x
            && py >= self.y
            && px.abs_diff(self.x) < self.width
            && py.abs_diff(self.y) < self.height
    }
}

/// Visible top-level window rectangle captured at `t = 0` for F1 hover auto-snapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowRectInfo {
    pub hwnd: isize,
    pub title: String,
    pub process_name: String,
    pub executable_path: Option<String>,
    pub pid: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub dpi: u32,
}

impl WindowRectInfo {
    pub fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x
            && py >= self.y
            && px.abs_diff(self.x) < self.width.max(0) as u32
            && py.abs_diff(self.y) < self.height.max(0) as u32
    }
}

/// Validated RGBA8 frame in physical screen coordinates.
///
/// Invariant enforced on construction: `width > 0`, `height > 0`, and
/// `rgba.len() == (width as usize) * (height as usize) * 4`.
#[derive(Debug, Clone)]
pub struct CapturedFrame {
    rgba: Vec<u8>,
    width: u32,
    height: u32,
    origin_x: i32,
    origin_y: i32,
    monitors: Vec<MonitorInfo>,
}

impl CapturedFrame {
    pub fn new(
        rgba: Vec<u8>,
        width: u32,
        height: u32,
        origin_x: i32,
        origin_y: i32,
        monitors: Vec<MonitorInfo>,
    ) -> Result<Self, CaptureError> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| CaptureError::ScreenCapture("截屏帧尺寸溢出".to_owned()))?;
        if width == 0 || height == 0 || rgba.len() != expected {
            return Err(CaptureError::ScreenCapture(format!(
                "截屏帧缓冲长度不匹配：{}x{} 期望 {} 字节，实际 {} 字节",
                width,
                height,
                expected,
                rgba.len()
            )));
        }
        Ok(Self {
            rgba,
            width,
            height,
            origin_x,
            origin_y,
            monitors,
        })
    }

    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    pub const fn width(&self) -> u32 {
        self.width
    }

    pub const fn height(&self) -> u32 {
        self.height
    }

    pub const fn origin_x(&self) -> i32 {
        self.origin_x
    }

    pub const fn origin_y(&self) -> i32 {
        self.origin_y
    }

    pub fn monitors(&self) -> &[MonitorInfo] {
        &self.monitors
    }

    /// Crops a sub-rectangle given in virtual screen coordinates.
    pub fn crop_virtual(
        &self,
        vx: i32,
        vy: i32,
        vw: u32,
        vh: u32,
    ) -> Result<(Vec<u8>, u32, u32), CaptureError> {
        let clip = |start: i32, origin: i32, len: u32, limit: u32| {
            let offset = i64::from(start) - i64::from(origin);
            let lo = offset.clamp(0, i64::from(limit));
            let hi = (offset + i64::from(len)).clamp(lo, i64::from(limit));
            (lo as u32, (hi - lo) as u32)
        };
        let (rx, rw) = clip(vx, self.origin_x, vw, self.width);
        let (ry, rh) = clip(vy, self.origin_y, vh, self.height);
        crop_rgba(&self.rgba, self.width, self.height, rx, ry, rw, rh)
    }

    /// Returns the DPI scale percent at the given frame-local coordinate.
    pub fn scale_percent_at_local(&self, lx: i32, ly: i32) -> u32 {
        let vx = self.origin_x.saturating_add(lx);
        let vy = self.origin_y.saturating_add(ly);
        self.monitors
            .iter()
            .find(|m| m.contains_point(vx, vy))
            .map_or(100, MonitorInfo::scale_percent)
    }

    pub fn monitor_local_bounds(&self, lx: i32, ly: i32) -> (i32, i32, i32, i32) {
        self.selection_monitor_bounds(lx, ly, 1, 1)
    }

    pub fn selection_monitor_bounds(&self, x: i32, y: i32, w: i32, h: i32) -> (i32, i32, i32, i32) {
        self.monitors
            .iter()
            .map(|m| {
                let bounds = |start: i32, origin: i32, len: u32, limit: u32| {
                    let lo = i64::from(start) - i64::from(origin);
                    let clip = |x: i64| x.clamp(0, i64::from(limit.min(i32::MAX as u32))) as i32;
                    (clip(lo), clip(lo + i64::from(len)))
                };
                let (left, right) = bounds(m.x, self.origin_x, m.width, self.width);
                let (top, bottom) = bounds(m.y, self.origin_y, m.height, self.height);
                (left, top, right, bottom)
            })
            .max_by_key(|&(l, t, r, b)| {
                let dx = i64::from(r.min(x.saturating_add(w))) - i64::from(l.max(x));
                let dy = i64::from(b.min(y.saturating_add(h))) - i64::from(t.max(y));
                (dx.max(0) * dy.max(0), dx.min(0) + dy.min(0))
            })
            .unwrap_or((0, 0, self.width as i32, self.height as i32))
    }
}

#[test]
fn virtual_crop_intersects_both_edges_without_coordinate_overflow() {
    let frame = CapturedFrame::new(vec![1; 16], 2, 2, -10, 3, vec![]).unwrap();
    assert!(frame.crop_virtual(-12, 3, 2, 1).is_err());
    assert!(frame.crop_virtual(i32::MAX, i32::MIN, 1, 1).is_err());
    assert_eq!(
        frame.crop_virtual(-11, 2, 2, 2).unwrap(),
        (vec![1; 4], 1, 1)
    );
    assert_eq!(
        frame.crop_virtual(-9, 4, u32::MAX, u32::MAX).unwrap(),
        (vec![1; 4], 1, 1)
    );
}

/// Crops an RGBA8 pixel buffer cleanly with checked bounds.
pub fn crop_rgba(
    rgba: &[u8],
    src_w: u32,
    src_h: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
) -> Result<(Vec<u8>, u32, u32), CaptureError> {
    let src_expected = (src_w as usize)
        .checked_mul(src_h as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| CaptureError::ScreenCapture("源图像尺寸溢出".to_owned()))?;
    if rgba.len() < src_expected
        || w == 0
        || h == 0
        || x.checked_add(w).is_none_or(|end| end > src_w)
        || y.checked_add(h).is_none_or(|end| end > src_h)
    {
        return Err(CaptureError::ScreenCapture(format!(
            "裁切区域无效：({x},{y} {w}x{h}) 超出画布 {src_w}x{src_h}"
        )));
    }
    let out_len = (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| CaptureError::ScreenCapture("裁切缓冲尺寸溢出".to_owned()))?;
    let mut out = vec![0u8; out_len];
    let row_bytes = (w as usize) * 4;
    for row in 0..h {
        let src_off = (((y + row) as usize) * (src_w as usize) + (x as usize)) * 4;
        let dst_off = (row as usize) * row_bytes;
        out[dst_off..dst_off + row_bytes].copy_from_slice(&rgba[src_off..src_off + row_bytes]);
    }
    Ok((out, w, h))
}

/// Enables Per-Monitor V2 DPI awareness dynamically via `user32.dll` (`LOAD_LIBRARY_SEARCH_SYSTEM32`)
/// so headless servers (`cst-server.exe`) and `--overlay` subprocesses observe exact physical pixel
/// coordinates across mixed-DPI multi-monitor setups without static PE imports.
pub fn enable_per_monitor_v2_dpi_awareness() {
    #[cfg(windows)]
    {
        win_screen::enable_per_monitor_v2_dpi_awareness();
    }
}

/// Soft runtime probe for desktop graphics availability (gracefully returns `false` on WinPE
/// or when graphics DLLs are missing, without ever crashing at process startup).
pub fn is_graphics_available() -> bool {
    if std::env::var("CST_SIMULATE_MISSING_GRAPHICS")
        .ok()
        .is_some_and(|v| cst_os::is_truthy_env_value(&v))
    {
        return false;
    }
    #[cfg(windows)]
    {
        win_screen::probe_graphics_dlls()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Returns the current foreground window handle (`HWND` as `isize`, or `0` if unavailable).
pub fn current_foreground_hwnd() -> isize {
    #[cfg(windows)]
    {
        if !is_graphics_available() {
            return 0;
        }
        win_screen::current_foreground_hwnd()
    }
    #[cfg(not(windows))]
    {
        0
    }
}

pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    #[cfg(windows)]
    {
        if !is_graphics_available() {
            return Vec::new();
        }
        win_screen::enumerate_monitors()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

pub fn enumerate_visible_windows() -> Vec<WindowRectInfo> {
    #[cfg(windows)]
    {
        if !is_graphics_available() {
            return Vec::new();
        }
        win_screen::enumerate_visible_windows()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Fast rect-only top-level window enumeration for F1 hover detection (`< 1 ms`):
/// skips per-process `OpenProcess` / `QueryFullProcessImageNameW` / `GetDpiForMonitor` calls.
pub fn enumerate_visible_window_rects() -> Vec<WindowRectInfo> {
    #[cfg(windows)]
    {
        if !is_graphics_available() {
            return Vec::new();
        }
        win_screen::enumerate_visible_window_rects()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

pub fn capture_virtual_screen(include_cursor: bool) -> Result<CapturedFrame, CaptureError> {
    if !is_graphics_available() {
        return Err(CaptureError::GraphicsUnavailable(
            "当前系统缺少图形子系统支持（如 WinPE 或无头会话）".to_owned(),
        ));
    }
    #[cfg(windows)]
    {
        win_screen::capture_virtual_screen(include_cursor)
    }
    #[cfg(not(windows))]
    {
        let _ = include_cursor;
        Err(CaptureError::GraphicsUnavailable(
            "仅支持 Windows".to_owned(),
        ))
    }
}

pub fn capture_cursor_monitor(include_cursor: bool) -> Result<CapturedFrame, CaptureError> {
    if !is_graphics_available() {
        return Err(CaptureError::GraphicsUnavailable(
            "当前系统缺少图形子系统支持".to_owned(),
        ));
    }
    #[cfg(windows)]
    {
        win_screen::capture_cursor_monitor(include_cursor)
    }
    #[cfg(not(windows))]
    {
        let _ = include_cursor;
        Err(CaptureError::GraphicsUnavailable(
            "仅支持 Windows".to_owned(),
        ))
    }
}

pub fn capture_foreground_window(include_cursor: bool) -> Result<CapturedFrame, CaptureError> {
    let hwnd = current_foreground_hwnd();
    capture_window_by_hwnd(hwnd, include_cursor)
}

/// Captures a specific top-level window locked at `t = 0`. Never silently expands to a full monitor
/// if the window handle is null, minimized, invisible, or smaller than 16×16.
pub fn capture_window_by_hwnd(
    raw_hwnd: isize,
    include_cursor: bool,
) -> Result<CapturedFrame, CaptureError> {
    if !is_graphics_available() {
        return Err(CaptureError::GraphicsUnavailable(
            "当前系统缺少图形子系统支持".to_owned(),
        ));
    }
    #[cfg(windows)]
    {
        win_screen::capture_window_by_hwnd(raw_hwnd, include_cursor)
    }
    #[cfg(not(windows))]
    {
        let _ = (raw_hwnd, include_cursor);
        Err(CaptureError::GraphicsUnavailable(
            "仅支持 Windows".to_owned(),
        ))
    }
}

/// Best-effort brings the main top-level window belonging to `pid` to the foreground.
pub fn bring_pid_window_to_front(pid: u32) -> bool {
    #[cfg(windows)]
    {
        win_screen::bring_pid_window_to_front(pid)
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        false
    }
}

/// RAII guard that temporarily hides visible top-level windows owned by `pid`
/// during a composer-initiated region capture and unconditionally restores them on `Drop` (`P1-02`).
pub struct PidWindowHideGuard {
    #[cfg(windows)]
    target_pid: u32,
    #[cfg(windows)]
    hidden_hwnds: Vec<isize>,
}

impl Drop for PidWindowHideGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        win_screen::restore_hidden_windows(self.target_pid, &self.hidden_hwnds);
    }
}

pub fn hide_pid_windows(pid: u32) -> PidWindowHideGuard {
    #[cfg(windows)]
    {
        PidWindowHideGuard {
            target_pid: pid,
            hidden_hwnds: win_screen::hide_pid_windows(pid),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        PidWindowHideGuard {}
    }
}

pub struct QuickTarget {
    #[cfg(windows)]
    inner: win_screen::Target,
    time: std::time::SystemTime,
}
impl QuickTarget {
    pub fn lock(scope: crate::QuickCaptureScope) -> Result<Self, CaptureError> {
        let time = std::time::SystemTime::now();
        #[cfg(windows)]
        return Ok(Self {
            time,
            inner: win_screen::Target::lock(scope == crate::QuickCaptureScope::ForegroundWindow)?,
        });
        #[cfg(not(windows))]
        {
            let _ = (time, scope);
            Err(CaptureError::GraphicsUnavailable("仅支持 Windows".into()))
        }
    }
    pub fn capture(
        &self,
        cursor: bool,
    ) -> Result<(CapturedFrame, crate::CapturedEnvContext), CaptureError> {
        #[cfg(windows)]
        {
            // Overlap pixel capture with environment/UIA snapshot collection in parallel so
            // Dual-Ctrl wall-clock time is `max(capture, env)` instead of `capture + env`.
            let monitors = win_screen::enumerate_monitors();
            let (frame_res, env) = std::thread::scope(|scope| {
                let env_handle = scope.spawn(|| {
                    crate::env_snapshot::capture_locked(self.inner.hwnd, &monitors, self.time)
                });
                let frame_res = self.inner.frame_with_monitors(cursor, monitors.clone());
                let env = env_handle.join().unwrap_or_else(|_| {
                    crate::env_snapshot::capture_locked(self.inner.hwnd, &monitors, self.time)
                });
                (frame_res, env)
            });
            let frame = frame_res?;
            self.inner.verify()?;
            Ok((frame, env))
        }
        #[cfg(not(windows))]
        {
            let _ = (cursor, self.time);
            Err(CaptureError::GraphicsUnavailable("仅支持 Windows".into()))
        }
    }
}

#[cfg(windows)]
mod win_screen {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::OnceLock;

    use windows::Win32::Foundation::{FreeLibrary, HMODULE, HWND, LPARAM, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
        CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
        EnumDisplayMonitors, GdiFlush, GetDC, GetDIBits, GetMonitorInfoW, HDC, HMONITOR,
        MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, ReleaseDC, SRCCOPY, SelectObject,
    };
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CURSOR_SHOWING, CURSORINFO, DI_NORMAL, DrawIconEx, EnumWindows, GetCursorInfo,
        GetCursorPos, GetForegroundWindow, GetIconInfo, GetSystemMetrics, GetWindowRect,
        GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, ICONINFO, IsIconic,
        IsWindow, IsWindowVisible, MONITORINFOF_PRIMARY, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
        SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    use windows::core::{BOOL, PCSTR, PCWSTR};

    use super::{CapturedFrame, MonitorInfo, WindowRectInfo};
    use crate::config::CaptureError;

    type GetDpiForMonitorFn = unsafe extern "system" fn(HMONITOR, i32, *mut u32, *mut u32) -> i32;
    type DwmGetWindowAttributeFn =
        unsafe extern "system" fn(HWND, u32, *mut std::ffi::c_void, u32) -> i32;
    type SetProcessDpiAwarenessContextFn = unsafe extern "system" fn(isize) -> i32;

    fn load_system_dll(name: &str) -> Option<HMODULE> {
        let wide: Vec<u16> = OsStr::new(name).encode_wide().chain([0]).collect();
        // SAFETY: `wide` is NUL-terminated and restricts search strictly to System32.
        unsafe { LoadLibraryExW(PCWSTR(wide.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.ok()
    }

    fn cached_get_dpi_for_monitor() -> Option<GetDpiForMonitorFn> {
        static FN: OnceLock<Option<GetDpiForMonitorFn>> = OnceLock::new();
        *FN.get_or_init(|| {
            let module = load_system_dll("shcore.dll")?;
            // SAFETY: `module` is a live System32 HMODULE kept loaded for the process lifetime.
            let raw =
                unsafe { GetProcAddress(module, PCSTR(c"GetDpiForMonitor".as_ptr().cast())) }?;
            // SAFETY: Matches `HRESULT GetDpiForMonitor(HMONITOR, MONITOR_DPI_TYPE, UINT*, UINT*)`.
            Some(unsafe {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, GetDpiForMonitorFn>(raw)
            })
        })
    }

    fn cached_dwm_get_window_attribute() -> Option<DwmGetWindowAttributeFn> {
        static FN: OnceLock<Option<DwmGetWindowAttributeFn>> = OnceLock::new();
        *FN.get_or_init(|| {
            let module = load_system_dll("dwmapi.dll")?;
            // SAFETY: `module` is a live System32 HMODULE kept loaded for the process lifetime.
            let raw =
                unsafe { GetProcAddress(module, PCSTR(c"DwmGetWindowAttribute".as_ptr().cast())) }?;
            // SAFETY: Matches `HRESULT DwmGetWindowAttribute(HWND, DWORD, PVOID, DWORD)`.
            Some(unsafe {
                std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    DwmGetWindowAttributeFn,
                >(raw)
            })
        })
    }

    pub(super) fn enable_per_monitor_v2_dpi_awareness() {
        const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;
        if let Some(module) = load_system_dll("user32.dll") {
            // SAFETY: `module` is a live System32 HMODULE.
            let raw = unsafe {
                GetProcAddress(
                    module,
                    PCSTR(c"SetProcessDpiAwarenessContext".as_ptr().cast()),
                )
            };
            if let Some(sym) = raw {
                // SAFETY: Matches `BOOL SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT)`.
                let func: SetProcessDpiAwarenessContextFn = unsafe { std::mem::transmute(sym) };
                // SAFETY: Passing documented constant `-4` (`PER_MONITOR_AWARE_V2`).
                let _ = unsafe { func(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
            }
            // SAFETY: Release reference obtained via `load_system_dll`.
            unsafe {
                let _ = FreeLibrary(module);
            }
        }
    }

    pub(super) fn probe_graphics_dlls() -> bool {
        if cst_os::probe_public_os_environment().is_windows_pe == Some(true) {
            return false;
        }
        // Probe DLLs BEFORE invoking any graphics/user32 metrics call.
        let Some(h_user) = load_system_dll("user32.dll") else {
            return false;
        };
        let Some(h_gdi) = load_system_dll("gdi32.dll") else {
            // SAFETY: Release module handle obtained above.
            unsafe {
                let _ = FreeLibrary(h_user);
            }
            return false;
        };
        // SAFETY: Release probed module handles.
        unsafe {
            let _ = FreeLibrary(h_gdi);
            let _ = FreeLibrary(h_user);
        }

        // SAFETY: `user32.dll` was verified loadable above; `GetSystemMetrics` is read-only.
        let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
        // SAFETY: `user32.dll` was verified loadable above; `GetSystemMetrics` is read-only.
        let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };
        vw > 0 && vh > 0
    }

    pub(super) fn current_foreground_hwnd() -> isize {
        // SAFETY: `GetForegroundWindow` takes no arguments and returns current foreground HWND or null.
        unsafe { GetForegroundWindow() }.0 as isize
    }

    fn query_monitor_dpi(hmon: HMONITOR) -> (u32, u32) {
        if let Some(func) = cached_get_dpi_for_monitor() {
            let mut dpi_x = 96u32;
            let mut dpi_y = 96u32;
            // SAFETY: Valid `HMONITOR` and writable output pointers.
            let ok = unsafe {
                func(hmon, 0 /* MDT_EFFECTIVE_DPI */, &mut dpi_x, &mut dpi_y) == 0
            };
            if ok && dpi_x >= 96 && dpi_y >= 96 {
                return (dpi_x, dpi_y);
            }
        }
        (96, 96)
    }

    fn query_dwm_frame_bounds(hwnd: HWND) -> Option<RECT> {
        const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
        let func = cached_dwm_get_window_attribute()?;
        let mut rect = RECT::default();
        // SAFETY: Valid HWND and writable RECT sized with `size_of::<RECT>()`.
        let ok = unsafe {
            func(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&mut rect as *mut RECT).cast(),
                std::mem::size_of::<RECT>() as u32,
            ) == 0
        };
        ok.then_some(rect)
    }

    fn query_is_dwm_cloaked(hwnd: HWND) -> bool {
        const DWMWA_CLOAKED: u32 = 14;
        let Some(func) = cached_dwm_get_window_attribute() else {
            return false;
        };
        let mut cloaked: u32 = 0;
        // SAFETY: Valid HWND and writable `u32` sized with `size_of::<u32>()`.
        let _ = unsafe {
            func(
                hwnd,
                DWMWA_CLOAKED,
                (&mut cloaked as *mut u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        };
        cloaked != 0
    }

    unsafe extern "system" fn enum_monitor_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        // SAFETY: `lparam` points to `Vec<MonitorInfo>` on stack of `enumerate_monitors`.
        let list = unsafe { &mut *(lparam.0 as *mut Vec<MonitorInfo>) };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `info.cbSize` is initialized.
        if unsafe { GetMonitorInfoW(hmon, &mut info) }.as_bool() {
            let (dpi_x, dpi_y) = query_monitor_dpi(hmon);
            let r = info.rcMonitor;
            let idx = list.len();
            list.push(MonitorInfo {
                index: idx,
                x: r.left,
                y: r.top,
                width: (r.right - r.left).max(1) as u32,
                height: (r.bottom - r.top).max(1) as u32,
                dpi_x,
                dpi_y,
                is_primary: (info.dwFlags & MONITORINFOF_PRIMARY) != 0,
            });
        }
        BOOL(1)
    }

    pub(super) fn enumerate_monitors() -> Vec<MonitorInfo> {
        let mut list = Vec::new();
        // SAFETY: `list` remains live during synchronous `EnumDisplayMonitors`.
        let _ = unsafe {
            EnumDisplayMonitors(
                None,
                None,
                Some(enum_monitor_proc),
                LPARAM(&mut list as *mut Vec<MonitorInfo> as isize),
            )
        };
        list
    }

    unsafe extern "system" fn enum_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` points to `Vec<WindowRectInfo>` on stack of `enumerate_visible_windows`.
        let list = unsafe { &mut *(lparam.0 as *mut Vec<WindowRectInfo>) };
        if list.len() >= 128 {
            return BOOL(0);
        }
        // SAFETY: Checking visibility and iconic state of enumerated top-level HWND.
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() || unsafe { IsIconic(hwnd) }.as_bool() {
            return BOOL(1);
        }
        if query_is_dwm_cloaked(hwnd) {
            return BOOL(1);
        }
        let rect = query_dwm_frame_bounds(hwnd).unwrap_or_else(|| {
            let mut r = RECT::default();
            // SAFETY: `r` is writable.
            let _ = unsafe { GetWindowRect(hwnd, &mut r) };
            r
        });
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if w < 32 || h < 32 {
            return BOOL(1);
        }

        // SAFETY: Reading title length of live window.
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        let title = if len > 0 && len < 1024 {
            let mut buf = vec![0u16; (len as usize) + 1];
            // SAFETY: `buf` fits `len + 1`.
            let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
            if n > 0 {
                String::from_utf16_lossy(&buf[..n as usize])
                    .trim()
                    .to_owned()
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        if title.is_empty() {
            return BOOL(1);
        }

        let mut pid = 0u32;
        // SAFETY: `pid` is writable.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        let executable_path = if pid > 0 {
            cst_os::query_process_image_path(pid)
                .ok()
                .flatten()
                .map(|p| p.to_string_lossy().into_owned())
        } else {
            None
        };
        let process_name = executable_path
            .as_deref()
            .and_then(|p| std::path::Path::new(p).file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_owned();

        // SAFETY: `MonitorFromPoint` takes a value `POINT` and flag.
        let hmon = unsafe {
            MonitorFromPoint(
                POINT {
                    x: rect.left + w / 2,
                    y: rect.top + h / 2,
                },
                MONITOR_DEFAULTTONEAREST,
            )
        };
        let (dpi, _) = query_monitor_dpi(hmon);

        list.push(WindowRectInfo {
            hwnd: hwnd.0 as isize,
            title,
            process_name,
            executable_path,
            pid,
            x: rect.left,
            y: rect.top,
            width: w,
            height: h,
            dpi,
        });
        BOOL(1)
    }

    pub(super) fn enumerate_visible_windows() -> Vec<WindowRectInfo> {
        let mut list = Vec::new();
        // SAFETY: `list` remains live for synchronous `EnumWindows`.
        let _ = unsafe {
            EnumWindows(
                Some(enum_window_proc),
                LPARAM(&mut list as *mut Vec<WindowRectInfo> as isize),
            )
        };
        list
    }

    unsafe extern "system" fn enum_window_rect_only_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` points to `Vec<WindowRectInfo>` on stack of `enumerate_visible_window_rects`.
        let list = unsafe { &mut *(lparam.0 as *mut Vec<WindowRectInfo>) };
        if list.len() >= 128 {
            return BOOL(0);
        }
        // SAFETY: Read-only visibility/iconic check on enumerated HWND.
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() || unsafe { IsIconic(hwnd) }.as_bool() {
            return BOOL(1);
        }
        if query_is_dwm_cloaked(hwnd) {
            return BOOL(1);
        }
        // Skip empty-title tool/helper windows cheaply without allocating a title buffer.
        // SAFETY: `GetWindowTextLengthW` is read-only.
        if unsafe { GetWindowTextLengthW(hwnd) } <= 0 {
            return BOOL(1);
        }
        let rect = query_dwm_frame_bounds(hwnd).unwrap_or_else(|| {
            let mut r = RECT::default();
            // SAFETY: `r` is writable.
            let _ = unsafe { GetWindowRect(hwnd, &mut r) };
            r
        });
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if w < 32 || h < 32 {
            return BOOL(1);
        }
        list.push(WindowRectInfo {
            hwnd: hwnd.0 as isize,
            title: String::new(),
            process_name: String::new(),
            executable_path: None,
            pid: 0,
            x: rect.left,
            y: rect.top,
            width: w,
            height: h,
            dpi: 96,
        });
        BOOL(1)
    }

    pub(super) fn enumerate_visible_window_rects() -> Vec<WindowRectInfo> {
        let mut list = Vec::with_capacity(48);
        // SAFETY: `list` remains live for synchronous `EnumWindows`.
        let _ = unsafe {
            EnumWindows(
                Some(enum_window_rect_only_proc),
                LPARAM(&mut list as *mut Vec<WindowRectInfo> as isize),
            )
        };
        list
    }

    #[inline]
    fn swizzle_bgra_slice_to_rgba(src: &[u8], dst: &mut [u8]) {
        debug_assert_eq!(src.len(), dst.len());
        let (src_px, _) = src.as_chunks::<4>();
        let (dst_px, _) = dst.as_chunks_mut::<4>();
        for (s, d) in src_px.iter().zip(dst_px.iter_mut()) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = 255;
        }
    }

    fn bgra_to_rgba_parallel(src_bgra: &[u8]) -> Vec<u8> {
        let len = src_bgra.len();
        let mut out = vec![0u8; len];
        let pixel_count = len / 4;
        if pixel_count < 250_000 {
            swizzle_bgra_slice_to_rgba(src_bgra, &mut out);
            return out;
        }
        let workers = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 8))
            .unwrap_or(4);
        let chunk_bytes = pixel_count.div_ceil(workers) * 4;
        std::thread::scope(|scope| {
            for (s, d) in src_bgra
                .chunks(chunk_bytes)
                .zip(out.chunks_mut(chunk_bytes))
            {
                scope.spawn(move || swizzle_bgra_slice_to_rgba(s, d));
            }
        });
        out
    }

    fn bgra_to_rgba_in_place_parallel(buf: &mut [u8]) {
        let pixel_count = buf.len() / 4;
        if pixel_count < 250_000 {
            let (pixels, _) = buf.as_chunks_mut::<4>();
            for px in pixels {
                px.swap(0, 2);
                px[3] = 255;
            }
            return;
        }
        let workers = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 8))
            .unwrap_or(4);
        let chunk_bytes = pixel_count.div_ceil(workers) * 4;
        std::thread::scope(|scope| {
            for chunk in buf.chunks_mut(chunk_bytes) {
                scope.spawn(move || {
                    let (pixels, _) = chunk.as_chunks_mut::<4>();
                    for px in pixels {
                        px.swap(0, 2);
                        px[3] = 255;
                    }
                });
            }
        });
    }

    fn draw_cursor_into_dc(mem_dc: HDC, origin_x: i32, origin_y: i32) {
        // SAFETY: Queries global cursor icon and renders it into caller's live `mem_dc`.
        unsafe {
            let mut ci = CURSORINFO {
                cbSize: std::mem::size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            if GetCursorInfo(&mut ci).is_ok()
                && (ci.flags.0 & CURSOR_SHOWING.0) != 0
                && !ci.hCursor.0.is_null()
            {
                let mut ii = ICONINFO::default();
                let (hot_x, hot_y) = if GetIconInfo(ci.hCursor.into(), &mut ii).is_ok() {
                    if !ii.hbmColor.0.is_null() {
                        let _ = DeleteObject(ii.hbmColor.into());
                    }
                    if !ii.hbmMask.0.is_null() {
                        let _ = DeleteObject(ii.hbmMask.into());
                    }
                    (ii.xHotspot as i32, ii.yHotspot as i32)
                } else {
                    (0, 0)
                };
                let cx = ci.ptScreenPos.x - origin_x - hot_x;
                let cy = ci.ptScreenPos.y - origin_y - hot_y;
                let _ = DrawIconEx(mem_dc, cx, cy, ci.hCursor.into(), 0, 0, 0, None, DI_NORMAL);
            }
        }
    }

    fn capture_rect_rgba(
        origin_x: i32,
        origin_y: i32,
        width: u32,
        height: u32,
        include_cursor: bool,
    ) -> Result<Vec<u8>, CaptureError> {
        if width == 0 || height == 0 {
            return Err(CaptureError::ScreenCapture("截屏区域尺寸无效".to_owned()));
        }
        let byte_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| CaptureError::ScreenCapture("截屏尺寸溢出".to_owned()))?;

        // SAFETY: Fast direct top-down 32-bit `CreateDIBSection` + `BitBlt` skips the redundant
        // `CreateCompatibleBitmap` + `GetDIBits` full-frame copy (2x+ faster on 4K/8K).
        // Falls back cleanly to `CreateCompatibleBitmap` + `GetDIBits` if DIB creation fails.
        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.0.is_null() {
                return Err(CaptureError::ScreenCapture(
                    "无法获取屏幕设备上下文".to_owned(),
                ));
            }
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.0.is_null() {
                let _ = ReleaseDC(None, screen_dc);
                return Err(CaptureError::ScreenCapture(
                    "无法创建内存绘图上下文".to_owned(),
                ));
            }

            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32), // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut dib_bits: *mut std::ffi::c_void = std::ptr::null_mut();
            if let Ok(dib) =
                CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut dib_bits, None, 0)
                && !dib.0.is_null()
                && !dib_bits.is_null()
            {
                let old_obj = SelectObject(mem_dc, dib.into());
                if !old_obj.is_invalid() {
                    let blit_res = BitBlt(
                        mem_dc,
                        0,
                        0,
                        width as i32,
                        height as i32,
                        Some(screen_dc),
                        origin_x,
                        origin_y,
                        SRCCOPY | CAPTUREBLT,
                    );
                    if blit_res.is_ok() && include_cursor {
                        draw_cursor_into_dc(mem_dc, origin_x, origin_y);
                    }
                    let flushed = GdiFlush().as_bool();
                    let rgba_res = if blit_res.is_ok() && flushed {
                        let bgra_slice =
                            std::slice::from_raw_parts(dib_bits.cast::<u8>(), byte_len);
                        Ok(bgra_to_rgba_parallel(bgra_slice))
                    } else {
                        Err(CaptureError::ScreenCapture(
                            "读取屏幕像素失败（可能处于锁屏或受保护安全桌面）".to_owned(),
                        ))
                    };
                    let _ = SelectObject(mem_dc, old_obj);
                    let _ = DeleteObject(dib.into());
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(None, screen_dc);
                    return rgba_res;
                }
                let _ = DeleteObject(dib.into());
            }

            // Fallback path: `CreateCompatibleBitmap` + `GetDIBits`.
            let bitmap = CreateCompatibleBitmap(screen_dc, width as i32, height as i32);
            if bitmap.0.is_null() {
                let _ = DeleteDC(mem_dc);
                let _ = ReleaseDC(None, screen_dc);
                return Err(CaptureError::ScreenCapture("无法创建屏幕位图".to_owned()));
            }
            let old_obj = SelectObject(mem_dc, bitmap.into());
            if old_obj.is_invalid() {
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(mem_dc);
                let _ = ReleaseDC(None, screen_dc);
                return Err(CaptureError::ScreenCapture("选入屏幕位图失败".into()));
            }
            let blit_res = BitBlt(
                mem_dc,
                0,
                0,
                width as i32,
                height as i32,
                Some(screen_dc),
                origin_x,
                origin_y,
                SRCCOPY | CAPTUREBLT,
            );
            if blit_res.is_ok() && include_cursor {
                draw_cursor_into_dc(mem_dc, origin_x, origin_y);
            }

            let flushed = GdiFlush().as_bool();
            if SelectObject(mem_dc, old_obj).0 != bitmap.0 || !flushed {
                let _ = DeleteDC(mem_dc);
                let _ = DeleteObject(bitmap.into());
                let _ = ReleaseDC(None, screen_dc);
                return Err(CaptureError::ScreenCapture("刷新或移出屏幕位图失败".into()));
            }

            let mut bgra = vec![0u8; byte_len];
            let scanlines = if blit_res.is_ok() {
                GetDIBits(
                    mem_dc,
                    bitmap,
                    0,
                    height,
                    Some(bgra.as_mut_ptr().cast()),
                    &mut bmi,
                    DIB_RGB_COLORS,
                )
            } else {
                0
            };

            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);

            if blit_res.is_err() || scanlines <= 0 || (scanlines as u32) != height {
                return Err(CaptureError::ScreenCapture(
                    "读取屏幕像素失败（可能处于锁屏或受保护安全桌面）".to_owned(),
                ));
            }

            bgra_to_rgba_in_place_parallel(&mut bgra);
            Ok(bgra)
        }
    }

    pub(super) fn capture_virtual_screen(
        include_cursor: bool,
    ) -> Result<CapturedFrame, CaptureError> {
        // SAFETY: `GetSystemMetrics` is read-only.
        let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
        // SAFETY: `GetSystemMetrics` is read-only.
        let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
        // SAFETY: `GetSystemMetrics` is read-only.
        let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(1) as u32;
        // SAFETY: `GetSystemMetrics` is read-only.
        let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(1) as u32;
        let monitors = enumerate_monitors();
        let rgba = capture_rect_rgba(vx, vy, vw, vh, include_cursor)?;
        CapturedFrame::new(rgba, vw, vh, vx, vy, monitors)
    }

    fn unavailable() -> CaptureError {
        CaptureError::ScreenCapture("截图目标已改变或无法确认，请重试".into())
    }

    fn monitor_rect(handle: isize) -> Result<RECT, CaptureError> {
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if handle == 0
            // SAFETY: info is initialized and writable. Invalid monitor handles fail closed.
            || !unsafe { GetMonitorInfoW(HMONITOR(handle as *mut _), &mut info) }.as_bool()
        {
            return Err(unavailable());
        }
        Ok(info.rcMonitor)
    }

    fn cursor_screen() -> Result<(isize, RECT), CaptureError> {
        let mut pt = POINT::default();
        // SAFETY: pt is writable, MonitorFromPoint takes a value.
        unsafe {
            GetCursorPos(&mut pt).map_err(|_| unavailable())?;
            let handle = MonitorFromPoint(pt, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONULL)
                .0 as isize;
            let rect = monitor_rect(handle)?;
            Ok((handle, rect))
        }
    }

    fn window_identity(raw: isize) -> Result<cst_os::ProcessIdentity, CaptureError> {
        let hwnd = HWND(raw as *mut _);
        let mut pid = 0;
        // SAFETY: All queries validate the live HWND. pid points to a local.
        unsafe {
            if raw == 0
                || current_foreground_hwnd() != raw
                || !IsWindow(Some(hwnd)).as_bool()
                || !IsWindowVisible(hwnd).as_bool()
                || IsIconic(hwnd).as_bool()
                || query_is_dwm_cloaked(hwnd)
                || GetWindowThreadProcessId(hwnd, Some(&mut pid)) == 0
            {
                return Err(unavailable());
            }
        }
        cst_os::ProcessIdentity::capture(pid)
            .ok()
            .flatten()
            .ok_or_else(unavailable)
    }

    fn window_rect(raw: isize) -> Result<RECT, CaptureError> {
        let hwnd = HWND(raw as *mut _);
        let rect = if let Some(bounds) = query_dwm_frame_bounds(hwnd) {
            bounds
        } else {
            let mut bounds = RECT::default();
            // SAFETY: bounds is writable.
            unsafe { GetWindowRect(hwnd, &mut bounds) }.map_err(|_| unavailable())?;
            bounds
        };
        if rect.right - rect.left < 16 || rect.bottom - rect.top < 16 {
            return Err(unavailable());
        }
        Ok(rect)
    }

    fn checked_frame_with_monitors(
        rect: RECT,
        include_cursor: bool,
        monitors: Vec<MonitorInfo>,
        verify: impl Fn() -> Result<(), CaptureError>,
    ) -> Result<CapturedFrame, CaptureError> {
        if monitors.is_empty() || rect.right <= rect.left || rect.bottom <= rect.top {
            return Err(unavailable());
        }
        let (w, h) = (
            (rect.right - rect.left) as u32,
            (rect.bottom - rect.top) as u32,
        );
        verify()?;
        let rgba = capture_rect_rgba(rect.left, rect.top, w, h, include_cursor)?;
        verify()?;
        CapturedFrame::new(rgba, w, h, rect.left, rect.top, monitors)
    }

    fn checked_frame(
        rect: RECT,
        include_cursor: bool,
        verify: impl Fn() -> Result<(), CaptureError>,
    ) -> Result<CapturedFrame, CaptureError> {
        checked_frame_with_monitors(rect, include_cursor, enumerate_monitors(), verify)
    }

    pub(super) struct Target {
        pub(super) hwnd: isize,
        process: cst_os::ProcessIdentity,
        monitor: isize,
        bounds: RECT,
        window: Option<RECT>,
    }

    impl Target {
        pub(super) fn lock(window: bool) -> Result<Self, CaptureError> {
            let hwnd = current_foreground_hwnd();
            let (monitor, bounds) = cursor_screen()?;
            let process = window_identity(hwnd)?;
            let window = window.then(|| window_rect(hwnd)).transpose()?;
            Ok(Self {
                hwnd,
                process,
                monitor,
                bounds,
                window,
            })
        }
        pub(super) fn verify(&self) -> Result<(), CaptureError> {
            if window_identity(self.hwnd)? != self.process
                || monitor_rect(self.monitor)? != self.bounds
                || self
                    .window
                    .is_some_and(|r| window_rect(self.hwnd).ok() != Some(r))
            {
                return Err(unavailable());
            }
            Ok(())
        }
        pub(super) fn frame_with_monitors(
            &self,
            cursor: bool,
            monitors: Vec<MonitorInfo>,
        ) -> Result<CapturedFrame, CaptureError> {
            checked_frame_with_monitors(
                self.window.unwrap_or(self.bounds),
                cursor,
                monitors,
                || self.verify(),
            )
        }
    }

    pub(super) fn capture_cursor_monitor(
        include_cursor: bool,
    ) -> Result<CapturedFrame, CaptureError> {
        let (handle, rect) = cursor_screen()?;
        checked_frame(rect, include_cursor, || {
            if monitor_rect(handle)? == rect {
                Ok(())
            } else {
                Err(unavailable())
            }
        })
    }

    pub(super) fn capture_window_by_hwnd(
        raw: isize,
        include_cursor: bool,
    ) -> Result<CapturedFrame, CaptureError> {
        let process = window_identity(raw)?;
        let rect = window_rect(raw)?;
        checked_frame(rect, include_cursor, || {
            if window_identity(raw)? == process && window_rect(raw)? == rect {
                Ok(())
            } else {
                Err(unavailable())
            }
        })
    }

    pub(super) fn bring_pid_window_to_front(target_pid: u32) -> bool {
        use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
        use windows::Win32::UI::WindowsAndMessaging::{
            BringWindowToTop, GW_OWNER, GWL_EXSTYLE, GetForegroundWindow, GetWindow,
            GetWindowLongW, WS_EX_TOOLWINDOW,
        };

        struct SearchState {
            target_pid: u32,
            primary: Option<HWND>,
            fallback: Option<HWND>,
        }
        unsafe extern "system" fn find_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
            // SAFETY: `lparam` points to `SearchState` on stack of `bring_pid_window_to_front`.
            let st = unsafe { &mut *(lparam.0 as *mut SearchState) };
            // SAFETY: Querying visibility of enumerated HWND.
            if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
                return BOOL(1);
            }
            let mut pid = 0u32;
            // SAFETY: `pid` is writable.
            unsafe {
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
            }
            if pid == st.target_pid {
                // SAFETY: Querying owner and extended window style of an enumerated top-level HWND.
                let (owner, ex_style) = unsafe {
                    (
                        GetWindow(hwnd, GW_OWNER).ok(),
                        GetWindowLongW(hwnd, GWL_EXSTYLE) as u32,
                    )
                };
                let is_tool = (ex_style & WS_EX_TOOLWINDOW.0) != 0;
                if owner.is_none() && !is_tool {
                    st.primary = Some(hwnd);
                    return BOOL(0);
                }
                if st.fallback.is_none() {
                    st.fallback = Some(hwnd);
                }
            }
            BOOL(1)
        }
        let mut st = SearchState {
            target_pid,
            primary: None,
            fallback: None,
        };
        // SAFETY: `st` stays live for synchronous `EnumWindows`.
        let _ = unsafe {
            EnumWindows(
                Some(find_proc),
                LPARAM(&mut st as *mut SearchState as isize),
            )
        };
        let Some(hwnd) = st.primary.or(st.fallback) else {
            return false;
        };
        // SAFETY: Restoring (if iconic) and raising found top-level window.
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = BringWindowToTop(hwnd);
            if SetForegroundWindow(hwnd).as_bool() {
                return true;
            }
            // Fallback when Windows foreground lock blocks direct activation (e.g., toast click from another app).
            let fg = GetForegroundWindow();
            let fg_tid = if !fg.is_invalid() {
                GetWindowThreadProcessId(fg, None)
            } else {
                0
            };
            let target_tid = GetWindowThreadProcessId(hwnd, None);
            let cur_tid = GetCurrentThreadId();
            let attached_fg = fg_tid != 0
                && fg_tid != cur_tid
                && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
            let attached_target = target_tid != 0
                && target_tid != cur_tid
                && target_tid != fg_tid
                && AttachThreadInput(cur_tid, target_tid, true).as_bool();
            let _ = BringWindowToTop(hwnd);
            let ok = SetForegroundWindow(hwnd).as_bool();
            if attached_target {
                let _ = AttachThreadInput(cur_tid, target_tid, false);
            }
            if attached_fg {
                let _ = AttachThreadInput(cur_tid, fg_tid, false);
            }
            ok
        }
    }

    pub(super) fn hide_pid_windows(target_pid: u32) -> Vec<isize> {
        use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
        struct HideState {
            target_pid: u32,
            hwnds: Vec<isize>,
        }
        unsafe extern "system" fn hide_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
            // SAFETY: `lparam` points to `HideState` on stack of `hide_pid_windows`.
            let st = unsafe { &mut *(lparam.0 as *mut HideState) };
            // SAFETY: Querying visibility of enumerated HWND.
            if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
                return BOOL(1);
            }
            let mut pid = 0u32;
            // SAFETY: `pid` is writable.
            unsafe {
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
            }
            if pid == st.target_pid {
                // SAFETY: Hiding top-level window owned by `target_pid`.
                let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
                st.hwnds.push(hwnd.0 as isize);
            }
            BOOL(1)
        }
        let mut st = HideState {
            target_pid,
            hwnds: Vec::new(),
        };
        // SAFETY: `st` stays live for synchronous `EnumWindows`.
        let _ = unsafe { EnumWindows(Some(hide_proc), LPARAM(&mut st as *mut HideState as isize)) };
        st.hwnds
    }

    pub(super) fn restore_hidden_windows(target_pid: u32, hwnds: &[isize]) {
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOW;
        let mut raised_primary = false;
        for &raw in hwnds {
            let hwnd = HWND(raw as *mut _);
            // SAFETY: `IsWindow` validates HWND and `GetWindowThreadProcessId` verifies ownership
            // so recycled window handles belonging to another process are never restored (P1-02).
            if !hwnd.0.is_null() && unsafe { IsWindow(Some(hwnd)) }.as_bool() {
                let mut actual_pid = 0u32;
                // SAFETY: `actual_pid` is writable.
                unsafe {
                    GetWindowThreadProcessId(hwnd, Some(&mut actual_pid));
                }
                if actual_pid != target_pid {
                    continue;
                }
                // SAFETY: Restoring previously hidden top-level window verified to still belong to `target_pid`.
                unsafe {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    if !raised_primary {
                        let _ = SetForegroundWindow(hwnd);
                        raised_primary = true;
                    }
                }
            }
        }
    }
}
