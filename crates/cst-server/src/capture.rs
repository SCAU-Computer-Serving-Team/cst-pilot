use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use cst_capture::{
    CaptureError, CaptureSettings, CaptureTrigger, CapturedEnvContext, CapturedPayload,
    HotkeyDaemon, HotkeyStatus, MAX_COMPOSER_CAPTURE_BYTES, QuickCaptureScope, RawCapturedImage,
    RegionCaptureMode,
};
use cst_image::{CompressionPreset, ImageFormat};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::locks::{StorageError, atomic_write_json};
use crate::mode::{CallerIdentity, ChannelMode, ModeController};
use crate::session::events::SessionEvents;
use crate::settings::SettingsError;

const MAX_STAGED_CAPTURES: usize = 32;
const STAGED_CAPTURE_TTL: Duration = Duration::from_secs(1800);
const OVERLAY_STALE_TIMEOUT: Duration = Duration::from_secs(300);
const OVERLAY_CANCEL_WAIT: Duration = Duration::from_secs(2);
/// Stdout carries ONLY small JSON metadata (< 4 KiB); raw image pixels travel via locked binary handoff file (P1-07).
const MAX_OVERLAY_STDOUT_BYTES: usize = 256 * 1024;

/// Partial patch for `data/config/capture.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CaptureSettingsPatch {
    pub enabled: Option<bool>,
    pub region_hotkey: Option<String>,
    pub quick_hotkey: Option<String>,
    pub quick_scope: Option<QuickCaptureScope>,

    pub include_cursor: Option<bool>,
    pub quick_notify: Option<bool>,
    pub hide_window_on_button: Option<bool>,
    pub compression: Option<CompressionPatch>,
    pub export_compress_enabled: Option<bool>,
    /// Explicitly overwrites a corrupted `capture.json` back to defaults.
    pub reset: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompressionPatch {
    pub preset: Option<CompressionPreset>,
    pub format: Option<ImageFormat>,
    pub max_edge_px: Option<u32>,
}

/// Pipe request serialized on stdin for `cst-server --overlay`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlaySubprocessRequest {
    pub settings: CaptureSettings,
    #[serde(default)]
    pub mode: RegionCaptureMode,
    #[serde(default)]
    pub dark_mode: bool,
    #[serde(default)]
    pub fonts_dir: Option<PathBuf>,
    #[serde(default)]
    pub output_dir: Option<PathBuf>,
    #[serde(default)]
    pub hide_pid: Option<u32>,
    #[serde(default)]
    pub delay_hide_ms: u64,
}

/// Small metadata record emitted on stdout by `cst-server --overlay` referencing the binary handoff file (P1-07).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayBinaryMeta {
    pub id: String,
    pub trigger: CaptureTrigger,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    pub original_bytes: usize,
    pub sha256: String,
    pub temp_file_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_context: Option<CapturedEnvContext>,
    #[serde(default)]
    pub copied_to_clipboard: bool,
    #[serde(default)]
    pub focus_app: bool,
    #[serde(default)]
    pub notify: bool,
}

/// Pipe response serialized on stdout by `cst-server --overlay` (zero Base64 image bytes).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlaySubprocessResponse {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<OverlayBinaryMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Target channel & Web session epoch bound to a staged capture or overlay request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureTargetChannel {
    App,
    Web { cookie_epoch: u64 },
}

