//! Real in-process `cst-server::RunningServer` + `cst-kit::KitHost` harness for L1 & L3 E2E tests.
//!
//! Wires an isolated `KitFixture`, a shared `cst-collect::CollectionHub` ring buffer for failure
//! diagnostics, an offline OA transport (zero external calls), and optional local `MockLlmServer`.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cst_client::{AppHttpClient, ClientHandle, CstClient, VerifiedServerEndpoint};
use cst_collect::{
    CollectedEvent, CollectionHub, DomainMask, EventSubscriber, ProcessRole, SeverityLevel,
    SubscriptionFilter, SubscriptionGuard,
};
use cst_kit::auth::oa::{OaClient, SystemClock};
use cst_kit::auth::{AuthRuntime, Channel};
use cst_kit::bitlocker::core::Executor;
use cst_kit::telemetry::TelemetryOptions;
use cst_kit::tools::ssrf::{HttpRequest, HttpResponse, HttpTransport};
use cst_kit::update::service::UpdateOptions;
use cst_kit::{Kit, KitHost};
use cst_os::ProcessIdentity;
use cst_server::aux_llm::{AuxLlmError, AuxLlmExecutor, AuxLlmRequest};
use cst_server::exports::{ExportDirectoryOpenerFn, ExportRenderer};

struct SilentNoopAutoTitleExecutor;

impl AuxLlmExecutor for SilentNoopAutoTitleExecutor {
    fn complete<'a>(
        &'a self,
        _model: &'a pi_ai::Model,
        _req: AuxLlmRequest<'a>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, AuxLlmError>> + Send + 'a>>
    {
        Box::pin(async { Err(AuxLlmError::cancelled()) })
    }
}
use cst_server::mode::ModeControllerConfig;
use cst_server::{RunbookExecutorFn, RunningServer, ServerConfig};
use pi_ai::BoxFuture;
use tokio_util::sync::CancellationToken;

use crate::fixture::{KitFixture, repo_web_static_dir};
use crate::mock_llm::MockLlmServer;

fn detect_unisolated_host_env<'a, I>(vars: I) -> Vec<String>
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    let mut leaked = Vec::new();
    for (k, v) in vars {
        if v.trim().is_empty() {
            continue;
        }
        let is_existing_adc = k.eq_ignore_ascii_case("GOOGLE_APPLICATION_CREDENTIALS")
            && std::path::Path::new(v.trim()).is_file();
        if crate::fixture::is_host_credential(k) || is_existing_adc {
            leaked.push(k.to_ascii_uppercase());
        }
    }
    leaked.sort();
    leaked
}

fn ensure_host_credentials_isolated(allow_live_ds: bool) -> Result<(), String> {
    if allow_live_ds {
        return Ok(());
    }
    let snapshot: Vec<(String, String)> = std::env::vars_os()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        .collect();
    let leaked = detect_unisolated_host_env(snapshot.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    if !leaked.is_empty() {
        return Err(format!(
            "检测到宿主凭据或数据目录环境变量未隔离 ({})，已阻断非实网 E2E 启动。请通过 scripts/dev/run-e2e.ps1 运行，避免误触真实模型计费或读写宿主目录。",
            leaked.join(", ")
        ));
    }
    Ok(())
}

/// Deterministic offline OA transport so in-process servers never make external OA network calls.
struct OfflineOaTransport;

impl HttpTransport for OfflineOaTransport {
    fn request(
        &self,
        _request: HttpRequest,
        _cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<HttpResponse, String>> {
        Box::pin(async { Err("offline_e2e_oa_transport".to_owned()) })
    }
}

/// Bounded in-memory subscriber attached to `CollectionHub` so `FailureBundle` always has the latest
/// structured runtime events without scraping disk log files.
pub struct CollectedEventRing {
    events: Mutex<VecDeque<CollectedEvent>>,
    capacity: usize,
}

impl CollectedEventRing {
    pub fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(VecDeque::with_capacity(capacity)),
            capacity: capacity.max(1),
        })
    }

    pub fn recent(&self, limit: usize) -> Vec<CollectedEvent> {
        let guard = self.events.lock().expect("collected event ring");
        let skip = guard.len().saturating_sub(limit);
        guard.iter().skip(skip).cloned().collect()
    }
}

