pub mod polish;
pub mod settings;
pub mod speculative;
pub mod worker;

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cst_kit::KitHost;
use cst_kit::update::activity::ActivityLease;
use cst_kit::update::manifest::{MAX_MANIFEST_BYTES, ReleaseKey, version as parse_semver};
use cst_kit::update::network::{Fetcher, NativeFetcher, UpdateError, looks_like_html_body};
use cst_kit::update::voice_manifest::{
    MAX_VOICE_ARCHIVE_BYTES, VerifiedVoiceRelease, compiled_voice_manifest_url,
    extract_and_verify_voice_archive, verify_installed_voice_dir, verify_voice_manifest,
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard, RwLock as AsyncRwLock, Semaphore};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::session::events::SessionEvents;
use crate::voice::polish::{
    POLISH_HARD_TIMEOUT, PolishChunkExecutor, VoicePolishModelOption, VoicePolishResponse,
    VoicePolishTestResponse, collect_unavailable_polish_providers, emit_polish_log,
    format_polish_test_error, list_available_polish_models, new_runtime_executor,
    resolve_polish_model, run_polish_connectivity_test, run_text_polish,
};
use crate::voice::settings::{VoicePolishModel, VoiceSettingsStore};
use crate::voice::speculative::SpeculativePolishCache;
use crate::voice::worker::{VoiceWorkerManager, WorkerCallError, WorkerLaunchSpec};

