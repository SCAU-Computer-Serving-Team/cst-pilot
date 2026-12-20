use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cst_kit::update::manifest::ReleaseKey;
use cst_kit::update::voice_manifest::{VerifiedPinnedVoicePack, verify_installed_voice_dir_pinned};
use cst_os::FileIdentity;
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const WORKER_READY_TIMEOUT: Duration = Duration::from_secs(30);
const WORKER_TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(25);
pub const WORKER_IDLE_TIMEOUT: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone)]
pub struct WorkerTranscribeResult {
    pub text: String,
    pub raw_text: String,
    pub speech_detected: bool,
    pub duration_ms: u64,
    pub decode_ms: u64,
}

#[derive(Debug, Clone)]
pub enum WorkerCallError {
    InvalidInput(String),
    Failed(String),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkerLineResponse {
    #[serde(default)]
    id: String,
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    raw_text: Option<String>,
    #[serde(default)]
    speech_detected: Option<bool>,
    #[serde(default)]
    duration_ms: Option<u64>,
    #[serde(default)]
    decode_ms: Option<u64>,
    #[serde(default)]
    error_kind: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkerReadyBanner {
    #[serde(rename = "type")]
    kind: String,
}

struct RunningWorker {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    last_used: Instant,
    model_dir: PathBuf,
    package_gen: u64,
}

#[derive(Clone)]
pub struct WorkerLaunchSpec {
    pub exe: PathBuf,
    pub model_dir: PathBuf,
    pub extra_args: Vec<String>,
}

struct PinnedLaunchSpec {
    exe: PathBuf,
    model_dir: PathBuf,
    extra_args: Vec<String>,
    pinned: Option<VerifiedPinnedVoicePack>,
}

fn track_draining_child(draining: &Mutex<Vec<JoinHandle<()>>>, mut child: Child) {
    let _ = child.start_kill();
    if let Ok(rt) = tokio::runtime::Handle::try_current() {
        let handle = rt.spawn(async move {
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
        });
        let mut list = draining.lock().unwrap_or_else(|e| e.into_inner());
        list.retain(|h| !h.is_finished());
        list.push(handle);
    }
}

/// Drop guard that owns a temporarily checked-out `RunningWorker`. If the async transcribe future
/// is cancelled or fails due to I/O/timeout, `Drop` immediately terminates the child process so
/// partial stdin/stdout frames can never desynchronize a subsequent request.
struct WorkerLoanGuard {
    worker: Option<RunningWorker>,
    running_flag: Arc<AtomicBool>,
    draining: Arc<Mutex<Vec<JoinHandle<()>>>>,
    on_state_change: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl WorkerLoanGuard {
    fn new(
        worker: RunningWorker,
        running_flag: Arc<AtomicBool>,
        draining: Arc<Mutex<Vec<JoinHandle<()>>>>,
        on_state_change: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        Self {
            worker: Some(worker),
            running_flag,
            draining,
            on_state_change,
        }
    }

    fn as_mut(&mut self) -> &mut RunningWorker {
        self.worker.as_mut().expect("worker loaned")
    }

    fn take_healthy(mut self) -> RunningWorker {
        self.worker.take().expect("worker loaned")
    }

    fn dispose_broken(mut self) {
        if let Some(broken) = self.worker.take() {
            self.running_flag.store(false, Ordering::Relaxed);
            track_draining_child(&self.draining, broken.child);
            if let Some(ref cb) = self.on_state_change {
                cb();
            }
        }
    }
}

impl Drop for WorkerLoanGuard {
    fn drop(&mut self) {
        if let Some(abandoned) = self.worker.take() {
            self.running_flag.store(false, Ordering::Relaxed);
            track_draining_child(&self.draining, abandoned.child);
            if let Some(ref cb) = self.on_state_change {
                cb();
            }
        }
    }
}

/// Supervises the optional out-of-process `cst-stt.exe` worker:
/// - Verifies Ed25519 manifest + file SHA-256 with pinned directory/file handles across spawn + load.
/// - Serializes inference requests over newline-delimited JSON stdio pipes with unified deadlines.
/// - Preserves warm worker across clean client `invalid_input` rejections.
/// - Automatically reaps the worker after 10 minutes of inactivity and shuts down reaper cleanly.
#[derive(Clone)]
pub struct VoiceWorkerManager {
    voice_current_dir: PathBuf,
    release_key: Option<ReleaseKey>,
    test_override: Option<WorkerLaunchSpec>,
    worker: Arc<AsyncMutex<Option<RunningWorker>>>,
    running_flag: Arc<AtomicBool>,
    package_gen: Arc<AtomicU64>,
    draining: Arc<Mutex<Vec<JoinHandle<()>>>>,
    reaper_cancel: CancellationToken,
    reaper_handle: Arc<AsyncMutex<Option<JoinHandle<()>>>>,
    on_state_change: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl VoiceWorkerManager {
    pub fn new(voice_current_dir: PathBuf, release_key: Option<ReleaseKey>) -> Self {
        Self {
            voice_current_dir,
            release_key,
            test_override: None,
            worker: Arc::new(AsyncMutex::new(None)),
            running_flag: Arc::new(AtomicBool::new(false)),
            package_gen: Arc::new(AtomicU64::new(1)),
            draining: Arc::new(Mutex::new(Vec::new())),
            reaper_cancel: CancellationToken::new(),
            reaper_handle: Arc::new(AsyncMutex::new(None)),
            on_state_change: None,
        }
    }

    pub fn with_test_override(mut self, spec: WorkerLaunchSpec) -> Self {
        self.test_override = Some(spec);
        self
    }

    pub fn with_state_listener(mut self, cb: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.on_state_change = Some(cb);
        self
    }

    pub fn has_test_override(&self) -> bool {
        self.test_override.is_some()
    }

    pub fn bump_package_generation(&self) {
        self.package_gen.fetch_add(1, Ordering::AcqRel);
    }

    fn notify_state_change(&self) {
        if let Some(ref cb) = self.on_state_change {
            cb();
        }
    }

    pub fn is_running(&self) -> bool {
        if !self.running_flag.load(Ordering::Relaxed) {
            return false;
        }
        if let Ok(mut guard) = self.worker.try_lock()
            && let Some(ref mut running) = *guard
            && running.child.try_wait().ok().flatten().is_some()
        {
            // Leave the exited process for the reaper, which also notifies subscribers.
            return false;
        }
        self.running_flag.load(Ordering::Relaxed)
    }

    async fn ensure_reaper_started(&self) {
        let mut handle_guard = self.reaper_handle.lock().await;
        if handle_guard.is_some() || self.reaper_cancel.is_cancelled() {
            return;
        }
        let worker = Arc::clone(&self.worker);
        let flag = Arc::clone(&self.running_flag);
        let cancel = self.reaper_cancel.clone();
        let on_change = self.on_state_change.clone();
        let handle = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(30));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    _ = interval.tick() => {}
                }
                let mut guard = worker.lock().await;
                let mut reaped = false;
                let should_reap = guard.as_mut().is_some_and(|running| {
                    running.child.try_wait().ok().flatten().is_some()
                        || running.last_used.elapsed() >= WORKER_IDLE_TIMEOUT
                });
                if should_reap && let Some(mut stale) = guard.take() {
                    flag.store(false, Ordering::Relaxed);
                    shutdown_worker_process(&mut stale).await;
                    reaped = true;
                }
                drop(guard);
                if reaped && let Some(ref cb) = on_change {
                    cb();
                }
            }
        });
        *handle_guard = Some(handle);
    }

    fn resolve_verified_launch_spec(&self) -> Result<PinnedLaunchSpec, String> {
        if let Some(ref ov) = self.test_override {
            return Ok(PinnedLaunchSpec {
                exe: ov.exe.clone(),
                model_dir: ov.model_dir.clone(),
                extra_args: ov.extra_args.clone(),
                pinned: None,
            });
        }
        let key = self
            .release_key
            .as_ref()
            .ok_or("当前构建未内置语音包验签公钥，无法启动识别服务。")?;
        let pinned = verify_installed_voice_dir_pinned(key, &self.voice_current_dir)
            .map_err(|_| "离线语音包校验未通过，请在设置中重新下载安装。".to_owned())?;
        let exe = pinned.installed.worker_exe.clone();
        let model_dir = pinned.installed.root_dir.clone();
        Ok(PinnedLaunchSpec {
            exe,
            model_dir,
            extra_args: Vec::new(),
            pinned: Some(pinned),
        })
    }

    async fn spawn_worker(&self, current_gen: u64) -> Result<RunningWorker, String> {
        let manager_clone = self.clone();
        let spec =
            tokio::task::spawn_blocking(move || manager_clone.resolve_verified_launch_spec())
                .await
                .map_err(|_| "语音包安全校验任务异常中断。".to_owned())??;

        // Re-confirm the executable identity matches the pinned verified handle right before spawn.
        if let Some(ref pinned) = spec.pinned {
            let live_id = FileIdentity::from_path(&spec.exe)
                .map_err(|_| "启动前复核识别程序身份失败。".to_owned())?;
            if live_id != pinned.worker_identity {
                return Err("启动前检测到语音识别程序身份变化，已中止启动。".to_owned());
            }
        }

        let mut cmd = Command::new(&spec.exe);
        cmd.arg("--model-dir")
            .arg(&spec.model_dir)
            .args(&spec.extra_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cst_os::process::with_spawn_inheritance_lock(|| cmd.spawn())
            .map_err(|_| "无法启动本地语音识别进程，请尝试在设置中重新安装语音包。".to_owned())?;
        let stdin = child.stdin.take().ok_or("无法连接本地语音识别输入管道。")?;
        let stdout_raw = child
            .stdout
            .take()
            .ok_or("无法连接本地语音识别输出管道。")?;
        let mut stdout = BufReader::new(stdout_raw);

        let mut line = String::new();
        let read_res = tokio::time::timeout(WORKER_READY_TIMEOUT, stdout.read_line(&mut line))
            .await
            .map_err(|_| "本地语音识别引擎初始化超时。".to_owned())?;
        let n = read_res.map_err(|_| "读取本地语音识别启动状态失败。".to_owned())?;
        if n == 0 {
            let _ = child.kill().await;
            return Err("本地语音识别进程启动后异常退出。".to_owned());
        }
        let banner: WorkerReadyBanner = serde_json::from_str(line.trim())
            .map_err(|_| "本地语音识别进程返回无效就绪信号。".to_owned())?;
        if banner.kind != "ready" {
            let _ = child.kill().await;
            return Err("本地语音识别模型加载失败，请在设置中重新安装语音包。".to_owned());
        }

        // Keep `pinned` handles open across the entire spawn + model load until `ready` is received.
        drop(spec.pinned);

        self.ensure_reaper_started().await;
        Ok(RunningWorker {
            child,
            stdin,
            stdout,
            last_used: Instant::now(),
            model_dir: spec.model_dir,
            package_gen: current_gen,
        })
    }

    pub async fn transcribe(
        &self,
        pcm16_base64: Option<&str>,
        wav_base64: Option<&str>,
        sample_rate: Option<u32>,
    ) -> Result<WorkerTranscribeResult, WorkerCallError> {
        let mut guard = self.worker.lock().await;
        let current_gen = self.package_gen.load(Ordering::Acquire);

        // Drop dead or generation-stale worker before spawning a fresh one.
        if let Some(ref mut existing) = *guard
            && (existing.child.try_wait().ok().flatten().is_some()
                || existing.package_gen != current_gen
                || (existing.model_dir != self.voice_current_dir && self.test_override.is_none()))
            && let Some(mut dead) = guard.take()
        {
            self.running_flag.store(false, Ordering::Relaxed);
            self.notify_state_change();
            shutdown_worker_process(&mut dead).await;
        }

        let loaned_worker = match guard.take() {
            Some(existing) => existing,
            None => {
                let spawned = self
                    .spawn_worker(current_gen)
                    .await
                    .map_err(WorkerCallError::Failed)?;
                self.running_flag.store(true, Ordering::Relaxed);
                self.notify_state_change();
                spawned
            }
        };

        let mut loan = WorkerLoanGuard::new(
            loaned_worker,
            Arc::clone(&self.running_flag),
            Arc::clone(&self.draining),
            self.on_state_change.clone(),
        );

        let req_id = Uuid::new_v4().to_string();
        let mut payload = serde_json::Map::new();
        payload.insert("id".to_owned(), json!(req_id));
        payload.insert("cmd".to_owned(), json!("transcribe"));
        if let Some(sr) = sample_rate {
            payload.insert("sampleRate".to_owned(), json!(sr));
        }
        if let Some(pcm) = pcm16_base64 {
            payload.insert("pcm16Base64".to_owned(), json!(pcm));
        }
        if let Some(wav) = wav_base64 {
            payload.insert("wavBase64".to_owned(), json!(wav));
        }
        let encoded = serde_json::to_string(&payload)
            .map_err(|_| WorkerCallError::Failed("序列化语音请求失败。".to_owned()))?
            + "\n";

        let call_outcome = {
            let running = loan.as_mut();
            running.last_used = Instant::now();
            tokio::time::timeout(WORKER_TRANSCRIBE_TIMEOUT, async {
                running
                    .stdin
                    .write_all(encoded.as_bytes())
                    .await
                    .map_err(|_| (true, "写入本地语音识别进程失败。".to_owned()))?;
                running
                    .stdin
                    .flush()
                    .await
                    .map_err(|_| (true, "刷新本地语音识别请求失败。".to_owned()))?;
                let mut line = String::new();
                let n = running
                    .stdout
                    .read_line(&mut line)
                    .await
                    .map_err(|_| (true, "读取语音识别结果失败。".to_owned()))?;
                if n == 0 {
                    return Err((true, "语音识别进程意外退出，请重试。".to_owned()));
                }
                let parsed: WorkerLineResponse = serde_json::from_str(line.trim())
                    .map_err(|_| (true, "语音识别返回格式无效。".to_owned()))?;
                if parsed.id != req_id {
                    return Err((true, "语音识别响应序号不匹配。".to_owned()));
                }
                if !parsed.ok {
                    let is_client_input = parsed.error_kind.as_deref() == Some("invalid_input");
                    let msg = if is_client_input {
                        parsed
                            .error
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| "音频格式或时长无效，请重新录制。".to_owned())
                    } else {
                        "本地语音转写失败，请重试。".to_owned()
                    };
                    return Err((!is_client_input, msg));
                }
                Ok(WorkerTranscribeResult {
                    text: parsed.text.unwrap_or_default(),
                    raw_text: parsed.raw_text.unwrap_or_default(),
                    speech_detected: parsed.speech_detected.unwrap_or(false),
                    duration_ms: parsed.duration_ms.unwrap_or(0),
                    decode_ms: parsed.decode_ms.unwrap_or(0),
                })
            })
            .await
        };

        match call_outcome {
            Ok(Ok(result)) => {
                let mut healthy = loan.take_healthy();
                healthy.last_used = Instant::now();
                *guard = Some(healthy);
                Ok(result)
            }
            Ok(Err((false, msg))) => {
                // Clean business rejection (`invalid_input`): keep warm worker alive.
                let mut healthy = loan.take_healthy();
                healthy.last_used = Instant::now();
                *guard = Some(healthy);
                Err(WorkerCallError::InvalidInput(msg))
            }
            Ok(Err((true, msg))) => {
                loan.dispose_broken();
                Err(WorkerCallError::Failed(msg))
            }
            Err(_) => {
                loan.dispose_broken();
                Err(WorkerCallError::Failed(
                    "语音转写超时，请缩短单次录音或重试。".to_owned(),
                ))
            }
        }
    }

    pub async fn stop(&self) {
        let mut guard = self.worker.lock().await;
        let stopped = if let Some(mut running) = guard.take() {
            self.running_flag.store(false, Ordering::Relaxed);
            shutdown_worker_process(&mut running).await;
            true
        } else {
            false
        };
        drop(guard);
        let pending: Vec<JoinHandle<()>> = {
            let mut list = self.draining.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *list)
        };
        for handle in pending {
            let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
        }
        if stopped {
            self.notify_state_change();
        }
    }

    pub async fn shutdown(&self) {
        self.reaper_cancel.cancel();
        let handle = self.reaper_handle.lock().await.take();
        if let Some(h) = handle {
            let _ = tokio::time::timeout(Duration::from_secs(2), h).await;
        }
        self.stop().await;
    }

    pub fn voice_current_dir(&self) -> &Path {
        &self.voice_current_dir
    }
}

