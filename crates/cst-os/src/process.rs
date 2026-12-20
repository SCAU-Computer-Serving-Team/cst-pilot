use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Stable OS process identity combining PID with kernel creation timestamp (100ns FILETIME on Windows).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub created: u64,
}

impl ProcessIdentity {
    pub fn capture(pid: u32) -> Result<Option<Self>, String> {
        #[cfg(windows)]
        {
            capture_windows(pid)
        }
        #[cfg(not(windows))]
        {
            let _ = pid;
            Err("运行态升级仅支持 Windows。".into())
        }
    }

    pub fn current() -> Result<Self, String> {
        Self::capture(std::process::id())?.ok_or_else(|| "当前进程无法核验。".into())
    }
}

#[cfg(windows)]
fn process_handle_has_exited(handle: windows::Win32::Foundation::HANDLE) -> bool {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetExitCodeProcess, GetProcessTimes};

    const STILL_ACTIVE: u32 = 259;

    // `GetProcessTimes` populates a non-zero exit timestamp once a process terminates, even when
    // another handle keeps the kernel `EPROCESS` zombie alive or the exit code equals 259.
    let (mut created, mut exit, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: `handle` has `PROCESS_QUERY_LIMITED_INFORMATION` and all FILETIME outputs are writable.
    if unsafe { GetProcessTimes(handle, &mut created, &mut exit, &mut kernel, &mut user) }.is_ok()
        && (exit.dwHighDateTime != 0 || exit.dwLowDateTime != 0)
    {
        return true;
    }
    let mut exit_code = STILL_ACTIVE;
    // SAFETY: `handle` has `PROCESS_QUERY_LIMITED_INFORMATION` and `exit_code` is writable.
    unsafe { GetExitCodeProcess(handle, &mut exit_code) }.is_ok() && exit_code != STILL_ACTIVE
}

#[cfg(windows)]
fn capture_windows(pid: u32) -> Result<Option<ProcessIdentity>, String> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows::Win32::{
        Foundation::{FILETIME, HANDLE},
        System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    if pid == 0 {
        return Err("升级父进程标识无效。".into());
    }
    // SAFETY: OpenProcess takes the access flags and PID by value.
    let handle = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        // SAFETY: OpenProcess transferred ownership of a valid handle.
        Ok(handle) => unsafe { OwnedHandle::from_raw_handle(handle.0) },
        Err(error) if error.code().0 as u32 == 0x8007_0057 => return Ok(None),
        Err(_) => return Err("升级父进程无法核验。".into()),
    };
    let (mut created, mut exit, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: The process handle is live and all four FILETIME outputs are writable.
    unsafe {
        GetProcessTimes(
            HANDLE(handle.as_raw_handle()),
            &mut created,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    }
    .map_err(|_| "升级父进程创建时间无法读取。")?;
    if exit.dwHighDateTime != 0 || exit.dwLowDateTime != 0 {
        return Ok(None);
    }
    let created = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    Ok(Some(ProcessIdentity { pid, created }))
}

/// Result of attempting entry-point administrator elevation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElevationOutcome {
    /// Current process already holds an elevated administrator token.
    AlreadyElevated,
    /// Caller explicitly opted into unelevated execution via `CST_ALLOW_UNELEVATED=1`.
    AllowedUnelevated,
    /// An elevated child instance was launched via UAC; the current process should exit cleanly.
    RelaunchedElevated,
    /// Elevation was unavailable in the current environment; caller should continue in degraded mode.
    DegradedUnelevated,
}

