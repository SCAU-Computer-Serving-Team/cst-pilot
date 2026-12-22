use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const TARGET_SAMPLE_RATE: u32 = 16_000;
/// Maximum continuous recording duration: 10 minutes.
pub const MAX_CAPTURE_SECONDS: u64 = 600;
/// Automatic stop threshold for continuous silence: 1 minute.
pub const MAX_SILENCE_SECONDS: u64 = 60;
const MAX_CAPTURE_SAMPLES_16K: usize =
    (TARGET_SAMPLE_RATE as usize) * (MAX_CAPTURE_SECONDS as usize);
const MAX_SILENCE_SAMPLES_16K: usize =
    (TARGET_SAMPLE_RATE as usize) * (MAX_SILENCE_SECONDS as usize);
/// Non-streaming fallback audio retention ceiling (3 minutes); freed as soon as streaming starts.
#[cfg(windows)]
const MAX_OFFLINE_FALLBACK_BYTES: usize = (TARGET_SAMPLE_RATE as usize) * 180 * 2;
/// PCM RMS below this threshold (~ -38 dBFS) counts as silence, matching server pause detection.
#[cfg(any(windows, test))]
const SILENCE_RMS_THRESHOLD: f32 = 0.012;
const OPEN_TIMEOUT: Duration = Duration::from_secs(3);

#[cfg(any(windows, test))]
fn recording_limit(elapsed: Duration, samples: usize) -> bool {
    elapsed >= Duration::from_secs(MAX_CAPTURE_SECONDS) || samples >= MAX_CAPTURE_SAMPLES_16K
}

#[cfg(any(windows, test))]
fn silence_limit(silent_elapsed: Duration, silent_samples: usize) -> bool {
    silent_elapsed >= Duration::from_secs(MAX_SILENCE_SECONDS)
        || silent_samples >= MAX_SILENCE_SAMPLES_16K
}

#[cfg(any(windows, test))]
fn samples_are_silent(samples: &[f32]) -> bool {
    if samples.is_empty() {
        return true;
    }
    let sum_sq: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    let rms = (sum_sq / samples.len() as f64).sqrt() as f32;
    rms < SILENCE_RMS_THRESHOLD
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioInputDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone)]
pub struct CapturedAudio {
    pub pcm16_le: Vec<u8>,
    pub sample_rate: u32,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureEndReason {
    MaxDurationReached,
    SilenceTimeout,
    DeviceError(String),
}

/// Shared live RMS metering state updated at ~50 Hz by the background WASAPI capture thread.
#[derive(Default)]
pub struct LiveAudioMeter {
    /// Smoothed RMS level scaled to `0..=1000`.
    level_permille: AtomicU32,
}

impl LiveAudioMeter {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn level(&self) -> f32 {
        (self.level_permille.load(Ordering::Relaxed).min(1000)) as f32 / 1000.0
    }

    fn update_from_samples(&self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        let sum_sq: f32 = samples.iter().map(|&s| s * s).sum();
        let rms = (sum_sq / samples.len() as f32).sqrt();
        // Perceptual boost so typical speaking RMS (~0.02-0.18) fills the meter cleanly.
        let norm = (rms * 5.2).sqrt().clamp(0.0, 1.0);
        let prev = self.level();
        let smoothed = if norm > prev {
            prev * 0.35 + norm * 0.65
        } else {
            prev * 0.72 + norm * 0.28
        };
        self.level_permille
            .store((smoothed * 1000.0).round() as u32, Ordering::Relaxed);
    }

    fn reset(&self) {
        self.level_permille.store(0, Ordering::Relaxed);
    }
}

pub struct VoiceCaptureHandle {
    stop_flag: Arc<AtomicBool>,
    streaming_active: Arc<AtomicBool>,
    meter: Arc<LiveAudioMeter>,
    live_pcm16: Arc<Mutex<Vec<u8>>>,
    end_reason: Arc<Mutex<Option<CaptureEndReason>>>,
    started_at: Instant,
    thread: Option<JoinHandle<Result<CapturedAudio, String>>>,
}

impl VoiceCaptureHandle {
    pub fn meter(&self) -> Arc<LiveAudioMeter> {
        Arc::clone(&self.meter)
    }

