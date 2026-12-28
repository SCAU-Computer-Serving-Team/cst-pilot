use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

use cst_kit::KitHost;
use http::HeaderMap;
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use crate::aux_llm::{AuxLlmExecutor, RuntimeAuxLlmExecutor};
use crate::capture::CaptureService;
use crate::discovery::{
    cleanup_discovery_file, generate_random_hex_token, strip_windows_verbatim_prefix,
};
use crate::error::{MutationError, ServiceError, ServiceErrorKind};
use crate::exports::{
    ExportDirectoryOpenerFn, ExportRenderer, SessionExportStore,
    create_chromiumoxide_renderer_with_hub, default_export_directory_opener,
};
use crate::locks::KeyedLocks;
use crate::mode::{CallerIdentity, ModeController, ModeControllerConfig};
use crate::oauth::OAuthFlowManager;
use crate::project_files::ProjectFileCache;
use crate::pwsh_shell::{PwshShellTracker, ShellLauncherFn};
use crate::runbook::{RunbookExecutorFn, RunbookOpenerFn, default_runbook_opener};
use crate::session::auto_title::{AutoTitleService, TitleGenerationError, TitleGenerationMode};
use crate::session::receipts::{ReceiptError, compute_request_signature};
use crate::session::{DEFAULT_MAX_IDLE_SESSIONS, SessionPool};
use crate::settings::{
    AutoNamingSettingsStore, DesktopSettingsStore, TuiSettingsStore, UiHintsStore,
    WebSearchSettingsStore, WebSettingsStore,
};
use crate::voice::VoiceService;

pub const DEFAULT_SERVER_PORT: u16 = 52831;

#[derive(Clone)]
pub struct ServerConfig {
    pub kit_root: PathBuf,
    pub cwd: Option<PathBuf>,
    pub static_dir: Option<PathBuf>,
    pub artifacts_root: Option<PathBuf>,
    pub port: Option<u16>,
    pub app_token: Option<String>,
    pub mode_config: ModeControllerConfig,
    pub max_idle_sessions: usize,
    pub acquire_instance_lock: bool,
    pub disable_global_hotkeys: bool,
    pub disable_runbook_exec: bool,
    pub open_runbook: Option<RunbookOpenerFn>,
    pub runbook_executor: Option<RunbookExecutorFn>,
    pub pwsh_shell_launcher: Option<ShellLauncherFn>,
    pub export_renderer: Option<Arc<dyn ExportRenderer>>,
    pub open_export_directory: Option<ExportDirectoryOpenerFn>,
    pub auto_title_executor: Option<Arc<dyn AuxLlmExecutor>>,
    pub logger: Option<cst_log::LoggerHandle>,
}

impl ServerConfig {
    pub fn new(kit_root: impl Into<PathBuf>) -> Self {
        Self {
            kit_root: kit_root.into(),
            cwd: None,
            static_dir: None,
            artifacts_root: None,
            port: None,
            app_token: None,
            mode_config: ModeControllerConfig::default(),
            max_idle_sessions: DEFAULT_MAX_IDLE_SESSIONS,
            acquire_instance_lock: true,
            disable_global_hotkeys: false,
            disable_runbook_exec: false,
            open_runbook: None,
            runbook_executor: None,
            pwsh_shell_launcher: None,
            export_renderer: None,
            open_export_directory: None,
            auto_title_executor: None,
            logger: None,
        }
    }
}

