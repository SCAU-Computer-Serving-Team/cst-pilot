//! Single persistent read-only PowerShell 5.1 Worker per `kit_root`.
//!
//! Lifecycle state machine:
//! - Cold -> Starting (SHA-256 + `FILE_SHARE_READ` lock held until `ready` frame) -> Ready
//! - Starting -> Degraded (WDAC / missing PS 5.1 / 45s startup timeout -> 60s backoff)
//! - Ready -> Busy (serialized via `tokio::sync::Mutex`) -> Ready
//! - Busy -> Recycling (timeout / cancel / pipe EOF / >4 MiB frame -> `TerminateJobObject`) -> Cold
//! - Ready -> Recycling (5-minute idle timer -> graceful `exit` frame -> teardown) -> Cold
//! - Ready/Busy -> Shutdown (host / session / in-place update drain)

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex as AsyncMutex, mpsc, watch};
use tokio_util::sync::CancellationToken;

use super::module_index::{DEFAULT_RUNSPACE_MODULES, PRELOADED_FAST_MODULES};
use super::sandbox::{self, LockedReadFile, SandboxConfig, SandboxProcess};

pub(crate) const BOOTSTRAP_REL_PATH: &str = "app/tools/pwsh-bootstrap.ps1";
const EXPECTED_BOOTSTRAP_BYTES: &[u8] = include_bytes!("../../../../app/tools/pwsh-bootstrap.ps1");

const MAX_BOOTSTRAP_FILE_BYTES: usize = 512 * 1024;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(45);
pub(crate) const DEFAULT_IDLE_TTL: Duration = Duration::from_secs(300);
const DEGRADED_BACKOFF: Duration = Duration::from_secs(60);
const SHUTDOWN_GRACE_MS: u32 = 500;
const MAX_RAW_RESPONSE_LINE_BYTES: usize = 4 * 1024 * 1024;
const MAX_STDERR_CAPTURE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PwshErrorKind {
    Blocked,
    Unavailable,
    Timeout,
    Cancelled,
    Runtime,
    WorkerCrash,
}

impl PwshErrorKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Blocked => "blocked",
            Self::Unavailable => "unavailable",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::Runtime => "runtime",
            Self::WorkerCrash => "worker_crash",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PwshExecError {
    pub(crate) kind: PwshErrorKind,
    pub(crate) rule: Option<String>,
    pub(crate) message: String,
}

#[derive(Debug, Clone)]
pub(crate) struct WorkerExecSuccess {
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) loaded_modules: Vec<String>,
    pub(crate) worker_ms: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadyOrInitFrame {
    #[serde(rename = "type")]
    frame_type: String,
    #[serde(default)]
    init_ms: u64,
    #[serde(default)]
    pid: u32,
    #[serde(default)]
    lang_mode: String,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueryResponseFrame {
    id: u64,
    ok: bool,
    #[serde(default)]
    blocked: bool,
    #[serde(default)]
    rule: String,
    #[serde(default)]
    ms: u64,
    #[serde(default)]
    loaded: Vec<String>,
    #[serde(default)]
    stdout: String,
    #[serde(default)]
    stderr: String,
}

fn expected_bootstrap_sha256() -> &'static [u8; 32] {
    static DIGEST: OnceLock<[u8; 32]> = OnceLock::new();
    DIGEST.get_or_init(|| {
        let hash = Sha256::digest(EXPECTED_BOOTSTRAP_BYTES);
        let mut arr = [0u8; 32];
        arr.copy_from_slice(&hash);
        arr
    })
}

struct LiveWorker {
    process: SandboxProcess,
    stdin: std::fs::File,
    resp_rx: mpsc::Receiver<Result<String, String>>,
    stderr_buf: Arc<StdMutex<Vec<u8>>>,
    loaded_modules: HashSet<String>,
    next_req_id: u64,
    last_used: Instant,
    generation: u64,
    reaper_cancel: CancellationToken,
}

impl LiveWorker {
    fn stderr_summary(&self) -> String {
        let bytes = self
            .stderr_buf
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        if bytes.is_empty() {
            return String::new();
        }
        let decoded = crate::ps_common::decode_console_bytes(&bytes);
        let norm = crate::ps_common::normalize_console_output(&decoded, false);
        crate::ps_common::redact_output(&norm, false)
    }

