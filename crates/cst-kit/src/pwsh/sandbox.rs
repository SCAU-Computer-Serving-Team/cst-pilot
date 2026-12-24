//! Pure Win32 process isolation sandbox with zero PowerShell or business dependencies.
//!
//! Enforces:
//! - Restricted primary token (`DISABLE_MAX_PRIVILEGE`, disabled `BUILTIN\Administrators`,
//!   and explicit downgrade to Medium Integrity Level `S-1-16-8192` when running elevated).
//! - Hardened Job Object (`KILL_ON_JOB_CLOSE`, `ActiveProcessLimit`, `JobMemoryLimit`,
//!   no breakaway, full `BasicUIRestrictions`).
//! - Reparse-safe read-only file lock (`FILE_SHARE_READ` only) for TOCTOU-free script verification.
//! - Minimal handle inheritance (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST` limited to 3 stdio pipes).
//! - Clean Unicode environment block and exclusive empty temp working directory.
//! - Synchronous `Drop` (never calls `block_on`).

use std::ffi::OsString;
use std::fs::File;
use std::path::{Path, PathBuf};

/// Configuration for launching a sandboxed child process.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone)]
pub(crate) struct SandboxConfig {
    pub(crate) executable: PathBuf,
    pub(crate) args: Vec<OsString>,
    pub(crate) system_dir: PathBuf,
    pub(crate) active_process_limit: u32,
    pub(crate) job_memory_bytes: usize,
    pub(crate) ui_restrictions: bool,
    pub(crate) temp_prefix: String,
    pub(crate) extra_env: Vec<(String, OsString)>,
}

impl SandboxConfig {
    pub(crate) fn new(executable: PathBuf, args: Vec<OsString>, system_dir: PathBuf) -> Self {
        Self {
            executable,
            args,
            system_dir,
            active_process_limit: 1,
            job_memory_bytes: 512 * 1024 * 1024,
            ui_restrictions: true,
            temp_prefix: "cst-pwsh-".to_owned(),
            extra_env: Vec::new(),
        }
    }
}

/// Holds an OS-level `FILE_SHARE_READ`-only handle to a verified file until released,
/// preventing concurrent write, rename, or deletion between hash verification and child read.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct LockedReadFile {
    #[cfg(windows)]
    _handle: std::os::windows::io::OwnedHandle,
    #[cfg(not(windows))]
    _file: File,
}

#[cfg(windows)]
pub(crate) const SECURITY_MANDATORY_MEDIUM_RID: u32 = 0x0000_2000;
#[cfg(windows)]
const SE_GROUP_INTEGRITY: u32 = 0x0000_0020;

/// Opens `path` without following a leaf reparse point, shares only `FILE_SHARE_READ`
/// (blocking concurrent writes/deletes), verifies it is a regular file whose final kernel
/// path stays inside `expected_parent` (if provided), and reads its full bytes from that
/// same handle.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn open_locked_readonly_file(
    path: &Path,
    expected_parent: Option<&Path>,
    max_bytes: usize,
) -> Result<(LockedReadFile, PathBuf, Vec<u8>), String> {
    #[cfg(windows)]
    {
        windows_impl::open_locked_readonly_file(path, expected_parent, max_bytes)
    }
    #[cfg(not(windows))]
    {
        let _ = (path, expected_parent, max_bytes);
        Err("Win32 进程沙箱仅支持 Windows。".to_owned())
    }
}

/// A live Win32 sandboxed child process owned by a `KILL_ON_JOB_CLOSE` Job Object.
pub(crate) struct SandboxProcess {
    #[cfg(windows)]
    inner: windows_impl::WindowsSandboxProcess,
    #[cfg(not(windows))]
    _unreachable: (),
}