impl EventSubscriber for CollectedEventRing {
    fn filter(&self) -> SubscriptionFilter {
        SubscriptionFilter {
            domains: DomainMask::ALL,
            min_level: SeverityLevel::Info,
        }
    }

    fn on_collected_event(&self, event: &CollectedEvent) {
        let mut guard = self.events.lock().expect("collected event ring");
        if guard.len() >= self.capacity {
            guard.pop_front();
        }
        guard.push_back(event.clone());
    }
}

pub type RunbookOpener =
    Arc<dyn Fn(PathBuf) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

pub struct ServerHarnessOptions {
    pub configure_mock_llm: bool,
    pub allow_live_ds_credentials: bool,
    pub mount_web_static: bool,
    pub include_web_fonts: bool,
    pub mode_config: ModeControllerConfig,
    pub custom_static_dir: Option<PathBuf>,
    pub bitlocker_executor: Option<Executor>,
    pub open_runbook: Option<RunbookOpener>,
    pub runbook_executor: Option<RunbookExecutorFn>,
    pub pwsh_shell_launcher: Option<cst_server::ShellLauncherFn>,
    pub export_renderer: Option<Arc<dyn ExportRenderer>>,
    pub open_export_directory: Option<ExportDirectoryOpenerFn>,
    pub auto_title_executor: Option<Arc<dyn AuxLlmExecutor>>,
}

impl Default for ServerHarnessOptions {
    fn default() -> Self {
        Self {
            configure_mock_llm: true,
            allow_live_ds_credentials: false,
            mount_web_static: true,
            include_web_fonts: false,
            mode_config: ModeControllerConfig {
                standalone_web: false,
                first_connect_timeout: Duration::from_secs(120),
                grace_period: Duration::from_secs(60),
                ticket_ttl: Duration::from_secs(60),
            },
            custom_static_dir: None,
            bitlocker_executor: None,
            open_runbook: None,
            runbook_executor: None,
            pwsh_shell_launcher: None,
            export_renderer: None,
            open_export_directory: None,
            auto_title_executor: None,
        }
    }
}

/// Full real-stack in-process backend for Desktop, TUI, and Web E2E tests.
pub struct E2eServerHarness {
    pub fixture: KitFixture,
    pub mock_llm: Option<MockLlmServer>,
    pub hub: Arc<CollectionHub>,
    pub event_ring: Arc<CollectedEventRing>,
    _event_guard: SubscriptionGuard,
    server: Option<RunningServer>,
    server_stop: CancellationToken,
}

impl E2eServerHarness {
    pub async fn start(case_name: &str) -> Result<Self, String> {
        Self::start_with_options(case_name, ServerHarnessOptions::default()).await
    }

    pub async fn start_with_options(
        case_name: &str,
        options: ServerHarnessOptions,
    ) -> Result<Self, String> {
        ensure_host_credentials_isolated(options.allow_live_ds_credentials)?;
        let fixture = if options.include_web_fonts {
            KitFixture::with_bundled_fonts(case_name)?
        } else {
            KitFixture::new(case_name)?
        };
        fixture.write_config_json("telemetry.json", &serde_json::json!({ "enabled": false }))?;
        // HTTP failures should reach the UI without the production retry backoff.
        fixture.write_config_json(
            "settings.json",
            &serde_json::json!({
                "retry": { "enabled": false, "provider": { "maxRetries": 0 } }
            }),
        )?;
        let mock_llm = if options.configure_mock_llm {
            let mock = MockLlmServer::start().await?;
            fixture.configure_mock_deepseek(&mock.base_url())?;
            Some(mock)
        } else {
            None
        };

        let hub = CollectionHub::with_default_identity(ProcessRole::Server);
        let event_ring = CollectedEventRing::new(128);
        let event_sub: Arc<dyn EventSubscriber> = event_ring.clone();
        let event_guard = hub.subscribe(event_sub);

        let kit = Kit::new(fixture.root())?.with_collection_hub(Arc::clone(&hub));
        let oa = OaClient::with_transport(
            "https://oa.e2e.invalid",
            Arc::new(OfflineOaTransport),
            Arc::new(SystemClock),
        )?;
        let auth = AuthRuntime::create(fixture.root(), Channel::Gui, oa).await?;
        let host = KitHost::new(
            kit,
            auth,
            TelemetryOptions::default(),
            UpdateOptions::Disabled,
        )
        .await?;

        let host = match options.bitlocker_executor {
            Some(executor) => host.with_bitlocker_executor(executor),
            None => host,
        };
        let mut cfg = ServerConfig::new(fixture.root());
        cfg.open_runbook = options.open_runbook;
        cfg.runbook_executor = options.runbook_executor;
        cfg.pwsh_shell_launcher = options.pwsh_shell_launcher;
        cfg.export_renderer = options.export_renderer;
        cfg.open_export_directory = options.open_export_directory;
        cfg.auto_title_executor = Some(
            options
                .auto_title_executor
                .unwrap_or_else(|| Arc::new(SilentNoopAutoTitleExecutor)),
        );
        cfg.port = Some(0);
        cfg.cwd = Some(fixture.root().to_owned());
        cfg.acquire_instance_lock = false;
        cfg.disable_global_hotkeys = true;
        cfg.mode_config = options.mode_config;
        cfg.static_dir = options
            .custom_static_dir
            .or_else(|| options.mount_web_static.then(repo_web_static_dir).flatten());

        let server = RunningServer::start(host, cfg).await?;
        let server_stop = server.state.server_stop.clone();

        Ok(Self {
            fixture,
            mock_llm,
            hub,
            event_ring,
            _event_guard: event_guard,
            server: Some(server),
            server_stop,
        })
    }

