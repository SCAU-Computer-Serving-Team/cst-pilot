use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::config::{CaptureSettings, CaptureTrigger, HotkeyStatus};

/// Parsed hotkey representation distinguishing standard Win32 `RegisterHotKey` bindings
/// from dual-modifier Raw Input chords (`LCtrl+RCtrl`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeySpec {
    /// Left Ctrl + Right Ctrl pressed simultaneously via Raw Input (`RIDEV_INPUTSINK`).
    DualCtrl,
    /// Standard Win32 `RegisterHotKey(modifiers, vk)`.
    Standard { modifiers: u32, vk: u32 },
}

pub const MOD_ALT_BIT: u32 = 0x0001;
pub const MOD_CONTROL_BIT: u32 = 0x0002;
pub const MOD_SHIFT_BIT: u32 = 0x0004;
pub const MOD_WIN_BIT: u32 = 0x0008;
pub const MOD_NOREPEAT_BIT: u32 = 0x4000;

impl HotkeySpec {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("热键不能为空".to_owned());
        }
        let tokens: Vec<String> = trimmed
            .split('+')
            .map(|part| part.trim().to_ascii_lowercase())
            .filter(|part| !part.is_empty())
            .collect();
        if tokens.is_empty() {
            return Err("热键格式无效".to_owned());
        }

        // Check for LCtrl+RCtrl (either order, case-insensitive, Chinese alias supported)
        if tokens.len() == 2 {
            let is_lctrl = |s: &str| matches!(s, "lctrl" | "leftctrl" | "左ctrl" | "左 ctrl");
            let is_rctrl = |s: &str| matches!(s, "rctrl" | "rightctrl" | "右ctrl" | "右 ctrl");
            if (is_lctrl(&tokens[0]) && is_rctrl(&tokens[1]))
                || (is_rctrl(&tokens[0]) && is_lctrl(&tokens[1]))
            {
                return Ok(Self::DualCtrl);
            }
        }

        let mut modifiers = MOD_NOREPEAT_BIT;
        let mut vk: Option<u32> = None;

        for token in &tokens {
            match token.as_str() {
                "ctrl" | "control" => modifiers |= MOD_CONTROL_BIT,
                "alt" => modifiers |= MOD_ALT_BIT,
                "shift" => modifiers |= MOD_SHIFT_BIT,
                "win" | "meta" | "super" => modifiers |= MOD_WIN_BIT,
                key => {
                    if vk.is_some() {
                        return Err(format!("热键包含多个主键：{trimmed}"));
                    }
                    vk = Some(parse_vk(key).ok_or_else(|| format!("不支持的热键按键：{key}"))?);
                }
            }
        }

        let Some(key_vk) = vk else {
            return Err(format!("热键缺少主键：{trimmed}"));
        };
        Ok(Self::Standard {
            modifiers,
            vk: key_vk,
        })
    }
}

fn parse_vk(key: &str) -> Option<u32> {
    if let Some(rest) = key.strip_prefix('f')
        && let Ok(num) = rest.parse::<u32>()
        && (1..=24).contains(&num)
    {
        return Some(0x70 + (num - 1));
    }
    if key.len() == 1 {
        let ch = key.as_bytes()[0].to_ascii_uppercase();
        if ch.is_ascii_uppercase() || ch.is_ascii_digit() {
            return Some(u32::from(ch));
        }
    }
    match key {
        "prtsc" | "printscreen" | "snapshot" => Some(0x2C),
        "insert" | "ins" => Some(0x2D),
        "delete" | "del" => Some(0x2E),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" | "pgup" => Some(0x21),
        "pagedown" | "pgdn" => Some(0x22),
        "space" => Some(0x20),
        "tab" => Some(0x09),
        "pause" => Some(0x13),
        "scrolllock" => Some(0x91),
        _ => None,
    }
}

/// Pure, deterministic state machine for detecting simultaneous `Left Ctrl + Right Ctrl`
/// from Windows Raw Input keyboard events (`WM_INPUT`), with debounce and chord-cancellation.
#[derive(Debug)]
pub struct RawDualCtrlStateMachine {
    lctrl_down: bool,
    rctrl_down: bool,
    other_modifiers_down: u8,
    other_key_pressed_during_hold: bool,
    fired_for_current_hold: bool,
    last_trigger: Option<Instant>,
    cooldown: Duration,
}

