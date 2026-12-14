use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::screen::{MonitorInfo, WindowRectInfo};

/// Foreground window metadata captured at `t = 0`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForegroundWindowInfo {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub process_name: String,
    #[serde(default)]
    pub pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable_path: Option<String>,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub dpi: u32,
}

/// Lightweight instantaneous system state captured at `t = 0`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemStateInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_used_percent: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_used_percent: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_used_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_total_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_summary: Option<String>,
    #[serde(default)]
    pub monitors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_summary: Option<String>,
}

/// Structured environment context attached to a dual-Ctrl captured image (`envContext`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapturedEnvContext {
    #[serde(default)]
    pub captured_at_ms: u64,
    #[serde(default)]
    pub foreground_window: ForegroundWindowInfo,
    #[serde(default)]
    pub ui_text_summary: Vec<String>,
    #[serde(default)]
    pub system_state: SystemStateInfo,
    #[serde(default)]
    pub summary_text: String,
    #[serde(default)]
    pub blocked_password_focus: bool,
}

impl CapturedEnvContext {
    /// Builds the fenced text block injected for LLM consumption via `on_context`.
    pub fn to_llm_fenced_block(&self) -> String {
        format!("[附图环境信息]\n{}", self.summary_text)
    }

    /// Recomputes canonical `summary_text` deterministically from the three structured groups.
    ///
    /// Server ingestion always calls this method after deserializing structured fields so that
    /// what the user sees in the Lightbox matches 1:1 with what is sent to the model.
    pub fn rebuild_summary_text(&mut self) {
        self.blocked_password_focus = false;
        let mut lines = Vec::new();
        let fw = &self.foreground_window;
        if !fw.title.is_empty() || !fw.process_name.is_empty() {
            let title = if fw.title.is_empty() {
                "(无标题)"
            } else {
                fw.title.as_str()
            };
            let mut win_line = format!("前台窗口：{title}");
            if !fw.process_name.is_empty() {
                win_line.push_str(&format!(" | 进程：{} (PID {})", fw.process_name, fw.pid));
            }
            if fw.width > 0 && fw.height > 0 {
                let scale = ((f64::from(fw.dpi.max(96)) / 96.0) * 100.0).round() as u32;
                win_line.push_str(&format!(" | {}×{} · {}%", fw.width, fw.height, scale));
            }
            lines.push(win_line);
            if let Some(ref exe) = fw.executable_path
                && !exe.is_empty()
            {
                lines.push(format!("可执行路径：{exe}"));
            }
        }

        if !self.ui_text_summary.is_empty() {
            lines.push("界面文本摘要：".to_owned());
            for item in &self.ui_text_summary {
                let cleaned = item.trim();
                if !cleaned.is_empty() {
                    lines.push(format!("- {cleaned}"));
                }
            }
        }

        let mut sys_parts = Vec::new();
        if let Some(ref os) = self.system_state.os_summary
            && !os.trim().is_empty()
        {
            sys_parts.push(os.trim().to_owned());
        }
        if let Some(cpu) = self.system_state.cpu_used_percent {
            sys_parts.push(format!("CPU {cpu}%"));
        }
        if let (Some(used), Some(total), Some(pct)) = (
            self.system_state.memory_used_mb,
            self.system_state.memory_total_mb,
            self.system_state.memory_used_percent,
        ) {
            sys_parts.push(format!("内存 {used}/{total} MB ({pct}%)"));
        }
        if let Some(ref net) = self.system_state.network_summary
            && !net.trim().is_empty()
        {
            sys_parts.push(format!("网络：{}", net.trim()));
        }
        if !self.system_state.monitors.is_empty() {
            sys_parts.push(format!("显示器：{}", self.system_state.monitors.join("；")));
        }
        if !sys_parts.is_empty() {
            lines.push(format!("系统状态：{}", sys_parts.join(" | ")));
        }

        self.summary_text = lines.join("\n");
    }

    /// Re-attaches metadata if a selection landed on a different visible window.
    pub fn override_window_from_rect(&mut self, win: &WindowRectInfo) {
        self.foreground_window = ForegroundWindowInfo {
            title: win.title.clone(),
            process_name: win.process_name.clone(),
            pid: win.pid,
            executable_path: win.executable_path.clone(),
            width: win.width.max(0) as u32,
            height: win.height.max(0) as u32,
            dpi: win.dpi.max(96),
        };
        self.ui_text_summary.clear();
        self.rebuild_summary_text();
    }
}

