use super::hardware::{CounterBatch, CounterSet, HardwareSource};
use super::win_native::{
    CIMV2, Control, DiagnosticSource, NativeError, ProcessSample, add_errors, collect, number,
    rounded,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, Instant};

const IO_PROCESS: &str =
    "SELECT ProcessId,Name,CreationDate,ReadTransferCount,WriteTransferCount FROM Win32_Process";
const IO_DISK: &str = "SELECT Name,CurrentDiskQueueLength,PercentIdleTime,DiskReadBytesPersec,DiskWriteBytesPersec FROM Win32_PerfFormattedData_PerfDisk_PhysicalDisk";

pub fn io(
    source: &dyn DiagnosticSource,
    hardware: &dyn HardwareSource,
    top: usize,
    control: &Control,
) -> Result<Value, String> {
    let mut errors = Vec::new();
    match source.processes(control) {
        Ok(first) if !first.is_empty() && first.iter().any(|p| p.read_bytes.is_some()) => {
            let started = Instant::now();
            let pdh_batch = hardware.counters(CounterSet::DiskIo, control);
            let remaining = Duration::from_millis(1200).saturating_sub(started.elapsed());
            if !remaining.is_zero() {
                control.sleep(remaining)?;
            }
            let second = match source.processes(control) {
                Ok(rows) if rows.iter().any(|p| p.read_bytes.is_some()) => rows,
                Ok(_) => {
                    errors.push(error(
                        "Process",
                        "第二次进程快照回退到无 I/O 计数器模式，无法完成进程读写差分。",
                    ));
                    Vec::new()
                }
                Err(e) => {
                    errors.push(e);
                    Vec::new()
                }
            };
            let elapsed = started.elapsed().as_secs_f64();
            let mut disk_ok = false;
            let mut physical = match pdh_batch {
                Ok(b) => {
                    errors.extend(b.errors.clone());
                    let rows = pdh_disks(&b);
                    if !rows.is_empty() {
                        disk_ok = true;
                    }
                    rows
                }
                Err(e) => {
                    errors.push(error("PhysicalDisk", &e));
                    Vec::new()
                }
            };
            if !disk_ok {
                let err_before = errors.len();
                let wmi_disks = collect(source, CIMV2, IO_DISK, control, &mut errors);
                if errors.len() == err_before {
                    disk_ok = true;
                }
                physical = wmi_physical_disks(&wmi_disks);
            }
            control.check()?;
            if second.is_empty() && !disk_ok {
                let summary = errors
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("；");
                return Err(format!(
                    "进程与物理盘 I/O 采集全部失败（{summary}），请检查 PDH 与 WMI 服务状态。"
                ));
            }
            let mut result = io_native_result(&first, &second, physical, elapsed, top);
            add_errors(&mut result, errors);
            return Ok(result);
        }
        _ => {}
    }
    let first = collect(source, CIMV2, IO_PROCESS, control, &mut errors);
    let started = Instant::now();
    // The formatted provider's first read warms the sampling window.
    let _ = collect(source, CIMV2, IO_DISK, control, &mut errors);
    control.sleep(Duration::from_millis(1200))?;
    let second = collect(source, CIMV2, IO_PROCESS, control, &mut errors);
    let elapsed = started.elapsed().as_secs_f64();
    let disks = collect(source, CIMV2, IO_DISK, control, &mut errors);
    control.check()?;
    if errors.len() == 4 {
        let summary = errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("；");
        return Err(format!(
            "进程与物理盘 I/O 采集全部失败（{summary}），请检查 PDH 与 WMI 服务状态。"
        ));
    }
    let mut result = io_result(&first, &second, &disks, elapsed, top);
    add_errors(&mut result, errors);
    Ok(result)
}