impl Default for RawDualCtrlStateMachine {
    fn default() -> Self {
        Self::new(Duration::from_millis(450))
    }
}

impl RawDualCtrlStateMachine {
    pub fn new(cooldown: Duration) -> Self {
        Self {
            lctrl_down: false,
            rctrl_down: false,
            other_modifiers_down: 0,
            other_key_pressed_during_hold: false,
            fired_for_current_hold: false,
            last_trigger: None,
            cooldown,
        }
    }

    /// Processes a single Raw Input keyboard event.
    ///
    /// On Windows:
    /// - `vkey == 0x11` (`VK_CONTROL`), `make_code == 0x1D`:
    ///   - `is_e0 == false` -> Left Ctrl
    ///   - `is_e0 == true` -> Right Ctrl
    /// - `vkey == 0xA2` (`VK_LCONTROL`) -> Left Ctrl
    /// - `vkey == 0xA3` (`VK_RCONTROL`) -> Right Ctrl
    ///
    /// Returns `true` exactly once when both Left Ctrl and Right Ctrl become simultaneously pressed
    /// with no other modifiers held, no intervening non-Ctrl key presses, and outside the cooldown.
    pub fn on_raw_key(
        &mut self,
        vkey: u16,
        make_code: u16,
        is_e0: bool,
        is_break: bool,
        now: Instant,
    ) -> bool {
        let is_left_ctrl = vkey == 0xA2 || (vkey == 0x11 && make_code == 0x1D && !is_e0);
        let is_right_ctrl = vkey == 0xA3 || (vkey == 0x11 && make_code == 0x1D && is_e0);

        if is_left_ctrl {
            if is_break {
                self.lctrl_down = false;
                if !self.rctrl_down {
                    self.reset_hold();
                }
            } else {
                self.lctrl_down = true;
            }
        } else if is_right_ctrl {
            if is_break {
                self.rctrl_down = false;
                if !self.lctrl_down {
                    self.reset_hold();
                }
            } else {
                self.rctrl_down = true;
            }
        } else {
            // Raw Input may report generic Shift/Alt: their scan code / E0 flag identifies the side.
            let modifier = match vkey {
                0x10 if make_code == 0x36 => 1 << 1,
                0x10 | 0xA0 => 1 << 0,
                0xA1 => 1 << 1,
                0x12 if is_e0 => 1 << 3,
                0x12 | 0xA4 => 1 << 2,
                0xA5 => 1 << 3,
                0x5B => 1 << 4,
                0x5C => 1 << 5,
                _ => 0,
            };
            if is_break {
                self.other_modifiers_down &= !modifier;
            } else {
                self.other_modifiers_down |= modifier;
            }
            // Any other key pressed while holding Ctrl (e.g. Ctrl+C / Ctrl+V) cancels dual-ctrl trigger.
            if !is_break && (self.lctrl_down || self.rctrl_down) {
                self.other_key_pressed_during_hold = true;
            }
            return false;
        }

        if self.lctrl_down
            && self.rctrl_down
            && !self.other_key_pressed_during_hold
            && !self.fired_for_current_hold
        {
            if self.other_modifiers_down != 0 {
                self.other_key_pressed_during_hold = true;
                return false;
            }
            if let Some(prev) = self.last_trigger
                && now.saturating_duration_since(prev) < self.cooldown
            {
                self.fired_for_current_hold = true;
                return false;
            }
            self.fired_for_current_hold = true;
            self.last_trigger = Some(now);
            return true;
        }

        false
    }

    fn reset_hold(&mut self) {
        self.other_key_pressed_during_hold = false;
        self.fired_for_current_hold = false;
    }
}

/// Returns `true` when global hotkeys must be disabled (test harness / explicit opt-out / WinPE).
pub fn global_hotkeys_disabled_by_env() -> bool {
    if cfg!(test) || cst_os::global_hotkey_opt_out() {
        return true;
    }
    let env = cst_os::probe_public_os_environment();
    env.is_windows_pe == Some(true)
}

/// Parsed keyboard payload extracted safely from a Win32 `WM_INPUT` (`RAWINPUT`) packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedRawKeyboard {
    pub vkey: u16,
    pub make_code: u16,
    pub flags: u16,
}

