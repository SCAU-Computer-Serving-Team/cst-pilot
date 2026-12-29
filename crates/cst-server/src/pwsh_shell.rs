//! Managed launcher and PID/handle tracker for the built-in Pwsh7 terminal (`cst-pwsh.exe --shell`).

use std::path::Path;
use std::sync::{Arc, Mutex};

use http::StatusCode;

pub const MAX_CONCURRENT_SHELLS: usize = 8;

/// Console font candidate for standalone `conhost.exe` `/shell` windows (`DESIGN.md` §2.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellConsoleFontCandidate {
    pub request_face: &'static str,
    pub accepted_faces: &'static [&'static str],
}

/// Priority 1: sans-serif CJK monospace fonts with built-in Chinese glyphs, falling back to
/// system `SimHei` (`黑体`) so Chinese Windows `conhost.exe` never falls back to `SimSun` (`宋体`)
/// under GDI single-font selection (`DESIGN.md` §2.3, aligned with `tools/cst-pwsh/src/ShellHost.cs`).
pub const PREFERRED_CJK_CONSOLE_FONTS: &[ShellConsoleFontCandidate] = &[
    ShellConsoleFontCandidate {
        request_face: "Sarasa Term SC",
        accepted_faces: &["Sarasa Term SC", "更纱黑体 Term SC"],
    },
    ShellConsoleFontCandidate {
        request_face: "Sarasa Fixed SC",
        accepted_faces: &["Sarasa Fixed SC", "更纱黑体 Fixed SC"],
    },
    ShellConsoleFontCandidate {
        request_face: "Sarasa Mono SC",
        accepted_faces: &["Sarasa Mono SC", "更纱黑体 Mono SC"],
    },
    ShellConsoleFontCandidate {
        request_face: "Sarasa Term CL",
        accepted_faces: &["Sarasa Term CL", "更纱黑体 Term CL"],
    },
    ShellConsoleFontCandidate {
        request_face: "Maple Mono NF CN",
        accepted_faces: &["Maple Mono NF CN"],
    },
    ShellConsoleFontCandidate {
        request_face: "Maple Mono SC NF",
        accepted_faces: &["Maple Mono SC NF"],
    },
    ShellConsoleFontCandidate {
        request_face: "Maple Mono CN",
        accepted_faces: &["Maple Mono CN"],
    },
    ShellConsoleFontCandidate {
        request_face: "LXGW WenKai Mono",
        accepted_faces: &["LXGW WenKai Mono", "霞鹜文楷等宽"],
    },
    ShellConsoleFontCandidate {
        request_face: "YaHei Consolas Hybrid",
        accepted_faces: &["YaHei Consolas Hybrid"],
    },
    ShellConsoleFontCandidate {
        request_face: "Noto Sans Mono CJK SC",
        accepted_faces: &["Noto Sans Mono CJK SC"],
    },
    ShellConsoleFontCandidate {
        request_face: "Source Han Mono SC",
        accepted_faces: &["Source Han Mono SC", "思源等宽 CN"],
    },
    ShellConsoleFontCandidate {
        request_face: "SimHei",
        accepted_faces: &["SimHei", "黑体"],
    },
];

/// Priority 2: Latin-only fallback chain used only on non-Chinese systems lacking both CJK
/// monospace fonts and `SimHei` (`DESIGN.md` §2.3).
pub const FALLBACK_LATIN_CONSOLE_FONTS: &[ShellConsoleFontCandidate] = &[
    ShellConsoleFontCandidate {
        request_face: "JetBrainsMonoNL NFM",
        accepted_faces: &["JetBrainsMonoNL NFM"],
    },
    ShellConsoleFontCandidate {
        request_face: "JetBrains Mono",
        accepted_faces: &["JetBrains Mono"],
    },
    ShellConsoleFontCandidate {
        request_face: "Cascadia Mono",
        accepted_faces: &["Cascadia Mono"],
    },
    ShellConsoleFontCandidate {
        request_face: "Consolas",
        accepted_faces: &["Consolas"],
    },
];

/// Resolved `/shell` console font choice and whether session GDI needs bundled Latin TTF files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedShellConsoleFont {
    pub face_name: &'static str,
    pub needs_bundled_latin_registration: bool,
}