    fn graceful_exit(&mut self) {
        let _ = self.stdin.write_all(b"{\"type\":\"exit\"}\n");
        let _ = self.stdin.flush();
        if self.process.wait_exit(SHUTDOWN_GRACE_MS).is_none() {
            self.process.terminate_and_wait(200);
        }
    }

    async fn exchange(&mut self, line: String) -> Result<String, PwshExecError> {
        // A synchronous pipe write can block if the child stops reading. Keep it
        // inside the request deadline; dropping the job also unblocks the writer.
        let write_error = |e: std::io::Error| PwshExecError {
            kind: PwshErrorKind::WorkerCrash,
            rule: None,
            message: format!("写入 PowerShell 沙箱管道失败，已回收进程：{e}"),
        };
        let mut stdin = self.stdin.try_clone().map_err(write_error)?;
        tokio::task::spawn_blocking(move || stdin.write_all(line.as_bytes()))
            .await
            .map_err(std::io::Error::other)
            .and_then(|r| r)
            .map_err(write_error)?;
        match self.resp_rx.recv().await {
            Some(Ok(line)) => Ok(line),
            other => Err(PwshExecError {
                kind: PwshErrorKind::WorkerCrash,
                rule: None,
                message: match other {
                    Some(Err(message)) => message,
                    _ => {
                        let detail = self.stderr_summary();
                        format!("PowerShell 沙箱子进程意外退出，下次调用将自动重建。{detail}")
                    }
                },
            }),
        }
    }
}

impl Drop for LiveWorker {
    fn drop(&mut self) {
        self.reaper_cancel.cancel();
        // `SandboxProcess::drop` synchronously closes the Job Object (`KILL_ON_JOB_CLOSE`)
        // and cleans up the isolated temp working directory without calling `block_on`.
    }
}

struct DegradedState {
    until: Instant,
    reason: String,
}

#[derive(Default)]
struct WorkerSlot {
    worker: Option<LiveWorker>,
    degraded: Option<DegradedState>,
    next_generation: u64,
}

/// Shared persistent PowerShell Worker runtime attached to `KitRootState`.
pub(crate) struct PwshRuntime {
    kit_root: PathBuf,
    idle_ttl: Duration,
    slot: Arc<AsyncMutex<WorkerSlot>>,
    shutdown_epoch: watch::Sender<()>,
}

impl PwshRuntime {
    pub(crate) fn new(kit_root: PathBuf) -> Self {
        Self::with_idle_ttl(kit_root, DEFAULT_IDLE_TTL)
    }

    pub(crate) fn with_idle_ttl(kit_root: PathBuf, idle_ttl: Duration) -> Self {
        Self {
            kit_root,
            idle_ttl,
            slot: Arc::new(AsyncMutex::new(WorkerSlot::default())),
            shutdown_epoch: watch::Sender::new(()),
        }
    }

    /// Executes a pre-checked script serially on the persistent Worker.
    pub(crate) async fn execute(
        &self,
        code: &str,
        need_modules: &[String],
        offline: bool,
        timeout: Duration,
        cancel: CancellationToken,
        hub: Option<&Arc<cst_collect::CollectionHub>>,
    ) -> Result<WorkerExecSuccess, PwshExecError> {
        let mut shutdown = self.shutdown_epoch.subscribe();
        tokio::select! {
            biased;
            _ = shutdown.changed() => Err(PwshExecError {
                kind: PwshErrorKind::Cancelled,
                rule: None,
                message: "PowerShell 沙箱正在关闭，已取消查询。".to_owned(),
            }),
            () = cancel.cancelled() => Err(PwshExecError {
                kind: PwshErrorKind::Cancelled,
                rule: None,
                message: "PowerShell 诊断查询已取消。".to_owned(),
            }),
            result = self.run_query(code, need_modules, offline, timeout, hub) => result,
        }
    }

