use std::cell::Cell;
use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{OnceLock, RwLock};

use cst_collect::ProcessRole;

const MAX_CRASH_RECORDS_PER_PROCESS: usize = 16;
const STACK_JSON_BUF_CAP: usize = 4096;
/// Hard ceiling for variable fields so the closing JSON suffix (`"}}\n`) ALWAYS fits.
const STACK_JSON_BODY_LIMIT: usize = STACK_JSON_BUF_CAP - 160;

thread_local! {
    static IN_PANIC_HOOK: Cell<bool> = const { Cell::new(false) };
}

struct VerifiedCrashTarget {
    owner_instance: String,
    role_bytes: [u8; 16],
    role_len: usize,
    pid: u32,
    utc_offset_secs: i32,
    #[cfg(windows)]
    daily_dir: File,
    #[cfg(not(windows))]
    daily_dir_utf8: [u8; 1024],
    #[cfg(not(windows))]
    daily_dir_len: usize,
}

struct CrashHookState {
    target: RwLock<Option<VerifiedCrashTarget>>,
    written_count: AtomicUsize,
}

static CRASH_STATE: OnceLock<CrashHookState> = OnceLock::new();
static HOOK_INSTALLED: OnceLock<()> = OnceLock::new();

fn crash_state() -> &'static CrashHookState {
    CRASH_STATE.get_or_init(|| CrashHookState {
        target: RwLock::new(None),
        written_count: AtomicUsize::new(0),
    })
}

/// Publishes the kernel-verified `YYYY-MM-DD` directory handle and local UTC offset into
/// a non-blocking `RwLock` slot so the panic hook never resolves unverified ancestor paths
/// and never uses raw pointer slot mutation.
pub(crate) fn update_verified_crash_target(
    role: ProcessRole,
    pid: u32,
    instance_id: &str,
    verified_daily_dir_handle: File,
    verified_daily_dir_path: &Path,
    utc_offset_secs: i32,
) {
    let mut role_bytes = [0u8; 16];
    let r = role.as_str().as_bytes();
    let role_len = r.len().min(role_bytes.len());
    role_bytes[..role_len].copy_from_slice(&r[..role_len]);

    #[cfg(not(windows))]
    let (daily_dir_utf8, daily_dir_len) = {
        let _ = verified_daily_dir_handle;
        let raw = verified_daily_dir_path.to_string_lossy();
        let b = raw.as_bytes();
        if b.is_empty() || b.len() >= 1024 {
            return;
        }
        let mut arr = [0u8; 1024];
        arr[..b.len()].copy_from_slice(b);
        (arr, b.len())
    };
    #[cfg(windows)]
    let _ = verified_daily_dir_path;

    let next_target = VerifiedCrashTarget {
        owner_instance: instance_id.to_owned(),
        role_bytes,
        role_len,
        pid,
        utc_offset_secs,
        #[cfg(windows)]
        daily_dir: verified_daily_dir_handle,
        #[cfg(not(windows))]
        daily_dir_utf8,
        #[cfg(not(windows))]
        daily_dir_len,
    };

    if let Ok(mut guard) = crash_state().target.write() {
        *guard = Some(next_target);
    }
}

/// Releases the cached directory handle when the owning `SliceWriter` closes or drops,
/// ensuring clean directory unlinking in tests and zero lingering handles on shutdown/handoff.
pub(crate) fn clear_verified_crash_target(instance_id: &str) {
    let Some(state) = CRASH_STATE.get() else {
        return;
    };
    if let Ok(mut guard) = state.target.write()
        && let Some(cur) = guard.as_ref()
        && cur.owner_instance == instance_id
    {
        *guard = None;
    }
}

/// Installs the global non-allocating, reentrancy-latched panic observer hook once per process.
pub fn install_panic_hook() {
    HOOK_INSTALLED.get_or_init(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            observe_panic_zero_alloc(info);
            prev(info);
        }));
    });
}

