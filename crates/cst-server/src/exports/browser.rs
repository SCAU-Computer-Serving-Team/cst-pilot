#[cfg(any(windows, test))]
use std::ffi::OsString;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use chromiumoxide::browser::{Browser, BrowserConfig};
use chromiumoxide::cdp::browser_protocol::browser::BrowserContextId;
use chromiumoxide::cdp::browser_protocol::emulation::MediaFeature;
use chromiumoxide::cdp::browser_protocol::target::{
    CreateBrowserContextParams, CreateTargetParams,
};
#[cfg(windows)]
use chromiumoxide::handler::HandlerConfig;
use chromiumoxide::handler::viewport::Viewport;
use chromiumoxide::page::Page;
#[cfg(windows)]
use cst_os::UnelevatedChildOutcome;
use cst_os::UnelevatedChildProcess;
use futures_util::StreamExt;
use regex::Regex;
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::error::{ServiceError, ServiceErrorKind};

const MAX_DIAGNOSTIC_DETAIL_CHARS: usize = 400;
#[cfg(any(windows, test))]
const MAX_LAUNCH_LOG_TAIL_BYTES: usize = 4096;

#[derive(Clone)]
pub struct ExportBrowserOptions {
    pub work_dir: PathBuf,
    pub executable_path: Option<PathBuf>,
    pub idle_ms: u64,
    pub collection_hub: Option<Arc<cst_collect::CollectionHub>>,
}

impl std::fmt::Debug for ExportBrowserOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExportBrowserOptions")
            .field("work_dir", &self.work_dir)
            .field("executable_path", &self.executable_path)
            .field("idle_ms", &self.idle_ms)
            .field("has_collection_hub", &self.collection_hub.is_some())
            .finish()
    }
}

impl ExportBrowserOptions {
    pub fn new(work_dir: impl Into<PathBuf>) -> Self {
        Self {
            work_dir: work_dir.into(),
            executable_path: None,
            idle_ms: 30_000,
            collection_hub: None,
        }
    }

    pub fn with_collection_hub(mut self, hub: Arc<cst_collect::CollectionHub>) -> Self {
        self.collection_hub = Some(hub);
        self
    }
}

fn export_viewport() -> Viewport {
    Viewport {
        width: 1240,
        height: 3200,
        device_scale_factor: Some(2.0),
        emulating_mobile: false,
        is_landscape: false,
        has_touch: false,
    }
}

pub fn launch_failed_message_with_policy(allow_env_override: bool) -> &'static str {
    if allow_env_override {
        "导出浏览器无法启动，请检查浏览器版本、运行权限或 CST_EXPORT_BROWSER 路径，详细原因已写入诊断日志。"
    } else {
        "导出浏览器无法启动，请检查本机 Edge / Chrome 版本或运行权限，详细原因已写入诊断日志。"
    }
}

pub fn incompatible_browser_message_with_policy(allow_env_override: bool) -> &'static str {
    if allow_env_override {
        "导出需要 Chromium 111 或更新版本，请更新 Edge / Chrome 或设置 CST_EXPORT_BROWSER。"
    } else {
        "导出需要 Chromium 111 或更新版本，请更新本机 Microsoft Edge 或 Google Chrome。"
    }
}

fn launch_failed_error() -> ServiceError {
    ServiceError::new(
        ServiceErrorKind::Unavailable,
        "export_browser_launch_failed",
        launch_failed_message_with_policy(cfg!(debug_assertions)),
    )
}

fn incompatible_browser_error() -> ServiceError {
    ServiceError::new(
        ServiceErrorKind::Unavailable,
        "export_browser_incompatible",
        incompatible_browser_message_with_policy(cfg!(debug_assertions)),
    )
}

fn format_diagnostic_detail(raw: &str) -> String {
    let redacted = cst_collect::redact_hard_credentials(raw);
    let compact = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = compact.chars();
    let truncated: String = chars.by_ref().take(MAX_DIAGNOSTIC_DETAIL_CHARS).collect();
    if chars.next().is_some() {
        format!("{truncated}...")
    } else {
        truncated
    }
}