/// Resolves the standalone `conhost.exe` `/shell` font chain (`DESIGN.md` §2.3):
/// 1. Installed sans-serif CJK monospace font with native Chinese glyphs;
/// 2. System `SimHei` (`黑体`) fallback on Chinese Windows;
/// 3. Bundled `JetBrainsMonoNL NFM` (or installed Latin monospace fallback) only when no CJK font
///    or `SimHei` is available on the host.
pub fn resolve_shell_console_font<S: AsRef<str>>(
    installed_faces: &[S],
    bundled_latin_available: bool,
) -> ResolvedShellConsoleFont {
    let has_face = |candidate: &ShellConsoleFontCandidate| {
        installed_faces.iter().any(|face| {
            let trimmed = face.as_ref().trim();
            candidate
                .accepted_faces
                .iter()
                .any(|accepted| trimmed.eq_ignore_ascii_case(accepted))
        })
    };

    if let Some(cjk) = PREFERRED_CJK_CONSOLE_FONTS.iter().find(|c| has_face(c)) {
        return ResolvedShellConsoleFont {
            face_name: cjk.request_face,
            needs_bundled_latin_registration: false,
        };
    }

    let primary_latin = &FALLBACK_LATIN_CONSOLE_FONTS[0];
    if has_face(primary_latin) {
        return ResolvedShellConsoleFont {
            face_name: primary_latin.request_face,
            needs_bundled_latin_registration: false,
        };
    }
    if bundled_latin_available {
        return ResolvedShellConsoleFont {
            face_name: primary_latin.request_face,
            needs_bundled_latin_registration: true,
        };
    }

    if let Some(latin) = FALLBACK_LATIN_CONSOLE_FONTS
        .iter()
        .skip(1)
        .find(|c| has_face(c))
    {
        return ResolvedShellConsoleFont {
            face_name: latin.request_face,
            needs_bundled_latin_registration: false,
        };
    }

    ResolvedShellConsoleFont {
        face_name: "Consolas",
        needs_bundled_latin_registration: false,
    }
}

#[derive(Debug, Clone)]
pub struct ShellLaunchResult {
    pub pid: u32,
    pub active_shells: usize,
    pub elevated: bool,
}

pub type ShellLauncherFn = Arc<dyn Fn(&Path) -> Result<u32, String> + Send + Sync>;

struct TrackedShell {
    pid: u32,
    #[cfg(windows)]
    handle: Option<std::os::windows::io::OwnedHandle>,
}

impl TrackedShell {
    fn is_alive(&self) -> bool {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
            use windows::Win32::System::Threading::WaitForSingleObject;

            if let Some(ref handle) = self.handle {
                let raw = HANDLE(handle.as_raw_handle());
                // SAFETY: `handle` is an owned live process handle.
                // Only a signalled process is known to have exited.
                return unsafe { WaitForSingleObject(raw, 0) } != WAIT_OBJECT_0;
            }
            true
        }
        #[cfg(not(windows))]
        {
            let _ = self.pid;
            true
        }
    }

    fn terminate(&self) -> bool {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows::Win32::Foundation::HANDLE;
            use windows::Win32::System::Threading::{TerminateProcess, WaitForSingleObject};

            if let Some(ref handle) = self.handle {
                let raw = HANDLE(handle.as_raw_handle());
                // SAFETY: `handle` is an owned process handle with PROCESS_TERMINATE rights.
                unsafe {
                    let _ = TerminateProcess(raw, 0);
                    return WaitForSingleObject(raw, 500)
                        == windows::Win32::Foundation::WAIT_OBJECT_0;
                }
            }
        }
        true // Injected launchers have no process handle.
    }
}

pub struct PwshShellTracker {
    shells: Mutex<Vec<TrackedShell>>,
    custom_launcher: Option<ShellLauncherFn>,
    #[cfg(windows)]
    registered_fonts: Mutex<Vec<std::path::PathBuf>>,
}

impl PwshShellTracker {
    pub fn new(custom_launcher: Option<ShellLauncherFn>) -> Self {
        Self {
            shells: Mutex::new(Vec::new()),
            custom_launcher,
            #[cfg(windows)]
            registered_fonts: Mutex::new(Vec::new()),
        }
    }

    /// Prunes exited shell windows and returns the current live count.
    pub fn active_count(&self) -> usize {
        let mut guard = self.shells.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(TrackedShell::is_alive);
        let len = guard.len();
        if len == 0 {
            self.release_registered_fonts();
        }
        len
    }

    /// Returns a human-readable unavailability reason if the concurrency limit is reached.
    pub fn blocked_reason(active: usize) -> Option<String> {
        if active >= MAX_CONCURRENT_SHELLS {
            Some(format!(
                "已达到同时打开 {MAX_CONCURRENT_SHELLS} 个内置Pwsh7 终端的上限，请先关闭部分窗口。"
            ))
        } else {
            None
        }
    }

