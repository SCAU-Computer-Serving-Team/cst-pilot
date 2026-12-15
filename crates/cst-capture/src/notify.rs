#![cfg_attr(not(windows), allow(dead_code))]

//! Native Windows notification delivery for Dual-Ctrl quick captures.
//!
//! - Plan A (primary): WinRT `ToastNotificationManager` using per-user HKCU AUMID registration
//!   (`CSTPilot.Desktop`), per-notification isolated hero thumbnail (written via pinned directory
//!   handles with `FileIdentity` and reparse-point checks), default Windows notification chime,
//!   and click activation (focus desktop PID or open verified loopback Web URL).
//! - Plan B (fallback): Win32 `Shell_NotifyIconW` balloon notification with default chime and
//!   click activation if WinRT Toast fails on a restricted environment.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use cst_os::{DirectoryLease, FileIdentity, Storage};

const NOTIFY_CACHE_SUBDIR: &str = "notify-cache";
const EMBEDDED_APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/app-icon.png");
static NOTICE_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Activation target invoked when the user clicks a Windows quick-capture notification.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum NoticeActivation {
    #[default]
    None,
    /// Raises the desktop GUI window owned by `pid`.
    FocusPid(u32),
    /// Opens/focuses a verified local loopback CST Pilot Web URL (`http://127.0.0.1:<port>/...`).
    OpenUrl(String),
}

/// Payload for a Windows Dual-Ctrl quick-capture notification.
#[derive(Debug, Clone)]
pub struct QuickCaptureNotice {
    pub title: String,
    pub body: String,
    /// Verified in-memory image bytes `(mime_type, raw_bytes)` — avoids re-reading untrusted paths.
    pub thumbnail_bytes: Option<(String, Vec<u8>)>,
    /// Safe parent directory root (e.g. `<kit_root>/.state`) under which `notify-cache/` is pinned.
    pub cache_root: Option<PathBuf>,
    pub activation: NoticeActivation,
}

/// Formats byte size consistently for notification subtitles.
pub fn format_notice_bytes(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        let kb = bytes as f64 / 1024.0;
        if kb < 10.0 {
            format!("{kb:.1} KB")
        } else {
            format!("{} KB", kb.round() as u64)
        }
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Validates that an activation URL is strictly an HTTP loopback URL (`127.0.0.1` or `localhost`).
pub(crate) fn is_trusted_loopback_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.len() > 256 || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let Some(rest) = trimmed.strip_prefix("http://") else {
        return false;
    };
    let host_port = rest.split(['/', '?', '#']).next().unwrap_or("");
    let (host, port) = match host_port.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (host_port, None),
    };
    if host != "127.0.0.1" && !host.eq_ignore_ascii_case("localhost") {
        return false;
    }
    if let Some(p) = port
        && p.parse::<u16>().ok().filter(|&n| n > 0).is_none()
    {
        return false;
    }
    true
}

/// Escapes XML text/attribute content for WinRT Toast payloads.
pub(crate) fn xml_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

/// Converts a local filesystem path into a properly escaped `file:///` URI for WinRT Toast `<image src="...">`.
pub(crate) fn path_to_file_uri(path: &Path) -> Option<String> {
    let stripped = cst_os::strip_windows_verbatim_prefix(path);
    let raw = stripped.to_string_lossy();
    if raw.is_empty() {
        return None;
    }
    let normalized = raw.replace('\\', "/");
    let mut encoded = String::with_capacity(normalized.len() + 16);
    encoded.push_str("file:///");
    for byte in normalized.trim_start_matches('/').as_bytes() {
        match *byte {
            b'%' => encoded.push_str("%25"),
            b' ' => encoded.push_str("%20"),
            b'#' => encoded.push_str("%23"),
            b'?' => encoded.push_str("%3F"),
            b'<' => encoded.push_str("%3C"),
            b'>' => encoded.push_str("%3E"),
            b'"' => encoded.push_str("%22"),
            b if b >= 0x80 => {
                use std::fmt::Write as _;
                let _ = write!(encoded, "%{b:02X}");
            }
            b => encoded.push(b as char),
        }
    }
    Some(encoded)
}