    /// Marks streaming ASR active so the capture thread stops retaining full-session fallback PCM
    /// and keeps memory constant across long (up to 10-minute) recordings.
    pub fn mark_streaming_active(&self) {
        self.streaming_active.store(true, Ordering::Release);
    }

    /// Shared FIFO byte buffer of freshly captured 16 kHz mono PCM16 LE chunks for streaming ASR.
    pub fn live_pcm16(&self) -> Arc<Mutex<Vec<u8>>> {
        Arc::clone(&self.live_pcm16)
    }

    pub fn elapsed(&self) -> Duration {
        self.started_at.elapsed()
    }

    /// Returns `Some(reason)` once the capture thread terminates on its own (device loss or
    /// 180-second cap reached) so UI polling can transition state immediately without blocking.
    pub fn terminal_reason(&self) -> Option<CaptureEndReason> {
        self.end_reason.lock().ok().and_then(|g| g.clone())
    }

    /// Signals capture stop and hands back the join handle so callers can wait on a background
    /// executor without blocking GPUI's UI thread.
    pub fn signal_stop_and_take_join(
        mut self,
    ) -> Option<JoinHandle<Result<CapturedAudio, String>>> {
        self.stop_flag.store(true, Ordering::Release);
        self.meter.reset();
        self.thread.take()
    }

    /// Stops capture cleanly (intended to be called off the UI thread).
    pub fn stop(self) -> Result<CapturedAudio, String> {
        match self.signal_stop_and_take_join() {
            Some(handle) => handle.join().map_err(|_| "录音线程异常中断。".to_owned())?,
            None => Err("录音已结束。".to_owned()),
        }
    }

    /// Non-blocking cancel safe to invoke directly on GPUI's UI thread: signals the capture loop
    /// to exit and detaches join onto a cleanup thread so slow audio drivers never freeze the UI.
    pub fn cancel(mut self) {
        self.stop_flag.store(true, Ordering::Release);
        self.meter.reset();
        if let Some(handle) = self.thread.take() {
            let _ = std::thread::Builder::new()
                .name("cst-voice-cleanup".into())
                .spawn(move || {
                    let _ = handle.join();
                });
        }
    }
}

impl Drop for VoiceCaptureHandle {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        self.meter.reset();
        if let Some(handle) = self.thread.take() {
            let _ = std::thread::Builder::new()
                .name("cst-voice-cleanup".into())
                .spawn(move || {
                    let _ = handle.join();
                });
        }
    }
}