/// Ensures the current executable runs as Administrator by default (both desktop and standalone web),
/// preserving `CST_ALLOW_UNELEVATED=1` and non-interactive fallback degradation.
///
/// Dynamically resolves `ShellExecuteExW` from `shell32.dll` at runtime so headless binaries
/// (`cst-server`, `cst-updater`) keep a minimal PE import table on WinPE.
pub fn ensure_process_elevated(
    working_dir: &Path,
    extra_args: &[OsString],
    allow_degrade_on_unavailable: bool,
) -> Result<ElevationOutcome, String> {
    if std::env::var("CST_ALLOW_UNELEVATED").as_deref() == Ok("1") {
        return Ok(ElevationOutcome::AllowedUnelevated);
    }
    match is_elevated() {
        Ok(true) => return Ok(ElevationOutcome::AlreadyElevated),
        Ok(false) => {}
        Err(_) if allow_degrade_on_unavailable => return Ok(ElevationOutcome::DegradedUnelevated),
        Err(err) => return Err(err),
    }

    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use windows::Win32::Foundation::{
            ERROR_CANCELLED, FreeLibrary, GetLastError, HINSTANCE, HWND,
        };
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        use windows::core::{PCSTR, PCWSTR};

        fn quote_win32_arg(value: &OsStr) -> OsString {
            let mut out = vec![b'"' as u16];
            let mut slashes = 0usize;
            for unit in value.encode_wide() {
                if unit == b'\\' as u16 {
                    slashes += 1;
                    continue;
                }
                let repeat = if unit == b'"' as u16 {
                    slashes * 2 + 1
                } else {
                    slashes
                };
                out.extend(std::iter::repeat_n(b'\\' as u16, repeat));
                slashes = 0;
                out.push(unit);
            }
            out.extend(std::iter::repeat_n(b'\\' as u16, slashes * 2));
            out.push(b'"' as u16);
            OsString::from_wide(&out)
        }

        #[repr(C)]
        struct ShellExecuteInfoW {
            cb_size: u32,
            f_mask: u32,
            hwnd: HWND,
            lp_verb: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show: i32,
            h_inst_app: HINSTANCE,
            lp_id_list: *mut std::ffi::c_void,
            lp_class: *const u16,
            hkey_class: *mut std::ffi::c_void,
            dw_hot_key: u32,
            h_icon_or_monitor: *mut std::ffi::c_void,
            h_process: *mut std::ffi::c_void,
        }

        type ShellExecuteExWFn = unsafe extern "system" fn(*mut ShellExecuteInfoW) -> i32;

        let exe = std::env::current_exe().map_err(|e| format!("无法获取当前程序路径：{e}"))?;
        let mut joined_params = OsString::new();
        let all_args = std::env::args_os()
            .skip(1)
            .chain(extra_args.iter().cloned());
        for (idx, arg) in all_args.enumerate() {
            if idx > 0 {
                joined_params.push(" ");
            }
            joined_params.push(quote_win32_arg(&arg));
        }

        let dll_name: Vec<u16> = OsStr::new("shell32.dll").encode_wide().chain([0]).collect();
        // SAFETY: `dll_name` is a NUL-terminated UTF-16 system DLL name.
        let module = match unsafe { LoadLibraryW(PCWSTR(dll_name.as_ptr())) } {
            Ok(m) => m,
            Err(_) if allow_degrade_on_unavailable => {
                return Ok(ElevationOutcome::DegradedUnelevated);
            }
            Err(e) => return Err(format!("无法加载 shell32.dll 以发起管理员提权：{e}")),
        };
        // SAFETY: `module` is a live HMODULE returned by `LoadLibraryW` and the symbol name is NUL-terminated.
        let proc = unsafe { GetProcAddress(module, PCSTR(c"ShellExecuteExW".as_ptr().cast())) };
        let Some(raw_fn) = proc else {
            // SAFETY: `module` was loaded above and is freed once before returning.
            unsafe {
                let _ = FreeLibrary(module);
            }
            if allow_degrade_on_unavailable {
                return Ok(ElevationOutcome::DegradedUnelevated);
            }
            return Err("无法解析 ShellExecuteExW 以发起管理员提权。".to_owned());
        };
        // SAFETY: `ShellExecuteExW` matches the documented Win32 stdcall signature.
        let shell_execute_ex: ShellExecuteExWFn = unsafe { std::mem::transmute(raw_fn) };

        let verb_w: Vec<u16> = OsStr::new("runas").encode_wide().chain([0]).collect();
        let file_w: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
        let params_w: Vec<u16> = joined_params.as_os_str().encode_wide().chain([0]).collect();
        let dir_w: Vec<u16> = working_dir.as_os_str().encode_wide().chain([0]).collect();

        let mut sei = ShellExecuteInfoW {
            cb_size: std::mem::size_of::<ShellExecuteInfoW>() as u32,
            f_mask: 0,
            hwnd: HWND::default(),
            lp_verb: verb_w.as_ptr(),
            lp_file: file_w.as_ptr(),
            lp_parameters: params_w.as_ptr(),
            lp_directory: dir_w.as_ptr(),
            n_show: 1, // SW_SHOWNORMAL
            h_inst_app: HINSTANCE::default(),
            lp_id_list: std::ptr::null_mut(),
            lp_class: std::ptr::null(),
            hkey_class: std::ptr::null_mut(),
            dw_hot_key: 0,
            h_icon_or_monitor: std::ptr::null_mut(),
            h_process: std::ptr::null_mut(),
        };

        // SAFETY: `sei` has exact layout/size and all UTF-16 buffers stay live for the call.
        let ok = unsafe { shell_execute_ex(&mut sei) } != 0;
        // SAFETY: `GetLastError` reads thread-local Win32 error state.
        let last_err = unsafe { GetLastError() };
        // SAFETY: `module` was loaded above and is freed once after the call finishes.
        unsafe {
            let _ = FreeLibrary(module);
        }

        if ok {
            Ok(ElevationOutcome::RelaunchedElevated)
        } else if allow_degrade_on_unavailable {
            // Includes `ERROR_CANCELLED` (user declined UAC) as well as restricted/non-interactive
            // environments: degrade cleanly to unelevated mode instead of exiting with a dialog.
            Ok(ElevationOutcome::DegradedUnelevated)
        } else if last_err == ERROR_CANCELLED {
            Err("需要管理员权限以运行诊断与全局截图能力，UAC 授权已取消。".to_owned())
        } else {
            Err(format!("发起管理员提权失败（错误码 {}）。", last_err.0))
        }
    }

    #[cfg(not(windows))]
    {
        let _ = (working_dir, extra_args, allow_degrade_on_unavailable);
        Ok(ElevationOutcome::DegradedUnelevated)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeElevationOutcome {
    AlreadyUnelevated,
    KeptElevated,
    RelaunchedUnelevated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeElevationDecision {
    AlreadyUnelevated,
    KeptElevated,
    RelaunchRequired,
    FailAlreadyRetried,
}

#[allow(dead_code)]
fn decide_gui_deelevation(
    allow_elevated_gui: bool,
    already_retried: bool,
    split_full: bool,
    split_limited: bool,
    token_elevated: bool,
) -> DeElevationDecision {
    if allow_elevated_gui {
        return DeElevationDecision::KeptElevated;
    }
    if split_limited || (!split_full && !token_elevated) {
        return DeElevationDecision::AlreadyUnelevated;
    }
    if !split_full {
        // Built-in Administrator / UAC disabled / WinPE (`TokenElevationTypeDefault` + elevated).
        return DeElevationDecision::KeptElevated;
    }
    if already_retried {
        return DeElevationDecision::FailAlreadyRetried;
    }
    DeElevationDecision::RelaunchRequired
}

/// If the current desktop GUI process was launched from an elevated parent under a UAC split token
/// (`TokenElevationTypeFull`), re-launches the exact same executable and arguments at Medium
/// Integrity Level so Windows UIPI never blocks third-party screenshot hotkeys (`Snowshot`,
/// `WeChat`, `QQ`, `Snipaste`) or Explorer drag-and-drop.
///
/// Strategy 1 uses Explorer's unelevated shell token (`CreateProcessWithTokenW`); Strategy 2 falls
/// back to Windows SAFER (`SAFER_LEVELID_NORMALUSER`) with explicit `WinMediumLabelSid` integrity
/// (`CreateProcessAsUserW`). If both fail under a UAC split token, returns an actionable error
/// instead of silently launching a High-IL GUI.
///
/// Safe on WinPE and built-in Administrator accounts (`TokenElevationTypeDefault` returns
/// `KeptElevated` without relaunching). Dynamically loads `user32.dll` and `advapi32.dll` from
/// `System32` so headless binaries keep a minimal PE import table.
pub fn relaunch_gui_unelevated_via_shell(working_dir: &Path) -> Result<DeElevationOutcome, String> {
    let allow_elevated_gui = std::env::var("CST_ALLOW_ELEVATED_GUI").as_deref() == Ok("1");
    if allow_elevated_gui {
        return Ok(DeElevationOutcome::KeptElevated);
    }

    #[cfg(windows)]
    {
        use std::ffi::{OsStr, c_void};
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows::Win32::Foundation::{CloseHandle, FreeLibrary, GetLastError, HANDLE, HWND};
        use windows::Win32::Security::{
            CreateWellKnownSid, DuplicateTokenEx, GetTokenInformation, PSID, SID_AND_ATTRIBUTES,
            SecurityImpersonation, SetTokenInformation, TOKEN_ADJUST_DEFAULT,
            TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_ELEVATION,
            TOKEN_ELEVATION_TYPE, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenElevation,
            TokenElevationType, TokenElevationTypeFull, TokenElevationTypeLimited,
            TokenIntegrityLevel, TokenPrimary, WinMediumLabelSid,
        };
        use windows::Win32::System::LibraryLoader::{
            GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
        };
        use windows::Win32::System::Threading::{
            CREATE_UNICODE_ENVIRONMENT, GetCurrentProcess, OpenProcess, OpenProcessToken,
            PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
        };
        use windows::core::{PCSTR, PCWSTR};

        fn query_token_elevation(token: HANDLE) -> Result<(TOKEN_ELEVATION_TYPE, bool), String> {
            let mut elev_type = TOKEN_ELEVATION_TYPE::default();
            let mut ret_len = 0u32;
            // SAFETY: `token` is valid with `TOKEN_QUERY` and `elev_type` has exact size.
            unsafe {
                GetTokenInformation(
                    token,
                    TokenElevationType,
                    Some((&mut elev_type as *mut TOKEN_ELEVATION_TYPE).cast()),
                    std::mem::size_of::<TOKEN_ELEVATION_TYPE>() as u32,
                    &mut ret_len,
                )
            }
            .map_err(|e| format!("无法查询当前进程令牌提升类型：{e}"))?;

            let mut elev = TOKEN_ELEVATION::default();
            let mut elev_len = 0u32;
            // SAFETY: `token` is valid with `TOKEN_QUERY` and `elev` has exact size.
            unsafe {
                GetTokenInformation(
                    token,
                    TokenElevation,
                    Some((&mut elev as *mut TOKEN_ELEVATION).cast()),
                    std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                    &mut elev_len,
                )
            }
            .map_err(|e| format!("无法查询当前进程提权状态：{e}"))?;

            Ok((elev_type, elev.TokenIsElevated != 0))
        }

        // 1. Inspect current actual token elevation & split-token state.
        let mut raw_self_token = HANDLE::default();
        // SAFETY: `GetCurrentProcess` returns a valid pseudo-handle and `raw_self_token` is writable.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_self_token) }
            .map_err(|e| format!("无法打开当前进程访问令牌：{e}"))?;
        // SAFETY: `OpenProcessToken` returned an owned token handle.
        let self_token = unsafe { OwnedHandle::from_raw_handle(raw_self_token.0) };
        let (elev_type, token_elevated) =
            query_token_elevation(HANDLE(self_token.as_raw_handle()))?;

        let already_retried = std::env::var("CST_GUI_DEELEVATED").as_deref() == Ok("1");
        match decide_gui_deelevation(
            allow_elevated_gui,
            already_retried,
            elev_type == TokenElevationTypeFull,
            elev_type == TokenElevationTypeLimited,
            token_elevated,
        ) {
            DeElevationDecision::AlreadyUnelevated => {
                return Ok(DeElevationOutcome::AlreadyUnelevated);
            }
            DeElevationDecision::KeptElevated => return Ok(DeElevationOutcome::KeptElevated),
            DeElevationDecision::FailAlreadyRetried => {
                return Err(
                    "已尝试降权重启桌面进程，但新进程仍处于高完整性管理员令牌。请从普通权限窗口启动，或显式设置 CST_ALLOW_ELEVATED_GUI=1 后重试。"
                        .to_owned(),
                );
            }
            DeElevationDecision::RelaunchRequired => {}
        }

        // 2. Prepare shared child command line, environment block, and startup info.
        let exe = std::env::current_exe().map_err(|e| format!("无法获取当前程序路径：{e}"))?;
        let exe_w: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();

        fn quote_wide_arg(value: &OsStr, out: &mut Vec<u16>) {
            out.push(b'"' as u16);
            let mut slashes = 0usize;
            for unit in value.encode_wide() {
                if unit == b'\\' as u16 {
                    slashes += 1;
                    continue;
                }
                let repeat = if unit == b'"' as u16 {
                    slashes * 2 + 1
                } else {
                    slashes
                };
                out.extend(std::iter::repeat_n(b'\\' as u16, repeat));
                slashes = 0;
                out.push(unit);
            }
            out.extend(std::iter::repeat_n(b'\\' as u16, slashes * 2));
            out.push(b'"' as u16);
        }

        let mut base_cmdline_w = Vec::new();
        quote_wide_arg(exe.as_os_str(), &mut base_cmdline_w);
        for arg in std::env::args_os().skip(1) {
            base_cmdline_w.push(b' ' as u16);
            quote_wide_arg(&arg, &mut base_cmdline_w);
        }
        base_cmdline_w.push(0);

        // Build sorted UTF-16 environment block preserving parent overrides + loop guard.
        let mut env_pairs: Vec<(OsString, OsString)> = std::env::vars_os()
            .filter(|(k, _)| !k.eq_ignore_ascii_case("CST_GUI_DEELEVATED"))
            .collect();
        env_pairs.push((OsString::from("CST_GUI_DEELEVATED"), OsString::from("1")));
        env_pairs.sort_by(|(a, _), (b, _)| {
            a.to_string_lossy()
                .to_ascii_uppercase()
                .cmp(&b.to_string_lossy().to_ascii_uppercase())
        });
        let mut env_block: Vec<u16> = Vec::with_capacity(4096);
        for (k, v) in env_pairs {
            env_block.extend(k.encode_wide());
            env_block.push(b'=' as u16);
            env_block.extend(v.encode_wide());
            env_block.push(0);
        }
        env_block.push(0);
        let dir_w: Vec<u16> = working_dir.as_os_str().encode_wide().chain([0]).collect();

        // 3. Dynamically load System32 DLLs (`advapi32.dll` required; `user32.dll` optional for Strategy 1).
        let advapi32_w: Vec<u16> = OsStr::new("advapi32.dll")
            .encode_wide()
            .chain([0])
            .collect();
        // SAFETY: `advapi32.dll` is a NUL-terminated System32 module name.
        let advapi32 = unsafe {
            LoadLibraryExW(
                PCWSTR(advapi32_w.as_ptr()),
                None,
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
        .map_err(|e| {
            format!(
                "无法加载系统库 advapi32.dll 以执行桌面降权重启（{e}）。请改用普通权限窗口启动，或显式设置 CST_ALLOW_ELEVATED_GUI=1。"
            )
        })?;

        let user32_w: Vec<u16> = OsStr::new("user32.dll").encode_wide().chain([0]).collect();
        // SAFETY: `user32.dll` is a NUL-terminated System32 module name.
        let user32 = unsafe {
            LoadLibraryExW(
                PCWSTR(user32_w.as_ptr()),
                None,
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
        .ok();

        type GetShellWindowFn = unsafe extern "system" fn() -> HWND;
        type GetWindowThreadProcessIdFn = unsafe extern "system" fn(HWND, *mut u32) -> u32;
        type CreateProcessWithTokenWFn = unsafe extern "system" fn(
            HANDLE,
            u32,
            *const u16,
            *mut u16,
            u32,
            *const c_void,
            *const u16,
            *const STARTUPINFOW,
            *mut PROCESS_INFORMATION,
        ) -> i32;
        type SaferCreateLevelFn =
            unsafe extern "system" fn(u32, u32, u32, *mut *mut c_void, *mut c_void) -> i32;
        type SaferComputeTokenFromLevelFn =
            unsafe extern "system" fn(*mut c_void, HANDLE, *mut HANDLE, u32, *mut c_void) -> i32;
        type SaferCloseLevelFn = unsafe extern "system" fn(*mut c_void) -> i32;
        type CreateProcessAsUserWFn = unsafe extern "system" fn(
            HANDLE,
            *const u16,
            *mut u16,
            *const c_void,
            *const c_void,
            i32,
            u32,
            *const c_void,
            *const u16,
            *const STARTUPINFOW,
            *mut PROCESS_INFORMATION,
        ) -> i32;

        let result = (|| -> Result<DeElevationOutcome, String> {
            // Strategy 1: Explorer shell unelevated token (`CreateProcessWithTokenW`).
            let shell_attempt = (|| -> Result<(), String> {
                let user32_mod = user32.ok_or_else(|| "无法加载 user32.dll".to_owned())?;
                // SAFETY: Both modules are live and symbol names are NUL-terminated ASCII.
                let (Some(get_shell_raw), Some(get_tid_raw), Some(create_proc_raw)) = (unsafe {
                    (
                        GetProcAddress(user32_mod, PCSTR(c"GetShellWindow".as_ptr().cast())),
                        GetProcAddress(
                            user32_mod,
                            PCSTR(c"GetWindowThreadProcessId".as_ptr().cast()),
                        ),
                        GetProcAddress(advapi32, PCSTR(c"CreateProcessWithTokenW".as_ptr().cast())),
                    )
                }) else {
                    return Err("缺少 Shell 降权入口".to_owned());
                };
                // SAFETY: Signature matches Win32 `GetShellWindow` ABI.
                let get_shell_window: GetShellWindowFn =
                    unsafe { std::mem::transmute(get_shell_raw) };
                // SAFETY: Signature matches Win32 `GetWindowThreadProcessId` ABI.
                let get_window_tid: GetWindowThreadProcessIdFn =
                    unsafe { std::mem::transmute(get_tid_raw) };
                // SAFETY: Signature matches Win32 `CreateProcessWithTokenW` ABI.
                let create_proc_with_token: CreateProcessWithTokenWFn =
                    unsafe { std::mem::transmute(create_proc_raw) };

                // SAFETY: Querying desktop shell window has no preconditions.
                let shell_hwnd = unsafe { get_shell_window() };
                if shell_hwnd.is_invalid() {
                    return Err("未检测到桌面外壳进程 Explorer".to_owned());
                }
                let mut shell_pid = 0u32;
                // SAFETY: `shell_hwnd` is valid and `shell_pid` is writable.
                let _ = unsafe { get_window_tid(shell_hwnd, &mut shell_pid) };
                if shell_pid == 0 {
                    return Err("无法解析 Explorer 进程号".to_owned());
                }
                // SAFETY: Opening Explorer with minimal query access.
                let shell_proc_raw =
                    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, shell_pid) }
                        .map_err(|e| format!("无法打开 Explorer 进程：{e}"))?;
                // SAFETY: `OpenProcess` transferred ownership of a valid handle.
                let shell_proc = unsafe { OwnedHandle::from_raw_handle(shell_proc_raw.0) };

                let mut shell_tok_raw = HANDLE::default();
                // SAFETY: `shell_proc` is live and `shell_tok_raw` is writable.
                unsafe {
                    OpenProcessToken(
                        HANDLE(shell_proc.as_raw_handle()),
                        TOKEN_DUPLICATE | TOKEN_QUERY,
                        &mut shell_tok_raw,
                    )
                }
                .map_err(|e| format!("无法打开 Explorer 令牌：{e}"))?;
                // SAFETY: `OpenProcessToken` transferred ownership of a valid token handle.
                let shell_tok = unsafe { OwnedHandle::from_raw_handle(shell_tok_raw.0) };

                // Ensure Explorer's own token is actually unelevated; otherwise fall through to SAFER.
                let (shell_elev_type, shell_elevated) =
                    query_token_elevation(HANDLE(shell_tok.as_raw_handle()))?;
                if shell_elev_type == TokenElevationTypeFull || shell_elevated {
                    return Err("Explorer 当前也处于管理员提权状态".to_owned());
                }

                let mut primary_raw = HANDLE::default();
                let desired = TOKEN_ASSIGN_PRIMARY
                    | TOKEN_DUPLICATE
                    | TOKEN_QUERY
                    | TOKEN_ADJUST_DEFAULT
                    | TOKEN_ADJUST_SESSIONID;
                // SAFETY: `shell_tok` is live with `TOKEN_DUPLICATE`, and `primary_raw` is writable.
                unsafe {
                    DuplicateTokenEx(
                        HANDLE(shell_tok.as_raw_handle()),
                        desired,
                        None,
                        SecurityImpersonation,
                        TokenPrimary,
                        &mut primary_raw,
                    )
                }
                .map_err(|e| format!("复制 Explorer 主令牌失败：{e}"))?;
                // SAFETY: `DuplicateTokenEx` returned an owned primary token.
                let primary_tok = unsafe { OwnedHandle::from_raw_handle(primary_raw.0) };

                let mut cmdline_w = base_cmdline_w.clone();
                let startup_info = STARTUPINFOW {
                    cb: std::mem::size_of::<STARTUPINFOW>() as u32,
                    ..Default::default()
                };
                let mut proc_info = PROCESS_INFORMATION::default();
                // SAFETY: All wide buffers stay live through the call; `cmdline_w` is mutable.
                let ok = unsafe {
                    create_proc_with_token(
                        HANDLE(primary_tok.as_raw_handle()),
                        0,
                        exe_w.as_ptr(),
                        cmdline_w.as_mut_ptr(),
                        CREATE_UNICODE_ENVIRONMENT.0,
                        env_block.as_ptr().cast(),
                        dir_w.as_ptr(),
                        &startup_info,
                        &mut proc_info,
                    )
                } != 0;
                if ok {
                    // SAFETY: Closing handles returned by successful `CreateProcessWithTokenW`.
                    unsafe {
                        if !proc_info.hThread.is_invalid() {
                            let _ = CloseHandle(proc_info.hThread);
                        }
                        if !proc_info.hProcess.is_invalid() {
                            let _ = CloseHandle(proc_info.hProcess);
                        }
                    }
                    Ok(())
                } else {
                    // SAFETY: `GetLastError` reads thread-local last error immediately after API failure.
                    let code = unsafe { GetLastError().0 };
                    Err(format!("CreateProcessWithTokenW 失败（错误码 {code}）"))
                }
            })();

            if shell_attempt.is_ok() {
                return Ok(DeElevationOutcome::RelaunchedUnelevated);
            }
            let shell_err = shell_attempt.unwrap_err();

            // Strategy 2: Trusted same-user Windows SAFER (`SAFER_LEVELID_NORMALUSER`) + explicit
            // Medium Integrity Level (`WinMediumLabelSid`) + `CreateProcessAsUserW` (P1-09).
            let safer_attempt = (|| -> Result<(), String> {
                const SAFER_SCOPEID_USER: u32 = 2;
                const SAFER_LEVELID_NORMALUSER: u32 = 0x0002_0000;
                const SAFER_LEVEL_OPEN: u32 = 1;
                const SE_GROUP_INTEGRITY: u32 = 0x0000_0020;

                // SAFETY: `advapi32` is live and symbol names are NUL-terminated ASCII.
                let (
                    Some(create_level_raw),
                    Some(compute_tok_raw),
                    Some(close_level_raw),
                    Some(create_as_user_raw),
                ) = (unsafe {
                    (
                        GetProcAddress(advapi32, PCSTR(c"SaferCreateLevel".as_ptr().cast())),
                        GetProcAddress(
                            advapi32,
                            PCSTR(c"SaferComputeTokenFromLevel".as_ptr().cast()),
                        ),
                        GetProcAddress(advapi32, PCSTR(c"SaferCloseLevel".as_ptr().cast())),
                        GetProcAddress(advapi32, PCSTR(c"CreateProcessAsUserW".as_ptr().cast())),
                    )
                })
                else {
                    return Err("系统缺少 SAFER 降权 API".to_owned());
                };
                // SAFETY: Signatures match Win32 SAFER and `CreateProcessAsUserW` ABIs.
                let safer_create_level: SaferCreateLevelFn =
                    unsafe { std::mem::transmute(create_level_raw) };
                // SAFETY: Signature matches `SaferComputeTokenFromLevel`.
                let safer_compute_token: SaferComputeTokenFromLevelFn =
                    unsafe { std::mem::transmute(compute_tok_raw) };
                // SAFETY: Signature matches `SaferCloseLevel`.
                let safer_close_level: SaferCloseLevelFn =
                    unsafe { std::mem::transmute(close_level_raw) };
                // SAFETY: Signature matches `CreateProcessAsUserW`.
                let create_proc_as_user: CreateProcessAsUserWFn =
                    unsafe { std::mem::transmute(create_as_user_raw) };

                let mut raw_dup_self = HANDLE::default();
                let self_rights = TOKEN_QUERY
                    | TOKEN_DUPLICATE
                    | TOKEN_ASSIGN_PRIMARY
                    | TOKEN_ADJUST_DEFAULT
                    | TOKEN_ADJUST_SESSIONID;
                // SAFETY: Opening current process token with rights needed by SAFER computation.
                unsafe { OpenProcessToken(GetCurrentProcess(), self_rights, &mut raw_dup_self) }
                    .map_err(|e| format!("无法打开当前进程主令牌：{e}"))?;
                // SAFETY: `OpenProcessToken` transferred ownership of a valid token handle.
                let dup_self_tok = unsafe { OwnedHandle::from_raw_handle(raw_dup_self.0) };

                let mut level_handle: *mut c_void = std::ptr::null_mut();
                // SAFETY: `level_handle` is writable and reserved pointer is null per Win32 docs.
                if unsafe {
                    safer_create_level(
                        SAFER_SCOPEID_USER,
                        SAFER_LEVELID_NORMALUSER,
                        SAFER_LEVEL_OPEN,
                        &mut level_handle,
                        std::ptr::null_mut(),
                    )
                } == 0
                    || level_handle.is_null()
                {
                    // SAFETY: `GetLastError` reads thread-local error immediately after failure.
                    let code = unsafe { GetLastError().0 };
                    return Err(format!("SaferCreateLevel 失败（错误码 {code}）"));
                }

                let mut safer_tok_raw = HANDLE::default();
                // SAFETY: `level_handle` and `dup_self_tok` are valid; `safer_tok_raw` is writable.
                let computed = unsafe {
                    safer_compute_token(
                        level_handle,
                        HANDLE(dup_self_tok.as_raw_handle()),
                        &mut safer_tok_raw,
                        0,
                        std::ptr::null_mut(),
                    )
                } != 0;
                // SAFETY: `level_handle` was created above and is closed exactly once.
                unsafe {
                    let _ = safer_close_level(level_handle);
                }
                if !computed || safer_tok_raw.is_invalid() {
                    // SAFETY: `GetLastError` reads thread-local error immediately after failure.
                    let code = unsafe { GetLastError().0 };
                    return Err(format!("SaferComputeTokenFromLevel 失败（错误码 {code}）"));
                }
                // SAFETY: `SaferComputeTokenFromLevel` returned an owned primary token handle.
                let safer_tok = unsafe { OwnedHandle::from_raw_handle(safer_tok_raw.0) };

                // Pin explicit Medium Integrity Level (`S-1-16-8192`) on the SAFER token so UIPI
                // matches standard desktop apps even if SAFER retained High mandatory label.
                let mut sid_buf = [0u32; 17];
                let mut sid_size = std::mem::size_of_val(&sid_buf) as u32;
                let medium_sid = PSID(sid_buf.as_mut_ptr().cast());
                // SAFETY: `sid_buf` is aligned and large enough for a well-known integrity SID.
                unsafe {
                    CreateWellKnownSid(WinMediumLabelSid, None, Some(medium_sid), &mut sid_size)
                }
                .map_err(|e| format!("构造中完整性 SID 失败：{e}"))?;
                let mandatory = TOKEN_MANDATORY_LABEL {
                    Label: SID_AND_ATTRIBUTES {
                        Sid: medium_sid,
                        Attributes: SE_GROUP_INTEGRITY,
                    },
                };
                // SAFETY: `safer_tok` is live and `mandatory` + `medium_sid` stay live for the call.
                unsafe {
                    SetTokenInformation(
                        HANDLE(safer_tok.as_raw_handle()),
                        TokenIntegrityLevel,
                        (&mandatory as *const TOKEN_MANDATORY_LABEL).cast(),
                        std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32,
                    )
                }
                .map_err(|e| format!("设置中完整性级别失败：{e}"))?;

                let mut cmdline_w = base_cmdline_w.clone();
                let startup_info = STARTUPINFOW {
                    cb: std::mem::size_of::<STARTUPINFOW>() as u32,
                    ..Default::default()
                };
                let mut proc_info = PROCESS_INFORMATION::default();
                // SAFETY: All pointers and UTF-16 buffers remain live for `CreateProcessAsUserW`.
                let ok = unsafe {
                    create_proc_as_user(
                        HANDLE(safer_tok.as_raw_handle()),
                        exe_w.as_ptr(),
                        cmdline_w.as_mut_ptr(),
                        std::ptr::null(),
                        std::ptr::null(),
                        0,
                        CREATE_UNICODE_ENVIRONMENT.0,
                        env_block.as_ptr().cast(),
                        dir_w.as_ptr(),
                        &startup_info,
                        &mut proc_info,
                    )
                } != 0;
                if ok {
                    // SAFETY: Closing handles returned by successful `CreateProcessAsUserW`.
                    unsafe {
                        if !proc_info.hThread.is_invalid() {
                            let _ = CloseHandle(proc_info.hThread);
                        }
                        if !proc_info.hProcess.is_invalid() {
                            let _ = CloseHandle(proc_info.hProcess);
                        }
                    }
                    Ok(())
                } else {
                    // SAFETY: `GetLastError` reads thread-local error immediately after failure.
                    let code = unsafe { GetLastError().0 };
                    Err(format!("CreateProcessAsUserW 失败（错误码 {code}）"))
                }
            })();

            if safer_attempt.is_ok() {
                return Ok(DeElevationOutcome::RelaunchedUnelevated);
            }
            let safer_err = safer_attempt.unwrap_err();
            Err(format!(
                "桌面界面需以普通权限运行以避免拦截第三方截图与文件拖拽，但自动降权重启失败（Shell：{shell_err}；SAFER：{safer_err}）。请改用普通权限窗口启动，或显式设置 CST_ALLOW_ELEVATED_GUI=1 后重试。"
            ))
        })();

        // SAFETY: Modules loaded above are freed once before returning.
        unsafe {
            let _ = FreeLibrary(advapi32);
            if let Some(user32_mod) = user32 {
                let _ = FreeLibrary(user32_mod);
            }
        }
        result
    }

    #[cfg(not(windows))]
    {
        let _ = working_dir;
        Ok(DeElevationOutcome::AlreadyUnelevated)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChildDeElevationDecision {
    NotElevated,
    NoSplitTokenElevated,
    SpawnUnelevated,
}

#[allow(dead_code)]
fn decide_child_deelevation(
    split_full: bool,
    split_limited: bool,
    token_elevated: bool,
) -> ChildDeElevationDecision {
    if split_limited || (!split_full && !token_elevated) {
        return ChildDeElevationDecision::NotElevated;
    }
    if !split_full {
        return ChildDeElevationDecision::NoSplitTokenElevated;
    }
    ChildDeElevationDecision::SpawnUnelevated
}

/// Strategy used when spawning a de-elevated child process at Medium Integrity Level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnelevatedSpawnStrategy {
    /// Cloned Explorer's interactive Medium-IL token (`CreateProcessWithTokenW`).
    ExplorerShellToken,
    /// Created a UAC Limited User Account (`LUA_TOKEN`) restricted token pinned to Medium IL (`CreateProcessAsUserW`).
    LuaRestrictedMediumToken,
}

impl UnelevatedSpawnStrategy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExplorerShellToken => "unelevated_shell",
            Self::LuaRestrictedMediumToken => "unelevated_lua",
        }
    }
}

/// Handle to a child process launched at Medium Integrity Level from an elevated host.
pub struct UnelevatedChildProcess {
    pid: u32,
    strategy: UnelevatedSpawnStrategy,
    fallback_detail: Option<String>,
    #[cfg(windows)]
    process: std::os::windows::io::OwnedHandle,
    #[cfg(windows)]
    job: Option<std::os::windows::io::OwnedHandle>,
}

impl UnelevatedChildProcess {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn strategy(&self) -> UnelevatedSpawnStrategy {
        self.strategy
    }

    pub fn fallback_detail(&self) -> Option<&str> {
        self.fallback_detail.as_deref()
    }

    /// Returns `Some(exit_code)` once the process has exited, or `None` while still running.
    pub fn try_exit_code(&self) -> Option<u32> {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
            use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};

            let raw = HANDLE(self.process.as_raw_handle());
            // SAFETY: `self.process` owns a live process handle for wait/exit inspection.
            if unsafe { WaitForSingleObject(raw, 0) } != WAIT_OBJECT_0 {
                return None;
            }
            let mut code = 0u32;
            // SAFETY: The handle is valid and `code` is writable.
            let _ = unsafe { GetExitCodeProcess(raw, &mut code) };
            Some(code)
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    pub fn has_exited(&self) -> bool {
        self.try_exit_code().is_some()
    }

    /// Forcefully terminates the child process tree (via its Job Object if attached, then the root process).
    pub fn terminate(&self) {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows::Win32::Foundation::HANDLE;
            use windows::Win32::System::JobObjects::TerminateJobObject;
            use windows::Win32::System::Threading::TerminateProcess;

            if let Some(ref job) = self.job {
                // SAFETY: `job` owns a valid Job Object handle.
                let _ = unsafe { TerminateJobObject(HANDLE(job.as_raw_handle()), 1) };
            }
            // SAFETY: `self.process` owns a valid process handle.
            let _ = unsafe { TerminateProcess(HANDLE(self.process.as_raw_handle()), 1) };
        }
    }
}

/// Outcome of attempting to spawn a child process at Medium Integrity Level (unelevated).
pub enum UnelevatedChildOutcome {
    /// Current process is already unelevated; caller can launch directly.
    NotElevated,
    /// Current process is elevated without a UAC split token (e.g. WinPE or built-in Administrator).
    NoSplitTokenElevated,
    /// Successfully spawned a de-elevated child process at Medium Integrity Level.
    Spawned(UnelevatedChildProcess),
}

#[cfg(windows)]
fn quote_wide_cmdline_arg(value: &std::ffi::OsStr, out: &mut Vec<u16>) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    let units: Vec<u16> = value.encode_wide().collect();
    if units.contains(&0) {
        return Err("子进程参数包含非法空字符".to_owned());
    }
    out.push(b'"' as u16);
    let mut slashes = 0usize;
    for unit in units {
        if unit == b'\\' as u16 {
            slashes += 1;
            continue;
        }
        let repeat = if unit == b'"' as u16 {
            slashes * 2 + 1
        } else {
            slashes
        };
        out.extend(std::iter::repeat_n(b'\\' as u16, repeat));
        slashes = 0;
        out.push(unit);
    }
    out.extend(std::iter::repeat_n(b'\\' as u16, slashes * 2));
    out.push(b'"' as u16);
    Ok(())
}

