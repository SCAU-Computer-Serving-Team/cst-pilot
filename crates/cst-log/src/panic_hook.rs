use std::cell::Cell;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use cst_collect::ProcessRole;

const MAX_CRASH_RECORDS_PER_PROCESS: usize = 16;

thread_local! {
    static IN_PANIC_HOOK: Cell<bool> = const { Cell::new(false) };
}

struct CachedCrashSlot {
    role_bytes: [u8; 16],
    role_len: usize,
    pid: u32,
    instance_bytes: [u8; 48],
    instance_len: usize,
    #[cfg(windows)]
    wide_paths: [[u16; 520]; 2],
    #[cfg(not(windows))]
    utf8_paths: [[u8; 1024]; 2],
    #[cfg(not(windows))]
    utf8_lens: [usize; 2],
    active_slot: AtomicUsize,
    written_count: AtomicUsize,
}

static CRASH_STATE: OnceLock<CachedCrashSlot> = OnceLock::new();
static HOOK_INSTALLED: OnceLock<()> = OnceLock::new();

/// Updates the pre-verified `crash-<role>-<pid>.jsonl` target path using lock-free double buffering
/// so the panic hook never allocates or formats paths.
pub(crate) fn update_verified_crash_file_path(
    role: ProcessRole,
    pid: u32,
    instance_id: &str,
    verified_daily_dir: &Path,
) {
    let crash_path = verified_daily_dir.join(format!("crash-{}-{pid}.jsonl", role.as_str()));
    let state = CRASH_STATE.get_or_init(|| {
        let mut role_bytes = [0u8; 16];
        let r = role.as_str().as_bytes();
        let role_len = r.len().min(role_bytes.len());
        role_bytes[..role_len].copy_from_slice(&r[..role_len]);

        let mut instance_bytes = [0u8; 48];
        let inst = instance_id.as_bytes();
        let instance_len = inst.len().min(instance_bytes.len());
        instance_bytes[..instance_len].copy_from_slice(&inst[..instance_len]);

        CachedCrashSlot {
            role_bytes,
            role_len,
            pid,
            instance_bytes,
            instance_len,
            #[cfg(windows)]
            wide_paths: [[0u16; 520]; 2],
            #[cfg(not(windows))]
            utf8_paths: [[0u8; 1024]; 2],
            #[cfg(not(windows))]
            utf8_lens: [0; 2],
            active_slot: AtomicUsize::new(usize::MAX),
            written_count: AtomicUsize::new(0),
        }
    });

    // Only write into the inactive buffer slot when switching dates (at most once per 24h);
    // `OnceLock` initialization covers startup, and we guard updates with atomic compare_exchange
    // using a lightweight static spin-free gate.
    static UPDATING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if UPDATING
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_ok()
    {
        let current = state.active_slot.load(Ordering::Acquire);
        let next_idx = if current == 0 { 1 } else { 0 };
        // SAFETY: `UPDATING` ensures single writer to `next_idx`, while readers only read `current`.
        let wrote_ok = unsafe {
            let mutable = &*(state as *const CachedCrashSlot).cast_mut();
            let _ = mutable;
            write_path_into_slot(
                (state as *const CachedCrashSlot).cast_mut(),
                next_idx,
                &crash_path,
            )
        };
        if wrote_ok {
            state.active_slot.store(next_idx, Ordering::Release);
        }
        UPDATING.store(false, Ordering::Release);
    }
}

#[cfg(windows)]
unsafe fn write_path_into_slot(
    slot_ptr: *mut CachedCrashSlot,
    idx: usize,
    path: &Path,
) -> bool {
    use std::os::windows::ffi::OsStrExt;
    let mut len = 0usize;
    let buf = unsafe { &mut (*slot_ptr).wide_paths[idx] };
    for unit in path.as_os_str().encode_wide() {
        if unit == 0 || len + 1 >= buf.len() {
            return false;
        }
        buf[len] = unit;
        len += 1;
    }
    buf[len] = 0;
    len > 0
}

