use super::win_native::{
    CIMV2, Control, DiagnosticSource, ProcessSample, add_errors, collect, number, rounded,
};
use chrono::{FixedOffset, NaiveDateTime, TimeZone, Utc};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SysScope {
    #[default]
    Overview,
    Proc,
    Io,
    Gpu,
    Sensor,
    Ports,
}
#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SysInput {
    /// 查询范围："overview" 整机概览（默认）、"proc" CPU/内存进程排行、"io" 磁盘 I/O 进程与物理盘队列、"gpu" 显卡与显存、"sensor" 温度/风扇/功耗传感器、"ports" 本机 TCP 监听与 UDP 绑定端口。
    #[serde(default)]
    pub scope: SysScope,
    /// 返回进程、设备或监听端口排行条数上限（1–50；ports 默认 50，其余默认 10）。
    #[schemars(range(min = 1, max = 50))]
    pub top: Option<usize>,
    /// 仅 scope="ports" 时有效：按目标端口号列表过滤（最多 64 个），省略时返回去重后的监听端口排行。
    pub ports: Option<Vec<u16>>,
}

pub fn run(
    source: &dyn DiagnosticSource,
    input: SysInput,
    control: &Control,
) -> Result<Value, String> {
    run_with(
        source,
        &super::hardware::NativeHardware::new(),
        input,
        control,
    )
}

pub fn run_with(
    source: &dyn DiagnosticSource,
    hardware: &dyn super::hardware::HardwareSource,
    input: SysInput,
    control: &Control,
) -> Result<Value, String> {
    if let Some(top) = input.top
        && !(1..=50).contains(&top)
    {
        return Err("top 必须是 1–50 之间的整数。".into());
    }
    if let Some(port_filter) = &input.ports {
        if !matches!(input.scope, SysScope::Ports) {
            return Err("ports 过滤列表仅支持 scope: ports。".into());
        }
        if port_filter.len() > 64 {
            return Err("ports 过滤列表最多支持 64 个端口号。".into());
        }
    }
    let top = input.top.unwrap_or(10);
    control.check()?;
    match input.scope {
        SysScope::Io => Ok(json!({"io":super::sys_load::io(source,hardware,top,control)?})),
        SysScope::Gpu => Ok(json!({"gpu":super::sys_load::gpu(source,hardware,top,control)?})),
        SysScope::Sensor => Ok(json!({"sensor":super::sys_load::sensor(hardware,control)?})),
        SysScope::Overview => Ok(json!({"overview": overview(source,control)?})),
        SysScope::Ports => Ok(json!({
            "ports": ports(
                source,
                input.top.unwrap_or(50),
                input.ports.as_deref(),
                control
            )?
        })),
        SysScope::Proc => {
            let first = source.processes(control).map_err(|e| e.to_string())?;
            let started = Instant::now();
            control.sleep(Duration::from_millis(1200))?;
            let second = source.processes(control).map_err(|e| e.to_string())?;
            let elapsed = started.elapsed().as_secs_f64();
            let mut proc_val = process_result(
                &first,
                &second,
                elapsed,
                std::thread::available_parallelism().map_or(1, usize::from),
                top,
            );
            populate_top_paths(source, &second, &mut proc_val);
            Ok(json!({"proc": proc_val}))
        }
    }
}

fn populate_top_paths(
    source: &dyn DiagnosticSource,
    samples: &[ProcessSample],
    proc_val: &mut Value,
) {
    let created_by_pid: HashMap<u32, u64> = samples.iter().map(|p| (p.pid, p.created)).collect();
    let mut missing: Vec<(u32, u64)> = Vec::new();
    for key in ["byCpu", "byMem"] {
        if let Some(arr) = proc_val[key].as_array() {
            for row in arr {
                if row["path"].is_null()
                    && let Some(pid) = row["pid"].as_u64().and_then(|v| u32::try_from(v).ok())
                    && !missing.iter().any(|(p, _)| *p == pid)
                {
                    let created = created_by_pid.get(&pid).copied().unwrap_or(0);
                    missing.push((pid, created));
                }
            }
        }
    }
    if missing.is_empty() {
        return;
    }
    let mut slots: Vec<(u32, u64, Option<String>)> = missing
        .into_iter()
        .map(|(pid, created)| (pid, created, None))
        .collect();
    source.fill_process_paths(&mut slots);
    let resolved: HashMap<u32, String> = slots
        .into_iter()
        .filter_map(|(pid, _, path)| path.map(|p| (pid, p)))
        .collect();
    if resolved.is_empty() {
        return;
    }
    for key in ["byCpu", "byMem"] {
        if let Some(arr) = proc_val[key].as_array_mut() {
            for row in arr {
                if row["path"].is_null()
                    && let Some(pid) = row["pid"].as_u64().and_then(|v| u32::try_from(v).ok())
                    && let Some(path) = resolved.get(&pid)
                {
                    row["path"] = json!(path);
                }
            }
        }
    }
}