const MANIFEST_FETCH_TOTAL_TIMEOUT: Duration = Duration::from_secs(20);
const MANIFEST_CHUNK_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONCURRENT_TRANSCRIBE: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VoicePackageState {
    #[default]
    Uninstalled,
    Checking,
    Downloading,
    Verifying,
    Ready,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoicePackageStatus {
    pub state: VoicePackageState,
    pub installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available_version: Option<String>,
    pub update_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archive_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downloaded_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    pub worker_running: bool,
}

impl Default for VoicePackageStatus {
    fn default() -> Self {
        Self {
            state: VoicePackageState::Uninstalled,
            installed: false,
            installed_version: None,
            available_version: None,
            update_available: false,
            model_name: None,
            installed_bytes: None,
            archive_bytes: None,
            downloaded_bytes: None,
            operation_id: None,
            message: "未安装离线语音包".to_owned(),
            error_kind: None,
            worker_running: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscribeResponse {
    pub text: String,
    pub raw_text: String,
    pub speech_detected: bool,
    pub duration_ms: u64,
    pub decode_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speculative_polished: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStreamStartResponse {
    pub stream_id: String,
    pub streaming: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStreamChunkResponse {
    pub text: String,
    pub raw_text: String,
    pub is_final: bool,
}

#[derive(Debug, Clone)]
pub enum VoiceControlError {
    Busy(String),
    NotInstalled(String),
    Disabled(String),
    InvalidInput(String),
    Failed(String),
}

impl From<WorkerCallError> for VoiceControlError {
    fn from(err: WorkerCallError) -> Self {
        match err {
            WorkerCallError::Busy => Self::Busy("语音识别服务忙，请稍候再试。".into()),
            WorkerCallError::InvalidInput(msg) => Self::InvalidInput(msg),
            WorkerCallError::Failed(msg) => Self::Failed(msg),
        }
    }
}

struct PackageRuntimeState {
    status: VoicePackageStatus,
    latest_release: Option<VerifiedVoiceRelease>,
    active_cancel: Option<CancellationToken>,
    active_op_id: Option<String>,
}

/// Restores `Checking` state cleanly if an in-flight `check_package` HTTP request future is dropped.
struct CheckStateGuard {
    pkg: Arc<Mutex<PackageRuntimeState>>,
    events: SessionEvents,
    worker: VoiceWorkerManager,
    op_id: String,
    prev_installed: bool,
    armed: bool,
}

impl CheckStateGuard {
    fn defuse(mut self) {
        self.armed = false;
    }
}

impl Drop for CheckStateGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut st = self.pkg.lock().expect("voice pkg lock");
        if st.active_op_id.as_deref() != Some(self.op_id.as_str()) {
            return;
        }
        st.active_cancel = None;
        st.active_op_id = None;
        st.status.operation_id = None;
        st.status.state = if self.prev_installed {
            VoicePackageState::Ready
        } else {
            VoicePackageState::Uninstalled
        };
        st.status.message = if self.prev_installed {
            "离线语音包已就绪".to_owned()
        } else {
            "未安装离线语音包".to_owned()
        };
        st.status.worker_running = self.worker.is_running();
        let snapshot = &st.status;
        self.events.publish(
            "state",
            &json!({
                "type": "voice_changed",
                "package": snapshot,
            }),
        );
    }
}

pub struct VoiceService {
    host: KitHost,
    voice_dir: PathBuf,
    voice_current_dir: PathBuf,
    staging_dir: PathBuf,
    manifest_url: Option<String>,
    release_key: Option<ReleaseKey>,
    fetcher: Arc<dyn Fetcher>,
    pub settings: VoiceSettingsStore,
    worker: VoiceWorkerManager,
    events: SessionEvents,
    pkg: Arc<Mutex<PackageRuntimeState>>,
    op_lock: Arc<AsyncMutex<()>>,
    /// Read-write gate serializing package directory mutations (install swap / remove) against
    /// worker cold-start and active transcriptions.
    package_rw: Arc<AsyncRwLock<()>>,
    /// Bounds concurrent transcription requests in flight to cap buffered audio memory.
    transcribe_sem: Arc<Semaphore>,
    active_install: Arc<AsyncMutex<Option<JoinHandle<()>>>>,
    shutting_down: Arc<AtomicBool>,
    polish_executor: Arc<dyn PolishChunkExecutor>,
    speculative: SpeculativePolishCache,
    polish_scope: Mutex<CancellationToken>,
    invalid_auth: Arc<Mutex<BTreeSet<String>>>,
}

impl VoiceService {
    pub fn new(
        host: KitHost,
        config_dir: PathBuf,
        voice_dir: PathBuf,
        staging_dir: PathBuf,
        events: SessionEvents,
    ) -> Self {
        let manifest_url = compiled_voice_manifest_url().ok().map(|u| u.to_string());
        let release_key = ReleaseKey::compiled().ok();
        let kit_layout = host.kit().layout().clone();
        let fetcher: Arc<dyn Fetcher> =
            Arc::new(NativeFetcher::with_policy_provider(Arc::new(move || {
                cst_kit::tools::ssrf::NetworkPolicy {
                    allow_tun: cst_kit::update::service::resolve_update_allow_tun(&kit_layout)
                        .unwrap_or(false),
                }
            })));
        Self::with_components(
            host,
            config_dir,
            voice_dir,
            staging_dir,
            manifest_url,
            release_key,
            fetcher,
            None,
            events,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_components(
        host: KitHost,
        config_dir: PathBuf,
        voice_dir: PathBuf,
        staging_dir: PathBuf,
        manifest_url: Option<String>,
        release_key: Option<ReleaseKey>,
        fetcher: Arc<dyn Fetcher>,
        test_worker: Option<WorkerLaunchSpec>,
        events: SessionEvents,
    ) -> Self {
        let voice_current_dir = voice_dir.join("current");
        cleanup_voice_temp_dirs(&voice_dir);
        let initial_status = probe_initial_package_status(release_key.as_ref(), &voice_current_dir);

        let pkg = Arc::new(Mutex::new(PackageRuntimeState {
            status: initial_status,
            latest_release: None,
            active_cancel: None,
            active_op_id: None,
        }));

        let pkg_for_cb = Arc::clone(&pkg);
        let events_for_cb = events.clone();
        let mut worker = VoiceWorkerManager::new(voice_current_dir.clone(), release_key.clone());
        let worker_probe = worker.clone();
        worker = worker.with_state_listener(Arc::new(move || {
            let st = pkg_for_cb.lock().expect("voice pkg lock");
            let mut snapshot = st.status.clone();
            snapshot.worker_running = worker_probe.is_running();
            events_for_cb.publish(
                "state",
                &json!({
                    "type": "voice_changed",
                    "package": snapshot,
                }),
            );
        }));
        if let Some(spec) = test_worker {
            worker = worker.with_test_override(spec);
        }

        let polish_executor = new_runtime_executor(host.clone());
        Self {
            host,
            voice_dir,
            voice_current_dir,
            staging_dir,
            manifest_url,
            release_key,
            fetcher,
            settings: VoiceSettingsStore::new(config_dir),
            worker,
            events,
            pkg,
            op_lock: Arc::new(AsyncMutex::new(())),
            package_rw: Arc::new(AsyncRwLock::new(())),
            transcribe_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_TRANSCRIBE)),
            active_install: Arc::new(AsyncMutex::new(None)),
            shutting_down: Arc::new(AtomicBool::new(false)),
            polish_executor,
            speculative: SpeculativePolishCache::new(),
            polish_scope: Mutex::default(),
            invalid_auth: Arc::new(Mutex::new(BTreeSet::new())),
        }
    }

    pub fn with_invalid_auth(mut self, invalid_auth: Arc<Mutex<BTreeSet<String>>>) -> Self {
        self.invalid_auth = invalid_auth;
        self
    }

    pub fn with_polish_executor(mut self, executor: Arc<dyn PolishChunkExecutor>) -> Self {
        self.polish_executor = executor;
        self
    }

    async fn unavailable_polish_providers(&self) -> BTreeSet<String> {
        let invalid = self.invalid_auth.lock().expect("invalid_auth lock").clone();
        collect_unavailable_polish_providers(&self.host, &invalid).await
    }

    fn mark_provider_auth_invalid(&self, provider_id: &str) {
        let inserted = self
            .invalid_auth
            .lock()
            .expect("invalid_auth lock")
            .insert(provider_id.to_owned());
        if inserted {
            self.events.publish(
                "state",
                &json!({
                    "type": "auth_changed",
                    "providerId": provider_id,
                }),
            );
        }
    }

    fn clear_provider_auth_invalid(&self, provider_id: &str) {
        let removed = self
            .invalid_auth
            .lock()
            .expect("invalid_auth lock")
            .remove(provider_id);
        if removed {
            self.events.publish(
                "state",
                &json!({
                    "type": "auth_changed",
                    "providerId": provider_id,
                }),
            );
        }
    }

    fn provider_display_name(&self, provider_id: &str) -> String {
        self.host
            .auth()
            .runtime()
            .models()
            .get_provider(provider_id)
            .map(|p| p.name().to_owned())
            .unwrap_or_else(|| provider_id.to_owned())
    }

    pub async fn list_polish_models(
        &self,
    ) -> (Vec<VoicePolishModelOption>, Option<VoicePolishModelOption>) {
        let unavailable = self.unavailable_polish_providers().await;
        list_available_polish_models(&self.host, &unavailable)
    }

    async fn resolve_active_polish_model(
        &self,
        settings: &crate::voice::settings::VoiceSettings,
    ) -> Option<pi_ai::Model> {
        if !settings.ai_polish {
            return None;
        }
        let unavailable = self.unavailable_polish_providers().await;
        let available = self.host.auth().runtime().get_available_models();
        resolve_polish_model(&settings.polish_model, &available, &unavailable)
    }

    pub fn package_status(&self) -> VoicePackageStatus {
        let mut status = self.pkg.lock().expect("voice pkg lock").status.clone();
        status.worker_running = self.worker.is_running();
        status
    }

    fn emit_status(&self, status: &VoicePackageStatus) {
        self.events.publish(
            "state",
            &json!({
                "type": "voice_changed",
                "package": status,
            }),
        );
    }

    fn update_status<F>(&self, mutate: F) -> VoicePackageStatus
    where
        F: FnOnce(&mut PackageRuntimeState),
    {
        // Serialize mutation and publication, including worker exits and check rollback.
        let mut st = self.pkg.lock().expect("voice pkg lock");
        mutate(&mut st);
        st.status.worker_running = self.worker.is_running();
        self.emit_status(&st.status);
        st.status.clone()
    }

    fn ensure_same_origin(manifest_url: &str, archive_url: &str) -> Result<(), UpdateError> {
        let src = cst_kit::update::network::release_url(manifest_url)
            .map_err(|_| UpdateError::DisallowedAddress)?;
        let dst = cst_kit::update::network::release_url(archive_url)
            .map_err(|_| UpdateError::DisallowedAddress)?;
        if src.origin() != dst.origin() {
            return Err(UpdateError::PortalOrCrossOriginRedirect { status: None });
        }
        Ok(())
    }

    async fn fetch_verified_manifest(
        &self,
        cancel: CancellationToken,
    ) -> Result<VerifiedVoiceRelease, UpdateError> {
        let manifest_url = self
            .manifest_url
            .as_deref()
            .ok_or(UpdateError::ChannelEmpty)?;
        let key = self
            .release_key
            .as_ref()
            .ok_or(UpdateError::VerificationFailed {
                stage: "missing_key",
            })?;

        let fetch_work = async {
            let mut stream = self
                .fetcher
                .fetch(
                    manifest_url.to_owned(),
                    MAX_MANIFEST_BYTES as u64,
                    cancel.clone(),
                )
                .await?;
            let mut body = Vec::new();
            loop {
                let next_chunk = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(UpdateError::Cancelled),
                    res = tokio::time::timeout(MANIFEST_CHUNK_TIMEOUT, stream.body.next()) => {
                        res.map_err(|_| UpdateError::Timeout {
                            phase: "manifest_chunk",
                            received_bytes: body.len() as u64,
                        })?
                    }
                };
                let Some(chunk) = next_chunk else {
                    break;
                };
                let chunk = chunk.map_err(|_| UpdateError::OfflineOrDns)?;
                if body.len().saturating_add(chunk.len()) > MAX_MANIFEST_BYTES {
                    return Err(UpdateError::VerificationFailed {
                        stage: "manifest_size",
                    });
                }
                body.extend_from_slice(&chunk);
            }

            let verified = verify_voice_manifest(key, &body).map_err(|_| {
                if looks_like_html_body(&body) {
                    UpdateError::PortalOrCrossOriginRedirect { status: Some(200) }
                } else {
                    UpdateError::VerificationFailed {
                        stage: "manifest_verify",
                    }
                }
            })?;
            Self::ensure_same_origin(manifest_url, &verified.info().archive.url)?;
            Ok(verified)
        };

        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(UpdateError::Cancelled),
            res = tokio::time::timeout(MANIFEST_FETCH_TOTAL_TIMEOUT, fetch_work) => {
                res.map_err(|_| UpdateError::Timeout {
                    phase: "manifest_total",
                    received_bytes: 0,
                })?
            }
        }
    }

    pub async fn check_package(&self) -> Result<VoicePackageStatus, VoiceControlError> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(VoiceControlError::Busy(
                "服务正在关闭，无法检查语音包。".into(),
            ));
        }
        let _serial = self
            .op_lock
            .try_lock()
            .map_err(|_| VoiceControlError::Busy("语音包正在检查或下载中，请稍候。".into()))?;

        let (prev_installed, prev_ver) = {
            let st = self.pkg.lock().expect("voice pkg lock");
            (st.status.installed, st.status.installed_version.clone())
        };

        let op_id = Uuid::new_v4().to_string();
        let cancel = CancellationToken::new();
        self.update_status(|st| {
            st.active_cancel = Some(cancel.clone());
            st.active_op_id = Some(op_id.clone());
            st.status.operation_id = Some(op_id.clone());
            st.status.state = VoicePackageState::Checking;
            st.status.error_kind = None;
            st.status.message = "正在检查语音包版本…".to_owned();
        });

        let guard = CheckStateGuard {
            pkg: Arc::clone(&self.pkg),
            events: self.events.clone(),
            worker: self.worker.clone(),
            op_id: op_id.clone(),
            prev_installed,
            armed: true,
        };

        let res = self.fetch_verified_manifest(cancel).await;
        guard.defuse();

        match res {
            Ok(release) => {
                let newer = match prev_ver.as_deref() {
                    Some(v) => release.is_newer_than(v).unwrap_or(false),
                    None => true,
                };
                let status = self.update_status(|st| {
                    st.active_cancel = None;
                    st.active_op_id = None;
                    st.status.operation_id = None;
                    st.status.available_version = Some(release.info().version.clone());
                    st.status.model_name = Some(release.info().model_name.clone());
                    st.status.archive_bytes = Some(release.info().archive.size);
                    st.status.update_available = prev_installed && newer;
                    st.status.error_kind = None;
                    st.status.state = if prev_installed {
                        VoicePackageState::Ready
                    } else {
                        VoicePackageState::Uninstalled
                    };
                    st.status.message = if prev_installed {
                        if newer {
                            format!("发现新版离线语音包 v{}", release.info().version)
                        } else {
                            "离线语音包已是最新版本".to_owned()
                        }
                    } else {
                        format!(
                            "可下载离线语音包 v{}（约 {} MB）",
                            release.info().version,
                            (release.info().archive.size / (1024 * 1024)).max(1)
                        )
                    };
                    st.latest_release = Some(release);
                });
                Ok(status)
            }
            Err(err) => {
                let ui_msg = voice_update_error_message(&err, false);
                let status = self.update_status(|st| {
                    st.active_cancel = None;
                    st.active_op_id = None;
                    st.status.operation_id = None;
                    st.status.state = if prev_installed {
                        VoicePackageState::Ready
                    } else {
                        VoicePackageState::Error
                    };
                    st.status.error_kind = Some(err.log_summary());
                    st.status.message = ui_msg.clone();
                });
                if prev_installed {
                    Ok(status)
                } else {
                    Err(VoiceControlError::Failed(ui_msg))
                }
            }
        }
    }

    /// Atomically acquires `op_lock` and an `ActivityLease` BEFORE mutating status, then runs
    /// download, Ed25519/SHA-256 verification, downgrade protection, and atomic activation in the
    /// background while streaming progress via `voice_changed` SSE events.
    pub async fn start_install(self: &Arc<Self>) -> Result<VoicePackageStatus, VoiceControlError> {
        let mut active = self.active_install.lock().await;
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(VoiceControlError::Busy(
                "服务正在关闭，无法安装语音包。".into(),
            ));
        }
        let op_guard = self.op_lock.clone().try_lock_owned().map_err(|_| {
            VoiceControlError::Busy("语音包正在检查、下载或移除中，请稍候。".into())
        })?;

        let activity_lease = self
            .host
            .kit()
            .activity_gate()
            .enter()
            .map_err(VoiceControlError::Busy)?;

        let op_id = Uuid::new_v4().to_string();
        let cancel = CancellationToken::new();
        let snapshot = self.update_status(|st| {
            st.active_cancel = Some(cancel.clone());
            st.active_op_id = Some(op_id.clone());
            st.status.state = VoicePackageState::Downloading;
            st.status.operation_id = Some(op_id.clone());
            st.status.downloaded_bytes = Some(0);
            st.status.error_kind = None;
            st.status.message = "正在连接 CSTOA 获取语音包清单…".to_owned();
        });

        let svc = Arc::clone(self);
        let handle = tokio::spawn(async move {
            svc.run_install_task(op_guard, activity_lease, op_id, cancel)
                .await;
        });
        *active = Some(handle);

        Ok(snapshot)
    }

    async fn run_install_task(
        &self,
        _op_guard: OwnedMutexGuard<()>,
        _activity_lease: ActivityLease,
        op_id: String,
        cancel: CancellationToken,
    ) {
        let (prev_installed, prev_ver) = {
            let st = self.pkg.lock().expect("voice pkg lock");
            (st.status.installed, st.status.installed_version.clone())
        };

        let release = match self.fetch_verified_manifest(cancel.clone()).await {
            Ok(r) => r,
            Err(err) => {
                self.finish_install_error(&op_id, prev_installed, &err, true);
                return;
            }
        };

        // Prevent silent downgrade from a newer installed version to an older signed manifest.
        if prev_installed
            && let Some(ref cur_ver_str) = prev_ver
            && let (Ok(cur_v), Ok(new_v)) = (
                parse_semver(cur_ver_str),
                parse_semver(&release.info().version),
            )
            && new_v < cur_v
        {
            self.finish_install_error(
                &op_id,
                prev_installed,
                &UpdateError::VerificationFailed {
                    stage: "downgrade_blocked",
                },
                true,
            );
            return;
        }

        let total_size = release.info().archive.size;
        if total_size == 0 || total_size > MAX_VOICE_ARCHIVE_BYTES {
            self.finish_install_error(
                &op_id,
                prev_installed,
                &UpdateError::VerificationFailed {
                    stage: "archive_size",
                },
                true,
            );
            return;
        }

        self.update_status(|st| {
            if st.active_op_id.as_deref() != Some(op_id.as_str()) {
                return;
            }
            st.status.available_version = Some(release.info().version.clone());
            st.status.model_name = Some(release.info().model_name.clone());
            st.status.archive_bytes = Some(total_size);
            st.status.downloaded_bytes = Some(0);
            st.status.message = "正在下载离线语音包…".to_owned();
            st.latest_release = Some(release.clone());
        });

        let stage_dir = self.staging_dir.join(format!("op-{op_id}"));
        let partial_zip = stage_dir.join("voice.zip.partial");
        let unpacked_dir = stage_dir.join("unpacked");
        let download_res = self
            .download_archive_with_progress(
                &op_id,
                &release,
                &stage_dir,
                &partial_zip,
                cancel.clone(),
            )
            .await;

        if let Err(err) = download_res {
            let _ = fs::remove_dir_all(&stage_dir);
            self.finish_install_error(&op_id, prev_installed, &err, true);
            return;
        }

        self.update_status(|st| {
            if st.active_op_id.as_deref() != Some(op_id.as_str()) {
                return;
            }
            st.status.state = VoicePackageState::Verifying;
            st.status.downloaded_bytes = Some(total_size);
            st.status.message = "正在校验签名与文件完整性…".to_owned();
        });

        let zip_for_extract = partial_zip.clone();
        let unpacked_for_extract = unpacked_dir.clone();
        let rel_for_extract = release.clone();
        let cancel_for_extract = cancel.clone();
        let extract_res = tokio::task::spawn_blocking(move || {
            extract_and_verify_voice_archive(
                &zip_for_extract,
                &unpacked_for_extract,
                &rel_for_extract,
                &cancel_for_extract,
            )
        })
        .await;

        let unpacked_bytes = match extract_res {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(_)) if cancel.is_cancelled() => {
                let _ = fs::remove_dir_all(&stage_dir);
                self.finish_install_error(&op_id, prev_installed, &UpdateError::Cancelled, true);
                return;
            }
            _ => {
                let _ = fs::remove_dir_all(&stage_dir);
                self.finish_install_error(
                    &op_id,
                    prev_installed,
                    &UpdateError::VerificationFailed {
                        stage: "tree_verify",
                    },
                    true,
                );
                return;
            }
        };

        // Acquire write lock over `data/voice/current/` so no concurrent transcribe can spawn or
        // read while we stop the worker and swap the directory.
        let _pkg_write = self.package_rw.write().await;

        if cancel.is_cancelled() || self.shutting_down.load(Ordering::Acquire) {
            let _ = fs::remove_dir_all(&stage_dir);
            self.finish_install_error(&op_id, prev_installed, &UpdateError::Cancelled, true);
            return;
        }

        self.worker.stop().await;

        // Removing the token and admitting the swap are one transition.
        let commit = {
            let mut st = self.pkg.lock().expect("voice pkg lock");
            if cancel.is_cancelled() || self.shutting_down.load(Ordering::Acquire) {
                false
            } else {
                st.active_cancel.take().is_some()
            }
        };
        if !commit {
            let _ = fs::remove_dir_all(&stage_dir);
            self.finish_install_error(&op_id, prev_installed, &UpdateError::Cancelled, true);
            return;
        }

        let voice_dir = self.voice_dir.clone();
        let current_dir = self.voice_current_dir.clone();
        let unpacked_for_swap = unpacked_dir.clone();
        let swap_res = tokio::task::spawn_blocking(move || {
            swap_installed_voice_dir(&voice_dir, &current_dir, &unpacked_for_swap)
        })
        .await;
        let _ = fs::remove_dir_all(&stage_dir);

        match swap_res {
            Ok(Ok(())) => {
                self.worker.bump_package_generation();
                self.update_status(|st| {
                    st.active_cancel = None;
                    st.active_op_id = None;
                    st.status.state = VoicePackageState::Ready;
                    st.status.installed = true;
                    st.status.installed_version = Some(release.info().version.clone());
                    st.status.available_version = Some(release.info().version.clone());
                    st.status.update_available = false;
                    st.status.model_name = Some(release.info().model_name.clone());
                    st.status.installed_bytes = Some(unpacked_bytes);
                    st.status.archive_bytes = Some(total_size);
                    st.status.downloaded_bytes = Some(total_size);
                    st.status.operation_id = None;
                    st.status.error_kind = None;
                    st.status.message = "离线语音包已就绪".to_owned();
                });
                let worker = self.worker.clone();
                let settings = self.settings.clone();
                let package_rw = Arc::clone(&self.package_rw);
                let shutting_down = Arc::clone(&self.shutting_down);
                tokio::spawn(async move {
                    if shutting_down.load(Ordering::Acquire) {
                        return;
                    }
                    if !settings.read().await.is_ok_and(|cfg| cfg.enabled) {
                        return;
                    }
                    let _pkg_read = package_rw.read().await;
                    let _ = worker.warm_up().await;
                });
            }
            Ok(Err(swap_err)) => {
                self.worker.bump_package_generation();
                // Re-probe real disk state so failed rollback is never misreported as Ready.
                let disk_status = probe_initial_package_status(
                    self.release_key.as_ref(),
                    &self.voice_current_dir,
                );
                self.update_status(|st| {
                    st.active_cancel = None;
                    st.active_op_id = None;
                    st.status = disk_status;
                    st.status.error_kind = Some("swap_failed".to_owned());
                    st.status.message = swap_err;
                });
            }
            Err(_) => {
                self.worker.bump_package_generation();
                let disk_status = probe_initial_package_status(
                    self.release_key.as_ref(),
                    &self.voice_current_dir,
                );
                self.update_status(|st| {
                    st.active_cancel = None;
                    st.active_op_id = None;
                    st.status = disk_status;
                    st.status.error_kind = Some("swap_panicked".to_owned());
                    st.status.message = "激活新版离线语音包时发生内部异常。".to_owned();
                });
            }
        }
    }

    async fn download_archive_with_progress(
        &self,
        op_id: &str,
        release: &VerifiedVoiceRelease,
        stage_dir: &Path,
        partial_zip: &Path,
        cancel: CancellationToken,
    ) -> Result<(), UpdateError> {
        fs::create_dir_all(stage_dir).map_err(|_| UpdateError::Other)?;
        let std_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(partial_zip)
            .map_err(|_| UpdateError::Other)?;
        let mut file = tokio::fs::File::from_std(std_file);
        let expected_size = release.info().archive.size;
        let mut received = 0u64;
        let mut last_emit_bytes = 0u64;
        let mut last_emit_at = Instant::now();
        let mut hasher = Sha256::new();

        let download = async {
            let mut stream = self
                .fetcher
                .fetch(
                    release.info().archive.url.clone(),
                    expected_size,
                    cancel.clone(),
                )
                .await?;
            loop {
                if cancel.is_cancelled() {
                    return Err(UpdateError::Cancelled);
                }
                let next = tokio::time::timeout(Duration::from_secs(30), stream.body.next())
                    .await
                    .map_err(|_| UpdateError::Timeout {
                        phase: "download_chunk",
                        received_bytes: received,
                    })?;
                let Some(chunk) = next else {
                    break;
                };
                let chunk = chunk.map_err(|_| UpdateError::OfflineOrDns)?;
                if received == 0 && looks_like_html_body(&chunk) {
                    return Err(UpdateError::PortalOrCrossOriginRedirect { status: Some(200) });
                }
                received = received
                    .checked_add(chunk.len() as u64)
                    .filter(|n| *n <= expected_size)
                    .ok_or(UpdateError::VerificationFailed {
                        stage: "archive_size",
                    })?;
                file.write_all(&chunk).await.map_err(|e| {
                    if e.kind() == std::io::ErrorKind::StorageFull
                        || matches!(e.raw_os_error(), Some(39 | 112))
                    {
                        UpdateError::InsufficientDiskSpace
                    } else {
                        UpdateError::Other
                    }
                })?;
                hasher.update(&chunk);
                let now = Instant::now();
                if received >= expected_size
                    || received.saturating_sub(last_emit_bytes) >= 256 * 1024
                    || now.duration_since(last_emit_at) >= Duration::from_millis(200)
                {
                    last_emit_bytes = received;
                    last_emit_at = now;
                    self.update_status(|st| {
                        if st.active_op_id.as_deref() == Some(op_id)
                            && st.status.state == VoicePackageState::Downloading
                        {
                            st.status.downloaded_bytes = Some(received);
                        }
                    });
                }
            }
            file.sync_all().await.map_err(|_| UpdateError::Other)?;
            if received != expected_size
                || format!("{:x}", hasher.finalize()) != release.info().archive.sha256
            {
                return Err(UpdateError::VerificationFailed {
                    stage: "archive_hash",
                });
            }
            Ok(())
        };

        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(UpdateError::Cancelled),
            res = tokio::time::timeout(Duration::from_secs(600), download) => res.map_err(|_| {
                UpdateError::Timeout {
                    phase: "download_total",
                    received_bytes: received,
                }
            })?,
        }
    }

    fn finish_install_error(
        &self,
        op_id: &str,
        prev_installed: bool,
        err: &UpdateError,
        is_download: bool,
    ) {
        let msg = voice_update_error_message(err, is_download);
        let cancelled = matches!(err, UpdateError::Cancelled);
        self.update_status(|st| {
            if st.active_op_id.as_deref() != Some(op_id) {
                return;
            }
            st.active_cancel = None;
            st.active_op_id = None;
            st.status.operation_id = None;
            st.status.downloaded_bytes = None;
            if prev_installed {
                st.status.state = VoicePackageState::Ready;
                st.status.error_kind = (!cancelled).then(|| err.log_summary());
                st.status.message = if cancelled {
                    "已取消更新，当前离线语音包不受影响".to_owned()
                } else {
                    msg.clone()
                };
            } else {
                st.status.state = if cancelled {
                    VoicePackageState::Uninstalled
                } else {
                    VoicePackageState::Error
                };
                st.status.error_kind = (!cancelled).then(|| err.log_summary());
                st.status.message = if cancelled {
                    "已取消下载".to_owned()
                } else {
                    msg.clone()
                };
            }
        });
    }

    pub fn cancel_install(&self) -> VoicePackageStatus {
        let mut st = self.pkg.lock().expect("voice pkg lock");
        st.status.worker_running = self.worker.is_running();
        if let Some(tok) = &st.active_cancel {
            tok.cancel();
            st.status.message = "正在取消…".to_owned();
            self.emit_status(&st.status);
        }
        st.status.clone()
    }

    pub async fn remove_package(&self) -> Result<VoicePackageStatus, VoiceControlError> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(VoiceControlError::Busy(
                "服务正在关闭，无法移除语音包。".into(),
            ));
        }
        let _serial = self.op_lock.try_lock().map_err(|_| {
            VoiceControlError::Busy("语音包正在下载或校验中，请先取消后再移除。".into())
        })?;
        let _pkg_write = self.package_rw.write().await;

        self.worker.stop().await;
        let current_dir = self.voice_current_dir.clone();
        let remove_res = tokio::task::spawn_blocking(move || {
            if current_dir.try_exists()? {
                fs::remove_dir_all(&current_dir)?;
            }
            Ok::<(), std::io::Error>(())
        })
        .await;
        self.worker.bump_package_generation();
        if !matches!(remove_res, Ok(Ok(()))) {
            let key = self.release_key.clone();
            let dir = self.voice_current_dir.clone();
            let disk = tokio::task::spawn_blocking(move || {
                probe_initial_package_status(key.as_ref(), &dir)
            })
            .await
            .unwrap_or_default();
            self.update_status(|st| st.status = disk);
            return Err(VoiceControlError::Failed(
                "移除离线语音包失败，请重试。".into(),
            ));
        }
        let status = self.update_status(|st| {
            st.status.state = VoicePackageState::Uninstalled;
            st.status.installed = false;
            st.status.installed_version = None;
            st.status.update_available = false;
            st.status.installed_bytes = None;
            st.status.downloaded_bytes = None;
            st.status.operation_id = None;
            st.status.error_kind = None;
            st.status.message = "未安装离线语音包".to_owned();
        });
        Ok(status)
    }

    /// Spawns a non-blocking startup warmup when the offline voice pack is already installed and enabled.
    pub fn spawn_background_warmup(self: &Arc<Self>) {
        if self.shutting_down.load(Ordering::Acquire)
            || (!self.package_status().installed && !self.worker.has_test_override())
        {
            return;
        }
        let this = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let _ = this.warm_up().await;
        });
    }

    fn admit_inference(&self) -> Result<tokio::sync::SemaphorePermit<'_>, VoiceControlError> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(VoiceControlError::Busy("服务正在关闭。".into()));
        }
        self.transcribe_sem
            .try_acquire()
            .map_err(|_| VoiceControlError::Busy("语音转写请求过多，请稍候再试。".into()))
    }

    pub async fn warm_up(&self) -> Result<bool, VoiceControlError> {
        let _slot = self.admit_inference()?;
        let settings = self
            .settings
            .read()
            .await
            .map_err(|e| VoiceControlError::Failed(e.message().to_owned()))?;
        if !settings.enabled {
            return Err(VoiceControlError::Disabled(
                "语音输入已在设置中关闭，请先开启后再试。".into(),
            ));
        }
        let _pkg_read = self.package_rw.read().await;
        if !self.package_status().installed && !self.worker.has_test_override() {
            return Err(VoiceControlError::NotInstalled(
                "未安装离线语音包，请前往「设置 · 语音输入」下载安装。".into(),
            ));
        }
        self.worker
            .warm_up()
            .await
            .map_err(VoiceControlError::Failed)
    }

    pub async fn stream_start(&self) -> Result<VoiceStreamStartResponse, VoiceControlError> {
        let _slot = self.admit_inference()?;
        let settings = self
            .settings
            .read()
            .await
            .map_err(|e| VoiceControlError::Failed(e.message().to_owned()))?;
        if !settings.enabled {
            return Err(VoiceControlError::Disabled(
                "语音输入已在设置中关闭，请先开启后再试。".into(),
            ));
        }
        let _pkg_read = self.package_rw.read().await;
        if !self.package_status().installed && !self.worker.has_test_override() {
            return Err(VoiceControlError::NotInstalled(
                "未安装离线语音包，请前往「设置 · 语音输入」下载安装。".into(),
            ));
        }
        let (stream_id, streaming) = self
            .worker
            .stream_start()
            .await
            .map_err(VoiceControlError::from)?;
        Ok(VoiceStreamStartResponse {
            stream_id,
            streaming,
        })
    }

    pub(crate) fn invalidate_polish(&self) {
        let mut scope = self.polish_scope.lock().expect("voice polish scope");
        scope.cancel();
        self.speculative.cancel_stream(None, false);
        *scope = CancellationToken::new();
    }

    pub async fn stream_chunk(
        &self,
        stream_id: &str,
        pcm16_base64: &str,
        sample_rate: u32,
    ) -> Result<VoiceStreamChunkResponse, VoiceControlError> {
        let revision = self.speculative.revision();
        let _slot = self.admit_inference()?;
        let settings = self
            .settings
            .read()
            .await
            .map_err(|e| VoiceControlError::Failed(e.message().to_owned()))?;
        if !settings.enabled {
            self.worker.stream_cancel(Some(stream_id)).await;
            self.speculative.cancel_stream(Some(stream_id), false);
            return Err(VoiceControlError::Disabled(
                "语音输入已在设置中关闭，请先开启后再试。".into(),
            ));
        }
        let _pkg_read = self.package_rw.read().await;
        let out = self
            .worker
            .stream_chunk(stream_id, pcm16_base64, sample_rate)
            .await
            .map_err(VoiceControlError::from)?;
        if settings.ai_polish && !out.text.trim().is_empty() {
            let model = self.resolve_active_polish_model(&settings).await;
            self.speculative.observe_chunk(
                revision,
                stream_id,
                pcm16_base64,
                sample_rate,
                &out.text,
                model,
                Arc::clone(&self.polish_executor),
                Some(self.host.collection_hub().clone()),
            );
        }
        Ok(VoiceStreamChunkResponse {
            text: out.text,
            raw_text: out.raw_text,
            is_final: false,
        })
    }

    pub async fn stream_finish(
        &self,
        stream_id: &str,
        tail_pcm16_base64: Option<&str>,
        sample_rate: u32,
    ) -> Result<TranscribeResponse, VoiceControlError> {
        let _slot = self.admit_inference()?;
        let settings = self
            .settings
            .read()
            .await
            .map_err(|e| VoiceControlError::Failed(e.message().to_owned()))?;
        if !settings.enabled {
            self.worker.stream_cancel(Some(stream_id)).await;
            self.speculative.cancel_stream(Some(stream_id), false);
            return Err(VoiceControlError::Disabled(
                "语音输入已在设置中关闭，请先开启后再试。".into(),
            ));
        }
        let _pkg_read = self.package_rw.read().await;
        let worker_out = self
            .worker
            .stream_finish(stream_id, tail_pcm16_base64, sample_rate)
            .await
            .map_err(VoiceControlError::from)?;
        if !worker_out.speech_detected || worker_out.text.trim().is_empty() {
            self.speculative.cancel_stream(Some(stream_id), false);
            return Ok(TranscribeResponse {
                text: String::new(),
                raw_text: worker_out.raw_text,
                speech_detected: false,
                duration_ms: worker_out.duration_ms,
                decode_ms: worker_out.decode_ms,
                segments: Vec::new(),
                speculative_polished: None,
            });
        }
        let speculative_polished = if settings.ai_polish {
            let hit = self
                .speculative
                .try_take_instant_hit(stream_id, &worker_out.text);
            if let Some(ref polished) = hit {
                emit_polish_log(
                    Some(self.host.collection_hub().as_ref()),
                    "voice.polish_finished",
                    cst_collect::SeverityLevel::Info,
                    "语音停顿投机整理命中，0ms 直出终稿",
                    0,
                    None,
                    None,
                    None,
                    None,
                    true,
                    worker_out.text.chars().count(),
                    Some(polished.chars().count()),
                    1,
                );
            } else {
                self.speculative
                    .cancel_stale_in_flight(stream_id, &worker_out.text);
            }
            hit
        } else {
            self.speculative.cancel_stream(Some(stream_id), false);
            None
        };
        Ok(TranscribeResponse {
            text: worker_out.text,
            raw_text: worker_out.raw_text,
            speech_detected: true,
            duration_ms: worker_out.duration_ms,
            decode_ms: worker_out.decode_ms,
            segments: worker_out.segments,
            speculative_polished,
        })
    }

    pub async fn stream_cancel(&self, stream_id: Option<&str>) {
        // Keep completed speculative entries briefly when cancelling a specific stream so `■` cutoff
        // preserving already-recognized text can still reuse an exact speculative hit.
        if stream_id.is_none() {
            self.invalidate_polish();
        } else {
            self.speculative.cancel_stream(stream_id, true);
        }
        self.worker.stream_cancel(stream_id).await;
    }

    /// Independent, cancellable cloud AI text polish bound to a strict 4-second wall-clock budget.
    pub async fn polish_text(
        &self,
        raw_text: &str,
        segments: &[String],
        stream_id: Option<&str>,
        context_prefix: Option<&str>,
        op_id: Option<u64>,
        cancel: CancellationToken,
    ) -> VoicePolishResponse {
        let started = Instant::now();
        let scope = self
            .polish_scope
            .lock()
            .expect("voice polish scope")
            .child_token();
        let _guard = scope.clone().drop_guard();
        let reason = tokio::select! {
            biased;
            _ = cancel.cancelled() => "cancelled",
            _ = scope.cancelled() => "disabled",
            _ = tokio::time::sleep(POLISH_HARD_TIMEOUT) => "timeout_4s",
            response = self.polish_text_inner(raw_text, segments, stream_id, context_prefix, op_id, scope.clone()) => {
                if scope.is_cancelled() {
                    "disabled"
                } else {
                    return response;
                }
            }
        };
        VoicePolishResponse {
            polished: false,
            text: raw_text.trim().to_owned(),
            polish_ms: started.elapsed().as_millis() as u64,
            provider: None,
            model_id: None,
            speculative_hit: false,
            fallback_reason: Some(reason.to_owned()),
        }
    }

    async fn polish_text_inner(
        &self,
        raw_text: &str,
        segments: &[String],
        stream_id: Option<&str>,
        context_prefix: Option<&str>,
        op_id: Option<u64>,
        cancel: CancellationToken,
    ) -> VoicePolishResponse {
        let started = Instant::now();
        let deadline = started + POLISH_HARD_TIMEOUT;
        let trimmed = raw_text.trim();
        let settings = match self.settings.read().await {
            Ok(s) => s,
            Err(_) => {
                return VoicePolishResponse {
                    polished: false,
                    text: trimmed.to_owned(),
                    polish_ms: started.elapsed().as_millis() as u64,
                    provider: None,
                    model_id: None,
                    speculative_hit: false,
                    fallback_reason: Some("settings_unavailable".to_owned()),
                };
            }
        };
        if !settings.enabled || !settings.ai_polish {
            return VoicePolishResponse {
                polished: false,
                text: trimmed.to_owned(),
                polish_ms: started.elapsed().as_millis() as u64,
                provider: None,
                model_id: None,
                speculative_hit: false,
                fallback_reason: Some("disabled".to_owned()),
            };
        }
        if let Some(sid) = stream_id
            && let Some(hit) = self
                .speculative
                .try_reuse_for_polish(sid, trimmed, deadline, cancel.clone())
                .await
        {
            let elapsed = started.elapsed().as_millis() as u64;
            emit_polish_log(
                Some(self.host.collection_hub().as_ref()),
                "voice.polish_finished",
                cst_collect::SeverityLevel::Info,
                "语音云端整理复用停顿投机结果",
                elapsed,
                op_id,
                None,
                None,
                None,
                true,
                trimmed.chars().count(),
                Some(hit.chars().count()),
                1,
            );
            return VoicePolishResponse {
                polished: true,
                text: hit,
                polish_ms: elapsed,
                provider: None,
                model_id: None,
                speculative_hit: true,
                fallback_reason: None,
            };
        }
        if cancel.is_cancelled() || Instant::now() >= deadline {
            let elapsed = started.elapsed().as_millis() as u64;
            let reason = if cancel.is_cancelled() {
                "cancelled"
            } else {
                "timeout_4s"
            };
            return VoicePolishResponse {
                polished: false,
                text: trimmed.to_owned(),
                polish_ms: elapsed,
                provider: None,
                model_id: None,
                speculative_hit: false,
                fallback_reason: Some(reason.to_owned()),
            };
        }

        let model = self.resolve_active_polish_model(&settings).await;
        let first = run_text_polish(
            self.polish_executor.as_ref(),
            Some(self.host.collection_hub().as_ref()),
            model.as_ref(),
            trimmed,
            segments,
            context_prefix,
            op_id,
            deadline,
            cancel.clone(),
        )
        .await;
        if first.fallback_reason.as_deref() == Some("auth_error")
            && let Some(failed_provider) = first.provider.as_deref()
        {
            self.mark_provider_auth_invalid(failed_provider);
            if matches!(settings.polish_model, VoicePolishModel::Auto)
                && !cancel.is_cancelled()
                && Instant::now() < deadline
            {
                let fallback_model = self.resolve_active_polish_model(&settings).await;
                if fallback_model
                    .as_ref()
                    .is_some_and(|m| m.provider != failed_provider)
                {
                    let retry = run_text_polish(
                        self.polish_executor.as_ref(),
                        Some(self.host.collection_hub().as_ref()),
                        fallback_model.as_ref(),
                        trimmed,
                        segments,
                        context_prefix,
                        op_id,
                        deadline,
                        cancel,
                    )
                    .await;
                    if retry.fallback_reason.as_deref() == Some("auth_error")
                        && let Some(provider) = retry.provider.as_deref()
                    {
                        self.mark_provider_auth_invalid(provider);
                    }
                    return retry;
                }
            }
        }
        first
    }

    /// Probes the currently configured (or requested) voice polish model under the same 4-second
    /// deadline and output guards used during live dictation.
    pub async fn test_polish_connection(
        &self,
        override_model: Option<VoicePolishModel>,
        cancel: CancellationToken,
    ) -> VoicePolishTestResponse {
        let target_pref = match override_model {
            Some(pref) => pref,
            None => match self.settings.read().await {
                Ok(s) => s.polish_model,
                Err(_) => {
                    return VoicePolishTestResponse {
                        ok: false,
                        latency_ms: 0,
                        provider: None,
                        provider_name: None,
                        model_id: None,
                        model_name: None,
                        message: "无法读取语音输入配置，请重试。".to_owned(),
                    };
                }
            },
        };

        let unavailable = self.unavailable_polish_providers().await;
        let available = self.host.auth().runtime().get_available_models();
        let resolved = resolve_polish_model(&target_pref, &available, &unavailable);
        let Some(model) = resolved else {
            return match target_pref {
                VoicePolishModel::Explicit { provider, model_id } => {
                    let pname = self.provider_display_name(&provider);
                    let msg = if unavailable.contains(&provider) {
                        format_polish_test_error(&pname, "auth_error")
                    } else {
                        "所选整理模型当前不可用，请检查「设置 · 提供商」配置。".to_owned()
                    };
                    VoicePolishTestResponse {
                        ok: false,
                        latency_ms: 0,
                        provider: Some(provider),
                        provider_name: Some(pname),
                        model_id: Some(model_id),
                        model_name: None,
                        message: msg,
                    }
                }
                VoicePolishModel::Auto => {
                    let blocked_default =
                        resolve_polish_model(&VoicePolishModel::Auto, &available, &BTreeSet::new());
                    let msg = if let Some(ref m) = blocked_default
                        && unavailable.contains(&m.provider)
                    {
                        let pname = self.provider_display_name(&m.provider);
                        format_polish_test_error(&pname, "auth_error")
                    } else {
                        "暂未配置可用的整理模型，请先在「设置 · 提供商」完成配置。".to_owned()
                    };
                    VoicePolishTestResponse {
                        ok: false,
                        latency_ms: 0,
                        provider: blocked_default.as_ref().map(|m| m.provider.clone()),
                        provider_name: blocked_default
                            .as_ref()
                            .map(|m| self.provider_display_name(&m.provider)),
                        model_id: blocked_default.as_ref().map(|m| m.id.clone()),
                        model_name: blocked_default.as_ref().map(|m| m.name.clone()),
                        message: msg,
                    }
                }
            };
        };

        let pname = self.provider_display_name(&model.provider);
        let (resp, err_reason) = run_polish_connectivity_test(
            self.polish_executor.as_ref(),
            Some(self.host.collection_hub().as_ref()),
            &model,
            &pname,
            cancel,
        )
        .await;
        if resp.ok {
            self.clear_provider_auth_invalid(&model.provider);
        } else if err_reason == Some("auth_error") {
            self.mark_provider_auth_invalid(&model.provider);
        }
        resp
    }

    pub fn record_polish_client_event(
        &self,
        event_kind: &str,
        reason: &str,
        op_id: Option<u64>,
        duration_ms: u64,
        raw_chars: usize,
    ) {
        let (event_name, level, msg) = match event_kind {
            "invalidated" => (
                "voice.polish_invalidated",
                cst_collect::SeverityLevel::Info,
                "语音云端整理在客户端判定失效并中止",
            ),
            _ => (
                "voice.polish_fallback",
                cst_collect::SeverityLevel::Warn,
                "语音云端整理在客户端超时或静默降级",
            ),
        };
        emit_polish_log(
            Some(self.host.collection_hub().as_ref()),
            event_name,
            level,
            msg,
            duration_ms,
            op_id,
            None,
            None,
            Some(reason),
            false,
            raw_chars,
            None,
            0,
        );
    }

    pub async fn transcribe(
        &self,
        pcm16_base64: Option<&str>,
        wav_base64: Option<&str>,
        sample_rate: Option<u32>,
    ) -> Result<TranscribeResponse, VoiceControlError> {
        // Leave transport headroom under the desktop client's 60s deadline.
        tokio::time::timeout(
            Duration::from_secs(55),
            self.transcribe_inner(pcm16_base64, wav_base64, sample_rate),
        )
        .await
        .map_err(|_| VoiceControlError::Failed("语音转写超时，请缩短单次录音或重试。".to_owned()))?
    }

    async fn transcribe_inner(
        &self,
        pcm16_base64: Option<&str>,
        wav_base64: Option<&str>,
        sample_rate: Option<u32>,
    ) -> Result<TranscribeResponse, VoiceControlError> {
        let _slot = self.admit_inference()?;
        let settings = self
            .settings
            .read()
            .await
            .map_err(|e| VoiceControlError::Failed(e.message().to_owned()))?;
        if !settings.enabled {
            return Err(VoiceControlError::Disabled(
                "语音输入已在设置中关闭，请先开启后再试。".into(),
            ));
        }

        // Hold package read lock across cold-start verification and worker inference so install
        // swap / remove cannot race with `data/voice/current/`.
        let _pkg_read = self.package_rw.read().await;
        if !self.package_status().installed && !self.worker.has_test_override() {
            return Err(VoiceControlError::NotInstalled(
                "未安装离线语音包，请前往「设置 · 语音输入」下载安装。".into(),
            ));
        }

        let worker_out = self
            .worker
            .transcribe(pcm16_base64, wav_base64, sample_rate)
            .await
            .map_err(VoiceControlError::from)?;
        drop(_pkg_read);

        if !worker_out.speech_detected || worker_out.text.trim().is_empty() {
            return Ok(TranscribeResponse {
                text: String::new(),
                raw_text: worker_out.raw_text,
                speech_detected: false,
                duration_ms: worker_out.duration_ms,
                decode_ms: worker_out.decode_ms,
                segments: Vec::new(),
                speculative_polished: None,
            });
        }

        Ok(TranscribeResponse {
            text: worker_out.text,
            raw_text: worker_out.raw_text,
            speech_detected: true,
            duration_ms: worker_out.duration_ms,
            decode_ms: worker_out.decode_ms,
            segments: worker_out.segments,
            speculative_polished: None,
        })
    }

    pub async fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::Release);
        self.invalidate_polish();
        self.cancel_install();
        let handle = self.active_install.lock().await.take();
        if let Some(h) = handle {
            let _ = tokio::time::timeout(Duration::from_secs(5), h).await;
        }
        self.worker.shutdown().await;
    }
}