/// Builds the WinRT Toast XML document with optional hero thumbnail and default system sound.
pub(crate) fn build_toast_xml(title: &str, body: &str, thumbnail_uri: Option<&str>) -> String {
    let hero_tag = match thumbnail_uri {
        Some(uri) if !uri.is_empty() => {
            format!(r#"<image placement="hero" src="{}"/>"#, xml_escape(uri))
        }
        _ => String::new(),
    };
    format!(
        concat!(
            r#"<toast activationType="foreground">"#,
            r#"<visual><binding template="ToastGeneric">"#,
            r#"<text>{}</text>"#,
            r#"<text>{}</text>"#,
            r#"{}"#,
            r#"</binding></visual>"#,
            r#"<audio src="ms-winsoundevent:Notification.Default"/>"#,
            r#"</toast>"#,
        ),
        xml_escape(title),
        xml_escape(body),
        hero_tag,
    )
}

struct TempCleanup(PathBuf);
impl Drop for TempCleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Scoped notification file written strictly inside a pinned, symlink-checked directory.
/// Automatically removes itself on drop verifying `FileIdentity` so stale pixels never linger (P1-01).
pub(crate) struct ScopedNotifyFile {
    path: PathBuf,
    lease: DirectoryLease,
    identity: FileIdentity,
}

impl ScopedNotifyFile {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn write_unique(cache_root: &Path, ext: &str, bytes: &[u8]) -> Result<Self, String> {
        let storage = Storage::new(cache_root)?;
        let rel = Path::new(NOTIFY_CACHE_SUBDIR);
        let lease = storage.pin_directory(rel, true)?;
        let leaf = lease.leaf_handle().ok_or("无法锁定通知缓存目录")?;
        let dir = storage.directory(rel, false)?;
        if !lease.leaf_same_handle(&dir)? {
            return Err("通知缓存目录身份发生变化".into());
        }
        let seq = NOTICE_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let file_name = format!("toast-{pid}-{seq}.{ext}");
        let final_path = dir.join(&file_name);
        let (mut file, tmp_path) = cst_os::open_exclusive_temp_file_in_pinned_dir(
            leaf,
            &dir,
            &format!(".{file_name}.tmp"),
        )?;
        let temp_guard = TempCleanup(tmp_path);
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| e.to_string())?;
        let commit = cst_os::commit_open_temp_file_no_overwrite(
            &file,
            leaf,
            &temp_guard.0,
            &final_path,
            file_name.as_ref(),
        );
        drop(file);
        if let Err(err) = &commit
            && temp_guard.0.exists()
        {
            return Err(err.clone());
        }
        drop(temp_guard);
        commit?;
        let identity = FileIdentity::from_path(&final_path)?;
        Ok(Self {
            path: final_path,
            lease,
            identity,
        })
    }
}