impl SandboxProcess {
    pub(crate) fn spawn(config: &SandboxConfig) -> Result<Self, String> {
        #[cfg(windows)]
        {
            Ok(Self {
                inner: windows_impl::WindowsSandboxProcess::spawn(config)?,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = config;
            Err("Win32 进程沙箱仅支持 Windows。".to_owned())
        }
    }

    pub(crate) fn pid(&self) -> u32 {
        #[cfg(windows)]
        {
            self.inner.pid
        }
        #[cfg(not(windows))]
        {
            0
        }
    }

    pub(crate) fn take_stdio(&mut self) -> Option<(File, File, File)> {
        #[cfg(windows)]
        {
            let stdin = self.inner.stdin.take()?;
            let stdout = self.inner.stdout.take()?;
            let stderr = self.inner.stderr.take()?;
            Some((stdin, stdout, stderr))
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// Terminates the entire Job Object and waits up to `wait_ms` for process teardown.
    pub(crate) fn terminate_and_wait(&self, wait_ms: u32) {
        #[cfg(windows)]
        {
            self.inner.terminate_and_wait(wait_ms);
        }
        #[cfg(not(windows))]
        {
            let _ = wait_ms;
        }
    }

    /// Waits up to `wait_ms` for graceful process exit and returns the exit code if exited.
    pub(crate) fn wait_exit(&self, wait_ms: u32) -> Option<u32> {
        #[cfg(windows)]
        {
            self.inner.wait_exit(wait_ms)
        }
        #[cfg(not(windows))]
        {
            let _ = wait_ms;
            None
        }
    }
}

/// Checks whether a directory path is a Win32 reparse point (symlink / junction).
pub(crate) fn is_reparse_point(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT_BITS: u32 = 0x0000_0400;
        std::fs::symlink_metadata(path)
            .map(|m| (m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT_BITS) != 0)
            .unwrap_or(true)
    }
    #[cfg(not(windows))]
    {
        std::fs::symlink_metadata(path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(true)
    }
}

#[cfg(windows)]
mod windows_impl {
    use std::ffi::{OsStr, OsString};
    use std::fs::File;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use uuid::Uuid;
    use windows::Win32::Foundation::{
        GENERIC_ALL, GENERIC_EXECUTE, GENERIC_READ, HANDLE, HANDLE_FLAG_INHERIT,
        INVALID_HANDLE_VALUE, SetHandleInformation, WAIT_OBJECT_0,
    };
    use windows::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, AddAccessAllowedAce, CreateRestrictedToken,
        CreateWellKnownSid, DISABLE_MAX_PRIVILEGE, GetLengthSid, GetSidSubAuthority,
        GetSidSubAuthorityCount, GetTokenInformation, InitializeAcl, IsValidSid, LUA_TOKEN, PSID,
        SID_AND_ATTRIBUTES, SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY,
        TOKEN_DEFAULT_DACL, TOKEN_DUPLICATE, TOKEN_GROUPS, TOKEN_MANDATORY_LABEL, TOKEN_OWNER,
        TOKEN_QUERY, TOKEN_USER, TokenDefaultDacl, TokenIntegrityLevel, TokenLogonSid, TokenOwner,
        TokenUser, WinBuiltinAdministratorsSid, WinLocalSystemSid, WinMediumLabelSid,
    };
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        GetFileInformationByHandle, GetFinalPathNameByHandleW, OPEN_EXISTING, ReadFile,
        VOLUME_NAME_DOS,
    };
    use windows::Win32::System::Diagnostics::Debug::{
        GetThreadErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetThreadErrorMode,
        THREAD_ERROR_MODE,
    };
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
        JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_UILIMIT_DESKTOP, JOB_OBJECT_UILIMIT_DISPLAYSETTINGS,
        JOB_OBJECT_UILIMIT_EXITWINDOWS, JOB_OBJECT_UILIMIT_GLOBALATOMS, JOB_OBJECT_UILIMIT_HANDLES,
        JOB_OBJECT_UILIMIT_READCLIPBOARD, JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS,
        JOB_OBJECT_UILIMIT_WRITECLIPBOARD, JOBOBJECT_BASIC_UI_RESTRICTIONS,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicUIRestrictions,
        JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
    };
    use windows::Win32::System::Pipes::CreatePipe;
    use windows::Win32::System::Threading::{
        CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT,
        CreateProcessAsUserW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
        GetCurrentProcess, GetExitCodeProcess, InitializeProcThreadAttributeList,
        LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcessToken, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
        PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess,
        UpdateProcThreadAttribute, WaitForSingleObject,
    };
    use windows::core::{PCWSTR, PWSTR};

    use super::{LockedReadFile, SE_GROUP_INTEGRITY, SECURITY_MANDATORY_MEDIUM_RID, SandboxConfig};

    struct RestoreErrorMode(THREAD_ERROR_MODE);
    impl Drop for RestoreErrorMode {
        fn drop(&mut self) {
            // SAFETY: Restores the previous error mode of this thread; no out pointer requested.
            let _ = unsafe { SetThreadErrorMode(self.0, None) };
        }
    }

    struct ProcAttributes {
        ptr: LPPROC_THREAD_ATTRIBUTE_LIST,
        _memory: Vec<usize>,
    }
    impl Drop for ProcAttributes {
        fn drop(&mut self) {
            // SAFETY: `_memory` stays alive until after `DeleteProcThreadAttributeList`.
            unsafe {
                DeleteProcThreadAttributeList(self.ptr);
            }
        }
    }

    struct TempDirCleanup(Option<PathBuf>);
    impl TempDirCleanup {
        fn disarm(&mut self) -> PathBuf {
            self.0.take().unwrap_or_default()
        }
    }
    impl Drop for TempDirCleanup {
        fn drop(&mut self) {
            if let Some(dir) = self.0.take() {
                remove_temp_dir_sync(&dir);
            }
        }
    }

    fn remove_temp_dir_sync(dir: &Path) {
        if dir.as_os_str().is_empty() {
            return;
        }
        for attempt in 0..4 {
            if std::fs::remove_dir_all(dir).is_ok() || !dir.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(15 * (attempt + 1)));
        }
    }

    fn wide_nul(value: &OsStr) -> Result<Vec<u16>, String> {
        let mut units: Vec<u16> = value.encode_wide().collect();
        if units.contains(&0) {
            return Err("沙箱子进程参数包含空字符。".to_owned());
        }
        units.push(0);
        Ok(units)
    }

