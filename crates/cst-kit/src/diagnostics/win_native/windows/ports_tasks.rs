use std::mem::{offset_of, size_of};
use std::net::{Ipv4Addr, Ipv6Addr};

use chrono::{Duration as ChronoDuration, NaiveDate};
use serde_json::{Value, json};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID,
    MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, MIB_UDP6ROW_OWNER_PID, MIB_UDP6TABLE_OWNER_PID,
    MIB_UDPROW_OWNER_PID, MIB_UDPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
    UDP_TABLE_OWNER_PID,
};
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::TaskScheduler::{
    IAction, IExecAction, IRegisteredTask, ITaskFolder, ITaskService, TASK_ACTION_EXEC,
    TASK_ACTION_TYPE, TASK_ENUM_HIDDEN, TASK_STATE_DISABLED, TASK_STATE_QUEUED, TASK_STATE_READY,
    TASK_STATE_RUNNING, TaskScheduler,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, Interface};

use super::{Com, Control, NativeError, PortListenerSample, PortsSnapshot, native_error, stopped};

fn decode_port(raw_dword: u32) -> u16 {
    u16::from_be((raw_dword & 0xFFFF) as u16)
}

fn scoped_ipv6(addr: [u8; 16], scope: u32) -> String {
    let ip = Ipv6Addr::from(addr);
    match u32::from_be(scope) {
        0 => ip.to_string(),
        scope => format!("{ip}%{scope}"),
    }
}

fn parse_table(buf: &[u8], tcp: bool, v6: bool) -> Option<Vec<PortListenerSample>> {
    let count = u32::from_ne_bytes(buf.first_chunk::<4>().copied()?) as usize;
    macro_rules! rows {
        ($table:ty, $row:ty, $proto:literal, $addr:expr) => {{
            let start = offset_of!($table, table);
            let end = start.checked_add(count.checked_mul(size_of::<$row>())?)?;
            buf.get(start..end)?
                .chunks_exact(size_of::<$row>())
                .map(|bytes| {
                    // SAFETY: Each chunk contains a full row. These Win32 rows contain only
                    // integers and byte arrays, and read_unaligned needs no alignment guarantee.
                    let row = unsafe { bytes.as_ptr().cast::<$row>().read_unaligned() };
                    PortListenerSample {
                        proto: $proto.into(),
                        local_addr: ($addr)(row),
                        local_port: decode_port(row.dwLocalPort),
                        pid: row.dwOwningPid,
                    }
                })
                .collect()
        }};
    }
    Some(match (tcp, v6) {
        (true, false) => rows!(
            MIB_TCPTABLE_OWNER_PID,
            MIB_TCPROW_OWNER_PID,
            "TCP",
            |r: MIB_TCPROW_OWNER_PID| Ipv4Addr::from(r.dwLocalAddr.to_ne_bytes()).to_string()
        ),
        (true, true) => rows!(
            MIB_TCP6TABLE_OWNER_PID,
            MIB_TCP6ROW_OWNER_PID,
            "TCP",
            |r: MIB_TCP6ROW_OWNER_PID| scoped_ipv6(r.ucLocalAddr, r.dwLocalScopeId)
        ),
        (false, false) => rows!(
            MIB_UDPTABLE_OWNER_PID,
            MIB_UDPROW_OWNER_PID,
            "UDP",
            |r: MIB_UDPROW_OWNER_PID| Ipv4Addr::from(r.dwLocalAddr.to_ne_bytes()).to_string()
        ),
        (false, true) => rows!(
            MIB_UDP6TABLE_OWNER_PID,
            MIB_UDP6ROW_OWNER_PID,
            "UDP",
            |r: MIB_UDP6ROW_OWNER_PID| scoped_ipv6(r.ucLocalAddr, r.dwLocalScopeId)
        ),
    })
}

