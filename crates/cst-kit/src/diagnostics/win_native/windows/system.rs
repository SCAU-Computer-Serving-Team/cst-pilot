use std::ffi::c_void;
use std::mem::size_of;
use std::time::Duration;

use chrono::{Local, TimeZone};
use serde_json::{Value, json};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO, SP_DEVINFO_DATA, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDevicePropertyW,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_Class, DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_DriverDate,
    DEVPKEY_Device_DriverProvider, DEVPKEY_Device_DriverVersion, DEVPKEY_Device_FriendlyName,
    DEVPROPTYPE,
};
use windows::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, FILETIME,
};
use windows::Win32::System::ProcessStatus::{
    ENUM_PAGE_FILE_INFORMATION, K32EnumPageFilesW, K32GetPerformanceInfo, PERFORMANCE_INFORMATION,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW, RegOpenKeyExW,
};
use windows::Win32::System::Services::{
    CloseServiceHandle, ENUM_SERVICE_STATUS_PROCESSW, EnumServicesStatusExW, OpenSCManagerW,
    OpenServiceW, QUERY_SERVICE_CONFIGW, QueryServiceConfigW, QueryServiceStatus,
    SC_ENUM_PROCESS_INFO, SC_HANDLE, SC_MANAGER_CONNECT, SC_MANAGER_ENUMERATE_SERVICE,
    SERVICE_AUTO_START, SERVICE_CONTINUE_PENDING, SERVICE_PAUSE_PENDING, SERVICE_PAUSED,
    SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START_PENDING,
    SERVICE_STATE_ALL, SERVICE_STATUS, SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_WIN32,
};
use windows::Win32::System::SystemInformation::{
    GetLogicalProcessorInformationEx, GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX,
    RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::core::{BOOL, PCWSTR, PWSTR};

const DEVPROP_TYPE_FILETIME_VAL: u32 = 16;
const DEVPROP_TYPE_STRING_VAL: u32 = 18;
const ERROR_SERVICE_DOES_NOT_EXIST_CODE: u32 = 1060;

fn as_bytes(words: &[u64]) -> &[u8] {
    // SAFETY: The borrowed u64 slice is initialized and the byte view covers its exact extent.
    unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), std::mem::size_of_val(words)) }
}

fn as_bytes_mut(words: &mut [u64]) -> &mut [u8] {
    // SAFETY: The exclusive u64 borrow covers these bytes and every resulting bit pattern is valid for u64.
    unsafe {
        std::slice::from_raw_parts_mut(
            words.as_mut_ptr().cast::<u8>(),
            std::mem::size_of_val(words),
        )
    }
}

/// Safely decode a NUL-terminated UTF-16 string pointer guaranteed to reside inside `buf`.
fn bounded_wide_in_buf(ptr: PWSTR, buf: &[u8]) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let base = buf.as_ptr() as usize;
    let rel = (ptr.0 as usize).checked_sub(base)?;
    if rel >= buf.len() || !rel.is_multiple_of(2) {
        return None;
    }
    let mut units = Vec::new();
    for pair in buf[rel..].as_chunks::<2>().0 {
        let ch = u16::from_le_bytes(*pair);
        if ch == 0 {
            return Some(String::from_utf16_lossy(&units));
        }
        units.push(ch);
    }
    None
}

use super::{Control, NativeError, NativeOverview, native_error, stopped, wide};
use crate::diagnostics::win_native::{format_dmtf_date, rounded};