fn classify_panic_payload(info: &std::panic::PanicHookInfo<'_>) -> &'static str {
    if info.payload().downcast_ref::<&str>().is_some() {
        "str"
    } else if info.payload().downcast_ref::<String>().is_some() {
        "string"
    } else {
        "non_text"
    }
}

fn observe_panic_zero_alloc(info: &std::panic::PanicHookInfo<'_>) {
    let entered = IN_PANIC_HOOK.try_with(|latch| {
        if latch.get() {
            false
        } else {
            latch.set(true);
            true
        }
    });
    if entered != Ok(true) {
        return;
    }

    struct ResetLatch;
    impl Drop for ResetLatch {
        fn drop(&mut self) {
            let _ = IN_PANIC_HOOK.try_with(|latch| latch.set(false));
        }
    }
    let _reset = ResetLatch;

    let Some(state) = CRASH_STATE.get() else {
        return;
    };
    let Ok(guard) = state.target.try_read() else {
        return;
    };
    let Some(target) = guard.as_ref() else {
        return;
    };

    let seq = state.written_count.fetch_add(1, Ordering::Relaxed);
    if seq >= MAX_CRASH_RECORDS_PER_PROCESS {
        return;
    }

    let payload_kind = classify_panic_payload(info);
    let (loc_file, loc_line, loc_col) = match info.location() {
        Some(loc) => (loc.file(), loc.line(), loc.column()),
        None => ("unknown", 0, 0),
    };
    let thread_handle = std::thread::current();
    let thread_name = thread_handle.name().unwrap_or("unnamed");

    let mut buf = StackJsonWriter::new();
    buf.write_crash_record(
        target.utc_offset_secs,
        &target.role_bytes[..target.role_len],
        target.pid,
        &target.owner_instance,
        loc_file,
        loc_line,
        loc_col,
        thread_name,
        payload_kind,
    );

    write_crash_line_best_effort(target, seq, buf.as_slice());
}

fn guess_crate_from_file_path(file: &str) -> &str {
    for sep_prefix in ["crates/", "crates\\"] {
        if let Some(idx) = file.find(sep_prefix) {
            let after = &file[idx + sep_prefix.len()..];
            let end = after.find(['/', '\\']).unwrap_or(after.len());
            let name = &after[..end];
            if !name.is_empty() {
                return name;
            }
        }
    }
    if file.contains("vendor/gpui") || file.contains("vendor\\gpui") {
        return "gpui";
    }
    "unknown"
}

fn format_crash_leaf_utf8<'a>(
    out: &'a mut [u8; 96],
    role_bytes: &[u8],
    pid: u32,
    attempt_seq: usize,
) -> &'a [u8] {
    let mut w = SliceCursor { buf: out, len: 0 };
    w.push(b"crash-");
    w.push(role_bytes);
    w.push(b"-");
    w.push_u64(u64::from(pid));
    if attempt_seq > 0 {
        w.push(b".");
        w.push_u64(attempt_seq as u64);
    }
    w.push(b".jsonl");
    &w.buf[..w.len]
}

struct SliceCursor<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl SliceCursor<'_> {
    fn push(&mut self, bytes: &[u8]) {
        let avail = self.buf.len().saturating_sub(self.len);
        let n = bytes.len().min(avail);
        self.buf[self.len..self.len + n].copy_from_slice(&bytes[..n]);
        self.len += n;
    }

    fn push_u64(&mut self, mut val: u64) {
        let mut tmp = [0u8; 20];
        let mut i = tmp.len();
        if val == 0 {
            self.push(b"0");
            return;
        }
        while val > 0 {
            i -= 1;
            tmp[i] = b'0' + (val % 10) as u8;
            val /= 10;
        }
        self.push(&tmp[i..]);
    }
}