#[cfg(windows)]
fn build_unicode_env_block(extra_override: Option<(&str, &str)>) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let mut env_pairs: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(k, _)| {
            extra_override
                .map(|(override_key, _)| !k.eq_ignore_ascii_case(override_key))
                .unwrap_or(true)
        })
        .collect();
    if let Some((k, v)) = extra_override {
        env_pairs.push((OsString::from(k), OsString::from(v)));
    }
    env_pairs.sort_by(|(a, _), (b, _)| {
        a.to_string_lossy()
            .to_ascii_uppercase()
            .cmp(&b.to_string_lossy().to_ascii_uppercase())
    });
    let mut env_block: Vec<u16> = Vec::with_capacity(4096);
    for (k, v) in env_pairs {
        env_block.extend(k.encode_wide());
        env_block.push(b'=' as u16);
        env_block.extend(v.encode_wide());
        env_block.push(0);
    }
    env_block.push(0);
    env_block
}

#[cfg(windows)]
fn set_token_medium_integrity_level(
    token: windows::Win32::Foundation::HANDLE,
) -> Result<(), String> {
    use windows::Win32::Security::{
        CreateWellKnownSid, GetLengthSid, PSID, SID_AND_ATTRIBUTES, SetTokenInformation,
        TOKEN_MANDATORY_LABEL, TokenIntegrityLevel, WinMediumLabelSid,
    };

    const SE_GROUP_INTEGRITY: u32 = 0x0000_0020;

    let mut sid_buf = [0u32; 17];
    let mut sid_size = std::mem::size_of_val(&sid_buf) as u32;
    let medium_sid = PSID(sid_buf.as_mut_ptr().cast());
    // SAFETY: `sid_buf` is aligned and large enough for a well-known integrity SID.
    unsafe { CreateWellKnownSid(WinMediumLabelSid, None, Some(medium_sid), &mut sid_size) }
        .map_err(|e| format!("构造中完整性 SID 失败：{e}"))?;
    // SAFETY: `medium_sid` was initialized by `CreateWellKnownSid`.
    let sid_bytes_len = unsafe { GetLengthSid(medium_sid) } as usize;
    let label_size = std::mem::size_of::<TOKEN_MANDATORY_LABEL>();
    let total_bytes = label_size + sid_bytes_len;
    let mut combined = vec![0u64; total_bytes.div_ceil(std::mem::size_of::<u64>())];
    let base_ptr = combined.as_mut_ptr().cast::<u8>();
    // SAFETY: `combined` is 8-byte aligned and sized for `TOKEN_MANDATORY_LABEL` + SID bytes.
    unsafe {
        let sid_dst = base_ptr.add(label_size);
        std::ptr::copy_nonoverlapping(medium_sid.0.cast::<u8>(), sid_dst, sid_bytes_len);
        let label_ptr = base_ptr.cast::<TOKEN_MANDATORY_LABEL>();
        *label_ptr = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: PSID(sid_dst.cast()),
                Attributes: SE_GROUP_INTEGRITY,
            },
        };
        SetTokenInformation(
            token,
            TokenIntegrityLevel,
            base_ptr.cast(),
            total_bytes as u32,
        )
    }
    .map_err(|e| format!("设置中完整性级别失败：{e}"))?;
    Ok(())
}