pub fn process_result(
    first: &[ProcessSample],
    second: &[ProcessSample],
    interval: f64,
    cores: usize,
    top: usize,
) -> Value {
    let first: HashMap<_, _> = first.iter().map(|p| ((p.pid, p.created), p)).collect();
    let rows:Vec<Value>=second.iter().filter_map(|p| {
        let previous=first.get(&(p.pid,p.created))?;
        let delta=p.cpu_100ns.checked_sub(previous.cpu_100ns)?;
        Some(json!({"name":p.name,"pid":p.pid,"wsMB":p.working_set.map(|v|rounded(v as f64/1048576.0,0)),"cpuPct":rounded(100.0*delta as f64/10_000_000.0/interval/cores.max(1) as f64,1).clamp(0.0,100.0),"path":p.path}))
    }).collect();
    let mut cpu = rows.clone();
    let mut mem = rows.clone();
    cpu.sort_by(|a, b| {
        b["cpuPct"]
            .as_f64()
            .unwrap_or_default()
            .total_cmp(&a["cpuPct"].as_f64().unwrap_or_default())
    });
    mem.sort_by(|a, b| {
        b["wsMB"]
            .as_f64()
            .unwrap_or(-1.0)
            .total_cmp(&a["wsMB"].as_f64().unwrap_or(-1.0))
    });
    cpu.truncate(top);
    mem.truncate(top);
    json!({"cores":cores,"totalProcs":rows.len(),"intervalSec":rounded(interval,2),"byCpu":cpu,"byMem":mem,"notice":"CPU 按实际采样间隔与逻辑核数计算平均占用率；wsMB 为工作集 MiB。权限不足时 path 为 null，新建、退出或 PID 已复用的进程不参与差分。"})
}