#[cfg(windows)]
fn write_crash_line_best_effort(target: &VerifiedCrashTarget, start_seq: usize, bytes: &[u8]) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_TYPE_DISK, FlushFileBuffers,
        GetFileInformationByHandle, GetFileType, WriteFile,
    };

    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *mut u16,
    }

    #[repr(C)]
    struct ObjectAttributes {
        length: u32,
        root_directory: *mut core::ffi::c_void,
        object_name: *mut UnicodeString,
        attributes: u32,
        security_descriptor: *mut core::ffi::c_void,
        security_quality_of_service: *mut core::ffi::c_void,
    }

    #[repr(C)]
    struct IoStatusBlock {
        status_or_pointer: *mut core::ffi::c_void,
        information: usize,
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtCreateFile(
            file_handle: *mut *mut core::ffi::c_void,
            desired_access: u32,
            object_attributes: *mut ObjectAttributes,
            io_status_block: *mut IoStatusBlock,
            allocation_size: *const i64,
            file_attributes: u32,
            share_access: u32,
            create_disposition: u32,
            create_options: u32,
            ea_buffer: *mut core::ffi::c_void,
            ea_length: u32,
        ) -> i32;
    }

    let role_slice = &target.role_bytes[..target.role_len];
    let dir_raw = target.daily_dir.as_raw_handle();

    for attempt_seq in start_seq..MAX_CRASH_RECORDS_PER_PROCESS {
        let mut leaf_utf8 = [0u8; 96];
        let leaf_bytes =
            format_crash_leaf_utf8(&mut leaf_utf8, role_slice, target.pid, attempt_seq);
        let mut wide = [0u16; 96];
        for (i, b) in leaf_bytes.iter().copied().enumerate() {
            wide[i] = u16::from(b);
        }
        let byte_len = (leaf_bytes.len() * 2) as u16;
        let mut ustr = UnicodeString {
            length: byte_len,
            maximum_length: byte_len,
            buffer: wide.as_mut_ptr(),
        };
        let mut oa = ObjectAttributes {
            length: core::mem::size_of::<ObjectAttributes>() as u32,
            root_directory: dir_raw,
            object_name: &mut ustr,
            attributes: 0x0000_0040, // OBJ_CASE_INSENSITIVE
            security_descriptor: core::ptr::null_mut(),
            security_quality_of_service: core::ptr::null_mut(),
        };
        let mut iosb = IoStatusBlock {
            status_or_pointer: core::ptr::null_mut(),
            information: 0,
        };
        let mut raw_handle: *mut core::ffi::c_void = core::ptr::null_mut();

        // GENERIC_WRITE (0x4000_0000) | SYNCHRONIZE (0x0010_0000) | FILE_READ_ATTRIBUTES (0x0080)
        // Share = FILE_SHARE_READ (0x0001)
        // Disposition = FILE_CREATE (2, strict `create_new` — never appends to reused PID or link!)
        // Options = FILE_NON_DIRECTORY_FILE (0x0000_0040) | FILE_OPEN_REPARSE_POINT (0x0020_0000) | FILE_SYNCHRONOUS_IO_NONALERT (0x0000_0020)
        // SAFETY: The pinned directory, UTF-16 name and initialized I/O out slots remain live through NtCreateFile.
        let status = unsafe {
            NtCreateFile(
                &mut raw_handle,
                0x4000_0000 | 0x0010_0000 | 0x0080,
                &mut oa,
                &mut iosb,
                core::ptr::null(),
                0x0000_0080, // FILE_ATTRIBUTE_NORMAL
                0x0001,
                2,
                0x0000_0040 | 0x0020_0000 | 0x0000_0020,
                core::ptr::null_mut(),
                0,
            )
        };
        // STATUS_OBJECT_NAME_COLLISION == 0xC0000035 (-1073741771)
        if status == -1_073_741_771_i32 {
            continue;
        }
        if status < 0 || raw_handle.is_null() {
            return;
        }
        let handle = HANDLE(raw_handle);
        // SAFETY: NtCreateFile returned an owned handle; the buffers remain live for synchronous I/O before it is closed.
        unsafe {
            if GetFileType(handle) == FILE_TYPE_DISK {
                let mut info = BY_HANDLE_FILE_INFORMATION::default();
                if GetFileInformationByHandle(handle, &mut info).is_ok()
                    && (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) == 0
                    && info.nNumberOfLinks <= 1
                {
                    let mut written = 0u32;
                    let _ = WriteFile(handle, Some(bytes), Some(&mut written), None);
                    let _ = FlushFileBuffers(handle);
                }
            }
            let _ = CloseHandle(handle);
        }
        return;
    }
}