pub struct ServerState {
    pub host: KitHost,
    kit_root: PathBuf,
    config_dir: PathBuf,
    fonts_dir: PathBuf,
    static_dir: Option<PathBuf>,
    artifacts_root: PathBuf,
    kit_version: String,
    process_created: u64,
    elevated: bool,
    disable_runbook_exec: bool,
    port: AtomicU16,
    app_token: String,
    pub mode: ModeController,
    pub locks: KeyedLocks,
    pub pool: SessionPool,
    pub web_settings: WebSettingsStore,
    pub web_search_settings: WebSearchSettingsStore,
    pub auto_naming_settings: AutoNamingSettingsStore,
    pub desktop_settings: DesktopSettingsStore,
    pub tui_settings: TuiSettingsStore,
    pub ui_hints: UiHintsStore,
    pub capture: CaptureService,
    pub voice: Arc<VoiceService>,
    pub auto_title_executor: Arc<dyn AuxLlmExecutor>,
    pub auto_title: Arc<AutoTitleService>,
    pub oauth_flows: OAuthFlowManager,
    pub file_cache: ProjectFileCache,
    pub exports: SessionExportStore,
    pub pwsh_shells: PwshShellTracker,
    pub open_runbook: RunbookOpenerFn,
    pub runbook_executor: Option<RunbookExecutorFn>,
    pub open_export_directory: ExportDirectoryOpenerFn,
    pub logger: Option<cst_log::LoggerHandle>,
    pub web_log_rate: std::sync::Mutex<std::collections::HashMap<u64, (std::time::Instant, u32)>>,
    pub server_stop: CancellationToken,
    shutdown_mutex: AsyncMutex<bool>,
}