/// Parses a Windows `RAWINPUT` byte buffer for keyboard events (`RIM_TYPEKEYBOARD`).
///
/// Crucially, on 64-bit Windows `RAWINPUTHEADER` is 24 bytes and `RAWKEYBOARD` is 16 bytes
/// (40 bytes total), whereas `size_of::<RAWINPUT>()` is 48 bytes due to the larger `RAWMOUSE`
/// union arm. Checking against `size_of::<RAWINPUT>()` drops every real keyboard packet!
/// This parser validates `RAWINPUTHEADER.dwSize` and reads `RAWKEYBOARD` using unaligned reads.
pub fn parse_raw_keyboard_packet(bytes: &[u8]) -> Option<ParsedRawKeyboard> {
    const RIM_TYPEKEYBOARD: u32 = 1;
    // Windows layout (both x64 and x86):
    // RAWINPUTHEADER: dwType (u32), dwSize (u32), hDevice (usize), wParam (usize)
    // RAWKEYBOARD:    MakeCode (u16), Flags (u16), Reserved (u16), VKey (u16), Message (u32), ExtraInformation (u32)
    let header_len = 8 + 2 * std::mem::size_of::<usize>();
    let kb_len = 16usize;
    let min_len = header_len + kb_len;
    if bytes.len() < min_len {
        return None;
    }
    let dw_type = u32::from_ne_bytes(bytes[0..4].try_into().ok()?);
    let dw_size = u32::from_ne_bytes(bytes[4..8].try_into().ok()?) as usize;
    if dw_type != RIM_TYPEKEYBOARD || dw_size < min_len || dw_size > bytes.len() {
        return None;
    }
    let kb = &bytes[header_len..header_len + kb_len];
    let make_code = u16::from_ne_bytes(kb[0..2].try_into().ok()?);
    let flags = u16::from_ne_bytes(kb[2..4].try_into().ok()?);
    let vkey = u16::from_ne_bytes(kb[6..8].try_into().ok()?);
    Some(ParsedRawKeyboard {
        vkey,
        make_code,
        flags,
    })
}

pub type HotkeyTriggerCallback = Arc<dyn Fn(CaptureTrigger) + Send + Sync>;

#[cfg(windows)]
enum Command {
    Reload(CaptureSettings, std::sync::mpsc::SyncSender<HotkeyStatus>),
    Stop,
}

pub struct HotkeyDaemon {
    status: Arc<Mutex<HotkeyStatus>>,
    #[cfg(windows)]
    worker: Option<(
        std::sync::mpsc::Sender<Command>,
        Arc<std::sync::atomic::AtomicU32>,
        std::thread::JoinHandle<()>,
    )>,
}

impl HotkeyDaemon {
    pub fn start(initial: CaptureSettings, on_trigger: HotkeyTriggerCallback) -> Self {
        Self::start_with_disabled(initial, false, on_trigger)
    }

    pub fn start_with_disabled(
        initial: CaptureSettings,
        disabled: bool,
        on_trigger: HotkeyTriggerCallback,
    ) -> Self {
        let disabled = disabled || global_hotkeys_disabled_by_env();
        Self::start_inner(initial, disabled, on_trigger)
    }

    #[cfg(all(test, windows))]
    fn start_live_for_test(initial: CaptureSettings, on_trigger: HotkeyTriggerCallback) -> Self {
        Self::start_inner(initial, false, on_trigger)
    }