fn overview(source: &dyn DiagnosticSource, control: &Control) -> Result<Value, String> {
    let mut errors = Vec::new();
    match source.native_overview(control) {
        Ok(Some(mut native)) => {
            errors.extend(std::mem::take(&mut native.errors));
            if native.cpu_total_pct.is_none() {
                let cpu = collect(
                    source,
                    CIMV2,
                    "SELECT Name,PercentProcessorTime FROM Win32_PerfFormattedData_PerfOS_Processor",
                    control,
                    &mut errors,
                );
                native.cpu_total_pct = cpu
                    .iter()
                    .find(|r| r["Name"] == "_Total")
                    .and_then(|r| number(r, "PercentProcessorTime"));
            }
            if native.total_mb.is_none() {
                let os = collect(
                    source,
                    CIMV2,
                    "SELECT TotalVisibleMemorySize,FreePhysicalMemory FROM Win32_OperatingSystem",
                    control,
                    &mut errors,
                )
                .into_iter()
                .next()
                .unwrap_or_default();
                let total = number(&os, "TotalVisibleMemorySize").map(|v| v / 1024.0);
                let free = number(&os, "FreePhysicalMemory").map(|v| v / 1024.0);
                let used = total.zip(free).map(|(t, f)| (t - f).max(0.0));
                native.total_mb = total.map(|v| rounded(v, 0));
                native.free_mb = free.map(|v| rounded(v, 0));
                native.used_mb = used.map(|v| rounded(v, 0));
                native.used_pct = used
                    .zip(total)
                    .filter(|(_, t)| *t > 0.0)
                    .map(|(u, t)| rounded(u / t * 100.0, 1));
            }
            if native.nonpaged_mb.is_none() {
                let pool = collect(
                    source,
                    CIMV2,
                    "SELECT PoolNonpagedBytes,PoolPagedBytes FROM Win32_PerfFormattedData_PerfOS_Memory",
                    control,
                    &mut errors,
                )
                .into_iter()
                .next()
                .unwrap_or_default();
                native.nonpaged_mb =
                    number(&pool, "PoolNonpagedBytes").map(|v| rounded(v / 1048576.0, 0));
                native.paged_mb =
                    number(&pool, "PoolPagedBytes").map(|v| rounded(v / 1048576.0, 0));
            }
            let pagefile = match native.pagefile {
                Some(rows) => rows,
                None => collect(
                    source,
                    CIMV2,
                    "SELECT Name,AllocatedBaseSize,CurrentUsage,PeakUsage FROM Win32_PageFileUsage",
                    control,
                    &mut errors,
                )
                .iter()
                .map(|r| {
                    super::win_native::selected(
                        r,
                        &[
                            ("name", "Name"),
                            ("allocMB", "AllocatedBaseSize"),
                            ("usedMB", "CurrentUsage"),
                            ("peakMB", "PeakUsage"),
                        ],
                    )
                })
                .collect(),
            };
            control.check()?;
            let has_any = native.cpu_total_pct.is_some()
                || native.total_mb.is_some()
                || native.nonpaged_mb.is_some()
                || !pagefile.is_empty()
                || native.uptime.is_some()
                || native.cpu.is_some();
            if !has_any && !errors.is_empty() {
                let summary = errors
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("；");
                return Err(format!(
                    "整机信息采集全部失败（{summary}），请检查系统性能数据权限或 WMI 服务状态。"
                ));
            }
            let mut result = json!({
                "cpuTotalPct": native.cpu_total_pct,
                "logicalCores": native.logical_cores,
                "mem": {
                    "totalMB": native.total_mb,
                    "freeMB": native.free_mb,
                    "usedMB": native.used_mb,
                    "usedPct": native.used_pct,
                },
                "pagefile": pagefile,
                "pool": {
                    "nonpagedMB": native.nonpaged_mb,
                    "pagedMB": native.paged_mb,
                },
                "machine": {
                    "vendor": native.vendor,
                    "model": native.model,
                    "cpu": native.cpu,
                    "physicalCores": native.physical_cores,
                    "bios": native.bios,
                    "biosDate": native.bios_date,
                },
                "uptime": native.uptime,
                "notice": "Windows 原生 Win32 快照。内存与内核池单位为 MiB；cpuTotalPct 为 200ms 短窗 GetSystemTimes 差分均值。null 表示未采集到数据，部分失败见 collectionErrors。"
            });
            add_errors(&mut result, errors);
            return Ok(result);
        }
        Ok(None) => {}
        Err(e) => errors.push(e),
    }
    let wmi_start_errors = errors.len();
    let cpu = collect(
        source,
        CIMV2,
        "SELECT Name,PercentProcessorTime FROM Win32_PerfFormattedData_PerfOS_Processor",
        control,
        &mut errors,
    );
    let os=collect(source,CIMV2,"SELECT TotalVisibleMemorySize,FreePhysicalMemory,LastBootUpTime FROM Win32_OperatingSystem",control,&mut errors).into_iter().next().unwrap_or_default();
    let pages = collect(
        source,
        CIMV2,
        "SELECT Name,AllocatedBaseSize,CurrentUsage,PeakUsage FROM Win32_PageFileUsage",
        control,
        &mut errors,
    );
    let pool = collect(
        source,
        CIMV2,
        "SELECT PoolNonpagedBytes,PoolPagedBytes FROM Win32_PerfFormattedData_PerfOS_Memory",
        control,
        &mut errors,
    )
    .into_iter()
    .next()
    .unwrap_or_default();
    let cs = collect(
        source,
        CIMV2,
        "SELECT Manufacturer,Model,NumberOfLogicalProcessors FROM Win32_ComputerSystem",
        control,
        &mut errors,
    )
    .into_iter()
    .next()
    .unwrap_or_default();
    let bios = collect(
        source,
        CIMV2,
        "SELECT Manufacturer,SMBIOSBIOSVersion,ReleaseDate FROM Win32_BIOS",
        control,
        &mut errors,
    )
    .into_iter()
    .next()
    .unwrap_or_default();
    let processors = collect(
        source,
        CIMV2,
        "SELECT Name,NumberOfCores FROM Win32_Processor",
        control,
        &mut errors,
    );
    control.check()?;
    if errors.len().saturating_sub(wmi_start_errors) == 7 {
        return Err("整机信息采集全部失败，请检查 WMI 服务状态。".into());
    }
    let total = number(&os, "TotalVisibleMemorySize").map(|v| v / 1024.0);
    let free = number(&os, "FreePhysicalMemory").map(|v| v / 1024.0);
    let used = total.zip(free).map(|(t, f)| (t - f).max(0.0));
    let boot = os["LastBootUpTime"].as_str().and_then(parse_dmtf);
    let uptime=boot.map(|boot|{
        let minutes=(Utc::now()-boot).num_minutes().max(0);
        json!({"bootTime":boot.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string(),"text":format!("{}天{}小时{}分",minutes/1440,minutes%1440/60,minutes%60),"totalHours":rounded(minutes as f64/60.0,1)})
    });
    let cores: Option<f64> = processors
        .iter()
        .map(|p| number(p, "NumberOfCores"))
        .try_fold(0.0, |sum, v| v.map(|n| sum + n));
    let bios_label = ["Manufacturer", "SMBIOSBIOSVersion"]
        .iter()
        .filter_map(|key| bios[*key].as_str().map(str::trim))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut result = json!({
        "cpuTotalPct":cpu.iter().find(|r|r["Name"]=="_Total").and_then(|r|number(r,"PercentProcessorTime")),
        "logicalCores":number(&cs,"NumberOfLogicalProcessors"),
        "mem":{"totalMB":total.map(|v|rounded(v,0)),"freeMB":free.map(|v|rounded(v,0)),"usedMB":used.map(|v|rounded(v,0)),"usedPct":used.zip(total).filter(|(_,t)|*t>0.0).map(|(u,t)|rounded(u/t*100.0,1))},
        "pagefile":pages.iter().map(|r|super::win_native::selected(r,&[("name","Name"),("allocMB","AllocatedBaseSize"),("usedMB","CurrentUsage"),("peakMB","PeakUsage")])).collect::<Vec<_>>(),
        "pool":{"nonpagedMB":number(&pool,"PoolNonpagedBytes").map(|v|rounded(v/1048576.0,0)),"pagedMB":number(&pool,"PoolPagedBytes").map(|v|rounded(v/1048576.0,0))},
        "machine":{"vendor":cs["Manufacturer"],"model":cs["Model"],"cpu":processors.first().and_then(|p|p["Name"].as_str()).map(|s|s.split_whitespace().collect::<Vec<_>>().join(" ")),"physicalCores":cores.filter(|v|*v>0.0),"bios":(!bios_label.is_empty()).then_some(bios_label),"biosDate":bios["ReleaseDate"].as_str().and_then(parse_dmtf).map(|d|d.format("%Y-%m-%d").to_string())},
        "uptime":uptime,"notice":"Windows 原生 WMI 快照。内存与内核池单位为 MiB；cpuTotalPct 为系统格式化计数器当前值。null 表示未采集到数据，部分失败见 collectionErrors。"
    });
    add_errors(&mut result, errors);
    Ok(result)
}