fn query_iphelper_table(
    tcp: bool,
    v6: bool,
    control: &Control,
) -> Result<Vec<PortListenerSample>, NativeError> {
    const MAX_TABLE_BYTES: u32 = 32 * 1024 * 1024;
    let source = match (tcp, v6) {
        (true, false) => "GetExtendedTcpTable:IPv4",
        (true, true) => "GetExtendedTcpTable:IPv6",
        (false, false) => "GetExtendedUdpTable:IPv4",
        (false, true) => "GetExtendedUdpTable:IPv6",
    };
    let family = u32::from(if v6 { AF_INET6.0 } else { AF_INET.0 });
    let mut size: u32 = 16 * 1024;
    for _ in 0..5 {
        stopped(source, control)?;
        let supplied_size = size;
        // The native table and all of its fields require at most DWORD alignment.
        let mut buf = vec![0u32; (supplied_size as usize).div_ceil(size_of::<u32>())];
        // SAFETY: The aligned output vector covers `supplied_size` bytes and `size` is writable.
        let ret = unsafe {
            if tcp {
                GetExtendedTcpTable(
                    Some(buf.as_mut_ptr().cast()),
                    &mut size,
                    false,
                    family,
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                )
            } else {
                GetExtendedUdpTable(
                    Some(buf.as_mut_ptr().cast()),
                    &mut size,
                    false,
                    family,
                    UDP_TABLE_OWNER_PID,
                    0,
                )
            }
        };
        if ret == NO_ERROR.0 {
            // SAFETY: All words were initialized; the byte slice stays within the allocation.
            let bytes = unsafe {
                std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), supplied_size as usize)
            };
            return bytes
                .get(..size as usize)
                .and_then(|bytes| parse_table(bytes, tcp, v6))
                .ok_or_else(|| NativeError {
                    source: source.into(),
                    code: None,
                    message: "端口表的条目数与缓冲区大小不匹配。".into(),
                });
        }
        if ret == ERROR_INSUFFICIENT_BUFFER.0 && size > supplied_size && size <= MAX_TABLE_BYTES {
            continue;
        }
        return Err(native_error(
            source,
            windows::core::Error::from_hresult(
                windows::Win32::Foundation::WIN32_ERROR(ret).to_hresult(),
            ),
        ));
    }
    Err(NativeError {
        source: source.into(),
        code: Some(ERROR_INSUFFICIENT_BUFFER.0),
        message: "端口表缓冲区多次扩容后仍不足。".into(),
    })
}

pub(super) fn native_listening_ports(control: &Control) -> Result<PortsSnapshot, NativeError> {
    let mut result = PortsSnapshot::default();
    for (tcp, v6) in [(true, false), (true, true), (false, false), (false, true)] {
        match query_iphelper_table(tcp, v6, control) {
            Ok(rows) => result.rows.extend(rows),
            Err(e) => result.errors.push(e),
        }
        stopped("IpHelper", control)?;
    }
    if result.errors.len() == 4 {
        return Err(result.errors.remove(0));
    }
    Ok(result)
}

fn format_ole_date(ole: f64) -> Option<String> {
    if !ole.is_finite() || ole <= 2.0 {
        return None;
    }
    let epoch = NaiveDate::from_ymd_opt(1899, 12, 30)?.and_hms_opt(0, 0, 0)?;
    let millis = (ole * 86_400_000.0).round();
    if !millis.is_finite() {
        return None;
    }
    let dt = epoch.checked_add_signed(ChronoDuration::milliseconds(millis as i64))?;
    let year = chrono::Datelike::year(&dt);
    if !(1970..=2200).contains(&year) {
        return None;
    }
    Some(dt.format("%Y-%m-%d %H:%M:%S").to_string())
}

fn task_state_label(state: windows::Win32::System::TaskScheduler::TASK_STATE) -> &'static str {
    if state == TASK_STATE_DISABLED {
        "Disabled"
    } else if state == TASK_STATE_QUEUED {
        "Queued"
    } else if state == TASK_STATE_READY {
        "Ready"
    } else if state == TASK_STATE_RUNNING {
        "Running"
    } else {
        "Unknown"
    }
}