    fn start_inner(
        initial: CaptureSettings,
        disabled: bool,
        on_trigger: HotkeyTriggerCallback,
    ) -> Self {
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut daemon = Self {
            status: Arc::new(Mutex::new(HotkeyStatus {
                enabled: initial.enabled,
                elevated: cst_os::is_elevated().unwrap_or(false),
                ..Default::default()
            })),
            #[cfg(windows)]
            worker: None,
        };
        if disabled || !crate::screen::is_graphics_available() {
            daemon.fail(if disabled {
                "测试或隔离环境下已禁用全局热键。"
            } else {
                "当前系统缺少图形界面支持。"
            });
            return daemon;
        }
        #[cfg(windows)]
        {
            let status = daemon.status.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
            let thread_id = Arc::new(std::sync::atomic::AtomicU32::new(0));
            let thread_id_worker = thread_id.clone();
            match std::thread::Builder::new()
                .name("cst-capture-hotkeys".into())
                .spawn(move || {
                    win_daemon::run_hotkey_thread(
                        initial.normalized(),
                        status,
                        rx,
                        on_trigger,
                        ready_tx,
                        thread_id_worker,
                    );
                }) {
                Err(err) => {
                    daemon.fail(&format!("热键线程创建失败：{err}"));
                }
                Ok(worker) => {
                    daemon.worker = Some((tx, thread_id, worker));
                    if ready_rx.recv_timeout(Duration::from_secs(2)).is_err() {
                        daemon.shutdown();
                        daemon.fail("热键线程未按时启动");
                    }
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = on_trigger;
            daemon.fail("全局截图热键仅支持 Windows");
        }
        daemon
    }

    fn fail(&self, reason: &str) -> HotkeyStatus {
        let mut status = self.status.lock().unwrap();
        status.available = false;
        status.region_registered = false;
        status.quick_registered = false;
        status.unavailable_reason = Some(reason.to_string());
        status.clone()
    }

    pub fn status(&self) -> HotkeyStatus {
        self.status.lock().unwrap().clone()
    }

    pub fn reload(&self, settings: CaptureSettings) -> HotkeyStatus {
        #[cfg(windows)]
        if let Some((sender, tid, _)) = &self.worker {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            if sender
                .send(Command::Reload(settings.normalized(), tx))
                .is_err()
            {
                return self.fail("热键线程已退出");
            }
            win_daemon::wake_worker(tid.load(std::sync::atomic::Ordering::Acquire));
            return rx
                .recv_timeout(Duration::from_secs(2))
                .unwrap_or_else(|_| self.fail("热键重载未收到回执"));
        }
        self.status.lock().unwrap().enabled = settings.enabled;
        self.status()
    }

    pub fn shutdown(&mut self) -> HotkeyStatus {
        #[cfg(windows)]
        if let Some((tx, tid, thread)) = self.worker.take() {
            let sent = tx.send(Command::Stop).is_ok();
            win_daemon::wake_worker(tid.load(std::sync::atomic::Ordering::Acquire));
            if thread.join().is_err() || !sent {
                return self.fail("热键线程异常退出");
            }
        }
        self.fail("热键服务已停止")
    }
}

impl Drop for HotkeyDaemon {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(windows)]
mod win_daemon {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex, mpsc::SyncSender};
    use std::time::Instant;

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, RegisterHotKey, UnregisterHotKey,
    };
    use windows::Win32::UI::Input::{
        GetRawInputData, HRAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT, RIDEV_INPUTSINK,
        RIDEV_REMOVE, RegisterRawInputDevices,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
        GetWindowLongPtrW, HWND_MESSAGE, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx,
        PM_REMOVE, PeekMessageW, PostThreadMessageW, QS_ALLINPUT, RegisterClassW,
        SetWindowLongPtrW, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_HOTKEY,
        WM_INPUT, WM_QUIT, WNDCLASSW,
    };
    use windows::core::PCWSTR;

    use super::{
        HotkeySpec, HotkeyTriggerCallback, RawDualCtrlStateMachine, parse_raw_keyboard_packet,
    };
    use crate::config::{CaptureSettings, CaptureTrigger, HotkeyStatus};

    const HOTKEY_ID_REGION: i32 = 1;
    const HOTKEY_ID_QUICK: i32 = 2;
    const WM_APP_CONTROL: u32 = WM_APP + 0x41;

    pub(super) fn wake_worker(tid: u32) {
        if tid != 0 {
            // SAFETY: Posting an application-private wake message to our live worker thread ID.
            let _ = unsafe { PostThreadMessageW(tid, WM_APP_CONTROL, WPARAM(0), LPARAM(0)) };
        }
    }

    const RI_KEY_BREAK: u16 = 0x0001;
    const RI_KEY_E0: u16 = 0x0002;

    #[repr(align(16))]
    struct AlignedRawBuf([u8; 512]);

    struct DaemonCtx {
        status: Arc<Mutex<HotkeyStatus>>,
        on_trigger: HotkeyTriggerCallback,
        region_registered: bool,
        quick_std_registered: bool,
        raw_input_registered: bool,
        dual_ctrl_for_region: bool,
        dual_ctrl_for_quick: bool,
        dual_ctrl_sm: RawDualCtrlStateMachine,
    }

