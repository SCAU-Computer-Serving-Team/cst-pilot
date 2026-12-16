use std::ffi::OsString;
use std::fs;
#[cfg(windows)]
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use cst_os::{
    ProcessIdentity, ProcessTokenInfo, current_process_token_info, is_reparse_or_symlink,
    normalize_canonical_path_for_hash, query_process_image_path, query_process_token_info,
    read_discovery_file, strip_windows_verbatim_prefix, system_directory, windows_directory,
};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::error::ClientError;
use crate::http::AppHttpClient;

pub type TokenQueryFn = Arc<dyn Fn(u32) -> Result<Option<ProcessTokenInfo>, String> + Send + Sync>;
pub type CurrentTokenFn = Arc<dyn Fn() -> Result<ProcessTokenInfo, String> + Send + Sync>;

#[derive(Clone)]
pub struct BootstrapOptions {
    pub require_elevation: bool,
    pub allow_uac_server_spawn: bool,
    pub fallback_unelevated_on_uac_cancel: bool,
    pub expected_desktop_exe: Option<PathBuf>,
    pub expected_server_exe: Option<PathBuf>,
    pub expected_updater_exe: Option<PathBuf>,
    pub spawn_server_if_missing: bool,
    pub server_extra_args: Vec<OsString>,
    pub updater_recovery_args: Vec<OsString>,
    pub startup_timeout: Duration,
    pub query_token_fn: TokenQueryFn,
    pub current_token_fn: CurrentTokenFn,
    pub collection_hub: Option<Arc<cst_collect::CollectionHub>>,
}

impl Default for BootstrapOptions {
    fn default() -> Self {
        Self {
            require_elevation: true,
            allow_uac_server_spawn: false,
            fallback_unelevated_on_uac_cancel: false,
            expected_desktop_exe: None,
            expected_server_exe: None,
            expected_updater_exe: None,
            spawn_server_if_missing: true,
            server_extra_args: Vec::new(),
            updater_recovery_args: Vec::new(),
            startup_timeout: Duration::from_secs(10),
            query_token_fn: Arc::new(query_process_token_info),
            current_token_fn: Arc::new(current_process_token_info),
            collection_hub: None,
        }
    }
}

impl BootstrapOptions {
    pub fn desktop_exe_for(&self, canonical_kit_root: &Path) -> PathBuf {
        self.expected_desktop_exe
            .clone()
            .unwrap_or_else(|| canonical_kit_root.join("cst-pilot.exe"))
    }

    pub fn server_exe_for(&self, canonical_kit_root: &Path) -> PathBuf {
        self.expected_server_exe
            .clone()
            .unwrap_or_else(|| canonical_kit_root.join("app").join("cst-server.exe"))
    }

    pub fn updater_exe_for(&self, canonical_kit_root: &Path) -> PathBuf {
        self.expected_updater_exe
            .clone()
            .unwrap_or_else(|| canonical_kit_root.join("app").join("cst-updater.exe"))
    }
}

pub enum DesktopInstanceOutcome {
    Acquired(DesktopInstanceGuard),
    ActivatedExisting { owner_pid: u32 },
}

/// Holds the kernel-owned desktop single-instance named pipe and listens for `"ACTIVATE"` requests.
pub struct DesktopInstanceGuard {
    pipe_address: String,
    stop: Arc<AtomicBool>,
    wakeup_rx: watch::Receiver<u64>,
    #[cfg(windows)]
    listener_thread: Option<std::thread::JoinHandle<()>>,
}

impl DesktopInstanceGuard {
    pub fn pipe_address(&self) -> &str {
        &self.pipe_address
    }

    pub fn subscribe_wakeup(&self) -> watch::Receiver<u64> {
        self.wakeup_rx.clone()
    }
}

impl Drop for DesktopInstanceGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        {
            if let Some(handle) = self.listener_thread.take() {
                let _ = handle.join();
            }
        }
    }
}

pub fn desktop_pipe_address(kit_root: &Path) -> Result<String, ClientError> {
    let normalized =
        normalize_canonical_path_for_hash(kit_root).map_err(ClientError::BootstrapFailed)?;
    let hash = Sha256::digest(normalized.as_bytes());
    Ok(format!(r"\\.\pipe\cst-pilot-desktop-{hash:x}"))
}

/// Acquires the per-kit desktop single-instance lock or wakes an already-running instance in the same user session.
pub fn acquire_or_activate_desktop_instance(
    kit_root: &Path,
    options: &BootstrapOptions,
) -> Result<DesktopInstanceOutcome, ClientError> {
    let canonical_root = canonicalize_kit_root(kit_root)?;
    let self_token = (options.current_token_fn)().map_err(ClientError::BootstrapFailed)?;
    if options.require_elevation && !options.allow_uac_server_spawn && !self_token.elevated {
        return Err(ClientError::NotElevated(
            "桌面端需要管理员权限运行，请通过 UAC 授权后启动。".into(),
        ));
    }

    let address = desktop_pipe_address(&canonical_root)?;

    #[cfg(windows)]
    {
        match try_create_first_desktop_pipe(&address) {
            Ok(first_pipe) => {
                let stop = Arc::new(AtomicBool::new(false));
                let (wakeup_tx, wakeup_rx) = watch::channel(0u64);
                let thread_stop = stop.clone();
                let listener_thread = std::thread::Builder::new()
                    .name("cst-desktop-wakeup".into())
                    .spawn(move || {
                        run_desktop_wakeup_listener(first_pipe, thread_stop, wakeup_tx);
                    })
                    .map_err(|e| {
                        ClientError::BootstrapFailed(format!("无法启动单实例唤醒监听线程：{e}"))
                    })?;

                Ok(DesktopInstanceOutcome::Acquired(DesktopInstanceGuard {
                    pipe_address: address,
                    stop,
                    wakeup_rx,
                    listener_thread: Some(listener_thread),
                }))
            }
            Err(Some(5 | 183 | 231)) => activate_existing_windows_desktop_instance(
                &canonical_root,
                &address,
                &self_token,
                options,
            ),
            Err(code) => Err(ClientError::BootstrapFailed(format!(
                "无法建立桌面端单实例命名管道锁（错误码 {code:?}）。"
            ))),
        }
    }

    #[cfg(not(windows))]
    {
        let _ = (&self_token, options);
        let (_tx, wakeup_rx) = watch::channel(0u64);
        Ok(DesktopInstanceOutcome::Acquired(DesktopInstanceGuard {
            pipe_address: address,
            stop: Arc::new(AtomicBool::new(false)),
            wakeup_rx,
        }))
    }
}

/// Checks `.state/update/transaction.json` before starting network/server connections;
/// if an interrupted upgrade journal exists, synchronously runs `cst-updater.exe --root <kit> --recover`.
pub fn recover_pending_update_transaction(
    kit_root: &Path,
    options: &BootstrapOptions,
) -> Result<bool, ClientError> {
    let canonical_root = canonicalize_kit_root(kit_root)?;
    let tx_path = canonical_root
        .join(".state")
        .join("update")
        .join("transaction.json");
    if !tx_path.exists() {
        return Ok(false);
    }

    let updater_exe = options.updater_exe_for(&canonical_root);
    if !updater_exe.is_file() || path_is_reparse_or_symlink(&updater_exe) {
        return Err(ClientError::UpgradeRecoveryFailed(
            "检测到未完成的软件升级事务，且独立更新程序缺失或无效，无法自动恢复。".into(),
        ));
    }

    let mut cmd = Command::new(&updater_exe);
    apply_portable_sanitized_env(&mut cmd, &canonical_root)?;
    configure_recovery_command(&mut cmd, &canonical_root, options);
    cmd.current_dir(&canonical_root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }

    let mut child = cmd.spawn().map_err(|e| {
        ClientError::UpgradeRecoveryFailed(format!("无法启动独立更新程序执行升级恢复：{e}"))
    })?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(ClientError::UpgradeRecoveryFailed(
                        "执行升级中断恢复超时，请检查磁盘读写状态后重试。".into(),
                    ));
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(e) => {
                return Err(ClientError::UpgradeRecoveryFailed(format!(
                    "等待升级恢复结果失败：{e}"
                )));
            }
        }
    };

    if !status.success() || tx_path.exists() {
        return Err(ClientError::UpgradeRecoveryFailed(
            "上次软件升级中断且自动回滚未完成，已停止启动以保护本地数据。".into(),
        ));
    }
    Ok(true)
}