#[cfg(not(windows))]
fn write_crash_line_best_effort(target: &VerifiedCrashTarget, start_seq: usize, bytes: &[u8]) {
    use std::io::Write as _;
    let Ok(dir_str) = std::str::from_utf8(&target.daily_dir_utf8[..target.daily_dir_len]) else {
        return;
    };
    let role_slice = &target.role_bytes[..target.role_len];
    for attempt_seq in start_seq..MAX_CRASH_RECORDS_PER_PROCESS {
        let mut leaf_utf8 = [0u8; 96];
        let leaf_bytes =
            format_crash_leaf_utf8(&mut leaf_utf8, role_slice, target.pid, attempt_seq);
        let Ok(leaf_str) = std::str::from_utf8(leaf_bytes) else {
            return;
        };
        let full = Path::new(dir_str).join(leaf_str);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&full)
        {
            Ok(mut file) => {
                let _ = file.write_all(bytes);
                let _ = file.sync_data();
                return;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return,
        }
    }
}

struct StackJsonWriter {
    buf: [u8; STACK_JSON_BUF_CAP],
    len: usize,
}

impl StackJsonWriter {
    const fn new() -> Self {
        Self {
            buf: [0u8; STACK_JSON_BUF_CAP],
            len: 0,
        }
    }

    fn as_slice(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    #[allow(clippy::too_many_arguments)]
    fn write_crash_record(
        &mut self,
        utc_offset_secs: i32,
        role_bytes: &[u8],
        pid: u32,
        instance_id: &str,
        loc_file: &str,
        loc_line: u32,
        loc_col: u32,
        thread_name: &str,
        payload_kind: &str,
    ) {
        let crate_guess = guess_crate_from_file_path(loc_file);
        self.push_raw(b"{\"timestamp\":\"");
        self.write_local_timestamp(utc_offset_secs);
        self.push_raw(b"\",\"level\":\"fatal\",\"domain\":\"diagnostic\",\"processName\":\"");
        self.push_raw(role_bytes);
        self.push_raw(b"\",\"processId\":");
        self.push_u64(u64::from(pid));
        self.push_raw(b",\"processInstanceId\":\"");
        self.push_json_escaped_bounded(instance_id, 48);
        self.push_raw(b"\",\"eventOrigin\":\"native\",\"crateName\":\"");
        self.push_json_escaped_bounded(crate_guess, 48);
        self.push_raw(
            b"\",\"modulePath\":\"unknown\",\"eventName\":\"process.panic_observed\",\"message\":\"",
        );
        // Never persist raw `info.payload()` text — fixed credential-safe summary (`P0-01`).
        self.push_json_escaped_bounded("进程捕获未处理 Panic（原始载荷已省略）", 128);
        self.push_raw(b"\",\"panic\":{\"sourceLocation\":\"");
        self.push_json_escaped_bounded(loc_file, 512);
        if loc_line > 0 && self.len + 48 < STACK_JSON_BODY_LIMIT {
            self.push_raw(b":");
            self.push_u64(u64::from(loc_line));
            self.push_raw(b":");
            self.push_u64(u64::from(loc_col));
        }
        self.push_raw(b"\",\"threadName\":\"");
        self.push_json_escaped_bounded(thread_name, 128);
        self.push_raw(b"\",\"payloadKind\":\"");
        self.push_json_escaped_bounded(payload_kind, 24);
        self.push_raw(b"\"}}\n");
    }

    fn push_raw(&mut self, bytes: &[u8]) {
        let avail = self.buf.len().saturating_sub(self.len);
        let copy_len = bytes.len().min(avail);
        self.buf[self.len..self.len + copy_len].copy_from_slice(&bytes[..copy_len]);
        self.len += copy_len;
    }

    fn push_u64(&mut self, mut val: u64) {
        let mut tmp = [0u8; 20];
        let mut i = tmp.len();
        if val == 0 {
            self.push_raw(b"0");
            return;
        }
        while val > 0 {
            i -= 1;
            tmp[i] = b'0' + (val % 10) as u8;
            val /= 10;
        }
        self.push_raw(&tmp[i..]);
    }

    fn push_2digits(&mut self, val: u32) {
        let d1 = b'0' + ((val / 10) % 10) as u8;
        let d2 = b'0' + (val % 10) as u8;
        self.push_raw(&[d1, d2]);
    }

    fn push_json_escaped_bounded(&mut self, text: &str, max_source_bytes: usize) {
        let limit = crate::projector::floor_utf8_boundary(text, max_source_bytes);
        for ch in text[..limit].chars() {
            if self.len + 8 > STACK_JSON_BODY_LIMIT {
                break;
            }
            match ch {
                '"' => self.push_raw(b"\\\""),
                '\\' => self.push_raw(b"\\\\"),
                '\n' => self.push_raw(b"\\n"),
                '\r' => self.push_raw(b"\\r"),
                '\t' => self.push_raw(b"\\t"),
                c if (c as u32) < 0x20 => {
                    let b = c as u8;
                    const HEX: &[u8; 16] = b"0123456789abcdef";
                    self.push_raw(&[
                        b'\\',
                        b'u',
                        b'0',
                        b'0',
                        HEX[(b >> 4) as usize],
                        HEX[(b & 0x0f) as usize],
                    ]);
                }
                c => {
                    let mut utf8 = [0u8; 4];
                    let encoded = c.encode_utf8(&mut utf8);
                    self.push_raw(encoded.as_bytes());
                }
            }
        }
    }

    fn write_local_timestamp(&mut self, utc_offset_secs: i32) {
        let dur = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let clamped_offset = utc_offset_secs.clamp(-86_400, 86_400);
        let local_secs = (dur.as_secs() as i64).saturating_add(i64::from(clamped_offset));
        let millis = dur.subsec_millis();
        let days = local_secs.div_euclid(86_400);
        let rem = local_secs.rem_euclid(86_400) as u32;
        let (year, month, day) = civil_from_days(days);
        if (0..=9999).contains(&year) {
            let y = year as u32;
            self.push_2digits(y / 100);
            self.push_2digits(y % 100);
        } else {
            self.push_raw(b"1970");
        }
        self.push_raw(b"-");
        self.push_2digits(month);
        self.push_raw(b"-");
        self.push_2digits(day);
        self.push_raw(b"T");
        self.push_2digits(rem / 3600);
        self.push_raw(b":");
        self.push_2digits((rem % 3600) / 60);
        self.push_raw(b":");
        self.push_2digits(rem % 60);
        self.push_raw(b".");
        self.push_raw(&[
            b'0' + ((millis / 100) % 10) as u8,
            b'0' + ((millis / 10) % 10) as u8,
            b'0' + (millis % 10) as u8,
        ]);
        if clamped_offset == 0 {
            self.push_raw(b"Z");
        } else {
            let sign = if clamped_offset >= 0 { b'+' } else { b'-' };
            let abs = clamped_offset.unsigned_abs();
            self.push_raw(&[sign]);
            self.push_2digits(abs / 3600);
            self.push_raw(b":");
            self.push_2digits((abs % 3600) / 60);
        }
    }
}

const fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stack_json_writer_preserves_closing_tail_under_dense_control_chars_and_local_offset() {
        let nasty_loc = "\u{0001}\"\n\\".repeat(400);
        let nasty_thread = "\u{0007}\t\"".repeat(200);
        let instance_id = format!("app_\"{}🔥", "a".repeat(42));
        let mut w = StackJsonWriter::new();
        w.write_crash_record(
            8 * 3600,
            b"desktop",
            4321,
            &instance_id,
            &nasty_loc,
            99,
            12,
            &nasty_thread,
            "string",
        );
        let line = w.as_slice();
        assert_eq!(line.last(), Some(&b'\n'));
        let parsed: serde_json::Value =
            serde_json::from_slice(line).expect("crash line must always remain valid JSON");
        assert_eq!(parsed["level"], "fatal");
        assert_eq!(parsed["eventName"], "process.panic_observed");
        assert_eq!(parsed["panic"]["payloadKind"], "string");
        assert_eq!(parsed["processInstanceId"], &instance_id[..47]);
        assert!(parsed["timestamp"].as_str().unwrap().ends_with("+08:00"));
    }
}
