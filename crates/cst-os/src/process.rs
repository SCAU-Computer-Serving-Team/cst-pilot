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
    let created = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    Ok(Some(ProcessIdentity { pid, created }))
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
    command
        .spawn()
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
        let mut buffer = vec![0u16; 32768];
        let mut len = buffer.len() as u32;
        // SAFETY: The process handle is live, and `len` bounds the writable UTF-16 buffer.
        unsafe {
            QueryFullProcessImageNameW(
                HANDLE(handle.as_raw_handle()),
                PROCESS_NAME_WIN32,
                PWSTR(buffer.as_mut_ptr()),
                &mut len,
            )
        }
        .map_err(|_| "进程可执行文件路径无法读取。")?;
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
        let mut raw_token = HANDLE::default();
        // SAFETY: The process handle is live and `raw_token` is a writable output.
        unsafe {
            OpenProcessToken(
                HANDLE(proc_handle.as_raw_handle()),
                TOKEN_QUERY,
                &mut raw_token,
            )
        }
        .map_err(|_| "无法读取目标进程访问令牌。".to_owned())?;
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
}