/// Preserved for compatibility; per product decision capture environment text is provided verbatim
/// without stripping passwords or tokens.
pub fn redact_sensitive_text(input: &str) -> String {
    input.to_owned()
}

/// Captures the `t = 0` environment snapshot for the current foreground window.
pub fn capture_env_snapshot_t0(monitors: &[MonitorInfo]) -> CapturedEnvContext {
    let hwnd = crate::screen::current_foreground_hwnd();
    capture_env_snapshot_for_hwnd(hwnd, monitors)
}

/// Captures the `t = 0` environment snapshot bound to a specific locked `HWND`.
pub fn capture_env_snapshot_for_hwnd(
    target_hwnd: isize,
    monitors: &[MonitorInfo],
) -> CapturedEnvContext {
    capture_locked(target_hwnd, monitors, SystemTime::now())
}

/// Pre-seeds the CPU utilization baseline and warms the persistent MTA UI Automation worker
/// at service startup so the very first Dual-Ctrl quick capture incurs zero `sleep()` or COM
/// activation overhead. Safe and non-blocking on headless/WinPE hosts.
pub fn warm_up() {
    #[cfg(windows)]
    {
        if crate::screen::is_graphics_available() {
            win_env::warm_up_windows_env();
        }
    }
}

pub(crate) fn capture_locked(
    target_hwnd: isize,
    monitors: &[MonitorInfo],
    time: SystemTime,
) -> CapturedEnvContext {
    let captured_at_ms = time
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    #[cfg(windows)]
    {
        win_env::capture_windows_env(target_hwnd, captured_at_ms, monitors)
    }

    #[cfg(not(windows))]
    {
        let _ = target_hwnd;
        let mut ctx = CapturedEnvContext {
            captured_at_ms,
            foreground_window: ForegroundWindowInfo::default(),
            ui_text_summary: Vec::new(),
            system_state: SystemStateInfo {
                monitors: monitors
                    .iter()
                    .map(|m| format!("{}×{} ({}%)", m.width, m.height, m.scale_percent()))
                    .collect(),
                ..SystemStateInfo::default()
            },
            summary_text: String::new(),
            blocked_password_focus: false,
        };
        ctx.rebuild_summary_text();
        ctx
    }
}