    async fn run_query(
        &self,
        code: &str,
        need_modules: &[String],
        offline: bool,
        timeout: Duration,
        hub: Option<&Arc<cst_collect::CollectionHub>>,
    ) -> Result<WorkerExecSuccess, PwshExecError> {
        let mut guard = self.slot.lock().await;

        // Check degraded backoff window
        if let Some(deg) = &guard.degraded {
            if Instant::now() < deg.until {
                return Err(PwshExecError {
                    kind: PwshErrorKind::Unavailable,
                    rule: None,
                    message: format!(
                        "只读 PowerShell 沙箱处于 60 秒降级冷却期（{}），请暂改用 sys/disk/driver/startup/eventlog 或 runbook。",
                        deg.reason
                    ),
                });
            }
            guard.degraded = None;
        }

        // Lazy-start Worker if cold or previously recycled
        if guard
            .worker
            .as_ref()
            .is_some_and(|w| w.process.wait_exit(0).is_some())
        {
            guard.worker.take();
        }
        if guard.worker.is_none() {
            guard.next_generation = guard.next_generation.wrapping_add(1);
            let generation = guard.next_generation;
            let spawn_started = Instant::now();
            match spawn_live_worker(&self.kit_root, generation).await {
                Ok(worker) => {
                    let startup_ms = spawn_started.elapsed().as_millis() as u64;
                    if let Some(hub) = hub {
                        cst_collect::emit_collected!(
                            hub,
                            cst_collect::EventDomain::Lifecycle,
                            cst_collect::SeverityLevel::Info,
                            "lifecycle.pwsh_worker_started",
                            "只读 PowerShell 常驻沙箱 Worker 已就绪" => |d| d
                                .with_duration_ms(Some(startup_ms))
                                .with_attributes(cst_collect::CollectedPayload::lifecycle(
                                    cst_collect::LifecycleAttributes {
                                        worker_state: Some("ready".to_owned()),
                                        ..Default::default()
                                    },
                                ))
                        );
                    }
                    self.spawn_idle_reaper(generation, worker.reaper_cancel.clone());
                    guard.worker = Some(worker);
                }
                Err(err) => {
                    if err.kind == PwshErrorKind::Unavailable {
                        guard.degraded = Some(DegradedState {
                            until: Instant::now() + DEGRADED_BACKOFF,
                            reason: err.message.clone(),
                        });
                        if let Some(hub) = hub {
                            cst_collect::emit_collected!(
                                hub,
                                cst_collect::EventDomain::Lifecycle,
                                cst_collect::SeverityLevel::Warn,
                                "lifecycle.pwsh_worker_degraded",
                                "只读 PowerShell 沙箱启动失败，已进入 60s 降级退避" => |d| d
                                    .with_attributes(cst_collect::CollectedPayload::lifecycle(
                                        cst_collect::LifecycleAttributes {
                                            worker_state: Some("degraded".to_owned()),
                                            ..Default::default()
                                        },
                                    ))
                                    .with_error(cst_collect::ErrorDetail::new(
                                        "pwsh_worker_degraded",
                                        cst_collect::redact_hard_credentials(&err.message),
                                    ))
                            );
                        }
                    }
                    return Err(err);
                }
            }
        }

        // Only a worker with a consumed, matching reply is reusable. If the
        // future is dropped at any await point, its local worker dies with it.
        let mut worker = guard.worker.take().expect("worker initialized");
        let req_id = worker.next_req_id;
        worker.next_req_id = worker.next_req_id.wrapping_add(1);

        let missing_modules: Vec<String> = need_modules
            .iter()
            .filter(|m| !worker.loaded_modules.contains(&m.to_ascii_lowercase()))
            .cloned()
            .collect();

        let payload = json!({
            "id": req_id,
            "offline": offline,
            "needModules": missing_modules,
            "code": code,
        });
        let mut line = serde_json::to_string(&payload).map_err(|_| PwshExecError {
            kind: PwshErrorKind::Runtime,
            rule: None,
            message: "PowerShell 请求编码失败。".to_owned(),
        })?;
        line.push('\n');

        let recv_outcome = tokio::select! {
            biased;
            () = tokio::time::sleep(timeout) => Err(PwshExecError {
                kind: PwshErrorKind::Timeout,
                rule: None,
                message: format!(
                    "PowerShell 查询超过 {} 秒超时上限，已强制终止并将在下次调用自动重建。",
                    timeout.as_secs()
                ),
            }),
            result = worker.exchange(line) => result,
        };

        let emit_recycled = |kind: PwshErrorKind| {
            if let Some(hub) = hub {
                cst_collect::emit_collected!(
                    hub,
                    cst_collect::EventDomain::Lifecycle,
                    cst_collect::SeverityLevel::Warn,
                    "lifecycle.pwsh_worker_recycled",
                    format!("只读 PowerShell Worker 已回收（{}）", kind.as_str()) => |d| d
                        .with_attributes(cst_collect::CollectedPayload::lifecycle(
                            cst_collect::LifecycleAttributes {
                                worker_state: Some("recycled".to_owned()),
                                ..Default::default()
                            },
                        ))
                );
            }
        };

        let raw_line = match recv_outcome {
            Ok(l) => l,
            Err(err) => {
                emit_recycled(err.kind);
                return Err(err);
            }
        };

        let resp: QueryResponseFrame = match serde_json::from_str(&raw_line) {
            Ok(frame) => frame,
            Err(e) => {
                emit_recycled(PwshErrorKind::WorkerCrash);
                return Err(PwshExecError {
                    kind: PwshErrorKind::WorkerCrash,
                    rule: None,
                    message: format!("PowerShell 沙箱协议响应解析失败，已回收进程：{e}"),
                });
            }
        };

        if resp.id != req_id {
            emit_recycled(PwshErrorKind::WorkerCrash);
            return Err(PwshExecError {
                kind: PwshErrorKind::WorkerCrash,
                rule: None,
                message: "PowerShell 沙箱响应序列号不匹配，已回收进程。".to_owned(),
            });
        }

        // Refresh liveness and loaded module cache on valid response
        worker.last_used = Instant::now();
        for m in &resp.loaded {
            worker.loaded_modules.insert(m.to_ascii_lowercase());
        }

        guard.worker = Some(worker);
        if resp.blocked {
            let rule = (!resp.rule.is_empty()).then_some(resp.rule);
            let message = if resp.stderr.trim().is_empty() {
                match rule.as_deref() {
                    Some(code) => format!(
                        "脚本未通过只读安全检查（规则 {code}），请对照 pwsh 规则检查语法与只读白名单。"
                    ),
                    None => {
                        "脚本未通过只读安全检查，请对照 pwsh 规则检查语法与只读白名单。".to_owned()
                    }
                }
            } else {
                resp.stderr
            };
            return Err(PwshExecError {
                kind: PwshErrorKind::Blocked,
                rule,
                message,
            });
        }

        if !resp.ok {
            let mut msg = if !resp.stderr.trim().is_empty() {
                resp.stderr
            } else if !resp.stdout.trim().is_empty() {
                resp.stdout
            } else {
                "PowerShell 命令执行失败且未返回详情，请核对命令参数或权限范围。".to_owned()
            };
            if msg.contains("InternalPSCustomObject") {
                msg.push_str(
                    "\n提示：受限语言模式不支持 [pscustomobject]@{}，请改用纯哈希表 @{} 或 Select-Object @{n='键';e={...}}。",
                );
            } else if msg.contains("Only core types")
                || msg.contains("Method invocation is supported only on core types")
            {
                msg.push_str(
                    "\n提示：受限语言模式禁用非核心 .NET 类型构造与方法调用，请改用内置 Get-* 命令或将数据返回 codemode 用 JS 处理。",
                );
            }
            return Err(PwshExecError {
                kind: PwshErrorKind::Runtime,
                rule: None,
                message: msg,
            });
        }

        Ok(WorkerExecSuccess {
            stdout: resp.stdout,
            stderr: resp.stderr,
            loaded_modules: resp.loaded,
            worker_ms: resp.ms,
        })
    }