fn pdh_disks(batch: &CounterBatch) -> Vec<Value> {
    #[derive(Default)]
    struct DiskRow {
        queue: Option<f64>,
        idle: Option<f64>,
        read: Option<f64>,
        write: Option<f64>,
    }
    let mut map: BTreeMap<String, DiskRow> = BTreeMap::new();
    for s in &batch.samples {
        if s.instance == "_Total" || !s.value.is_finite() {
            continue;
        }
        let row = map.entry(s.instance.clone()).or_default();
        match s.counter.as_str() {
            "queue" => row.queue = Some(rounded(s.value.max(0.0), 1)),
            "idle" => row.idle = Some(s.value),
            "read" => row.read = Some(rounded(s.value.max(0.0) / 1024.0, 0)),
            "write" => row.write = Some(rounded(s.value.max(0.0) / 1024.0, 0)),
            _ => {}
        }
    }
    let mut physical: Vec<Value> = map
        .into_iter()
        .map(|(disk, r)| {
            json!({
                "disk": disk,
                "queueLen": r.queue,
                "busyPct": r.idle.map(|v| rounded((100.0 - v).clamp(0.0, 100.0), 1)),
                "readKBs": r.read,
                "writeKBs": r.write,
            })
        })
        .collect();
    descending(&mut physical, "busyPct");
    physical
}

fn wmi_physical_disks(disks: &[Value]) -> Vec<Value> {
    let mut physical: Vec<_> = disks
        .iter()
        .filter(|d| d["Name"] != "_Total")
        .map(|d| {
            json!({
                "disk":d["Name"],"queueLen":number(d,"CurrentDiskQueueLength"),
                "busyPct":number(d,"PercentIdleTime").map(|v|rounded((100.0-v).clamp(0.0,100.0),1)),
                "readKBs":number(d,"DiskReadBytesPersec").map(|v|rounded(v/1024.0,0)),
                "writeKBs":number(d,"DiskWriteBytesPersec").map(|v|rounded(v/1024.0,0))
            })
        })
        .collect();
    descending(&mut physical, "busyPct");
    physical
}

