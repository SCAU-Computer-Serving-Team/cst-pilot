pub mod settings;
pub mod worker;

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
    verify_voice_tree,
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
use crate::voice::settings::VoiceSettingsStore;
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
}

#[derive(Debug, Clone)]
pub enum VoiceControlError {
    Busy(String),
    NotInstalled(String),
    Disabled(String),
    InvalidInput(String),
    Failed(String),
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
    upload_sem: Semaphore,
    active_install: Arc<AsyncMutex<Option<JoinHandle<()>>>>,
    shutting_down: Arc<AtomicBool>,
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
        let fetcher: Arc<dyn Fetcher> = Arc::new(NativeFetcher::default());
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
        recover_interrupted_voice_swap(&voice_dir, &voice_current_dir, release_key.as_ref());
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
            upload_sem: Semaphore::new(MAX_CONCURRENT_TRANSCRIBE),
            active_install: Arc::new(AsyncMutex::new(None)),
            shutting_down: Arc::new(AtomicBool::new(false)),
        }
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

        // Keep the write lease while hashing, off the async executor.
        let key = self.release_key.clone();
        let dir = self.voice_current_dir.clone();
        let Ok(installed) = tokio::task::spawn_blocking(move || {
            key.and_then(|k| verify_installed_voice_dir(&k, &dir).ok())
        })
        .await
        else {
            let _ = fs::remove_dir_all(&stage_dir);
            self.finish_install_error(&op_id, prev_installed, &UpdateError::Other, true);
            return;
        };
        if cancel.is_cancelled() || self.shutting_down.load(Ordering::Acquire) {
            let _ = fs::remove_dir_all(&stage_dir);
            self.finish_install_error(&op_id, prev_installed, &UpdateError::Cancelled, true);
            return;
        }
        if let Some(installed) = installed
            && let (Ok(cur_v), Ok(new_v)) = (
                parse_semver(&installed.info.version),
                parse_semver(&release.info().version),
            )
            && new_v < cur_v
        {
            let _ = fs::remove_dir_all(&stage_dir);
            self.finish_install_error(
                &op_id,
                true,
                &UpdateError::VerificationFailed {
                    stage: "downgrade_blocked",
                },
                true,
            );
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
        let expected_sums = release.sums().clone();
        let swap_res = tokio::task::spawn_blocking(move || {
            swap_installed_voice_dir(&voice_dir, &current_dir, &unpacked_for_swap, &expected_sums)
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
        let dir = self.voice_dir.clone();
        let remove_res =
            tokio::task::spawn_blocking(move || remove_voice_files(&dir, &current_dir)).await;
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

    pub(crate) fn try_reserve_upload(
        &self,
    ) -> Result<tokio::sync::SemaphorePermit<'_>, VoiceControlError> {
        self.upload_sem
            .try_acquire()
            .map_err(|_| VoiceControlError::Busy("语音转写请求过多，请稍候再试。".into()))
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
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(VoiceControlError::Busy("服务正在关闭。".into()));
        }
        let _slot = self
            .transcribe_sem
            .clone()
            .try_acquire_owned()
            .map_err(|_| VoiceControlError::Busy("语音转写请求过多，请稍候再试。".into()))?;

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
            .map_err(|err| match err {
                WorkerCallError::InvalidInput(msg) => VoiceControlError::InvalidInput(msg),
                WorkerCallError::Failed(msg) => VoiceControlError::Failed(msg),
            })?;
        drop(_pkg_read);

        if !worker_out.speech_detected || worker_out.text.trim().is_empty() {
            return Ok(TranscribeResponse {
                text: String::new(),
                raw_text: worker_out.raw_text,
                speech_detected: false,
                duration_ms: worker_out.duration_ms,
                decode_ms: worker_out.decode_ms,
            });
        }

        Ok(TranscribeResponse {
            text: worker_out.text,
            raw_text: worker_out.raw_text,
            speech_detected: true,
            duration_ms: worker_out.duration_ms,
            decode_ms: worker_out.decode_ms,
        })
    }

    pub async fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::Release);
        self.cancel_install();
        let handle = self.active_install.lock().await.take();
        // Re-cancel after acquiring `active_install` to close the race where `start_install`
        // registered `active_cancel` right after `shutting_down` became visible.
        self.cancel_install();
        if let Some(h) = handle {
            let _ = tokio::time::timeout(Duration::from_secs(5), h).await;
        }
        self.worker.shutdown().await;
    }
}