#[cfg(not(windows))]
unsafe fn write_path_into_slot(
    slot_ptr: *mut CachedCrashSlot,
    idx: usize,
    path: &Path,
) -> bool {
    let raw = path.to_string_lossy();
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes.len() >= 1024 {
        return false;
    }
    unsafe {
        (*slot_ptr).utf8_paths[idx][..bytes.len()].copy_from_slice(bytes);
        (*slot_ptr).utf8_lens[idx] = bytes.len();
    }
    true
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
    let slot_idx = state.active_slot.load(Ordering::Acquire);
    if slot_idx > 1 {
        return;
    }
    if state.written_count.fetch_add(1, Ordering::Relaxed) >= MAX_CRASH_RECORDS_PER_PROCESS {
        return;
    }

    let payload_str = if let Some(s) = info.payload().downcast_ref::<&str>() {
        *s
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.as_str()
    } else {
        "panic payload"
    };

    let (loc_file, loc_line, loc_col) = match info.location() {
        Some(loc) => (loc.file(), loc.line(), loc.column()),
        None => ("unknown", 0, 0),
    };
    let crate_guess = guess_crate_from_file_path(loc_file);

    let mut buf = StackJsonWriter::new();
    buf.push_raw(b"{\"timestamp\":\"");
    buf.write_utc_timestamp();
    buf.push_raw(b"\",\"level\":\"fatal\",\"domain\":\"diagnostic\",\"processName\":\"");
    buf.push_raw(&state.role_bytes[..state.role_len]);
    buf.push_raw(b"\",\"processId\":");
    buf.push_u64(u64::from(state.pid));
    buf.push_raw(b",\"processInstanceId\":\"");
    buf.push_raw(&state.instance_bytes[..state.instance_len]);
    buf.push_raw(b"\",\"eventOrigin\":\"native\",\"crateName\":\"");
    buf.push_json_escaped(crate_guess, 48);
    buf.push_raw(b"\",\"modulePath\":\"unknown\",\"eventName\":\"process.panic_observed\",\"message\":\"");
    buf.push_json_escaped(payload_str, 512);
    buf.push_raw(b"\",\"panic\":{\"sourceLocation\":\"");
    buf.push_json_escaped(loc_file, 240);
    if loc_line > 0 {
        buf.push_raw(b":");
        buf.push_u64(u64::from(loc_line));
        buf.push_raw(b":");
        buf.push_u64(u64::from(loc_col));
    }
    buf.push_raw(b"\",\"threadName\":\"");
    let thread_handle = std::thread::current();
    let thread_name = thread_handle.name().unwrap_or("unnamed");
    buf.push_json_escaped(thread_name, 64);
    buf.push_raw(b"\"}}\n");

    write_crash_line_best_effort(state, slot_idx, buf.as_slice());
}

fn guess_crate_from_file_path(file: &str) -> &str {
    for sep_prefix in ["crates/", "crates\\"] {
        if let Some(idx) = file.find(sep_prefix) {
            let after = &file[idx + sep_prefix.len()..];
            let end = after
                .find(['/', '\\'])
                .unwrap_or(after.len());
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

#[cfg(windows)]
fn write_crash_line_best_effort(state: &CachedCrashSlot, slot_idx: usize, bytes: &[u8]) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_END,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FlushFileBuffers,
        GetFileInformationByHandle, GetFileType, BY_HANDLE_FILE_INFORMATION, FILE_TYPE_DISK,
        OPEN_ALWAYS, SetFilePointerEx, WriteFile,
    };
    use windows::core::PCWSTR;

    let wide = &state.wide_paths[slot_idx];
    if wide[0] == 0 {
        return;
    }
    unsafe {
        // GENERIC_WRITE = 0x4000_0000
        let Ok(handle) = CreateFileW(
            PCWSTR(wide.as_ptr()),
            0x4000_0000,
            FILE_SHARE_READ,
            None,
            OPEN_ALWAYS,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        ) else {
            return;
        };
        if GetFileType(handle) == FILE_TYPE_DISK {
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            if GetFileInformationByHandle(handle, &mut info).is_ok()
                && (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) == 0
                && info.nNumberOfLinks <= 1
                && SetFilePointerEx(handle, 0, None, FILE_END).is_ok()
            {
                let mut written = 0u32;
                let _ = WriteFile(handle, Some(bytes), Some(&mut written), None);
                let _ = FlushFileBuffers(handle);
            }
        }
        let _ = CloseHandle(handle);
    }
}

#[cfg(not(windows))]
fn write_crash_line_best_effort(state: &CachedCrashSlot, slot_idx: usize, bytes: &[u8]) {
    use std::io::Write as _;
    let len = state.utf8_lens[slot_idx];
    let Ok(path_str) = std::str::from_utf8(&state.utf8_paths[slot_idx][..len]) else {
        return;
    };
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path_str)
    {
        let _ = file.write_all(bytes);
        let _ = file.sync_data();
    }
}

struct StackJsonWriter {
    buf: [u8; 2048],
    len: usize,
}

impl StackJsonWriter {
    const fn new() -> Self {
        Self {
            buf: [0u8; 2048],
            len: 0,
        }
    }

    fn as_slice(&self) -> &[u8] {
        &self.buf[..self.len]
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

    fn push_json_escaped(&mut self, text: &str, max_source_bytes: usize) {
        let limit = crate::projector::floor_utf8_boundary(text, max_source_bytes);
        for ch in text[..limit].chars() {
            if self.len + 8 >= self.buf.len() {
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

    fn write_utc_timestamp(&mut self) {
        let dur = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let secs = dur.as_secs() as i64;
        let millis = dur.subsec_millis();
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400) as u32;
        let (year, month, day) = civil_from_days(days);
        if year >= 0 {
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
            b'Z',
        ]);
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