    /// Cancel this root's active and queued requests before waiting on the slot.
    pub(crate) async fn shutdown(&self) {
        self.shutdown_epoch.send_replace(());
        let mut guard = self.slot.lock().await;
        Self::close_worker(&mut guard).await;
    }

    /// A single session closing must not cancel another session's active query.
    pub(crate) async fn shutdown_idle(&self) {
        if let Ok(mut guard) = self.slot.try_lock() {
            Self::close_worker(&mut guard).await;
        }
    }

    async fn close_worker(guard: &mut WorkerSlot) {
        if let Some(mut worker) = guard.worker.take() {
            let _ = tokio::task::spawn_blocking(move || {
                worker.graceful_exit();
                drop(worker);
            })
            .await;
        }
    }

    #[cfg(all(test, windows))]
    pub(crate) async fn live_pid(&self) -> Option<u32> {
        let guard = self.slot.lock().await;
        guard.worker.as_ref().map(|w| w.process.pid())
    }

    fn spawn_idle_reaper(&self, generation: u64, cancel: CancellationToken) {
        let slot = Arc::downgrade(&self.slot);
        let idle_ttl = self.idle_ttl;
        let check_interval = (idle_ttl / 4)
            .max(Duration::from_millis(50))
            .min(Duration::from_secs(30));

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => break,
                    () = tokio::time::sleep(check_interval) => {}
                }
                let Some(slot) = slot.upgrade() else { break };
                let Ok(mut guard) = slot.try_lock() else {
                    // Busy executing a query; skip this check tick.
                    continue;
                };
                let should_reap = guard.worker.as_ref().is_some_and(|w| {
                    w.generation == generation && w.last_used.elapsed() >= idle_ttl
                });
                let stale_gen = guard
                    .worker
                    .as_ref()
                    .is_none_or(|w| w.generation != generation);
                if stale_gen {
                    break;
                }
                if should_reap {
                    Self::close_worker(&mut guard).await;
                    break;
                }
            }
        });
    }
}