fn configure_recovery_command(cmd: &mut Command, root: &Path, options: &BootstrapOptions) {
    cmd.arg("--root")
        .arg(root)
        .arg("--recover")
        .args(&options.updater_recovery_args);
}

#[cfg(test)]
#[test]
fn recovery_command_keeps_log_and_data_overrides_as_separate_arguments() {
    let root = Path::new("kit with spaces");
    let options = BootstrapOptions {
        server_extra_args: vec!["--offline".into()],
        updater_recovery_args: vec![
            "--data-dir".into(),
            "case data".into(),
            "--log-filter".into(),
            "warn,cst-kit=debug".into(),
        ],
        ..BootstrapOptions::default()
    };
    let mut cmd = Command::new("cst-updater.exe");
    configure_recovery_command(&mut cmd, root, &options);
    assert_eq!(
        cmd.get_args().collect::<Vec<_>>(),
        [
            "--root",
            "kit with spaces",
            "--recover",
            "--data-dir",
            "case data",
            "--log-filter",
            "warn,cst-kit=debug"
        ]
    );
}

#[derive(Debug, Clone)]
pub struct VerifiedServerEndpoint {
    pub kit_root: PathBuf,
    pub pid: u32,
    pub process_created: u64,
    pub port: u16,
    pub version: String,
    pub http: AppHttpClient,
    pub spawned_by_client: bool,
}

pub enum ServerLaunchOutcome {
    Verified(VerifiedServerEndpoint),
    Spawned(PendingServerLaunch),
}

#[cfg(all(test, windows))]
type TestUnelevatedSpawner =
    Arc<dyn Fn(&Path, &BootstrapOptions) -> Result<SpawnedServerHandle, ClientError> + Send + Sync>;

pub struct PendingServerLaunch {
    canonical_root: PathBuf,
    self_token: ProcessTokenInfo,
    options: BootstrapOptions,
    spawned: SpawnedServerHandle,
    spawned_via_uac: bool,
    deadline: Instant,
    #[cfg(all(test, windows))]
    test_unelevated_spawner: Option<TestUnelevatedSpawner>,
}

impl PendingServerLaunch {
    async fn try_degrade_mismatched_uac_child(&mut self) -> Result<bool, ClientError> {
        if !self.spawned_via_uac || !self.options.fallback_unelevated_on_uac_cancel {
            return Ok(false);
        }
        let Some(spawned_pid) = self.spawned.pid() else {
            return Ok(false);
        };
        let Some(record) = read_discovery_file(&self.canonical_root) else {
            return Ok(false);
        };
        // Only touch the exact child process spawned by this UAC launch; never terminate an
        // unrelated pre-existing cross-session server (P1-10).
        if record.pid != spawned_pid {
            return Ok(false);
        }

        if let Some(hub) = &self.options.collection_hub {
            cst_collect::emit_collected!(
                hub,
                cst_collect::EventDomain::Client,
                cst_collect::SeverityLevel::Warn,
                "client.uac_elevation",
                format!(
                    "UAC 授权拉起的后台服务（PID {spawned_pid}）属于其他登录账号，正在安全停止并降级为当前用户普通权限运行"
                ) => |d| d.with_attributes(cst_collect::CollectedPayload::client(
                    cst_collect::ClientAttributes {
                        elevation_result: Some("other_account_degraded".to_owned()),
                        server_pid: Some(spawned_pid),
                        ..Default::default()
                    },
                ))
            );
        }

        // 1. Prefer cooperative HTTP shutdown via the discovery record token after verifying
        // `/api/health` belongs to this exact PID and kit root (Medium IL cannot TerminateProcess
        // a different-account High IL child).
        if let Ok(http) = AppHttpClient::new(record.port, record.token.clone())
            && let Ok(health) = http.health(Duration::from_millis(800)).await
        {
            let root_matches = health.kit_root.as_deref().is_none_or(|reported| {
                let expected = normalize_canonical_path_for_hash(&self.canonical_root).ok();
                let actual = Path::new(reported)
                    .canonicalize()
                    .ok()
                    .and_then(|p| normalize_canonical_path_for_hash(&p).ok())
                    .or_else(|| normalize_canonical_path_for_hash(Path::new(reported)).ok());
                expected.is_some() && expected == actual
            });
            if health.pid == Some(spawned_pid) && root_matches {
                let _ = http.lifecycle_exit(Duration::from_secs(2)).await;
            }
        }

        let stop_deadline = Instant::now() + Duration::from_secs(2);
        let mut exited = self.spawned.try_exited().is_some();
        while !exited && Instant::now() < stop_deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
            exited = self.spawned.try_exited().is_some();
        }
        if !exited {
            self.spawned.terminate_best_effort();
            let kill_deadline = Instant::now() + Duration::from_millis(500);
            while !exited && Instant::now() < kill_deadline {
                tokio::time::sleep(Duration::from_millis(20)).await;
                exited = self.spawned.try_exited().is_some();
            }
        }
        if !exited {
            return Ok(false);
        }

        if let Ok(_lock) = cst_os::ServerInstanceLock::acquire(&self.canonical_root) {
            cst_os::cleanup_discovery_file(&self.canonical_root, spawned_pid, record.port);
        }

        self.options.require_elevation = false;
        self.spawned_via_uac = false;
        let server_exe = self.options.server_exe_for(&self.canonical_root);
        #[cfg(all(test, windows))]
        let next_handle = if let Some(spawner) = &self.test_unelevated_spawner {
            spawner(&self.canonical_root, &self.options)?
        } else {
            spawn_direct_server_process(&server_exe, &self.canonical_root, &self.options, true)?
        };
        #[cfg(not(all(test, windows)))]
        let next_handle =
            spawn_direct_server_process(&server_exe, &self.canonical_root, &self.options, true)?;
        self.spawned = next_handle;
        self.deadline = Instant::now() + self.options.startup_timeout;
        Ok(true)
    }

    pub async fn wait_until_ready(mut self) -> Result<VerifiedServerEndpoint, ClientError> {
        const POLL_BACKOFF_MS: &[u64] = &[5, 8, 12, 20, 35, 50];
        let mut poll_step = 0usize;

        loop {
            match probe_existing_server(&self.canonical_root, &self.self_token, &self.options).await
            {
                ProbeOutcome::Verified(mut endpoint) => {
                    endpoint.spawned_by_client = true;
                    if let Some(hub) = &self.options.collection_hub {
                        endpoint.http = endpoint.http.with_collection_hub(hub.clone());
                        cst_collect::emit_collected!(
                            hub,
                            cst_collect::EventDomain::Client,
                            cst_collect::SeverityLevel::Info,
                            "client.server_spawned",
                            "本机后台服务拉起并完成双向身份校验" => |d| d.with_attributes(
                                cst_collect::CollectedPayload::client(cst_collect::ClientAttributes {
                                    server_port: Some(endpoint.port),
                                    server_pid: Some(endpoint.pid),
                                    spawned_by_client: Some(true),
                                    ..Default::default()
                                })
                            )
                        );
                    }
                    return Ok(endpoint);
                }
                ProbeOutcome::Fatal(err @ ClientError::CrossSessionInstance(_)) => {
                    if self.try_degrade_mismatched_uac_child().await? {
                        poll_step = 0;
                        continue;
                    }
                    return Err(err);
                }
                ProbeOutcome::Fatal(err) => return Err(err),
                ProbeOutcome::Stopping(_) | ProbeOutcome::AbsentOrStale => {}
            }

            if let Some(exit_desc) = self.spawned.try_exited() {
                // One final probe in case another paired instance won the race cleanly
                if let ProbeOutcome::Verified(endpoint) =
                    probe_existing_server(&self.canonical_root, &self.self_token, &self.options)
                        .await
                {
                    return Ok(endpoint);
                }
                return Err(ClientError::BootstrapFailed(format!(
                    "后台服务进程提前退出（{exit_desc}）。"
                )));
            }

            if Instant::now() >= self.deadline {
                self.spawned.terminate_best_effort();
                return Err(ClientError::BootstrapFailed(
                    "等待本机后台服务就绪超时（10 秒）。".into(),
                ));
            }

            let delay_ms = POLL_BACKOFF_MS[poll_step.min(POLL_BACKOFF_MS.len() - 1)];
            poll_step += 1;
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
    }
}