#[cfg(any(windows, test))]
async fn read_launch_log_tail(path: &Path) -> Option<String> {
    let bytes = tokio::fs::read(path).await.ok()?;
    if bytes.is_empty() {
        return None;
    }
    let slice = if bytes.len() > MAX_LAUNCH_LOG_TAIL_BYTES {
        &bytes[bytes.len() - MAX_LAUNCH_LOG_TAIL_BYTES..]
    } else {
        &bytes[..]
    };
    let text = String::from_utf8_lossy(slice);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

#[cfg(any(windows, test))]
fn parse_devtools_active_port(content: &str) -> Option<String> {
    let mut lines = content.lines().map(str::trim).filter(|l| !l.is_empty());
    let port: u16 = lines.next()?.parse().ok()?;
    if port == 0 {
        return None;
    }
    let ws_path = lines.next()?;
    if !ws_path.starts_with("/devtools/browser/")
        || ws_path.len() > 256
        || !ws_path
            .bytes()
            .all(|b| b.is_ascii_graphic() && !b.is_ascii_whitespace())
    {
        return None;
    }
    Some(format!("ws://127.0.0.1:{port}{ws_path}"))
}

#[cfg(any(windows, test))]
fn build_unelevated_browser_args(profile: &Path, log_file: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "--disable-background-networking",
        "--enable-features=NetworkService,NetworkServiceInProcess",
        "--disable-background-timer-throttling",
        "--disable-backgrounding-occluded-windows",
        "--disable-breakpad",
        "--disable-client-side-phishing-detection",
        "--disable-component-extensions-with-background-pages",
        "--disable-default-apps",
        "--disable-dev-shm-usage",
        "--disable-features=TranslateUI",
        "--disable-hang-monitor",
        "--disable-ipc-flooding-protection",
        "--disable-popup-blocking",
        "--disable-prompt-on-repost",
        "--disable-renderer-backgrounding",
        "--disable-sync",
        "--force-color-profile=srgb",
        "--metrics-recording-only",
        "--no-first-run",
        "--enable-automation",
        "--password-store=basic",
        "--use-mock-keychain",
        "--enable-blink-features=IdleDetection",
        "--lang=en_US",
        "--disable-component-update",
        "--remote-debugging-port=0",
        "--disable-extensions",
        "--headless=new",
        "--hide-scrollbars",
        "--mute-audio",
        "--enable-logging",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();

    let mut user_data_arg = OsString::from("--user-data-dir=");
    user_data_arg.push(profile.as_os_str());
    args.push(user_data_arg);

    let mut log_file_arg = OsString::from("--log-file=");
    log_file_arg.push(log_file.as_os_str());
    args.push(log_file_arg);

    args
}

pub fn resolve_browser_candidates(explicit: Option<&Path>) -> Result<Vec<PathBuf>, ServiceError> {
    resolve_browser_candidates_with_policy(explicit, cfg!(debug_assertions))
}

pub fn resolve_browser_candidates_with_policy(
    explicit: Option<&Path>,
    allow_env_override: bool,
) -> Result<Vec<PathBuf>, ServiceError> {
    let cst_export_browser = std::env::var("CST_EXPORT_BROWSER").ok();
    let chrome_path = std::env::var("CHROME_PATH").ok();
    let local_appdata = std::env::var("LOCALAPPDATA").ok();
    let candidates = collect_browser_candidate_paths(
        explicit,
        allow_env_override,
        cst_export_browser.as_deref(),
        chrome_path.as_deref(),
        local_appdata.as_deref(),
    );

    let found: Vec<PathBuf> = candidates.into_iter().filter(|p| p.exists()).collect();
    if found.is_empty() {
        return Err(ServiceError::new(
            ServiceErrorKind::Unavailable,
            "export_browser_missing",
            "导出需要本机已安装的 Microsoft Edge 或 Google Chrome。",
        ));
    }
    Ok(found)
}

pub fn collect_browser_candidate_paths(
    explicit: Option<&Path>,
    allow_env_override: bool,
    cst_export_browser: Option<&str>,
    chrome_path: Option<&str>,
    local_appdata: Option<&str>,
) -> Vec<PathBuf> {
    let configured = explicit.map(Path::to_path_buf).or_else(|| {
        if !allow_env_override {
            return None;
        }
        cst_export_browser
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                chrome_path
                    .filter(|s| !s.trim().is_empty())
                    .map(PathBuf::from)
            })
    });

    if let Some(cfg) = configured {
        vec![cfg]
    } else {
        let mut list = Vec::new();
        for reg_exe in ["chrome.exe", "msedge.exe"] {
            if let Some(reg_path) = cst_os::query_machine_app_path(reg_exe)
                && !list.contains(&reg_path)
            {
                list.push(reg_path);
            }
        }
        for fixed in [
            "C:/Program Files/Google/Chrome/Application/chrome.exe",
            "C:/Program Files (x86)/Google/Chrome/Application/chrome.exe",
            "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
            "C:/Program Files/Microsoft/Edge/Application/msedge.exe",
        ] {
            let p = PathBuf::from(fixed);
            if !list.contains(&p) {
                list.push(p);
            }
        }
        if allow_env_override
            && let Some(local_app) = local_appdata.filter(|s| !s.trim().is_empty())
        {
            let local_chrome =
                PathBuf::from(local_app).join("Google/Chrome/Application/chrome.exe");
            if !list.contains(&local_chrome) {
                list.push(local_chrome);
            }
        }
        list
    }
}

pub fn resolve_browser_executable(explicit: Option<&Path>) -> Result<PathBuf, ServiceError> {
    resolve_browser_candidates(explicit).map(|mut v| v.remove(0))
}

fn parse_chromium_major(version_product: &str) -> Option<u32> {
    static VER_RE: OnceLock<Regex> = OnceLock::new();
    let re = VER_RE.get_or_init(|| Regex::new(r"/(\d+)\.").unwrap());
    re.captures(version_product)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<u32>().ok())
}