    /// Launches a standalone empty built-in Pwsh7 console window (`cst-pwsh.exe --shell`).
    pub fn launch(
        &self,
        kit_root: &Path,
        elevated: bool,
    ) -> Result<ShellLaunchResult, (StatusCode, &'static str, String)> {
        let mut guard = self.shells.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(TrackedShell::is_alive);
        if guard.len() >= MAX_CONCURRENT_SHELLS {
            return Err((
                StatusCode::TOO_MANY_REQUESTS,
                "shell_limit_reached",
                format!(
                    "最多同时打开 {MAX_CONCURRENT_SHELLS} 个内置Pwsh7 终端窗口，请先关闭部分窗口后再试。"
                ),
            ));
        }

        if let Some(ref custom) = self.custom_launcher {
            let pid = custom(kit_root).map_err(|msg| {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "pwsh_shell_launch_failed",
                    msg,
                )
            })?;
            guard.push(TrackedShell {
                pid,
                #[cfg(windows)]
                handle: None,
            });
            return Ok(ShellLaunchResult {
                pid,
                active_shells: guard.len(),
                elevated,
            });
        }

        let verified = cst_kit::pwsh::verify_pwsh_runtime(kit_root).map_err(|msg| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "pwsh_runtime_unavailable",
                msg,
            )
        })?;

        self.ensure_bundled_fonts_registered(kit_root);

        let tracked = match spawn_builtin_shell_window(&verified.exe_path, kit_root) {
            Ok(tracked) => tracked,
            Err(msg) => {
                if guard.is_empty() {
                    self.release_registered_fonts();
                }
                return Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "pwsh_shell_launch_failed",
                    msg,
                ));
            }
        };
        let pid = tracked.pid;
        guard.push(tracked);
        Ok(ShellLaunchResult {
            pid,
            active_shells: guard.len(),
            elevated,
        })
    }

    /// Closes all live tracked built-in Pwsh7 terminal windows.
    pub fn close_all(&self) -> Result<usize, usize> {
        self.close_with(TrackedShell::terminate)
    }

    fn close_with(&self, terminate: impl Fn(&TrackedShell) -> bool) -> Result<usize, usize> {
        let mut guard = self.shells.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(TrackedShell::is_alive);
        let active = guard.len();
        guard.retain(|shell| !terminate(shell));
        if guard.is_empty() {
            self.release_registered_fonts();
            Ok(active)
        } else {
            Err(guard.len())
        }
    }

    fn ensure_bundled_fonts_registered(&self, kit_root: &Path) {
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows::Win32::Graphics::Gdi::AddFontResourceW;
            use windows::core::PCWSTR;

            let Ok(layout) = cst_os::KitLayout::new(kit_root) else {
                return;
            };
            let fonts_dir = cst_os::strip_windows_verbatim_prefix(&layout.fonts_dir());
            let candidates: Vec<std::path::PathBuf> = [
                "JetBrainsMonoNLNerdFontMono-Regular.ttf",
                "JetBrainsMono-Regular.ttf",
            ]
            .into_iter()
            .map(|file_name| fonts_dir.join(file_name))
            .filter(|candidate| candidate.is_file())
            .collect();
            if candidates.is_empty() {
                return;
            }

            // `DESIGN.md` §2.3: register bundled Latin-only `JetBrainsMonoNL NFM` in session GDI
            // only on non-Chinese hosts that lack both CJK monospace fonts and system `SimHei`.
            let installed_faces = enumerate_installed_gdi_faces();
            let resolved = resolve_shell_console_font(&installed_faces, true);
            if !resolved.needs_bundled_latin_registration {
                return;
            }

            let mut reg = self
                .registered_fonts
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for candidate in candidates {
                if reg.iter().any(|p| p == &candidate) {
                    continue;
                }
                let mut wide: Vec<u16> = candidate.as_os_str().encode_wide().collect();
                if wide.contains(&0) {
                    continue;
                }
                wide.push(0);
                // SAFETY: `wide` is NUL-terminated UTF-16 pointing to a verified bundled TTF.
                // `AddFontResourceW` registers the font only in the current Windows session's GDI
                // table (zero registry or system-disk writes) so `conhost.exe` can load it.
                let added = unsafe { AddFontResourceW(PCWSTR(wide.as_ptr())) };
                if added > 0 {
                    reg.push(candidate);
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = kit_root;
        }
    }

    fn release_registered_fonts(&self) {
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows::Win32::Graphics::Gdi::RemoveFontResourceW;
            use windows::core::PCWSTR;

            let mut reg = self
                .registered_fonts
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for path in reg.drain(..) {
                let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
                if wide.contains(&0) {
                    continue;
                }
                wide.push(0);
                // SAFETY: Each path came from a prior successful `AddFontResourceW` call.
                unsafe {
                    let _ = RemoveFontResourceW(PCWSTR(wide.as_ptr()));
                }
            }
        }
    }
}