/// Discovers and bidirectionally verifies `.state/server.json` + Win32 process/token + `GET /api/health`,
/// or spawns `<kit_root>/cst-server.exe` (`CREATE_NO_WINDOW`) and returns immediately after spawn
/// (including right after UAC approval) so the caller can overlap GPU/window init with server boot.
pub async fn probe_or_spawn_server(
    kit_root: &Path,
    options: &BootstrapOptions,
) -> Result<ServerLaunchOutcome, ClientError> {
    let canonical_root = canonicalize_kit_root(kit_root)?;
    let self_token = (options.current_token_fn)().map_err(ClientError::BootstrapFailed)?;
    if options.require_elevation && !options.allow_uac_server_spawn && !self_token.elevated {
        return Err(ClientError::NotElevated(
            "桌面端需要管理员权限运行，请通过 UAC 授权后启动。".into(),
        ));
    }

    // Step 1: Probe existing `server.json` if present
    match probe_existing_server(&canonical_root, &self_token, options).await {
        ProbeOutcome::Verified(mut endpoint) => {
            if let Some(hub) = &options.collection_hub {
                endpoint.http = endpoint.http.with_collection_hub(hub.clone());
                cst_collect::emit_collected!(
                    hub,
                    cst_collect::EventDomain::Client,
                    cst_collect::SeverityLevel::Info,
                    "client.discovery_checked",
                    "复用已运行的本机后台服务" => |d| d.with_attributes(
                        cst_collect::CollectedPayload::client(cst_collect::ClientAttributes {
                            discovery_outcome: Some("reused_verified".to_owned()),
                            server_port: Some(endpoint.port),
                            server_pid: Some(endpoint.pid),
                            spawned_by_client: Some(false),
                            ..Default::default()
                        })
                    )
                );
            }
            return Ok(ServerLaunchOutcome::Verified(endpoint));
        }
        ProbeOutcome::Fatal(err) => {
            if let Some(hub) = &options.collection_hub {
                cst_collect::emit_collected!(
                    hub,
                    cst_collect::EventDomain::Client,
                    cst_collect::SeverityLevel::Error,
                    "client.discovery_checked",
                    format!("本机服务发现校验拒绝：{err}") => |d| d
                        .with_attributes(cst_collect::CollectedPayload::client(
                            cst_collect::ClientAttributes {
                                discovery_outcome: Some("rejected".to_owned()),
                                ..Default::default()
                            },
                        ))
                        .with_error(cst_collect::ErrorDetail::new("discovery_rejected", err.to_string()))
                );
            }
            return Err(err);
        }
        ProbeOutcome::Stopping(old_pid) => {
            // Wait up to 3s for the shutting-down server to release `ServerInstanceLock`
            let wait_deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < wait_deadline && cst_os::is_process_alive(old_pid) {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
        ProbeOutcome::AbsentOrStale => {
            if let Some(hub) = &options.collection_hub {
                cst_collect::emit_collected!(
                    hub,
                    cst_collect::EventDomain::Client,
                    cst_collect::SeverityLevel::Debug,
                    "client.discovery_checked",
                    "未发现运行中的后台服务，准备拉起新进程" => |d| d.with_attributes(
                        cst_collect::CollectedPayload::client(cst_collect::ClientAttributes {
                            discovery_outcome: Some("absent_or_stale".to_owned()),
                            ..Default::default()
                        })
                    )
                );
            }
        }
    }

    if !options.spawn_server_if_missing {
        return Err(ClientError::Disconnected("本机后台服务未运行。".into()));
    }

    // Step 2: Spawn `<kit_root>/cst-server.exe` (via UAC `runas` when desktop runs at Medium IL,
    // or direct `CREATE_NO_WINDOW` child when already elevated / elevation not required).
    let server_exe = options.server_exe_for(&canonical_root);
    if !server_exe.is_file() || path_is_reparse_or_symlink(&server_exe) {
        return Err(ClientError::BootstrapFailed(format!(
            "未找到有效的后台服务可执行文件：{}",
            server_exe.display()
        )));
    }

    let mut effective_options = options.clone();
    let (spawned, spawned_via_uac) = if effective_options.require_elevation && !self_token.elevated
    {
        match spawn_elevated_server_via_uac(
            &server_exe,
            &canonical_root,
            &effective_options.server_extra_args,
        ) {
            Ok(h) => {
                if let Some(hub) = &effective_options.collection_hub {
                    cst_collect::emit_collected!(
                        hub,
                        cst_collect::EventDomain::Client,
                        cst_collect::SeverityLevel::Info,
                        "client.uac_elevation",
                        "已通过 UAC 授权拉起后台诊断服务" => |d| d.with_attributes(
                            cst_collect::CollectedPayload::client(cst_collect::ClientAttributes {
                                elevation_result: Some("granted".to_owned()),
                                ..Default::default()
                            })
                        )
                    );
                }
                (h, true)
            }
            Err(err) => {
                if let Some(hub) = &effective_options.collection_hub {
                    cst_collect::emit_collected!(
                        hub,
                        cst_collect::EventDomain::Client,
                        cst_collect::SeverityLevel::Warn,
                        "client.uac_elevation",
                        format!("UAC 提权拉起失败或已取消：{err}") => |d| d
                            .with_attributes(cst_collect::CollectedPayload::client(
                                cst_collect::ClientAttributes {
                                    elevation_result: Some("cancelled_or_failed".to_owned()),
                                    ..Default::default()
                                },
                            ))
                            .with_error(cst_collect::ErrorDetail::new("uac_failed", err.to_string()))
                    );
                }
                if !effective_options.fallback_unelevated_on_uac_cancel {
                    return Err(err);
                }
                effective_options.require_elevation = false;
                let handle = spawn_direct_server_process(
                    &server_exe,
                    &canonical_root,
                    &effective_options,
                    true,
                )?;
                (handle, false)
            }
        }
    } else {
        let handle =
            spawn_direct_server_process(&server_exe, &canonical_root, &effective_options, false)?;
        (handle, false)
    };

    Ok(ServerLaunchOutcome::Spawned(PendingServerLaunch {
        canonical_root,
        self_token,
        options: effective_options,
        spawned,
        spawned_via_uac,
        deadline: Instant::now() + options.startup_timeout,
        #[cfg(all(test, windows))]
        test_unelevated_spawner: None,
    }))
}

fn spawn_direct_server_process(
    server_exe: &Path,
    canonical_root: &Path,
    options: &BootstrapOptions,
    allow_unelevated: bool,
) -> Result<SpawnedServerHandle, ClientError> {
    let mut cmd = Command::new(server_exe);
    apply_portable_sanitized_env(&mut cmd, canonical_root)?;
    if allow_unelevated {
        cmd.env("CST_ALLOW_UNELEVATED", "1");
    }
    if cfg!(test) || cst_os::global_hotkey_opt_out() {
        cmd.env("CST_DISABLE_GLOBAL_HOTKEYS", "1");
    }
    if cst_os::runbook_exec_opt_out() {
        cmd.env("CST_DISABLE_RUNBOOK_EXEC", "1");
    }
    cmd.args(&options.server_extra_args)
        .current_dir(canonical_root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW (0x0800_0000) | CREATE_NEW_PROCESS_GROUP (0x0000_0200)
        cmd.creation_flags(0x0800_0200);
    }
    let child = cmd.spawn().map_err(|e| {
        ClientError::BootstrapFailed(if allow_unelevated {
            format!("无法以降级普通权限启动本机后台服务 cst-server.exe：{e}")
        } else {
            format!("无法启动本机后台服务 cst-server.exe：{e}")
        })
    })?;
    Ok(SpawnedServerHandle::Direct(child))
}

/// Discovers and bidirectionally verifies `.state/server.json` + Win32 process/token + `GET /api/health`,
/// or spawns `<kit_root>/cst-server.exe` (`CREATE_NO_WINDOW`) with a sanitized environment whitelist.
pub async fn ensure_server_running(
    kit_root: &Path,
    options: &BootstrapOptions,
) -> Result<VerifiedServerEndpoint, ClientError> {
    match probe_or_spawn_server(kit_root, options).await? {
        ServerLaunchOutcome::Verified(endpoint) => Ok(endpoint),
        ServerLaunchOutcome::Spawned(pending) => pending.wait_until_ready().await,
    }
}

enum SpawnedServerHandle {
    Direct(std::process::Child),
    #[cfg(windows)]
    Elevated(std::os::windows::io::OwnedHandle),
    #[cfg(all(test, windows))]
    Mock {
        pid: u32,
        exited: Arc<AtomicBool>,
        terminated: Arc<AtomicBool>,
    },
}

impl SpawnedServerHandle {
    fn pid(&self) -> Option<u32> {
        match self {
            Self::Direct(child) => Some(child.id()),
            #[cfg(windows)]
            Self::Elevated(handle) => {
                use std::os::windows::io::AsRawHandle;
                use windows::Win32::{Foundation::HANDLE, System::Threading::GetProcessId};
                // SAFETY: `handle` owns a live process handle returned by `ShellExecuteExW`.
                let pid = unsafe { GetProcessId(HANDLE(handle.as_raw_handle())) };
                (pid != 0).then_some(pid)
            }
            #[cfg(all(test, windows))]
            Self::Mock { pid, .. } => Some(*pid),
        }
    }

    fn try_exited(&mut self) -> Option<String> {
        match self {
            Self::Direct(child) => child
                .try_wait()
                .ok()
                .flatten()
                .map(|st| format!("状态码：{st}")),
            #[cfg(windows)]
            Self::Elevated(handle) => {
                use std::os::windows::io::AsRawHandle;
                use windows::Win32::{
                    Foundation::{HANDLE, WAIT_OBJECT_0},
                    System::Threading::{GetExitCodeProcess, WaitForSingleObject},
                };
                let raw = HANDLE(handle.as_raw_handle());
                // SAFETY: The elevated child handle is still owned and is valid for a process wait.
                if unsafe { WaitForSingleObject(raw, 0) } == WAIT_OBJECT_0 {
                    let mut code = 0u32;
                    // SAFETY: The process handle remains live and the exit-code slot is writable.
                    let _ = unsafe { GetExitCodeProcess(raw, &mut code) };
                    Some(format!("退出码：{code}"))
                } else {
                    None
                }
            }
            #[cfg(all(test, windows))]
            Self::Mock { exited, .. } => exited
                .load(Ordering::SeqCst)
                .then(|| "模拟退出码：0".to_owned()),
        }
    }

    fn terminate_best_effort(&mut self) {
        match self {
            Self::Direct(child) => {
                let _ = child.kill();
                let _ = child.wait();
            }
            #[cfg(windows)]
            Self::Elevated(handle) => {
                use std::os::windows::io::AsRawHandle;
                use windows::Win32::{Foundation::HANDLE, System::Threading::TerminateProcess};
                // SAFETY: `handle` owns the elevated child process handle returned by ShellExecuteExW.
                let _ = unsafe { TerminateProcess(HANDLE(handle.as_raw_handle()), 1) };
            }
            #[cfg(all(test, windows))]
            Self::Mock {
                exited, terminated, ..
            } => {
                terminated.store(true, Ordering::SeqCst);
                exited.store(true, Ordering::SeqCst);
            }
        }
    }
}

fn spawn_elevated_server_via_uac(
    server_exe: &Path,
    canonical_root: &Path,
    extra_args: &[OsString],
) -> Result<SpawnedServerHandle, ClientError> {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use windows::Win32::UI::Shell::{
            SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
        };
        use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
        use windows::core::PCWSTR;

        fn quote_win32_arg(value: &OsStr) -> OsString {
            let mut out = vec![b'"' as u16];
            let mut slashes = 0usize;
            for unit in value.encode_wide() {
                if unit == b'\\' as u16 {
                    slashes += 1;
                    continue;
                }
                let repeat = if unit == b'"' as u16 {
                    slashes * 2 + 1
                } else {
                    slashes
                };
                out.extend(std::iter::repeat_n(b'\\' as u16, repeat));
                slashes = 0;
                out.push(unit);
            }
            out.extend(std::iter::repeat_n(b'\\' as u16, slashes * 2));
            out.push(b'"' as u16);
            OsString::from_wide(&out)
        }

        let clean_root = strip_windows_verbatim_prefix(canonical_root);
        let clean_exe = strip_windows_verbatim_prefix(server_exe);

        let mut params = OsString::new();
        params.push(quote_win32_arg(OsStr::new("--sanitize-env")));
        if (cfg!(test) || cst_os::global_hotkey_opt_out())
            && !extra_args.iter().any(|a| a == "--disable-global-hotkeys")
        {
            params.push(" --disable-global-hotkeys");
        }
        if cst_os::runbook_exec_opt_out()
            && !extra_args.iter().any(|a| a == "--disable-runbook-exec")
        {
            params.push(" --disable-runbook-exec");
        }
        params.push(" ");
        if cst_os::is_offline_env_enabled() {
            params.push(quote_win32_arg(OsStr::new("--offline")));
        } else {
            params.push(quote_win32_arg(OsStr::new("--online")));
        }
        params.push(" ");
        params.push(quote_win32_arg(OsStr::new("--kit-root")));
        params.push(" ");
        params.push(quote_win32_arg(clean_root.as_os_str()));
        if let Ok(explicit_data) = std::env::var("CST_PILOT_DATA_DIR") {
            let trimmed = explicit_data.trim();
            if !trimmed.is_empty() {
                params.push(" ");
                params.push(quote_win32_arg(OsStr::new("--data-dir")));
                params.push(" ");
                params.push(quote_win32_arg(OsStr::new(trimmed)));
            }
        }
        if let Ok(explicit_log) = std::env::var("CST_LOG") {
            let trimmed = explicit_log.trim();
            if !trimmed.is_empty() {
                params.push(" ");
                params.push(quote_win32_arg(OsStr::new("--log-filter")));
                params.push(" ");
                params.push(quote_win32_arg(OsStr::new(trimmed)));
            }
        }
        for arg in extra_args {
            params.push(" ");
            params.push(quote_win32_arg(arg));
        }

        let verb_w: Vec<u16> = OsStr::new("runas").encode_wide().chain([0]).collect();
        let file_w: Vec<u16> = clean_exe.as_os_str().encode_wide().chain([0]).collect();
        let params_w: Vec<u16> = params.as_os_str().encode_wide().chain([0]).collect();
        let dir_w: Vec<u16> = clean_root.as_os_str().encode_wide().chain([0]).collect();

        let mut sei = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS,
            lpVerb: PCWSTR(verb_w.as_ptr()),
            lpFile: PCWSTR(file_w.as_ptr()),
            lpParameters: PCWSTR(params_w.as_ptr()),
            lpDirectory: PCWSTR(dir_w.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };

        // SAFETY: The initialized record has the correct size; all UTF-16 pointers stay valid throughout the call.
        unsafe { ShellExecuteExW(&mut sei) }.map_err(|_| {
            ClientError::NotElevated(
                "需要管理员权限以运行后台诊断服务，UAC 授权已取消。".to_owned(),
            )
        })?;

        if sei.hProcess.is_invalid() {
            return Err(ClientError::BootstrapFailed(
                "后台诊断服务 UAC 启动未返回有效进程句柄。".to_owned(),
            ));
        }
        // SAFETY: SEE_MASK_NOCLOSEPROCESS returned a valid handle whose ownership is transferred here.
        Ok(SpawnedServerHandle::Elevated(unsafe {
            OwnedHandle::from_raw_handle(sei.hProcess.0)
        }))
    }

    #[cfg(not(windows))]
    {
        let _ = (server_exe, canonical_root, extra_args);
        Err(ClientError::NotElevated(
            "桌面端需要管理员权限运行。".into(),
        ))
    }
}

enum ProbeOutcome {
    Verified(VerifiedServerEndpoint),
    Stopping(u32),
    AbsentOrStale,
    Fatal(ClientError),
}

async fn probe_existing_server(
    canonical_root: &Path,
    self_token: &ProcessTokenInfo,
    options: &BootstrapOptions,
) -> ProbeOutcome {
    let Some(record) = read_discovery_file(canonical_root) else {
        return ProbeOutcome::AbsentOrStale;
    };

    let proc_identity = match ProcessIdentity::capture(record.pid) {
        Ok(Some(id)) => id,
        Ok(None) => return ProbeOutcome::AbsentOrStale,
        Err(_) => {
            return ProbeOutcome::Fatal(ClientError::CrossSessionInstance(
                "检测到其他用户或受限会话的后台服务实例正在运行，请先关闭旧实例。".into(),
            ));
        }
    };

    let expected_server = match options.server_exe_for(canonical_root).canonicalize() {
        Ok(p) => strip_windows_verbatim_prefix(&p),
        Err(_) => strip_windows_verbatim_prefix(&options.server_exe_for(canonical_root)),
    };
    let actual_image = match query_process_image_path(record.pid) {
        Ok(Some(img)) => img
            .canonicalize()
            .map(|p| strip_windows_verbatim_prefix(&p))
            .unwrap_or_else(|_| strip_windows_verbatim_prefix(&img)),
        Ok(None) => return ProbeOutcome::AbsentOrStale,
        Err(msg) => return ProbeOutcome::Fatal(ClientError::InvalidServerIdentity(msg)),
    };
    if !paths_equal_windows_ci(&actual_image, &expected_server) {
        // Stale PID reused by an unrelated OS process? Wait: check if `ServerInstanceLock` is actually held!
        // If `ServerInstanceLock` can be acquired, `.state/server.json` is merely a stale leftover from a crash + PID reuse!
        if cst_os::ServerInstanceLock::acquire(canonical_root).is_ok() {
            return ProbeOutcome::AbsentOrStale;
        }
        return ProbeOutcome::Fatal(ClientError::InvalidServerIdentity(
            "后台服务可执行文件路径与当前工具包目录不符，拒绝建立连接。".into(),
        ));
    }

    let server_token_info = match (options.query_token_fn)(record.pid) {
        Ok(Some(info)) => info,
        Ok(None) => return ProbeOutcome::AbsentOrStale,
        Err(_) => {
            return ProbeOutcome::Fatal(ClientError::CrossSessionInstance(
                "无法核验后台服务进程的登录会话令牌，请关闭残留进程后重试。".into(),
            ));
        }
    };

    if !self_token.same_user_and_session(&server_token_info) {
        return ProbeOutcome::Fatal(ClientError::CrossSessionInstance(
            "当前工具包目录已有另一登录会话的后台服务正在运行，请先在对应会话中退出。".into(),
        ));
    }

    if options.require_elevation
        && !options.fallback_unelevated_on_uac_cancel
        && !server_token_info.elevated
    {
        return ProbeOutcome::Fatal(ClientError::PrivilegeMismatch(
            "检测到未提权的残留后台服务进程正在运行，请先安全关闭旧后台服务后再重新打开。".into(),
        ));
    }

    let http = match AppHttpClient::new(record.port, record.token.clone()) {
        Ok(c) => c,
        Err(e) => return ProbeOutcome::Fatal(e),
    };
    let health = match http.health(Duration::from_millis(800)).await {
        Ok(h) => h,
        Err(ClientError::Unauthorized(_)) => {
            if cst_os::ServerInstanceLock::acquire(canonical_root).is_ok() {
                return ProbeOutcome::AbsentOrStale;
            }
            return ProbeOutcome::Fatal(ClientError::InvalidServerIdentity(
                "后台服务访问令牌校验失败，请关闭残留后台进程后重新启动。".into(),
            ));
        }
        Err(_) => return ProbeOutcome::AbsentOrStale,
    };

    if !health.connected
        || health.pid != Some(record.pid)
        || health.process_created != Some(proc_identity.created)
    {
        return ProbeOutcome::Fatal(ClientError::InvalidServerIdentity(
            "后台服务进程身份与健康检查回执不一致，拒绝复用连接。".into(),
        ));
    }

    let expected_norm = match normalize_canonical_path_for_hash(canonical_root) {
        Ok(s) => s,
        Err(e) => return ProbeOutcome::Fatal(ClientError::BootstrapFailed(e)),
    };
    let reported_norm = health
        .kit_root
        .as_deref()
        .and_then(|s| normalize_canonical_path_for_hash(Path::new(s)).ok());
    if reported_norm.as_deref() != Some(expected_norm.as_str()) {
        return ProbeOutcome::Fatal(ClientError::InvalidServerIdentity(
            "后台服务报告的工具包目录与当前程序不一致。".into(),
        ));
    }

    // If caller explicitly passed `--data-dir <path>` in `server_extra_args`, verify the running
    // server uses the same normalized `dataDir` before reusing it (`P1-08`).
    if let Some(requested_data_dir) = extract_data_dir_override(&options.server_extra_args)
        && let Some(ref reported_data_dir) = health.data_dir
    {
        let expected_data_norm = normalize_canonical_path_for_hash(&requested_data_dir).ok();
        let actual_data_norm = normalize_canonical_path_for_hash(Path::new(reported_data_dir)).ok();
        if let (Some(exp), Some(act)) = (expected_data_norm, actual_data_norm)
            && exp != act
        {
            return ProbeOutcome::Fatal(ClientError::InvalidServerIdentity(
                "当前工具包已有运行中的后台服务使用不同的 --data-dir 数据目录，请先关闭旧服务后重试。"
                    .into(),
            ));
        }
    }

    if health.elevated != Some(server_token_info.elevated) {
        return ProbeOutcome::Fatal(ClientError::PrivilegeMismatch(
            "后台服务报告的管理员提权状态不满足桌面端要求，请关闭旧后台后重开。".into(),
        ));
    }

    if health.stopping {
        return ProbeOutcome::Stopping(record.pid);
    }
    let expected_version = fs::read_to_string(canonical_root.join("VERSION"))
        .ok()
        .and_then(|text| text.trim().strip_prefix("cst-pilot ").map(str::to_owned));
    let Some(version) = health.version.filter(|reported| {
        !reported.is_empty()
            && expected_version
                .as_ref()
                .is_none_or(|expected| reported == expected)
    }) else {
        return ProbeOutcome::Fatal(ClientError::InvalidServerIdentity(
            "后台服务版本与工具包 VERSION 不一致，拒绝复用连接。".into(),
        ));
    };

    ProbeOutcome::Verified(VerifiedServerEndpoint {
        kit_root: strip_windows_verbatim_prefix(canonical_root),
        pid: record.pid,
        process_created: proc_identity.created,
        port: record.port,
        version,
        http,
        spawned_by_client: false,
    })
}

fn extract_data_dir_override(extra_args: &[OsString]) -> Option<PathBuf> {
    let mut idx = 0usize;
    while idx < extra_args.len() {
        if extra_args[idx] == "--data-dir" && idx + 1 < extra_args.len() {
            return Some(PathBuf::from(&extra_args[idx + 1]));
        }
        idx += 1;
    }
    None
}

/// Applies the strict portable environment whitelist to `app/cst-server.exe` / `app/cst-updater.exe`:
/// - `SystemRoot` / `WINDIR` / `ComSpec` resolved via trusted Win32 APIs (`GetWindowsDirectoryW` / `GetSystemDirectoryW`)
/// - `TEMP` / `TMP` redirected to `<kit_root>/.state/tmp`
/// - `CST_PILOT_ROOT` = `<kit_root>`, propagating `CST_OFFLINE` = `1` only when caller requested offline mode
/// - Strips untrusted `PATH`, `PI_*`, `*_API_KEY`, `HTTP_PROXY`, `CST_EXPORT_BROWSER`, `CHROME_PATH`, etc.
pub fn apply_portable_sanitized_env(
    cmd: &mut Command,
    canonical_kit_root: &Path,
) -> Result<(), ClientError> {
    let clean_root = strip_windows_verbatim_prefix(canonical_kit_root);
    let tmp_dir = clean_root.join(".state").join("tmp");
    fs::create_dir_all(&tmp_dir).map_err(|e| {
        ClientError::BootstrapFailed(format!(
            "无法创建便携运行临时目录 {}：{e}",
            tmp_dir.display()
        ))
    })?;

    let win_dir = windows_directory().map_err(ClientError::BootstrapFailed)?;
    let sys_dir = system_directory().map_err(ClientError::BootstrapFailed)?;

    let mut path_entries = Vec::with_capacity(6);
    for bundled in [clean_root.join("pwsh"), clean_root.join("bin")] {
        if bundled.is_dir() {
            path_entries.push(bundled);
        }
    }
    path_entries.extend([
        sys_dir.clone(),
        win_dir.clone(),
        sys_dir.join("Wbem"),
        sys_dir.join("WindowsPowerShell").join("v1.0"),
    ]);
    let joined_path = std::env::join_paths(path_entries)
        .map_err(|e| ClientError::BootstrapFailed(format!("组装安全 PATH 失败：{e}")))?;

    let caller_offline = cst_os::is_offline_env_enabled();
    cmd.env_clear();
    cmd.env("SystemRoot", &win_dir);
    cmd.env("WINDIR", &win_dir);
    cmd.env("ComSpec", sys_dir.join("cmd.exe"));
    cmd.env("PATH", joined_path);
    cmd.env("PATHEXT", ".COM;.EXE;.BAT;.CMD");
    cmd.env("TEMP", &tmp_dir);
    cmd.env("TMP", &tmp_dir);
    cmd.env("CST_PILOT_ROOT", &clean_root);
    if caller_offline {
        cmd.env("CST_OFFLINE", "1");
    }

    for passthrough in [
        "SYSTEMDRIVE",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "PROGRAMDATA",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "CommonProgramFiles",
        "CommonProgramFiles(x86)",
        "COMPUTERNAME",
        "USERNAME",
        "USERDOMAIN",
        "OS",
        "NUMBER_OF_PROCESSORS",
        "PROCESSOR_ARCHITECTURE",
        "CST_PILOT_DATA_DIR",
        "CST_LOG",
        "CST_ALLOW_UNELEVATED",
        "CST_DISABLE_GLOBAL_HOTKEY",
        "CST_DISABLE_GLOBAL_HOTKEYS",
        "CST_DISABLE_RUNBOOK_EXEC",
        "CST_DESKTOP_UX_PROBE",
        "CST_E2E_ISOLATED",
    ] {
        if let Some(val) = std::env::var_os(passthrough)
            && !val.is_empty()
        {
            cmd.env(passthrough, val);
        }
    }
    Ok(())
}

fn canonicalize_kit_root(kit_root: &Path) -> Result<PathBuf, ClientError> {
    if path_is_reparse_or_symlink(kit_root) {
        return Err(ClientError::BootstrapFailed(
            "工具包根目录禁止使用符号链接或目录联接。".into(),
        ));
    }
    let canonical = kit_root.canonicalize().map_err(|e| {
        ClientError::BootstrapFailed(format!("无法读取工具包根目录 {}：{e}", kit_root.display()))
    })?;
    if path_is_reparse_or_symlink(&canonical) {
        return Err(ClientError::BootstrapFailed(
            "工具包根目录禁止使用符号链接或目录联接。".into(),
        ));
    }
    Ok(canonical)
}

fn path_is_reparse_or_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| is_reparse_or_symlink(&m))
        .unwrap_or(true)
}