#[cfg(windows)]
fn set_token_owner_and_default_dacl_for_lua(
    token: windows::Win32::Foundation::HANDLE,
) -> Result<(), String> {
    use windows::Win32::Foundation::{GENERIC_ALL, GENERIC_EXECUTE, GENERIC_READ};
    use windows::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, AddAccessAllowedAce, CreateWellKnownSid,
        GetLengthSid, GetTokenInformation, InitializeAcl, IsValidSid, PSID, SetTokenInformation,
        TOKEN_DEFAULT_DACL, TOKEN_GROUPS, TOKEN_INFORMATION_CLASS, TOKEN_OWNER, TOKEN_USER,
        TokenDefaultDacl, TokenLogonSid, TokenOwner, TokenUser, WinLocalSystemSid,
    };

    fn query_token_buf(
        token: windows::Win32::Foundation::HANDLE,
        class: TOKEN_INFORMATION_CLASS,
        minimum: usize,
    ) -> Result<Vec<usize>, String> {
        let mut needed = 0u32;
        // SAFETY: Size probe on a live token handle.
        let _ = unsafe { GetTokenInformation(token, class, None, 0, &mut needed) };
        if needed == 0 {
            return Err("无法读取受限令牌属性长度".to_owned());
        }
        let capacity = needed;
        let mut buf = vec![0usize; (capacity as usize).div_ceil(size_of::<usize>())];
        // SAFETY: `buf` is aligned and has at least `needed` bytes.
        unsafe {
            GetTokenInformation(
                token,
                class,
                Some(buf.as_mut_ptr().cast()),
                needed,
                &mut needed,
            )
        }
        .map_err(|e| format!("读取受限令牌属性失败：{e}"))?;
        if (needed as usize) < minimum || needed > capacity {
            return Err("受限令牌属性长度无效".to_owned());
        }
        Ok(buf)
    }

    let user_buf = query_token_buf(token, TokenUser, size_of::<TOKEN_USER>())?;
    // SAFETY: `user_buf` was populated by `GetTokenInformation(TokenUser)`.
    let user_sid = unsafe { (*(user_buf.as_ptr().cast::<TOKEN_USER>())).User.Sid };
    // SAFETY: `user_sid` points inside `user_buf`.
    if user_sid.is_invalid() || !unsafe { IsValidSid(user_sid) }.as_bool() {
        return Err("TokenUser SID 无效".to_owned());
    }

    let owner = TOKEN_OWNER { Owner: user_sid };
    // SAFETY: `owner` and `user_buf` stay live across `SetTokenInformation(TokenOwner)`.
    unsafe {
        SetTokenInformation(
            token,
            TokenOwner,
            (&owner as *const TOKEN_OWNER).cast(),
            std::mem::size_of_val(&owner) as u32,
        )
    }
    .map_err(|e| format!("设置受限令牌所有者失败：{e}"))?;

    let mut sys_sid_buf = [0u32; 17];
    let mut sys_sid_len = std::mem::size_of_val(&sys_sid_buf) as u32;
    let sys_sid = PSID(sys_sid_buf.as_mut_ptr().cast());
    // SAFETY: Aligned buffer holds LocalSystem well-known SID.
    unsafe { CreateWellKnownSid(WinLocalSystemSid, None, Some(sys_sid), &mut sys_sid_len) }
        .map_err(|e| format!("构造 SYSTEM SID 失败：{e}"))?;

    let logon_buf = query_token_buf(token, TokenLogonSid, size_of::<TOKEN_GROUPS>()).ok();
    let logon_sid = logon_buf.as_ref().and_then(|buf| {
        // SAFETY: `buf` was populated by `GetTokenInformation(TokenLogonSid)`.
        let groups = unsafe { &*(buf.as_ptr().cast::<TOKEN_GROUPS>()) };
        if groups.GroupCount == 0 {
            return None;
        }
        let sid = groups.Groups[0].Sid;
        // SAFETY: `sid` points inside `buf`.
        if !sid.is_invalid() && unsafe { IsValidSid(sid) }.as_bool() {
            Some(sid)
        } else {
            None
        }
    });

    let ace_overhead = std::mem::size_of::<ACCESS_ALLOWED_ACE>() - std::mem::size_of::<u32>();
    // SAFETY: `user_sid` and `sys_sid` were validated above.
    let mut acl_bytes = std::mem::size_of::<ACL>()
        + ace_overhead
        + unsafe { GetLengthSid(user_sid) } as usize
        + ace_overhead
        + unsafe { GetLengthSid(sys_sid) } as usize;
    if let Some(lsid) = logon_sid {
        // SAFETY: `lsid` was validated by `IsValidSid`.
        acl_bytes += ace_overhead + unsafe { GetLengthSid(lsid) } as usize;
    }
    let acl_size = (acl_bytes + 3) & !3;
    let mut acl_storage = vec![0u32; acl_size / 4];
    let acl_ptr = acl_storage.as_mut_ptr().cast::<ACL>();

    // SAFETY: `acl_storage` is 4-byte aligned and sized to `acl_size` bytes.
    unsafe { InitializeAcl(acl_ptr, acl_size as u32, ACL_REVISION) }
        .map_err(|e| format!("初始化受限令牌默认 DACL 失败：{e}"))?;
    // SAFETY: `acl_ptr` has capacity for `user_sid` ACE.
    unsafe { AddAccessAllowedAce(acl_ptr, ACL_REVISION, GENERIC_ALL.0, user_sid) }
        .map_err(|e| format!("写入用户默认 DACL 失败：{e}"))?;
    // SAFETY: `acl_ptr` has capacity for `sys_sid` ACE.
    unsafe { AddAccessAllowedAce(acl_ptr, ACL_REVISION, GENERIC_ALL.0, sys_sid) }
        .map_err(|e| format!("写入 SYSTEM 默认 DACL 失败：{e}"))?;
    if let Some(lsid) = logon_sid {
        // SAFETY: `acl_ptr` has capacity for `lsid` ACE.
        unsafe {
            AddAccessAllowedAce(
                acl_ptr,
                ACL_REVISION,
                (GENERIC_READ | GENERIC_EXECUTE).0,
                lsid,
            )
        }
        .map_err(|e| format!("写入 LogonSID 默认 DACL 失败：{e}"))?;
    }

    let default_dacl = TOKEN_DEFAULT_DACL {
        DefaultDacl: acl_ptr,
    };
    // SAFETY: `default_dacl` and `acl_storage` stay live across `SetTokenInformation`.
    unsafe {
        SetTokenInformation(
            token,
            TokenDefaultDacl,
            (&default_dacl as *const TOKEN_DEFAULT_DACL).cast(),
            std::mem::size_of_val(&default_dacl) as u32,
        )
    }
    .map_err(|e| format!("设置受限令牌默认 DACL 失败：{e}"))?;
    Ok(())
}