impl Drop for PwshShellTracker {
    fn drop(&mut self) {
        self.release_registered_fonts();
    }
}

#[test]
fn close_only_forgets_confirmed_exits() {
    let tracker = PwshShellTracker::new(Some(Arc::new(|_| Ok(17))));
    tracker.launch(Path::new("."), false).unwrap();
    assert_eq!(tracker.close_with(|_| false), Err(1));
    assert_eq!(tracker.active_count(), 1);
    assert_eq!(tracker.close_all(), Ok(1));
    assert_eq!(tracker.close_all(), Ok(0));
}

#[test]
fn t23_shell_console_font_prefers_cjk_falls_back_to_simhei_and_latin_only_on_non_cjk() {
    assert_eq!(
        PREFERRED_CJK_CONSOLE_FONTS.last().map(|c| c.request_face),
        Some("SimHei")
    );
    assert!(
        PREFERRED_CJK_CONSOLE_FONTS
            .last()
            .is_some_and(|c| c.accepted_faces.contains(&"黑体"))
    );
    assert_eq!(
        FALLBACK_LATIN_CONSOLE_FONTS[0].request_face,
        "JetBrainsMonoNL NFM"
    );

    // 1. Sans-serif CJK monospace wins over SimHei and Latin fonts without registering bundled TTF.
    assert_eq!(
        resolve_shell_console_font(&["Consolas", "SimHei", "Sarasa Term SC"], true),
        ResolvedShellConsoleFont {
            face_name: "Sarasa Term SC",
            needs_bundled_latin_registration: false,
        }
    );
    assert_eq!(
        resolve_shell_console_font(&["更纱黑体 Mono SC", "黑体"], true),
        ResolvedShellConsoleFont {
            face_name: "Sarasa Mono SC",
            needs_bundled_latin_registration: false,
        }
    );
    assert_eq!(
        resolve_shell_console_font(&["思源等宽 CN", "SimHei"], true),
        ResolvedShellConsoleFont {
            face_name: "Source Han Mono SC",
            needs_bundled_latin_registration: false,
        }
    );

    // 2. Chinese Windows without third-party CJK monospace falls back to SimHei / 黑体.
    assert_eq!(
        resolve_shell_console_font(&["Consolas", "Cascadia Mono", "SimHei"], true),
        ResolvedShellConsoleFont {
            face_name: "SimHei",
            needs_bundled_latin_registration: false,
        }
    );
    assert_eq!(
        resolve_shell_console_font(&["Consolas", "黑体"], true),
        ResolvedShellConsoleFont {
            face_name: "SimHei",
            needs_bundled_latin_registration: false,
        }
    );

    // 3. Non-Chinese Windows lacking both CJK monospace and SimHei falls back to bundled JetBrainsMonoNL NFM.
    assert_eq!(
        resolve_shell_console_font(&["Consolas", "Cascadia Mono"], true),
        ResolvedShellConsoleFont {
            face_name: "JetBrainsMonoNL NFM",
            needs_bundled_latin_registration: true,
        }
    );
    assert_eq!(
        resolve_shell_console_font(&["JetBrainsMonoNL NFM", "Consolas"], true),
        ResolvedShellConsoleFont {
            face_name: "JetBrainsMonoNL NFM",
            needs_bundled_latin_registration: false,
        }
    );
    assert_eq!(
        resolve_shell_console_font(&["Consolas", "Cascadia Mono"], false),
        ResolvedShellConsoleFont {
            face_name: "Cascadia Mono",
            needs_bundled_latin_registration: false,
        }
    );
    let empty: [&str; 0] = [];
    assert_eq!(
        resolve_shell_console_font(&empty, false),
        ResolvedShellConsoleFont {
            face_name: "Consolas",
            needs_bundled_latin_registration: false,
        }
    );
}