impl Drop for ScopedNotifyFile {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let (Some(leaf), Some(name)) = (self.lease.leaf_handle(), self.path.file_name()) {
            let _ = cst_os::fs_safe::remove_entry_in_pinned_dir(leaf, name, Some(&self.identity));
        }
        #[cfg(not(windows))]
        if let Some(parent) = self.path.parent()
            && self.lease.leaf_same_handle(parent).unwrap_or(false)
            && std::fs::symlink_metadata(&self.path).is_ok_and(|m| m.is_file())
            && FileIdentity::from_path(&self.path).is_ok_and(|id| id == self.identity)
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Safely materializes the embedded app icon inside a pinned directory (never follows symlinks/junctions).
pub(crate) fn materialize_safe_app_icon(cache_root: &Path) -> Result<PathBuf, String> {
    let storage = Storage::new(cache_root)?;
    let rel = Path::new(NOTIFY_CACHE_SUBDIR);
    let lease = storage.pin_directory(rel, true)?;
    let leaf = lease.leaf_handle().ok_or("无法锁定图标缓存目录")?;
    let dir = storage.directory(rel, false)?;
    if !lease.leaf_same_handle(&dir)? {
        return Err("图标缓存目录身份发生变化".into());
    }
    let name = "cst-pilot-app-icon.png";
    let final_path = dir.join(name);
    if let Some((_file, _id, len)) =
        cst_os::try_open_read_in_pinned_dir(leaf, &final_path, name.as_ref())?
        && len == EMBEDDED_APP_ICON_PNG.len() as u64
    {
        return Ok(cst_os::strip_windows_verbatim_prefix(&final_path));
    }
    // Existing symlink/stale/size-mismatched file: reject symlinks cleanly; only replace regular verified files.
    if let Ok(meta) = std::fs::symlink_metadata(&final_path) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err("拒绝覆盖非普通图标缓存文件".into());
        }
        let id = FileIdentity::from_path(&final_path)?;
        #[cfg(windows)]
        let _ = cst_os::fs_safe::remove_entry_in_pinned_dir(leaf, name.as_ref(), Some(&id));
        #[cfg(not(windows))]
        {
            let _ = id;
            let _ = std::fs::remove_file(&final_path);
        }
    }
    let seq = NOTICE_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let (mut file, tmp_path) = cst_os::open_exclusive_temp_file_in_pinned_dir(
        leaf,
        &dir,
        &format!(".app-icon-{seq}.tmp"),
    )?;
    let temp_guard = TempCleanup(tmp_path);
    file.write_all(EMBEDDED_APP_ICON_PNG)
        .and_then(|()| file.sync_all())
        .map_err(|e| e.to_string())?;
    let commit = cst_os::commit_open_temp_file_no_overwrite(
        &file,
        leaf,
        &temp_guard.0,
        &final_path,
        name.as_ref(),
    );
    drop(file);
    if let Err(err) = &commit
        && temp_guard.0.exists()
    {
        return Err(err.clone());
    }
    drop(temp_guard);
    commit?;
    Ok(cst_os::strip_windows_verbatim_prefix(&final_path))
}

