use std::collections::BTreeSet;
use std::ffi::c_void;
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
    TASK_ACTION_TYPE, TASK_STATE_DISABLED, TASK_STATE_QUEUED, TASK_STATE_READY, TASK_STATE_RUNNING,
    TaskScheduler,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, Interface};

use super::{Com, Control, NativeError, PortListenerSample, native_error, stopped};

fn decode_port(raw_dword: u32) -> u16 {
    u16::from_be((raw_dword & 0xFFFF) as u16)
}

fn push_tcp_v4(buf: &[u8], out: &mut BTreeSet<(u16, String, String, u32)>) {
    if buf.len() < std::mem::size_of::<u32>() {
        return;
    }
    let table = unsafe { &*(buf.as_ptr().cast::<MIB_TCPTABLE_OWNER_PID>()) };
    let max_rows =
        (buf.len() - std::mem::size_of::<u32>()) / std::mem::size_of::<MIB_TCPROW_OWNER_PID>();
    let count = (table.dwNumEntries as usize).min(max_rows);
    let rows = unsafe { std::slice::from_raw_parts(table.table.as_ptr(), count) };
    for row in rows {
        let addr = Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes()).to_string();
        let port = decode_port(row.dwLocalPort);
        out.insert((port, "TCP".into(), addr, row.dwOwningPid));
    }
}

fn push_tcp_v6(buf: &[u8], out: &mut BTreeSet<(u16, String, String, u32)>) {
    if buf.len() < std::mem::size_of::<u32>() {
        return;
    }
    let table = unsafe { &*(buf.as_ptr().cast::<MIB_TCP6TABLE_OWNER_PID>()) };
    let max_rows =
        (buf.len() - std::mem::size_of::<u32>()) / std::mem::size_of::<MIB_TCP6ROW_OWNER_PID>();
    let count = (table.dwNumEntries as usize).min(max_rows);
    let rows = unsafe { std::slice::from_raw_parts(table.table.as_ptr(), count) };
    for row in rows {
        let addr = Ipv6Addr::from(row.ucLocalAddr).to_string();
        let port = decode_port(row.dwLocalPort);
        out.insert((port, "TCP".into(), addr, row.dwOwningPid));
    }
}

fn push_udp_v4(buf: &[u8], out: &mut BTreeSet<(u16, String, String, u32)>) {
    if buf.len() < std::mem::size_of::<u32>() {
        return;
    }
    let table = unsafe { &*(buf.as_ptr().cast::<MIB_UDPTABLE_OWNER_PID>()) };
    let max_rows =
        (buf.len() - std::mem::size_of::<u32>()) / std::mem::size_of::<MIB_UDPROW_OWNER_PID>();
    let count = (table.dwNumEntries as usize).min(max_rows);
    let rows = unsafe { std::slice::from_raw_parts(table.table.as_ptr(), count) };
    for row in rows {
        let addr = Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes()).to_string();
        let port = decode_port(row.dwLocalPort);
        out.insert((port, "UDP".into(), addr, row.dwOwningPid));
    }
}

fn push_udp_v6(buf: &[u8], out: &mut BTreeSet<(u16, String, String, u32)>) {
    if buf.len() < std::mem::size_of::<u32>() {
        return;
    }
    let table = unsafe { &*(buf.as_ptr().cast::<MIB_UDP6TABLE_OWNER_PID>()) };
    let max_rows =
        (buf.len() - std::mem::size_of::<u32>()) / std::mem::size_of::<MIB_UDP6ROW_OWNER_PID>();
    let count = (table.dwNumEntries as usize).min(max_rows);
    let rows = unsafe { std::slice::from_raw_parts(table.table.as_ptr(), count) };
    for row in rows {
        let addr = Ipv6Addr::from(row.ucLocalAddr).to_string();
        let port = decode_port(row.dwLocalPort);
        out.insert((port, "UDP".into(), addr, row.dwOwningPid));
    }
}

fn query_iphelper_table(
    family: u32,
    is_tcp: bool,
    control: &Control,
) -> Result<Vec<u8>, NativeError> {
    let mut size: u32 = 16 * 1024;
    for _ in 0..5 {
        stopped("IpHelper", control)?;
        let mut buf = vec![0u8; size as usize];
        let ret = unsafe {
            if is_tcp {
                GetExtendedTcpTable(
                    Some(buf.as_mut_ptr().cast::<c_void>()),
                    &mut size,
                    false,
                    family,
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                )
            } else {
                GetExtendedUdpTable(
                    Some(buf.as_mut_ptr().cast::<c_void>()),
                    &mut size,
                    false,
                    family,
                    UDP_TABLE_OWNER_PID,
                    0,
                )
            }
        };
        if ret == NO_ERROR.0 {
            return Ok(buf);
        }
        if ret == ERROR_INSUFFICIENT_BUFFER.0 && size > 0 {
            continue;
        }
        return Err(NativeError {
            source: if is_tcp {
                "GetExtendedTcpTable"
            } else {
                "GetExtendedUdpTable"
            }
            .into(),
            code: Some(ret),
            message: windows::core::Error::from_hresult(
                windows::Win32::Foundation::WIN32_ERROR(ret).to_hresult(),
            )
            .message(),
        });
    }
    Err(NativeError {
        source: "IpHelper".into(),
        code: Some(ERROR_INSUFFICIENT_BUFFER.0),
        message: "端口表缓冲区多次扩容后仍不足。".into(),
    })
}