pub fn io_native_result(
    first: &[ProcessSample],
    second: &[ProcessSample],
    physical: Vec<Value>,
    interval: f64,
    top: usize,
) -> Value {
    let before: HashMap<_, _> = first.iter().map(|p| ((p.pid, p.created), p)).collect();
    let mut by_io: Vec<_> = second
        .iter()
        .filter_map(|p| {
            let old = before.get(&(p.pid, p.created))?;
            let read = p.read_bytes?.checked_sub(old.read_bytes?)?;
            let write = p.write_bytes?.checked_sub(old.write_bytes?)?;
            if !interval.is_finite() || interval <= 0.0 {
                return None;
            }
            let rate = (read as f64 + write as f64) / interval / 1024.0;
            if rate <= 0.0 {
                return None;
            }
            let name = p.name.strip_suffix(".exe").unwrap_or(&p.name);
            Some(json!({"name": name, "pid": p.pid, "ioKBs": rounded(rate, 1)}))
        })
        .collect();
    descending(&mut by_io, "ioKBs");
    by_io.truncate(top);
    json!({
        "intervalSec": rounded(interval, 2),
        "totalProcs": second.len(),
        "disks": physical,
        "byIo": by_io,
        "notice": "disks 为各物理盘队列、忙碌百分比与读写吞吐（KiB/s）；byIo 为相同 PID 与创建时间的进程读写字节差分（KiB/s），按实际采样间隔计算。两套统计口径不同，不可直接相加。新建、退出、PID 复用或计数回退的进程不参与差分。"
    })
}
fn uint(row: &Value, key: &str) -> Option<u64> {
    row[key]
        .as_u64()
        .or_else(|| row[key].as_str()?.parse().ok())
}
pub fn io_result(
    first: &[Value],
    second: &[Value],
    disks: &[Value],
    interval: f64,
    top: usize,
) -> Value {
    let before: HashMap<_, _> = first
        .iter()
        .filter_map(|p| {
            Some((
                (
                    uint(p, "ProcessId")?,
                    p["CreationDate"].as_str()?.to_owned(),
                ),
                p,
            ))
        })
        .collect();
    let mut by_io:Vec<_>=second.iter().filter_map(|p|{
        let pid=uint(p,"ProcessId")?;
        let old=before.get(&(pid,p["CreationDate"].as_str()?.to_owned()))?;
        let read=uint(p,"ReadTransferCount")?.checked_sub(uint(old,"ReadTransferCount")?)?;
        let write=uint(p,"WriteTransferCount")?.checked_sub(uint(old,"WriteTransferCount")?)?;
        if !interval.is_finite() || interval<=0.0 { return None; }
        let rate=(read as f64+write as f64)/interval/1024.0;
        if rate<=0.0 { return None; }
        Some(json!({"name":p["Name"].as_str().map(|n|n.strip_suffix(".exe").unwrap_or(n)),"pid":pid,"ioKBs":rounded(rate,1)}))
    }).collect();
    descending(&mut by_io, "ioKBs");
    by_io.truncate(top);
    let physical = wmi_physical_disks(disks);
    json!({"intervalSec":rounded(interval,2),"totalProcs":second.len(),"disks":physical,"byIo":by_io,
        "notice":"disks 为各物理盘队列、忙碌百分比与读写吞吐（KiB/s）；byIo 为相同 PID 与创建时间的进程读写字节差分（KiB/s），按实际采样间隔计算。两套统计口径不同，不可直接相加。新建、退出、PID 复用或计数回退的进程不参与差分。"})
}
fn descending(rows: &mut [Value], key: &str) {
    rows.sort_by(|a, b| {
        b[key]
            .as_f64()
            .unwrap_or(-1.0)
            .total_cmp(&a[key].as_f64().unwrap_or(-1.0))
    });
}
fn batch(source: &dyn HardwareSource, set: CounterSet, control: &Control) -> CounterBatch {
    match source.counters(set, control) {
        Ok(b) => b,
        Err(message) => CounterBatch {
            samples: vec![],
            errors: match set {
                CounterSet::Gpu => vec![error("engine", &message), error("memory", &message)],
                CounterSet::Sensor => {
                    vec![error("thermal", &message), error("frequency", &message)]
                }
                CounterSet::DiskIo => vec![error("PhysicalDisk", &message)],
            },
        },
    }
}
fn error(key: &str, message: &str) -> NativeError {
    NativeError {
        source: key.into(),
        code: None,
        message: message.into(),
    }
}
fn counter_errors(batch: &CounterBatch) -> Value {
    let mut errors = BTreeMap::<String, String>::new();
    for e in &batch.errors {
        errors
            .entry(e.source.clone())
            .and_modify(|m| {
                m.push('；');
                m.push_str(&e.message);
            })
            .or_insert_with(|| e.message.clone());
    }
    json!(errors)
}
pub fn gpu(
    source: &dyn DiagnosticSource,
    hardware: &dyn HardwareSource,
    top: usize,
    control: &Control,
) -> Result<Value, String> {
    let mut errors = Vec::new();
    let adapters_res = source.query(
        CIMV2,
        "SELECT Name,AdapterCompatibility,DriverVersion,Status,PNPDeviceID FROM Win32_VideoController",
        control,
    );
    let adapters_failed = adapters_res.is_err();
    let adapters = match adapters_res {
        Ok(rows) => rows,
        Err(e) => {
            errors.push(e);
            Vec::new()
        }
    };
    let (mut counters, nvidia) = std::thread::scope(|scope| {
        let nv = scope.spawn(|| hardware.nvidia(control));
        let first = batch(hardware, CounterSet::Gpu, control);
        let nv_res = nv
            .join()
            .unwrap_or_else(|_| Err("NVIDIA 采集子任务异常退出。".into()));
        (first, nv_res)
    });
    control.check()?;
    if counters.errors.iter().any(|e| e.source == "engine")
        && !counters.samples.iter().any(|s| s.counter == "engine")
    {
        let retry = hardware
            .gpu_engine(control)
            .unwrap_or_else(|message| CounterBatch {
                samples: vec![],
                errors: vec![error("engine", &message)],
            });
        counters.errors.retain(|e| e.source != "engine");
        counters
            .errors
            .extend(retry.errors.into_iter().filter(|e| e.source == "engine"));
        counters
            .samples
            .extend(retry.samples.into_iter().filter(|s| s.counter == "engine"));
    }
    let name_map: HashMap<u64, String> = match source.native_process_names(control) {
        Ok(Some(map)) => map,
        Ok(None) => wmi_process_names(&collect(
            source,
            CIMV2,
            "SELECT ProcessId,Name FROM Win32_Process",
            control,
            &mut errors,
        )),
        Err(e) => {
            errors.push(e);
            wmi_process_names(&collect(
                source,
                CIMV2,
                "SELECT ProcessId,Name FROM Win32_Process",
                control,
                &mut errors,
            ))
        }
    };
    let pdh_ok = !counters.samples.is_empty() || counters.errors.is_empty();
    let mut value = gpu_result_with_names(&counters, &adapters, &name_map, top);
    let nvidia_has_data = matches!(nvidia, Ok(Some(Value::Array(_))));
    let nvidia = match nvidia {
        Ok(v) => v.unwrap_or(Value::Null),
        Err(e) => {
            errors.push(error("nvidia-smi", &e));
            json!({"error":e})
        }
    };
    value["nvidia"] = nvidia;
    errors.extend(counters.errors);
    if !pdh_ok && adapters_failed && !nvidia_has_data {
        let summary = errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("；");
        return Err(format!(
            "GPU 诊断所有采集源均失败（{summary}）；若仅需核对显卡型号，可改用 driver(scope: core)。"
        ));
    }
    add_errors(&mut value, errors);
    control.check()?;
    Ok(value)
}
fn wmi_process_names(names: &[Value]) -> HashMap<u64, String> {
    names
        .iter()
        .filter_map(|r| {
            Some((
                uint(r, "ProcessId")?,
                r["Name"].as_str()?.trim_end_matches(".exe").to_owned(),
            ))
        })
        .collect()
}
fn pid(instance: &str) -> Option<u64> {
    let rest = instance.strip_prefix("pid_")?;
    rest.split('_').next()?.parse().ok()
}
pub fn gpu_result(
    counters: &CounterBatch,
    adapters: &[Value],
    names: &[Value],
    top: usize,
) -> Value {
    gpu_result_with_names(counters, adapters, &wmi_process_names(names), top)
}
fn gpu_result_with_names(
    counters: &CounterBatch,
    adapters: &[Value],
    names: &HashMap<u64, String>,
    top: usize,
) -> Value {
    #[derive(Default)]
    struct ProcessMemory {
        local_mb: f64,
        committed_mb: f64,
        shared_mb: f64,
    }
    #[derive(Default)]
    struct AdapterMemory {
        dedicated_mb: f64,
        shared_mb: f64,
        committed_mb: f64,
    }

    let mut engine: BTreeMap<u64, Vec<Value>> = BTreeMap::new();
    let mut memory: BTreeMap<u64, ProcessMemory> = BTreeMap::new();
    let mut adapter_mem: BTreeMap<String, AdapterMemory> = BTreeMap::new();
    for sample in &counters.samples {
        if !sample.value.is_finite() {
            continue;
        }
        match sample.counter.as_str() {
            "adapter_dedicated" if sample.value > 1048576.0 => {
                adapter_mem
                    .entry(sample.instance.clone())
                    .or_default()
                    .dedicated_mb += rounded(sample.value / 1048576.0, 0);
                continue;
            }
            "adapter_shared" if sample.value > 1048576.0 => {
                adapter_mem
                    .entry(sample.instance.clone())
                    .or_default()
                    .shared_mb += rounded(sample.value / 1048576.0, 0);
                continue;
            }
            "adapter_committed" if sample.value > 1048576.0 => {
                adapter_mem
                    .entry(sample.instance.clone())
                    .or_default()
                    .committed_mb += rounded(sample.value / 1048576.0, 0);
                continue;
            }
            "adapter_dedicated" | "adapter_shared" | "adapter_committed" => continue,
            _ => {}
        }
        let Some(id) = pid(&sample.instance) else {
            continue;
        };
        if sample.counter == "engine" {
            let pct = rounded(sample.value.clamp(0.0, 100.0), 1);
            if pct <= 0.0 {
                continue;
            }
            let kind = sample
                .instance
                .split("engtype_")
                .nth(1)
                .and_then(|s| s.split('_').next())
                .unwrap_or("unknown");
            let adapter = sample
                .instance
                .find("luid_")
                .and_then(|start| {
                    sample.instance[start..]
                        .find("_eng_")
                        .map(|end| &sample.instance[start..start + end])
                })
                .unwrap_or("unknown");
            engine
                .entry(id)
                .or_default()
                .push(json!({"adapter":adapter,"type":kind,"gpuPct":pct}));
        } else if sample.value > 1048576.0 {
            let mb = rounded(sample.value / 1048576.0, 0);
            match sample.counter.as_str() {
                "memory" => memory.entry(id).or_default().local_mb += mb,
                "committed" => memory.entry(id).or_default().committed_mb += mb,
                "shared" => memory.entry(id).or_default().shared_mb += mb,
                _ => {}
            }
        }
    }
    let mut by_pct:Vec<Value>=engine.into_iter().map(|(id,engines)|{
        let maximum=engines.iter().filter_map(|e|e["gpuPct"].as_f64()).fold(0.0,f64::max);
        let kinds:BTreeSet<_>=engines.iter().filter_map(|e|e["type"].as_str()).collect();
        json!({"pid":id,"name":names.get(&id),"gpuPct":maximum,"engtypes":kinds.into_iter().collect::<Vec<_>>().join("+"),"engines":engines})
    }).collect();
    let mut by_mem: Vec<Value> = memory
        .into_iter()
        .map(|(id, m)| {
            let mut row = serde_json::Map::new();
            row.insert("pid".into(), json!(id));
            row.insert("name".into(), json!(names.get(&id)));
            row.insert("dedicatedMB".into(), json!(m.local_mb));
            if m.committed_mb > 0.0 {
                row.insert("committedMB".into(), json!(m.committed_mb));
            }
            if m.shared_mb > 0.0 {
                row.insert("sharedMB".into(), json!(m.shared_mb));
            }
            Value::Object(row)
        })
        .collect();
    descending(&mut by_pct, "gpuPct");
    by_pct.truncate(top);
    by_mem.sort_by(|a, b| {
        let key = |v: &Value| {
            (
                v["dedicatedMB"].as_f64().unwrap_or(0.0),
                v["committedMB"].as_f64().unwrap_or(0.0),
                v["sharedMB"].as_f64().unwrap_or(0.0),
            )
        };
        let (ad, ac, as_) = key(a);
        let (bd, bc, bs) = key(b);
        bd.total_cmp(&ad)
            .then_with(|| bc.total_cmp(&ac))
            .then_with(|| bs.total_cmp(&as_))
            .then_with(|| a["pid"].as_u64().cmp(&b["pid"].as_u64()))
    });
    by_mem.truncate(top);
    let mut adapter_memory: Vec<Value> = adapter_mem
        .into_iter()
        .map(|(adapter, m)| {
            json!({
                "adapter": adapter,
                "dedicatedMB": m.dedicated_mb,
                "sharedMB": m.shared_mb,
                "committedMB": m.committed_mb,
            })
        })
        .collect();
    adapter_memory.sort_by(|a, b| {
        let (ad, ac) = (
            a["dedicatedMB"].as_f64().unwrap_or(0.0),
            a["committedMB"].as_f64().unwrap_or(0.0),
        );
        let (bd, bc) = (
            b["dedicatedMB"].as_f64().unwrap_or(0.0),
            b["committedMB"].as_f64().unwrap_or(0.0),
        );
        bd.total_cmp(&ad)
            .then_with(|| bc.total_cmp(&ac))
            .then_with(|| a["adapter"].as_str().cmp(&b["adapter"].as_str()))
    });
    let mut out = json!({"engineSamples":counters.samples.iter().filter(|s|s.counter=="engine").count(),"byGpuPct":by_pct,"byDedicatedMB":by_mem,"adapterMemory":adapter_memory,
        "adapters":adapters.iter().map(|r|json!({"name":r["Name"],"vendor":r["AdapterCompatibility"],"driver":r["DriverVersion"],"status":r["Status"],"bus":r["PNPDeviceID"].as_str().and_then(|v|v.split('\\').next())})).collect::<Vec<_>>(),
        "notice":"GPU 利用率取每进程跨适配器最繁忙的单一引擎，不累加并行引擎；engines 仅保留非零负载引擎样本。byDedicatedMB 采集进程实际常驻本地显存（GPU Process Memory\\Local Usage，避免 WDDM Dedicated Usage 跨进程共享句柄虚高），同步附带已提交显存（committedMB）与共享显存（sharedMB），仅聚合大于 1 MiB 的实例；adapterMemory 为各适配器整卡显存（GPU Adapter Memory）。nvidia 为按 uuid/pciBusId 区分的 NVIDIA 显卡状态，null 表示系统无 nvidia-smi。失败来源见 counterErrors/collectionErrors。"});
    if !counters.errors.is_empty() {
        out["counterErrors"] = counter_errors(counters);
    }
    out
}
pub fn sensor(hardware: &dyn HardwareSource, control: &Control) -> Result<Value, String> {
    let counters = batch(hardware, CounterSet::Sensor, control);
    control.check()?;
    let errors = counters.errors.clone();
    let pdh_ok = !counters.samples.is_empty() || counters.errors.is_empty();
    if !pdh_ok {
        let summary = errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("；");
        return Err(format!(
            "ACPI 热区与处理器频率采集全部失败（{summary}）；桌面端或虚拟机可能未暴露热区对象，可改查 CPU 负载。"
        ));
    }
    let mut value = sensor_result(&counters);
    add_errors(&mut value, errors);
    control.check()?;
    Ok(value)
}
pub fn sensor_result(batch: &CounterBatch) -> Value {
    let mut zones = BTreeMap::<String, (Option<f64>, Option<f64>)>::new();
    let mut frequency = Vec::new();
    for s in &batch.samples {
        if !s.value.is_finite() {
            continue;
        }
        match s.counter.as_str() {
            "thermal" => {
                let c = s.value - 273.15;
                if (-50.0..=150.0).contains(&c) {
                    zones.entry(s.instance.clone()).or_default().0 = Some(rounded(c, 1));
                }
            }
            "passive" => {
                zones.entry(s.instance.clone()).or_default().1 = Some(rounded(s.value, 0));
            }
            "frequency" => {
                if let Some((group, core)) = s.instance.split_once(',')
                    && group.parse::<u32>().is_ok()
                    && core.parse::<u32>().is_ok()
                {
                    frequency.push(s.value);
                }
            }
            _ => {}
        }
    }
    let mut out = json!({
        "thermalZones": zones
            .into_iter()
            .filter_map(|(zone, (temp, passive))| Some(
                json!({"zone":zone,"tempC":temp?,"passivePct":passive})
            ))
            .collect::<Vec<_>>(),
        "frequency": {
            "cores": frequency.len(),
            "minPctOfMax": frequency.iter().copied().reduce(f64::min).map(|v| rounded(v, 1)),
            "avgPctOfMax": (!frequency.is_empty()).then(|| rounded(frequency.iter().sum::<f64>() / frequency.len() as f64, 1)),
        },
        "notice": "thermalZones 为 ACPI 热区（K 转 °C，仅保留 -50～150°C），frequency 为各逻辑核频率占最大频率的百分比（睿频可超 100%）。低频率可能来自省电空闲，须结合 CPU 负载判读。",
    });
    if !batch.errors.is_empty() {
        out["counterErrors"] = counter_errors(batch);
    }
    out
}