    impl DaemonCtx {
        fn apply_settings(&mut self, hwnd: HWND, cfg: &CaptureSettings) {
            self.unregister_all(hwnd);

            let elevated = cst_os::is_elevated().unwrap_or(false);
            if !cfg.enabled {
                let mut st = self.status.lock().expect("status lock");
                *st = HotkeyStatus {
                    enabled: false,
                    available: true,
                    elevated,
                    region_registered: false,
                    region_conflict: None,
                    quick_registered: false,
                    quick_conflict: None,
                    unavailable_reason: None,
                };
                return;
            }

            let mut region_ok = false;
            let mut region_conflict = None;
            let mut quick_ok = false;
            let mut quick_conflict = None;
            let mut need_raw_input = false;

            match HotkeySpec::parse(&cfg.region_hotkey) {
                Ok(HotkeySpec::Standard { modifiers, vk }) => {
                    // Thread-level registration (`None`) avoids `HWND_MESSAGE` routing quirks and
                    // delivers `WM_HOTKEY` directly into this thread's message pump.
                    // SAFETY: Called on the owning hotkey thread with valid Win32 hotkey arguments.
                    match unsafe {
                        RegisterHotKey(None, HOTKEY_ID_REGION, HOT_KEY_MODIFIERS(modifiers), vk)
                    } {
                        Ok(()) => {
                            self.region_registered = true;
                            region_ok = true;
                        }
                        Err(_) => {
                            region_conflict = Some(format!(
                                "{} 已被其他程序占用，请更换或停用冲突软件",
                                cfg.region_hotkey
                            ));
                        }
                    }
                }
                Ok(HotkeySpec::DualCtrl) => {
                    need_raw_input = true;
                    self.dual_ctrl_for_region = true;
                }
                Err(msg) => {
                    region_conflict = Some(msg);
                }
            }

            match HotkeySpec::parse(&cfg.quick_hotkey) {
                Ok(HotkeySpec::Standard { modifiers, vk }) => {
                    if cfg.quick_hotkey.eq_ignore_ascii_case(&cfg.region_hotkey) {
                        quick_conflict = Some("快速截图热键不能与框选截图热键相同".to_owned());
                    } else {
                        // SAFETY: Called on the owning hotkey thread with valid Win32 hotkey arguments.
                        match unsafe {
                            RegisterHotKey(None, HOTKEY_ID_QUICK, HOT_KEY_MODIFIERS(modifiers), vk)
                        } {
                            Ok(()) => {
                                self.quick_std_registered = true;
                                quick_ok = true;
                            }
                            Err(_) => {
                                quick_conflict = Some(format!(
                                    "{} 已被其他程序占用，请更换或停用冲突软件",
                                    cfg.quick_hotkey
                                ));
                            }
                        }
                    }
                }
                Ok(HotkeySpec::DualCtrl) => {
                    if self.dual_ctrl_for_region {
                        quick_conflict = Some("快速截图热键不能与框选截图热键相同".to_owned());
                    } else {
                        need_raw_input = true;
                        self.dual_ctrl_for_quick = true;
                    }
                }
                Err(msg) => {
                    quick_conflict = Some(msg);
                }
            }

            if need_raw_input {
                let device = RAWINPUTDEVICE {
                    usUsagePage: 0x01, // HID_USAGE_PAGE_GENERIC
                    usUsage: 0x06,     // HID_USAGE_GENERIC_KEYBOARD
                    dwFlags: RIDEV_INPUTSINK,
                    hwndTarget: hwnd,
                };
                // SAFETY: `device` is a valid stack RAWINPUTDEVICE targeting this thread's live HWND.
                let res = unsafe {
                    RegisterRawInputDevices(&[device], std::mem::size_of::<RAWINPUTDEVICE>() as u32)
                };
                if res.is_ok() {
                    self.raw_input_registered = true;
                    if self.dual_ctrl_for_region {
                        region_ok = true;
                    }
                    if self.dual_ctrl_for_quick {
                        quick_ok = true;
                    }
                } else {
                    let msg =
                        "系统原始输入（Raw Input）注册失败，左右 Ctrl 快速截图暂不可用".to_owned();
                    if self.dual_ctrl_for_region {
                        region_conflict = Some(msg.clone());
                    }
                    if self.dual_ctrl_for_quick {
                        quick_conflict = Some(msg);
                    }
                }
            }

            let mut st = self.status.lock().expect("status lock");
            *st = HotkeyStatus {
                enabled: true,
                available: true,
                elevated,
                region_registered: region_ok,
                region_conflict,
                quick_registered: quick_ok,
                quick_conflict,
                unavailable_reason: None,
            };
        }