/// Spawns `exe` with `args` at Medium Integrity Level (standard user privileges) when the current
/// process runs under a UAC elevated split token (`TokenElevationTypeFull`).
///
/// Strategy 1 clones Explorer's interactive unelevated shell token (`CreateProcessWithTokenW`);
/// Strategy 2 falls back to a UAC Limited User Account restricted token (`CreateRestrictedToken`
/// with `DISABLE_MAX_PRIVILEGE | LUA_TOKEN`, `TokenOwner`/`TokenDefaultDacl` rewrite, and
/// `WinMediumLabelSid`) launched via `CreateProcessAsUserW`. Dynamically loads `user32.dll` and
/// `advapi32.dll` from `System32` so `cst-server.exe` keeps a minimal PE static import table.
pub fn spawn_unelevated_child(
    exe: &Path,
    args: &[OsString],
    working_dir: &Path,
) -> Result<UnelevatedChildOutcome, String> {
    #[cfg(windows)]
    {
        use std::ffi::{OsStr, c_void};
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows::Win32::Foundation::{FreeLibrary, GetLastError, HANDLE, HWND};
        use windows::Win32::Security::{
            CreateRestrictedToken, CreateWellKnownSid, DISABLE_MAX_PRIVILEGE, DuplicateTokenEx,
            GetTokenInformation, LUA_TOKEN, PSID, SID_AND_ATTRIBUTES, SecurityImpersonation,
            TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE,
            TOKEN_ELEVATION, TOKEN_ELEVATION_TYPE, TOKEN_QUERY, TokenElevation, TokenElevationType,
            TokenElevationTypeFull, TokenElevationTypeLimited, TokenPrimary,
            WinBuiltinAdministratorsSid,
        };
        use windows::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        use windows::Win32::System::LibraryLoader::{
            GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
        };
        use windows::Win32::System::Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, GetCurrentProcess,
            OpenProcess, OpenProcessToken, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
            ResumeThread, STARTF_USESHOWWINDOW, STARTUPINFOW, TerminateProcess,
        };
        use windows::core::{PCSTR, PCWSTR};

        fn query_token_elevation(token: HANDLE) -> Result<(TOKEN_ELEVATION_TYPE, bool), String> {
            let mut elev_type = TOKEN_ELEVATION_TYPE::default();
            let mut ret_len = 0u32;
            // SAFETY: `token` is valid with `TOKEN_QUERY` and `elev_type` has exact size.
            unsafe {
                GetTokenInformation(
                    token,
                    TokenElevationType,
                    Some((&mut elev_type as *mut TOKEN_ELEVATION_TYPE).cast()),
                    std::mem::size_of::<TOKEN_ELEVATION_TYPE>() as u32,
                    &mut ret_len,
                )
            }
            .map_err(|e| format!("无法查询当前进程令牌提升类型：{e}"))?;

            let mut elev = TOKEN_ELEVATION::default();
            let mut elev_len = 0u32;
            // SAFETY: `token` is valid with `TOKEN_QUERY` and `elev` has exact size.
            unsafe {
                GetTokenInformation(
                    token,
                    TokenElevation,
                    Some((&mut elev as *mut TOKEN_ELEVATION).cast()),
                    std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                    &mut elev_len,
                )
            }
            .map_err(|e| format!("无法查询当前进程提权状态：{e}"))?;

            Ok((elev_type, elev.TokenIsElevated != 0))
        }

        fn attach_kill_on_close_job(proc_handle: HANDLE) -> Option<OwnedHandle> {
            // SAFETY: Anonymous job object creation with default security descriptor.
            let raw_job = unsafe { CreateJobObjectW(None, PCWSTR::null()) }.ok()?;
            if raw_job.is_invalid() {
                return None;
            }
            // SAFETY: `CreateJobObjectW` returned an owned job handle.
            let owned_job = unsafe { OwnedHandle::from_raw_handle(raw_job.0) };
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: `owned_job` is live and `info` has exact layout and size.
            unsafe {
                SetInformationJobObject(
                    HANDLE(owned_job.as_raw_handle()),
                    JobObjectExtendedLimitInformation,
                    (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            }
            .ok()?;
            // SAFETY: Both `owned_job` and `proc_handle` are live.
            unsafe { AssignProcessToJobObject(HANDLE(owned_job.as_raw_handle()), proc_handle) }
                .ok()?;
            Some(owned_job)
        }

        fn finalize_suspended_child(
            proc_info: PROCESS_INFORMATION,
            strategy: UnelevatedSpawnStrategy,
            fallback_detail: Option<String>,
        ) -> Result<UnelevatedChildProcess, String> {
            if proc_info.hProcess.is_invalid() || proc_info.hThread.is_invalid() {
                return Err("降权子进程未返回有效的进程或线程句柄".to_owned());
            }
            // SAFETY: Win32 process creation transferred ownership of both handles.
            let process = unsafe { OwnedHandle::from_raw_handle(proc_info.hProcess.0) };
            // SAFETY: Win32 process creation transferred ownership of the primary thread handle.
            let thread = unsafe { OwnedHandle::from_raw_handle(proc_info.hThread.0) };
            let proc_handle = HANDLE(process.as_raw_handle());
            let thread_handle = HANDLE(thread.as_raw_handle());

            let job = attach_kill_on_close_job(proc_handle);

            // SAFETY: `thread_handle` is a valid suspended primary thread handle.
            let prev_suspend = unsafe { ResumeThread(thread_handle) };
            if prev_suspend == u32::MAX {
                // SAFETY: `GetLastError` reads thread-local error immediately after failure.
                let code = unsafe { GetLastError().0 };
                // SAFETY: Terminating the suspended child we own on resume failure.
                let _ = unsafe { TerminateProcess(proc_handle, 1) };
                return Err(format!("恢复降权子进程主线程失败（错误码 {code}）"));
            }

            Ok(UnelevatedChildProcess {
                pid: proc_info.dwProcessId,
                strategy,
                fallback_detail,
                process,
                job,
            })
        }

        fn finalize_running_child(
            proc_info: PROCESS_INFORMATION,
            strategy: UnelevatedSpawnStrategy,
            fallback_detail: Option<String>,
        ) -> Result<UnelevatedChildProcess, String> {
            if proc_info.hProcess.is_invalid() {
                return Err("降权子进程未返回有效的进程句柄".to_owned());
            }
            // SAFETY: Win32 process creation transferred ownership of the process handle.
            let process = unsafe { OwnedHandle::from_raw_handle(proc_info.hProcess.0) };
            if !proc_info.hThread.is_invalid() {
                // SAFETY: Transferring ownership drops and closes the unneeded thread handle cleanly.
                let _thread = unsafe { OwnedHandle::from_raw_handle(proc_info.hThread.0) };
            }
            let job = attach_kill_on_close_job(HANDLE(process.as_raw_handle()));
            Ok(UnelevatedChildProcess {
                pid: proc_info.dwProcessId,
                strategy,
                fallback_detail,
                process,
                job,
            })
        }

        // 1. Inspect current token elevation and split-token state.
        let mut raw_self_token = HANDLE::default();
        // SAFETY: `GetCurrentProcess` returns a valid pseudo-handle and `raw_self_token` is writable.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_self_token) }
            .map_err(|e| format!("无法打开当前进程访问令牌：{e}"))?;
        // SAFETY: `OpenProcessToken` returned an owned token handle.
        let self_token = unsafe { OwnedHandle::from_raw_handle(raw_self_token.0) };
        let (elev_type, token_elevated) =
            query_token_elevation(HANDLE(self_token.as_raw_handle()))?;

        match decide_child_deelevation(
            elev_type == TokenElevationTypeFull,
            elev_type == TokenElevationTypeLimited,
            token_elevated,
        ) {
            ChildDeElevationDecision::NotElevated => {
                return Ok(UnelevatedChildOutcome::NotElevated);
            }
            ChildDeElevationDecision::NoSplitTokenElevated => {
                return Ok(UnelevatedChildOutcome::NoSplitTokenElevated);
            }
            ChildDeElevationDecision::SpawnUnelevated => {}
        }

        // 2. Prepare child executable path, command line, environment block, and working dir.
        let exe_units: Vec<u16> = exe.as_os_str().encode_wide().collect();
        if exe_units.contains(&0) {
            return Err("子进程可执行文件路径包含非法空字符".to_owned());
        }
        let mut exe_w = exe_units;
        exe_w.push(0);

        let dir_units: Vec<u16> = working_dir.as_os_str().encode_wide().collect();
        if dir_units.contains(&0) {
            return Err("子进程工作目录包含非法空字符".to_owned());
        }
        let mut dir_w = dir_units;
        dir_w.push(0);

        let mut base_cmdline_w = Vec::new();
        quote_wide_cmdline_arg(exe.as_os_str(), &mut base_cmdline_w)?;
        for arg in args {
            base_cmdline_w.push(b' ' as u16);
            quote_wide_cmdline_arg(arg.as_os_str(), &mut base_cmdline_w)?;
        }
        base_cmdline_w.push(0);

        let env_block = build_unicode_env_block(None);

        // 3. Dynamically load System32 DLLs (`advapi32.dll` required; `user32.dll` optional for Strategy 1).
        let advapi32_w: Vec<u16> = OsStr::new("advapi32.dll")
            .encode_wide()
            .chain([0])
            .collect();
        // SAFETY: `advapi32.dll` is a NUL-terminated System32 module name.
        let advapi32 = unsafe {
            LoadLibraryExW(
                PCWSTR(advapi32_w.as_ptr()),
                None,
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
        .map_err(|e| format!("无法加载系统库 advapi32.dll（{e}）"))?;

        let user32_w: Vec<u16> = OsStr::new("user32.dll").encode_wide().chain([0]).collect();
        // SAFETY: `user32.dll` is a NUL-terminated System32 module name.
        let user32 = unsafe {
            LoadLibraryExW(
                PCWSTR(user32_w.as_ptr()),
                None,
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
        .ok();

        type GetShellWindowFn = unsafe extern "system" fn() -> HWND;
        type GetWindowThreadProcessIdFn = unsafe extern "system" fn(HWND, *mut u32) -> u32;
        type CreateProcessWithTokenWFn = unsafe extern "system" fn(
            HANDLE,
            u32,
            *const u16,
            *mut u16,
            u32,
            *const c_void,
            *const u16,
            *const STARTUPINFOW,
            *mut PROCESS_INFORMATION,
        ) -> i32;
        type CreateProcessAsUserWFn = unsafe extern "system" fn(
            HANDLE,
            *const u16,
            *mut u16,
            *const c_void,
            *const c_void,
            i32,
            u32,
            *const c_void,
            *const u16,
            *const STARTUPINFOW,
            *mut PROCESS_INFORMATION,
        ) -> i32;

        // Strategy 1: UAC LUA restricted token (`DISABLE_MAX_PRIVILEGE | LUA_TOKEN`) +
        // `TokenOwner`/`TokenDefaultDacl` rewrite + Medium IL + `CreateProcessAsUserW`.
        // Directly handled by the kernel without relying on Explorer or the `seclogon` service,
        // and supports `CREATE_SUSPENDED` + `KILL_ON_JOB_CLOSE` Job Object attachment.
        let user_creation_flags =
            CREATE_UNICODE_ENVIRONMENT.0 | CREATE_NO_WINDOW.0 | CREATE_SUSPENDED.0;
        let token_creation_flags = CREATE_UNICODE_ENVIRONMENT.0;

        let result = (|| -> Result<UnelevatedChildOutcome, String> {
            let lua_attempt = (|| -> Result<UnelevatedChildProcess, String> {
                // SAFETY: `advapi32` is live and symbol name is NUL-terminated ASCII.
                let Some(create_as_user_raw) = (unsafe {
                    GetProcAddress(advapi32, PCSTR(c"CreateProcessAsUserW".as_ptr().cast()))
                }) else {
                    return Err("系统缺少 CreateProcessAsUserW API".to_owned());
                };
                // SAFETY: Signature matches `CreateProcessAsUserW` ABI.
                let create_proc_as_user: CreateProcessAsUserWFn =
                    unsafe { std::mem::transmute(create_as_user_raw) };

                let mut raw_dup_self = HANDLE::default();
                let self_rights = TOKEN_QUERY
                    | TOKEN_DUPLICATE
                    | TOKEN_ASSIGN_PRIMARY
                    | TOKEN_ADJUST_DEFAULT
                    | TOKEN_ADJUST_SESSIONID;
                // SAFETY: Opening current process token with rights needed by `CreateRestrictedToken`.
                unsafe { OpenProcessToken(GetCurrentProcess(), self_rights, &mut raw_dup_self) }
                    .map_err(|e| format!("无法打开当前进程主令牌：{e}"))?;
                // SAFETY: `OpenProcessToken` transferred ownership of a valid token handle.
                let dup_self_tok = unsafe { OwnedHandle::from_raw_handle(raw_dup_self.0) };

                let mut admin_sid_buf = [0u32; 17];
                let mut admin_sid_len = std::mem::size_of_val(&admin_sid_buf) as u32;
                let admin_sid = PSID(admin_sid_buf.as_mut_ptr().cast());
                // SAFETY: Aligned buffer holds `BUILTIN\Administrators` well-known SID.
                unsafe {
                    CreateWellKnownSid(
                        WinBuiltinAdministratorsSid,
                        None,
                        Some(admin_sid),
                        &mut admin_sid_len,
                    )
                }
                .map_err(|e| format!("构造管理员组 SID 失败：{e}"))?;

                let disable_sids = [SID_AND_ATTRIBUTES {
                    Sid: admin_sid,
                    Attributes: 0,
                }];
                let mut restricted_raw = HANDLE::default();
                // SAFETY: `dup_self_tok` and `admin_sid_buf` stay live across `CreateRestrictedToken`.
                unsafe {
                    CreateRestrictedToken(
                        HANDLE(dup_self_tok.as_raw_handle()),
                        DISABLE_MAX_PRIVILEGE | LUA_TOKEN,
                        Some(&disable_sids),
                        None,
                        None,
                        &mut restricted_raw,
                    )
                }
                .map_err(|e| format!("CreateRestrictedToken(LUA_TOKEN) 失败：{e}"))?;
                // SAFETY: `CreateRestrictedToken` returned an owned primary token handle.
                let restricted_tok = unsafe { OwnedHandle::from_raw_handle(restricted_raw.0) };
                let restricted_handle = HANDLE(restricted_tok.as_raw_handle());

                set_token_owner_and_default_dacl_for_lua(restricted_handle)?;
                set_token_medium_integrity_level(restricted_handle)?;

                let mut cmdline_w = base_cmdline_w.clone();
                let startup_info = STARTUPINFOW {
                    cb: std::mem::size_of::<STARTUPINFOW>() as u32,
                    dwFlags: STARTF_USESHOWWINDOW,
                    wShowWindow: 0, // SW_HIDE
                    ..Default::default()
                };
                let mut proc_info = PROCESS_INFORMATION::default();
                let ok = with_spawn_inheritance_lock(|| {
                    // SAFETY: All pointers and UTF-16 buffers stay live through `CreateProcessAsUserW`.
                    let rc = unsafe {
                        create_proc_as_user(
                            restricted_handle,
                            exe_w.as_ptr(),
                            cmdline_w.as_mut_ptr(),
                            std::ptr::null(),
                            std::ptr::null(),
                            0,
                            user_creation_flags,
                            env_block.as_ptr().cast(),
                            dir_w.as_ptr(),
                            &startup_info,
                            &mut proc_info,
                        )
                    };
                    rc != 0
                });
                if !ok {
                    // SAFETY: `GetLastError` reads thread-local error immediately after failure.
                    let code = unsafe { GetLastError().0 };
                    return Err(format!("CreateProcessAsUserW 失败（错误码 {code}）"));
                }
                finalize_suspended_child(
                    proc_info,
                    UnelevatedSpawnStrategy::LuaRestrictedMediumToken,
                    None,
                )
            })();

            if let Ok(child) = lua_attempt {
                return Ok(UnelevatedChildOutcome::Spawned(child));
            }
            let lua_err = lua_attempt.err().unwrap_or_default();

            // Strategy 2: Explorer shell unelevated token (`CreateProcessWithTokenW`).
            let shell_attempt = (|| -> Result<UnelevatedChildProcess, String> {
                let user32_mod = user32.ok_or_else(|| "无法加载 user32.dll".to_owned())?;
                // SAFETY: Both modules are live and symbol names are NUL-terminated ASCII.
                let (Some(get_shell_raw), Some(get_tid_raw), Some(create_proc_raw)) = (unsafe {
                    (
                        GetProcAddress(user32_mod, PCSTR(c"GetShellWindow".as_ptr().cast())),
                        GetProcAddress(
                            user32_mod,
                            PCSTR(c"GetWindowThreadProcessId".as_ptr().cast()),
                        ),
                        GetProcAddress(advapi32, PCSTR(c"CreateProcessWithTokenW".as_ptr().cast())),
                    )
                }) else {
                    return Err("缺少 Shell 降权入口".to_owned());
                };
                // SAFETY: Signatures match Win32 ABIs.
                let get_shell_window: GetShellWindowFn =
                    unsafe { std::mem::transmute(get_shell_raw) };
                // SAFETY: Signature matches Win32 `GetWindowThreadProcessId`.
                let get_window_tid: GetWindowThreadProcessIdFn =
                    unsafe { std::mem::transmute(get_tid_raw) };
                // SAFETY: Signature matches Win32 `CreateProcessWithTokenW`.
                let create_proc_with_token: CreateProcessWithTokenWFn =
                    unsafe { std::mem::transmute(create_proc_raw) };

                // SAFETY: Querying desktop shell window has no preconditions.
                let shell_hwnd = unsafe { get_shell_window() };
                if shell_hwnd.is_invalid() {
                    return Err("未检测到桌面外壳进程 Explorer".to_owned());
                }
                let mut shell_pid = 0u32;
                // SAFETY: `shell_hwnd` is valid and `shell_pid` is writable.
                let _ = unsafe { get_window_tid(shell_hwnd, &mut shell_pid) };
                if shell_pid == 0 {
                    return Err("无法解析 Explorer 进程号".to_owned());
                }
                // SAFETY: Opening Explorer with minimal query access.
                let shell_proc_raw =
                    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, shell_pid) }
                        .map_err(|e| format!("无法打开 Explorer 进程：{e}"))?;
                // SAFETY: `OpenProcess` transferred ownership of a valid handle.
                let shell_proc = unsafe { OwnedHandle::from_raw_handle(shell_proc_raw.0) };

                let mut shell_tok_raw = HANDLE::default();
                // SAFETY: `shell_proc` is live and `shell_tok_raw` is writable.
                unsafe {
                    OpenProcessToken(
                        HANDLE(shell_proc.as_raw_handle()),
                        TOKEN_DUPLICATE | TOKEN_QUERY,
                        &mut shell_tok_raw,
                    )
                }
                .map_err(|e| format!("无法打开 Explorer 令牌：{e}"))?;
                // SAFETY: `OpenProcessToken` transferred ownership of a valid token handle.
                let shell_tok = unsafe { OwnedHandle::from_raw_handle(shell_tok_raw.0) };

                let (shell_elev_type, shell_elevated) =
                    query_token_elevation(HANDLE(shell_tok.as_raw_handle()))?;
                if shell_elev_type == TokenElevationTypeFull || shell_elevated {
                    return Err("Explorer 当前也处于管理员提权状态".to_owned());
                }

                let mut primary_raw = HANDLE::default();
                let desired = TOKEN_ASSIGN_PRIMARY
                    | TOKEN_DUPLICATE
                    | TOKEN_QUERY
                    | TOKEN_ADJUST_DEFAULT
                    | TOKEN_ADJUST_SESSIONID;
                // SAFETY: `shell_tok` is live with `TOKEN_DUPLICATE` and `primary_raw` is writable.
                unsafe {
                    DuplicateTokenEx(
                        HANDLE(shell_tok.as_raw_handle()),
                        desired,
                        None,
                        SecurityImpersonation,
                        TokenPrimary,
                        &mut primary_raw,
                    )
                }
                .map_err(|e| format!("复制 Explorer 主令牌失败：{e}"))?;
                // SAFETY: `DuplicateTokenEx` returned an owned primary token.
                let primary_tok = unsafe { OwnedHandle::from_raw_handle(primary_raw.0) };

                let mut cmdline_w = base_cmdline_w.clone();
                let startup_info = STARTUPINFOW {
                    cb: std::mem::size_of::<STARTUPINFOW>() as u32,
                    dwFlags: STARTF_USESHOWWINDOW,
                    wShowWindow: 0, // SW_HIDE
                    ..Default::default()
                };
                let mut proc_info = PROCESS_INFORMATION::default();
                let ok = with_spawn_inheritance_lock(|| {
                    // SAFETY: All wide buffers remain live through the call; `cmdline_w` is mutable.
                    let rc = unsafe {
                        create_proc_with_token(
                            HANDLE(primary_tok.as_raw_handle()),
                            0,
                            exe_w.as_ptr(),
                            cmdline_w.as_mut_ptr(),
                            token_creation_flags,
                            env_block.as_ptr().cast(),
                            dir_w.as_ptr(),
                            &startup_info,
                            &mut proc_info,
                        )
                    };
                    rc != 0
                });
                if !ok {
                    // SAFETY: `GetLastError` reads thread-local error immediately after failure.
                    let code = unsafe { GetLastError().0 };
                    return Err(format!("CreateProcessWithTokenW 失败（错误码 {code}）"));
                }
                finalize_running_child(
                    proc_info,
                    UnelevatedSpawnStrategy::ExplorerShellToken,
                    Some(lua_err.clone()),
                )
            })();

            if let Ok(child) = shell_attempt {
                return Ok(UnelevatedChildOutcome::Spawned(child));
            }
            let shell_err = shell_attempt.err().unwrap_or_default();
            Err(format!("LUA：{lua_err}；Shell：{shell_err}"))
        })();

        // SAFETY: Modules loaded above are freed once before returning.
        unsafe {
            let _ = FreeLibrary(advapi32);
            if let Some(user32_mod) = user32 {
                let _ = FreeLibrary(user32_mod);
            }
        }
        result
    }

    #[cfg(not(windows))]
    {
        let _ = (exe, args, working_dir);
        Ok(UnelevatedChildOutcome::NotElevated)
    }
}

/// Checks whether the current process token is a member of the local Administrators group (UAC elevated).
pub fn is_elevated() -> Result<bool, String> {
    #[cfg(windows)]
    {
        use windows::Win32::Security::{
            CheckTokenMembership, CreateWellKnownSid, PSID, WinBuiltinAdministratorsSid,
        };
        use windows::core::BOOL;
        let mut buffer = [0u32; 17];
        let mut size = std::mem::size_of_val(&buffer) as u32;
        let sid = PSID(buffer.as_mut_ptr().cast());
        let mut member = BOOL::default();
        // SAFETY: The aligned buffer has room for the SID; `size` and `member` are writable.
        // CheckTokenMembership uses the SID only after successful initialization.
        unsafe {
            CreateWellKnownSid(WinBuiltinAdministratorsSid, None, Some(sid), &mut size)
                .map_err(|e| format!("CreateWellKnownSid failed: {e}"))?;
            CheckTokenMembership(None, sid, &mut member)
                .map_err(|e| format!("CheckTokenMembership failed: {e}"))?;
        }
        Ok(member.as_bool())
    }
    #[cfg(not(windows))]
    {
        Ok(false)
    }
}

/// Best-effort liveness probe for a legacy PID-only lock owner.
pub fn is_process_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::{
            Foundation::{CloseHandle, WAIT_OBJECT_0},
            System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
        };
        // SAFETY: OpenProcess takes the access flags and PID by value.
        match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
            Ok(handle) => {
                // The process handle is signalled on exit, including exit code 259 (STILL_ACTIVE).
                // SAFETY: The live handle was opened with synchronize access.
                let alive = unsafe { WaitForSingleObject(handle, 0) } != WAIT_OBJECT_0;
                // SAFETY: This is the only close of the handle returned by OpenProcess.
                unsafe {
                    let _ = CloseHandle(handle);
                }
                alive
            }
            Err(error) => error.code().0 as u32 != 0x8007_0057,
        }
    }
    #[cfg(unix)]
    {
        if pid == 0 || pid > i32::MAX as u32 {
            return false;
        }
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // SAFETY: `pid` fits in a positive pid_t and signal 0 only probes the process.
        let rc = unsafe { kill(pid as i32, 0) };
        if rc != 0 {
            return std::io::Error::last_os_error().raw_os_error() != Some(3);
        }
        #[cfg(target_os = "linux")]
        if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat"))
            && let Some(rparen) = stat.rfind(')')
            && stat[rparen + 1..].trim_start().starts_with('Z')
        {
            return false;
        }
        true
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        true
    }
}