    pub fn server(&self) -> &RunningServer {
        self.server.as_ref().expect("server still running")
    }

    pub fn port(&self) -> u16 {
        self.server().port()
    }

    pub fn base_url(&self) -> String {
        self.server().base_url()
    }

    pub fn app_token(&self) -> &str {
        self.server().app_token()
    }

    pub fn mock_llm(&self) -> &MockLlmServer {
        self.mock_llm
            .as_ref()
            .expect("MockLlmServer not enabled in this harness")
    }

    pub fn recent_events(&self, limit: usize) -> Vec<CollectedEvent> {
        self.event_ring.recent(limit)
    }

    /// Creates a real `ClientHandle` wired to this in-process `RunningServer`.
    pub fn connect_app_client(
        &self,
        rt_handle: &tokio::runtime::Handle,
    ) -> Result<ClientHandle, String> {
        let self_id =
            ProcessIdentity::current().map_err(|e| format!("无法获取当前进程身份: {e}"))?;
        let http = AppHttpClient::new(self.port(), self.app_token())
            .map_err(|e| format!("无法创建 AppHttpClient: {e}"))?
            .with_collection_hub(Arc::clone(&self.hub));
        let endpoint = VerifiedServerEndpoint {
            kit_root: self.fixture.root().to_path_buf(),
            pid: self_id.pid,
            process_created: self_id.created,
            port: self.port(),
            version: format!("v{}", env!("CARGO_PKG_VERSION")),
            http,
            spawned_by_client: false,
        };
        CstClient::from_verified_endpoint(rt_handle, endpoint, None)
            .map_err(|e| format!("无法连接本地 RunningServer: {e}"))
    }

    pub fn request_stop(&self) {
        self.server_stop.cancel();
    }

    pub async fn shutdown(mut self) {
        if let Some(server) = self.server.take() {
            server.shutdown().await;
        }
        if let Some(mock) = self.mock_llm.take() {
            mock.shutdown().await;
        }
    }
}

impl Drop for E2eServerHarness {
    fn drop(&mut self) {
        // Non-blocking teardown only (`arch-boundaries` forbids `block_on` in `Drop`).
        self.server_stop.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::detect_unisolated_host_env;

    #[test]
    fn detects_provider_tokens_and_host_data_dir_override() {
        let found = detect_unisolated_host_env([
            ("Hf_Token", "hf_fake"),
            ("COPILOT_GITHUB_TOKEN", "ghu_fake"),
            ("DeepSeek_Api_Key", "sk-fake"),
            ("CST_PILOT_DATA_DIR", r"C:\Users\dev\data"),
            ("CST_E2E_LIVE_DS_CONSENT", "YES"),
            ("PATH", r"C:\Windows\System32"),
        ]);
        assert_eq!(
            found,
            vec![
                "COPILOT_GITHUB_TOKEN",
                "CST_E2E_LIVE_DS_CONSENT",
                "CST_PILOT_DATA_DIR",
                "DEEPSEEK_API_KEY",
                "HF_TOKEN",
            ]
        );
    }
}