    fn quote_arg(value: &OsStr) -> OsString {
        let units: Vec<u16> = value.encode_wide().collect();
        let needs_quotes = units.is_empty()
            || units
                .iter()
                .any(|&u| u == b' ' as u16 || u == b'\t' as u16 || u == b'"' as u16);
        if !needs_quotes {
            return value.to_os_string();
        }
        let mut out = vec![b'"' as u16];
        let mut slashes = 0usize;
        for unit in units {
            if unit == b'\\' as u16 {
                slashes += 1;
                continue;
            }
            out.extend(std::iter::repeat_n(
                b'\\' as u16,
                if unit == b'"' as u16 {
                    slashes * 2 + 1
                } else {
                    slashes
                },
            ));
            slashes = 0;
            out.push(unit);
        }
        out.extend(std::iter::repeat_n(b'\\' as u16, slashes * 2));
        out.push(b'"' as u16);
        OsString::from_wide(&out)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn normalize_win_path_key(path: &Path) -> String {
        cst_os::strip_windows_verbatim_prefix(path)
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn open_locked_readonly_file(
        path: &Path,
        expected_parent: Option<&Path>,
        max_bytes: usize,
    ) -> Result<(LockedReadFile, PathBuf, Vec<u8>), String> {
        let path_w = wide_nul(path.as_os_str())?;
        // SAFETY: `path_w` is NUL-terminated. `FILE_SHARE_READ` allows concurrent readers
        // (such as the sandboxed child) while blocking concurrent writes and deletes.
        // `FILE_FLAG_OPEN_REPARSE_POINT` prevents transparently following a leaf symlink.
        let raw_handle = unsafe {
            CreateFileW(
                PCWSTR(path_w.as_ptr()),
                GENERIC_READ.0,
                FILE_SHARE_READ,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
        }
        .map_err(|e| format!("无法锁定只读文件：{}（{e}）", path.display()))?;
        if raw_handle.is_invalid() || raw_handle == INVALID_HANDLE_VALUE {
            return Err(format!("打开只读文件返回无效句柄：{}", path.display()));
        }
        // SAFETY: `CreateFileW` returned a newly owned valid Win32 file handle.
        let owned = unsafe { OwnedHandle::from_raw_handle(raw_handle.0) };
        let handle = HANDLE(owned.as_raw_handle());

        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: `handle` is live and `info` is writable.
        unsafe { GetFileInformationByHandle(handle, &mut info) }
            .map_err(|e| format!("无法读取文件元数据：{e}"))?;
        if (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
            return Err("拒绝加载符号链接或重解析点脚本文件。".to_owned());
        }
        if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0 {
            return Err("脚本路径不能是目录。".to_owned());
        }
        let file_size = ((info.nFileSizeHigh as u64) << 32) | (info.nFileSizeLow as u64);
        if file_size > max_bytes as u64 {
            return Err(format!("引导脚本体积超过上限（{file_size} 字节）。"));
        }

        let mut final_buf = vec![0u16; 4096];
        // SAFETY: `handle` is live and `final_buf` is writable.
        let final_len =
            unsafe { GetFinalPathNameByHandleW(handle, &mut final_buf, VOLUME_NAME_DOS) } as usize;
        if final_len == 0 || final_len >= final_buf.len() {
            return Err("无法解析锁定文件的内核规范路径。".to_owned());
        }
        let final_raw = PathBuf::from(OsString::from_wide(&final_buf[..final_len]));
        let final_clean = cst_os::strip_windows_verbatim_prefix(&final_raw);

        if let Some(parent) = expected_parent {
            let canonical_parent = parent
                .canonicalize()
                .map_err(|_| "无法解析脚本允许目录的真实路径。".to_owned())?;
            let parent_key = normalize_win_path_key(&canonical_parent);
            let final_key = normalize_win_path_key(&final_clean);
            let prefix = format!("{parent_key}\\");
            if !final_key.starts_with(&prefix) {
                return Err("引导脚本真实路径超出受信任程序目录范围。".to_owned());
            }
        }

        let mut content = Vec::with_capacity(file_size as usize);
        let mut chunk = [0u8; 8192];
        loop {
            let mut bytes_read = 0u32;
            // SAFETY: `handle` is live and `chunk` / `bytes_read` are writable.
            unsafe { ReadFile(handle, Some(&mut chunk), Some(&mut bytes_read), None) }
                .map_err(|e| format!("读取锁定文件失败：{e}"))?;
            if bytes_read == 0 {
                break;
            }
            if content.len().saturating_add(bytes_read as usize) > max_bytes {
                return Err("读取引导脚本时超过最大字节限制。".to_owned());
            }
            content.extend_from_slice(&chunk[..bytes_read as usize]);
        }

        Ok((LockedReadFile { _handle: owned }, final_clean, content))
    }

    pub(crate) fn query_token_integrity_rid(token: HANDLE) -> Result<u32, String> {
        let mut needed = 0u32;
        // SAFETY: Size probe on a live token handle with null buffer.
        let _ = unsafe { GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut needed) };
        let min_size = std::mem::size_of::<TOKEN_MANDATORY_LABEL>();
        if (needed as usize) < min_size || needed > 4096 {
            return Err("无法读取令牌完整性级别长度。".to_owned());
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(std::mem::size_of::<u64>())];
        let mut actual = 0u32;
        // SAFETY: `buf` is 8-byte aligned and has at least `needed` bytes.
        unsafe {
            GetTokenInformation(
                token,
                TokenIntegrityLevel,
                Some(buf.as_mut_ptr().cast()),
                needed,
                &mut actual,
            )
        }
        .map_err(|e| format!("读取令牌完整性级别失败：{e}"))?;
        if (actual as usize) < min_size {
            return Err("令牌完整性级别数据不完整。".to_owned());
        }
        // SAFETY: `buf` holds a valid `TOKEN_MANDATORY_LABEL` written by Win32.
        let label = unsafe { &*(buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()) };
        let sid = label.Label.Sid;
        // SAFETY: `sid` points inside `buf` which stays live through this block.
        if sid.is_invalid() || !unsafe { IsValidSid(sid) }.as_bool() {
            return Err("令牌完整性 SID 无效。".to_owned());
        }
        // SAFETY: `sid` was validated by `IsValidSid`.
        let sub_count = unsafe { *GetSidSubAuthorityCount(sid) };
        if sub_count == 0 {
            return Err("令牌完整性 SID 缺少子权限位。".to_owned());
        }
        // SAFETY: `sub_count - 1` is in bounds for `sid`.
        let rid = unsafe { *GetSidSubAuthority(sid, u32::from(sub_count - 1)) };
        Ok(rid)
    }

    fn create_medium_restricted_token() -> Result<OwnedHandle, String> {
        let mut raw_current = HANDLE::default();
        // SAFETY: `GetCurrentProcess()` pseudo-handle is always valid; `raw_current` is writable.
        unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT,
                &mut raw_current,
            )
        }
        .map_err(|e| format!("无法打开当前进程令牌：{e}"))?;
        // SAFETY: `OpenProcessToken` returned an owned token handle.
        let current = unsafe { OwnedHandle::from_raw_handle(raw_current.0) };

        let mut admin_sid_buf = [0u32; 17];
        let mut admin_sid_len = std::mem::size_of_val(&admin_sid_buf) as u32;
        let admin_sid = PSID(admin_sid_buf.as_mut_ptr().cast());
        // SAFETY: Aligned buffer holds a well-known SID; `admin_sid_len` is writable.
        unsafe {
            CreateWellKnownSid(
                WinBuiltinAdministratorsSid,
                None,
                Some(admin_sid),
                &mut admin_sid_len,
            )
        }
        .map_err(|e| format!("无法构造管理员组 SID：{e}"))?;

        let disable_sids = [SID_AND_ATTRIBUTES {
            Sid: admin_sid,
            Attributes: 0,
        }];
        let mut raw_restricted = HANDLE::default();
        // `LUA_TOKEN` is required when the host is UAC-elevated so Windows rewrites `TokenOwner`
        // and `TokenDefaultDacl` from `BUILTIN\Administrators` back to `TokenUser` (otherwise
        // disabling `Administrators` leaves the child locked out of its own kernel objects and
        // crashes early DLL init with `0xC0000142`).
        // SAFETY: `current` and `admin_sid_buf` stay live across `CreateRestrictedToken`.
        unsafe {
            CreateRestrictedToken(
                HANDLE(current.as_raw_handle()),
                DISABLE_MAX_PRIVILEGE | LUA_TOKEN,
                Some(&disable_sids),
                None,
                None,
                &mut raw_restricted,
            )
        }
        .map_err(|e| format!("无法创建降权受限令牌：{e}"))?;
        // SAFETY: `CreateRestrictedToken` returned an owned primary token handle.
        let restricted = unsafe { OwnedHandle::from_raw_handle(raw_restricted.0) };
        let restricted_handle = HANDLE(restricted.as_raw_handle());

        // Under a UAC-elevated host, `CreateRestrictedToken(..., LUA_TOKEN)` lowers `TokenOwner`
        // to `TokenUser`, but leaves `TokenDefaultDacl` granting `GENERIC_ALL` only to
        // `BUILTIN\Administrators` (now deny-only) and `SYSTEM`. Rewrite both `TokenOwner` and
        // `TokenDefaultDacl` to include `TokenUser` + `SYSTEM` (+ `LogonSid` read/execute if
        // present) so child DLL/kernel object initialization never fails with `0xC0000142`.
        set_token_owner_and_default_dacl(restricted_handle)?;

        // Under a UAC-elevated host, `CreateRestrictedToken` can still inherit High IL (`0x3000`).
        // Explicitly lower it to Medium IL (`S-1-16-8192` = `0x2000`) when above Medium.
        let current_il = query_token_integrity_rid(restricted_handle)?;
        if current_il > SECURITY_MANDATORY_MEDIUM_RID {
            let mut med_sid_buf = [0u32; 17];
            let mut med_sid_len = std::mem::size_of_val(&med_sid_buf) as u32;
            let med_psid = PSID(med_sid_buf.as_mut_ptr().cast());
            // SAFETY: Aligned buffer holds well-known Medium IL SID.
            unsafe {
                CreateWellKnownSid(WinMediumLabelSid, None, Some(med_psid), &mut med_sid_len)
            }
            .map_err(|e| format!("无法构造 Medium 完整性 SID：{e}"))?;

            // SAFETY: `med_psid` was just initialized by `CreateWellKnownSid`.
            let sid_bytes_len = unsafe { GetLengthSid(med_psid) } as usize;
            let label_size = std::mem::size_of::<TOKEN_MANDATORY_LABEL>();
            let total_bytes = label_size + sid_bytes_len;
            let mut combined = vec![0u64; total_bytes.div_ceil(std::mem::size_of::<u64>())];
            let base_ptr = combined.as_mut_ptr().cast::<u8>();
            // SAFETY: `combined` is 8-byte aligned and sized for `TOKEN_MANDATORY_LABEL` + SID.
            unsafe {
                let sid_dst = base_ptr.add(label_size);
                std::ptr::copy_nonoverlapping(med_psid.0.cast::<u8>(), sid_dst, sid_bytes_len);
                let label_ptr = base_ptr.cast::<TOKEN_MANDATORY_LABEL>();
                (*label_ptr) = TOKEN_MANDATORY_LABEL {
                    Label: SID_AND_ATTRIBUTES {
                        Sid: PSID(sid_dst.cast()),
                        Attributes: SE_GROUP_INTEGRITY,
                    },
                };
                SetTokenInformation(
                    restricted_handle,
                    TokenIntegrityLevel,
                    base_ptr.cast(),
                    total_bytes as u32,
                )
            }
            .map_err(|e| format!("无法将受限令牌降至 Medium 完整性级别：{e}"))?;

            let verified_il = query_token_integrity_rid(restricted_handle)?;
            if verified_il > SECURITY_MANDATORY_MEDIUM_RID {
                return Err(format!(
                    "受限令牌降级核验失败：当前完整性级别 0x{verified_il:x} 高于 Medium。"
                ));
            }
        }

        Ok(restricted)
    }

