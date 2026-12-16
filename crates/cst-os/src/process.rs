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
    {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows::Win32::{
            Foundation::HANDLE,
            Security::{
                GetTokenInformation, TOKEN_ELEVATION_TYPE, TOKEN_QUERY, TokenElevationType,
                TokenElevationTypeLimited,
            },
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
        Ok(elev_type == TokenElevationTypeLimited)
    }
    #[cfg(not(windows))]
    {
        Ok(false)
    }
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
}