pub fn list_input_devices() -> Vec<AudioInputDevice> {
    #[cfg(windows)]
    {
        win_wasapi::list_input_devices()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Starts native WASAPI capture. Call on a background executor so device initialization never
/// blocks GPUI's UI thread.
pub fn start_capture(
    device_id: Option<&str>,
    record_audio: bool,
) -> Result<VoiceCaptureHandle, String> {
    let stop_flag = Arc::new(AtomicBool::new(false));
    let streaming_active = Arc::new(AtomicBool::new(false));
    let meter = LiveAudioMeter::new();
    let live_pcm16 = Arc::new(Mutex::new(Vec::<u8>::new()));
    let end_reason = Arc::new(Mutex::new(None));
    let stop_bg = Arc::clone(&stop_flag);
    let streaming_bg = Arc::clone(&streaming_active);
    let meter_bg = Arc::clone(&meter);
    let live_bg = Arc::clone(&live_pcm16);
    let end_bg = Arc::clone(&end_reason);
    let target_id = device_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
    let thread = std::thread::Builder::new()
        .name("cst-voice-wasapi".into())
        .spawn(move || {
            #[cfg(windows)]
            {
                win_wasapi::capture_loop(
                    target_id.as_deref(),
                    record_audio,
                    stop_bg,
                    streaming_bg,
                    meter_bg,
                    live_bg,
                    end_bg,
                    ready_tx,
                )
            }
            #[cfg(not(windows))]
            {
                let _ = (
                    target_id,
                    record_audio,
                    stop_bg,
                    streaming_bg,
                    meter_bg,
                    live_bg,
                    end_bg,
                );
                let err = "当前平台不支持原生麦克风采集。".to_owned();
                let _ = ready_tx.send(Err(err.clone()));
                Err(err)
            }
        })
        .map_err(|_| "无法启动本地音频采集线程。".to_owned())?;

    match ready_rx.recv_timeout(OPEN_TIMEOUT) {
        Ok(Ok(())) => Ok(VoiceCaptureHandle {
            stop_flag,
            streaming_active,
            meter,
            live_pcm16,
            end_reason,
            started_at: Instant::now(),
            thread: Some(thread),
        }),
        Ok(Err(msg)) => {
            stop_flag.store(true, Ordering::Release);
            Err(msg)
        }
        Err(_) => {
            stop_flag.store(true, Ordering::Release);
            Err("打开麦克风超时，请检查音频设备状态。".to_owned())
        }
    }
}

/// Streaming linear resampler step that always drains consumed prefix samples (even when
/// `consumed == src.len()` on exact-divisor rates like 48 kHz -> 16 kHz) so `src` never grows
/// unboundedly.
fn resample_chunk_into(
    mono_src: &mut Vec<f32>,
    chunk_mono: &[f32],
    ratio: f64,
    resample_pos: &mut f64,
    mono_16k: &mut Vec<f32>,
    max_samples: usize,
) {
    mono_src.extend_from_slice(chunk_mono);
    while (*resample_pos + 1.0) < mono_src.len() as f64 && mono_16k.len() < max_samples {
        let idx = *resample_pos as usize;
        let frac = (*resample_pos - idx as f64) as f32;
        let s0 = mono_src[idx];
        let s1 = mono_src[idx + 1];
        mono_16k.push(s0 + (s1 - s0) * frac);
        *resample_pos += ratio;
    }
    let consumed = (resample_pos.floor() as usize).min(mono_src.len());
    if consumed > 0 {
        mono_src.drain(..consumed);
        *resample_pos -= consumed as f64;
    }
}

#[cfg(windows)]
mod win_wasapi {
    use super::*;
    use std::ptr;
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Media::Audio::{
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, DEVICE_STATE_ACTIVE,
        IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
        WAVE_FORMAT_PCM, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eCapture, eCommunications, eConsole,
    };
    use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        CoUninitialize, STGM_READ,
    };
    use windows::core::{GUID, HSTRING, PWSTR};

    const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 3;
    const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;
    /// Standard Windows `KSDATAFORMAT_SUBTYPE_PCM` (`{00000001-0000-0010-8000-00aa00389b71}`).
    const KSDATAFORMAT_SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);

    struct ComGuard(bool);
    impl ComGuard {
        fn init() -> Self {
            // SAFETY: Standard per-thread COM MTA initialization; balanced in Drop if S_OK/S_FALSE.
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            Self(hr.is_ok())
        }
    }
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: Matches successful CoInitializeEx on this thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    fn pwstr_to_string(ptr: PWSTR) -> String {
        if ptr.0.is_null() {
            return String::new();
        }
        // SAFETY: Pointer comes from Windows COM/WASAPI CoTaskMem allocation and is NUL-terminated.
        let text = unsafe { ptr.to_string() }.unwrap_or_default();
        // SAFETY: Frees CoTaskMem string allocated by WASAPI `GetId`.
        unsafe { CoTaskMemFree(Some(ptr.0.cast())) };
        text
    }

    fn device_friendly_name(dev: &IMMDevice) -> String {
        // SAFETY: Read-only property store query on valid IMMDevice COM pointer.
        let Ok(store) = (unsafe { dev.OpenPropertyStore(STGM_READ) }) else {
            return "系统麦克风".to_owned();
        };
        // SAFETY: Reads standard PKEY_Device_FriendlyName string property.
        let Ok(prop) = (unsafe { store.GetValue(&PKEY_Device_FriendlyName) }) else {
            return "系统麦克风".to_owned();
        };
        let s = prop.to_string();
        if s.trim().is_empty() {
            "系统麦克风".to_owned()
        } else {
            s
        }
    }

    pub(super) fn list_input_devices() -> Vec<AudioInputDevice> {
        let _com = ComGuard::init();
        // SAFETY: Creates standard Windows MMDeviceEnumerator COM singleton after ComGuard::init().
        let Ok(enumerator): Result<IMMDeviceEnumerator, _> =
            (unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) })
        else {
            return Vec::new();
        };

        // SAFETY: Queries default capture endpoint on valid IMMDeviceEnumerator COM pointer.
        let default_dev = unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) }
            .or_else(|_| {
                // SAFETY: Fallback to communications capture endpoint on valid IMMDeviceEnumerator.
                unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eCommunications) }
            })
            .ok();
        let default_id = default_dev
            .and_then(|d| {
                // SAFETY: Valid IMMDevice pointer returned by GetDefaultAudioEndpoint; freed via pwstr_to_string.
                unsafe { d.GetId() }.ok()
            })
            .map(pwstr_to_string)
            .unwrap_or_default();

        // SAFETY: Enumerates active capture endpoints on valid IMMDeviceEnumerator.
        let Ok(collection) =
            (unsafe { enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) })
        else {
            return Vec::new();
        };
        // SAFETY: Valid IMMDeviceCollection pointer.
        let count = unsafe { collection.GetCount() }.unwrap_or(0);
        let mut out = Vec::with_capacity(count as usize);
        for idx in 0..count {
            // SAFETY: idx < count on valid IMMDeviceCollection.
            let Ok(dev) = (unsafe { collection.Item(idx) }) else {
                continue;
            };
            // SAFETY: Valid IMMDevice pointer; returned PWSTR freed by pwstr_to_string.
            let Ok(raw_id) = (unsafe { dev.GetId() }) else {
                continue;
            };
            let id = pwstr_to_string(raw_id);
            let name = device_friendly_name(&dev);
            let is_default = !default_id.is_empty() && id == default_id;
            out.push(AudioInputDevice {
                id,
                name,
                is_default,
            });
        }
        out
    }

    #[derive(Clone, Copy)]
    enum SampleFormat {
        Float32,
        Pcm16,
    }

    fn inspect_wave_format(
        fmt_ptr: *const WAVEFORMATEX,
    ) -> Result<(u32, usize, usize, SampleFormat), String> {
        if fmt_ptr.is_null() {
            return Err("无法读取麦克风音频格式。".into());
        }
        // SAFETY: Non-null WAVEFORMATEX pointer returned by IAudioClient::GetMixFormat.
        let fmt = unsafe { &*fmt_ptr };
        let sample_rate = fmt.nSamplesPerSec;
        let channels = usize::from(fmt.nChannels);
        if channels == 0 || channels > 8 || !(8_000..=192_000).contains(&sample_rate) {
            return Err("当前麦克风采样率或声道数暂不支持，请切换其他输入设备。".into());
        }
        let tag = fmt.wFormatTag;
        let bits = fmt.wBitsPerSample;
        let block_align = usize::from(fmt.nBlockAlign);

        let (sample_fmt, bytes_per_sample) = if tag == WAVE_FORMAT_IEEE_FLOAT_TAG && bits == 32 {
            (SampleFormat::Float32, 4usize)
        } else if tag == WAVE_FORMAT_PCM as u16 && bits == 16 {
            (SampleFormat::Pcm16, 2usize)
        } else if tag == WAVE_FORMAT_EXTENSIBLE_TAG && fmt.cbSize >= 22 {
            // SAFETY: cbSize >= 22 guarantees WAVEFORMATEXTENSIBLE layout allocated by GetMixFormat.
            let ext = unsafe { &*(fmt_ptr.cast::<WAVEFORMATEXTENSIBLE>()) };
            let sub = ext.SubFormat;
            if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT && bits == 32 {
                (SampleFormat::Float32, 4usize)
            } else if sub == KSDATAFORMAT_SUBTYPE_PCM && bits == 16 {
                (SampleFormat::Pcm16, 2usize)
            } else {
                return Err("当前麦克风混音格式暂不支持，请切换其他输入设备。".into());
            }
        } else {
            return Err("当前麦克风混音格式暂不支持，请切换其他输入设备。".into());
        };

        let expected_align = channels.saturating_mul(bytes_per_sample);
        if block_align != expected_align {
            return Err("当前麦克风帧对齐格式不受支持，请切换其他输入设备。".into());
        }

        Ok((sample_rate, channels, block_align, sample_fmt))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn capture_loop(
        device_id: Option<&str>,
        record_audio: bool,
        stop_flag: Arc<AtomicBool>,
        streaming_active: Arc<AtomicBool>,
        meter: Arc<LiveAudioMeter>,
        live_pcm16: Arc<Mutex<Vec<u8>>>,
        end_reason: Arc<Mutex<Option<CaptureEndReason>>>,
        ready_tx: std::sync::mpsc::SyncSender<Result<(), String>>,
    ) -> Result<CapturedAudio, String> {
        let _com = ComGuard::init();
        // SAFETY: Creates standard Windows MMDeviceEnumerator COM object after ComGuard::init().
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(|_| {
                let msg = "无法访问 Windows 音频服务。".to_owned();
                let _ = ready_tx.send(Err(msg.clone()));
                msg
            })?;

        let device: IMMDevice = match device_id {
            Some(id) if !id.is_empty() => {
                // Explicit microphone selected: fail cleanly instead of silently recording another device.
                let h = HSTRING::from(id);
                // SAFETY: Valid COM enumerator and NUL-terminated HSTRING device ID.
                let dev = unsafe { enumerator.GetDevice(&h) }.map_err(|_| {
                    let msg =
                        "指定的麦克风已断开或不可用，请在「设置 · 语音输入」重新选择。".to_owned();
                    let _ = ready_tx.send(Err(msg.clone()));
                    msg
                })?;
                // SAFETY: Valid IMMDevice pointer; check endpoint is active.
                let state = unsafe { dev.GetState() }.unwrap_or_default();
                if state != DEVICE_STATE_ACTIVE {
                    let msg =
                        "指定的麦克风当前未就绪，请在「设置 · 语音输入」重新选择。".to_owned();
                    let _ = ready_tx.send(Err(msg.clone()));
                    return Err(msg);
                }
                dev
            }
            _ => {
                // SAFETY: Queries system default capture endpoint on valid IMMDeviceEnumerator.
                unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) }
                    .or_else(|_| {
                        // SAFETY: Fallback to system default communications capture endpoint.
                        unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eCommunications) }
                    })
                    .map_err(|_| {
                        let msg = "未检测到可用麦克风，请检查设备连接与系统麦克风权限。".to_owned();
                        let _ = ready_tx.send(Err(msg.clone()));
                        msg
                    })?
            }
        };

        // SAFETY: Activates IAudioClient on the selected capture endpoint.
        let audio_client: IAudioClient =
            unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(|_| {
                let msg = "无法打开麦克风，请检查系统麦克风权限设置。".to_owned();
                let _ = ready_tx.send(Err(msg.clone()));
                msg
            })?;

        // SAFETY: Retrieves shared-mode mix format allocated via CoTaskMem.
        let mix_ptr = unsafe { audio_client.GetMixFormat() }.map_err(|_| {
            let msg = "无法读取麦克风音频格式。".to_owned();
            let _ = ready_tx.send(Err(msg.clone()));
            msg
        })?;

        let fmt_res = inspect_wave_format(mix_ptr);
        let (src_rate, channels, block_align, sample_fmt) = match fmt_res {
            Ok(v) => v,
            Err(msg) => {
                // SAFETY: Frees GetMixFormat CoTaskMem allocation.
                unsafe { CoTaskMemFree(Some(mix_ptr.cast())) };
                let _ = ready_tx.send(Err(msg.clone()));
                return Err(msg);
            }
        };

        let buffer_duration_hns: i64 = 2_000_000;
        // SAFETY: mix_ptr is valid and matches this audio endpoint's shared-mode mix format.
        let init_res = unsafe {
            audio_client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                0,
                buffer_duration_hns,
                0,
                mix_ptr,
                None,
            )
        };
        // SAFETY: Frees GetMixFormat CoTaskMem allocation after Initialize consumes it.
        unsafe { CoTaskMemFree(Some(mix_ptr.cast())) };

        if init_res.is_err() {
            let msg = "麦克风初始化失败，可能正被其他程序独占或缺少权限。".to_owned();
            let _ = ready_tx.send(Err(msg.clone()));
            return Err(msg);
        }

        // SAFETY: AudioClient was initialized successfully; obtain capture client.
        let capture_client: IAudioCaptureClient =
            unsafe { audio_client.GetService() }.map_err(|_| {
                let msg = "无法创建麦克风采集通道。".to_owned();
                let _ = ready_tx.send(Err(msg.clone()));
                msg
            })?;

        // SAFETY: Starts shared-mode capture stream.
        if unsafe { audio_client.Start() }.is_err() {
            let msg = "启动麦克风录音失败。".to_owned();
            let _ = ready_tx.send(Err(msg.clone()));
            return Err(msg);
        }

        let started = Instant::now();
        let mut last_speech_at = started;
        let _ = ready_tx.send(Ok(()));

        let mut mono_src = Vec::<f32>::with_capacity(if record_audio { 4096 } else { 0 });
        let mut chunk_16k = Vec::<f32>::with_capacity(if record_audio { 2048 } else { 0 });
        let mut fallback_pcm16 = Vec::<u8>::new();
        let mut total_samples_16k = 0usize;
        let mut silent_samples_16k = 0usize;
        let ratio = src_rate as f64 / TARGET_SAMPLE_RATE as f64;
        let mut resample_pos = 0.0f64;
        let mut fatal_device_err: Option<String> = None;

        while !stop_flag.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(16));

            if record_audio
                && streaming_active.load(Ordering::Acquire)
                && !fallback_pcm16.is_empty()
            {
                fallback_pcm16 = Vec::new();
            }

            if record_audio && recording_limit(started.elapsed(), total_samples_16k) {
                if let Ok(mut g) = end_reason.lock() {
                    *g = Some(CaptureEndReason::MaxDurationReached);
                }
                stop_flag.store(true, Ordering::Release);
                break;
            }
            if record_audio && silence_limit(last_speech_at.elapsed(), silent_samples_16k) {
                if let Ok(mut g) = end_reason.lock() {
                    *g = Some(CaptureEndReason::SilenceTimeout);
                }
                stop_flag.store(true, Ordering::Release);
                break;
            }

            while !stop_flag.load(Ordering::Acquire) {
                if record_audio && recording_limit(started.elapsed(), total_samples_16k) {
                    if let Ok(mut g) = end_reason.lock() {
                        *g = Some(CaptureEndReason::MaxDurationReached);
                    }
                    stop_flag.store(true, Ordering::Release);
                    break;
                }
                if record_audio && silence_limit(last_speech_at.elapsed(), silent_samples_16k) {
                    if let Ok(mut g) = end_reason.lock() {
                        *g = Some(CaptureEndReason::SilenceTimeout);
                    }
                    stop_flag.store(true, Ordering::Release);
                    break;
                }
                // SAFETY: Valid IAudioCaptureClient pointer.
                let packet_len = match unsafe { capture_client.GetNextPacketSize() } {
                    Ok(n) => n,
                    Err(_) => {
                        let msg = "麦克风连接已中断，录音已停止。".to_owned();
                        if let Ok(mut g) = end_reason.lock() {
                            *g = Some(CaptureEndReason::DeviceError(msg.clone()));
                        }
                        fatal_device_err = Some(msg);
                        stop_flag.store(true, Ordering::Release);
                        break;
                    }
                };
                if packet_len == 0 {
                    break;
                }
                let mut data_ptr: *mut u8 = ptr::null_mut();
                let mut num_frames: u32 = 0;
                let mut flags: u32 = 0;
                // SAFETY: Receives borrowed packet buffer until ReleaseBuffer.
                if unsafe {
                    capture_client.GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                }
                .is_err()
                {
                    let msg = "读取麦克风音频数据失败，录音已停止。".to_owned();
                    if let Ok(mut g) = end_reason.lock() {
                        *g = Some(CaptureEndReason::DeviceError(msg.clone()));
                    }
                    fatal_device_err = Some(msg);
                    stop_flag.store(true, Ordering::Release);
                    break;
                }

                let frames = num_frames as usize;
                let is_silent =
                    (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0 || data_ptr.is_null();
                let mut chunk_mono = Vec::with_capacity(frames);
                if is_silent {
                    chunk_mono.resize(frames, 0.0f32);
                } else if let Some(total_bytes) = frames
                    .checked_mul(block_align)
                    .filter(|&n| n <= isize::MAX as usize)
                {
                    // SAFETY: WASAPI guarantees `data_ptr` is readable for `frames * block_align`
                    // bytes until ReleaseBuffer is called; reading as raw `u8` has alignment 1.
                    let raw_bytes = unsafe { std::slice::from_raw_parts(data_ptr, total_bytes) };
                    match sample_fmt {
                        SampleFormat::Float32 => {
                            for frame in raw_bytes.chunks_exact(block_align) {
                                let mut sum = 0.0f32;
                                for c in 0..channels {
                                    let off = c * 4;
                                    let s = f32::from_le_bytes([
                                        frame[off],
                                        frame[off + 1],
                                        frame[off + 2],
                                        frame[off + 3],
                                    ]);
                                    if s.is_finite() {
                                        sum += s.clamp(-1.0, 1.0);
                                    }
                                }
                                chunk_mono.push((sum / channels as f32).clamp(-1.0, 1.0));
                            }
                        }
                        SampleFormat::Pcm16 => {
                            for frame in raw_bytes.chunks_exact(block_align) {
                                let mut sum = 0.0f32;
                                for c in 0..channels {
                                    let off = c * 2;
                                    let s = i16::from_le_bytes([frame[off], frame[off + 1]]) as f32
                                        / 32768.0;
                                    sum += s;
                                }
                                chunk_mono.push((sum / channels as f32).clamp(-1.0, 1.0));
                            }
                        }
                    }
                }

                // SAFETY: Releases buffer acquired by GetBuffer.
                let _ = unsafe { capture_client.ReleaseBuffer(num_frames) };

                meter.update_from_samples(&chunk_mono);

                if record_audio {
                    let packet_silent = is_silent || samples_are_silent(&chunk_mono);
                    if !packet_silent {
                        last_speech_at = Instant::now();
                        silent_samples_16k = 0;
                    }

                    chunk_16k.clear();
                    let remain = MAX_CAPTURE_SAMPLES_16K.saturating_sub(total_samples_16k);
                    if src_rate == TARGET_SAMPLE_RATE {
                        let take = chunk_mono.len().min(remain);
                        chunk_16k.extend_from_slice(&chunk_mono[..take]);
                    } else {
                        resample_chunk_into(
                            &mut mono_src,
                            &chunk_mono,
                            ratio,
                            &mut resample_pos,
                            &mut chunk_16k,
                            remain,
                        );
                    }
                    total_samples_16k = total_samples_16k.saturating_add(chunk_16k.len());
                    if packet_silent {
                        silent_samples_16k = silent_samples_16k.saturating_add(chunk_16k.len());
                    }

                    if !chunk_16k.is_empty() {
                        let retain_fallback = !streaming_active.load(Ordering::Acquire);
                        if !retain_fallback && !fallback_pcm16.is_empty() {
                            fallback_pcm16 = Vec::new();
                        }
                        if let Ok(mut guard) = live_pcm16.lock() {
                            guard.reserve(chunk_16k.len() * 2);
                            for &s in &chunk_16k {
                                let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                                let bytes = v.to_le_bytes();
                                guard.extend_from_slice(&bytes);
                                if retain_fallback
                                    && fallback_pcm16.len() + 2 <= MAX_OFFLINE_FALLBACK_BYTES
                                {
                                    fallback_pcm16.extend_from_slice(&bytes);
                                }
                            }
                        }
                    }
                }
            }
        }

        // SAFETY: Stops active audio stream before releasing COM interfaces.
        let _ = unsafe { audio_client.Stop() };

        if let Some(err) = fatal_device_err {
            return Err(err);
        }

        let duration_ms = ((total_samples_16k as u64) * 1000) / u64::from(TARGET_SAMPLE_RATE);
        Ok(CapturedAudio {
            pcm16_le: fallback_pcm16,
            sample_rate: TARGET_SAMPLE_RATE,
            duration_ms,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_stops_on_sample_or_time_limit_even_without_packets() {
        assert!(!recording_limit(Duration::from_secs(599), 0));
        assert!(recording_limit(Duration::from_secs(600), 0));
        assert!(recording_limit(Duration::ZERO, MAX_CAPTURE_SAMPLES_16K));
    }

    #[test]
    fn silence_auto_stop_triggers_at_one_minute_and_detects_speech_energy() {
        assert!(!silence_limit(Duration::from_secs(59), 0));
        assert!(silence_limit(Duration::from_secs(60), 0));
        assert!(silence_limit(Duration::ZERO, MAX_SILENCE_SAMPLES_16K));
        assert!(samples_are_silent(&[0.0; 256]));
        assert!(samples_are_silent(&[0.004; 256]));
        assert!(!samples_are_silent(&[0.05; 256]));
    }

    #[test]
    fn streaming_resampler_drains_consumed_samples_at_48k_and_44k1() {
        for (src_rate, chunk_len) in [(48_000u32, 480usize), (44_100u32, 441usize)] {
            let ratio = src_rate as f64 / TARGET_SAMPLE_RATE as f64;
            let mut mono_src = Vec::new();
            let mut mono_16k = Vec::new();
            let mut pos = 0.0f64;
            for step in 0..100 {
                let chunk: Vec<f32> = (0..chunk_len)
                    .map(|i| (((step * chunk_len + i) as f32) * 0.01).sin())
                    .collect();
                resample_chunk_into(
                    &mut mono_src,
                    &chunk,
                    ratio,
                    &mut pos,
                    &mut mono_16k,
                    MAX_CAPTURE_SAMPLES_16K,
                );
                assert!(
                    mono_src.len() <= 8,
                    "source buffer leaked at {src_rate} Hz: len={}",
                    mono_src.len()
                );
            }
            assert!(mono_16k.len() >= 15_900 && mono_16k.len() <= 16_100);
        }
    }
}
