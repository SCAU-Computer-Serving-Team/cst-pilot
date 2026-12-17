use super::{Control, CounterBatch, CounterSample, CounterSet, NativeError};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use windows::Win32::System::Performance::*;
use windows::core::{PCWSTR, PWSTR};

static LOCALIZED_PATHS: OnceLock<Mutex<HashMap<&'static str, Vec<u16>>>> = OnceLock::new();

struct Query(PDH_HQUERY);
impl Query {
    fn new() -> Result<Self, String> {
        let mut handle = PDH_HQUERY::default();
        // SAFETY: A null data source selects real-time counters, and `handle` is a writable output slot.
        check(unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut handle) })?;
        Ok(Self(handle))
    }
}
impl Drop for Query {
    fn drop(&mut self) {
        // SAFETY: Only a successful query open constructs this guard; it owns the handle through close.
        unsafe {
            PdhCloseQuery(self.0);
        }
    }
}
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
fn check(code: u32) -> Result<(), String> {
    if code == 0 {
        Ok(())
    } else {
        let hint = match code {
            0xC000_0BB8 => "（计数器对象不存在）",
            0xC000_0BB9 => "（计数器未找到或未注册）",
            0x8000_07D5 => "（采样窗内无有效样本）",
            _ => "",
        };
        Err(format!("PDH 错误 0x{code:08X}{hint}"))
    }
}
fn aligned(bytes: u32) -> Result<Vec<usize>, String> {
    if bytes == 0 || bytes > 8 * 1024 * 1024 {
        return Err("PDH 缓冲区超过采集上限。".into());
    }
    Ok(vec![
        0;
        (bytes as usize).div_ceil(std::mem::size_of::<usize>())
    ])
}
// AddEnglishCounter/GetCounterInfo localizes both classic and v2 counters. It
// avoids dependence on a complete English Perflib registry on the host machine.
fn localize(path: &'static str) -> Result<Vec<u16>, String> {
    let cache = LOCALIZED_PATHS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(cached) = guard.get(path)
    {
        return Ok(cached.clone());
    }
    let query = Query::new()?;
    let mut counter = PDH_HCOUNTER::default();
    // SAFETY: The query handle is open and the temporary UTF-16 path lives through the call.
    check(unsafe { PdhAddEnglishCounterW(query.0, PCWSTR(wide(path).as_ptr()), 0, &mut counter) })?;
    let mut size = 0;
    // SAFETY: The counter belongs to the live query; a null buffer requests the required size.
    let status = unsafe { PdhGetCounterInfoW(counter, false, &mut size, None) };
    if status != PDH_MORE_DATA {
        check(status)?;
    }
    let mut buffer = aligned(size)?;
    // SAFETY: The aligned zeroed buffer covers the requested byte count and is writable during the call.
    check(unsafe {
        PdhGetCounterInfoW(counter, false, &mut size, Some(buffer.as_mut_ptr().cast()))
    })?;
    let size = size as usize;
    if size < std::mem::size_of::<PDH_COUNTER_INFO_W>()
        || size > std::mem::size_of_val(buffer.as_slice())
    {
        return Err("PDH 计数器元数据长度无效。".into());
    }
    // SAFETY: The aligned buffer contains a successful result with at least one complete counter header.
    let info = unsafe { &*buffer.as_ptr().cast::<PDH_COUNTER_INFO_W>() };
    let localized = wide(&bounded_string(info.szFullPath, &buffer, size)?);
    if let Ok(mut guard) = cache.lock() {
        guard.insert(path, localized.clone());
    }
    Ok(localized)
}
// All string pointers must point into the PDH-owned result buffer, with a NUL
// inside that allocation; no unbounded pointer-to-string scan is needed.
fn bounded_string(pointer: PWSTR, buffer: &[usize], written: usize) -> Result<String, String> {
    let base = buffer.as_ptr().cast::<u16>();
    let off = (pointer.0 as usize).checked_sub(base as usize);
    let Some(off) = off.filter(|&off| off < written && off.is_multiple_of(2)) else {
        return Err("PDH 返回无效的字符串指针。".into());
    };
    if written > std::mem::size_of_val(buffer) {
        return Err("PDH 返回的字符串缓冲区长度无效。".into());
    }
    let start = off / 2;
    let len = (written - off) / 2;
    debug_assert!(base.is_aligned());
    debug_assert!(start + len <= std::mem::size_of_val(buffer) / 2);
    // SAFETY: The aligned pointer is derived from the live allocation; the slice only covers written units.
    let units = unsafe { std::slice::from_raw_parts(base.add(start), len) };
    let len = units
        .iter()
        .position(|c| *c == 0)
        .ok_or("PDH 返回未终止的字符串。")?;
    Ok(String::from_utf16_lossy(&units[..len]))
}
fn values(counter: PDH_HCOUNTER, key: &str) -> Result<(Vec<CounterSample>, usize), String> {
    let mut bytes = 0;
    let mut count = 0;
    // pdh.h PDH_FMT_NOCAP100: keep genuine >100% frequency values.
    let format = PDH_FMT(PDH_FMT_DOUBLE.0 | 0x00008000);
    let status =
        // SAFETY: The counter is live; null storage requests size and count through writable outputs.
        unsafe { PdhGetFormattedCounterArrayW(counter, format, &mut bytes, &mut count, None) };
    if status == PDH_CSTATUS_NO_INSTANCE {
        return Ok((vec![], 0));
    }
    if status != PDH_MORE_DATA {
        check(status)?;
    }
    if count == 0 {
        return Ok((vec![], 0));
    }
    for _ in 0..3 {
        let mut buffer = aligned(bytes)?;
        let capacity = std::mem::size_of_val(buffer.as_slice());
        bytes = capacity as u32;
        // SAFETY: `bytes` is the capacity of the aligned, writable backing allocation.
        let status = unsafe {
            PdhGetFormattedCounterArrayW(
                counter,
                format,
                &mut bytes,
                &mut count,
                Some(buffer.as_mut_ptr().cast()),
            )
        };
        if status == PDH_MORE_DATA {
            continue;
        }
        check(status)?;
        let written = bytes as usize;
        if written > capacity
            || count as usize > 100_000
            || count as usize * std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>() > written
        {
            return Err("PDH 计数器实例超过采集上限。".into());
        }
        // SAFETY: The verified count fits in the successfully filled and aligned array buffer.
        let items = unsafe {
            std::slice::from_raw_parts(
                buffer.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>(),
                count as usize,
            )
        };
        let mut samples = Vec::new();
        let mut invalid = 0;
        for item in items {
            // SAFETY: PDH_FMT_DOUBLE selects the double member of each returned value.
            let value = unsafe { item.FmtValue.Anonymous.doubleValue };
            if !matches!(
                item.FmtValue.CStatus,
                PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA
            ) || !value.is_finite()
            {
                invalid += 1;
                continue;
            }
            samples.push(CounterSample {
                counter: key.into(),
                instance: bounded_string(item.szName, &buffer, written)?,
                value,
            });
        }
        return Ok((samples, invalid));
    }
    Err("PDH 实例持续变化，无法读取完整快照，请重试。".into())
}
pub(super) fn sample(
    set: CounterSet,
    engine_only: bool,
    control: &Control,
) -> Result<CounterBatch, String> {
    control.check()?;
    let specs: &[(&'static str, &'static str)] = match set {
        CounterSet::Gpu => &[
            ("engine", r"\GPU Engine(*)\Utilization Percentage"),
            ("memory", r"\GPU Process Memory(*)\Local Usage"),
            ("committed", r"\GPU Process Memory(*)\Total Committed"),
            ("shared", r"\GPU Process Memory(*)\Shared Usage"),
            (
                "adapter_dedicated",
                r"\GPU Adapter Memory(*)\Dedicated Usage",
            ),
            ("adapter_shared", r"\GPU Adapter Memory(*)\Shared Usage"),
            (
                "adapter_committed",
                r"\GPU Adapter Memory(*)\Total Committed",
            ),
        ],
        CounterSet::Sensor => &[
            ("thermal", r"\Thermal Zone Information(*)\Temperature"),
            ("passive", r"\Thermal Zone Information(*)\% Passive Limit"),
            (
                "frequency",
                r"\Processor Information(*)\% of Maximum Frequency",
            ),
        ],
        CounterSet::DiskIo => &[
            ("queue", r"\PhysicalDisk(*)\Current Disk Queue Length"),
            ("idle", r"\PhysicalDisk(*)\% Idle Time"),
            ("read", r"\PhysicalDisk(*)\Disk Read Bytes/sec"),
            ("write", r"\PhysicalDisk(*)\Disk Write Bytes/sec"),
        ],
    };
    let query = Query::new()?;
    let mut batch = CounterBatch::default();
    let mut handles = Vec::new();
    for (key, path) in specs {
        if engine_only && *key != "engine" {
            continue;
        }
        control.check()?;
        let add = || {
            let localized = localize(path)?;
            let mut handle = PDH_HCOUNTER::default();
            // SAFETY: The query is open and the localized path is live and NUL-terminated.
            check(unsafe { PdhAddCounterW(query.0, PCWSTR(localized.as_ptr()), 0, &mut handle) })?;
            Ok::<_, String>(handle)
        };
        match add() {
            Ok(handle) => handles.push((*key, handle)),
            Err(e) => batch.errors.push(error(key, e)),
        }
    }
    if handles.is_empty() {
        return Ok(batch);
    }
    // SAFETY: The query owns all added handles and remains open through this sample.
    check(unsafe { PdhCollectQueryData(query.0) })?;
    control.sleep(Duration::from_millis(1200))?;
    // SAFETY: The query remains open after the sampling delay.
    check(unsafe { PdhCollectQueryData(query.0) })?;
    for (key, handle) in handles {
        control.check()?;
        match values(handle, key) {
            Ok((values, invalid)) => {
                batch.samples.extend(values);
                if invalid > 0 {
                    batch
                        .errors
                        .push(error(key, format!("{invalid} 个计数器实例无有效样本。")));
                }
            }
            Err(e) => batch.errors.push(error(key, e)),
        }
    }
    Ok(batch)
}
fn error(key: &str, message: String) -> NativeError {
    NativeError {
        source: key.into(),
        code: None,
        message,
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_terminator_must_be_within_reported_result() {
        let buffer = [usize::from(u16::from_ne_bytes([b'A', 0]))];
        let pointer = PWSTR(buffer.as_ptr().cast_mut().cast());
        assert!(bounded_string(pointer, &buffer, 2).is_err());
        assert!(bounded_string(pointer, &buffer, std::mem::size_of_val(&buffer) + 1).is_err());
        #[cfg(target_endian = "little")]
        assert_eq!(bounded_string(pointer, &buffer, 4).unwrap(), "A");
    }
}