struct RegKey(HKEY);
impl Drop for RegKey {
    fn drop(&mut self) {
        // SAFETY: The guard owns a successfully opened registry key.
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

struct ScHandle(SC_HANDLE);
impl Drop for ScHandle {
    fn drop(&mut self) {
        // SAFETY: The guard owns a successfully opened service or manager handle.
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

struct DevInfo(HDEVINFO);
impl Drop for DevInfo {
    fn drop(&mut self) {
        // SAFETY: The guard owns a successfully acquired SetupAPI device information set.
        unsafe {
            let _ = SetupDiDestroyDeviceInfoList(self.0);
        }
    }
}

fn ft_to_u64(ft: FILETIME) -> u64 {
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

fn sample_cpu_pct(control: &Control) -> Option<f64> {
    let mut idle1 = FILETIME::default();
    let mut kernel1 = FILETIME::default();
    let mut user1 = FILETIME::default();
    // SAFETY: Each optional FILETIME output points to initialized writable storage.
    unsafe { GetSystemTimes(Some(&mut idle1), Some(&mut kernel1), Some(&mut user1)) }.ok()?;
    control.sleep(Duration::from_millis(200)).ok()?;
    let mut idle2 = FILETIME::default();
    let mut kernel2 = FILETIME::default();
    let mut user2 = FILETIME::default();
    // SAFETY: Each optional FILETIME output points to initialized writable storage.
    unsafe { GetSystemTimes(Some(&mut idle2), Some(&mut kernel2), Some(&mut user2)) }.ok()?;

    let idle_d = ft_to_u64(idle2).checked_sub(ft_to_u64(idle1))?;
    let kernel_d = ft_to_u64(kernel2).checked_sub(ft_to_u64(kernel1))?;
    let user_d = ft_to_u64(user2).checked_sub(ft_to_u64(user1))?;
    let total = kernel_d.checked_add(user_d)?;
    if total == 0 {
        return None;
    }
    let busy = total.checked_sub(idle_d)?;
    Some(rounded(
        (busy as f64 / total as f64 * 100.0).clamp(0.0, 100.0),
        1,
    ))
}

fn read_reg_sz(subkey: &str, value_name: &str) -> Option<String> {
    let key_w = wide(subkey);
    let mut hkey = HKEY::default();
    // SAFETY: The key name is NUL-terminated and the predefined hive and output handle slot are valid.
    unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key_w.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
    }
    .ok()
    .ok()?;
    let _guard = RegKey(hkey);
    let val_w = wide(value_name);
    let mut bytes = 0u32;
    // SAFETY: The key is open and the value name is NUL-terminated; only the byte count is requested.
    let status = unsafe {
        RegGetValueW(
            hkey,
            PCWSTR::null(),
            PCWSTR(val_w.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut bytes),
        )
    };
    if status.is_err() || !(2..=16 * 1024).contains(&bytes) {
        return None;
    }
    let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
    // SAFETY: The open key and terminated name remain live and the buffer covers `bytes` writable bytes.
    let status = unsafe {
        RegGetValueW(
            hkey,
            PCWSTR::null(),
            PCWSTR(val_w.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if status.is_err() {
        return None;
    }
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    let text = String::from_utf16_lossy(&buf[..end]).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn physical_core_count() -> Option<u32> {
    let mut len = 0u32;
    // SAFETY: A null output buffer requests the required size through a live writable slot.
    let _ = unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut len) };
    if !(8..=4 * 1024 * 1024).contains(&len) {
        return None;
    }
    let mut words: Vec<u64> = vec![0; (len as usize).div_ceil(8)];
    let mut filled = false;
    for _ in 0..4 {
        let mut cap = (words.len() * 8) as u32;
        // SAFETY: The aligned allocation covers the advertised byte size and remains writable during the call.
        match unsafe {
            GetLogicalProcessorInformationEx(
                RelationProcessorCore,
                Some(
                    words
                        .as_mut_ptr()
                        .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>(),
                ),
                &mut cap,
            )
        } {
            Ok(()) => {
                len = cap;
                filled = true;
                break;
            }
            Err(e)
                if (e.code().0 as u32 & 0xffff) == ERROR_INSUFFICIENT_BUFFER.0
                    && (8..=4 * 1024 * 1024).contains(&cap) =>
            {
                words.resize((cap as usize).div_ceil(8), 0);
            }
            Err(_) => return None,
        }
    }
    if !filled {
        return None;
    }
    let bytes = as_bytes(&words);
    let used = (len as usize).min(bytes.len());
    let mut offset = 0usize;
    let mut cores = 0u32;
    // Header of SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX is fixed 8 bytes:
    // Relationship: i32 (4 bytes) + Size: u32 (4 bytes). Variable-length records may be smaller
    // than size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>() (which includes the largest union arm).
    while offset + 8 <= used {
        let relationship = i32::from_le_bytes(bytes[offset..offset + 4].try_into().ok()?);
        let rec_size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().ok()?) as usize;
        if rec_size < 8 || offset.checked_add(rec_size).is_none_or(|end| end > used) {
            break;
        }
        if relationship == RelationProcessorCore.0 {
            cores += 1;
        }
        offset += rec_size;
    }
    (cores > 0).then_some(cores)
}

struct PageFileCollect {
    page_size: u64,
    rows: Vec<Value>,
}

unsafe extern "system" fn pagefile_cb(
    ctx: *mut c_void,
    info: *mut ENUM_PAGE_FILE_INFORMATION,
    filename: PCWSTR,
) -> BOOL {
    if ctx.is_null() || info.is_null() {
        return BOOL(1);
    }
    // SAFETY: The synchronous caller passes an exclusive PageFileCollect pointer, valid throughout enumeration.
    let acc = unsafe { &mut *(ctx as *mut PageFileCollect) };
    // SAFETY: The enumerator supplies a live record for the callback and the null case was rejected.
    let info = unsafe { &*info };
    let name = if filename.is_null() {
        String::new()
    } else {
        // SAFETY: The enumerator supplies a NUL-terminated path valid for the callback duration.
        unsafe { filename.to_string() }.unwrap_or_default()
    };
    // Convert `\??\C:\pagefile.sys` -> `C:\pagefile.sys`.
    let clean = name.strip_prefix(r"\??\").unwrap_or(&name).to_owned();
    let to_mb = |pages: usize| rounded((pages as f64 * acc.page_size as f64) / 1_048_576.0, 0);
    acc.rows.push(json!({
        "name": clean,
        "allocMB": to_mb(info.TotalSize),
        "usedMB": to_mb(info.TotalInUse),
        "peakMB": to_mb(info.PeakUsage),
    }));
    BOOL(1)
}

pub(super) fn overview(control: &Control) -> Result<NativeOverview, NativeError> {
    stopped("Overview", control)?;

    // 1. CPU short 200ms dual-sample (`GetSystemTimes`)
    let cpu_total_pct = sample_cpu_pct(control);
    stopped("Overview", control)?;

    // 2. Logical & physical cores
    let mut out = NativeOverview {
        cpu_total_pct,
        logical_cores: std::thread::available_parallelism()
            .ok()
            .and_then(|n| u32::try_from(n.get()).ok()),
        physical_cores: physical_core_count(),
        ..Default::default()
    };

    // 3. Memory (`GlobalMemoryStatusEx`)
    let mut mem = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: The writable memory status record advertises the exact structure size.
    if unsafe { GlobalMemoryStatusEx(&mut mem) }.is_ok() {
        let total = mem.ullTotalPhys as f64 / 1_048_576.0;
        let free = mem.ullAvailPhys as f64 / 1_048_576.0;
        let used = (total - free).max(0.0);
        out.total_mb = Some(rounded(total, 0));
        out.free_mb = Some(rounded(free, 0));
        out.used_mb = Some(rounded(used, 0));
        out.used_pct = (total > 0.0).then(|| rounded(used / total * 100.0, 1));
    } else {
        out.errors.push(NativeError {
            source: "GlobalMemoryStatusEx".into(),
            code: None,
            message: "原生内存信息读取失败。".into(),
        });
    }

    // 4. Kernel pool & page size (`GetPerformanceInfo`) + Pagefiles (`EnumPageFilesW`)
    let mut perf = PERFORMANCE_INFORMATION {
        cb: size_of::<PERFORMANCE_INFORMATION>() as u32,
        ..Default::default()
    };
    // SAFETY: `perf` is writable and `cb` matches its allocation size.
    let page_size = if unsafe { K32GetPerformanceInfo(&mut perf, perf.cb) }.as_bool() {
        let ps = perf.PageSize as u64;
        out.nonpaged_mb = Some(rounded(
            (perf.KernelNonpaged as f64 * ps as f64) / 1_048_576.0,
            0,
        ));
        out.paged_mb = Some(rounded(
            (perf.KernelPaged as f64 * ps as f64) / 1_048_576.0,
            0,
        ));
        ps
    } else {
        out.errors.push(NativeError {
            source: "K32GetPerformanceInfo".into(),
            code: None,
            message: "原生内核池信息读取失败。".into(),
        });
        4096
    };

    let mut pf_ctx = PageFileCollect {
        page_size,
        rows: Vec::new(),
    };
    // SAFETY: The synchronous callback receives the address of the live exclusive `pf_ctx` stack value.
    if unsafe { K32EnumPageFilesW(Some(pagefile_cb), (&raw mut pf_ctx).cast()) }.as_bool() {
        out.pagefile = Some(pf_ctx.rows);
    } else {
        out.errors.push(NativeError {
            source: "K32EnumPageFilesW".into(),
            code: None,
            message: "原生页面文件枚举失败。".into(),
        });
    }

    // 5. Uptime (`GetTickCount64`)
    // SAFETY: GetTickCount64 takes no arguments and returns the uptime counter by value.
    let uptime_ms = unsafe { GetTickCount64() };
    let uptime_secs = (uptime_ms / 1000) as i64;
    let boot = Local::now() - chrono::Duration::seconds(uptime_secs);
    let minutes = (uptime_secs / 60).max(0);
    out.uptime = Some(json!({
        "bootTime": boot.format("%Y-%m-%d %H:%M").to_string(),
        "text": format!("{}天{}小时{}分", minutes / 1440, minutes % 1440 / 60, minutes % 60),
        "totalHours": rounded(minutes as f64 / 60.0, 1),
    }));

    // 6. Machine / BIOS / CPU from HKLM registry (sub-millisecond, zero WMI)
    const BIOS_KEY: &str = r"HARDWARE\DESCRIPTION\System\BIOS";
    const CPU_KEY: &str = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
    out.vendor = read_reg_sz(BIOS_KEY, "SystemManufacturer");
    out.model = read_reg_sz(BIOS_KEY, "SystemProductName");
    out.cpu = read_reg_sz(CPU_KEY, "ProcessorNameString")
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "));
    let bios_parts: Vec<String> = [
        read_reg_sz(BIOS_KEY, "BIOSVendor"),
        read_reg_sz(BIOS_KEY, "BIOSVersion"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !bios_parts.is_empty() {
        out.bios = Some(bios_parts.join(" "));
    }
    out.bios_date = read_reg_sz(BIOS_KEY, "BIOSReleaseDate").and_then(|raw| format_dmtf_date(&raw));

    Ok(out)
}

fn service_state_label(state: u32) -> &'static str {
    if state == SERVICE_RUNNING.0 {
        "Running"
    } else if state == SERVICE_STOPPED.0 {
        "Stopped"
    } else if state == SERVICE_PAUSED.0 {
        "Paused"
    } else if state == SERVICE_START_PENDING.0 {
        "Start Pending"
    } else if state == SERVICE_STOP_PENDING.0 {
        "Stop Pending"
    } else if state == SERVICE_CONTINUE_PENDING.0 {
        "Continue Pending"
    } else if state == SERVICE_PAUSE_PENDING.0 {
        "Pause Pending"
    } else {
        "Unknown"
    }
}

pub(super) fn auto_services(control: &Control) -> Result<Vec<Value>, NativeError> {
    stopped("SCM", control)?;
    let scm = ScHandle(
        // SAFETY: Null selectors choose the local default SCM database without borrowing name storage.
        unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ENUMERATE_SERVICE) }
            .map_err(|e| native_error("OpenSCManagerW", e))?,
    );

    // Win32 caps EnumServicesStatusExW at 256 KiB per page; use an aligned 64 KiB page buffer
    // and paginate properly via `resume` on ERROR_MORE_DATA.
    let mut page_words: Vec<u64> = vec![0; (64 * 1024usize).div_ceil(8)];
    let mut cfg_words: Vec<u64> = vec![0; (8 * 1024usize).div_ceil(8)];
    let mut rows = Vec::new();
    let mut resume = 0u32;

    for _ in 0..64 {
        stopped("SCM", control)?;
        let prev_resume = resume;
        let mut needed = 0u32;
        let mut count = 0u32;
        // SAFETY: The manager is open; the page buffer and pagination outputs are writable during enumeration.
        let res = unsafe {
            EnumServicesStatusExW(
                scm.0,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                Some(as_bytes_mut(&mut page_words)),
                &mut needed,
                &mut count,
                Some(&mut resume),
                PCWSTR::null(),
            )
        };
        let has_more = match res {
            Ok(()) => false,
            Err(e) if (e.code().0 as u32 & 0xffff) == ERROR_MORE_DATA.0 => true,
            Err(e) => return Err(native_error("EnumServicesStatusExW", e)),
        };

        let page_bytes = as_bytes(&page_words);
        let entry_size = size_of::<ENUM_SERVICE_STATUS_PROCESSW>();
        let max_entries = page_bytes.len() / entry_size;
        if (count as usize) > max_entries {
            return Err(NativeError {
                source: "EnumServicesStatusExW".into(),
                code: None,
                message: "SCM 返回的服务计数超出缓冲区长度。".into(),
            });
        }
        // SAFETY: The returned count fits the aligned page and Win32 populated the reported records.
        let entries = unsafe {
            std::slice::from_raw_parts(
                page_words.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>(),
                count as usize,
            )
        };
        for entry in entries {
            stopped("SCM", control)?;
            let Some(name) = bounded_wide_in_buf(entry.lpServiceName, page_bytes) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            let name_w = wide(&name);
            let Ok(svc_raw) =
                // SAFETY: The live manager and NUL-terminated service name remain valid throughout the open.
                (unsafe { OpenServiceW(scm.0, PCWSTR(name_w.as_ptr()), SERVICE_QUERY_CONFIG) })
            else {
                continue;
            };
            let svc = ScHandle(svc_raw);
            let mut cfg_needed = 0u32;
            // SAFETY: The service handle is live; the aligned output covers the byte capacity passed to the API.
            let ok = unsafe {
                QueryServiceConfigW(
                    svc.0,
                    Some(cfg_words.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>()),
                    (cfg_words.len() * 8) as u32,
                    &mut cfg_needed,
                )
            };
            let queried = match ok {
                Ok(()) => true,
                Err(e)
                    if (e.code().0 as u32 & 0xffff) == ERROR_INSUFFICIENT_BUFFER.0
                        && (cfg_needed as usize) >= size_of::<QUERY_SERVICE_CONFIGW>()
                        && cfg_needed <= 64 * 1024 =>
                {
                    cfg_words.resize((cfg_needed as usize).div_ceil(8), 0);
                    // SAFETY: The retry uses the resized aligned allocation, whose capacity is passed to the API.
                    unsafe {
                        QueryServiceConfigW(
                            svc.0,
                            Some(cfg_words.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>()),
                            (cfg_words.len() * 8) as u32,
                            &mut cfg_needed,
                        )
                    }
                    .is_ok()
                }
                Err(_) => false,
            };
            if !queried {
                continue;
            }
            let cfg_bytes = as_bytes(&cfg_words);
            if cfg_bytes.len() < size_of::<QUERY_SERVICE_CONFIGW>() {
                continue;
            }
            // SAFETY: The successful query produced a full header in the aligned configuration buffer.
            let cfg = unsafe { &*(cfg_words.as_ptr().cast::<QUERY_SERVICE_CONFIGW>()) };
            if cfg.dwStartType != SERVICE_AUTO_START {
                continue;
            }
            let display = bounded_wide_in_buf(entry.lpDisplayName, page_bytes)
                .unwrap_or_else(|| name.clone());
            let path_name = match bounded_wide_in_buf(cfg.lpBinaryPathName, cfg_bytes) {
                Some(p) => json!(p),
                None => Value::Null,
            };
            rows.push(json!({
                "Name": name,
                "DisplayName": display,
                "State": service_state_label(entry.ServiceStatusProcess.dwCurrentState.0),
                "PathName": path_name,
            }));
        }

        if !has_more {
            return Ok(rows);
        }
        if count == 0 && resume == prev_resume {
            return Err(NativeError {
                source: "EnumServicesStatusExW".into(),
                code: Some(ERROR_MORE_DATA.0),
                message: "SCM 服务分页无进展。".into(),
            });
        }
    }
    Err(NativeError {
        source: "EnumServicesStatusExW".into(),
        code: Some(ERROR_MORE_DATA.0),
        message: "SCM 服务分页次数超过上限，可改用 pwsh 核查 Get-Service。".into(),
    })
}

pub(super) fn services_by_name(
    names: &[&str],
    control: &Control,
) -> Result<Vec<Value>, NativeError> {
    stopped("SCM", control)?;
    let scm = ScHandle(
        // SAFETY: Null selectors choose the local default SCM database without borrowing name storage.
        unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
            .map_err(|e| native_error("OpenSCManagerW", e))?,
    );
    let mut rows = Vec::with_capacity(names.len());
    for &svc_name in names {
        stopped("SCM", control)?;
        let w = wide(svc_name);
        // SAFETY: The live manager and NUL-terminated service name remain valid throughout the open.
        let svc_raw = match unsafe { OpenServiceW(scm.0, PCWSTR(w.as_ptr()), SERVICE_QUERY_STATUS) }
        {
            Ok(h) => h,
            Err(e) if (e.code().0 as u32 & 0xffff) == ERROR_SERVICE_DOES_NOT_EXIST_CODE => {
                continue;
            }
            Err(e) => return Err(native_error("OpenServiceW", e)),
        };
        let svc = ScHandle(svc_raw);
        let mut status = SERVICE_STATUS::default();
        // SAFETY: The service handle is live, and `status` is writable storage for its result.
        unsafe { QueryServiceStatus(svc.0, &mut status) }
            .map_err(|e| native_error("QueryServiceStatus", e))?;
        rows.push(json!({
            "Name": svc_name,
            "State": service_state_label(status.dwCurrentState.0),
        }));
    }
    Ok(rows)
}

fn devprop_string(
    dev_info: HDEVINFO,
    dev_data: &SP_DEVINFO_DATA,
    key: &windows::Win32::Foundation::DEVPROPKEY,
    buf: &mut Vec<u8>,
) -> Option<String> {
    let mut prop_type = DEVPROPTYPE::default();
    let mut req = 0u32;
    // SAFETY: The device record belongs to the live device set; the output slice and metadata slots are writable.
    let res = unsafe {
        SetupDiGetDevicePropertyW(
            dev_info,
            dev_data,
            key,
            &mut prop_type,
            Some(buf.as_mut_slice()),
            Some(&mut req),
            0,
        )
    };
    if let Err(e) = res {
        if (e.code().0 as u32 & 0xffff) == ERROR_INSUFFICIENT_BUFFER.0 && req <= 64 * 1024 {
            buf.resize(req as usize, 0);
            // SAFETY: The same device record and key remain live, and the resized output is writable.
            unsafe {
                SetupDiGetDevicePropertyW(
                    dev_info,
                    dev_data,
                    key,
                    &mut prop_type,
                    Some(buf.as_mut_slice()),
                    Some(&mut req),
                    0,
                )
            }
            .ok()?;
        } else {
            return None;
        }
    }
    if prop_type.0 != DEVPROP_TYPE_STRING_VAL {
        return None;
    }
    let bytes = (req as usize).min(buf.len());
    if bytes < 2 || !bytes.is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = buf[..bytes]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    let end = units.iter().position(|c| *c == 0).unwrap_or(units.len());
    let text = String::from_utf16_lossy(&units[..end]).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn devprop_filetime_date(
    dev_info: HDEVINFO,
    dev_data: &SP_DEVINFO_DATA,
    key: &windows::Win32::Foundation::DEVPROPKEY,
) -> Option<String> {
    let mut prop_type = DEVPROPTYPE::default();
    let mut raw = [0u8; 8];
    let mut req = 0u32;
    // SAFETY: The device record and key are live; the eight-byte slice and metadata slots are writable.
    unsafe {
        SetupDiGetDevicePropertyW(
            dev_info,
            dev_data,
            key,
            &mut prop_type,
            Some(&mut raw),
            Some(&mut req),
            0,
        )
    }
    .ok()?;
    if prop_type.0 != DEVPROP_TYPE_FILETIME_VAL || req != 8 {
        return None;
    }
    let ticks = u64::from_le_bytes(raw);
    const EPOCH_DIFF_100NS: i128 = 116_444_736_000_000_000;
    let unix_secs = (i128::from(ticks) - EPOCH_DIFF_100NS).div_euclid(10_000_000);
    let secs = i64::try_from(unix_secs).ok()?;
    let dt = chrono::Utc.timestamp_opt(secs, 0).single()?;
    Some(dt.format("%Y-%m-%d").to_string())
}

pub(super) fn signed_drivers(
    classes: &[&str],
    control: &Control,
) -> Result<Vec<Value>, NativeError> {
    stopped("SetupAPI", control)?;
    let dev_info = DevInfo(
        // SAFETY: All class, enumerator and window selectors are optional for this enumeration.
        unsafe {
            SetupDiGetClassDevsW(None, PCWSTR::null(), None, DIGCF_ALLCLASSES | DIGCF_PRESENT)
        }
        .map_err(|e| native_error("SetupDiGetClassDevsW", e))?,
    );
    let mut buf = vec![0u8; 1024];
    let mut rows = Vec::new();
    let mut idx = 0u32;
    loop {
        stopped("SetupAPI", control)?;
        let mut dev_data = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: The device set is live and the writable device record has the required cbSize.
        match unsafe { SetupDiEnumDeviceInfo(dev_info.0, idx, &mut dev_data) } {
            Ok(()) => {}
            Err(e) if (e.code().0 as u32 & 0xffff) == ERROR_NO_MORE_ITEMS.0 => break,
            Err(e) => return Err(native_error("SetupDiEnumDeviceInfo", e)),
        }
        idx += 1;

        let Some(dev_class) =
            devprop_string(dev_info.0, &dev_data, &DEVPKEY_Device_Class, &mut buf)
        else {
            continue;
        };
        if !classes.iter().any(|c| c.eq_ignore_ascii_case(&dev_class)) {
            continue;
        }
        let version = devprop_string(
            dev_info.0,
            &dev_data,
            &DEVPKEY_Device_DriverVersion,
            &mut buf,
        );
        let provider = devprop_string(
            dev_info.0,
            &dev_data,
            &DEVPKEY_Device_DriverProvider,
            &mut buf,
        );
        let date = devprop_filetime_date(dev_info.0, &dev_data, &DEVPKEY_Device_DriverDate);
        if version.is_none() && provider.is_none() && date.is_none() {
            continue;
        }
        let device = devprop_string(
            dev_info.0,
            &dev_data,
            &DEVPKEY_Device_FriendlyName,
            &mut buf,
        )
        .or_else(|| devprop_string(dev_info.0, &dev_data, &DEVPKEY_Device_DeviceDesc, &mut buf));
        rows.push(json!({
            "DeviceClass": dev_class.to_uppercase(),
            "DeviceName": device,
            "DriverVersion": version,
            "DriverDate": date,
            "DriverProviderName": provider,
        }));
    }
    Ok(rows)
}