impl CaptureTargetChannel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Web { .. } => "web",
        }
    }

    pub fn matches_caller(self, caller: CallerIdentity) -> bool {
        match (self, caller) {
            (Self::App, CallerIdentity::App) => true,
            (
                Self::Web {
                    cookie_epoch: expected,
                },
                CallerIdentity::Web {
                    cookie_epoch: actual,
                },
            ) => expected == actual,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureClaimError {
    InvalidId,
    NotFound,
    Forbidden,
    AlreadyClaimed,
    IoFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlaySubmitError {
    RequestMismatch,
    UnexpectedMode,
    StageFailed,
}

/// Persists `data/config/capture.json` atomically, preserving corrupted files until explicit reset.
#[derive(Clone)]
pub struct CaptureSettingsStore {
    file: PathBuf,
    serial: Arc<AsyncMutex<()>>,
}

impl CaptureSettingsStore {
    pub fn new(config_dir: impl AsRef<Path>) -> Self {
        Self {
            file: config_dir.as_ref().join("capture.json"),
            serial: Arc::new(AsyncMutex::new(())),
        }
    }

    pub fn read_sync_with_error(&self) -> (CaptureSettings, Option<String>) {
        match fs::read(&self.file) {
            Ok(bytes) => match serde_json::from_slice::<CaptureSettings>(&bytes) {
                Ok(cfg) => (cfg.normalized(), None),
                Err(_) => (
                    CaptureSettings::default(),
                    Some(
                        "截图与压缩配置文件 capture.json 格式损坏，已暂停热键加载；请修复或恢复默认配置。"
                            .to_owned(),
                    ),
                ),
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => (CaptureSettings::default(), None),
            Err(err) => (
                CaptureSettings::default(),
                Some(format!("无法读取截图配置文件 capture.json：{err}")),
            ),
        }
    }

    pub fn read_sync(&self) -> CaptureSettings {
        self.read_sync_with_error().0
    }

    pub async fn read(&self) -> Result<CaptureSettings, SettingsError> {
        let path = self.file.clone();
        tokio::task::spawn_blocking(move || match fs::read(&path) {
            Ok(bytes) => {
                let parsed: CaptureSettings = serde_json::from_slice(&bytes).map_err(|_| {
                    SettingsError::ConfigurationUnavailable(
                        "截图与压缩配置 capture.json 无法解析，请修复或恢复默认配置后重试。"
                            .to_owned(),
                    )
                })?;
                Ok(parsed.normalized())
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(CaptureSettings::default()),
            Err(err) => Err(SettingsError::Storage(StorageError::from_io(
                &err,
                "读取截图与压缩配置",
            ))),
        })
        .await
        .map_err(|_| {
            SettingsError::ConfigurationUnavailable("读取截图配置任务异常结束".to_owned())
        })?
    }

    pub async fn patch(
        &self,
        patch: CaptureSettingsPatch,
    ) -> Result<CaptureSettings, SettingsError> {
        if let Some(ref hk) = patch.region_hotkey {
            cst_capture::HotkeySpec::parse(hk).map_err(SettingsError::InvalidInput)?;
        }
        if let Some(ref hk) = patch.quick_hotkey {
            cst_capture::HotkeySpec::parse(hk).map_err(SettingsError::InvalidInput)?;
        }
        if let Some(ref comp) = patch.compression {
            if let Some(max_edge) = comp.max_edge_px
                && !matches!(max_edge, 1280 | 1920 | 2560)
            {
                return Err(SettingsError::InvalidInput(
                    "最大边长仅支持 1280 / 1920 / 2560 像素".to_owned(),
                ));
            }
            if comp.preset == Some(CompressionPreset::Lossless)
                && comp.format == Some(ImageFormat::Jpeg)
            {
                return Err(SettingsError::InvalidInput(
                    "无损图像质量固定使用无损 PNG，不支持同时指定 JPEG 格式".to_owned(),
                ));
            }
        }

        let _guard = self.serial.lock().await;
        let mut current = if patch.reset == Some(true) {
            CaptureSettings::default()
        } else {
            self.read().await?
        };

        if let Some(v) = patch.enabled {
            current.enabled = v;
        }
        if let Some(v) = patch.region_hotkey {
            current.region_hotkey = v;
        }
        if let Some(v) = patch.quick_hotkey {
            current.quick_hotkey = v;
        }
        if let Some(v) = patch.quick_scope {
            current.quick_scope = v;
        }

        if let Some(v) = patch.include_cursor {
            current.include_cursor = v;
        }
        if let Some(v) = patch.quick_notify {
            current.quick_notify = v;
        }
        if let Some(v) = patch.hide_window_on_button {
            current.hide_window_on_button = v;
        }
        if let Some(v) = patch.export_compress_enabled {
            current.export_compress_enabled = v;
        }
        if let Some(comp) = patch.compression {
            if let Some(v) = comp.preset {
                current.compression.preset = v;
            }
            if let Some(v) = comp.format {
                if current.compression.preset == CompressionPreset::Lossless
                    && v == ImageFormat::Jpeg
                {
                    return Err(SettingsError::InvalidInput(
                        "无损图像质量固定使用无损 PNG，不支持同时指定 JPEG 格式".to_owned(),
                    ));
                }
                current.compression.format = v;
            }
            if let Some(v) = comp.max_edge_px {
                current.compression.max_edge_px = v;
            }
        }

        let normalized = current.normalized();
        atomic_write_json(&self.file, &normalized, "保存截图与压缩配置")
            .await
            .map_err(SettingsError::Storage)?;
        Ok(normalized)
    }
}

pub fn is_valid_capture_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn extension_for_mime(mime: &str) -> &'static str {
    match mime.to_ascii_lowercase().as_str() {
        "image/webp" => "webp",
        "image/jpeg" | "image/jpg" => "jpg",
        _ => "png",
    }
}

mod staging;
pub use staging::{
    CaptureStagingSlot, OversizedCaptureStore, SavedOversizedDownload, SavedOversizedInfo,
    read_and_delete_overlay_binary_handoff, write_overlay_binary_handoff,
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Binding {
    target: CaptureTargetChannel,
    epoch: u64,
}
impl Binding {
    fn from_state(mode: &crate::mode::ModeState) -> Self {
        let epoch = mode.web_cookie_epoch;
        let target = match mode.mode {
            ChannelMode::AppActive => CaptureTargetChannel::App,
            ChannelMode::WebActive => CaptureTargetChannel::Web {
                cookie_epoch: epoch,
            },
        };
        Self { target, epoch }
    }
    fn caller(self) -> CallerIdentity {
        match self.target {
            CaptureTargetChannel::App => CallerIdentity::App,
            CaptureTargetChannel::Web { cookie_epoch } => CallerIdentity::Web { cookie_epoch },
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CaptureOrigin {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_key: Option<String>,
}

#[derive(Clone)]
struct ActiveOverlayRequest {
    request_id: String,
    mode: RegionCaptureMode,
    binding: Binding,
    origin: CaptureOrigin,
    started_at: Instant,
    delegated: bool,
    committing: bool,
    cancel: CancellationToken,
    done: CancellationToken,
}

#[derive(Clone)]
pub struct CaptureService {
    pub settings: CaptureSettingsStore,
    pub staging: CaptureStagingSlot,
    pub oversized: OversizedCaptureStore,
    state_dir: PathBuf,
    fonts_dir: PathBuf,
    mode: ModeController,
    global_events: SessionEvents,
    hub: Option<Arc<cst_collect::CollectionHub>>,
    web_origin: Arc<Mutex<Option<String>>>,
    daemon: Arc<Mutex<Option<HotkeyDaemon>>>,
    config_error: Arc<Mutex<Option<String>>>,
    live_settings: Arc<Mutex<Option<CaptureSettings>>>,
    active_overlay: Arc<Mutex<Option<ActiveOverlayRequest>>>,
    stop: CancellationToken,
    runtime_handle: Arc<Mutex<Option<tokio::runtime::Handle>>>,
    frames: Arc<tokio::sync::Semaphore>,
    encoders: Arc<tokio::sync::Semaphore>,
}

impl CaptureService {
    pub fn new(
        kit_root: PathBuf,
        data_dir: PathBuf,
        config_dir: PathBuf,
        fonts_dir: PathBuf,
        mode: ModeController,
        global_events: SessionEvents,
    ) -> Self {
        let state_dir = kit_root.join(".state");
        cst_capture::prune_orphaned_notify_cache(&state_dir);
        Self {
            staging: CaptureStagingSlot::new(state_dir.join("captures")),
            oversized: OversizedCaptureStore::new(data_dir),
            settings: CaptureSettingsStore::new(config_dir),
            state_dir,
            fonts_dir,
            mode,
            global_events,
            hub: None,
            web_origin: Default::default(),
            daemon: Default::default(),
            config_error: Default::default(),
            live_settings: Default::default(),
            active_overlay: Default::default(),
            runtime_handle: Default::default(),
            stop: CancellationToken::new(),
            frames: Arc::new(tokio::sync::Semaphore::new(2)),
            encoders: Arc::new(tokio::sync::Semaphore::new(2)),
        }
    }

    pub fn set_web_origin(&self, origin: String) {
        *self.web_origin.lock().unwrap() = Some(origin);
    }

    pub fn with_collection_hub(mut self, hub: Arc<cst_collect::CollectionHub>) -> Self {
        self.hub = Some(hub);
        self
    }

    fn emit_hotkey_log(&self, event_name: &'static str, message: String) {
        if let Some(hub) = &self.hub {
            cst_collect::emit_collected!(
                hub,
                cst_collect::EventDomain::Server,
                cst_collect::SeverityLevel::Info,
                event_name,
                message
            );
        }
    }

    pub fn start_daemon(&self, handle: tokio::runtime::Handle, disabled: bool) {
        *self.runtime_handle.lock().unwrap() = Some(handle.clone());
        let (mut initial, err) = self.settings.read_sync_with_error();
        if err.is_some() {
            initial.enabled = false;
        } else {
            *self.live_settings.lock().unwrap() = Some(initial.clone());
        }
        *self.config_error.lock().unwrap() = err;
        // Pre-warm CPU baseline and persistent MTA UIA worker so first Dual-Ctrl has zero cold sleep.
        cst_capture::env_snapshot::warm_up();
        let service = self.clone();
        let region_spec = initial.region_hotkey.clone();
        let quick_spec = initial.quick_hotkey.clone();
        let daemon = HotkeyDaemon::start_with_disabled(
            initial,
            disabled,
            Arc::new(move |trigger| service.dispatch_hotkey_trigger(trigger)),
        );
        let status = daemon.status();
        self.emit_hotkey_log(
            "capture.hotkey_started",
            format!(
                "截图热键服务启动：disabled={disabled} available={} region={}({}) quick={}({}) conflict={:?}",
                status.available,
                region_spec,
                status.region_registered,
                quick_spec,
                status.quick_registered,
                status.region_conflict,
            ),
        );
        *self.daemon.lock().unwrap() = Some(daemon);
        let svc = self.clone();
        handle.spawn(async move{
            loop{
                tokio::select! {
                    _=svc.stop.cancelled()=>break,
                    _=tokio::time::sleep(Duration::from_secs(15))=>{
                        svc.staging.prune(Instant::now(),None);
                        let old=svc.active_overlay.lock().unwrap().clone();
                        if let Some(old)=old && !old.delegated && old.started_at.elapsed()>=OVERLAY_STALE_TIMEOUT {svc.cancel_overlay(&old);}
                    }
                }
            }
        });
    }

    pub fn config_error(&self) -> Option<String> {
        self.config_error.lock().unwrap().clone()
    }
    pub fn hotkey_status(&self) -> HotkeyStatus {
        let mut status = self
            .daemon
            .lock()
            .unwrap()
            .as_ref()
            .map(HotkeyDaemon::status)
            .unwrap_or_default();
        if let Some(err) = self.config_error() {
            status.available = false;
            status.region_registered = false;
            status.quick_registered = false;
            status.unavailable_reason = Some(err);
        }
        status
    }

    pub fn reload_daemon(&self, settings: CaptureSettings) -> HotkeyStatus {
        let daemon = self.daemon.lock().unwrap();
        *self.live_settings.lock().unwrap() = None;
        let status = daemon
            .as_ref()
            .map(|d| d.reload(settings.clone()))
            .unwrap_or_default();
        self.emit_hotkey_log(
            "capture.hotkey_reloaded",
            format!(
                "截图热键已重载：enabled={} available={} region={}({}) quick={}({}) conflict={:?}",
                settings.enabled,
                status.available,
                settings.region_hotkey,
                status.region_registered,
                settings.quick_hotkey,
                status.quick_registered,
                status.region_conflict,
            ),
        );
        *self.config_error.lock().unwrap() = None;
        *self.live_settings.lock().unwrap() = Some(settings);
        status
    }

    pub async fn shutdown(&self) {
        self.stop.cancel();
        cst_capture::clear_notification_cache();
        if let Some(mut daemon) = self.daemon.lock().unwrap().take() {
            daemon.shutdown();
        }
        let old = self.active_overlay.lock().unwrap().clone();
        if let Some(req) = old {
            self.cancel_and_wait_for_overlay(&req).await;
        }
        let _frames = self.frames.acquire_many(2).await;
        let _encoders = self.encoders.acquire_many(2).await;
        let slot = self.staging.clone();
        tokio::task::spawn_blocking(move || slot.close())
            .await
            .expect("capture cleanup");
    }

    fn binding(&self) -> Result<Binding, CaptureError> {
        if self.stop.is_cancelled() || self.mode.is_stopping() {
            return Err(CaptureError::Cancelled);
        }
        self.mode
            .try_capture_mode()
            .map(|m| Binding::from_state(&m))
            .ok_or(CaptureError::Cancelled)
    }

    fn failure(&self, binding: Binding, err: impl ToString) {
        if self.binding().ok() == Some(binding) {
            self.global_events.publish("state",&json!({"type":"capture_failed","target":binding.target.as_str(),"message":err.to_string()}));
        }
    }

    fn dispatch_hotkey_trigger(&self, trigger: CaptureTrigger) {
        let Ok(binding) = self.binding() else {
            return;
        };
        let Some(settings) = self
            .live_settings
            .lock()
            .unwrap()
            .clone()
            .filter(|s| s.enabled)
        else {
            return;
        };
        let Some(rt) = self.runtime_handle.lock().unwrap().clone() else {
            return;
        };
        self.emit_hotkey_log(
            "capture.hotkey_triggered",
            format!(
                "全局截图热键触发：trigger={trigger:?} target={}",
                binding.target.as_str()
            ),
        );
        // Freeze all identity and geometry on the input thread, before async work.
        let quick = match trigger {
            CaptureTrigger::Quick => match self.lock_quick(&settings) {
                Ok(quick) => Some(quick),
                Err(err) => {
                    self.failure(binding, err);
                    return;
                }
            },
            CaptureTrigger::Region => None,
        };
        let svc = self.clone();
        rt.spawn(async move {
            let result = if let Some(quick) = quick {
                svc.run_quick(binding, settings, quick).await
            } else {
                let config_dir = svc.settings.file.parent().unwrap();
                let dark = match binding.target {
                    CaptureTargetChannel::Web { .. } => {
                        crate::settings::WebSettingsStore::new(config_dir)
                            .read()
                            .await
                            .map(|s| s.theme)
                    }
                    CaptureTargetChannel::App => {
                        crate::settings::DesktopSettingsStore::new(config_dir)
                            .read()
                            .await
                            .map(|s| s.theme)
                    }
                }
                .is_ok_and(|t| match t {
                    crate::settings::ThemeMode::Dark => true,
                    crate::settings::ThemeMode::Light => false,
                    crate::settings::ThemeMode::System => cst_os::system_prefers_dark_theme(),
                });
                match svc.settings.read().await {
                    Ok(current) if current == settings => {
                        svc.region(
                            binding,
                            settings,
                            RegionCaptureMode::CopyToClipboard,
                            false,
                            None,
                            dark,
                            CaptureOrigin::default(),
                        )
                        .await
                    }
                    _ => Err(CaptureError::ConfigUnavailable(
                        svc.config_error()
                            .unwrap_or_else(|| "截图配置已变更，请重试".into()),
                    )),
                }
            };
            if let Err(err) = result {
                svc.failure(binding, err);
            }
        });
    }

    fn lock_quick(
        &self,
        settings: &CaptureSettings,
    ) -> Result<
        (
            cst_capture::screen::QuickTarget,
            tokio::sync::OwnedSemaphorePermit,
        ),
        CaptureError,
    > {
        let permit = self
            .frames
            .clone()
            .try_acquire_owned()
            .map_err(|_| CaptureError::ScreenCapture("正在截图，请稍后重试".into()))?;
        Ok((
            cst_capture::screen::QuickTarget::lock(settings.quick_scope)?,
            permit,
        ))
    }

    async fn run_quick(
        &self,
        binding: Binding,
        settings: CaptureSettings,
        quick: (
            cst_capture::screen::QuickTarget,
            tokio::sync::OwnedSemaphorePermit,
        ),
    ) -> Result<Value, CaptureError> {
        let (target, permit) = quick;
        let capture_id = Uuid::new_v4().to_string();
        // Publish `capture_started` at t = 0 before frame capture & encoding so Desktop/Web lock
        // the active tab and draft key at trigger time instead of completion time (P1-03).
        self.global_events.publish(
            "state",
            &json!({
                "type": "capture_started",
                "target": binding.target.as_str(),
                "captureId": capture_id,
                "trigger": "quick",
            }),
        );
        let cursor = settings.include_cursor;
        let capture = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            target.capture(cursor)
        });
        let (frame, read) = tokio::join!(capture, self.settings.read());
        if read.as_ref().ok() != Some(&settings) {
            return Err(CaptureError::ConfigUnavailable(
                self.config_error()
                    .unwrap_or_else(|| "截图配置已变更，请重试".into()),
            ));
        }
        let (frame, env) = frame.map_err(|e| CaptureError::ScreenCapture(e.to_string()))??;
        if self.binding()? != binding {
            return Err(CaptureError::Cancelled);
        }
        let permit = self
            .encoders
            .clone()
            .try_acquire_owned()
            .map_err(|_| CaptureError::ScreenCapture("正在编码，请稍后重试".into()))?;
        let (raw, _permit) = tokio::task::spawn_blocking(move || {
            let result = cst_capture::encode_quick_capture_raw(capture_id, &settings, frame, env);
            (result, permit)
        })
        .await
        .map_err(|e| CaptureError::ScreenCapture(e.to_string()))?;
        self.deliver_raw_capture(raw?, binding, None).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn trigger_capture(
        &self,
        trigger: CaptureTrigger,
        mode: RegionCaptureMode,
        hide: bool,
        hide_pid: Option<u32>,
        dark: bool,
        caller: Option<CallerIdentity>,
        origin: CaptureOrigin,
    ) -> Result<Value, CaptureError> {
        let binding = self.binding()?;
        if caller.is_some_and(|c| !binding.target.matches_caller(c)) {
            return Err(CaptureError::Cancelled);
        }
        let settings =
            self.live_settings.lock().unwrap().clone().ok_or_else(|| {
                CaptureError::ConfigUnavailable(self.config_error().unwrap_or_else(|| {
                    "截图配置不可用，请在「设置 → 截图设置」中恢复默认配置".into()
                }))
            })?;
        match trigger {
            CaptureTrigger::Quick => {
                let quick = self.lock_quick(&settings)?;
                self.run_quick(binding, settings, quick).await
            }
            CaptureTrigger::Region => {
                if self.settings.read().await.as_ref().ok() != Some(&settings) {
                    return Err(CaptureError::ConfigUnavailable(
                        self.config_error()
                            .unwrap_or_else(|| "截图配置已变更，请重试".into()),
                    ));
                }
                self.region(binding, settings, mode, hide, hide_pid, dark, origin)
                    .await
            }
        }
    }

    pub async fn channel_changed(&self) {
        let current = Binding::from_state(&self.mode.mode_snapshot().await);
        let old = self.active_overlay.lock().unwrap().clone();
        if let Some(req) = old
            && req.binding != current
        {
            self.cancel_overlay(&req);
        }
        self.staging.prune(Instant::now(), Some(current.target));
    }

    fn cancel_overlay(&self, req: &ActiveOverlayRequest) {
        let active = self.active_overlay.lock().unwrap();
        if active
            .as_ref()
            .is_none_or(|a| a.request_id != req.request_id)
            || req.cancel.is_cancelled()
        {
            return;
        }
        req.cancel.cancel();
        if req.delegated {
            self.global_events.publish("state",&json!({"type":"capture_overlay_cancel","requestId":req.request_id,"target":req.binding.target.as_str()}));
        }
    }

    /// Leaves an accepted submission in charge of its own staging and completion.
    fn reclaim_delegated_overlay(&self, id: &str) {
        let mut active = self.active_overlay.lock().unwrap();
        if active
            .as_ref()
            .is_some_and(|req| req.request_id == id && req.delegated && !req.committing)
            && let Some(req) = active.take()
        {
            req.cancel.cancel();
            req.done.cancel();
        }
    }

    fn watch_delegated_overlay(&self, req: ActiveOverlayRequest, presence: CancellationToken) {
        let svc = self.clone();
        tokio::spawn(async move {
            let until_stale = OVERLAY_STALE_TIMEOUT.saturating_sub(req.started_at.elapsed());
            tokio::select! {
                _ = req.done.cancelled() => return,
                _ = presence.cancelled() => {
                    svc.reclaim_delegated_overlay(&req.request_id);
                    return;
                }
                _ = req.cancel.cancelled() => {}
                _ = tokio::time::sleep(until_stale) => svc.cancel_overlay(&req),
            }
            tokio::select! {
                _ = req.done.cancelled() => {}
                _ = presence.cancelled() => svc.reclaim_delegated_overlay(&req.request_id),
                _ = tokio::time::sleep(OVERLAY_CANCEL_WAIT) => svc.reclaim_delegated_overlay(&req.request_id),
            }
        });
    }

    async fn cancel_and_wait_for_overlay(&self, req: &ActiveOverlayRequest) -> bool {
        self.cancel_overlay(req);
        if tokio::time::timeout(OVERLAY_CANCEL_WAIT, req.done.cancelled())
            .await
            .is_err()
        {
            self.reclaim_delegated_overlay(&req.request_id);
        }
        req.done.is_cancelled()
    }

    #[allow(clippy::too_many_arguments)]
    async fn region(
        &self,
        binding: Binding,
        settings: CaptureSettings,
        mode: RegionCaptureMode,
        hide: bool,
        hide_pid: Option<u32>,
        dark_mode: bool,
        origin: CaptureOrigin,
    ) -> Result<Value, CaptureError> {
        let old = self.active_overlay.lock().unwrap().clone();
        if let Some(old) = old {
            if old.binding != binding
                || old.started_at.elapsed() >= OVERLAY_STALE_TIMEOUT
                || old.cancel.is_cancelled()
                || (old.delegated && self.mode.active_app_connections() == 0)
            {
                if !self.cancel_and_wait_for_overlay(&old).await {
                    return Ok(json!({"status":"busy"}));
                }
            } else {
                return Ok(json!({"status":"busy"}));
            }
        }
        // 优先由后台服务拉起 `cst-server --overlay`（高完整性管理员权限可捕获管理员窗口并直接隐藏/恢复中完整性桌面窗口）。
        // 仅当回传框选未提供 `hide_pid` 且服务端未提权、桌面端在线时退回桌面端委托模式。
        let hide_effective = hide && settings.hide_window_on_button;
        let effective_hide_pid = if hide_effective { hide_pid } else { None };
        let can_delegate = !self.mode.is_standalone_web()
            && mode == RegionCaptureMode::ReturnForComposer
            && effective_hide_pid.is_none()
            && hide_effective
            && !cst_os::is_elevated().unwrap_or(false);
        let id = Uuid::new_v4().to_string();
        let cancel = CancellationToken::new();
        {
            let mut active = self.active_overlay.lock().unwrap();
            if active.is_some() {
                return Ok(json!({"status":"busy"}));
            }
            let snapshot = self
                .mode
                .try_capture_mode()
                .ok_or(CaptureError::Cancelled)?;
            if self.stop.is_cancelled() || Binding::from_state(&snapshot) != binding {
                return Err(CaptureError::Cancelled);
            }
            let presence = can_delegate
                .then(|| self.mode.app_presence_token())
                .flatten();
            let req = ActiveOverlayRequest {
                request_id: id.clone(),
                mode,
                binding,
                origin,
                started_at: Instant::now(),
                delegated: presence.is_some(),
                committing: false,
                cancel: cancel.clone(),
                done: CancellationToken::new(),
            };
            *active = Some(req.clone());
            if let Some(presence) = presence {
                self.global_events.publish("state",&json!({"type":"capture_overlay_request","requestId":id,"target":binding.target.as_str(),"mode":mode,"hideWindow":hide_effective,"delayHideMs":if hide_effective{180}else{0},"settings":settings,"darkMode":dark_mode}));
                self.watch_delegated_overlay(req, presence);
                return Ok(json!({"status":"dispatched_desktop","requestId":id}));
            }
        }
        let svc = self.clone();
        let request_id = id.clone();
        let delay_hide_ms = if effective_hide_pid.is_some() { 180 } else { 0 };
        tokio::spawn(async move {
            if hide_effective && effective_hide_pid.is_none() {
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            match svc
                .run_self_overlay_subprocess(
                    &settings,
                    mode,
                    dark_mode,
                    effective_hide_pid,
                    delay_hide_ms,
                    &cancel,
                )
                .await
            {
                Ok(resp) => {
                    if let Some(meta) = resp.meta {
                        let captures_dir = svc.staging.captures_dir().to_path_buf();
                        let temp_name = meta.temp_file_name.clone();
                        let expected_sha = meta.sha256.clone();
                        let raw_res = tokio::task::spawn_blocking(move || {
                            read_and_delete_overlay_binary_handoff(
                                &captures_dir,
                                &temp_name,
                                &expected_sha,
                            )
                        })
                        .await;
                        match raw_res {
                            Ok(Ok(bytes)) => {
                                let raw = RawCapturedImage {
                                    id: meta.id,
                                    trigger: meta.trigger,
                                    mime_type: meta.mime_type,
                                    bytes,
                                    width: meta.width,
                                    height: meta.height,
                                    original_bytes: meta.original_bytes,
                                    sha256: meta.sha256,
                                    env_context: meta.env_context,
                                    copied_to_clipboard: meta.copied_to_clipboard,
                                    focus_app: meta.focus_app,
                                    notify: meta.notify,
                                };
                                if svc.submit_raw_from_overlay(&request_id, raw).await.is_err() {
                                    svc.complete_overlay(
                                        &request_id,
                                        "failed",
                                        Some("暂存截图失败".into()),
                                    );
                                }
                            }
                            Ok(Err(err)) => {
                                svc.complete_overlay(&request_id, "failed", Some(err));
                            }
                            Err(err) => {
                                svc.complete_overlay(&request_id, "failed", Some(err.to_string()));
                            }
                        }
                    } else {
                        svc.complete_overlay(&request_id, &resp.status, resp.error);
                    }
                }
                Err(e) => {
                    svc.complete_overlay(&request_id, "failed", Some(e.to_string()));
                }
            }
        });
        Ok(json!({"status":"spawned_overlay","requestId":id}))
    }

    async fn run_self_overlay_subprocess(
        &self,
        settings: &CaptureSettings,
        mode: RegionCaptureMode,
        dark_mode: bool,
        hide_pid: Option<u32>,
        delay_hide_ms: u64,
        cancel: &CancellationToken,
    ) -> Result<OverlaySubprocessResponse, CaptureError> {
        if cancel.is_cancelled() {
            return Err(CaptureError::Cancelled);
        }
        // Hold `PidWindowHideGuard` in the parent server process across the entire `--overlay`
        // subprocess lifetime so force-killing/cancelling/crashing `--overlay` still restores every
        // hidden desktop window cleanly via RAII Drop (P1-02).
        let _parent_hide_guard = hide_pid.map(cst_capture::hide_pid_windows);
        if hide_pid.is_some() && delay_hide_ms > 0 {
            let delay = Duration::from_millis(delay_hide_ms.min(1000));
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(CaptureError::Cancelled),
                _ = tokio::time::sleep(delay) => {}
            }
        }
        let exe = std::env::current_exe()
            .map_err(|e| CaptureError::ScreenCapture(format!("无法定位当前程序：{e}")))?;
        let req = OverlaySubprocessRequest {
            settings: settings.clone(),
            mode,
            dark_mode,
            fonts_dir: Some(self.fonts_dir.clone()),
            output_dir: Some(self.staging.captures_dir().to_path_buf()),
            hide_pid: None,
            delay_hide_ms: 0,
        };
        let req_bytes = serde_json::to_vec(&req)
            .map_err(|e| CaptureError::ScreenCapture(format!("序列化叠加层请求失败：{e}")))?;

        let mut cmd = tokio::process::Command::new(exe);
        cmd.arg("--overlay")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = cst_os::process::with_spawn_inheritance_lock(|| cmd.spawn())
            .map_err(|e| CaptureError::ScreenCapture(format!("无法拉起叠加层进程：{e}")))?;

        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let io = async {
            stdin.write_all(&req_bytes).await?;
            stdin.shutdown().await?;
            drop(stdin);
            let mut bytes = Vec::new();
            stdout
                .take(MAX_OVERLAY_STDOUT_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .await?;
            if bytes.len() > MAX_OVERLAY_STDOUT_BYTES {
                return Err(io::Error::other("叠加层返回数据超出体积上限"));
            }
            let status = child.wait().await?;
            if !status.success() {
                return Err(io::Error::other("叠加层异常退出"));
            }
            Ok(bytes)
        };
        let result = tokio::select! {
            biased;
            _=cancel.cancelled()=>Err(CaptureError::Cancelled),
            res=io=>res.map_err(|e|CaptureError::ScreenCapture(e.to_string()))
        };
        let bytes = match result {
            Ok(bytes) => bytes,
            Err(e) => {
                let _ = child.start_kill();
                child
                    .wait()
                    .await
                    .map_err(|err| CaptureError::ScreenCapture(err.to_string()))?;
                return Err(e);
            }
        };
        let response: OverlaySubprocessResponse = serde_json::from_slice(&bytes)
            .map_err(|e| CaptureError::ScreenCapture(e.to_string()))?;
        match (response.status.as_str(), mode, response.meta.is_some()) {
            ("completed", RegionCaptureMode::ReturnForComposer, true)
            | ("copied", RegionCaptureMode::CopyToClipboard, false)
            | ("cancelled" | "failed", _, false) => Ok(response),
            _ => Err(CaptureError::ScreenCapture("叠加层回执无效".into())),
        }
    }

    pub async fn submit_from_overlay(
        &self,
        id: &str,
        payload: CapturedPayload,
    ) -> Result<Value, OverlaySubmitError> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&payload.data_base64)
            .map_err(|_| OverlaySubmitError::StageFailed)?;
        let raw = RawCapturedImage {
            id: payload.id,
            trigger: payload.trigger,
            mime_type: payload.mime_type,
            bytes,
            width: payload.width,
            height: payload.height,
            original_bytes: payload.original_bytes,
            sha256: payload.sha256,
            env_context: payload.env_context,
            copied_to_clipboard: payload.copied_to_clipboard,
            focus_app: payload.focus_app,
            notify: payload.notify,
        };
        self.submit_raw_from_overlay(id, raw).await
    }

    #[doc(hidden)]
    pub fn register_delegated_overlay_request(
        &self,
        request_id: String,
    ) -> Result<(), CaptureError> {
        let binding = self.binding()?;
        let mut active = self.active_overlay.lock().unwrap();
        let req = ActiveOverlayRequest {
            request_id,
            mode: RegionCaptureMode::ReturnForComposer,
            binding,
            origin: CaptureOrigin::default(),
            started_at: Instant::now(),
            delegated: true,
            committing: false,
            cancel: CancellationToken::new(),
            done: CancellationToken::new(),
        };
        *active = Some(req.clone());
        if let Some(presence) = self.mode.app_presence_token() {
            self.watch_delegated_overlay(req, presence);
        }
        Ok(())
    }

    pub async fn submit_raw_from_overlay(
        &self,
        id: &str,
        raw: RawCapturedImage,
    ) -> Result<Value, OverlaySubmitError> {
        let req = {
            let mut guard = self.active_overlay.lock().unwrap();
            let req = guard
                .as_mut()
                .filter(|r| r.request_id == id && !r.committing && !r.cancel.is_cancelled())
                .ok_or(OverlaySubmitError::RequestMismatch)?;
            if req.mode != RegionCaptureMode::ReturnForComposer {
                return Err(OverlaySubmitError::UnexpectedMode);
            }
            req.committing = true;
            req.clone()
        };
        // Complete the transaction even when the submitting HTTP client disconnects.
        let svc = self.clone();
        tokio::spawn(async move {
            let result = svc.deliver_raw_capture(raw, req.binding, Some(&req)).await;
            let mut guard = svc.active_overlay.lock().unwrap();
            if guard
                .as_ref()
                .is_some_and(|active| active.request_id == req.request_id)
            {
                if let Err(err) = &result
                    && !req.cancel.is_cancelled()
                {
                    svc.failure(req.binding, err);
                }
                guard.take();
            }
            req.done.cancel();
            result.map_err(|_| OverlaySubmitError::StageFailed)
        })
        .await
        .map_err(|_| OverlaySubmitError::StageFailed)?
    }

    pub fn complete_overlay(&self, id: &str, status: &str, error: Option<String>) -> bool {
        let mut guard = self.active_overlay.lock().unwrap();
        let Some(req) = guard.as_ref() else {
            return false;
        };
        if req.request_id != id
            || req.committing
            || !(matches!(status, "cancelled" | "failed")
                || (status == "copied" && req.mode == RegionCaptureMode::CopyToClipboard))
        {
            return false;
        }
        if status == "failed" && !req.cancel.is_cancelled() {
            self.failure(req.binding, error.unwrap_or_else(|| "截图失败".into()));
        }
        req.done.cancel();
        guard.take();
        true
    }

    async fn deliver_raw_capture(
        &self,
        raw: RawCapturedImage,
        binding: Binding,
        request: Option<&ActiveOverlayRequest>,
    ) -> Result<Value, CaptureError> {
        if self.binding()? != binding || request.is_some_and(|r| r.cancel.is_cancelled()) {
            return Err(CaptureError::Cancelled);
        }

        // Single-image attachment limits shared with `cst-client::workspace::ImageBudgetPool`:
        // encoded bytes (> 12 MiB), long edge (> 8192 px), or decoded RGBA (> 36 MiB).
        // Any violation keeps the full lossless original on disk and emits `capture_oversized`
        // instead of staging an unrecoverable `capture_ready` entry.
        if let Err(violation) =
            cst_os::check_composer_image_limits(raw.bytes.len(), raw.width, raw.height)
        {
            let saved = self.oversized.save_original(&raw, binding.target).await?;
            let size_label = cst_capture::format_notice_bytes(saved.bytes);
            let (notice_title, message) = match violation {
                cst_os::ComposerImageLimitViolation::EncodedBytes { .. } => (
                    "截图超出 12 MiB 对话上限",
                    format!(
                        "当前截图为 {size_label}（{}×{}），超出单条对话 12 MiB 上限；原图已完整保存，可直接查看或切换至「高」档重截。",
                        saved.width, saved.height
                    ),
                ),
                cst_os::ComposerImageLimitViolation::Dimension { max_edge, .. } => (
                    "截图超出单张尺寸上限",
                    format!(
                        "当前截图分辨率为 {}×{}（{size_label}），超出单张图片 {max_edge}×{max_edge} 像素上限；原图已完整保存，可直接查看或切换至「高」档重截。",
                        saved.width, saved.height
                    ),
                ),
                cst_os::ComposerImageLimitViolation::DecodedRgbaBytes { .. } => (
                    "截图超出单张解码内存上限",
                    format!(
                        "当前截图分辨率为 {}×{}（{size_label}），解码位图超出单张图片 36 MiB 上限；原图已完整保存，可直接查看或切换至「高」档重截。",
                        saved.width, saved.height
                    ),
                ),
            };
            let download_url = format!("/api/capture/saved/{}/download", saved.id);
            let mut evt = json!({
                "type": "capture_oversized",
                "reason": violation.reason_code(),
                "target": binding.target.as_str(),
                "captureId": saved.id,
                "trigger": raw.trigger,
                "mimeType": saved.mime_type,
                "width": saved.width,
                "height": saved.height,
                "bytes": saved.bytes,
                "maxBytes": MAX_COMPOSER_CAPTURE_BYTES,
                "maxDimensionPx": cst_os::MAX_IMAGE_DIMENSION_PX,
                "maxDecodedBytes": cst_os::MAX_SINGLE_DECODED_BYTES,
                "fileName": saved.file_name,
                "downloadUrl": download_url,
                "notify": raw.notify,
                "message": message,
            });
            if let Some(req) = request
                && let Some(obj) = evt.as_object_mut()
            {
                if let Some(tab_id) = &req.origin.tab_id {
                    obj.insert("originTabId".to_owned(), json!(tab_id));
                }
                if let Some(draft_key) = &req.origin.draft_key {
                    obj.insert("originDraftKey".to_owned(), json!(draft_key));
                }
            }
            let publish_ok = {
                let active = self.active_overlay.lock().unwrap();
                let current = self.mode.try_capture_mode();
                !self.stop.is_cancelled()
                    && !self.mode.is_stopping()
                    && current
                        .as_ref()
                        .is_some_and(|s| Binding::from_state(s) == binding)
                    && request.is_none_or(|r| {
                        !r.cancel.is_cancelled()
                            && active
                                .as_ref()
                                .is_some_and(|a| a.request_id == r.request_id)
                    })
            };
            if !publish_ok {
                return Err(CaptureError::Cancelled);
            }
            self.global_events.publish("state", &evt);
            let server_should_notify = raw.trigger == CaptureTrigger::Quick
                && raw.notify
                && (!matches!(binding.target, CaptureTargetChannel::App)
                    || self.mode.active_app_connections() == 0);
            if server_should_notify {
                let activation = if matches!(binding.target, CaptureTargetChannel::Web { .. }) {
                    self.web_origin
                        .lock()
                        .unwrap()
                        .clone()
                        .map(|origin| cst_capture::NoticeActivation::OpenUrl(format!("{origin}/")))
                        .unwrap_or(cst_capture::NoticeActivation::None)
                } else {
                    cst_capture::NoticeActivation::None
                };
                cst_capture::show_quick_capture_notification(cst_capture::QuickCaptureNotice {
                    title: notice_title.to_owned(),
                    body: format!(
                        "{}×{} · {size_label} · 原图已保存至本地，可切换至「高」档重截",
                        saved.width, saved.height
                    ),
                    thumbnail_bytes: None,
                    cache_root: Some(self.state_dir.clone()),
                    activation,
                });
            }
            // Shared SSE history is also replayed to Web. Keep the local path on the App response only.
            if matches!(binding.target, CaptureTargetChannel::App) {
                evt["savedPath"] = json!(saved.saved_path.to_string_lossy());
            }
            return Ok(evt);
        }

        let payload_meta = raw.to_metadata_payload();
        let notice_bytes = raw.bytes.clone();
        let _staged_path = self
            .staging
            .stage_raw_bytes(&payload_meta, raw.bytes, binding.target)
            .await?;
        let mut meta = json!({"type":"capture_ready","target":binding.target.as_str(),"captureId":payload_meta.id,
            "trigger":payload_meta.trigger,"mimeType":payload_meta.mime_type,"width":payload_meta.width,"height":payload_meta.height,
            "bytes":payload_meta.bytes,"hasEnvContext":payload_meta.env_context.is_some(),"copiedToClipboard":payload_meta.copied_to_clipboard,"focusApp":payload_meta.focus_app});
        if let Some(req) = request
            && let Some(obj) = meta.as_object_mut()
        {
            if let Some(tab_id) = &req.origin.tab_id {
                obj.insert("originTabId".to_owned(), json!(tab_id));
            }
            if let Some(draft_key) = &req.origin.draft_key {
                obj.insert("originDraftKey".to_owned(), json!(draft_key));
            }
        }
        {
            let active = self.active_overlay.lock().unwrap();
            let current = self.mode.try_capture_mode();
            if !self.stop.is_cancelled()
                && !self.mode.is_stopping()
                && current
                    .as_ref()
                    .is_some_and(|s| Binding::from_state(s) == binding)
                && request.is_none_or(|r| {
                    !r.cancel.is_cancelled()
                        && active
                            .as_ref()
                            .is_some_and(|a| a.request_id == r.request_id)
                })
            {
                self.global_events.publish("state", &meta);
                // 桌面端在线时由普通权限 `cst-pilot.exe` 负责弹原生通知（含点击激活桌面窗口）；
                // 独立 Web / TUI 模式或桌面端暂时断开时由服务端兜底弹出 Windows 通知（P1-01 / P1-08）。
                let server_should_notify = payload_meta.trigger == CaptureTrigger::Quick
                    && payload_meta.notify
                    && (!matches!(binding.target, CaptureTargetChannel::App)
                        || self.mode.active_app_connections() == 0);
                if server_should_notify {
                    let size_label = cst_capture::format_notice_bytes(payload_meta.bytes);
                    let thumb_bytes = Some((payload_meta.mime_type.clone(), notice_bytes));
                    let activation = if matches!(binding.target, CaptureTargetChannel::Web { .. }) {
                        self.web_origin
                            .lock()
                            .unwrap()
                            .clone()
                            .map(|origin| {
                                cst_capture::NoticeActivation::OpenUrl(format!("{origin}/"))
                            })
                            .unwrap_or(cst_capture::NoticeActivation::None)
                    } else {
                        cst_capture::NoticeActivation::None
                    };
                    cst_capture::show_quick_capture_notification(cst_capture::QuickCaptureNotice {
                        title: "快速截图已捕获".to_owned(),
                        body: format!(
                            "{}×{} · {size_label} · 已发送至 CST Pilot",
                            payload_meta.width, payload_meta.height
                        ),
                        thumbnail_bytes: thumb_bytes,
                        cache_root: Some(self.state_dir.clone()),
                        activation,
                    });
                }
                return Ok(meta);
            }
        }
        self.staging
            .delete_for_caller(&payload_meta.id, binding.caller(), None)
            .await
            .map_err(|_| CaptureError::ScreenCapture("清理失效截图失败".into()))?;
        Err(CaptureError::Cancelled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cst_capture::CaptureTrigger;
    use cst_image::{CompressionPreset, ImageFormat};

    #[tokio::test]
    async fn delegated_overlay_reclaims_on_disconnect_or_cancel_timeout_by_id() {
        let dir = std::env::temp_dir().join(format!("cst-overlay-reclaim-{}", Uuid::new_v4()));
        let mode = ModeController::new(crate::mode::ModeControllerConfig::default());
        let svc = CaptureService::new(
            dir.clone(),
            dir.clone(),
            dir.clone(),
            dir,
            mode.clone(),
            SessionEvents::new(),
        );
        let first_client = mode.register_app_connection().unwrap();
        let second_client = mode.register_app_connection().unwrap();
        svc.register_delegated_overlay_request("disconnected".into())
            .unwrap();
        let disconnected = svc.active_overlay.lock().unwrap().clone().unwrap();
        drop(first_client);
        assert!(!disconnected.done.is_cancelled());
        drop(second_client);
        // The old presence token stays cancelled even if a new client connects immediately.
        let _reconnected = mode.register_app_connection().unwrap();
        tokio::time::timeout(Duration::from_secs(1), disconnected.done.cancelled())
            .await
            .unwrap();
        assert!(!svc.complete_overlay("disconnected", "cancelled", None));
        assert!(svc.active_overlay.lock().unwrap().is_none());

        svc.register_delegated_overlay_request("ignored-cancel".into())
            .unwrap();
        let ignored = svc.active_overlay.lock().unwrap().clone().unwrap();
        svc.cancel_overlay(&ignored);
        tokio::time::timeout(
            OVERLAY_CANCEL_WAIT + Duration::from_secs(1),
            ignored.done.cancelled(),
        )
        .await
        .unwrap();
        assert!(!svc.complete_overlay("ignored-cancel", "cancelled", None));

        svc.register_delegated_overlay_request("submitting".into())
            .unwrap();
        let mut guard = svc.active_overlay.lock().unwrap();
        let submitting = guard.as_mut().unwrap();
        submitting.committing = true;
        let submitting = submitting.clone();
        drop(guard);
        svc.reclaim_delegated_overlay("ignored-cancel");
        svc.reclaim_delegated_overlay("submitting");
        assert!(!submitting.done.is_cancelled());
        assert_eq!(
            svc.active_overlay
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .request_id,
            "submitting"
        );
    }

    #[tokio::test]
    async fn capture_settings_store_persists_validates_and_protects_corrupt_config() {
        let dir = std::env::temp_dir().join(format!("cst-cap-settings-{}", uuid::Uuid::new_v4()));
        let _ = fs::create_dir_all(&dir);
        let store = CaptureSettingsStore::new(dir.clone());
        let initial = store.read().await.expect("initial defaults");
        assert!(initial.enabled);
        assert_eq!(initial.compression.preset, CompressionPreset::Medium);
        assert_eq!(
            initial.compression.max_edge_px,
            cst_image::SCREENSHOT_MAX_EDGE_PX
        );

        // Explicit Lossless + JPEG in one patch must be rejected.
        let err = store
            .patch(CaptureSettingsPatch {
                compression: Some(CompressionPatch {
                    preset: Some(CompressionPreset::Lossless),
                    format: Some(ImageFormat::Jpeg),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .await;
        assert!(err.is_err());

        // Unsupported max_edge_px must be rejected.
        let err_edge = store
            .patch(CaptureSettingsPatch {
                compression: Some(CompressionPatch {
                    max_edge_px: Some(960),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .await;
        assert!(err_edge.is_err());

        // Switching preset alone to Lossless succeeds while preserving prior format/edge for toggle-back.
        let patched_webp = store
            .patch(CaptureSettingsPatch {
                compression: Some(CompressionPatch {
                    format: Some(ImageFormat::Webp),
                    max_edge_px: Some(1920),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .await
            .expect("patch webp 1920");
        assert_eq!(patched_webp.compression.format, ImageFormat::Webp);
        assert_eq!(patched_webp.compression.max_edge_px, 1920);

        let patched = store
            .patch(CaptureSettingsPatch {
                compression: Some(CompressionPatch {
                    preset: Some(CompressionPreset::Lossless),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .await
            .expect("patch lossless");
        assert_eq!(patched.compression.preset, CompressionPreset::Lossless);
        assert_eq!(patched.compression.format, ImageFormat::Webp);
        assert_eq!(patched.compression.max_edge_px, 1920);

        let reloaded = store.read().await.expect("reload");
        assert_eq!(reloaded, patched);

        // Unknown preset values are rejected as invalid config rather than silently aliased.
        fs::write(
            dir.join("capture.json"),
            br#"{"compression":{"preset":"auto","format":"png","maxEdgePx":2560}}"#,
        )
        .expect("write invalid preset");
        assert!(store.read().await.is_err());

        // Corrupted file must NOT be silently overwritten until reset: true.
        fs::write(dir.join("capture.json"), b"{ corrupted json").expect("corrupt config");
        assert!(store.read().await.is_err());
        let (_, sync_err) = store.read_sync_with_error();
        assert!(sync_err.is_some());
        assert!(
            store
                .patch(CaptureSettingsPatch {
                    include_cursor: Some(true),
                    ..Default::default()
                })
                .await
                .is_err()
        );
        let reset = store
            .patch(CaptureSettingsPatch {
                reset: Some(true),
                ..Default::default()
            })
            .await
            .expect("explicit reset recovers corrupt config");
        assert_eq!(reset, CaptureSettings::default());
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn disk_staging_enforces_channel_epoch_single_claim_and_delete() {
        let dir = std::env::temp_dir().join(format!("cst-cap-stage-{}", uuid::Uuid::new_v4()));
        let slot = CaptureStagingSlot::new(dir.clone());
        let png: Vec<u8> = vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0,
            0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0, 0x90, 0x77, 0x53, 0xDE,
        ];
        let payload = CapturedPayload {
            id: "cap-disk-1".to_owned(),
            trigger: CaptureTrigger::Quick,
            mime_type: "image/png".to_owned(),
            data_base64: base64::engine::general_purpose::STANDARD.encode(&png),
            width: 1,
            height: 1,
            bytes: png.len(),
            original_bytes: png.len(),
            sha256: "0".repeat(64),
            staged_path: None,
            env_context: None,
            copied_to_clipboard: false,
            focus_app: false,
            notify: false,
        };
        let path = slot
            .stage_payload(&payload, CaptureTargetChannel::Web { cookie_epoch: 7 })
            .await
            .expect("stage to disk");
        assert!(path.is_file());

        // App caller and stale Web epoch must be forbidden.
        assert_eq!(
            slot.claim_for_caller("cap-disk-1", CallerIdentity::App)
                .await
                .unwrap_err(),
            CaptureClaimError::Forbidden
        );
        assert_eq!(
            slot.claim_for_caller("cap-disk-1", CallerIdentity::Web { cookie_epoch: 6 })
                .await
                .unwrap_err(),
            CaptureClaimError::Forbidden
        );

        // Authorized caller claims once; second claim returns AlreadyClaimed.
        let claimed = slot
            .claim_for_caller("cap-disk-1", CallerIdentity::Web { cookie_epoch: 7 })
            .await
            .expect("authorized claim");
        assert_eq!(claimed.id, "cap-disk-1");
        assert!(claimed.staged_path.is_none());
        assert_eq!(
            slot.claim_for_caller("cap-disk-1", CallerIdentity::Web { cookie_epoch: 7 })
                .await
                .unwrap_err(),
            CaptureClaimError::AlreadyClaimed
        );

        // Explicit delete removes disk file.
        assert!(
            slot.delete_for_caller("cap-disk-1", CallerIdentity::Web { cookie_epoch: 7 }, None)
                .await
                .expect("delete")
        );
        assert!(!path.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn lossless_capture_exceeding_decoded_or_dimension_limit_routes_to_oversized_original() {
        let dir = std::env::temp_dir().join(format!("cst-cap-limits-{}", Uuid::new_v4()));
        let _ = fs::create_dir_all(&dir);
        let mode = ModeController::new(crate::mode::ModeControllerConfig::default());
        let events = SessionEvents::new();
        let svc = CaptureService::new(
            dir.clone(),
            dir.clone(),
            dir.clone(),
            dir.clone(),
            mode.clone(),
            events.clone(),
        );
        let binding = svc.binding().unwrap();
        let tiny_png: Vec<u8> = vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0,
            0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0, 0x90, 0x77, 0x53, 0xDE,
        ];

        // 1) 5120x2880 low-byte lossless PNG (< 12 MiB encoded, 56.25 MiB > 36 MiB decoded RGBA).
        let raw_decoded = RawCapturedImage {
            id: "cap-decoded-limit".to_owned(),
            trigger: CaptureTrigger::Quick,
            mime_type: "image/png".to_owned(),
            bytes: tiny_png.clone(),
            width: 5120,
            height: 2880,
            original_bytes: 5120 * 2880 * 4,
            sha256: "a".repeat(64),
            env_context: None,
            copied_to_clipboard: false,
            focus_app: false,
            notify: false,
        };
        let evt_decoded = svc
            .deliver_raw_capture(raw_decoded, binding, None)
            .await
            .expect("decoded-limit capture should save original");
        assert_eq!(evt_decoded["type"], "capture_oversized");
        assert_eq!(evt_decoded["reason"], "decoded_bytes");
        assert_eq!(
            evt_decoded["maxDecodedBytes"],
            cst_os::MAX_SINGLE_DECODED_BYTES
        );
        assert!(
            evt_decoded["message"]
                .as_str()
                .is_some_and(|m| m.contains("36 MiB"))
        );
        assert!(
            evt_decoded["savedPath"]
                .as_str()
                .is_some_and(|p| Path::new(p).is_file())
        );
        // Must NOT enter draft staging slot.
        assert_eq!(
            svc.staging
                .claim_for_caller("cap-decoded-limit", CallerIdentity::App)
                .await
                .unwrap_err(),
            CaptureClaimError::NotFound
        );

        // 2) 8200x64 low-byte PNG (< 12 MiB encoded, < 36 MiB decoded, > 8192 px long edge).
        let raw_dim = RawCapturedImage {
            id: "cap-dim-limit".to_owned(),
            trigger: CaptureTrigger::Region,
            mime_type: "image/png".to_owned(),
            bytes: tiny_png,
            width: 8200,
            height: 64,
            original_bytes: 8200 * 64 * 4,
            sha256: "b".repeat(64),
            env_context: None,
            copied_to_clipboard: false,
            focus_app: false,
            notify: false,
        };
        let evt_dim = svc
            .deliver_raw_capture(raw_dim, binding, None)
            .await
            .expect("dimension-limit capture should save original");
        assert_eq!(evt_dim["type"], "capture_oversized");
        assert_eq!(evt_dim["reason"], "dimension");
        assert_eq!(evt_dim["maxDimensionPx"], cst_os::MAX_IMAGE_DIMENSION_PX);
        assert!(
            evt_dim["message"]
                .as_str()
                .is_some_and(|m| m.contains("8192×8192"))
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