/// Serialize Windows process creation with code that briefly marks handles inheritable.
/// Hold this only through process creation and removal of inheritable parent handles.
pub fn with_spawn_inheritance_lock<T>(spawn: impl FnOnce() -> T) -> T {
    #[cfg(windows)]
    let _guard = {
        static SPAWN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        SPAWN_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    };
    spawn()
}

/// Spawns a detached helper process in its own process group with null stdio handles and no console window.
pub fn launch_detached(exe: &Path, args: &[OsString], cwd: &Path) -> Result<u32, String> {
    let mut command = std::process::Command::new(exe);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    let _error_mode = {
        use std::os::windows::process::CommandExt;
        use windows::Win32::System::Diagnostics::Debug::{
            GetThreadErrorMode, SEM_FAILCRITICALERRORS, SetThreadErrorMode, THREAD_ERROR_MODE,
        };

        struct RestoreErrorMode(THREAD_ERROR_MODE);
        impl Drop for RestoreErrorMode {
            fn drop(&mut self) {
                // SAFETY: The saved mode came from this thread; no output pointer is requested.
                let _ = unsafe { SetThreadErrorMode(self.0, None) };
            }
        }

        // CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP
        command.creation_flags(0x0800_0200);
        // Invalid images can otherwise block CreateProcess on a Windows error dialog.
        // Restrict the change to the calling thread and restore its mode after spawning.
        // SAFETY: GetThreadErrorMode reads the calling thread's mode with no arguments.
        let old = THREAD_ERROR_MODE(unsafe { GetThreadErrorMode() });
        // SAFETY: The mode adds a supported flag and requests no output pointer.
        unsafe { SetThreadErrorMode(old | SEM_FAILCRITICALERRORS, None) }
            .map_err(|_| "无法设置升级辅助进程的启动错误模式。".to_owned())?;
        RestoreErrorMode(old)
    };
    with_spawn_inheritance_lock(|| command.spawn())
        .map(|child| child.id())
        .map_err(|_| "升级辅助进程无法启动。".into())
}