pub(super) fn native_listening_ports(
    control: &Control,
) -> Result<Vec<PortListenerSample>, NativeError> {
    let mut entries = BTreeSet::new();
    let tcp4 = query_iphelper_table(u32::from(AF_INET.0), true, control)?;
    push_tcp_v4(&tcp4, &mut entries);
    let tcp6 = query_iphelper_table(u32::from(AF_INET6.0), true, control)?;
    push_tcp_v6(&tcp6, &mut entries);
    let udp4 = query_iphelper_table(u32::from(AF_INET.0), false, control)?;
    push_udp_v4(&udp4, &mut entries);
    let udp6 = query_iphelper_table(u32::from(AF_INET6.0), false, control)?;
    push_udp_v6(&udp6, &mut entries);

    // Order TCP listeners ahead of UDP so high-volume UDP endpoints (e.g. mDNS/SSDP)
    // do not crowd out listening TCP service ports under `top` truncation.
    let mut rows: Vec<PortListenerSample> = entries
        .into_iter()
        .map(|(local_port, proto, local_addr, pid)| PortListenerSample {
            proto,
            local_addr,
            local_port,
            pid,
        })
        .collect();
    rows.sort_by(|a, b| {
        let rank = |p: &str| if p == "TCP" { 0u8 } else { 1u8 };
        rank(&a.proto)
            .cmp(&rank(&b.proto))
            .then_with(|| a.local_port.cmp(&b.local_port))
            .then_with(|| a.pid.cmp(&b.pid))
            .then_with(|| a.local_addr.cmp(&b.local_addr))
    });
    Ok(rows)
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
    let dt = epoch + ChronoDuration::milliseconds(millis as i64);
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
    let def = unsafe { task.Definition().ok()? };
    let actions = unsafe { def.Actions().ok()? };
    let mut count = 0i32;
    unsafe { actions.Count(&mut count).ok()? };
    for idx in 1..=count {
        let Ok(action): Result<IAction, _> = (unsafe { actions.get_Item(idx) }) else {
            continue;
        };
        let mut kind = TASK_ACTION_TYPE::default();
        if unsafe { action.Type(&mut kind) }.is_ok()
            && kind == TASK_ACTION_EXEC
            && let Ok(exec) = action.cast::<IExecAction>()
        {
            let mut path_bstr = BSTR::new();
            let path = if unsafe { exec.Path(&mut path_bstr) }.is_ok() {
                path_bstr.to_string()
            } else {
                String::new()
            };
            let mut args_bstr = BSTR::new();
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
                let clipped = if full.chars().count() > 140 {
                    format!("{}…", full.chars().take(140).collect::<String>())
                } else {
                    full
                };
                return Some(clipped);
            }
        }
    }
    None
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
    let folder_path = unsafe { folder.Path() }
        .map(|b| b.to_string())
        .unwrap_or_default();

    if is_windows_builtin_task_folder(&folder_path) {
        if let Ok(tasks) = unsafe { folder.GetTasks(0) }
            && let Ok(cnt) = unsafe { tasks.Count() }
        {
            *builtin_count += usize::try_from(cnt.max(0)).unwrap_or(0);
        }
    } else {
        match unsafe { folder.GetTasks(0) } {
            Ok(tasks) => {
                let count = unsafe { tasks.Count().unwrap_or(0) };
                for idx in 1..=count {
                    stopped("TaskScheduler", control)?;
                    let Ok(task) = (unsafe { tasks.get_Item(&VARIANT::from(idx)) }) else {
                        continue;
                    };
                    let name = unsafe { task.Name() }
                        .map(|b| b.to_string())
                        .unwrap_or_default();
                    let path = unsafe { task.Path() }
                        .map(|b| b.to_string())
                        .unwrap_or_default();
                    let enabled = unsafe { task.Enabled() }.map(|b| b.as_bool()).ok();
                    let state = unsafe { task.State() }
                        .map(task_state_label)
                        .unwrap_or("Unknown");
                    let last_run = unsafe { task.LastRunTime() }.ok().and_then(format_ole_date);
                    let next_run = unsafe { task.NextRunTime() }.ok().and_then(format_ole_date);
                    let action = extract_task_action(&task);
                    out.push(json!({
                        "name": name,
                        "path": path,
                        "enabled": enabled,
                        "state": state,
                        "lastRun": last_run,
                        "nextRun": next_run,
                        "action": action,
                    }));
                }
            }
            Err(e) => {
                errors.push(native_error(&format!("TaskScheduler:{folder_path}"), e));
            }
        }
    }

    match unsafe { folder.GetFolders(0) } {
        Ok(subfolders) => {
            let count = unsafe { subfolders.Count().unwrap_or(0) };
            for idx in 1..=count {
                stopped("TaskScheduler", control)?;
                if let Ok(sub) = unsafe { subfolders.get_Item(&VARIANT::from(idx)) } {
                    walk_task_folder(&sub, out, builtin_count, errors, control)?;
                }
            }
        }
        Err(e) => {
            errors.push(native_error(&format!("TaskScheduler:{folder_path}"), e));
        }
    }
    Ok(())
}

pub(super) fn native_scheduled_tasks(
    control: &Control,
) -> Result<(Vec<Value>, usize, Vec<NativeError>), NativeError> {
    let _com = Com::new()?;
    let service: ITaskService =
        unsafe { CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| native_error("TaskScheduler", e))?;
    let empty = VARIANT::default();
    unsafe { service.Connect(&empty, &empty, &empty, &empty) }
        .map_err(|e| native_error("TaskScheduler::Connect", e))?;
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