#[tokio::test]
async fn status_read_preserves_exit_notification() {
    let changed = Arc::new(AtomicBool::new(false));
    let notify = changed.clone();
    let manager = VoiceWorkerManager::new(PathBuf::new(), None)
        .with_state_listener(Arc::new(move || notify.store(true, Ordering::SeqCst)));
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "no-such-test"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let stdin = child.stdin.take().unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    child.wait().await.unwrap();
    *manager.worker.lock().await = Some(RunningWorker {
        child,
        stdin,
        stdout,
        last_used: Instant::now(),
        model_dir: PathBuf::new(),
        package_gen: 1,
    });
    manager.running_flag.store(true, Ordering::Relaxed);
    assert!(!manager.is_running());
    manager.stop().await;
    assert!(changed.load(Ordering::SeqCst));
}

async fn shutdown_worker_process(worker: &mut RunningWorker) {
    let shutdown_line = b"{\"id\":\"shutdown\",\"cmd\":\"shutdown\"}\n";
    let _ = tokio::time::timeout(Duration::from_millis(300), async {
        let _ = worker.stdin.write_all(shutdown_line).await;
        let _ = worker.stdin.flush().await;
    })
    .await;
    let exited = tokio::time::timeout(Duration::from_secs(2), worker.child.wait()).await;
    if !matches!(exited, Ok(Ok(_))) {
        let _ = worker.child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(2), worker.child.wait()).await;
    }
}