async fn kill_process_tree(pid: Option<u32>) {
    #[cfg(windows)]
    if let Some(pid) = pid {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let taskkill = cst_os::system_directory()
            .map(|d| d.join("taskkill.exe"))
            .unwrap_or_else(|_| PathBuf::from("taskkill.exe"));
        let child = cst_os::process::with_spawn_inheritance_lock(|| {
            tokio::process::Command::new(taskkill)
                .args(["/pid", &pid.to_string(), "/t", "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
        });
        if let Ok(mut child) = child {
            let _ = child.wait().await;
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
    }
}

async fn remove_dir_retry(path: &Path) {
    for _ in 0..20 {
        if !path.exists() {
            return;
        }
        if tokio::fs::remove_dir_all(path).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let _ = fs::remove_dir_all(path);
}

pub struct BrowserLease {
    id: u64,
    browser: AsyncMutex<Browser>,
    owned_child: Mutex<Option<UnelevatedChildProcess>>,
    profile: PathBuf,
    pid: Option<u32>,
    alive: Arc<AtomicBool>,
    handler_task: Mutex<Option<JoinHandle<()>>>,
}

impl BrowserLease {
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    fn owned_child_exited(&self) -> bool {
        self.owned_child
            .lock()
            .expect("owned child lock")
            .as_ref()
            .is_some_and(UnelevatedChildProcess::has_exited)
    }

    fn terminate_owned_child(&self) {
        if let Some(child) = self.owned_child.lock().expect("owned child lock").as_ref() {
            child.terminate();
        }
    }

    pub async fn is_connected(&self) -> bool {
        if !self.alive.load(Ordering::SeqCst) {
            return false;
        }
        if self.owned_child_exited() {
            self.alive.store(false, Ordering::SeqCst);
            return false;
        }
        let mut guard = self.browser.lock().await;
        if let Ok(Some(_)) = guard.try_wait() {
            self.alive.store(false, Ordering::SeqCst);
            return false;
        }
        true
    }

    pub async fn kill_process(&self) {
        self.alive.store(false, Ordering::SeqCst);
        kill_process_tree(self.pid).await;
        self.terminate_owned_child();
        let mut guard = self.browser.lock().await;
        let _ = guard.kill().await;
    }

    async fn create_isolated_page(&self) -> Result<(BrowserContextId, Page), ServiceError> {
        let guard = self.browser.lock().await;
        let ctx_id = guard
            .create_browser_context(CreateBrowserContextParams::default())
            .await
            .map_err(|_| {
                self.alive.store(false, Ordering::SeqCst);
                ServiceError::new(
                    ServiceErrorKind::Internal,
                    "export_failed",
                    "无法创建隔离的导出浏览器环境",
                )
            })?;
        let target_params = CreateTargetParams::builder()
            .url("about:blank")
            .browser_context_id(ctx_id.clone())
            .build()
            .map_err(|_| {
                ServiceError::new(
                    ServiceErrorKind::Internal,
                    "export_failed",
                    "无法构造导出页面参数",
                )
            })?;
        match guard.new_page(target_params).await {
            Ok(page) => Ok((ctx_id, page)),
            Err(_) => {
                self.alive.store(false, Ordering::SeqCst);
                let _ = guard.dispose_browser_context(ctx_id).await;
                Err(ServiceError::new(
                    ServiceErrorKind::Internal,
                    "export_failed",
                    "无法打开导出浏览器页面",
                ))
            }
        }
    }

    async fn dispose_context(&self, ctx_id: BrowserContextId) {
        if !self.alive.load(Ordering::SeqCst) {
            return;
        }
        let guard = self.browser.lock().await;
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            guard.dispose_browser_context(ctx_id),
        )
        .await;
    }

    async fn dispose(&self) {
        self.alive.store(false, Ordering::SeqCst);
        let has_owned_child = self.owned_child.lock().expect("owned child lock").is_some();
        {
            let mut guard = self.browser.lock().await;
            let close_res = tokio::time::timeout(Duration::from_secs(5), async {
                let close_ok = guard.close().await.is_ok();
                if has_owned_child {
                    while !self.owned_child_exited() {
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                } else {
                    let _ = guard.wait().await;
                }
                close_ok
            })
            .await;
            if !matches!(close_res, Ok(true)) {
                kill_process_tree(self.pid).await;
                self.terminate_owned_child();
                let _ = guard.kill().await;
            }
        }
        let handle = self.handler_task.lock().expect("handler lock").take();
        if let Some(handle) = handle {
            handle.abort();
            let _ = handle.await;
        }
        // Release process & job handles before retrying profile removal so no handle pins files.
        let _ = self.owned_child.lock().expect("owned child lock").take();
        remove_dir_retry(&self.profile).await;
    }
}

type LaunchResultSlot = Arc<Mutex<Option<Result<Arc<BrowserLease>, ServiceError>>>>;

enum LaunchSlotState {
    Empty,
    Starting {
        id: u64,
        notify: Arc<Notify>,
        result: LaunchResultSlot,
    },
    Ready(Arc<BrowserLease>),
}

#[derive(Clone)]
pub struct ExportBrowser {
    options: ExportBrowserOptions,
    working_executable: Arc<Mutex<Option<PathBuf>>>,
    state: Arc<Mutex<LaunchSlotState>>,
    next_lease_id: Arc<AtomicUsize>,
    operations: Arc<AtomicUsize>,
    stopped: Arc<AtomicBool>,
    idle_timer: Arc<Mutex<Option<JoinHandle<()>>>>,
    retiring: Arc<AsyncMutex<Vec<JoinHandle<()>>>>,
}

impl ExportBrowser {
    pub fn new(options: ExportBrowserOptions) -> Self {
        Self {
            options,
            working_executable: Arc::new(Mutex::new(None)),
            state: Arc::new(Mutex::new(LaunchSlotState::Empty)),
            next_lease_id: Arc::new(AtomicUsize::new(1)),
            operations: Arc::new(AtomicUsize::new(0)),
            stopped: Arc::new(AtomicBool::new(false)),
            idle_timer: Arc::new(Mutex::new(None)),
            retiring: Arc::new(AsyncMutex::new(Vec::new())),
        }
    }

    fn cancel_idle_timer(&self) {
        if let Some(timer) = self.idle_timer.lock().expect("idle timer lock").take() {
            timer.abort();
        }
    }

    fn emit_browser_diagnostic(
        &self,
        level: cst_collect::SeverityLevel,
        stage: &'static str,
        mode: &str,
        executable: Option<&Path>,
        detail: &str,
    ) {
        let Some(ref hub) = self.options.collection_hub else {
            return;
        };
        let exe_label = executable
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "browser".to_owned());
        let sanitized_detail = format_diagnostic_detail(detail);
        let summary =
            format!("导出浏览器启动异常（{exe_label} / {mode} / {stage}）：{sanitized_detail}");
        cst_collect::emit_collected!(
            hub,
            cst_collect::EventDomain::Server,
            level,
            "export.browser_launch",
            summary => |d| d
                .with_attributes(cst_collect::CollectedPayload::server(
                    cst_collect::ServerAttributes {
                        export_stage: Some(stage.to_owned()),
                        ..Default::default()
                    },
                ))
                .with_error(cst_collect::ErrorDetail::with_code(
                    "export_browser_launch",
                    "export_browser",
                    stage,
                    format!("{exe_label} ({mode}): {sanitized_detail}"),
                ))
        );
    }

    async fn launch_once(&self, lease_id: u64) -> Result<Arc<BrowserLease>, ServiceError> {
        let cached = self
            .working_executable
            .lock()
            .expect("working executable lock")
            .clone();
        let mut candidates = resolve_browser_candidates(self.options.executable_path.as_deref())?;
        if let Some(ref preferred) = cached
            && let Some(pos) = candidates.iter().position(|p| p == preferred)
        {
            let p = candidates.remove(pos);
            candidates.insert(0, p);
        }
        let total_candidates = candidates.len();
        let mut last_err: Option<ServiceError> = None;
        for executable in candidates {
            match self.launch_with_executable(lease_id, &executable).await {
                Ok(lease) => {
                    *self
                        .working_executable
                        .lock()
                        .expect("working executable lock") = Some(executable);
                    return Ok(lease);
                }
                Err(err) => last_err = Some(err),
            }
        }
        self.emit_browser_diagnostic(
            cst_collect::SeverityLevel::Error,
            "all_candidates_failed",
            "exhausted",
            None,
            &format!("已尝试 {total_candidates} 个候选浏览器，均无法启动"),
        );
        Err(last_err.unwrap_or_else(launch_failed_error))
    }

    #[cfg(windows)]
    async fn connect_unelevated_browser(
        child: &UnelevatedChildProcess,
        profile: &Path,
        log_file: &Path,
        launch_timeout: Duration,
    ) -> Result<(Browser, chromiumoxide::Handler), (&'static str, String)> {
        let deadline = tokio::time::Instant::now() + launch_timeout;
        let port_file = profile.join("DevToolsActivePort");
        let ws_url = loop {
            if let Some(code) = child.try_exit_code() {
                let tail = read_launch_log_tail(log_file).await.unwrap_or_default();
                let detail = if tail.is_empty() {
                    format!("进程提前退出（退出码 0x{code:x} / {code}）")
                } else {
                    format!("进程提前退出（退出码 0x{code:x} / {code}）：{tail}")
                };
                return Err(("browser_exited_early", detail));
            }
            if let Ok(content) = tokio::fs::read_to_string(&port_file).await
                && let Some(url) = parse_devtools_active_port(&content)
            {
                break url;
            }
            if tokio::time::Instant::now() >= deadline {
                let tail = read_launch_log_tail(log_file).await.unwrap_or_default();
                let detail = if tail.is_empty() {
                    format!(
                        "等待 DevToolsActivePort 超时（{}ms）",
                        launch_timeout.as_millis()
                    )
                } else {
                    format!(
                        "等待 DevToolsActivePort 超时（{}ms）：{tail}",
                        launch_timeout.as_millis()
                    )
                };
                return Err(("launch_timeout", detail));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        };

        let handler_config = HandlerConfig {
            ignore_https_errors: true,
            ignore_invalid_messages: true,
            viewport: Some(export_viewport()),
            context_ids: Vec::new(),
            request_timeout: Duration::from_secs(30),
            request_intercept: false,
            cache_enabled: true,
        };

        loop {
            match Browser::connect_with_config(ws_url.clone(), handler_config.clone()).await {
                Ok(pair) => return Ok(pair),
                Err(err) => {
                    let connect_err = err.to_string();
                    if let Some(code) = child.try_exit_code() {
                        let tail = read_launch_log_tail(log_file).await.unwrap_or_default();
                        return Err((
                            "connect_cdp",
                            format!(
                                "连接 CDP 期间进程退出（退出码 0x{code:x} / {code}，{connect_err}）{tail}"
                            ),
                        ));
                    }
                    if tokio::time::Instant::now() >= deadline {
                        let tail = read_launch_log_tail(log_file).await.unwrap_or_default();
                        return Err((
                            "connect_cdp",
                            if tail.is_empty() {
                                format!("连接 CDP WebSocket 失败：{connect_err}")
                            } else {
                                format!("连接 CDP WebSocket 失败：{connect_err}；{tail}")
                            },
                        ));
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    }

    async fn launch_direct_browser(
        &self,
        executable: &Path,
        profile: &Path,
        no_de_elevate: bool,
        mode_label: &str,
    ) -> Result<(Browser, chromiumoxide::Handler), ServiceError> {
        let mut builder = BrowserConfig::builder()
            .chrome_executable(executable)
            .user_data_dir(profile)
            .new_headless_mode()
            .launch_timeout(Duration::from_secs(10))
            .request_timeout(Duration::from_secs(30))
            .viewport(export_viewport())
            .args(["disable-component-update"]);
        if no_de_elevate {
            builder = builder.arg("do-not-de-elevate");
        }
        let config = match builder.build() {
            Ok(c) => c,
            Err(err) => {
                self.emit_browser_diagnostic(
                    cst_collect::SeverityLevel::Warn,
                    "config_build",
                    mode_label,
                    Some(executable),
                    &err,
                );
                return Err(launch_failed_error());
            }
        };

        match Browser::launch(config).await {
            Ok(pair) => Ok(pair),
            Err(err) => {
                self.emit_browser_diagnostic(
                    cst_collect::SeverityLevel::Warn,
                    "browser_launch",
                    mode_label,
                    Some(executable),
                    &err.to_string(),
                );
                Err(launch_failed_error())
            }
        }
    }

    async fn launch_with_executable(
        &self,
        lease_id: u64,
        executable: &Path,
    ) -> Result<Arc<BrowserLease>, ServiceError> {
        if let Err(err) = tokio::fs::create_dir_all(&self.options.work_dir).await {
            self.emit_browser_diagnostic(
                cst_collect::SeverityLevel::Warn,
                "mkdir_work_dir",
                "init",
                Some(executable),
                &err.to_string(),
            );
            return Err(launch_failed_error());
        }
        let profile = self
            .options
            .work_dir
            .join(format!("browser-{}", Uuid::new_v4()));
        if let Err(err) = tokio::fs::create_dir_all(&profile).await {
            self.emit_browser_diagnostic(
                cst_collect::SeverityLevel::Warn,
                "mkdir_profile",
                "init",
                Some(executable),
                &err.to_string(),
            );
            return Err(launch_failed_error());
        }

        let canonical_exe = tokio::fs::canonicalize(executable)
            .await
            .map(|p| cst_os::strip_windows_verbatim_prefix(&p))
            .unwrap_or_else(|_| executable.to_path_buf());

        let (mut browser, mut handler, owned_child, launch_mode) = {
            #[cfg(windows)]
            {
                let log_file = profile.join("browser-launch.log");
                let launch_args = build_unelevated_browser_args(&profile, &log_file);
                match cst_os::spawn_unelevated_child(&canonical_exe, &launch_args, &profile) {
                    Ok(UnelevatedChildOutcome::Spawned(child)) => {
                        let mode = child.strategy().as_str();
                        if let Some(detail) = child.fallback_detail() {
                            self.emit_browser_diagnostic(
                                cst_collect::SeverityLevel::Debug,
                                "deelevate_strategy_fallback",
                                mode,
                                Some(&canonical_exe),
                                detail,
                            );
                        }
                        match Self::connect_unelevated_browser(
                            &child,
                            &profile,
                            &log_file,
                            Duration::from_secs(10),
                        )
                        .await
                        {
                            Ok((b, h)) => {
                                if let Some(ref hub) = self.options.collection_hub {
                                    let exe_label = canonical_exe
                                        .file_name()
                                        .map(|n| n.to_string_lossy().into_owned())
                                        .unwrap_or_else(|| "browser".to_owned());
                                    cst_collect::emit_collected!(
                                        hub,
                                        cst_collect::EventDomain::Server,
                                        cst_collect::SeverityLevel::Debug,
                                        "export.browser_ready",
                                        format!(
                                            "导出浏览器已降权就绪（{exe_label} / {mode} / pid={}）",
                                            child.pid()
                                        ) => |d| d.with_attributes(
                                            cst_collect::CollectedPayload::server(
                                                cst_collect::ServerAttributes {
                                                    export_stage: Some("browser_ready".to_owned()),
                                                    ..Default::default()
                                                },
                                            ),
                                        )
                                    );
                                }
                                (b, h, Some(child), mode)
                            }
                            Err((stage, detail)) => {
                                let pid = child.pid();
                                child.terminate();
                                kill_process_tree(Some(pid)).await;
                                drop(child);
                                self.emit_browser_diagnostic(
                                    cst_collect::SeverityLevel::Warn,
                                    stage,
                                    mode,
                                    Some(&canonical_exe),
                                    &detail,
                                );
                                remove_dir_retry(&profile).await;
                                return Err(launch_failed_error());
                            }
                        }
                    }
                    Ok(UnelevatedChildOutcome::NotElevated) => {
                        match self
                            .launch_direct_browser(&canonical_exe, &profile, false, "direct")
                            .await
                        {
                            Ok((b, h)) => (b, h, None, "direct"),
                            Err(err) => {
                                remove_dir_retry(&profile).await;
                                return Err(err);
                            }
                        }
                    }
                    Ok(UnelevatedChildOutcome::NoSplitTokenElevated) => {
                        match self
                            .launch_direct_browser(
                                &canonical_exe,
                                &profile,
                                true,
                                "direct_no_deelevate",
                            )
                            .await
                        {
                            Ok((b, h)) => (b, h, None, "direct_no_deelevate"),
                            Err(err) => {
                                remove_dir_retry(&profile).await;
                                return Err(err);
                            }
                        }
                    }
                    Err(deelevate_err) => {
                        self.emit_browser_diagnostic(
                            cst_collect::SeverityLevel::Warn,
                            "deelevate_fallback",
                            "deelevate_failed",
                            Some(&canonical_exe),
                            &format!("降权启动不可用，回退直连模式：{deelevate_err}"),
                        );
                        match self
                            .launch_direct_browser(
                                &canonical_exe,
                                &profile,
                                true,
                                "fallback_no_deelevate",
                            )
                            .await
                        {
                            Ok((b, h)) => (b, h, None, "fallback_no_deelevate"),
                            Err(err) => {
                                remove_dir_retry(&profile).await;
                                return Err(err);
                            }
                        }
                    }
                }
            }
            #[cfg(not(windows))]
            {
                match self
                    .launch_direct_browser(&canonical_exe, &profile, false, "direct")
                    .await
                {
                    Ok((b, h)) => (b, h, None, "direct"),
                    Err(err) => {
                        remove_dir_retry(&profile).await;
                        return Err(err);
                    }
                }
            }
        };

        let pid = owned_child
            .as_ref()
            .map(UnelevatedChildProcess::pid)
            .or_else(|| browser.get_mut_child().and_then(|c| c.as_mut_inner().id()));
        let alive = Arc::new(AtomicBool::new(true));
        let alive_for_handler = alive.clone();
        let handler_task = tokio::spawn(async move {
            while let Some(event) = handler.next().await {
                if event.is_err() {
                    break;
                }
            }
            alive_for_handler.store(false, Ordering::SeqCst);
        });

        let lease = Arc::new(BrowserLease {
            id: lease_id,
            browser: AsyncMutex::new(browser),
            owned_child: Mutex::new(owned_child),
            profile,
            pid,
            alive,
            handler_task: Mutex::new(Some(handler_task)),
        });

        let version_res = {
            let guard = lease.browser.lock().await;
            guard.version().await
        };
        match version_res {
            Ok(ver) => {
                let major = parse_chromium_major(&ver.product).unwrap_or(0);
                if major < 111 {
                    self.emit_browser_diagnostic(
                        cst_collect::SeverityLevel::Warn,
                        "version_incompatible",
                        launch_mode,
                        Some(&canonical_exe),
                        &format!("浏览器版本过低：{}", ver.product),
                    );
                    lease.dispose().await;
                    return Err(incompatible_browser_error());
                }
                Ok(lease)
            }
            Err(err) => {
                self.emit_browser_diagnostic(
                    cst_collect::SeverityLevel::Warn,
                    "version_check",
                    launch_mode,
                    Some(&canonical_exe),
                    &err.to_string(),
                );
                lease.dispose().await;
                Err(launch_failed_error())
            }
        }
    }

    async fn acquire(&self) -> Result<Arc<BrowserLease>, ServiceError> {
        loop {
            if self.stopped.load(Ordering::SeqCst) {
                return Err(ServiceError::new(
                    ServiceErrorKind::Unavailable,
                    "export_stopping",
                    "程序正在退出，请稍后导出",
                ));
            }

            enum Action {
                Launch {
                    id: u64,
                    notify: Arc<Notify>,
                    result_slot: LaunchResultSlot,
                },
                Wait {
                    notify: Arc<Notify>,
                    result_slot: LaunchResultSlot,
                },
                CheckReady(Arc<BrowserLease>),
            }

            let action = {
                let mut guard = self.state.lock().expect("browser state lock");
                match &*guard {
                    LaunchSlotState::Empty => {
                        let id = self.next_lease_id.fetch_add(1, Ordering::SeqCst) as u64;
                        let notify = Arc::new(Notify::new());
                        let result_slot = Arc::new(Mutex::new(None));
                        *guard = LaunchSlotState::Starting {
                            id,
                            notify: notify.clone(),
                            result: result_slot.clone(),
                        };
                        Action::Launch {
                            id,
                            notify,
                            result_slot,
                        }
                    }
                    LaunchSlotState::Starting { notify, result, .. } => Action::Wait {
                        notify: notify.clone(),
                        result_slot: result.clone(),
                    },
                    LaunchSlotState::Ready(lease) => Action::CheckReady(lease.clone()),
                }
            };

            let lease = match action {
                Action::Launch {
                    id,
                    notify,
                    result_slot,
                } => {
                    let res = self.launch_once(id).await;
                    let mut should_dispose: Option<Arc<BrowserLease>> = None;
                    let final_res = {
                        let mut guard = self.state.lock().expect("browser state lock");
                        match res {
                            Ok(ref l) if self.stopped.load(Ordering::SeqCst) => {
                                if matches!(&*guard, LaunchSlotState::Starting { id: cur, .. } if *cur == id)
                                {
                                    *guard = LaunchSlotState::Empty;
                                }
                                should_dispose = Some(l.clone());
                                Err(ServiceError::new(
                                    ServiceErrorKind::Unavailable,
                                    "export_stopping",
                                    "程序正在退出，请稍后导出",
                                ))
                            }
                            Ok(ref l) => {
                                if matches!(&*guard, LaunchSlotState::Starting { id: cur, .. } if *cur == id)
                                {
                                    *guard = LaunchSlotState::Ready(l.clone());
                                    Ok(l.clone())
                                } else {
                                    should_dispose = Some(l.clone());
                                    Err(ServiceError::new(
                                        ServiceErrorKind::Unavailable,
                                        "export_stopping",
                                        "程序正在退出，请稍后导出",
                                    ))
                                }
                            }
                            Err(e) => {
                                if matches!(&*guard, LaunchSlotState::Starting { id: cur, .. } if *cur == id)
                                {
                                    *guard = LaunchSlotState::Empty;
                                }
                                Err(e)
                            }
                        }
                    };
                    *result_slot.lock().expect("result slot lock") = Some(final_res.clone());
                    notify.notify_waiters();
                    if let Some(d) = should_dispose {
                        self.spawn_retire(d).await;
                    }
                    final_res?
                }
                Action::Wait {
                    notify,
                    result_slot,
                } => loop {
                    let notified = notify.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    if let Some(res) = result_slot.lock().expect("result slot lock").clone() {
                        break res?;
                    }
                    notified.await;
                },
                Action::CheckReady(lease) => lease,
            };

            if self.stopped.load(Ordering::SeqCst) {
                self.retire_if_current(lease.id).await;
                return Err(ServiceError::new(
                    ServiceErrorKind::Unavailable,
                    "export_stopping",
                    "程序正在退出，请稍后导出",
                ));
            }

            if !lease.is_connected().await {
                self.retire_if_current(lease.id).await;
                continue;
            }

            return Ok(lease);
        }
    }

    async fn spawn_retire(&self, lease: Arc<BrowserLease>) {
        let handle = tokio::spawn(async move {
            lease.dispose().await;
        });
        self.retiring.lock().await.push(handle);
    }

    async fn retire_if_current(&self, lease_id: u64) {
        let removed = {
            let mut guard = self.state.lock().expect("browser state lock");
            match &*guard {
                LaunchSlotState::Ready(l) if l.id == lease_id => {
                    let l = l.clone();
                    *guard = LaunchSlotState::Empty;
                    Some(l)
                }
                _ => None,
            }
        };
        if let Some(lease) = removed {
            self.cancel_idle_timer();
            self.spawn_retire(lease).await;
        }
    }

    async fn retire_current(&self) {
        let removed = {
            let mut guard = self.state.lock().expect("browser state lock");
            match std::mem::replace(&mut *guard, LaunchSlotState::Empty) {
                LaunchSlotState::Ready(l) => Some(l),
                LaunchSlotState::Starting { id, notify, result } => {
                    *guard = LaunchSlotState::Starting { id, notify, result };
                    None
                }
                LaunchSlotState::Empty => None,
            }
        };
        if let Some(lease) = removed {
            self.cancel_idle_timer();
            self.spawn_retire(lease).await;
        }
    }

    pub async fn run<T, F, Fut>(
        &self,
        cancel: CancellationToken,
        action: F,
    ) -> Result<T, ServiceError>
    where
        F: FnOnce(Page, Arc<BrowserLease>) -> Fut,
        Fut: Future<Output = Result<T, ServiceError>>,
    {
        if cancel.is_cancelled() {
            return Err(ServiceError::new(
                ServiceErrorKind::Unavailable,
                "export_interrupted",
                "导出已取消",
            ));
        }
        if self.stopped.load(Ordering::SeqCst) {
            return Err(ServiceError::new(
                ServiceErrorKind::Unavailable,
                "export_stopping",
                "程序正在退出，请稍后导出",
            ));
        }

        self.cancel_idle_timer();
        self.operations.fetch_add(1, Ordering::SeqCst);

        let res = async {
            let lease = self.acquire().await?;
            if cancel.is_cancelled() {
                return Err(ServiceError::new(
                    ServiceErrorKind::Unavailable,
                    "export_interrupted",
                    "导出已取消",
                ));
            }
            let (ctx_id, page) = match lease.create_isolated_page().await {
                Ok(pair) => pair,
                Err(_) => {
                    self.retire_if_current(lease.id).await;
                    let retry_lease = self.acquire().await?;
                    let pair = retry_lease.create_isolated_page().await?;
                    return self
                        .run_with_context(retry_lease, pair.0, pair.1, cancel, action)
                        .await;
                }
            };
            self.run_with_context(lease, ctx_id, page, cancel, action)
                .await
        }
        .await;

        let remaining = self.operations.fetch_sub(1, Ordering::SeqCst) - 1;
        if remaining == 0 && !self.stopped.load(Ordering::SeqCst) {
            let idle_ms = self.options.idle_ms;
            let browser = self.clone();
            let handle = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(idle_ms)).await;
                if browser.operations.load(Ordering::SeqCst) == 0
                    && !browser.stopped.load(Ordering::SeqCst)
                {
                    browser.retire_current().await;
                }
            });
            *self.idle_timer.lock().expect("idle timer lock") = Some(handle);
        }

        res
    }

    async fn run_with_context<T, F, Fut>(
        &self,
        lease: Arc<BrowserLease>,
        ctx_id: BrowserContextId,
        page: Page,
        cancel: CancellationToken,
        action: F,
    ) -> Result<T, ServiceError>
    where
        F: FnOnce(Page, Arc<BrowserLease>) -> Fut,
        Fut: Future<Output = Result<T, ServiceError>>,
    {
        let _ = page
            .emulate_media_features(vec![MediaFeature {
                name: "prefers-reduced-motion".to_owned(),
                value: "reduce".to_owned(),
            }])
            .await;

        let action_res = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(ServiceError::new(
                ServiceErrorKind::Unavailable,
                "export_interrupted",
                "导出已取消",
            )),
            out = action(page, lease.clone()) => out,
        };

        lease.dispose_context(ctx_id).await;
        if !lease.is_connected().await {
            self.retire_if_current(lease.id).await;
        }
        action_res
    }

    pub async fn close(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.cancel_idle_timer();
        loop {
            let wait_target = {
                let guard = self.state.lock().expect("browser state lock");
                match &*guard {
                    LaunchSlotState::Starting { notify, result, .. } => {
                        Some((notify.clone(), result.clone()))
                    }
                    _ => None,
                }
            };
            if let Some((notify, result_slot)) = wait_target {
                let notified = notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if result_slot.lock().expect("result slot lock").is_some() {
                    continue;
                }
                notified.await;
            } else {
                break;
            }
        }
        self.retire_current().await;
        let handles: Vec<JoinHandle<()>> = {
            let mut guard = self.retiring.lock().await;
            std::mem::take(&mut *guard)
        };
        for h in handles {
            let _ = h.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    struct MemorySubscriber {
        events: StdMutex<Vec<cst_collect::CollectedEvent>>,
    }

    impl cst_collect::EventSubscriber for MemorySubscriber {
        fn filter(&self) -> cst_collect::SubscriptionFilter {
            cst_collect::SubscriptionFilter::all(cst_collect::SeverityLevel::Debug)
        }

        fn on_collected_event(&self, event: &cst_collect::CollectedEvent) {
            self.events.lock().unwrap().push(event.clone());
        }
    }

    #[test]
    fn parse_devtools_active_port_validates_port_and_ws_path() {
        assert_eq!(
            parse_devtools_active_port("54459\r\n/devtools/browser/abc-123\r\n"),
            Some("ws://127.0.0.1:54459/devtools/browser/abc-123".to_owned())
        );
        assert_eq!(
            parse_devtools_active_port("\n  9222 \n  /devtools/browser/01234567-89ab\n"),
            Some("ws://127.0.0.1:9222/devtools/browser/01234567-89ab".to_owned())
        );
        assert_eq!(parse_devtools_active_port("0\n/devtools/browser/abc"), None);
        assert_eq!(
            parse_devtools_active_port("not-a-port\n/devtools/browser/abc"),
            None
        );
        assert_eq!(parse_devtools_active_port("9222\n/devtools/page/abc"), None);
        assert_eq!(
            parse_devtools_active_port("9222\n/devtools/browser/bad path"),
            None
        );
        assert_eq!(parse_devtools_active_port("9222\n"), None);
        assert_eq!(parse_devtools_active_port(""), None);
    }

    #[test]
    fn format_diagnostic_detail_redacts_secrets_and_truncates_utf8_safely() {
        let raw = format!(
            "  Bearer secret-token-123\n  http://127.0.0.1:8080/?ticket=topsecret&ok=1  {}",
            "中".repeat(500)
        );
        let formatted = format_diagnostic_detail(&raw);
        assert!(!formatted.contains("secret-token-123"));
        assert!(!formatted.contains("topsecret"));
        assert!(!formatted.contains('\n'));
        assert!(formatted.ends_with("..."));
        assert!(formatted.chars().count() <= MAX_DIAGNOSTIC_DETAIL_CHARS + 3);
    }

    #[test]
    fn launch_and_incompatible_messages_respect_env_override_policy() {
        assert!(!launch_failed_message_with_policy(false).contains("CST_EXPORT_BROWSER"));
        assert!(launch_failed_message_with_policy(true).contains("CST_EXPORT_BROWSER"));
        assert!(!incompatible_browser_message_with_policy(false).contains("CST_EXPORT_BROWSER"));
        assert!(incompatible_browser_message_with_policy(true).contains("CST_EXPORT_BROWSER"));
    }

    #[test]
    fn build_unelevated_browser_args_includes_headless_port_profile_and_log() {
        let profile = Path::new(r"E:\tmp\2026-12-18\browser-profile");
        let log = profile.join("browser-launch.log");
        let args: Vec<String> = build_unelevated_browser_args(profile, &log)
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.iter().any(|a| a == "--headless=new"));
        assert!(args.iter().any(|a| a == "--remote-debugging-port=0"));
        assert!(args.iter().any(|a| a == "--enable-automation"));
        assert!(args.iter().any(|a| a == "--enable-logging"));
        assert!(
            args.iter()
                .any(|a| a == &format!("--user-data-dir={}", profile.display()))
        );
        assert!(
            args.iter()
                .any(|a| a == &format!("--log-file={}", log.display()))
        );
    }

    #[tokio::test]
    async fn read_launch_log_tail_reads_tail_and_handles_missing_file() {
        let dir = std::env::temp_dir().join(format!("cst-browser-log-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("missing.log");
        assert!(read_launch_log_tail(&missing).await.is_none());

        let log = dir.join("browser-launch.log");
        let content = format!("{}TAIL_MARKER", "a".repeat(MAX_LAUNCH_LOG_TAIL_BYTES + 128));
        fs::write(&log, content).unwrap();
        let tail = read_launch_log_tail(&log).await.expect("tail present");
        assert!(tail.ends_with("TAIL_MARKER"));
        assert!(tail.len() <= MAX_LAUNCH_LOG_TAIL_BYTES);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn browser_launch_failure_emits_diagnostic_event_with_detail() {
        let dir = std::env::temp_dir().join(format!("cst-browser-diag-{}", Uuid::new_v4()));
        let work_dir = dir.join("work");
        let fake_exe = dir.join("fake-browser.exe");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&fake_exe, b"not-a-valid-pe-binary").unwrap();

        let hub = cst_collect::CollectionHub::new(
            cst_collect::ProcessRole::Server,
            std::process::id(),
            "test-instance",
            Arc::new(cst_collect::fallback_utc_rfc3339_millis),
        );
        let sub = Arc::new(MemorySubscriber {
            events: StdMutex::new(Vec::new()),
        });
        let _guard = hub.subscribe(sub.clone());

        let mut opts = ExportBrowserOptions::new(&work_dir).with_collection_hub(hub);
        opts.executable_path = Some(fake_exe);
        let browser = ExportBrowser::new(opts);

        let err = browser
            .run(CancellationToken::new(), |_page, _lease| async { Ok(()) })
            .await
            .expect_err("invalid browser executable must fail");
        assert_eq!(err.code, "export_browser_launch_failed");

        let events = sub.events.lock().unwrap();
        assert!(
            events.iter().any(|e| {
                e.event_name == "export.browser_launch"
                    && e.error
                        .as_ref()
                        .is_some_and(|detail| !detail.error_message.trim().is_empty())
            }),
            "expected export.browser_launch diagnostic event with non-empty detail, got: {:?}",
            *events
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn devtools_active_port_connect_config_preserves_viewport_and_version() {
        let Ok(candidates) = resolve_browser_candidates(None) else {
            return;
        };
        let exe = candidates[0].clone();
        let dir = std::env::temp_dir().join(format!("cst-browser-ws-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let log_file = dir.join("browser-launch.log");
        let args = build_unelevated_browser_args(&dir, &log_file);

        let mut child = std::process::Command::new(&exe)
            .args(&args)
            .current_dir(&dir)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn local browser");
        let pid = child.id();

        let port_file = dir.join("DevToolsActivePort");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let ws_result = loop {
            if let Ok(content) = tokio::fs::read_to_string(&port_file).await
                && let Some(url) = parse_devtools_active_port(&content)
            {
                break Ok(url);
            }
            if let Ok(Some(status)) = child.try_wait() {
                let tail = read_launch_log_tail(&log_file).await.unwrap_or_default();
                break Err(format!(
                    "browser exited before DevToolsActivePort ({status}); log tail: {tail}"
                ));
            }
            if tokio::time::Instant::now() >= deadline {
                let tail = read_launch_log_tail(&log_file).await.unwrap_or_default();
                break Err(format!(
                    "timed out waiting for DevToolsActivePort after 30s; log tail: {tail}"
                ));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        let ws_url = match ws_result {
            Ok(url) => url,
            Err(msg) => {
                kill_process_tree(Some(pid)).await;
                let _ = child.wait();
                remove_dir_retry(&dir).await;
                panic!("{msg}");
            }
        };

        let handler_config = HandlerConfig {
            ignore_https_errors: true,
            ignore_invalid_messages: true,
            viewport: Some(export_viewport()),
            context_ids: Vec::new(),
            request_timeout: Duration::from_secs(30),
            request_intercept: false,
            cache_enabled: true,
        };
        let (mut browser, mut handler) = Browser::connect_with_config(ws_url, handler_config)
            .await
            .expect("connect_with_config via DevToolsActivePort");
        let handler_task = tokio::spawn(async move {
            while let Some(ev) = handler.next().await {
                if ev.is_err() {
                    break;
                }
            }
        });

        let ver = browser.version().await.expect("version");
        assert!(parse_chromium_major(&ver.product).unwrap_or(0) >= 111);

        let ctx = browser
            .create_browser_context(CreateBrowserContextParams::default())
            .await
            .expect("create context");
        let target = CreateTargetParams::builder()
            .url("about:blank")
            .browser_context_id(ctx.clone())
            .build()
            .unwrap();
        let page = browser.new_page(target).await.expect("new page");
        let metrics: (u32, f64) = page
            .evaluate("[window.innerWidth, window.devicePixelRatio]")
            .await
            .unwrap()
            .into_value()
            .unwrap();
        assert_eq!(metrics.0, 1240);
        assert!((metrics.1 - 2.0).abs() < 0.01);

        let _ = browser.dispose_browser_context(ctx).await;
        let _ = browser.close().await;
        handler_task.abort();
        let _ = handler_task.await;
        kill_process_tree(Some(pid)).await;
        let _ = child.wait();
        remove_dir_retry(&dir).await;
    }
}