/// Attaches a `windows_subsystem = "windows"` executable to its parent process's existing console
/// only when neither `stdout` nor `stderr` is already connected to a valid handle (such as a pipe,
/// file, `NUL` device, or inherited console).
///
/// Never calls `AllocConsole()`, so headless or GUI launches never open a console window.
pub fn attach_parent_console_if_stdio_missing() -> bool {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Foundation::{
            GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
        };
        use windows::Win32::Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE,
            FILE_TYPE_UNKNOWN, GetFileType, OPEN_EXISTING,
        };
        use windows::Win32::System::Console::{
            ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_HANDLE,
            STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
        };
        use windows::core::PCWSTR;

        fn has_valid_std_handle(id: STD_HANDLE) -> bool {
            // SAFETY: The caller supplies one of the three standard handle constants.
            let Ok(handle) = (unsafe { GetStdHandle(id) }) else {
                return false;
            };
            if handle.is_invalid() || handle == HANDLE::default() || handle == INVALID_HANDLE_VALUE
            {
                return false;
            }
            // SAFETY: The borrowed standard handle is passed by value; GetFileType reports failure.
            unsafe { GetFileType(handle) != FILE_TYPE_UNKNOWN }
        }

        // Preserve any redirected pipe/file/NUL/console standard handles.
        if has_valid_std_handle(STD_OUTPUT_HANDLE) || has_valid_std_handle(STD_ERROR_HANDLE) {
            return false;
        }

        // SAFETY: ATTACH_PARENT_PROCESS is the documented sentinel PID; there are no pointers.
        if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_err() {
            return false;
        }

        // Under Windows Terminal (ConPTY), `AttachConsole` may leave GUI-subsystem PEB std handles
        // unset; bind `CONOUT$` / `CONIN$` only for handles that remain invalid.
        if !has_valid_std_handle(STD_OUTPUT_HANDLE) || !has_valid_std_handle(STD_ERROR_HANDLE) {
            let conout: Vec<u16> = OsStr::new("CONOUT$").encode_wide().chain([0]).collect();
            // SAFETY: `conout` is NUL-terminated and live; optional pointers are null.
            if let Ok(handle) = unsafe {
                CreateFileW(
                    PCWSTR(conout.as_ptr()),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            } && !handle.is_invalid()
                && handle != INVALID_HANDLE_VALUE
            {
                if !has_valid_std_handle(STD_OUTPUT_HANDLE) {
                    // SAFETY: The console output handle remains open for the process to use.
                    let _ = unsafe { SetStdHandle(STD_OUTPUT_HANDLE, handle) };
                }
                if !has_valid_std_handle(STD_ERROR_HANDLE) {
                    // SAFETY: The same live console output handle can also be used for stderr.
                    let _ = unsafe { SetStdHandle(STD_ERROR_HANDLE, handle) };
                }
            }
        }
        if !has_valid_std_handle(STD_INPUT_HANDLE) {
            let conin: Vec<u16> = OsStr::new("CONIN$").encode_wide().chain([0]).collect();
            // SAFETY: `conin` is NUL-terminated and live; optional pointers are null.
            if let Ok(handle) = unsafe {
                CreateFileW(
                    PCWSTR(conin.as_ptr()),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            } && !handle.is_invalid()
                && handle != INVALID_HANDLE_VALUE
            {
                // SAFETY: The console input handle remains open for the process to use.
                let _ = unsafe { SetStdHandle(STD_INPUT_HANDLE, handle) };
            }
        }

        true
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Queries the Win32 executable image path of `pid` (`None` if the process has exited).
pub fn query_process_image_path(pid: u32) -> Result<Option<PathBuf>, String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows::Win32::{
            Foundation::HANDLE,
            System::Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
        };
        use windows::core::PWSTR;

        if pid == 0 {
            return Err("进程标识无效。".into());
        }
        // SAFETY: OpenProcess takes the access flags and PID by value.
        let handle = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
            // SAFETY: OpenProcess transferred ownership of a valid handle.
            Ok(handle) => unsafe { OwnedHandle::from_raw_handle(handle.0) },
            Err(error) if error.code().0 as u32 == 0x8007_0057 => return Ok(None),
            Err(_) => return Err("进程路径无法核验。".into()),
        };
        let raw_handle = HANDLE(handle.as_raw_handle());
        if process_handle_has_exited(raw_handle) {
            return Ok(None);
        }
        let mut buffer = vec![0u16; 32768];
        let mut len = buffer.len() as u32;
        // SAFETY: The process handle is live, and `len` bounds the writable UTF-16 buffer.
        if unsafe {
            QueryFullProcessImageNameW(
                raw_handle,
                PROCESS_NAME_WIN32,
                PWSTR(buffer.as_mut_ptr()),
                &mut len,
            )
        }
        .is_err()
        {
            if process_handle_has_exited(raw_handle) {
                return Ok(None);
            }
            return Err("进程可执行文件路径无法读取。".into());
        }
        Ok(Some(PathBuf::from(OsString::from_wide(
            &buffer[..len as usize],
        ))))
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        Err("进程路径核验仅支持 Windows。".into())
    }
}

/// Resolves the trusted Windows directory (e.g. `C:\Windows`) via `GetWindowsDirectoryW`,
/// ignoring untrusted runtime `SystemRoot` / `WINDIR` environment variables.
pub fn windows_directory() -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        use windows::Win32::System::SystemInformation::GetWindowsDirectoryW;

        let mut buffer = vec![0u16; 4096];
        // SAFETY: The wrapper receives a writable UTF-16 slice and passes its length to Win32.
        let len = unsafe { GetWindowsDirectoryW(Some(&mut buffer)) } as usize;
        if len == 0 || len >= buffer.len() {
            return Err("无法读取系统 Windows 目录。".into());
        }
        Ok(PathBuf::from(OsString::from_wide(&buffer[..len])))
    }
    #[cfg(not(windows))]
    {
        Err("系统目录解析仅支持 Windows。".into())
    }
}

/// Resolves the trusted System32 directory (e.g. `C:\Windows\System32`) via `GetSystemDirectoryW`,
/// ignoring untrusted runtime `SystemRoot` / `PATH` environment variables.
pub fn system_directory() -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        use windows::Win32::System::SystemInformation::GetSystemDirectoryW;

        let mut buffer = vec![0u16; 4096];
        // SAFETY: The wrapper receives a writable UTF-16 slice and passes its length to Win32.
        let len = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
        if len == 0 || len >= buffer.len() {
            return Err("无法读取系统 System32 目录。".into());
        }
        Ok(PathBuf::from(OsString::from_wide(&buffer[..len])))
    }
    #[cfg(not(windows))]
    {
        Err("系统目录解析仅支持 Windows。".into())
    }
}

/// Queries `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\<exe_name>` for a machine-installed executable.
pub fn query_machine_app_path(exe_name: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
        use windows::core::PCWSTR;

        if exe_name.is_empty() || exe_name.contains(['\\', '/', '\0']) {
            return None;
        }
        let subkey = format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{exe_name}");
        let subkey_wide: Vec<u16> = std::ffi::OsStr::new(&subkey)
            .encode_wide()
            .chain([0])
            .collect();
        let mut buffer = vec![0u16; 4096];
        let mut byte_len = (buffer.len() * std::mem::size_of::<u16>()) as u32;
        // SAFETY: The subkey is NUL-terminated, and `byte_len` bounds the writable output buffer.
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(subkey_wide.as_ptr()),
                PCWSTR::null(),
                RRF_RT_REG_SZ,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut byte_len),
            )
        };
        if status.is_err() || byte_len < 2 {
            return None;
        }
        let u16_len = (byte_len as usize) / 2;
        let trimmed = buffer[..u16_len]
            .iter()
            .position(|&c| c == 0)
            .map_or(&buffer[..u16_len], |nul| &buffer[..nul]);
        let raw = OsString::from_wide(trimmed);
        let cleaned = raw.to_string_lossy();
        let cleaned = cleaned.trim().trim_matches('"');
        if cleaned.is_empty() {
            None
        } else {
            Some(PathBuf::from(cleaned))
        }
    }
    #[cfg(not(windows))]
    {
        let _ = exe_name;
        None
    }
}

/// Token security metadata for a running process (`session_id`, `logon_id`, user SID bytes, and elevation state).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessTokenInfo {
    pub session_id: u32,
    pub logon_id: u64,
    pub user_sid: Vec<u8>,
    pub elevated: bool,
}

impl ProcessTokenInfo {
    /// Returns true if `other` belongs to the exact same OS user SID, Terminal Services session,
    /// and (when sharing the same elevation split-token tier) the same `AuthenticationId` logon session.
    pub fn same_user_and_session(&self, other: &Self) -> bool {
        self.session_id == other.session_id
            && self.user_sid == other.user_sid
            && (self.elevated != other.elevated || self.logon_id == other.logon_id)
    }
}

/// Queries the access token of `pid` (`None` if `pid` has exited).
pub fn query_process_token_info(pid: u32) -> Result<Option<ProcessTokenInfo>, String> {
    #[cfg(windows)]
    {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows::Win32::{
            Foundation::HANDLE,
            Security::{
                GetLengthSid, GetTokenInformation, IsValidSid, TOKEN_ELEVATION, TOKEN_QUERY,
                TOKEN_STATISTICS, TOKEN_USER, TokenElevation, TokenSessionId, TokenStatistics,
                TokenUser,
            },
            System::Threading::{OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION},
        };

        if pid == 0 {
            return Err("进程标识无效。".into());
        }
        // SAFETY: OpenProcess takes the access flags and PID by value.
        let proc_handle =
            match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
                // SAFETY: OpenProcess transferred ownership of a valid handle.
                Ok(h) => unsafe { OwnedHandle::from_raw_handle(h.0) },
                Err(error) if error.code().0 as u32 == 0x8007_0057 => return Ok(None),
                Err(_) => return Err("无法打开目标进程句柄核验权限。".into()),
            };
        let raw_proc_handle = HANDLE(proc_handle.as_raw_handle());
        if process_handle_has_exited(raw_proc_handle) {
            return Ok(None);
        }
        let mut raw_token = HANDLE::default();
        // SAFETY: The process handle is live and `raw_token` is a writable output.
        if unsafe { OpenProcessToken(raw_proc_handle, TOKEN_QUERY, &mut raw_token) }.is_err() {
            if process_handle_has_exited(raw_proc_handle) {
                return Ok(None);
            }
            return Err("无法读取目标进程访问令牌。".to_owned());
        }
        // SAFETY: OpenProcessToken returned an owned, valid token handle.
        let token = unsafe { OwnedHandle::from_raw_handle(raw_token.0) };
        let token_handle = HANDLE(token.as_raw_handle());

        let mut session_id = 0u32;
        let mut ret_len = 0u32;
        // SAFETY: The token is live, and `session_id` and `ret_len` are writable DWORDs.
        unsafe {
            GetTokenInformation(
                token_handle,
                TokenSessionId,
                Some((&mut session_id as *mut u32).cast()),
                std::mem::size_of::<u32>() as u32,
                &mut ret_len,
            )
        }
        .map_err(|_| "无法读取进程登录会话标识。".to_owned())?;

        let mut stats = TOKEN_STATISTICS::default();
        let mut stats_len = 0u32;
        // SAFETY: The token is live and the writable output has the exact TOKEN_STATISTICS size.
        unsafe {
            GetTokenInformation(
                token_handle,
                TokenStatistics,
                Some((&mut stats as *mut TOKEN_STATISTICS).cast()),
                std::mem::size_of::<TOKEN_STATISTICS>() as u32,
                &mut stats_len,
            )
        }
        .map_err(|_| "无法读取进程登录凭据会话统计。".to_owned())?;
        let logon_id = (u64::from(stats.AuthenticationId.HighPart as u32) << 32)
            | u64::from(stats.AuthenticationId.LowPart);

        let mut elevation = TOKEN_ELEVATION::default();
        let mut elev_len = 0u32;
        // SAFETY: The token is live and the writable output has the exact TOKEN_ELEVATION size.
        unsafe {
            GetTokenInformation(
                token_handle,
                TokenElevation,
                Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut elev_len,
            )
        }
        .map_err(|_| "无法读取进程令牌提权状态。".to_owned())?;

        let mut user_len = 0u32;
        // SAFETY: The live token supports a size query with a null data buffer and writable length.
        let _ = unsafe { GetTokenInformation(token_handle, TokenUser, None, 0, &mut user_len) };
        let min_user_len = std::mem::size_of::<TOKEN_USER>();
        if (user_len as usize) < min_user_len || user_len > 4096 {
            return Err("无法读取进程用户安全标识符长度。".into());
        }
        let mut user_buf = vec![0u64; (user_len as usize).div_ceil(std::mem::size_of::<u64>())];
        let mut returned_len = 0u32;
        // SAFETY: The live token writes into an aligned buffer of at least `user_len` bytes.
        unsafe {
            GetTokenInformation(
                token_handle,
                TokenUser,
                Some(user_buf.as_mut_ptr().cast()),
                user_len,
                &mut returned_len,
            )
        }
        .map_err(|_| "无法读取进程用户安全标识符。".to_owned())?;
        if (returned_len as usize) < min_user_len {
            return Err("目标进程用户安全标识符数据不完整。".into());
        }

        // SAFETY: `user_buf` is 8-byte aligned (satisfying `TOKEN_USER`) and at least `size_of::<TOKEN_USER>()` bytes were written.
        let token_user: &TOKEN_USER = unsafe { &*(user_buf.as_ptr().cast::<TOKEN_USER>()) };
        let sid = token_user.User.Sid;
        // SAFETY: Win32 populated the SID in `user_buf`, which stays alive here.
        if sid.is_invalid() || !unsafe { IsValidSid(sid) }.as_bool() {
            return Err("目标进程用户安全标识符无效。".into());
        }
        // SAFETY: IsValidSid accepted the SID, which still points into `user_buf`.
        let sid_len = unsafe { GetLengthSid(sid) } as usize;
        // SAFETY: The valid SID spans `sid_len` initialized bytes and is copied before `user_buf` drops.
        let sid_bytes = unsafe { std::slice::from_raw_parts(sid.0.cast::<u8>(), sid_len) }.to_vec();

        Ok(Some(ProcessTokenInfo {
            session_id,
            logon_id,
            user_sid: sid_bytes,
            elevated: elevation.TokenIsElevated != 0,
        }))
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        Ok(Some(ProcessTokenInfo {
            session_id: 0,
            logon_id: 0,
            user_sid: Vec::new(),
            elevated: false,
        }))
    }
}

/// Queries the access token of the current process.
pub fn current_process_token_info() -> Result<ProcessTokenInfo, String> {
    query_process_token_info(std::process::id())?.ok_or_else(|| "当前进程访问令牌无法读取。".into())
}

/// Returns `true` when the current process runs under a UAC split-token administrator account
/// (`TokenElevationTypeLimited`), meaning `ShellExecuteExW("runas")` on `cst-server.exe` elevates
/// under the exact same user SID while keeping the GUI window at Medium Integrity Level (avoiding UIPI).
pub fn can_elevate_same_user() -> Result<bool, String> {
    #[cfg(windows)]
    return Ok(current_elevation_type()? == windows::Win32::Security::TokenElevationTypeLimited);
    #[cfg(not(windows))]
    Ok(false)
}