        fn unregister_all(&mut self, _hwnd: HWND) {
            if self.region_registered {
                // SAFETY: `HOTKEY_ID_REGION` was registered on this thread via `RegisterHotKey(None, ...)`.
                let _ = unsafe { UnregisterHotKey(None, HOTKEY_ID_REGION) };
                self.region_registered = false;
            }
            if self.quick_std_registered {
                // SAFETY: `HOTKEY_ID_QUICK` was registered on this thread via `RegisterHotKey(None, ...)`.
                let _ = unsafe { UnregisterHotKey(None, HOTKEY_ID_QUICK) };
                self.quick_std_registered = false;
            }
            if self.raw_input_registered {
                let remove = RAWINPUTDEVICE {
                    usUsagePage: 0x01,
                    usUsage: 0x06,
                    dwFlags: RIDEV_REMOVE,
                    hwndTarget: HWND::default(),
                };
                // SAFETY: Removing Raw Input registration uses null target per Win32 docs.
                let _ = unsafe {
                    RegisterRawInputDevices(&[remove], std::mem::size_of::<RAWINPUTDEVICE>() as u32)
                };
                self.raw_input_registered = false;
            }
            self.dual_ctrl_for_region = false;
            self.dual_ctrl_for_quick = false;
            self.dual_ctrl_sm = RawDualCtrlStateMachine::default();
        }
    }