impl ServerState {
    pub fn new(host: KitHost, config: &ServerConfig) -> Arc<Self> {
        let kit_root = strip_windows_verbatim_prefix(host.kit().root());
        let config_dir = strip_windows_verbatim_prefix(&host.kit().config_dir());
        let fonts_dir = strip_windows_verbatim_prefix(&host.kit().fonts_dir());
        let cwd = config.cwd.clone().unwrap_or_else(|| kit_root.clone());
        let static_dir = if let Some(explicit) = config.static_dir.clone() {
            Some(explicit)
        } else if crate::routes::static_files::has_embedded_web_index() {
            None
        } else if host.kit().layout().is_dev_workspace() {
            Some(kit_root.join("src/web/frontend/build/client"))
        } else {
            None
        };
        let artifacts_root = config
            .artifacts_root
            .clone()
            .unwrap_or_else(|| kit_root.join("artifacts"));
        let kit_version = read_kit_version(&kit_root);
        let process_created = cst_os::ProcessIdentity::current()
            .map(|id| id.created)
            .unwrap_or(0);
        let elevated = cst_os::is_elevated().unwrap_or(false);
        let disable_runbook_exec = config.disable_runbook_exec || cst_os::runbook_exec_opt_out();
        let initial_port = config.port.unwrap_or(DEFAULT_SERVER_PORT);
        let app_token = config
            .app_token
            .clone()
            .unwrap_or_else(generate_random_hex_token);

        let mode = ModeController::new(config.mode_config.clone());
        let locks = KeyedLocks::new();
        let pool = SessionPool::with_max_idle(host.clone(), cwd, config.max_idle_sessions)
            .with_disable_runbook_exec(disable_runbook_exec)
            .with_custom_runbook_executor(config.runbook_executor.is_some());
        let web_settings = WebSettingsStore::new(&config_dir);
        let web_search_settings = WebSearchSettingsStore::new(&config_dir, host.auth().clone());
        let auto_naming_settings = AutoNamingSettingsStore::new(&config_dir);
        let desktop_settings = DesktopSettingsStore::new(&config_dir);
        let tui_settings = TuiSettingsStore::new(&config_dir);
        let ui_hints = UiHintsStore::new(&kit_root);
        let auto_title_executor: Arc<dyn AuxLlmExecutor> = config
            .auto_title_executor
            .clone()
            .unwrap_or_else(|| Arc::new(RuntimeAuxLlmExecutor::new(host.clone())));
        let auto_title = Arc::new(AutoTitleService::new(
            host.clone(),
            auto_naming_settings.clone(),
            auto_title_executor.clone(),
        ));
        let server_stop = CancellationToken::new();

        {
            let pool_for_title = pool.clone();
            let locks_for_title = locks.clone();
            let auto_title_for_hook = auto_title.clone();
            let host_for_title = host.clone();
            let stop_for_title = server_stop.clone();
            pool.set_auto_title_hook(Arc::new(move |trigger| {
                let pool = pool_for_title.clone();
                let locks = locks_for_title.clone();
                let auto_title = auto_title_for_hook.clone();
                let host = host_for_title.clone();
                let stop = stop_for_title.clone();
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        let Ok(_activity_lease) = host.kit().activity_gate().enter() else {
                            return;
                        };
                        let cancel = stop.child_token();
                        let safe_fallback_title =
                            crate::aux_llm::redact_sensitive_text(&trigger.fallback_title);
                        let settings_mgr = match pool.refresh_services().await {
                            Ok(mgr) => mgr,
                            Err(_) => {
                                if !stop.is_cancelled()
                                    && pool
                                        .is_auto_title_still_eligible(
                                            &trigger.session_id,
                                            trigger.manual_gen_before,
                                        )
                                        .await
                                {
                                    pool.global_events.publish(
                                        "state",
                                        &json!({
                                            "type": "title_generation_failed",
                                            "sessionId": trigger.session_id,
                                            "title": safe_fallback_title,
                                            "reason": "无法读取模型配置，请检查配置后重试。",
                                            "automatic": true,
                                        }),
                                    );
                                }
                                return;
                            }
                        };
                        let invalid = pool.invalid_auth.lock().expect("invalid_auth lock").clone();
                        let (gen_result, invoked_provider) = auto_title
                            .generate_for_branch(
                                &trigger.branch,
                                TitleGenerationMode::Automatic,
                                &settings_mgr,
                                &invalid,
                                cancel,
                            )
                            .await;
                        if invoked_provider.as_deref() == Some("cstoa")
                            && host.auth().invalidate_provider_account("cstoa")
                        {
                            pool.global_events.publish(
                                "state",
                                &json!({
                                    "type": "quota_changed",
                                    "providerId": "cstoa",
                                }),
                            );
                        }
                        match gen_result {
                            Ok(output) => {
                                let _guard =
                                    locks.lock(format!("session:{}", trigger.session_id)).await;
                                if let Err(err) = pool
                                    .rename_session_automatic(
                                        &trigger.session_id,
                                        trigger.manual_gen_before,
                                        &output.title,
                                    )
                                    .await
                                {
                                    let _ = err;
                                    if !stop.is_cancelled()
                                        && pool
                                            .is_auto_title_still_eligible(
                                                &trigger.session_id,
                                                trigger.manual_gen_before,
                                            )
                                            .await
                                    {
                                        pool.global_events.publish(
                                            "state",
                                            &json!({
                                                "type": "title_generation_failed",
                                                "sessionId": trigger.session_id,
                                                "title": safe_fallback_title,
                                                "reason": "会话标题保存失败，请稍后重试。",
                                                "automatic": true,
                                            }),
                                        );
                                    }
                                }
                            }
                            Err(TitleGenerationError::NoContent) => {}
                            Err(ref err) if err.is_cancelled() => {}
                            Err(err) => {
                                if !stop.is_cancelled()
                                    && pool
                                        .is_auto_title_still_eligible(
                                            &trigger.session_id,
                                            trigger.manual_gen_before,
                                        )
                                        .await
                                {
                                    pool.global_events.publish(
                                        "state",
                                        &json!({
                                            "type": "title_generation_failed",
                                            "sessionId": trigger.session_id,
                                            "title": safe_fallback_title,
                                            "reason": err.user_facing_reason(),
                                            "automatic": true,
                                        }),
                                    );
                                }
                            }
                        }
                    });
                }
            }));
        }
        let data_dir = strip_windows_verbatim_prefix(host.kit().data_dir());
        let voice_dir = strip_windows_verbatim_prefix(&host.kit().layout().voice_dir());
        let voice_staging_dir =
            strip_windows_verbatim_prefix(&host.kit().layout().voice_staging_dir());
        let capture = CaptureService::new(
            kit_root.clone(),
            data_dir,
            config_dir.clone(),
            fonts_dir.clone(),
            mode.clone(),
            pool.global_events.clone(),
        )
        .with_collection_hub(host.collection_hub().clone());
        let voice = Arc::new(
            VoiceService::new(
                host.clone(),
                config_dir.clone(),
                voice_dir,
                voice_staging_dir,
                pool.global_events.clone(),
            )
            .with_invalid_auth(pool.invalid_auth.clone()),
        );
        voice.spawn_background_warmup();

        let global_for_updates = pool.global_events.clone();
        host.updates().subscribe_status(Arc::new(move |status| {
            global_for_updates.publish(
                "state",
                &json!({
                    "type": "update_changed",
                    "status": status,
                }),
            );
        }));

        let global_for_oauth = pool.global_events.clone();
        let invalid_for_oauth = pool.invalid_auth.clone();
        let host_for_oauth = host.clone();
        let hub_for_oauth = host.collection_hub().clone();
        let oauth_flows = OAuthFlowManager::new(move |provider_id, view| {
            cst_collect::emit_collected!(
                &hub_for_oauth,
                cst_collect::EventDomain::Lifecycle,
                cst_collect::SeverityLevel::Info,
                "auth.oauth_step",
                format!("OAuth 授权状态变更：{provider_id} -> {}", view.state) => |d| d.with_attributes(
                    cst_collect::CollectedPayload::lifecycle(cst_collect::LifecycleAttributes {
                        provider: Some(provider_id.to_owned()),
                        oauth_step: Some(view.state.clone()),
                        ..Default::default()
                    })
                )
            );
            let mut state_evt = serde_json::to_value(view).unwrap_or_else(|_| json!({}));
            if let Some(obj) = state_evt.as_object_mut() {
                obj.insert("type".to_owned(), json!("oauth_state"));
                obj.insert("providerId".to_owned(), json!(provider_id));
            }
            global_for_oauth.publish("state", &state_evt);
            if let Some(ref dc) = view.device_code
                && let Ok(mut dc_val) = serde_json::to_value(dc)
                && let Some(obj) = dc_val.as_object_mut()
            {
                obj.insert("type".to_owned(), json!("oauth_device_code"));
                obj.insert("providerId".to_owned(), json!(provider_id));
                global_for_oauth.publish("state", &dc_val);
            }
            if view.state == "succeeded" {
                invalid_for_oauth
                    .lock()
                    .expect("invalid_auth lock")
                    .remove(provider_id);
                host_for_oauth
                    .auth()
                    .invalidate_provider_account(provider_id);
                global_for_oauth.publish(
                    "state",
                    &json!({
                        "type": "oauth_result",
                        "providerId": provider_id,
                        "ok": true,
                    }),
                );
                global_for_oauth.publish(
                    "state",
                    &json!({
                        "type": "auth_changed",
                        "providerId": provider_id,
                    }),
                );
                if provider_id == "cstoa" {
                    global_for_oauth.publish(
                        "state",
                        &json!({
                            "type": "models_changed",
                            "providerId": provider_id,
                        }),
                    );
                }
            }
        });

        let metadata_dir = strip_windows_verbatim_prefix(&host.kit().exports_dir());
        let initial_origin = format!("http://127.0.0.1:{initial_port}");
        let export_renderer = config.export_renderer.clone().unwrap_or_else(|| {
            create_chromiumoxide_renderer_with_hub(
                &initial_origin,
                metadata_dir.join("work").join("browsers"),
                host.collection_hub().clone(),
            )
            .expect("default export renderer")
        });
        let exports =
            SessionExportStore::new(artifacts_root.clone(), metadata_dir, export_renderer)
                .with_collection_hub(host.collection_hub().clone());

        Arc::new(Self {
            host,
            kit_root,
            config_dir,
            fonts_dir,
            static_dir,
            artifacts_root,
            kit_version,
            process_created,
            elevated,
            disable_runbook_exec,
            port: AtomicU16::new(initial_port),
            app_token,
            mode,
            locks,
            pool,
            web_settings,
            web_search_settings,
            auto_naming_settings,
            desktop_settings,
            tui_settings,
            ui_hints,
            capture,
            voice,
            auto_title_executor,
            auto_title,
            oauth_flows,
            file_cache: ProjectFileCache::new(),
            exports,
            pwsh_shells: PwshShellTracker::new(config.pwsh_shell_launcher.clone()),
            open_runbook: config
                .open_runbook
                .clone()
                .unwrap_or_else(default_runbook_opener),
            runbook_executor: config.runbook_executor.clone(),
            open_export_directory: config
                .open_export_directory
                .clone()
                .unwrap_or_else(default_export_directory_opener),
            logger: config.logger.clone(),
            web_log_rate: std::sync::Mutex::new(std::collections::HashMap::new()),
            server_stop,
            shutdown_mutex: AsyncMutex::new(false),
        })
    }

    pub fn kit_root(&self) -> &Path {
        &self.kit_root
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn fonts_dir(&self) -> &Path {
        &self.fonts_dir
    }

    pub fn is_runbook_exec_disabled(&self) -> bool {
        self.disable_runbook_exec || cst_os::runbook_exec_opt_out()
    }

    pub fn is_runbook_exec_available(&self) -> bool {
        !self.is_runbook_exec_disabled()
            && (self.runbook_executor.is_some()
                || cst_kit::runbook::exec::runbook_exec_available_for_root(self.kit_root()))
    }

    pub(crate) fn pwsh_snapshot(&self) -> (usize, cst_kit::pwsh::PwshCapabilities) {
        let kit = self.host.kit();
        let active = self.pwsh_shells.active_count();
        let shell_blocked = if self.mode.is_stopping() {
            Some("服务正在关闭，无法打开新终端。".to_owned())
        } else {
            kit.activity_gate()
                .check()
                .err()
                .or_else(|| PwshShellTracker::blocked_reason(active))
        };
        let disabled = self.is_runbook_exec_disabled();
        let mut capabilities = kit.pwsh_capabilities(disabled, shell_blocked, self.is_elevated());
        if !disabled && self.runbook_executor.is_some() {
            capabilities.runbook = cst_kit::pwsh::EntryAvailability::Ready;
        }
        (active, capabilities)
    }

    pub fn static_dir(&self) -> Option<&Path> {
        self.static_dir.as_deref()
    }

    pub fn has_web_static(&self) -> bool {
        match &self.static_dir {
            Some(dir) => dir.join("index.html").is_file(),
            None => crate::routes::static_files::has_embedded_web_index(),
        }
    }

    pub fn artifacts_root(&self) -> &Path {
        &self.artifacts_root
    }

    pub fn kit_version(&self) -> &str {
        &self.kit_version
    }

    pub fn process_created(&self) -> u64 {
        self.process_created
    }

    pub fn is_elevated(&self) -> bool {
        self.elevated
    }

    pub fn port(&self) -> u16 {
        self.port.load(Ordering::SeqCst)
    }

    pub fn set_bound_port(&self, port: u16) {
        self.port.store(port, Ordering::SeqCst);
        let origin = format!("http://127.0.0.1:{port}");
        self.exports.set_origin(&origin);
        self.capture.set_web_origin(origin);
    }

    pub fn app_token(&self) -> &str {
        &self.app_token
    }

    /// Executes an idempotent write mutation guarded by `ModeController::admit_write`
    /// and `MutationReceipts::once_value`.
    pub async fn write_once<E, F, Fut>(
        &self,
        caller: CallerIdentity,
        method: &str,
        pathname: &str,
        body: &Value,
        headers: Option<&HeaderMap>,
        action: F,
    ) -> Result<Value, MutationError<E>>
    where
        E: std::fmt::Display,
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Value, E>>,
    {
        let key = headers
            .and_then(|h| h.get("idempotency-key"))
            .and_then(|v| v.to_str().ok())
            .ok_or(MutationError::InvalidKey)?;

        // Channel admission ends at durable acceptance. Keep the activity lease
        // until the accepted mutation settles, so update handoff cannot overtake it.
        let (acceptance, _activity) = self
            .mode
            .admit_write(caller, Some(self.host.kit().activity_gate()))
            .await
            .map_err(MutationError::Admission)?
            .into_parts();

        let signature = compute_request_signature(method, pathname, body);
        let err_slot: Arc<std::sync::Mutex<Option<E>>> = Arc::new(std::sync::Mutex::new(None));
        let err_slot_inner = err_slot.clone();

        let res = self
            .pool
            .receipts
            .once_value_with_acceptance(key, &signature, acceptance, || async move {
                match Box::pin(action()).await {
                    Ok(v) => Ok(v),
                    Err(action_err) => {
                        let msg = action_err.to_string();
                        *err_slot_inner.lock().expect("err_slot") = Some(action_err);
                        Err(ReceiptError::Action(msg))
                    }
                }
            })
            .await;

        match res {
            Ok(val) => Ok(val),
            Err(ReceiptError::Action(_)) => match err_slot.lock().expect("err_slot").take() {
                Some(captured) => Err(MutationError::Action(captured)),
                None => Err(MutationError::Receipt(ReceiptError::Action(
                    "操作执行失败".to_owned(),
                ))),
            },
            Err(other) => Err(MutationError::Receipt(other)),
        }
    }

    /// Enforces the server-wide write lock order:
    /// `KeyedLocks -> ModeController::admit_write -> ActivityGate -> MutationReceipts`.
    /// Channel admission (`ModeController` read lock) is released immediately after writing the
    /// durable `started` receipt; `ActivityLease` stays held until `action` completes.
    #[allow(clippy::too_many_arguments)]
    pub async fn write_once_keyed<E, F, Fut>(
        &self,
        caller: CallerIdentity,
        method: &str,
        pathname: &str,
        body: &Value,
        headers: &HeaderMap,
        lock_key: impl Into<String>,
        action: F,
    ) -> Result<Value, MutationError<E>>
    where
        E: std::fmt::Display,
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Value, E>>,
    {
        let _scoped_guard = self.locks.lock(lock_key).await;
        self.write_once(caller, method, pathname, body, Some(headers), action)
            .await
    }

    /// Acquires `session:{session_id}` before admitting and persisting an idempotent mutation.
    /// A request waiting for its session never retains channel admission.
    #[allow(clippy::too_many_arguments)]
    pub async fn write_once_for_session<E, F, Fut>(
        &self,
        caller: CallerIdentity,
        method: &str,
        pathname: &str,
        body: &Value,
        headers: &HeaderMap,
        session_id: &str,
        action: F,
    ) -> Result<Value, MutationError<E>>
    where
        E: std::fmt::Display,
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Value, E>>,
    {
        self.write_once_keyed(
            caller,
            method,
            pathname,
            body,
            headers,
            format!("session:{session_id}"),
            action,
        )
        .await
    }

    /// Pauses all session inboxes, stops running generations, finalizes telemetry (5s budget),
    /// removes `.state/server.json`, and signals server stop.
    /// If `pool.shutdown()` conflicts with a concurrently busy session, `stopping` is rolled back.
    pub async fn execute_shutdown(&self) -> Result<(), ServiceError> {
        let mut guard = self.shutdown_mutex.lock().await;
        if *guard {
            return Ok(());
        }
        self.mode.begin_shutdown();
        if let Err(msg) = self.pool.shutdown().await {
            self.mode.cancel_shutdown();
            if let Some(logger) = &self.logger {
                logger.resume_accepting();
            }
            return Err(ServiceError::new(
                ServiceErrorKind::Conflict,
                "conflict",
                msg,
            ));
        }
        self.capture.shutdown().await;
        self.voice.shutdown().await;
        self.oauth_flows.close_all().await;
        self.exports.close().await;
        self.host.kit().shutdown_pwsh_worker().await;
        let _ = tokio::time::timeout(Duration::from_secs(3), self.host.updates().shutdown()).await;
        cleanup_discovery_file(&self.kit_root, std::process::id(), self.port());
        *guard = true;
        let stop = self.server_stop.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            stop.cancel();
        });
        Ok(())
    }
}

fn read_kit_version(kit_root: &Path) -> String {
    if let Ok(ver) = cst_kit::update::layout::read_version(kit_root) {
        return ver;
    }
    let pkg_path = kit_root.join("package.json");
    if let Ok(bytes) = fs::read(pkg_path)
        && let Ok(val) = serde_json::from_slice::<Value>(&bytes)
        && let Some(ver) = val.get("version").and_then(Value::as_str)
    {
        return ver.to_owned();
    }
    env!("CARGO_PKG_VERSION").to_owned()
}