fn cleanup_voice_temp_dirs(voice_dir: &Path) {
    let Ok(entries) = fs::read_dir(voice_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("incoming-") || name.starts_with("backup-") {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn probe_initial_package_status(
    release_key: Option<&ReleaseKey>,
    current_dir: &Path,
) -> VoicePackageStatus {
    let Some(key) = release_key else {
        return VoicePackageStatus::default();
    };
    if !current_dir.join("manifest.signed.json").is_file() {
        return VoicePackageStatus::default();
    }
    match verify_installed_voice_dir(key, current_dir) {
        Ok(verified) => VoicePackageStatus {
            state: VoicePackageState::Ready,
            installed: true,
            installed_version: Some(verified.info.version),
            available_version: None,
            update_available: false,
            model_name: Some(verified.info.model_name),
            installed_bytes: Some(verified.total_bytes),
            archive_bytes: Some(verified.info.archive.size),
            downloaded_bytes: None,
            operation_id: None,
            message: "离线语音包已就绪".to_owned(),
            error_kind: None,
            worker_running: false,
        },
        Err(_) => VoicePackageStatus {
            state: VoicePackageState::Error,
            installed: false,
            installed_version: None,
            available_version: None,
            update_available: false,
            model_name: None,
            installed_bytes: None,
            archive_bytes: None,
            downloaded_bytes: None,
            operation_id: None,
            message: "本地语音包文件校验异常，请重新下载安装".to_owned(),
            error_kind: Some("verification_failed".to_owned()),
            worker_running: false,
        },
    }
}

fn swap_installed_voice_dir(
    voice_dir: &Path,
    current_dir: &Path,
    unpacked_dir: &Path,
) -> Result<(), String> {
    fs::create_dir_all(voice_dir).map_err(|_| "无法创建语音包数据目录。")?;
    let id = Uuid::new_v4();
    let incoming_dir = voice_dir.join(format!("incoming-{id}"));
    let backup_dir = voice_dir.join(format!("backup-{id}"));

    // Move or copy unpacked staging tree into `data/voice/` so the final rename is same-volume.
    if fs::rename(unpacked_dir, &incoming_dir).is_err()
        && let Err(err) = copy_dir_recursive(unpacked_dir, &incoming_dir)
    {
        let _ = fs::remove_dir_all(&incoming_dir);
        return Err(err);
    }

    let had_current = current_dir.exists();
    if had_current && fs::rename(current_dir, &backup_dir).is_err() {
        let _ = fs::remove_dir_all(&incoming_dir);
        return Err("无法替换旧版离线语音包目录（可能有进程正在占用）。".into());
    }
    if fs::rename(&incoming_dir, current_dir).is_err() {
        let rollback_ok = if had_current {
            fs::rename(&backup_dir, current_dir).is_ok()
        } else {
            true
        };
        if rollback_ok {
            let _ = fs::remove_dir_all(&incoming_dir);
            return Err("激活新版离线语音包失败，已恢复旧版语音包。".into());
        }
        return Err("激活新版离线语音包失败且回滚旧版异常，请重新下载安装。".into());
    }
    if had_current {
        let _ = fs::remove_dir_all(&backup_dir);
    }
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|_| "创建目标目录失败。")?;
    for entry in fs::read_dir(src).map_err(|_| "读取暂存目录失败。")? {
        let entry = entry.map_err(|_| "读取暂存条目失败。")?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&from).map_err(|_| "读取文件属性失败。")?;
        if cst_os::is_reparse_or_symlink(&meta) {
            return Err("暂存目录禁止包含符号链接或重解析点。".into());
        }
        if meta.file_type().is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if meta.file_type().is_file() {
            fs::copy(&from, &to).map_err(|_| "复制语音包文件失败。")?;
        }
    }
    Ok(())
}

fn voice_update_error_message(err: &UpdateError, is_download: bool) -> String {
    match err {
        UpdateError::OfflineOrDns => "无法连接 CSTOA 语音包服务，请检查网络后重试".into(),
        UpdateError::PortalOrCrossOriginRedirect { .. } => {
            "网络可能存在认证拦截，请先完成校园网登录后重试".into()
        }
        UpdateError::ChannelEmpty => "CSTOA 暂未发布离线语音包".into(),
        UpdateError::InsufficientDiskSpace => "工具包所在磁盘空间不足，请清理后重试".into(),
        UpdateError::VerificationFailed {
            stage: "downgrade_blocked",
        } => "检测到旧版本离线语音包，已阻止降级安装".into(),
        UpdateError::VerificationFailed { .. } => "语音包安全校验未通过，已停止安装".into(),
        UpdateError::Cancelled => {
            if is_download {
                "已取消语音包下载".into()
            } else {
                "已取消检查".into()
            }
        }
        _ => err.ui_message(is_download),
    }
}