    pub(super) fn run_hotkey_thread(
        initial: CaptureSettings,
        status: Arc<Mutex<HotkeyStatus>>,
        commands: std::sync::mpsc::Receiver<super::Command>,
        on_trigger: HotkeyTriggerCallback,
        ready_tx: SyncSender<()>,
        thread_id_slot: Arc<AtomicU32>,
    ) {
        // SAFETY: Querying current Win32 thread ID has no preconditions.
        let tid = unsafe { GetCurrentThreadId() };
        thread_id_slot.store(tid, Ordering::Release);
        let class_name: Vec<u16> = OsStr::new("CstPilotCaptureHotkeyWindow")
            .encode_wide()
            .chain([0])
            .collect();
        // SAFETY: Querying current module HINSTANCE has no preconditions.
        let hinstance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        // SAFETY: Class struct fields are valid and `class_name` is NUL-terminated.
        let _ = unsafe { RegisterClassW(&wc) };

        // SAFETY: Creating a message-only window (`HWND_MESSAGE`) owned by this thread.
        let Ok(hwnd) = (unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_name.as_ptr()),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(hinstance.into()),
                None,
            )
        }) else {
            let mut st = status.lock().expect("status lock");
            st.available = false;
            st.unavailable_reason = Some("无法创建后台热键消息窗口".to_owned());
            let _ = ready_tx.try_send(());
            return;
        };

        let mut ctx = Box::new(DaemonCtx {
            status,
            on_trigger,
            region_registered: false,
            quick_std_registered: false,
            raw_input_registered: false,
            dual_ctrl_for_region: false,
            dual_ctrl_for_quick: false,
            dual_ctrl_sm: RawDualCtrlStateMachine::default(),
        });
        ctx.apply_settings(hwnd, &initial);
        // SAFETY: ctx is boxed, the pointer is removed before destruction. No
        // reference to ctx spans a dispatch or wait that can invoke wnd_proc.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&raw mut *ctx) as isize);
        }
        if ready_tx.try_send(()).is_ok() {
            'pump: loop {
                use std::sync::mpsc::TryRecvError;
                loop {
                    match commands.try_recv() {
                        Ok(super::Command::Stop) | Err(TryRecvError::Disconnected) => break 'pump,
                        Ok(super::Command::Reload(cfg, ack)) => {
                            ctx.apply_settings(hwnd, &cfg);
                            // Never exit the daemon thread if the caller timed out waiting for `ack`.
                            let _ = ack.try_send(ctx.status.lock().unwrap().clone());
                        }
                        Err(TryRecvError::Empty) => break,
                    }
                }
                // SAFETY: No handles, wake immediately on Win32 input or `PostThreadMessageW`.
                unsafe {
                    if MsgWaitForMultipleObjectsEx(None, 50, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
                        == windows::Win32::Foundation::WAIT_FAILED
                    {
                        break;
                    }
                    let mut msg = MSG::default();
                    for _ in 0..64 {
                        if !PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                            break;
                        }
                        if msg.message == WM_QUIT {
                            break 'pump;
                        }
                        if msg.message == WM_APP_CONTROL {
                            continue;
                        }
                        if msg.message == WM_HOTKEY {
                            let id = msg.wParam.0 as i32;
                            if id == HOTKEY_ID_REGION {
                                (ctx.on_trigger)(CaptureTrigger::Region);
                            } else if id == HOTKEY_ID_QUICK {
                                (ctx.on_trigger)(CaptureTrigger::Quick);
                            }
                            continue;
                        }
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
        thread_id_slot.store(0, Ordering::Release);
        // SAFETY: This thread owns the window and ctx outlives the window.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            ctx.unregister_all(hwnd);
            let _ = DestroyWindow(hwnd);
        }
        let mut status = ctx.status.lock().unwrap();
        status.available = false;
        status.region_registered = false;
        status.quick_registered = false;
        status.unavailable_reason = Some("热键线程已退出".into());
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: `GWLP_USERDATA` holds either 0 or a live `*mut DaemonCtx` owned by this thread.
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut DaemonCtx;
        if !ptr.is_null() {
            // SAFETY: Exclusive access on the single window thread while window is alive.
            let ctx = unsafe { &mut *ptr };
            match msg {
                WM_HOTKEY => {
                    let id = wparam.0 as i32;
                    if id == HOTKEY_ID_REGION {
                        (ctx.on_trigger)(CaptureTrigger::Region);
                    } else if id == HOTKEY_ID_QUICK {
                        (ctx.on_trigger)(CaptureTrigger::Quick);
                    }
                    return LRESULT(0);
                }
                WM_INPUT => {
                    let hraw = HRAWINPUT(lparam.0 as *mut _);
                    let mut size = 0u32;
                    let header_size = std::mem::size_of::<RAWINPUTHEADER>() as u32;
                    // SAFETY: First call queries required byte size for `GetRawInputData`.
                    let _ =
                        unsafe { GetRawInputData(hraw, RID_INPUT, None, &mut size, header_size) };
                    if size >= header_size && (size as usize) <= 512 {
                        let mut buf = AlignedRawBuf([0u8; 512]);
                        // SAFETY: `buf.0` is 16-byte aligned and holds at least `size` writable bytes.
                        let written = unsafe {
                            GetRawInputData(
                                hraw,
                                RID_INPUT,
                                Some(buf.0.as_mut_ptr().cast()),
                                &mut size,
                                header_size,
                            )
                        };
                        if written != u32::MAX
                            && (written as usize) <= buf.0.len()
                            && let Some(kb) = parse_raw_keyboard_packet(&buf.0[..written as usize])
                        {
                            let is_break = (kb.flags & RI_KEY_BREAK) != 0;
                            let is_e0 = (kb.flags & RI_KEY_E0) != 0;
                            if ctx.dual_ctrl_sm.on_raw_key(
                                kb.vkey,
                                kb.make_code,
                                is_e0,
                                is_break,
                                Instant::now(),
                            ) {
                                if ctx.dual_ctrl_for_quick {
                                    (ctx.on_trigger)(CaptureTrigger::Quick);
                                } else if ctx.dual_ctrl_for_region {
                                    (ctx.on_trigger)(CaptureTrigger::Region);
                                }
                            }
                        }
                    }
                    // Per Microsoft Raw Input docs, always pass `WM_INPUT` to `DefWindowProcW` for cleanup.
                }
                _ => {}
            }
        }
        // SAFETY: Forwarding unhandled messages to default Win32 window procedure.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }
}

#[cfg(all(test, windows))]
mod live_hotkey_tests {
    use super::*;

    fn live_test_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    #[ignore = "requires interactive Windows desktop; run serially via --ignored --test-threads=1"]
    fn live_win32_hotkey_daemon_registers_and_reloads_cleanly() {
        let _serial = live_test_lock();
        assert!(
            crate::screen::is_graphics_available(),
            "live hotkey test requires an interactive Windows desktop"
        );
        let mut settings = CaptureSettings {
            enabled: true,
            region_hotkey: "Ctrl+Alt+Shift+F11".to_owned(),
            quick_hotkey: "LCtrl+RCtrl".to_owned(),
            ..Default::default()
        };

        let daemon = HotkeyDaemon::start_live_for_test(settings.clone(), Arc::new(|_| {}));
        let st = daemon.status();
        assert!(st.available, "hotkey daemon must be available: {st:?}");
        assert!(
            st.region_registered,
            "initial region hotkey must register: {st:?}"
        );
        assert!(
            st.quick_registered,
            "initial dual-ctrl Raw Input must register: {st:?}"
        );
        assert!(st.region_conflict.is_none());

        // Reload to a different standard hotkey and confirm thread wakes and re-registers immediately.
        settings.region_hotkey = "Ctrl+Alt+Shift+F12".to_owned();
        let st_reloaded = daemon.reload(settings.clone());
        assert!(
            st_reloaded.region_registered,
            "reloaded region hotkey must register: {st_reloaded:?}"
        );
        assert!(st_reloaded.region_conflict.is_none());

        // Disable hotkeys and confirm unregistration succeeds cleanly.
        settings.enabled = false;
        let st_disabled = daemon.reload(settings.clone());
        assert!(!st_disabled.region_registered);
        assert!(!st_disabled.quick_registered);

        // Re-enable and confirm recovery.
        settings.enabled = true;
        let st_reenabled = daemon.reload(settings);
        assert!(st_reenabled.region_registered);
        assert!(st_reenabled.quick_registered);

        drop(daemon);
    }

    #[test]
    #[ignore = "requires interactive Windows desktop; run serially via --ignored --test-threads=1"]
    fn live_non_conflicting_third_party_hotkey_stays_free_and_releases_on_reload() {
        let _serial = live_test_lock();
        assert!(
            crate::screen::is_graphics_available(),
            "live hotkey test requires an interactive Windows desktop"
        );
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            HOT_KEY_MODIFIERS, RegisterHotKey, UnregisterHotKey,
        };

        let mut settings = CaptureSettings {
            enabled: true,
            region_hotkey: "Ctrl+Alt+Shift+F10".to_owned(),
            quick_hotkey: "LCtrl+RCtrl".to_owned(),
            ..Default::default()
        };
        let daemon = HotkeyDaemon::start_live_for_test(settings.clone(), Arc::new(|_| {}));
        assert!(daemon.status().region_registered);

        // A non-conflicting third-party hotkey (`Ctrl+Alt+Shift+F11`) must remain registerable
        // while CST-Pilot owns `Ctrl+Alt+Shift+F10` + `LCtrl+RCtrl` Raw Input.
        let mods =
            HOT_KEY_MODIFIERS(MOD_CONTROL_BIT | MOD_ALT_BIT | MOD_SHIFT_BIT | MOD_NOREPEAT_BIT);
        // SAFETY: Registering & immediately unregistering an isolated test hotkey on current thread.
        let non_conflict_ok = unsafe {
            RegisterHotKey(None, 0x5110, mods, 0x7A /* VK_F11 */)
        }
        .is_ok();
        if non_conflict_ok {
            // SAFETY: Paired unregistration of the test hotkey registered above.
            let _ = unsafe { UnregisterHotKey(None, 0x5110) };
        }
        assert!(
            non_conflict_ok,
            "non-conflicting third-party hotkey must remain available"
        );

        // Switching CST-Pilot away from F10 must immediately release F10 for third-party software.
        settings.region_hotkey = "Ctrl+Alt+Shift+F12".to_owned();
        let reloaded = daemon.reload(settings);
        assert!(reloaded.region_registered);
        // SAFETY: Verifying F10 was released cleanly by CST-Pilot's reload.
        let released_ok = unsafe {
            RegisterHotKey(None, 0x5111, mods, 0x79 /* VK_F10 */)
        }
        .is_ok();
        if released_ok {
            // SAFETY: Paired unregistration.
            let _ = unsafe { UnregisterHotKey(None, 0x5111) };
        }
        assert!(
            released_ok,
            "previous hotkey must be released immediately after reload"
        );
        drop(daemon);
    }
}