    fn query_token_info(
        token: HANDLE,
        class: windows::Win32::Security::TOKEN_INFORMATION_CLASS,
        minimum: usize,
    ) -> Result<Vec<usize>, String> {
        let mut needed = 0u32;
        // SAFETY: Size query for token information buffer.
        let _ = unsafe { GetTokenInformation(token, class, None, 0, &mut needed) };
        if needed == 0 {
            return Err("无法获取令牌信息缓冲区大小。".to_owned());
        }
        // TOKEN_USER and TOKEN_GROUPS contain native pointers. Retain the
        // original allocation: the returned SIDs refer into this buffer.
        let capacity = needed;
        let mut buf = vec![0usize; (capacity as usize).div_ceil(size_of::<usize>())];
        // SAFETY: `buf` has at least `needed` bytes.
        unsafe {
            GetTokenInformation(
                token,
                class,
                Some(buf.as_mut_ptr().cast()),
                needed,
                &mut needed,
            )
        }
        .map_err(|e| format!("读取令牌信息失败：{e}"))?;
        if (needed as usize) < minimum || needed > capacity {
            return Err("令牌信息缓冲区长度无效。".to_owned());
        }
        Ok(buf)
    }

    fn set_token_owner_and_default_dacl(token: HANDLE) -> Result<(), String> {
        let user_buf = query_token_info(token, TokenUser, size_of::<TOKEN_USER>())?;
        // SAFETY: `user_buf` was populated by `GetTokenInformation(TokenUser)`.
        let user_sid = unsafe { (*(user_buf.as_ptr().cast::<TOKEN_USER>())).User.Sid };
        // SAFETY: `user_sid` points inside `user_buf`.
        if user_sid.is_invalid() || !unsafe { IsValidSid(user_sid) }.as_bool() {
            return Err("TokenUser SID 无效。".to_owned());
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
        .map_err(|e| format!("无法设置受限令牌所有者：{e}"))?;

        let mut sys_sid_buf = [0u32; 17];
        let mut sys_sid_len = std::mem::size_of_val(&sys_sid_buf) as u32;
        let sys_sid = PSID(sys_sid_buf.as_mut_ptr().cast());
        // SAFETY: Aligned buffer holds well-known LocalSystem SID.
        unsafe { CreateWellKnownSid(WinLocalSystemSid, None, Some(sys_sid), &mut sys_sid_len) }
            .map_err(|e| format!("无法构造 SYSTEM SID：{e}"))?;

        let logon_buf = query_token_info(token, TokenLogonSid, size_of::<TOKEN_GROUPS>()).ok();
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
        // Align ACL size up to a 4-byte DWORD boundary as required by `InitializeAcl`.
        let acl_size = (acl_bytes + 3) & !3;
        let mut acl_storage = vec![0u32; acl_size / 4];
        let acl_ptr = acl_storage.as_mut_ptr().cast::<ACL>();

        // SAFETY: `acl_storage` is 4-byte aligned and sized to `acl_size` bytes.
        unsafe { InitializeAcl(acl_ptr, acl_size as u32, ACL_REVISION) }
            .map_err(|e| format!("无法初始化受限令牌默认 DACL：{e}"))?;
        // SAFETY: `acl_ptr` has capacity for `user_sid` ACE.
        unsafe { AddAccessAllowedAce(acl_ptr, ACL_REVISION, GENERIC_ALL.0, user_sid) }
            .map_err(|e| format!("无法向默认 DACL 添加用户 ACE：{e}"))?;
        // SAFETY: `acl_ptr` has capacity for `sys_sid` ACE.
        unsafe { AddAccessAllowedAce(acl_ptr, ACL_REVISION, GENERIC_ALL.0, sys_sid) }
            .map_err(|e| format!("无法向默认 DACL 添加 SYSTEM ACE：{e}"))?;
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
            .map_err(|e| format!("无法向默认 DACL 添加 LogonSID ACE：{e}"))?;
        }

        let default_dacl = TOKEN_DEFAULT_DACL {
            DefaultDacl: acl_ptr,
        };
        // SAFETY: `default_dacl` and `acl_storage` remain live across `SetTokenInformation`.
        unsafe {
            SetTokenInformation(
                token,
                TokenDefaultDacl,
                (&default_dacl as *const TOKEN_DEFAULT_DACL).cast(),
                std::mem::size_of_val(&default_dacl) as u32,
            )
        }
        .map_err(|e| format!("无法设置受限令牌默认 DACL：{e}"))?;

        Ok(())
    }