fn extract_task_action(task: &IRegisteredTask) -> Option<String> {
    // SAFETY: The borrowed task is a live Task Scheduler COM object on this apartment.
    let def = unsafe { task.Definition().ok()? };
    // SAFETY: `def` owns the TaskDefinition reference returned by the previous call.
    let actions = unsafe { def.Actions().ok()? };
    let mut count = 0i32;
    // SAFETY: The action collection is live, and `count` is its writable output slot.
    unsafe { actions.Count(&mut count).ok()? };
    for idx in 1..=count {
        // SAFETY: The collection is live and the index lies within its one-based count.
        let Ok(action): Result<IAction, _> = (unsafe { actions.get_Item(idx) }) else {
            continue;
        };
        let mut kind = TASK_ACTION_TYPE::default();
        // SAFETY: The live action writes the type to the initialized output slot.
        if unsafe { action.Type(&mut kind) }.is_ok()
            && kind == TASK_ACTION_EXEC
            && let Ok(exec) = action.cast::<IExecAction>()
        {
            let mut path_bstr = BSTR::new();
            // SAFETY: The execution interface is live, and the path BSTR slot is initialized and writable.
            let path = if unsafe { exec.Path(&mut path_bstr) }.is_ok() {
                path_bstr.to_string()
            } else {
                String::new()
            };
            let mut args_bstr = BSTR::new();
            // SAFETY: The execution interface is live, and the arguments BSTR slot is initialized and writable.
            let args = if unsafe { exec.Arguments(&mut args_bstr) }.is_ok() {
                args_bstr.to_string()
            } else {
                String::new()
            };
            let full = if args.trim().is_empty() {
                path.trim().to_owned()
            } else {
                format!("{} {}", path.trim(), args.trim())
            };
            if !full.is_empty() {
                return Some(task_action_preview(&full));
            }
        }
    }
    None
}

fn task_action_preview(action: &str) -> String {
    let safe = crate::runbook::exec::redact_output(action, false);
    if safe.chars().count() > 140 {
        format!("{}…", safe.chars().take(140).collect::<String>())
    } else {
        safe
    }
}

fn is_windows_builtin_task_folder(path: &str) -> bool {
    let lower = path.trim().to_ascii_lowercase();
    lower == "\\microsoft\\windows" || lower.starts_with("\\microsoft\\windows\\")
}

fn walk_task_folder(
    folder: &ITaskFolder,
    out: &mut Vec<Value>,
    builtin_count: &mut usize,
    errors: &mut Vec<NativeError>,
    control: &Control,
) -> Result<(), NativeError> {
    stopped("TaskScheduler", control)?;
    // SAFETY: The caller supplies a live task folder within the initialized apartment.
    let folder_path = match unsafe { folder.Path() } {
        Ok(path) => path.to_string(),
        Err(e) => {
            errors.push(native_error("TaskScheduler:folder.Path", e));
            return Ok(());
        }
    };
    let source = format!("TaskScheduler:{folder_path}");
    // SAFETY: The live folder and returned task collection remain valid while queried.
    let tasks = unsafe {
        folder
            .GetTasks(TASK_ENUM_HIDDEN.0)
            .and_then(|tasks| Ok((tasks.Count()?, tasks)))
    };
    match tasks {
        Ok((count, _)) if is_windows_builtin_task_folder(&folder_path) => {
            *builtin_count += count.max(0) as usize;
        }
        Ok((count, tasks)) => {
            for idx in 1..=count {
                stopped("TaskScheduler", control)?;
                // SAFETY: The collection is live and the temporary VARIANT holds a one-based index.
                let task = unsafe { tasks.get_Item(&VARIANT::from(idx)) };
                match task.and_then(|task| task_row(&task)) {
                    Ok(row) => out.push(row),
                    Err(e) => errors.push(native_error(&format!("{source}:task[{idx}]"), e)),
                }
            }
        }
        Err(e) => errors.push(native_error(&format!("{source}:GetTasks/Count"), e)),
    }

    // SAFETY: The live folder and returned folder collection remain valid while queried.
    let subfolders = unsafe {
        folder
            .GetFolders(0)
            .and_then(|folders| Ok((folders.Count()?, folders)))
    };
    match subfolders {
        Ok((count, subfolders)) => {
            for idx in 1..=count {
                stopped("TaskScheduler", control)?;
                // SAFETY: The collection is live and the temporary VARIANT holds a one-based index.
                match unsafe { subfolders.get_Item(&VARIANT::from(idx)) } {
                    Ok(sub) => walk_task_folder(&sub, out, builtin_count, errors, control)?,
                    Err(e) => errors.push(native_error(&format!("{source}:folder[{idx}]"), e)),
                }
            }
        }
        Err(e) => errors.push(native_error(&format!("{source}:GetFolders/Count"), e)),
    }
    Ok(())
}