/// Cleans orphaned `toast-*.{png,jpg}` files inside `<cache_root>/notify-cache` safely via pinned handle.
pub fn prune_orphaned_notify_cache(cache_root: &Path) {
    let Ok(storage) = Storage::new(cache_root) else {
        return;
    };
    let rel = Path::new(NOTIFY_CACHE_SUBDIR);
    let Ok(lease) = storage.pin_directory(rel, false) else {
        return;
    };
    let Some(leaf) = lease.leaf_handle() else {
        return;
    };
    let Ok(dir) = storage.directory(rel, false) else {
        return;
    };
    if !lease.leaf_same_handle(&dir).unwrap_or(false) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let is_managed = name_str.starts_with("toast-")
            && (name_str.ends_with(".png") || name_str.ends_with(".jpg"));
        if !is_managed {
            continue;
        }
        let path = dir.join(&name);
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.file_type().is_symlink() {
            continue;
        }
        let Ok(id) = FileIdentity::from_path(&path) else {
            continue;
        };
        #[cfg(windows)]
        let _ = cst_os::fs_safe::remove_entry_in_pinned_dir(leaf, &name, Some(&id));
        #[cfg(not(windows))]
        {
            let _ = (leaf, id);
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Materializes verified in-memory screenshot bytes into a per-notification isolated PNG/JPEG file
/// suitable for WinRT Toast `<image placement="hero">`.
pub(crate) fn stage_notification_thumbnail(
    cache_root: &Path,
    mime_type: &str,
    raw_bytes: &[u8],
) -> Result<ScopedNotifyFile, String> {
    let mime = mime_type.trim().to_ascii_lowercase();
    if mime == "image/png" && cst_image::ImageFormat::Png.validate_magic(raw_bytes) {
        return ScopedNotifyFile::write_unique(cache_root, "png", raw_bytes);
    }
    if matches!(mime.as_str(), "image/jpeg" | "image/jpg")
        && cst_image::ImageFormat::Jpeg.validate_magic(raw_bytes)
    {
        return ScopedNotifyFile::write_unique(cache_root, "jpg", raw_bytes);
    }
    // WebP or other format: transcode a compact PNG thumbnail in memory and write safely.
    let (rgba, w, h) = cst_image::decode_to_rgba(raw_bytes).map_err(|e| e.to_string())?;
    let png = cst_image::compress_rgba_for_screenshot(
        &rgba,
        w,
        h,
        &cst_image::ScreenshotCompressionConfig {
            preset: cst_image::CompressionPreset::Low,
            format: cst_image::ImageFormat::Png,
            max_edge_px: 1280,
        },
    )
    .map_err(|e| e.to_string())?;
    ScopedNotifyFile::write_unique(cache_root, "png", &png.bytes)
}

/// Registers the process AUMID and per-user HKCU notification identity (best-effort, non-fatal).
pub fn ensure_notification_identity(cache_root: Option<&Path>) {
    #[cfg(windows)]
    win_notify::ensure_identity(cache_root);
    #[cfg(not(windows))]
    let _ = cache_root;
}

/// Enqueues a Windows notification on a persistent background worker (non-blocking).
pub fn show_quick_capture_notification(notice: QuickCaptureNotice) {
    #[cfg(windows)]
    win_notify::enqueue(notice);
    #[cfg(not(windows))]
    let _ = notice;
}

/// Drops all live notification objects and removes their temporary thumbnail files cleanly.
pub fn clear_notification_cache() {
    #[cfg(windows)]
    win_notify::clear_live();
}

#[cfg(windows)]
mod win_notify {
    use std::collections::VecDeque;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::{OnceLock, mpsc};
    use std::time::{Duration, Instant};

    use windows::Data::Xml::Dom::XmlDocument;
    use windows::Foundation::TypedEventHandler;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegSetValueExW,
    };
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
        SetCurrentProcessExplicitAppUserModelID, Shell_NotifyIconW, ShellExecuteW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, HWND_MESSAGE,
        IDI_APPLICATION, LoadIconW, MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SW_SHOWNORMAL,
        TranslateMessage, WM_APP, WNDCLASSW,
    };
    use windows::core::{HSTRING, IInspectable, PCWSTR, h, w};

    use super::{
        NoticeActivation, QuickCaptureNotice, ScopedNotifyFile, build_toast_xml,
        is_trusted_loopback_url, materialize_safe_app_icon, path_to_file_uri,
        stage_notification_thumbnail,
    };

    const CST_PILOT_AUMID: &str = "CSTPilot.Desktop";
    const APP_DISPLAY_NAME: &str = "CST Pilot";
    const MAX_LIVE_TOASTS: usize = 8;
    const LIVE_TOAST_TTL: Duration = Duration::from_secs(120);

    const WM_TRAY_CALLBACK: u32 = WM_APP + 0x41;
    const NIN_BALLOONHIDE: usize = 0x0403;
    const NIN_BALLOONTIMEOUT: usize = 0x0404;
    const NIN_BALLOONUSERCLICK: usize = 0x0405;

    enum WorkerCmd {
        Show(QuickCaptureNotice),
        ClearLive,
    }

    static WORKER_TX: OnceLock<mpsc::Sender<WorkerCmd>> = OnceLock::new();
    static IDENTITY_INIT: OnceLock<()> = OnceLock::new();

    fn to_wide_nul(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain([0]).collect()
    }

    fn copy_wide_trunc(dst: &mut [u16], src: &str) {
        dst.fill(0);
        if dst.is_empty() {
            return;
        }
        let max_chars = dst.len() - 1;
        for (slot, unit) in dst
            .iter_mut()
            .zip(OsStr::new(src).encode_wide().take(max_chars))
        {
            *slot = unit;
        }
    }

    fn default_cache_root() -> PathBuf {
        std::env::var_os("LOCALAPPDATA")
            .map(|d| PathBuf::from(d).join("CSTPilot"))
            .unwrap_or_else(std::env::temp_dir)
    }

    fn perform_activation(activation: &NoticeActivation) {
        match activation {
            NoticeActivation::None => {}
            NoticeActivation::FocusPid(pid) => {
                let _ = crate::screen::bring_pid_window_to_front(*pid);
            }
            NoticeActivation::OpenUrl(url) => {
                if !is_trusted_loopback_url(url) {
                    return;
                }
                let url_w = to_wide_nul(url);
                // SAFETY: Opening a verified loopback HTTP URL via `ShellExecuteW` with NUL-terminated strings.
                unsafe {
                    let _ = ShellExecuteW(
                        None,
                        w!("open"),
                        PCWSTR(url_w.as_ptr()),
                        PCWSTR::null(),
                        PCWSTR::null(),
                        SW_SHOWNORMAL,
                    );
                }
            }
        }
    }

    fn set_reg_sz(hkey: HKEY, name: &str, value: &str) {
        let name_w = to_wide_nul(name);
        let val_w = to_wide_nul(value);
        // SAFETY: `val_w` is valid UTF-16 with trailing NUL, byte length matches `val_w.len() * 2`.
        let bytes =
            unsafe { std::slice::from_raw_parts(val_w.as_ptr() as *const u8, val_w.len() * 2) };
        // SAFETY: `hkey` is an open registry handle; `name_w` is NUL-terminated UTF-16 and `bytes` borrows `val_w`.
        let _ =
            unsafe { RegSetValueExW(hkey, PCWSTR(name_w.as_ptr()), Some(0), REG_SZ, Some(bytes)) };
    }

    pub(super) fn ensure_identity(explicit_root: Option<&Path>) {
        IDENTITY_INIT.get_or_init(|| {
            // 1. Declare explicit AUMID for this process (required for unpackaged Win32 apps).
            // SAFETY: Literal wide string is NUL-terminated and valid for process lifetime.
            let _ = unsafe { SetCurrentProcessExplicitAppUserModelID(w!("CSTPilot.Desktop")) };

            // 2. Write per-user HKCU AppUserModelId metadata (no admin or Start Menu shortcut needed).
            let subkey = to_wide_nul(&format!(
                "Software\\Classes\\AppUserModelId\\{CST_PILOT_AUMID}"
            ));
            let mut hkey = HKEY::default();
            // SAFETY: `subkey` is NUL-terminated UTF-16 and `hkey` receives the opened handle.
            let status = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(subkey.as_ptr()),
                    Some(0),
                    None,
                    REG_OPTION_NON_VOLATILE,
                    KEY_WRITE,
                    None,
                    &mut hkey,
                    None,
                )
            };
            if status.is_ok() {
                set_reg_sz(hkey, "DisplayName", APP_DISPLAY_NAME);
                set_reg_sz(hkey, "IconBackgroundColor", "0");
                let icon_root = explicit_root
                    .map(Path::to_path_buf)
                    .unwrap_or_else(default_cache_root);
                if let Ok(icon_path) = materialize_safe_app_icon(&icon_root) {
                    set_reg_sz(hkey, "IconUri", &icon_path.to_string_lossy());
                }
                // SAFETY: `hkey` was opened above and is closed once.
                let _ = unsafe { RegCloseKey(hkey) };
            }
        });
    }

    fn try_show_winrt_toast(
        notice: &QuickCaptureNotice,
        live_toasts: &mut VecDeque<(Instant, ToastNotification, Option<ScopedNotifyFile>)>,
    ) -> windows::core::Result<()> {
        let root = notice.cache_root.clone().unwrap_or_else(default_cache_root);
        ensure_identity(Some(&root));

        let staged_thumb = notice
            .thumbnail_bytes
            .as_ref()
            .and_then(|(mime, bytes)| stage_notification_thumbnail(&root, mime, bytes).ok());
        let thumb_uri = staged_thumb
            .as_ref()
            .and_then(|f| path_to_file_uri(f.path()));
        let xml_str = build_toast_xml(&notice.title, &notice.body, thumb_uri.as_deref());

        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(xml_str))?;

        let toast = ToastNotification::CreateToastNotification(&doc)?;
        let _ = toast.SetTag(h!("quick-capture"));
        let _ = toast.SetGroup(h!("cst-pilot"));

        if !matches!(notice.activation, NoticeActivation::None) {
            let activation = notice.activation.clone();
            let handler = TypedEventHandler::<ToastNotification, IInspectable>::new(move |_, _| {
                perform_activation(&activation);
                Ok(())
            });
            let _ = toast.Activated(&handler);
        }

        let notifier =
            ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(CST_PILOT_AUMID))?;
        notifier.Show(&toast)?;

        let now = Instant::now();
        while live_toasts
            .front()
            .is_some_and(|(ts, _, _)| now.saturating_duration_since(*ts) > LIVE_TOAST_TTL)
        {
            live_toasts.pop_front();
        }
        while live_toasts.len() >= MAX_LIVE_TOASTS {
            live_toasts.pop_front();
        }
        live_toasts.push_back((now, toast, staged_thumb));
        Ok(())
    }

    struct BalloonState {
        activation: NoticeActivation,
        done: bool,
    }

    unsafe extern "system" fn balloon_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_TRAY_CALLBACK {
            let event = lparam.0 as usize & 0xFFFF;
            // SAFETY: `GWLP_USERDATA` stores a live pointer to `BalloonState` for the duration of `show_shell_balloon`.
            let ptr = unsafe {
                windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                )
            } as *mut BalloonState;
            if !ptr.is_null() {
                // SAFETY: `ptr` points to a stack `BalloonState` owned by `show_shell_balloon` on this thread and is cleared before return.
                let st = unsafe { &mut *ptr };
                match event {
                    NIN_BALLOONUSERCLICK => {
                        perform_activation(&st.activation);
                        st.done = true;
                        return LRESULT(0);
                    }
                    NIN_BALLOONTIMEOUT | NIN_BALLOONHIDE => {
                        st.done = true;
                        return LRESULT(0);
                    }
                    _ => {}
                }
            }
        }
        // SAFETY: Standard Win32 fallback window procedure forwarding.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    /// Plan B fallback: classic Win32 `Shell_NotifyIconW` balloon (default chime + click activation).
    fn show_shell_balloon(notice: &QuickCaptureNotice) {
        let class_name = w!("CSTPilotNotifyBalloonHost");
        // SAFETY: Querying current module handle (`None` = current executable).
        let hinstance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(balloon_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        // SAFETY: Registering message-only host window class with static name and valid wndproc.
        let _ = unsafe { RegisterClassW(&wc) };

        // SAFETY: Creating a message-only host window on this worker thread for `Shell_NotifyIconW` callbacks.
        let Ok(hwnd) = (unsafe {
            CreateWindowExW(
                Default::default(),
                class_name,
                w!("CST Pilot Notify"),
                Default::default(),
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
            return;
        };

        let mut state = BalloonState {
            activation: notice.activation.clone(),
            done: false,
        };
        // SAFETY: `state` remains live on this thread's stack until `GWLP_USERDATA` is reset to 0 before `DestroyWindow`.
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                &mut state as *mut BalloonState as isize,
            );
        }

        // SAFETY: Loading built-in stock application icon (`IDI_APPLICATION`).
        let stock_icon = unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default();
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 0x4353,
            uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE | NIF_INFO,
            uCallbackMessage: WM_TRAY_CALLBACK,
            hIcon: stock_icon,
            dwInfoFlags: NIIF_INFO,
            ..Default::default()
        };
        copy_wide_trunc(&mut nid.szTip, APP_DISPLAY_NAME);
        copy_wide_trunc(&mut nid.szInfoTitle, &notice.title);
        copy_wide_trunc(&mut nid.szInfo, &notice.body);

        // SAFETY: `nid` has valid `cbSize` and belongs to live `hwnd`.
        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool();
        if added {
            let deadline = Instant::now() + Duration::from_secs(7);
            let mut msg = MSG::default();
            while !state.done && Instant::now() < deadline {
                let mut had_msg = false;
                // SAFETY: Pumping messages for the local message-only `hwnd`.
                while unsafe { PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE) }.as_bool() {
                    had_msg = true;
                    // SAFETY: Translating and dispatching message retrieved by `PeekMessageW`.
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                if !had_msg {
                    std::thread::sleep(Duration::from_millis(25));
                }
            }
            // SAFETY: Removing the tray icon previously added with `NIM_ADD`.
            let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
        }
        // SAFETY: Clearing stack pointer before destroying `hwnd`.
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                0,
            );
            let _ = DestroyWindow(hwnd);
        }
    }

    fn worker_tx() -> &'static mpsc::Sender<WorkerCmd> {
        WORKER_TX.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<WorkerCmd>();
            let _ = std::thread::Builder::new()
                .name("cst-win-notify".into())
                .spawn(move || {
                    // SAFETY: Initializing COM MTA once on this dedicated worker thread; balanced by `CoUninitialize` below.
                    let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
                    let mut live_toasts: VecDeque<(
                        Instant,
                        ToastNotification,
                        Option<ScopedNotifyFile>,
                    )> = VecDeque::new();
                    while let Ok(cmd) = rx.recv() {
                        match cmd {
                            WorkerCmd::Show(item) => {
                                if try_show_winrt_toast(&item, &mut live_toasts).is_err() {
                                    show_shell_balloon(&item);
                                }
                            }
                            WorkerCmd::ClearLive => {
                                live_toasts.clear();
                            }
                        }
                    }
                    drop(live_toasts);
                    if com_ok {
                        // SAFETY: Matches successful `CoInitializeEx` on this thread after all COM objects are dropped.
                        unsafe { CoUninitialize() };
                    }
                });
            tx
        })
    }

    pub(super) fn enqueue(notice: QuickCaptureNotice) {
        let _ = worker_tx().send(WorkerCmd::Show(notice));
    }

    pub(super) fn clear_live() {
        if let Some(tx) = WORKER_TX.get() {
            let _ = tx.send(WorkerCmd::ClearLive);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_xml_escapes_special_chars_and_includes_hero_and_default_sound() {
        let xml = build_toast_xml(
            "快速截图 <已捕获> & 完毕",
            "2560×1440 · \"214 KB\"",
            Some("file:///E:/tmp/my%20shot.png"),
        );
        assert!(xml.contains("快速截图 &lt;已捕获&gt; &amp; 完毕"));
        assert!(xml.contains("2560×1440 · &quot;214 KB&quot;"));
        assert!(xml.contains(r#"<image placement="hero" src="file:///E:/tmp/my%20shot.png"/>"#));
        assert!(xml.contains(r#"<audio src="ms-winsoundevent:Notification.Default"/>"#));
        assert!(!xml.contains("silent=\"true\""));
    }

    #[test]
    fn path_to_file_uri_strips_verbatim_and_encodes_spaces_and_unicode() {
        let uri = path_to_file_uri(Path::new(r"\\?\E:\My Captures\截图 #1.png")).unwrap();
        assert_eq!(
            uri,
            "file:///E:/My%20Captures/%E6%88%AA%E5%9B%BE%20%231.png"
        );
    }

    #[test]
    fn trusted_loopback_url_allows_local_http_and_rejects_external_or_non_http() {
        assert!(is_trusted_loopback_url("http://127.0.0.1:43123/"));
        assert!(is_trusted_loopback_url("http://localhost:8080/s/abc"));
        assert!(!is_trusted_loopback_url("https://evil.example/"));
        assert!(!is_trusted_loopback_url("file:///C:/Windows/calc.exe"));
        assert!(!is_trusted_loopback_url("http://127.0.0.1:0/"));
        assert!(!is_trusted_loopback_url("http://127.0.0.1:8080/ bad"));
    }

    #[test]
    fn scoped_notify_thumbnails_are_unique_and_cleaned_up_on_drop() {
        let root = std::env::temp_dir().join(format!("cst-notify-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&root);
        let png_a = cst_image::encode_png_lossless(&[255, 0, 0, 255], 1, 1, 0).unwrap();
        let png_b = cst_image::encode_png_lossless(&[0, 255, 0, 255], 1, 1, 0).unwrap();

        let file_a = stage_notification_thumbnail(&root, "image/png", &png_a).expect("stage a");
        let file_b = stage_notification_thumbnail(&root, "image/png", &png_b).expect("stage b");
        assert_ne!(
            file_a.path(),
            file_b.path(),
            "distinct notices must not overwrite each other"
        );
        assert_eq!(std::fs::read(file_a.path()).unwrap(), png_a);
        assert_eq!(std::fs::read(file_b.path()).unwrap(), png_b);

        let path_a = file_a.path().to_path_buf();
        let path_b = file_b.path().to_path_buf();
        drop(file_a);
        drop(file_b);
        assert!(!path_a.exists(), "thumb A must be removed on drop");
        assert!(!path_b.exists(), "thumb B must be removed on drop");

        let icon = materialize_safe_app_icon(&root).expect("safe app icon");
        assert!(icon.is_file());
        let _ = std::fs::remove_dir_all(&root);
    }
}