    fn create_sandbox_job(config: &SandboxConfig) -> Result<OwnedHandle, String> {
        // SAFETY: Anonymous job object creation takes null attributes and name.
        let raw_job = unsafe { CreateJobObjectW(None, PCWSTR::null()) }
            .map_err(|e| format!("无法创建沙箱作业对象：{e}"))?;
        // SAFETY: `CreateJobObjectW` returned an owned job handle.
        let job = unsafe { OwnedHandle::from_raw_handle(raw_job.0) };
        let job_handle = HANDLE(job.as_raw_handle());

        let mut ext = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        let mut flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if config.active_process_limit > 0 {
            flags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
            ext.BasicLimitInformation.ActiveProcessLimit = config.active_process_limit;
        }
        if config.job_memory_bytes > 0 {
            flags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
            ext.JobMemoryLimit = config.job_memory_bytes;
        }
        // Never set `JOB_OBJECT_LIMIT_BREAKAWAY_OK` or `SILENT_BREAKAWAY_OK`.
        ext.BasicLimitInformation.LimitFlags = flags;

        // SAFETY: `job_handle` is live and `ext` matches `JobObjectExtendedLimitInformation`.
        unsafe {
            SetInformationJobObject(
                job_handle,
                JobObjectExtendedLimitInformation,
                (&ext as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&ext) as u32,
            )
        }
        .map_err(|e| format!("无法配置沙箱作业限制：{e}"))?;

        if config.ui_restrictions {
            let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
                UIRestrictionsClass: JOB_OBJECT_UILIMIT_HANDLES
                    | JOB_OBJECT_UILIMIT_READCLIPBOARD
                    | JOB_OBJECT_UILIMIT_WRITECLIPBOARD
                    | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
                    | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
                    | JOB_OBJECT_UILIMIT_GLOBALATOMS
                    | JOB_OBJECT_UILIMIT_DESKTOP
                    | JOB_OBJECT_UILIMIT_EXITWINDOWS,
            };
            // SAFETY: `job_handle` is live and `ui` matches `JobObjectBasicUIRestrictions`.
            unsafe {
                SetInformationJobObject(
                    job_handle,
                    JobObjectBasicUIRestrictions,
                    (&ui as *const JOBOBJECT_BASIC_UI_RESTRICTIONS).cast(),
                    std::mem::size_of_val(&ui) as u32,
                )
            }
            .map_err(|e| format!("无法配置沙箱 UI 限制：{e}"))?;
        }