fn paths_equal_windows_ci(a: &Path, b: &Path) -> bool {
    let sa = strip_windows_verbatim_prefix(a)
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase();
    let sb = strip_windows_verbatim_prefix(b)
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase();
    sa == sb
}

#[cfg(windows)]
fn try_create_first_desktop_pipe(
    address: &str,
) -> Result<std::os::windows::io::OwnedHandle, Option<i32>> {
    use std::os::windows::io::FromRawHandle;
    use windows::{
        Win32::{
            Foundation::INVALID_HANDLE_VALUE,
            Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX},
            System::Pipes::{
                CreateNamedPipeW, PIPE_NOWAIT, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_TYPE_BYTE,
            },
        },
        core::PCWSTR,
    };

    let wide: Vec<u16> = address.encode_utf16().chain([0]).collect();
    // SAFETY: The pipe name is NUL-terminated and lives through the call; no security attributes are passed.
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(wide.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            256,
            256,
            500,
            None,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error().raw_os_error());
    }
    debug_assert!(!handle.0.is_null());
    // SAFETY: The invalid sentinel was rejected and this call takes ownership of the new pipe handle.
    Ok(unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle.0) })
}

#[cfg(windows)]
fn run_desktop_wakeup_listener(
    accept_handle: std::os::windows::io::OwnedHandle,
    stop: Arc<AtomicBool>,
    wakeup_tx: watch::Sender<u64>,
) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{ReadFile, WriteFile},
        System::Pipes::{ConnectNamedPipe, DisconnectNamedPipe},
    };

    let raw = HANDLE(accept_handle.as_raw_handle());
    let mut seq = 0u64;

    while !stop.load(Ordering::SeqCst) {
        // SAFETY: The listener holds the live server pipe handle, opened for non-overlapped I/O.
        let connected = match unsafe { ConnectNamedPipe(raw, None) } {
            Ok(()) => true,
            // ERROR_PIPE_CONNECTED (535 -> HRESULT 0x8007_0217)
            Err(e) if e.code().0 as u32 == 0x8007_0217 => true,
            Err(_) => false,
        };
        if !connected {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }

        if stop.load(Ordering::SeqCst) {
            // SAFETY: The listener still owns the connected server pipe handle.
            let _ = unsafe { DisconnectNamedPipe(raw) };
            break;
        }

        let deadline = Instant::now() + Duration::from_secs(1);
        let mut buf = [0u8; 9];
        let mut offset = 0;
        while !stop.load(Ordering::SeqCst) && Instant::now() < deadline && offset < buf.len() {
            let mut read = 0;
            // SAFETY: The server pipe is live and the bounded output slice and count are writable.
            match unsafe { ReadFile(raw, Some(&mut buf[offset..]), Some(&mut read), None) } {
                Ok(()) if read > 0 => offset += read as usize,
                Ok(()) => break,
                // ERROR_NO_DATA: the nonblocking pipe has no bytes to read yet.
                Err(e) if e.code().0 as u32 == 0x8007_00E8 => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
        if &buf == b"ACTIVATE\n" && !stop.load(Ordering::SeqCst) {
            seq = seq.wrapping_add(1);
            wakeup_tx.send_replace(seq);
            let mut written = 0;
            // SAFETY: The connected server pipe and the static acknowledgement buffer remain live.
            let _ = unsafe { WriteFile(raw, Some(b"OK\n"), Some(&mut written), None) };
            // Give the client a bounded chance to read the acknowledgement before disconnecting.
            while !stop.load(Ordering::SeqCst) && Instant::now() < deadline {
                let mut byte = [0];
                let mut read = 0;
                // SAFETY: The connected pipe is live and the one-byte buffer and count are writable.
                match unsafe { ReadFile(raw, Some(&mut byte), Some(&mut read), None) } {
                    Err(e) if e.code().0 as u32 == 0x8007_00E8 => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    _ => break,
                }
            }
        }
        // SAFETY: The listener still owns the server handle for the connection being disconnected.
        let _ = unsafe { DisconnectNamedPipe(raw) };
    }
}

#[cfg(windows)]
fn activate_existing_windows_desktop_instance(
    canonical_root: &Path,
    address: &str,
    self_token: &ProcessTokenInfo,
    options: &BootstrapOptions,
) -> Result<DesktopInstanceOutcome, ClientError> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows::{
        Win32::{
            Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE},
            Storage::FileSystem::{
                CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE, OPEN_EXISTING,
            },
            System::Pipes::{GetNamedPipeServerProcessId, PeekNamedPipe, WaitNamedPipeW},
        },
        core::PCWSTR,
    };

    let wide: Vec<u16> = address.encode_utf16().chain([0]).collect();
    let deadline = Instant::now() + Duration::from_secs(3);

    let client_handle: OwnedHandle = loop {
        // SAFETY: The pipe name is NUL-terminated and lives through the synchronous open.
        match unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        } {
            // SAFETY: A successful open transfers the new client pipe handle to OwnedHandle.
            Ok(h) => break unsafe { OwnedHandle::from_raw_handle(h.0) },
            Err(err) => {
                let code = err.code().0 as u32;
                // ERROR_ACCESS_DENIED (0x8007_0005) -> owned by another user / elevation context
                if code == 0x8007_0005 {
                    return Err(ClientError::CrossSessionInstance(
                        "当前工具包目录已有另一权限或登录会话的桌面实例正在运行。".into(),
                    ));
                }
                // ERROR_PIPE_BUSY (0x8007_00E7) or momentary transition -> wait and retry
                if Instant::now() >= deadline {
                    return Err(ClientError::BootstrapFailed(
                        "连接已有桌面实例唤醒通道超时。".into(),
                    ));
                }
                // SAFETY: The NUL-terminated pipe name remains live throughout the wait.
                unsafe {
                    let _ = WaitNamedPipeW(PCWSTR(wide.as_ptr()), 150);
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        }
    };

    let mut owner_pid = 0u32;
    // SAFETY: `client_handle` keeps the pipe open and the server PID slot is writable.
    unsafe { GetNamedPipeServerProcessId(HANDLE(client_handle.as_raw_handle()), &mut owner_pid) }
        .map_err(|_| ClientError::BootstrapFailed("无法查询已有桌面实例进程标识。".into()))?;

    if ProcessIdentity::capture(owner_pid)
        .map_err(ClientError::BootstrapFailed)?
        .is_none()
    {
        return Err(ClientError::BootstrapFailed(
            "已有桌面实例刚刚退出，请重新启动。".into(),
        ));
    }

    let expected_exe = options.desktop_exe_for(canonical_root);
    let actual_exe = query_process_image_path(owner_pid)
        .map_err(ClientError::InvalidServerIdentity)?
        .ok_or_else(|| ClientError::BootstrapFailed("已有桌面实例已退出，请重新启动。".into()))?;
    if !paths_equal_windows_ci(&actual_exe, &expected_exe) {
        return Err(ClientError::InvalidServerIdentity(
            "持有单实例锁的进程路径与当前工具包不符，拒绝发送唤醒请求。".into(),
        ));
    }

    let owner_token = (options.query_token_fn)(owner_pid)
        .map_err(|_| {
            ClientError::CrossSessionInstance(
                "已有其他用户登录会话的 CST Pilot 实例正在运行。".into(),
            )
        })?
        .ok_or_else(|| ClientError::BootstrapFailed("已有桌面实例已退出。".into()))?;
    if !self_token.same_user_and_session(&owner_token) {
        return Err(ClientError::CrossSessionInstance(
            "已有其他用户或远程会话的 CST Pilot 实例正在运行，请勿重复打开。".into(),
        ));
    }

    let mut file = fs::File::from(client_handle);
    file.write_all(b"ACTIVATE\n")
        .and_then(|_| file.flush())
        .map_err(|e| ClientError::BootstrapFailed(format!("发送窗口置前唤醒指令失败：{e}")))?;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        let mut available = 0;
        // SAFETY: The file keeps the pipe handle open; only the writable byte-count output is requested.
        if unsafe {
            PeekNamedPipe(
                HANDLE(file.as_raw_handle()),
                None,
                0,
                None,
                Some(&mut available),
                None,
            )
        }
        .is_err()
        {
            break;
        }
        if available >= 3 {
            let mut reply = [0; 3];
            if file.read_exact(&mut reply).is_ok() && &reply == b"OK\n" {
                return Ok(DesktopInstanceOutcome::ActivatedExisting { owner_pid });
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err(ClientError::BootstrapFailed(
        "已有桌面实例未确认唤醒请求。".into(),
    ))
}

#[cfg(all(test, windows))]
mod uac_fallback_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn mock_token(sid: &[u8], session_id: u32, logon_id: u64, elevated: bool) -> ProcessTokenInfo {
        ProcessTokenInfo {
            session_id,
            logon_id,
            user_sid: sid.to_vec(),
            elevated,
        }
    }

    async fn spawn_mock_server(
        kit_root: PathBuf,
        pid: u32,
        process_created: u64,
        token: String,
        elevated: bool,
        exited: Arc<AtomicBool>,
    ) -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    continue;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let auth_ok = req.contains(&format!("Authorization: Bearer {token}"))
                    || req.contains(&format!("authorization: Bearer {token}"));
                let (status, body) = if !auth_ok {
                    (
                        "401 Unauthorized",
                        r#"{"error":{"code":"unauthorized"}}"#.to_owned(),
                    )
                } else if req.starts_with("GET /api/health") {
                    (
                        "200 OK",
                        serde_json::json!({
                            "connected": true,
                            "stopping": false,
                            "pid": pid,
                            "processCreated": process_created,
                            "kitRoot": kit_root.to_string_lossy(),
                            "version": "test",
                            "elevated": elevated,
                        })
                        .to_string(),
                    )
                } else if req.starts_with("POST /api/lifecycle/exit") {
                    exited.store(true, Ordering::SeqCst);
                    ("200 OK", r#"{"exited":true}"#.to_owned())
                } else {
                    (
                        "404 Not Found",
                        r#"{"error":{"code":"not_found"}}"#.to_owned(),
                    )
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                if exited.load(Ordering::SeqCst) {
                    break;
                }
            }
        });
        port
    }

    #[tokio::test]
    async fn other_admin_uac_child_is_stopped_and_degraded_to_same_user_unelevated() {
        let root = std::env::temp_dir().join(format!("cst-p1-10-other-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join(".state")).unwrap();
        let canonical = canonicalize_kit_root(&root).unwrap();
        let current_exe = std::env::current_exe().unwrap();
        let my_pid = std::process::id();
        let my_created = ProcessIdentity::capture(my_pid).unwrap().unwrap().created;

        let uac_exited = Arc::new(AtomicBool::new(false));
        let uac_terminated = Arc::new(AtomicBool::new(false));
        let uac_port = spawn_mock_server(
            canonical.clone(),
            my_pid,
            my_created,
            "tok-other-admin".into(),
            true,
            uac_exited.clone(),
        )
        .await;
        cst_os::write_discovery_file_with_timestamp(
            &canonical,
            uac_port,
            "tok-other-admin",
            "2026-01-01T00:00:00Z".into(),
        )
        .unwrap();

        let fallback_spawned = Arc::new(AtomicBool::new(false));
        let fallback_exited = Arc::new(AtomicBool::new(false));
        let fallback_port = spawn_mock_server(
            canonical.clone(),
            my_pid,
            my_created,
            "tok-same-user".into(),
            false,
            fallback_exited.clone(),
        )
        .await;

        let phase_fallback = fallback_spawned.clone();
        let self_token = mock_token(b"S-1-5-21-user-a", 1, 100, false);
        let options = BootstrapOptions {
            require_elevation: true,
            allow_uac_server_spawn: true,
            fallback_unelevated_on_uac_cancel: true,
            expected_server_exe: Some(current_exe),
            startup_timeout: Duration::from_secs(5),
            query_token_fn: Arc::new(move |_| {
                if phase_fallback.load(Ordering::SeqCst) {
                    Ok(Some(mock_token(b"S-1-5-21-user-a", 1, 100, false)))
                } else {
                    Ok(Some(mock_token(b"S-1-5-21-admin-b", 1, 200, true)))
                }
            }),
            current_token_fn: Arc::new({
                let t = self_token.clone();
                move || Ok(t.clone())
            }),
            ..BootstrapOptions::default()
        };

        let fallback_spawned_cb = fallback_spawned.clone();
        let fallback_exited_cb = fallback_exited.clone();
        let pending = PendingServerLaunch {
            canonical_root: canonical.clone(),
            self_token,
            options,
            spawned: SpawnedServerHandle::Mock {
                pid: my_pid,
                exited: uac_exited.clone(),
                terminated: uac_terminated.clone(),
            },
            spawned_via_uac: true,
            deadline: Instant::now() + Duration::from_secs(5),
            test_unelevated_spawner: Some(Arc::new(move |kit, opts| {
                assert!(!opts.require_elevation);
                fallback_spawned_cb.store(true, Ordering::SeqCst);
                cst_os::write_discovery_file_with_timestamp(
                    kit,
                    fallback_port,
                    "tok-same-user",
                    "2026-01-01T00:00:01Z".into(),
                )
                .unwrap();
                Ok(SpawnedServerHandle::Mock {
                    pid: my_pid,
                    exited: fallback_exited_cb.clone(),
                    terminated: Arc::new(AtomicBool::new(false)),
                })
            })),
        };

        let endpoint = pending
            .wait_until_ready()
            .await
            .expect("should degrade cleanly");
        assert!(
            uac_exited.load(Ordering::SeqCst),
            "other-account UAC child must be stopped"
        );
        assert!(
            !uac_terminated.load(Ordering::SeqCst),
            "cooperative /api/lifecycle/exit should stop child without force-kill"
        );
        assert!(
            fallback_spawned.load(Ordering::SeqCst),
            "unelevated same-user server must be spawned"
        );
        assert_eq!(endpoint.port, fallback_port);
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn unrelated_cross_session_server_is_not_terminated_on_uac_wait() {
        let root = std::env::temp_dir().join(format!("cst-p1-10-unrel-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join(".state")).unwrap();
        let canonical = canonicalize_kit_root(&root).unwrap();
        let current_exe = std::env::current_exe().unwrap();
        let my_pid = std::process::id();

        cst_os::write_discovery_file_with_timestamp(
            &canonical,
            45123,
            "tok-unrelated",
            "2026-01-01T00:00:00Z".into(),
        )
        .unwrap();

        let uac_exited = Arc::new(AtomicBool::new(false));
        let uac_terminated = Arc::new(AtomicBool::new(false));
        let self_token = mock_token(b"S-1-5-21-user-a", 1, 100, false);
        let options = BootstrapOptions {
            require_elevation: true,
            allow_uac_server_spawn: true,
            fallback_unelevated_on_uac_cancel: true,
            expected_server_exe: Some(current_exe),
            startup_timeout: Duration::from_secs(2),
            query_token_fn: Arc::new(|_| Ok(Some(mock_token(b"S-1-5-21-other", 2, 300, true)))),
            current_token_fn: Arc::new({
                let t = self_token.clone();
                move || Ok(t.clone())
            }),
            ..BootstrapOptions::default()
        };

        let pending = PendingServerLaunch {
            canonical_root: canonical.clone(),
            self_token,
            options,
            spawned: SpawnedServerHandle::Mock {
                pid: my_pid.wrapping_add(9999),
                exited: uac_exited.clone(),
                terminated: uac_terminated.clone(),
            },
            spawned_via_uac: true,
            deadline: Instant::now() + Duration::from_secs(2),
            test_unelevated_spawner: Some(Arc::new(|_, _| {
                panic!("must not spawn fallback for unrelated cross-session server")
            })),
        };

        let err = pending
            .wait_until_ready()
            .await
            .expect_err("unrelated cross-session server must fail cleanly");
        assert!(matches!(err, ClientError::CrossSessionInstance(_)));
        assert!(!uac_terminated.load(Ordering::SeqCst));
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn same_user_elevated_uac_child_verifies_without_degradation() {
        let root = std::env::temp_dir().join(format!("cst-p1-10-same-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join(".state")).unwrap();
        let canonical = canonicalize_kit_root(&root).unwrap();
        let current_exe = std::env::current_exe().unwrap();
        let my_pid = std::process::id();
        let my_created = ProcessIdentity::capture(my_pid).unwrap().unwrap().created;

        let exited = Arc::new(AtomicBool::new(false));
        let port = spawn_mock_server(
            canonical.clone(),
            my_pid,
            my_created,
            "tok-same-elevated".into(),
            true,
            exited.clone(),
        )
        .await;
        cst_os::write_discovery_file_with_timestamp(
            &canonical,
            port,
            "tok-same-elevated",
            "2026-01-01T00:00:00Z".into(),
        )
        .unwrap();

        let self_token = mock_token(b"S-1-5-21-user-a", 1, 100, false);
        let options = BootstrapOptions {
            require_elevation: true,
            allow_uac_server_spawn: true,
            fallback_unelevated_on_uac_cancel: true,
            expected_server_exe: Some(current_exe),
            startup_timeout: Duration::from_secs(3),
            query_token_fn: Arc::new(|_| Ok(Some(mock_token(b"S-1-5-21-user-a", 1, 101, true)))),
            current_token_fn: Arc::new({
                let t = self_token.clone();
                move || Ok(t.clone())
            }),
            ..BootstrapOptions::default()
        };

        let pending = PendingServerLaunch {
            canonical_root: canonical.clone(),
            self_token,
            options,
            spawned: SpawnedServerHandle::Mock {
                pid: my_pid,
                exited: exited.clone(),
                terminated: Arc::new(AtomicBool::new(false)),
            },
            spawned_via_uac: true,
            deadline: Instant::now() + Duration::from_secs(3),
            test_unelevated_spawner: Some(Arc::new(|_, _| {
                panic!("same-user elevated UAC child must not degrade")
            })),
        };

        let endpoint = pending.wait_until_ready().await.unwrap();
        assert_eq!(endpoint.port, port);
        assert!(!exited.load(Ordering::SeqCst));
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn unelevated_without_uac_spawn_returns_not_elevated() {
        let root = std::env::temp_dir().join(format!("cst-p1-10-deny-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let options = BootstrapOptions {
            require_elevation: true,
            allow_uac_server_spawn: false,
            fallback_unelevated_on_uac_cancel: false,
            current_token_fn: Arc::new(|| Ok(mock_token(b"S-1-5-21-user-a", 1, 100, false))),
            ..BootstrapOptions::default()
        };
        let err = probe_or_spawn_server(&root, &options)
            .await
            .err()
            .expect("must reject unelevated without UAC");
        assert!(matches!(err, ClientError::NotElevated(_)));
        let _ = fs::remove_dir_all(&root);
    }
}