#[cfg(windows)]
mod win_env {
    use std::ffi::OsStr;
    use std::net::UdpSocket;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{FILETIME, HWND, LPARAM, RECT};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows::Win32::System::Threading::GetSystemTimes;
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement,
        IUIAutomationTreeWalker, TreeScope, TreeScope_Children, TreeScope_Element,
        UIA_NamePropertyId,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
        GetWindowThreadProcessId, IsWindowVisible,
    };
    use windows::core::{BOOL, PCSTR, PCWSTR};

    use super::{CapturedEnvContext, ForegroundWindowInfo, SystemStateInfo};
    use crate::screen::MonitorInfo;

    type GetDpiForWindowFn = unsafe extern "system" fn(HWND) -> u32;

    fn cached_get_dpi_for_window() -> Option<GetDpiForWindowFn> {
        static FN: OnceLock<Option<GetDpiForWindowFn>> = OnceLock::new();
        *FN.get_or_init(|| {
            let dll: Vec<u16> = OsStr::new("user32.dll").encode_wide().chain([0]).collect();
            // SAFETY: Loads `user32.dll` strictly from System32 once for process lifetime.
            let module =
                unsafe { LoadLibraryExW(PCWSTR(dll.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
                    .ok()?;
            // SAFETY: `module` is a live System32 HMODULE.
            let raw = unsafe { GetProcAddress(module, PCSTR(c"GetDpiForWindow".as_ptr().cast())) }?;
            // SAFETY: Matches `UINT GetDpiForWindow(HWND)`.
            Some(unsafe {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, GetDpiForWindowFn>(raw)
            })
        })
    }

    fn read_window_text(hwnd: HWND) -> String {
        // SAFETY: `GetWindowTextLengthW` queries text length for a live HWND.
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 || len > 4096 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        // SAFETY: `buf` is sized to hold `len + 1` UTF-16 units.
        let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if copied <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..copied as usize])
            .trim()
            .to_owned()
    }

    fn query_dpi_for_window(hwnd: HWND) -> u32 {
        if let Some(func) = cached_get_dpi_for_window() {
            // SAFETY: Valid live HWND passed to `GetDpiForWindow`.
            let dpi = unsafe { func(hwnd) };
            if dpi >= 96 {
                return dpi;
            }
        }
        96
    }

    fn filetime_to_u64(ft: FILETIME) -> u64 {
        (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
    }

    static CPU_PREV: OnceLock<Mutex<Option<(u64, u64)>>> = OnceLock::new();

    fn read_cpu_times() -> Option<(u64, u64)> {
        let mut idle = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        // SAFETY: All three FILETIME output pointers are valid and writable.
        unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
        let idle_u = filetime_to_u64(idle);
        let total_u = filetime_to_u64(kernel).saturating_add(filetime_to_u64(user));
        Some((idle_u, total_u))
    }

    fn seed_cpu_baseline() {
        let store = CPU_PREV.get_or_init(|| Mutex::new(None));
        if let Ok(mut guard) = store.lock()
            && guard.is_none()
        {
            *guard = read_cpu_times();
        }
    }

    fn sample_cpu_percent() -> Option<u32> {
        let store = CPU_PREV.get_or_init(|| Mutex::new(None));
        let mut guard = store.lock().ok()?;
        let (prev_idle, prev_total) = if let Some(prev) = *guard {
            prev
        } else {
            let first = read_cpu_times()?;
            std::thread::sleep(Duration::from_millis(12));
            first
        };
        let cur = read_cpu_times()?;
        *guard = Some(cur);

        let delta_total = cur.1.saturating_sub(prev_total);
        let delta_idle = cur.0.saturating_sub(prev_idle);
        if delta_total == 0 {
            return None;
        }
        let busy = delta_total.saturating_sub(delta_idle);
        Some(((busy * 100) / delta_total).min(100) as u32)
    }

    fn sample_network_summary() -> Option<String> {
        // Non-blocking UDP route lookup (never transmits packets) resolves active outbound IPv4.
        let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
        if sock.connect("192.0.2.1:80").is_ok()
            && let Ok(local) = sock.local_addr()
            && !local.ip().is_unspecified()
        {
            return Some(format!("默认路由 · {}", local.ip()));
        }
        Some("未检测到默认网关".to_owned())
    }

    struct ChildCollectState {
        deadline: Instant,
        lines: Vec<String>,
        total_chars: usize,
    }

    unsafe extern "system" fn enum_child_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` points to `ChildCollectState` on the stack of `collect_child_window_text`.
        let state = unsafe { &mut *(lparam.0 as *mut ChildCollectState) };
        if Instant::now() >= state.deadline || state.lines.len() >= 24 || state.total_chars >= 2400
        {
            return BOOL(0);
        }
        // SAFETY: Querying visibility of child control.
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        let text = read_window_text(hwnd);
        if text.len() >= 2 && text.len() <= 360 {
            let cleaned = text.replace(['\r', '\n'], " ");
            let trimmed = cleaned.trim();
            if !trimmed.is_empty() && !state.lines.iter().any(|existing| existing == trimmed) {
                state.total_chars += trimmed.len();
                state.lines.push(trimmed.to_owned());
            }
        }
        BOOL(1)
    }

    fn collect_child_window_text(fg_hwnd: HWND, deadline: Instant) -> Vec<String> {
        let mut state = ChildCollectState {
            deadline,
            lines: Vec::new(),
            total_chars: 0,
        };
        // SAFETY: `state` remains live for the synchronous `EnumChildWindows` traversal.
        let _ = unsafe {
            EnumChildWindows(
                Some(fg_hwnd),
                Some(enum_child_proc),
                LPARAM(&mut state as *mut ChildCollectState as isize),
            )
        };
        state.lines
    }

    struct UiaRequest {
        raw_hwnd: isize,
        deadline: Instant,
        reply: std::sync::mpsc::SyncSender<Vec<String>>,
    }

    fn push_unique_ui_line(raw: &str, lines: &mut Vec<String>, total_chars: &mut usize) {
        let cleaned = raw.replace(['\r', '\n'], " ");
        let trimmed = cleaned.trim();
        if trimmed.len() >= 2
            && trimmed.len() <= 360
            && !lines.iter().any(|existing| existing == trimmed)
        {
            *total_chars += trimmed.len();
            lines.push(trimmed.to_owned());
        }
    }

    /// Walks a live window using batched `IUIAutomationCacheRequest` (`Element | Children`) on the
    /// persistent MTA worker so each cross-process COM RPC fetches a whole batch of child names.
    fn collect_uia_cached(
        uia: &IUIAutomation,
        walker: &IUIAutomationTreeWalker,
        cache_req: &IUIAutomationCacheRequest,
        fg_hwnd: HWND,
        deadline: Instant,
    ) -> Vec<String> {
        if Instant::now() >= deadline {
            return Vec::new();
        }
        // SAFETY: `uia` and `cache_req` live on this dedicated MTA worker thread.
        let Ok(root) = (unsafe { uia.ElementFromHandleBuildCache(fg_hwnd, cache_req) }) else {
            return Vec::new();
        };
        let mut lines = Vec::<String>::with_capacity(24);
        let mut total_chars = 0usize;
        let mut queue: Vec<IUIAutomationElement> = Vec::with_capacity(32);

        // SAFETY: `root` and its cached children were populated by `ElementFromHandleBuildCache`
        // with `UIA_NamePropertyId` and `TreeScope_Element | TreeScope_Children` on this MTA thread.
        unsafe {
            if let Ok(name_bstr) = root.CachedName() {
                push_unique_ui_line(&name_bstr.to_string(), &mut lines, &mut total_chars);
            }
            if let Ok(children) = root.GetCachedChildren()
                && let Ok(len) = children.Length()
            {
                let count = len.clamp(0, 32);
                for i in 0..count {
                    if let Ok(child) = children.GetElement(i) {
                        if let Ok(name_bstr) = child.CachedName() {
                            push_unique_ui_line(
                                &name_bstr.to_string(),
                                &mut lines,
                                &mut total_chars,
                            );
                        }
                        if queue.len() < 16 {
                            queue.push(child);
                        }
                    }
                }
            }
        }

        // Shallow BFS expansion using cached walker fetches (strictly capped at 24 RPCs & deadline).
        let mut idx = 0usize;
        let mut rpcs = 0usize;
        while idx < queue.len()
            && rpcs < 24
            && lines.len() < 24
            && total_chars < 2400
            && Instant::now() < deadline
        {
            let node = queue[idx].clone();
            idx += 1;
            rpcs += 1;
            // SAFETY: `walker` and `cache_req` are valid COM pointers on this MTA thread.
            let Ok(mut child) =
                (unsafe { walker.GetFirstChildElementBuildCache(&node, cache_req) })
            else {
                continue;
            };
            for _ in 0..10 {
                if Instant::now() >= deadline || lines.len() >= 24 || total_chars >= 2400 {
                    break;
                }
                // SAFETY: `child` and its cached children were populated by `cache_req` above.
                unsafe {
                    if let Ok(name_bstr) = child.CachedName() {
                        push_unique_ui_line(&name_bstr.to_string(), &mut lines, &mut total_chars);
                    }
                    if let Ok(sub) = child.GetCachedChildren()
                        && let Ok(sub_len) = sub.Length()
                    {
                        for j in 0..sub_len.clamp(0, 16) {
                            if lines.len() >= 24 || total_chars >= 2400 {
                                break;
                            }
                            if let Ok(el) = sub.GetElement(j)
                                && let Ok(name_bstr) = el.CachedName()
                            {
                                push_unique_ui_line(
                                    &name_bstr.to_string(),
                                    &mut lines,
                                    &mut total_chars,
                                );
                            }
                        }
                    }
                }
                if queue.len() < 20 {
                    queue.push(child.clone());
                }
                rpcs += 1;
                if rpcs >= 24 || Instant::now() >= deadline {
                    break;
                }
                // SAFETY: `walker`, `child`, and `cache_req` are valid on this MTA thread.
                let Ok(next) =
                    (unsafe { walker.GetNextSiblingElementBuildCache(&child, cache_req) })
                else {
                    break;
                };
                child = next;
            }
        }
        lines
    }

    const MAX_LIVE_UIA_WORKERS: usize = 3;

    struct UiaWorkerPool {
        current: Option<std::sync::mpsc::SyncSender<UiaRequest>>,
        live_threads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl UiaWorkerPool {
        fn new() -> Self {
            Self {
                current: None,
                live_threads: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            }
        }

        fn spawn_worker(&mut self) -> Option<std::sync::mpsc::SyncSender<UiaRequest>> {
            use std::sync::atomic::Ordering;
            if self.live_threads.load(Ordering::SeqCst) >= MAX_LIVE_UIA_WORKERS {
                return None;
            }
            let (tx, rx) = std::sync::mpsc::sync_channel::<UiaRequest>(1);
            let live_counter = self.live_threads.clone();
            live_counter.fetch_add(1, Ordering::SeqCst);
            let spawned = std::thread::Builder::new()
                .name("cst-capture-uia-worker".into())
                .spawn(move || {
                    struct ThreadCounterGuard(std::sync::Arc<std::sync::atomic::AtomicUsize>);
                    impl Drop for ThreadCounterGuard {
                        fn drop(&mut self) {
                            self.0.fetch_sub(1, Ordering::SeqCst);
                        }
                    }
                    let _thread_guard = ThreadCounterGuard(live_counter);
                    struct ComGuard(bool);
                    impl Drop for ComGuard {
                        fn drop(&mut self) {
                            if self.0 {
                                // SAFETY: Paired with `CoInitializeEx` on this worker thread.
                                unsafe { CoUninitialize() };
                            }
                        }
                    }
                    // SAFETY: Dedicated MTA thread initializes COM once for worker lifetime.
                    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                    let _com_guard = ComGuard(hr.is_ok());

                    let uia_bundle = if hr.is_ok() {
                        // SAFETY: `CUIAutomation` is a standard system COM CLSID; fails cleanly on WinPE.
                        unsafe {
                            CoCreateInstance::<_, IUIAutomation>(
                                &CUIAutomation,
                                None,
                                CLSCTX_INPROC_SERVER,
                            )
                            .ok()
                            .and_then(|uia| {
                                let walker = uia.ControlViewWalker().ok()?;
                                let req = uia.CreateCacheRequest().ok()?;
                                req.AddProperty(UIA_NamePropertyId).ok()?;
                                req.SetTreeScope(TreeScope(
                                    TreeScope_Element.0 | TreeScope_Children.0,
                                ))
                                .ok()?;
                                Some((uia, walker, req))
                            })
                        }
                    } else {
                        None
                    };

                    while let Ok(req) = rx.recv() {
                        if Instant::now() >= req.deadline {
                            let _ = req.reply.try_send(Vec::new());
                            continue;
                        }
                        let hwnd = HWND(req.raw_hwnd as *mut _);
                        let lines = if let Some((ref uia, ref walker, ref cache_req)) = uia_bundle {
                            collect_uia_cached(uia, walker, cache_req, hwnd, req.deadline)
                        } else {
                            Vec::new()
                        };
                        let _ = req.reply.try_send(lines);
                    }
                });
            if spawned.is_ok() {
                self.current = Some(tx.clone());
                Some(tx)
            } else {
                self.live_threads.fetch_sub(1, Ordering::SeqCst);
                None
            }
        }

        fn ensure_sender(&mut self) -> Option<std::sync::mpsc::SyncSender<UiaRequest>> {
            if let Some(ref tx) = self.current {
                return Some(tx.clone());
            }
            self.spawn_worker()
        }

        /// Retires a wedged worker handle so the next capture can spawn a clean replacement
        /// up to `MAX_LIVE_UIA_WORKERS`, preventing one hung UIA provider from starving all apps (P2-05).
        fn retire_if_same(&mut self, failed: &std::sync::mpsc::SyncSender<UiaRequest>) {
            let is_same = self
                .current
                .as_ref()
                .is_some_and(|cur| std::ptr::eq(cur as *const _, failed as *const _));
            if is_same || self.current.is_some() {
                self.current = None;
            }
        }
    }

    fn uia_pool() -> &'static Mutex<UiaWorkerPool> {
        static POOL: OnceLock<Mutex<UiaWorkerPool>> = OnceLock::new();
        POOL.get_or_init(|| Mutex::new(UiaWorkerPool::new()))
    }

    pub(super) fn warm_up_windows_env() {
        seed_cpu_baseline();
        if let Ok(mut pool) = uia_pool().lock() {
            let _ = pool.ensure_sender();
        }
    }

    /// Collects window UI text via a replaceable bounded MTA UIA worker (75 ms budget) with an
    /// independent fast Win32 child-window fallback whenever UIA times out or returns sparse text (P2-05).
    fn collect_window_text_bounded(raw_hwnd: isize) -> Vec<String> {
        if raw_hwnd == 0 {
            return Vec::new();
        }
        let deadline = Instant::now() + Duration::from_millis(75);
        let sender = uia_pool().lock().ok().and_then(|mut p| p.ensure_sender());
        let mut lines = if let Some(tx) = sender {
            let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel::<Vec<String>>(1);
            let sent = tx.try_send(UiaRequest {
                raw_hwnd,
                deadline,
                reply: reply_tx,
            });
            match sent {
                Ok(()) => match reply_rx
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                {
                    Ok(v) => v,
                    Err(_) => {
                        if let Ok(mut pool) = uia_pool().lock() {
                            pool.retire_if_same(&tx);
                            let _ = pool.ensure_sender();
                        }
                        Vec::new()
                    }
                },
                Err(_) => {
                    if let Ok(mut pool) = uia_pool().lock() {
                        pool.retire_if_same(&tx);
                        let _ = pool.ensure_sender();
                    }
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };

        // Independent fast Win32 child-window fallback (runs even when UIA timed out or wedged).
        if lines.len() < 4 {
            let fallback_deadline = Instant::now() + Duration::from_millis(20);
            for line in collect_child_window_text(HWND(raw_hwnd as *mut _), fallback_deadline) {
                if lines.len() >= 24 {
                    break;
                }
                if !lines.iter().any(|existing| existing == &line) {
                    lines.push(line);
                }
            }
        }
        lines
    }

    pub(super) fn capture_windows_env(
        raw_hwnd: isize,
        captured_at_ms: u64,
        monitors: &[MonitorInfo],
    ) -> CapturedEnvContext {
        let fg_hwnd = HWND(raw_hwnd as *mut _);
        let mut pid = 0u32;
        if !fg_hwnd.0.is_null() {
            // SAFETY: `pid` is a valid writable pointer.
            unsafe {
                GetWindowThreadProcessId(fg_hwnd, Some(&mut pid));
            }
        }

        let raw_title = if fg_hwnd.0.is_null() {
            String::new()
        } else {
            read_window_text(fg_hwnd)
        };

        let exe_path = if pid > 0 {
            cst_os::query_process_image_path(pid)
                .ok()
                .flatten()
                .map(|p| p.to_string_lossy().into_owned())
        } else {
            None
        };
        let process_name = exe_path
            .as_deref()
            .and_then(|p| std::path::Path::new(p).file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_owned();

        let mut rect = RECT::default();
        if !fg_hwnd.0.is_null() {
            // SAFETY: `rect` is a writable RECT.
            let _ = unsafe { GetWindowRect(fg_hwnd, &mut rect) };
        }
        let width = (rect.right - rect.left).max(0) as u32;
        let height = (rect.bottom - rect.top).max(0) as u32;
        let dpi = if fg_hwnd.0.is_null() {
            96
        } else {
            query_dpi_for_window(fg_hwnd)
        };

        let ui_text_summary = collect_window_text_bounded(raw_hwnd);

        let cpu_used_percent = sample_cpu_percent();
        let network_summary = sample_network_summary();

        let mut mem = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: `mem.dwLength` is initialized to the exact struct size.
        let (memory_used_percent, memory_used_mb, memory_total_mb) =
            if unsafe { GlobalMemoryStatusEx(&mut mem) }.is_ok() {
                let total = mem.ullTotalPhys / (1024 * 1024);
                let avail = mem.ullAvailPhys / (1024 * 1024);
                (
                    Some(mem.dwMemoryLoad),
                    Some(total.saturating_sub(avail)),
                    Some(total),
                )
            } else {
                (None, None, None)
            };

        let pub_os = cst_os::probe_public_os_environment();
        let os_summary = Some(
            [
                pub_os.os_name.unwrap_or_else(|| pub_os.os_platform.clone()),
                pub_os.os_display_version.unwrap_or_default(),
                pub_os.os_arch.unwrap_or_default(),
            ]
            .into_iter()
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        );

        let monitor_strings = monitors
            .iter()
            .map(|m| {
                let tag = if m.is_primary { "主屏" } else { "副屏" };
                format!("{tag} {}×{} ({}%)", m.width, m.height, m.scale_percent())
            })
            .collect();

        let mut ctx = CapturedEnvContext {
            captured_at_ms,
            foreground_window: ForegroundWindowInfo {
                title: raw_title,
                process_name,
                pid,
                executable_path: exe_path,
                width,
                height,
                dpi,
            },
            ui_text_summary,
            system_state: SystemStateInfo {
                cpu_used_percent,
                memory_used_percent,
                memory_used_mb,
                memory_total_mb,
                network_summary,
                monitors: monitor_strings,
                os_summary,
            },
            summary_text: String::new(),
            blocked_password_focus: false,
        };
        ctx.rebuild_summary_text();
        ctx
    }
}