        Ok(job)
    }

    fn build_sandbox_env_block(
        config: &SandboxConfig,
        temp_dir: &Path,
    ) -> Result<Vec<u16>, String> {
        let windows_dir = cst_os::windows_directory()?;
        let system_dir = &config.system_dir;
        let clean_temp = cst_os::strip_windows_verbatim_prefix(temp_dir);

        let mut entries: Vec<(String, OsString)> = Vec::new();
        for key in [
            "COMPUTERNAME",
            "OS",
            "NUMBER_OF_PROCESSORS",
            "PROCESSOR_ARCHITECTURE",
        ] {
            if let Some(val) = std::env::var_os(key) {
                entries.push((key.to_owned(), val));
            }
        }

        if let Some(drive) = windows_dir
            .to_string_lossy()
            .get(..2)
            .filter(|p| p.ends_with(':'))
        {
            entries.push(("SystemDrive".to_owned(), OsString::from(drive)));
        }

        let ps_dir = system_dir.join("WindowsPowerShell").join("v1.0");
        let mut path = system_dir.as_os_str().to_os_string();
        path.push(";");
        path.push(&windows_dir);
        path.push(";");
        path.push(system_dir.join("Wbem"));
        path.push(";");
        path.push(&ps_dir);

        let fixed = [
            ("SystemRoot", windows_dir.as_os_str().to_os_string()),
            ("WINDIR", windows_dir.as_os_str().to_os_string()),
            ("ComSpec", system_dir.join("cmd.exe").into_os_string()),
            ("TEMP", clean_temp.as_os_str().to_os_string()),
            ("TMP", clean_temp.as_os_str().to_os_string()),
            ("PATH", path),
            ("PATHEXT", OsString::from(".COM;.EXE")),
            ("DOTNET_GCHeapHardLimit", OsString::from("0x18000000")),
            ("DOTNET_EnableDiagnostics", OsString::from("0")),
        ];
        for (k, v) in fixed {
            entries.retain(|(ek, _)| !ek.eq_ignore_ascii_case(k));
            entries.push((k.to_owned(), v));
        }

        if !system_dir.join("icu.dll").is_file() {
            entries.push((
                "DOTNET_SYSTEM_GLOBALIZATION_USENLS".to_owned(),
                OsString::from("true"),
            ));
        }

        for (k, v) in &config.extra_env {
            entries.retain(|(ek, _)| !ek.eq_ignore_ascii_case(k));
            entries.push((k.clone(), v.clone()));
        }

        Ok(crate::ps_common::encode_windows_env_block(entries))
    }

    fn create_pipe_pair() -> Result<(OwnedHandle, OwnedHandle), String> {
        let mut r = HANDLE::default();
        let mut w = HANDLE::default();
        // SAFETY: `r` and `w` are writable; null security attributes keep both ends non-inheritable.
        unsafe { CreatePipe(&mut r, &mut w, None, 0) }
            .map_err(|e| format!("无法创建沙箱通信管道：{e}"))?;
        // SAFETY: `CreatePipe` returned a newly owned read pipe handle.
        let read_h = unsafe { OwnedHandle::from_raw_handle(r.0) };
        // SAFETY: `CreatePipe` returned a newly owned write pipe handle.
        let write_h = unsafe { OwnedHandle::from_raw_handle(w.0) };
        Ok((read_h, write_h))
    }

    pub(super) struct WindowsSandboxProcess {
        job: Option<OwnedHandle>,
        process: Option<OwnedHandle>,
        pub(super) pid: u32,
        temp_cwd: PathBuf,
        pub(super) stdin: Option<File>,
        pub(super) stdout: Option<File>,
        pub(super) stderr: Option<File>,
    }

    impl WindowsSandboxProcess {
        pub(super) fn spawn(config: &SandboxConfig) -> Result<Self, String> {
            let nonce = Uuid::new_v4().simple();
            let temp_cwd = std::env::temp_dir().join(format!("{}{nonce}", config.temp_prefix));
            std::fs::create_dir(&temp_cwd).map_err(|e| format!("无法创建沙箱独立临时目录：{e}"))?;
            let mut cwd_cleanup = TempDirCleanup(Some(temp_cwd.clone()));
            let cwd_wide = wide_nul(temp_cwd.as_os_str())?;

            let application = wide_nul(config.executable.as_os_str())?;
            let mut cmd_line = OsString::new();
            for part in std::iter::once(config.executable.as_os_str())
                .chain(config.args.iter().map(OsString::as_os_str))
            {
                if !cmd_line.is_empty() {
                    cmd_line.push(" ");
                }
                cmd_line.push(quote_arg(part));
            }
            let mut cmd_wide = wide_nul(&cmd_line)?;
            if cmd_wide.len() > 32767 {
                return Err("沙箱命令行超过 Windows 32767 字符上限。".to_owned());
            }

            let env_block = build_sandbox_env_block(config, &temp_cwd)?;
            let token = create_medium_restricted_token()?;
            let job = create_sandbox_job(config)?;

            // SAFETY: Error mode applies to the calling thread only and is restored on drop.
            let old_err_mode = THREAD_ERROR_MODE(unsafe { GetThreadErrorMode() });
            // SAFETY: Adds `SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX` to the calling thread
            // only so child startup errors never pop a blocking modal dialog; restored on drop.
            unsafe {
                SetThreadErrorMode(
                    old_err_mode | SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX,
                    None,
                )
            }
            .map_err(|_| "无法设置沙箱启动线程错误模式。".to_owned())?;
            let _restore_err = RestoreErrorMode(old_err_mode);

            let (stdin_r, stdin_w) = create_pipe_pair()?;
            let (stdout_r, stdout_w) = create_pipe_pair()?;
            let (stderr_r, stderr_w) = create_pipe_pair()?;

            let mut attr_size = 0usize;
            // SAFETY: Size probe for a 1-entry attribute list.
            let _ = unsafe { InitializeProcThreadAttributeList(None, 1, None, &mut attr_size) };
            let mut attr_mem = vec![0usize; attr_size.div_ceil(std::mem::size_of::<usize>())];
            let attr_ptr = LPPROC_THREAD_ATTRIBUTE_LIST(attr_mem.as_mut_ptr().cast());
            // SAFETY: `attr_mem` has the required byte capacity and alignment.
            unsafe { InitializeProcThreadAttributeList(Some(attr_ptr), 1, None, &mut attr_size) }
                .map_err(|e| format!("无法初始化沙箱进程属性表：{e}"))?;
            let attributes = ProcAttributes {
                ptr: attr_ptr,
                _memory: attr_mem,
            };

            let inherit_handles = [
                HANDLE(stdin_r.as_raw_handle()),
                HANDLE(stdout_w.as_raw_handle()),
                HANDLE(stderr_w.as_raw_handle()),
            ];
            // SAFETY: `inherit_handles` stays live until after `CreateProcessAsUserW`.
            unsafe {
                UpdateProcThreadAttribute(
                    attributes.ptr,
                    0,
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                    Some(inherit_handles.as_ptr().cast()),
                    std::mem::size_of_val(&inherit_handles),
                    None,
                    None,
                )
            }
            .map_err(|e| format!("无法限定沙箱子进程继承句柄列表：{e}"))?;

            let mut startup = STARTUPINFOEXW {
                lpAttributeList: attributes.ptr,
                ..Default::default()
            };
            startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup.StartupInfo.hStdInput = inherit_handles[0];
            startup.StartupInfo.hStdOutput = inherit_handles[1];
            startup.StartupInfo.hStdError = inherit_handles[2];

            let mut info = PROCESS_INFORMATION::default();
            let info = cst_os::process::with_spawn_inheritance_lock(move || {
                // Move the child ends into this scope so every return closes them under the lock.
                let _child_ends = (stdin_r, stdout_w, stderr_w);
                // SAFETY: The token, strings, env, list and handles stay live through process creation.
                unsafe {
                    for handle in inherit_handles {
                        SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT)
                            .map_err(|e| format!("无法设置沙箱子进程管道句柄继承：{e}"))?;
                    }
                    CreateProcessAsUserW(
                        Some(HANDLE(token.as_raw_handle())),
                        PCWSTR(application.as_ptr()),
                        Some(PWSTR(cmd_wide.as_mut_ptr())),
                        None,
                        None,
                        true,
                        CREATE_SUSPENDED
                            | CREATE_NO_WINDOW
                            | CREATE_NEW_PROCESS_GROUP
                            | CREATE_UNICODE_ENVIRONMENT
                            | EXTENDED_STARTUPINFO_PRESENT,
                        Some(env_block.as_ptr().cast()),
                        PCWSTR(cwd_wide.as_ptr()),
                        &startup.StartupInfo,
                        &mut info,
                    )
                    .map_err(|e| format!("无法以受限令牌启动沙箱子进程：{e}"))?;
                }
                Ok::<_, String>(info)
            })?;

            // SAFETY: `CreateProcessAsUserW` transferred ownership of the process handle.
            let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess.0) };
            // SAFETY: `CreateProcessAsUserW` transferred ownership of the primary thread handle.
            let thread = unsafe { OwnedHandle::from_raw_handle(info.hThread.0) };

            // SAFETY: Process is still suspended; bind to Job Object before running any user code.
            if let Err(e) = unsafe {
                AssignProcessToJobObject(
                    HANDLE(job.as_raw_handle()),
                    HANDLE(process.as_raw_handle()),
                )
            } {
                // SAFETY: Terminates the suspended child before cleanup.
                unsafe {
                    let _ = TerminateProcess(HANDLE(process.as_raw_handle()), 1);
                }
                return Err(format!("无法将沙箱子进程绑定至作业对象：{e}"));
            }

            // SAFETY: Child is bound to the hardened Job Object; resume its primary thread.
            if unsafe { ResumeThread(HANDLE(thread.as_raw_handle())) } == u32::MAX {
                // SAFETY: Terminates the job on resume failure.
                unsafe {
                    let _ = TerminateJobObject(HANDLE(job.as_raw_handle()), 1);
                }
                return Err("无法恢复沙箱子进程主线程。".to_owned());
            }
            drop(thread);

            let owned_temp_cwd = cwd_cleanup.disarm();
            Ok(Self {
                job: Some(job),
                process: Some(process),
                pid: info.dwProcessId,
                temp_cwd: owned_temp_cwd,
                stdin: Some(File::from(stdin_w)),
                stdout: Some(File::from(stdout_r)),
                stderr: Some(File::from(stderr_r)),
            })
        }

        pub(super) fn terminate_and_wait(&self, wait_ms: u32) {
            if let Some(job) = &self.job {
                // SAFETY: `job` is an owned live Job Object handle.
                unsafe {
                    let _ = TerminateJobObject(HANDLE(job.as_raw_handle()), 1);
                }
            }
            if let Some(process) = &self.process {
                // SAFETY: `process` is an owned live process handle.
                unsafe {
                    let _ = WaitForSingleObject(HANDLE(process.as_raw_handle()), wait_ms);
                }
            }
        }

        pub(super) fn wait_exit(&self, wait_ms: u32) -> Option<u32> {
            let process = self.process.as_ref()?;
            let handle = HANDLE(process.as_raw_handle());
            // SAFETY: `handle` is a live owned process handle.
            if unsafe { WaitForSingleObject(handle, wait_ms) } != WAIT_OBJECT_0 {
                return None;
            }
            let mut code = 0u32;
            // SAFETY: `handle` is signalled and `code` is writable.
            unsafe { GetExitCodeProcess(handle, &mut code) }.ok()?;
            Some(code)
        }
    }

    impl Drop for WindowsSandboxProcess {
        fn drop(&mut self) {
            // Synchronous teardown only (never calls `block_on`).
            self.stdin.take();
            self.stdout.take();
            self.stderr.take();
            if let Some(job) = self.job.take() {
                // SAFETY: Explicitly terminates the job before closing its handle.
                unsafe {
                    let _ = TerminateJobObject(HANDLE(job.as_raw_handle()), 1);
                }
                drop(job);
            }
            if let Some(process) = self.process.take() {
                // SAFETY: Brief synchronous wait lets the OS release directory handles.
                unsafe {
                    let _ = WaitForSingleObject(HANDLE(process.as_raw_handle()), 200);
                }
                drop(process);
            }
            remove_temp_dir_sync(&self.temp_cwd);
        }
    }

    #[cfg(test)]
    pub(super) fn query_process_integrity_rid(pid: u32) -> Result<u32, String> {
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        // SAFETY: Standard query-only process open by PID.
        let raw_proc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
            .map_err(|e| format!("OpenProcess({pid}) failed: {e}"))?;
        // SAFETY: `OpenProcess` returned an owned handle.
        let proc_h = unsafe { OwnedHandle::from_raw_handle(raw_proc.0) };
        let mut raw_tok = HANDLE::default();
        // SAFETY: `proc_h` is live and `raw_tok` is writable.
        unsafe { OpenProcessToken(HANDLE(proc_h.as_raw_handle()), TOKEN_QUERY, &mut raw_tok) }
            .map_err(|e| format!("OpenProcessToken({pid}) failed: {e}"))?;
        // SAFETY: `OpenProcessToken` returned an owned token handle.
        let tok = unsafe { OwnedHandle::from_raw_handle(raw_tok.0) };
        query_token_integrity_rid(HANDLE(tok.as_raw_handle()))
    }

    #[cfg(test)]
    pub(super) fn test_build_env_block(config: &SandboxConfig, temp_dir: &Path) -> Vec<u16> {
        build_sandbox_env_block(config, temp_dir).expect("build env block")
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn sandbox_env_strips_sensitive_vars_and_pins_temp() {
        let sys_dir = cst_os::system_directory().expect("system_dir");
        let ps_exe = crate::ps_common::resolve_powershell_51().expect("ps51");
        let temp_dir = std::env::temp_dir().join("cst-pwsh-env-test");
        let mut cfg = SandboxConfig::new(ps_exe, vec![], sys_dir.clone());
        cfg.extra_env.push((
            "PSModulePath".to_owned(),
            sys_dir
                .join(r"WindowsPowerShell\v1.0\Modules")
                .into_os_string(),
        ));
        let block = windows_impl::test_build_env_block(&cfg, &temp_dir);
        let vars: Vec<String> = block
            .split(|&u| u == 0)
            .filter(|s| !s.is_empty())
            .map(String::from_utf16_lossy)
            .collect();
        assert!(vars.iter().any(|v| v.starts_with("SystemRoot=")));
        assert!(vars.iter().any(|v| v.starts_with("WINDIR=")));
        assert!(
            vars.iter()
                .any(|v| v == &format!("TEMP={}", temp_dir.display()))
        );
        assert!(
            vars.iter()
                .any(|v| v == &format!("TMP={}", temp_dir.display()))
        );
        assert!(
            vars.iter()
                .all(|v| !v.to_ascii_uppercase().starts_with("CST_"))
        );
        assert!(
            vars.iter()
                .all(|v| !v.to_ascii_uppercase().starts_with("PI_"))
        );
        assert!(
            vars.iter()
                .all(|v| !v.to_ascii_uppercase().starts_with("HTTP_PROXY="))
        );
        assert!(
            vars.iter()
                .all(|v| !v.to_ascii_uppercase().starts_with("HTTPS_PROXY="))
        );
    }

    #[test]
    fn locked_readonly_file_blocks_concurrent_write_until_drop() {
        let dir = std::env::temp_dir().join(format!("cst-lock-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("script.ps1");
        std::fs::write(&file, b"Write-Output ok").unwrap();

        let (lock, final_path, bytes) =
            open_locked_readonly_file(&file, Some(&dir), 1024 * 1024).unwrap();
        assert_eq!(bytes, b"Write-Output ok");
        assert!(final_path.ends_with("script.ps1"));
        // Concurrent read succeeds, concurrent write fails with sharing violation.
        assert!(std::fs::read(&file).is_ok());
        assert!(std::fs::OpenOptions::new().write(true).open(&file).is_err());

        drop(lock);
        // After lock release, write succeeds again.
        assert!(std::fs::write(&file, b"updated").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn spawned_powershell_is_non_admin_medium_il_and_cannot_spawn_child() {
        let Some(ps_exe) = crate::ps_common::resolve_powershell_51() else {
            return;
        };
        let sys_dir = cst_os::system_directory().expect("system_dir");
        let script = r#"
$id = [Security.Principal.WindowsIdentity]::GetCurrent()
$pr = [Security.Principal.WindowsPrincipal]::new($id)
$isAdmin = $pr.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
$childBlocked = $false
try {
    $p = [Diagnostics.Process]::Start('cmd.exe', '/c exit 0')
    $p.WaitForExit()
} catch {
    $childBlocked = $true
}
Write-Output ("IS_ADMIN=" + $isAdmin)
Write-Output ("CHILD_BLOCKED=" + $childBlocked)
Write-Output ("TEMP=" + $env:TEMP)
Start-Sleep -Milliseconds 150
"#;
        let mut cfg = SandboxConfig::new(
            ps_exe,
            vec![
                OsString::from("-NoProfile"),
                OsString::from("-NonInteractive"),
                OsString::from("-NoLogo"),
                OsString::from("-Command"),
                OsString::from(script),
            ],
            sys_dir.clone(),
        );
        cfg.extra_env.push((
            "PSModulePath".to_owned(),
            sys_dir
                .join(r"WindowsPowerShell\v1.0\Modules")
                .into_os_string(),
        ));

        let mut proc = SandboxProcess::spawn(&cfg).expect("spawn sandboxed ps51");
        let child_il = windows_impl::query_process_integrity_rid(proc.pid())
            .expect("query child integrity level");
        assert!(
            child_il <= SECURITY_MANDATORY_MEDIUM_RID,
            "expected <= Medium IL (0x2000), got 0x{child_il:x}"
        );

        let (stdin, mut stdout, mut stderr) = proc.take_stdio().expect("stdio");
        drop(stdin);
        let mut out = String::new();
        let mut err = String::new();
        stdout.read_to_string(&mut out).unwrap();
        stderr.read_to_string(&mut err).unwrap();
        let exit_code = proc.wait_exit(10_000).expect("child exited");
        assert_eq!(exit_code, 0, "stderr={err}, stdout={out}");
        assert!(out.contains("IS_ADMIN=False"), "stdout={out}");
        assert!(out.contains("CHILD_BLOCKED=True"), "stdout={out}");
        let temp = out
            .lines()
            .find_map(|l| l.strip_prefix("TEMP="))
            .expect("TEMP");
        assert!(temp.contains("cst-pwsh-") && Path::new(temp).is_dir());
        drop(proc);
        assert!(!Path::new(temp).exists(), "sandbox directory leaked");
    }
}