async fn spawn_live_worker(kit_root: &Path, generation: u64) -> Result<LiveWorker, PwshExecError> {
    if !cfg!(windows) {
        return Err(PwshExecError {
            kind: PwshErrorKind::Unavailable,
            rule: None,
            message: "pwsh 只读诊断沙箱仅支持 Windows。".to_owned(),
        });
    }
    let Some(ps_exe) = crate::ps_common::resolve_powershell_51() else {
        return Err(PwshExecError {
            kind: PwshErrorKind::Unavailable,
            rule: None,
            message: "当前系统未检测到 Windows PowerShell 5.1（System32\\WindowsPowerShell\\v1.0\\powershell.exe）。".to_owned(),
        });
    };
    let sys_dir = cst_os::system_directory().map_err(|e| PwshExecError {
        kind: PwshErrorKind::Unavailable,
        rule: None,
        message: e,
    })?;

    // Locate, lock (`FILE_SHARE_READ` only, no reparse points), and verify SHA-256 of bootstrap script
    let _tools_lease = cst_os::Storage::new(kit_root)
        .and_then(|storage| storage.pin_directory(Path::new("app/tools"), false))
        .map_err(|message| PwshExecError {
            kind: PwshErrorKind::Unavailable,
            rule: None,
            message,
        })?;
    let script_path = kit_root.join(BOOTSTRAP_REL_PATH);
    let tools_dir = kit_root.join("app").join("tools");
    let (locked_file, canonical_script, disk_bytes) = sandbox::open_locked_readonly_file(
        &script_path,
        Some(&tools_dir),
        MAX_BOOTSTRAP_FILE_BYTES,
    )
    .map_err(|e| PwshExecError {
        kind: PwshErrorKind::Unavailable,
        rule: None,
        message: format!("无法加载受信任 PowerShell 引导脚本（{BOOTSTRAP_REL_PATH}）：{e}"),
    })?;

    let actual_digest = Sha256::digest(&disk_bytes);
    if actual_digest.as_slice() != expected_bootstrap_sha256().as_slice() {
        drop(locked_file);
        return Err(PwshExecError {
            kind: PwshErrorKind::Unavailable,
            rule: None,
            message:
                "PowerShell 引导脚本完整性校验失败（SHA-256 与构建摘要不一致），已拒绝启动沙箱。"
                    .to_owned(),
        });
    }

    // Keep `locked_file` alive across spawn and until Worker reports `ready` to close TOCTOU window
    let script_lock: LockedReadFile = locked_file;
    let mut cfg = SandboxConfig::new(
        ps_exe,
        vec![
            OsString::from("-NoProfile"),
            OsString::from("-NonInteractive"),
            OsString::from("-NoLogo"),
            OsString::from("-ExecutionPolicy"),
            OsString::from("Bypass"),
            OsString::from("-InputFormat"),
            OsString::from("None"),
            OsString::from("-OutputFormat"),
            OsString::from("Text"),
            OsString::from("-File"),
            canonical_script.into_os_string(),
        ],
        sys_dir.clone(),
    );
    cfg.extra_env.push((
        "PSModulePath".to_owned(),
        sys_dir
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("Modules")
            .into_os_string(),
    ));

    let mut proc = SandboxProcess::spawn(&cfg).map_err(|e| PwshExecError {
        kind: PwshErrorKind::Unavailable,
        rule: None,
        message: format!("无法启动受限 PowerShell 沙箱子进程：{e}"),
    })?;

    let (stdin, stdout, stderr) = proc.take_stdio().ok_or_else(|| PwshExecError {
        kind: PwshErrorKind::Unavailable,
        rule: None,
        message: "无法接管 PowerShell 沙箱标准流管道。".to_owned(),
    })?;

    let stderr_buf = Arc::new(StdMutex::new(Vec::<u8>::new()));
    let stderr_bg = Arc::clone(&stderr_buf);
    let pipe_thread_error = |e: std::io::Error| PwshExecError {
        kind: PwshErrorKind::Unavailable,
        rule: None,
        message: format!("无法启动 PowerShell 沙箱管道读取线程：{e}"),
    };
    std::thread::Builder::new()
        .name(format!("cst-pwsh-err-{generation}"))
        .spawn(move || {
            let mut reader = stderr;
            let mut chunk = [0u8; 4096];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if let Ok(mut guard) = stderr_bg.lock() {
                            let remain = MAX_STDERR_CAPTURE_BYTES.saturating_sub(guard.len());
                            if remain > 0 {
                                guard.extend_from_slice(&chunk[..n.min(remain)]);
                            }
                        }
                    }
                }
            }
        })
        .map_err(pipe_thread_error)?;

    let (resp_tx, mut resp_rx) = mpsc::channel::<Result<String, String>>(1);
    std::thread::Builder::new()
        .name(format!("cst-pwsh-out-{generation}"))
        .spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                match read_bounded_json_line(&mut reader, MAX_RAW_RESPONSE_LINE_BYTES) {
                    Ok(Some(line)) => {
                        if resp_tx.blocking_send(Ok(line)).is_err() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        let _ = resp_tx.blocking_send(Err(e));
                        break;
                    }
                }
            }
        })
        .map_err(pipe_thread_error)?;

    let ready_res = tokio::select! {
        biased;
        () = tokio::time::sleep(STARTUP_TIMEOUT) => {
            let exit_before_kill = proc.wait_exit(0);
            proc.terminate_and_wait(200);
            drop(script_lock);
            let err_bytes = stderr_buf.lock().map(|g| g.clone()).unwrap_or_default();
            let err_text = crate::ps_common::normalize_console_output(
                &crate::ps_common::decode_console_bytes(&err_bytes),
                false,
            );
            let mut detail = format!(
                "PowerShell 沙箱冷启动超过 {} 秒超时，请稍后重试。",
                STARTUP_TIMEOUT.as_secs()
            );
            if let Some(code) = exit_before_kill {
                detail.push_str(&format!("（子进程已退出：0x{code:08x}）"));
            }
            if !err_text.trim().is_empty() {
                detail.push_str(&format!(" {}", err_text.trim()));
            }
            return Err(PwshExecError {
                kind: PwshErrorKind::Unavailable,
                rule: None,
                message: detail,
            });
        }
        msg = resp_rx.recv() => msg,
    };

    // Release script read-only lock once initialization frame (or failure) arrives
    drop(script_lock);

    let ready_line = match ready_res {
        Some(Ok(l)) => l,
        Some(Err(e)) => {
            proc.terminate_and_wait(200);
            return Err(PwshExecError {
                kind: PwshErrorKind::Unavailable,
                rule: None,
                message: format!("读取 PowerShell 沙箱启动响应失败：{e}"),
            });
        }
        None => {
            proc.terminate_and_wait(200);
            let err_bytes = stderr_buf.lock().map(|g| g.clone()).unwrap_or_default();
            let err_text = crate::ps_common::normalize_console_output(
                &crate::ps_common::decode_console_bytes(&err_bytes),
                false,
            );
            return Err(PwshExecError {
                kind: PwshErrorKind::Unavailable,
                rule: None,
                message: if err_text.trim().is_empty() {
                    "PowerShell 沙箱在就绪前意外退出（可能受系统安全策略或 WDAC 拦截）。".to_owned()
                } else {
                    format!("PowerShell 沙箱启动失败：{}", err_text.trim())
                },
            });
        }
    };

    let ready: ReadyOrInitFrame = serde_json::from_str(&ready_line).map_err(|e| {
        proc.terminate_and_wait(200);
        PwshExecError {
            kind: PwshErrorKind::Unavailable,
            rule: None,
            message: format!("PowerShell 沙箱启动协议帧无效：{e}"),
        }
    })?;

    if ready.frame_type == "init_error" {
        proc.terminate_and_wait(200);
        let reason = ready
            .reason
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "受系统策略限制无法初始化受限运行空间".to_owned());
        return Err(PwshExecError {
            kind: PwshErrorKind::Unavailable,
            rule: None,
            message: format!("PowerShell 沙箱初始化降级：{reason}"),
        });
    }
    if ready.pid != proc.pid()
        || ready.frame_type != "ready"
        || !ready.lang_mode.eq_ignore_ascii_case("ConstrainedLanguage")
    {
        proc.terminate_and_wait(200);
        return Err(PwshExecError {
            kind: PwshErrorKind::Unavailable,
            rule: None,
            message: format!(
                "PowerShell 沙箱未按预期进入 ConstrainedLanguage（type={}, langMode={}），已拒绝使用。",
                ready.frame_type, ready.lang_mode
            ),
        });
    }
    let _ = ready.init_ms;

    let mut loaded_modules = HashSet::new();
    for m in PRELOADED_FAST_MODULES
        .iter()
        .chain(DEFAULT_RUNSPACE_MODULES.iter())
    {
        loaded_modules.insert(m.to_ascii_lowercase());
    }

    Ok(LiveWorker {
        process: proc,
        stdin,
        resp_rx,
        stderr_buf,
        loaded_modules,
        next_req_id: 1,
        last_used: Instant::now(),
        generation,
        reaper_cancel: CancellationToken::new(),
    })
}