#[cfg(windows)]
fn enumerate_installed_gdi_faces() -> Vec<String> {
    use std::collections::BTreeSet;
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DEFAULT_CHARSET, DeleteDC, EnumFontFamiliesExW, LOGFONTW, TEXTMETRICW,
    };

    unsafe extern "system" fn collect_face(
        lf: *const LOGFONTW,
        _tm: *const TEXTMETRICW,
        _font_type: u32,
        lparam: LPARAM,
    ) -> i32 {
        if lf.is_null() || lparam.0 == 0 {
            return 1;
        }
        // SAFETY: `lparam` points to the caller's live `BTreeSet<String>` for the duration of
        // `EnumFontFamiliesExW`, and `lf` is a valid pointer provided by Windows GDI.
        let faces = unsafe { &mut *(lparam.0 as *mut BTreeSet<String>) };
        // SAFETY: `lf` is non-null and points to an initialized `LOGFONTW` from GDI.
        let raw = unsafe { &(*lf).lfFaceName };
        let len = raw.iter().position(|&ch| ch == 0).unwrap_or(raw.len());
        let name = String::from_utf16_lossy(&raw[..len]);
        if !name.is_empty() && !name.starts_with('@') {
            faces.insert(name);
        }
        1
    }

    let mut faces = BTreeSet::new();
    // SAFETY: `CreateCompatibleDC(None)` creates a memory DC compatible with the screen;
    // `EnumFontFamiliesExW` invokes `collect_face` synchronously before `faces` leaves scope;
    // `DeleteDC` frees the temporary DC before returning.
    unsafe {
        let hdc = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return Vec::new();
        }
        let logfont = LOGFONTW {
            lfCharSet: DEFAULT_CHARSET,
            ..Default::default()
        };
        let lparam = LPARAM(std::ptr::from_mut(&mut faces) as isize);
        let _ = EnumFontFamiliesExW(hdc, &logfont, Some(collect_face), lparam, 0);
        let _ = DeleteDC(hdc);
    }
    faces.into_iter().collect()
}

#[cfg(windows)]
fn spawn_builtin_shell_window(exe_path: &Path, kit_root: &Path) -> Result<TrackedShell, String> {
    use std::ffi::{OsStr, OsString};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};

    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        CREATE_NEW_CONSOLE, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, PROCESS_INFORMATION,
        STARTUPINFOW,
    };
    use windows::core::{PCWSTR, PWSTR};

    fn wide(value: &OsStr) -> Result<Vec<u16>, String> {
        let mut units: Vec<u16> = value.encode_wide().collect();
        if units.contains(&0) {
            return Err("启动参数包含非法空字符。".into());
        }
        units.push(0);
        Ok(units)
    }

    let clean_exe = cst_os::strip_windows_verbatim_prefix(exe_path);
    let system_dir = cst_os::system_directory()?;
    let env_entries = cst_kit::ps_common::read_shell_env(&system_dir, kit_root)?;

    // Start shell in the user's profile directory (outside kit_root so updates are never locked by CWD).
    let work_dir = env_entries
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("USERPROFILE"))
        .map(|(_, v)| std::path::PathBuf::from(v))
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| cst_os::strip_windows_verbatim_prefix(&system_dir));

    let env_block = encode_env_block(env_entries);
    let app_w = wide(clean_exe.as_os_str())?;
    let mut cmd_os = OsString::from("\"");
    cmd_os.push(clean_exe.as_os_str());
    cmd_os.push("\" --shell");
    let mut cmd_w = wide(&cmd_os)?;
    let cwd_w = wide(work_dir.as_os_str())?;

    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();

    // SAFETY: All wide strings and environment block remain live for the duration of `CreateProcessW`.
    unsafe {
        CreateProcessW(
            PCWSTR(app_w.as_ptr()),
            Some(PWSTR(cmd_w.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NEW_CONSOLE | CREATE_UNICODE_ENVIRONMENT,
            Some(env_block.as_ptr().cast()),
            PCWSTR(cwd_w.as_ptr()),
            &startup,
            &mut info,
        )
        .map_err(|e| format!("无法打开内置Pwsh7 终端：{e}"))?;
        let _ = CloseHandle(info.hThread);
        let handle = OwnedHandle::from_raw_handle(info.hProcess.0);
        Ok(TrackedShell {
            pid: info.dwProcessId,
            handle: Some(handle),
        })
    }
}

#[cfg(windows)]
fn encode_env_block(mut entries: Vec<(String, std::ffi::OsString)>) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    entries.sort_by_key(|(k, _)| k.to_uppercase().encode_utf16().collect::<Vec<_>>());
    let mut block = Vec::new();
    for (k, v) in entries {
        block.extend(k.encode_utf16());
        block.push(b'=' as u16);
        block.extend(v.encode_wide());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

#[cfg(not(windows))]
fn spawn_builtin_shell_window(_exe_path: &Path, _kit_root: &Path) -> Result<TrackedShell, String> {
    Err("内置Pwsh7 终端仅支持 Windows。".into())
}