fn remove_voice_files(dir: &Path, current: &Path) -> std::io::Result<()> {
    // Do not acknowledge removal while any backup remains recoverable.
    if dir.try_exists()? {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with("backup-") {
                fs::remove_dir_all(entry.path())?;
            }
        }
    }
    if current.try_exists()? {
        fs::remove_dir_all(current)?;
    }
    Ok(())
}

fn recover_interrupted_voice_swap(voice_dir: &Path, current_dir: &Path, key: Option<&ReleaseKey>) {
    let Ok(entries) = fs::read_dir(voice_dir) else {
        return;
    };
    let mut backups = Vec::new();
    let mut incoming = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else { return };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("incoming-") {
            incoming.push(entry.path());
        } else if name.starts_with("backup-") {
            backups.push(entry.path());
        }
    }
    if !backups.is_empty() {
        let Some(key) = key else { return };
        if matches!(current_dir.try_exists(), Ok(false)) {
            let Some(backup) = rollback_candidate(&backups, &incoming) else {
                return;
            };
            if verify_installed_voice_dir(key, backup).is_err()
                || fs::rename(backup, current_dir).is_err()
            {
                return;
            }
        }
        if verify_installed_voice_dir(key, current_dir).is_err() {
            return;
        }
    }
    for path in incoming.into_iter().chain(backups) {
        let _ = fs::remove_dir_all(path);
    }
}

fn rollback_candidate<'a>(backups: &'a [PathBuf], incoming: &[PathBuf]) -> Option<&'a PathBuf> {
    if let [only] = backups {
        return Some(only);
    }
    let mut pairs = backups.iter().filter(|path| {
        path.file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("backup-"))
            .is_some_and(|id| incoming.contains(&path.with_file_name(format!("incoming-{id}"))))
    });
    let matched = pairs.next()?;
    pairs.next().is_none().then_some(matched)
}

#[test]
fn interrupted_swap_requires_an_unambiguous_backup_and_removal_retires_all() {
    let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let current = dir.join("current");
    let backups = [dir.join("backup-a"), dir.join("backup-z")];
    let incoming = [dir.join("incoming-a"), dir.join("incoming-z")];
    assert_eq!(
        rollback_candidate(&backups, &incoming[..1]),
        Some(&backups[0])
    );
    assert!(rollback_candidate(&backups, &incoming).is_none());
    assert!(rollback_candidate(&backups, &[]).is_none());
    for p in backups.iter().chain(&incoming) {
        fs::create_dir_all(p).unwrap();
    }
    recover_interrupted_voice_swap(&dir, &current, None);
    assert!(backups.iter().all(|p| p.exists()));
    fs::create_dir(&current).unwrap();
    remove_voice_files(&dir, &current).unwrap();
    assert!(!current.exists() && backups.iter().all(|p| !p.exists()));
    fs::remove_dir_all(dir).unwrap();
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
    expected_sums: &std::collections::BTreeMap<String, String>,
) -> Result<(), String> {
    fs::create_dir_all(voice_dir).map_err(|_| "无法创建语音包数据目录。")?;
    // The matching incoming directory identifies exactly this swap's rollback target.
    let id = Uuid::new_v4();
    let incoming_dir = voice_dir.join(format!("incoming-{id}"));
    let backup_dir = voice_dir.join(format!("backup-{id}"));

    // Move or copy unpacked staging tree into `data/voice/` so the final rename is same-volume.
    let copied = if fs::rename(unpacked_dir, &incoming_dir).is_err() {
        if let Err(err) = copy_dir_recursive(unpacked_dir, &incoming_dir) {
            let _ = fs::remove_dir_all(&incoming_dir);
            return Err(err);
        }
        true
    } else {
        false
    };

    // Re-verify integrity on target volume after cross-volume copy before replacing `current`.
    if copied && verify_voice_tree(&incoming_dir, expected_sums, None).is_err() {
        let _ = fs::remove_dir_all(&incoming_dir);
        return Err("复制至目标磁盘后的语音包校验未通过。".into());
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