fn read_bounded_json_line<R: Read>(
    reader: &mut BufReader<R>,
    max_bytes: usize,
) -> Result<Option<String>, String> {
    let mut buf = Vec::new();
    loop {
        let available = reader
            .fill_buf()
            .map_err(|e| format!("读取 PowerShell 输出流失败：{e}"))?;
        if available.is_empty() {
            return if buf.is_empty() {
                Ok(None)
            } else {
                Err("PowerShell 沙箱响应帧未完整接收。".to_owned())
            };
        }
        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let take = nl_pos + 1;
            if buf.len().saturating_add(take) > max_bytes {
                return Err(format!(
                    "单次 PowerShell 原始响应超过 {} MiB 上限，已终止并回收工作进程。",
                    max_bytes / (1024 * 1024)
                ));
            }
            buf.extend_from_slice(&available[..take]);
            reader.consume(take);
            break;
        }
        let chunk_len = available.len();
        if buf.len().saturating_add(chunk_len) > max_bytes {
            return Err(format!(
                "单次 PowerShell 原始响应超过 {} MiB 上限，已终止并回收工作进程。",
                max_bytes / (1024 * 1024)
            ));
        }
        buf.extend_from_slice(available);
        reader.consume(chunk_len);
    }

    // Strip UTF-8 BOM if emitted on the very first line and trim trailing CR/LF
    let slice = buf.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&buf);
    let text = std::str::from_utf8(slice)
        .map_err(|_| "PowerShell 沙箱响应帧包含无效 UTF-8。".to_owned())?;
    Ok(Some(text.trim_end_matches(['\r', '\n']).to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_accept_complete_utf8_frames_within_the_byte_limit() {
        for line in [&b"{}"[..], b"\xff\n", b"1234\n"] {
            assert!(read_bounded_json_line(&mut BufReader::new(line), 4).is_err());
        }
        let mut reader = BufReader::with_capacity(1, &b"{}\r\n"[..]);
        assert_eq!(
            read_bounded_json_line(&mut reader, 4).unwrap().as_deref(),
            Some("{}")
        );
        assert!(read_bounded_json_line(&mut reader, 4).unwrap().is_none());
    }
}