/// True only for the elevated half of a split administrator token.
#[cfg(windows)]
pub fn has_full_uac_token() -> Result<bool, String> {
    Ok(current_elevation_type()? == windows::Win32::Security::TokenElevationTypeFull)
}

#[cfg(windows)]
fn current_elevation_type() -> Result<windows::Win32::Security::TOKEN_ELEVATION_TYPE, String> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows::Win32::{
        Foundation::HANDLE,
        Security::{GetTokenInformation, TOKEN_ELEVATION_TYPE, TOKEN_QUERY, TokenElevationType},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };

    let mut raw_token = HANDLE::default();
    // SAFETY: GetCurrentProcess provides a usable pseudo-handle and `raw_token` is writable.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) }
        .map_err(|_| "无法读取当前进程访问令牌。".to_owned())?;
    // SAFETY: OpenProcessToken returned an owned, valid token handle.
    let token = unsafe { OwnedHandle::from_raw_handle(raw_token.0) };
    let mut elev_type = TOKEN_ELEVATION_TYPE::default();
    let mut ret_len = 0u32;
    // SAFETY: The token is live and the writable output has the exact TOKEN_ELEVATION_TYPE size.
    unsafe {
        GetTokenInformation(
            HANDLE(token.as_raw_handle()),
            TokenElevationType,
            Some((&mut elev_type as *mut TOKEN_ELEVATION_TYPE).cast()),
            std::mem::size_of::<TOKEN_ELEVATION_TYPE>() as u32,
            &mut ret_len,
        )
    }
    .map_err(|_| "无法读取当前进程提权令牌类型。".to_owned())?;
    Ok(elev_type)
}

/// Public OS and privilege snapshot safe for unconditional local logging (`collect`),
/// guaranteed never to read `MachineGuid` or `identity.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicOsEnvironment {
    pub os_platform: String,
    pub os_name: Option<String>,
    pub os_version: String,
    pub os_display_version: Option<String>,
    pub os_arch: Option<String>,
    pub is_windows_pe: Option<bool>,
    pub is_admin: Option<bool>,
}

pub fn probe_public_os_environment() -> PublicOsEnvironment {
    #[cfg(windows)]
    {
        use windows::Win32::{
            Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND},
            System::{
                Registry::{
                    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, REG_ROUTINE_FLAGS,
                    RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegCloseKey,
                    RegGetValueW, RegOpenKeyExW,
                },
                SystemInformation::{
                    GetNativeSystemInfo, PROCESSOR_ARCHITECTURE_AMD64,
                    PROCESSOR_ARCHITECTURE_ARM64, PROCESSOR_ARCHITECTURE_INTEL, SYSTEM_INFO,
                },
            },
        };
        use windows::core::PCWSTR;

        fn reg_raw(path: &str, name: &str, kind: REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
            let path_w: Vec<u16> = path.encode_utf16().chain([0]).collect();
            let name_w: Vec<u16> = name.encode_utf16().chain([0]).collect();
            let mut buf = vec![0u8; 2048];
            let mut size = buf.len() as u32;
            // SAFETY: Both strings are NUL-terminated and `size` bounds the writable buffer.
            let res = unsafe {
                RegGetValueW(
                    HKEY_LOCAL_MACHINE,
                    PCWSTR(path_w.as_ptr()),
                    PCWSTR(name_w.as_ptr()),
                    kind | RRF_SUBKEY_WOW6464KEY,
                    None,
                    Some(buf.as_mut_ptr().cast()),
                    Some(&mut size),
                )
            };
            if res.is_err() || size as usize > buf.len() {
                return None;
            }
            buf.truncate(size as usize);
            Some(buf)
        }
        fn reg_sz(path: &str, name: &str) -> Option<String> {
            let bytes = reg_raw(path, name, RRF_RT_REG_SZ)?;
            if bytes.len() % 2 != 0 {
                return None;
            }
            let wide: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .take_while(|&c| c != 0)
                .collect();
            String::from_utf16(&wide)
                .ok()
                .filter(|s| !s.trim().is_empty())
        }
        fn reg_dword(path: &str, name: &str) -> Option<u32> {
            let bytes = reg_raw(path, name, RRF_RT_REG_DWORD)?;
            Some(u32::from_le_bytes(bytes.try_into().ok()?))
        }
        fn key_exists(path: &str) -> Option<bool> {
            let path_w: Vec<u16> = path.encode_utf16().chain([0]).collect();
            let mut key = HKEY::default();
            // SAFETY: The subkey name is NUL-terminated and `key` is a writable output.
            let res = unsafe {
                RegOpenKeyExW(
                    HKEY_LOCAL_MACHINE,
                    PCWSTR(path_w.as_ptr()),
                    Some(0),
                    KEY_READ | KEY_WOW64_64KEY,
                    &mut key,
                )
            };
            if res.is_ok() {
                // SAFETY: RegOpenKeyExW returned a valid handle, and this is its only close.
                unsafe {
                    let _ = RegCloseKey(key);
                }
                Some(true)
            } else if res == ERROR_FILE_NOT_FOUND || res == ERROR_PATH_NOT_FOUND {
                Some(false)
            } else {
                None
            }
        }

        let base = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        let major = reg_dword(base, "CurrentMajorVersionNumber");
        let minor = reg_dword(base, "CurrentMinorVersionNumber");
        let build = reg_sz(base, "CurrentBuildNumber");
        let mut os_name = reg_sz(base, "ProductName");
        if build
            .as_deref()
            .and_then(|v| v.parse::<u32>().ok())
            .is_some_and(|b| b >= 22000)
        {
            os_name = os_name.map(|n| n.replacen("Windows 10", "Windows 11", 1));
        }
        let mut info = SYSTEM_INFO::default();
        // SAFETY: `info` is a writable SYSTEM_INFO.
        unsafe { GetNativeSystemInfo(&mut info) };
        // SAFETY: GetNativeSystemInfo initialized the processor architecture field of the union.
        let os_arch = match unsafe { info.Anonymous.Anonymous.wProcessorArchitecture } {
            PROCESSOR_ARCHITECTURE_AMD64 => Some("x64".to_owned()),
            PROCESSOR_ARCHITECTURE_ARM64 => Some("arm64".to_owned()),
            PROCESSOR_ARCHITECTURE_INTEL => Some("ia32".to_owned()),
            _ => None,
        };
        PublicOsEnvironment {
            os_platform: "win32".to_owned(),
            os_name,
            os_version: match (major, minor, build) {
                (Some(ma), Some(mi), Some(bu)) => format!("{ma}.{mi}.{bu}"),
                _ => String::new(),
            },
            os_display_version: reg_sz(base, "DisplayVersion"),
            os_arch,
            is_windows_pe: key_exists(r"SYSTEM\CurrentControlSet\Control\MiniNT"),
            is_admin: is_elevated().ok(),
        }
    }
    #[cfg(not(windows))]
    {
        PublicOsEnvironment {
            os_platform: std::env::consts::OS.to_owned(),
            os_name: None,
            os_version: String::new(),
            os_display_version: None,
            os_arch: Some(std::env::consts::ARCH.to_owned()),
            is_windows_pe: Some(false),
            is_admin: Some(false),
        }
    }
}

/// Returns `true` when Windows user settings prefer dark app theme (`AppsUseLightTheme == 0`).
pub fn system_prefers_dark_theme() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::ERROR_SUCCESS;
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
        use windows::core::w;

        let mut value: u32 = 1;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: Both string literals are NUL-terminated UTF-16 and `size` bounds `value`.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
                w!("AppsUseLightTheme"),
                RRF_RT_REG_DWORD,
                None,
                Some((&mut value as *mut u32).cast()),
                Some(&mut size),
            )
        };
        status == ERROR_SUCCESS && value == 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn exited_process_with_still_active_exit_code_is_not_live() {
        let mut process = std::process::Command::new(system_directory().unwrap().join("cmd.exe"))
            .args(["/d", "/c", "exit", "259"])
            .spawn()
            .unwrap();
        let pid = process.id();
        assert_eq!(process.wait().unwrap().code(), Some(259));
        assert!(!is_process_alive(pid));
        assert!(ProcessIdentity::capture(pid).unwrap().is_none());
        assert!(query_process_image_path(pid).unwrap().is_none());
        assert!(query_process_token_info(pid).unwrap().is_none());
    }

    #[test]
    fn zombie_exited_process_handle_returns_none_for_identity_image_and_token() {
        let mut process = std::process::Command::new(system_directory().unwrap().join("cmd.exe"))
            .args(["/d", "/c", "exit", "1"])
            .spawn()
            .unwrap();
        let pid = process.id();
        assert_eq!(process.wait().unwrap().code(), Some(1));
        // Keep `process` alive in scope so Windows retains the exited zombie EPROCESS handle.
        assert!(ProcessIdentity::capture(pid).unwrap().is_none());
        assert!(query_process_image_path(pid).unwrap().is_none());
        assert!(query_process_token_info(pid).unwrap().is_none());
        drop(process);
    }

    #[test]
    fn trusted_windows_and_process_image_queries_succeed() {
        let win_dir = windows_directory().unwrap();
        let sys_dir = system_directory().unwrap();
        assert!(win_dir.join("explorer.exe").exists());
        assert!(sys_dir.join("notepad.exe").exists());

        let current_img = query_process_image_path(std::process::id())
            .unwrap()
            .unwrap();
        let expected_img = std::env::current_exe().unwrap().canonicalize().unwrap();
        assert_eq!(
            crate::strip_windows_verbatim_prefix(&current_img.canonicalize().unwrap()),
            crate::strip_windows_verbatim_prefix(&expected_img)
        );

        let token_info = current_process_token_info().unwrap();
        assert!(!token_info.user_sid.is_empty());
        assert!(token_info.same_user_and_session(&token_info));
    }

    #[test]
    fn attach_parent_console_preserves_existing_std_handles() {
        // Under cargo test, stdout/stderr are connected to a console or redirected pipe.
        assert!(!attach_parent_console_if_stdio_missing());
    }

    #[test]
    fn gui_deelevation_policy_enforces_token_integrity_without_silent_fallback() {
        // Unelevated split-token user or standard non-admin / SAFER-restricted child -> OK
        assert_eq!(
            decide_gui_deelevation(false, false, false, true, false),
            DeElevationDecision::AlreadyUnelevated
        );
        assert_eq!(
            decide_gui_deelevation(false, true, false, false, false),
            DeElevationDecision::AlreadyUnelevated
        );
        // Built-in Administrator / UAC disabled / WinPE (no split token) -> KeptElevated
        assert_eq!(
            decide_gui_deelevation(false, false, false, false, true),
            DeElevationDecision::KeptElevated
        );
        // Elevated split-token parent -> must relaunch unelevated
        assert_eq!(
            decide_gui_deelevation(false, false, true, false, true),
            DeElevationDecision::RelaunchRequired
        );
        // Elevated split-token AFTER a relaunch attempt -> must fail cleanly instead of silent High-IL GUI
        assert_eq!(
            decide_gui_deelevation(false, true, true, false, true),
            DeElevationDecision::FailAlreadyRetried
        );
        // Explicit opt-in override
        assert_eq!(
            decide_gui_deelevation(true, false, true, false, true),
            DeElevationDecision::KeptElevated
        );
    }

    #[test]
    fn child_deelevation_policy_distinguishes_unelevated_default_and_split_full() {
        assert_eq!(
            decide_child_deelevation(false, true, false),
            ChildDeElevationDecision::NotElevated
        );
        assert_eq!(
            decide_child_deelevation(false, false, false),
            ChildDeElevationDecision::NotElevated
        );
        assert_eq!(
            decide_child_deelevation(false, false, true),
            ChildDeElevationDecision::NoSplitTokenElevated
        );
        assert_eq!(
            decide_child_deelevation(true, false, true),
            ChildDeElevationDecision::SpawnUnelevated
        );
    }

    #[test]
    fn quote_wide_cmdline_arg_handles_spaces_quotes_backslashes_and_nul() {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStringExt;

        let mut out = Vec::new();
        quote_wide_cmdline_arg(OsStr::new(r#"--user-data-dir=E:\tmp\a b\"c\"#), &mut out).unwrap();
        let encoded = OsString::from_wide(&out).to_string_lossy().into_owned();
        assert_eq!(encoded, r#""--user-data-dir=E:\tmp\a b\\\"c\\""#);

        let mut nul_out = Vec::new();
        assert!(quote_wide_cmdline_arg(OsStr::new("bad\0arg"), &mut nul_out).is_err());
    }

    #[test]
    fn spawn_unelevated_child_returns_not_elevated_in_standard_process() {
        if !is_elevated().unwrap_or(true) {
            let outcome =
                spawn_unelevated_child(Path::new("cmd.exe"), &[], std::env::temp_dir().as_path())
                    .expect("unelevated check should succeed");
            assert!(matches!(outcome, UnelevatedChildOutcome::NotElevated));
        }
    }
}