fn ports(
    source: &dyn DiagnosticSource,
    top: usize,
    port_filter: Option<&[u16]>,
    control: &Control,
) -> Result<Value, String> {
    let mut errors = Vec::new();
    let listeners_raw = match source.native_listening_ports(control) {
        Ok(Some(snapshot)) => {
            errors.extend(snapshot.errors);
            snapshot.rows
        }
        Ok(None) => {
            errors.push(super::win_native::NativeError {
                source: "IpHelper".into(),
                code: None,
                message: "当前诊断源未提供原生端口枚举能力。".into(),
            });
            Vec::new()
        }
        Err(e) => return Err(e.to_string()),
    };

    // Collapse multiple bound local addresses (e.g. `0.0.0.0` + `::`) for the same
    // `(proto, localPort, pid)` so `top=50` fits far more distinct services, then sort TCP before UDP.
    let mut by_endpoint = HashMap::<_, std::collections::BTreeSet<_>>::new();
    for row in listeners_raw {
        if let Some(filter) = port_filter
            && !filter.is_empty()
            && !filter.contains(&row.local_port)
        {
            continue;
        }
        by_endpoint
            .entry((row.proto, row.local_port, row.pid))
            .or_default()
            .insert(row.local_addr);
    }
    let mut grouped: Vec<_> = by_endpoint
        .into_iter()
        .map(|((proto, port, pid), addrs)| (proto, port, pid, addrs))
        .collect();
    grouped.sort_by(|a, b| {
        let rank = |p: &str| if p == "TCP" { 0u8 } else { 1u8 };
        rank(&a.0)
            .cmp(&rank(&b.0))
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });

    let total = grouped.len();
    let truncated = total > top;
    grouped.truncate(top);
    control.check()?;
    let procs = if grouped.iter().any(|row| row.2 != 0) {
        match source.processes(control) {
            Ok(list) => list,
            Err(e) => {
                errors.push(e);
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    let mut proc_by_pid: HashMap<u32, (String, u64, Option<String>)> = HashMap::new();
    for p in &procs {
        proc_by_pid
            .entry(p.pid)
            .or_insert_with(|| (p.name.clone(), p.created, p.path.clone()));
    }

    let mut missing_paths: Vec<(u32, u64, Option<String>)> = Vec::new();
    for (_, _, pid, _) in &grouped {
        if *pid == 0 {
            continue;
        }
        if let Some((_, created, path)) = proc_by_pid.get(pid)
            && path.is_none()
            && !missing_paths.iter().any(|(p, _, _)| p == pid)
        {
            missing_paths.push((*pid, *created, None));
        }
    }
    if !missing_paths.is_empty() {
        source.fill_process_paths(&mut missing_paths);
        for (pid, _, path) in missing_paths {
            if let Some(p) = path
                && let Some(entry) = proc_by_pid.get_mut(&pid)
            {
                entry.2 = Some(p);
            }
        }
    }

    control.check()?;
    let listeners: Vec<Value> = grouped
        .into_iter()
        .map(|(proto, local_port, pid, addrs)| {
            let (process, path) = if pid == 0 {
                (None, None)
            } else if let Some((name, _, p)) = proc_by_pid.get(&pid) {
                (Some(name.clone()), p.clone())
            } else {
                (None, None)
            };
            json!({
                "proto": proto,
                "localAddr": addrs.into_iter().collect::<Vec<_>>().join(", "),
                "localPort": local_port,
                "pid": pid,
                "process": process,
                "path": path,
            })
        })
        .collect();

    let mut result = json!({
        "total": total,
        "truncated": truncated,
        "listeners": listeners,
        "notice": "只读枚举本机 TCP 监听与 UDP 绑定端点（按协议 TCP 优先与端口号升序，同进程同端口多地址已合并）。未取得进程归属时 process 为 null；普通权限下部分系统进程路径为 null。"
    });
    add_errors(&mut result, errors);
    Ok(result)
}

pub fn definition(source: std::sync::Arc<dyn DiagnosticSource>) -> pi_session::ToolDefinition {
    let hardware = std::sync::Arc::new(super::hardware::NativeHardware::new());
    let mut tool = pi_session::ToolDefinition::from_typed(
        "sys",
        "sys",
        "只读系统检查：overview 整机概况、proc 进程 CPU/内存排行、io 物理盘与进程 I/O、gpu GPU 引擎与显存、sensor ACPI 热区与处理器频率、ports 本机 TCP 监听与 UDP 绑定端口。",
        move |_, input: SysInput, cancel, _, _| {
            let source = source.clone();
            let hardware = hardware.clone();
            async move {
                let result = super::execute(
                    source,
                    input,
                    cancel.unwrap_or_default(),
                    Duration::from_secs(30),
                    move |source, input, control| {
                        run_with(source, hardware.as_ref(), input, control)
                    },
                )
                .await?;
                super::result::diagnostic_result(result)
            }
        },
    );
    tool.prompt_snippet = Some(
        "只读查询整机负载、进程、磁盘 I/O、GPU、ACPI 热区与处理器频率及端口监听。遵循 notice 的采样口径，缺失或降级项不表示正常。"
            .into(),
    );
    tool.output_schema = Some(output_schema());
    tool
}

pub fn output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "overview": {
                "type": "object",
                "properties": {
                    "cpuTotalPct": { "type": ["number", "null"] },
                    "logicalCores": { "type": ["number", "null"] },
                    "mem": {
                        "type": "object",
                        "properties": {
                            "totalMB": { "type": ["number", "null"] },
                            "freeMB": { "type": ["number", "null"] },
                            "usedMB": { "type": ["number", "null"] },
                            "usedPct": { "type": ["number", "null"] }
                        }
                    },
                    "pagefile": { "type": "array", "items": { "type": "object" } },
                    "pool": {
                        "type": "object",
                        "properties": {
                            "nonpagedMB": { "type": ["number", "null"] },
                            "pagedMB": { "type": ["number", "null"] }
                        }
                    },
                    "machine": { "type": "object" },
                    "uptime": {
                        "type": ["object", "null"],
                        "properties": {
                            "bootTime": { "type": ["string", "null"] },
                            "text": { "type": ["string", "null"] },
                            "totalHours": { "type": ["number", "null"] }
                        }
                    },
                    "notice": { "type": "string" }
                }
            },
            "proc": {
                "type": "object",
                "properties": {
                    "cores": { "type": "integer" },
                    "totalProcs": { "type": "integer" },
                    "intervalSec": { "type": "number" },
                    "byCpu": { "type": "array", "items": { "type": "object", "properties": { "name": { "type": "string" }, "pid": { "type": "integer" }, "wsMB": { "type": ["number", "null"] }, "cpuPct": { "type": "number" }, "path": { "type": ["string", "null"] } } } },
                    "byMem": { "type": "array", "items": { "type": "object", "properties": { "name": { "type": "string" }, "pid": { "type": "integer" }, "wsMB": { "type": ["number", "null"] }, "cpuPct": { "type": "number" }, "path": { "type": ["string", "null"] } } } },
                    "notice": { "type": "string" }
                }
            },
            "io": {
                "type": "object",
                "properties": {
                    "intervalSec": { "type": "number" },
                    "disks": { "type": "array", "items": { "type": "object" } },
                    "byIo": { "type": "array", "items": { "type": "object" } },
                    "notice": { "type": "string" }
                }
            },
            "gpu": {
                "type": "object",
                "properties": {
                    "byGpuPct": { "type": "array", "items": { "type": "object" } },
                    "byDedicatedMB": { "type": "array", "items": { "type": "object" } },
                    "adapterMemory": { "type": "array", "items": { "type": "object" } },
                    "adapters": { "type": "array", "items": { "type": "object" } },
                    "nvidia": { "type": ["array", "null"], "items": { "type": "object" } },
                    "notice": { "type": "string" }
                }
            },
            "sensor": {
                "type": "object",
                "properties": {
                    "thermalZones": { "type": "array", "items": { "type": "object" } },
                    "frequency": { "type": "object" },
                    "notice": { "type": "string" }
                }
            },
            "ports": {
                "type": "object",
                "properties": {
                    "total": { "type": "integer" },
                    "truncated": { "type": "boolean" },
                    "listeners": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "proto": { "type": "string" },
                                "localAddr": { "type": "string" },
                                "localPort": { "type": "integer" },
                                "pid": { "type": "integer" },
                                "process": { "type": ["string", "null"] },
                                "path": { "type": ["string", "null"] }
                            }
                        }
                    },
                    "notice": { "type": "string" }
                }
            }
        }
    })
}

fn parse_dmtf(text: &str) -> Option<chrono::DateTime<Utc>> {
    if text.len() < 25 || !text.is_ascii() {
        return None;
    }
    let date = NaiveDateTime::parse_from_str(&text[..14], "%Y%m%d%H%M%S").ok()?;
    let minutes: i32 = text[22..25].parse().ok()?;
    let sign = match &text[21..22] {
        "+" => 1,
        "-" => -1,
        _ => return None,
    };
    FixedOffset::east_opt(sign * minutes * 60)?
        .from_local_datetime(&date)
        .single()
        .map(|d| d.with_timezone(&Utc))
}