fn task_row(task: &IRegisteredTask) -> windows::core::Result<Value> {
    // SAFETY: These property calls borrow the live registered-task COM interface.
    let name = unsafe { task.Name()? }.to_string();
    // SAFETY: The live task returns an owned path BSTR.
    let path = unsafe { task.Path()? }.to_string();
    // SAFETY: The live task returns a boolean and needs no caller-supplied pointers.
    let enabled = unsafe { task.Enabled() }.map(|b| b.as_bool()).ok();
    // SAFETY: The live task returns a state value and needs no caller-supplied pointers.
    let state = unsafe { task.State() }
        .map(task_state_label)
        .unwrap_or("Unknown");
    Ok(json!({
        "name": name,
        "path": path,
        "enabled": enabled,
        "state": state,
        // SAFETY: The live task returns the last run time by value.
        "lastRun": unsafe { task.LastRunTime() }.ok().and_then(format_ole_date),
        // SAFETY: The live task returns the next run time by value.
        "nextRun": unsafe { task.NextRunTime() }.ok().and_then(format_ole_date),
        "action": extract_task_action(task),
    }))
}

pub(super) fn native_scheduled_tasks(
    control: &Control,
) -> Result<(Vec<Value>, usize, Vec<NativeError>), NativeError> {
    let _com = Com::new()?;
    let service: ITaskService =
        // SAFETY: The worker holds a live COM apartment and requests the registered Task Scheduler class.
        unsafe { CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| native_error("TaskScheduler", e))?;
    let empty = VARIANT::default();
    // SAFETY: The service is live, and each initialized empty VARIANT is borrowed for the call.
    unsafe { service.Connect(&empty, &empty, &empty, &empty) }
        .map_err(|e| native_error("TaskScheduler::Connect", e))?;
    // SAFETY: The connected service and temporary BSTR remain valid through GetFolder.
    let root = unsafe { service.GetFolder(&BSTR::from("\\")) }
        .map_err(|e| native_error("TaskScheduler::GetFolder", e))?;
    let mut tasks = Vec::new();
    let mut builtin_count = 0usize;
    let mut errors = Vec::new();
    walk_task_folder(&root, &mut tasks, &mut builtin_count, &mut errors, control)?;
    tasks.sort_by(|a, b| {
        b["enabled"]
            .as_bool()
            .unwrap_or(false)
            .cmp(&a["enabled"].as_bool().unwrap_or(false))
            .then_with(|| a["path"].as_str().cmp(&b["path"].as_str()))
    });
    Ok((tasks, builtin_count, errors))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_tables_accept_header_only_and_reject_short_rows() {
        for (tcp, v6) in [(true, false), (true, true), (false, false), (false, true)] {
            assert!(parse_table(&[0; 4], tcp, v6).unwrap().is_empty());
            assert!(parse_table(&[0; 3], tcp, v6).is_none());
            assert!(parse_table(&1u32.to_ne_bytes(), tcp, v6).is_none());
        }
        let mut buf = [0u8; 1
            + offset_of!(MIB_UDP6TABLE_OWNER_PID, table)
            + size_of::<MIB_UDP6ROW_OWNER_PID>()];
        let table = &mut buf[1..];
        table[..4].copy_from_slice(&1u32.to_ne_bytes());
        let start = offset_of!(MIB_UDP6TABLE_OWNER_PID, table);
        table[start..start + 16].copy_from_slice(&"fe80::1".parse::<Ipv6Addr>().unwrap().octets());
        let scope = start + offset_of!(MIB_UDP6ROW_OWNER_PID, dwLocalScopeId);
        table[scope..scope + 4].copy_from_slice(&7u32.to_be_bytes());
        let port = start + offset_of!(MIB_UDP6ROW_OWNER_PID, dwLocalPort);
        table[port..port + 2].copy_from_slice(&5353u16.to_be_bytes());
        let rows = parse_table(table, false, true).unwrap();
        assert_eq!(rows[0].local_addr, "fe80::1%7");
        assert_eq!(rows[0].local_port, 5353);
    }

    #[test]
    fn task_actions_mask_recognized_secrets_before_clipping() {
        let action = format!("{} password=fixture-secret-phrase", "x".repeat(125));
        let preview = task_action_preview(&action);
        assert!(preview.ends_with('…'));
        assert!(!preview.contains("fixtur"));
    }

    #[test]
    fn invalid_com_dates_return_none() {
        assert_eq!(
            format_ole_date(25569.0).as_deref(),
            Some("1970-01-01 00:00:00")
        );
        for invalid in [0.0, 1.0e15, f64::INFINITY, f64::NAN] {
            assert!(format_ole_date(invalid).is_none());
        }
    }
}
