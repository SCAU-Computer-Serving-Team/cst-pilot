use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};

use cst_os::{KitLayout, strip_windows_verbatim_prefix};
use pi_agent::BoxFuture;
use pi_runtime::{
    CreateAgentSessionOptions, CreateAgentSessionResult, FileSettingsStorage, InitialModelPolicy,
    LoadExtensionsResult, LoadPromptTemplatesResult, LoadSkillsOptions, LoadSkillsResult,
    ResourceDiagnostic, ResourceExtensionPaths, ResourceLoader, SessionResources, SettingsManager,
    SettingsScope, SettingsStorage, SettingsUpdate, create_agent_session, load_skills,
    strip_json_comments,
};
use pi_session::{
    Extension, ExtensionFactory, ExtensionInitError, ExtensionRegistrar, ExtensionRunner,
    PromptContextFile, SessionBeforeEventOutput, SessionDataPolicy, ToolDefinition,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::auth::{AuthRuntime, Channel, oa::OaClient};
use crate::collect_bridge::{ObservingBitLockerHost, SessionCollectBridge};
use crate::telemetry::{TelemetryBinding, TelemetryOptions, TelemetryService, billing::OaBilling};
use crate::tools::{fff, path_guard::PathGuard, read as read_tool, web_access::WebAccess};
use crate::update::activity::ActivityGate;
use crate::update::service::{SessionRegistration, UpdateOptions, UpdateService};

pub const OPEN_TOOL_NAMES: &[&str] = &[
    "read",
    "ls",
    "disk",
    "sys",
    "startup",
    "eventlog",
    "driver",
    "runbook",
    "bitlocker",
    "fffind",
    "ffgrep",
    "web_search",
    "web_fetch",
    "get_search_content",
    "codemode",
    "pwsh",
];

pub const SKILL_NAMES: &[&str] = cst_updater::layout::REQUIRED_SKILL_NAMES;

type RunbookExportCache = Mutex<BTreeMap<(String, u64, String), u16>>;

/// Per-normalized-`kit_root` coordination primitives owned at the composition root.
/// Guarantees that every handle targeting the same canonical kit directory shares one
/// `ActivityGate` and per-root write serialization locks, while distinct kit roots stay isolated.
pub(crate) struct KitRootState {
    pub(crate) gate: Arc<ActivityGate>,
    pub(crate) auth_writes: Arc<tokio::sync::Mutex<()>>,
    pub(crate) runbook_writes: Arc<tokio::sync::Mutex<()>>,
    pub(crate) runbook_exported: Arc<RunbookExportCache>,
    pub(crate) telemetry_file_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) update_sessions: Arc<Mutex<Vec<Weak<crate::update::service::SessionRegistration>>>>,
    pub(crate) pwsh: Arc<crate::pwsh::PwshRuntime>,
}

struct WeakRootState {
    gate: Weak<ActivityGate>,
    auth_writes: Weak<tokio::sync::Mutex<()>>,
    runbook_writes: Weak<tokio::sync::Mutex<()>>,
    runbook_exported: Weak<RunbookExportCache>,
    telemetry_file_lock: Weak<tokio::sync::Mutex<()>>,
    update_sessions: Weak<Mutex<Vec<Weak<crate::update::service::SessionRegistration>>>>,
    pwsh: Weak<crate::pwsh::PwshRuntime>,
}

impl WeakRootState {
    fn is_alive(&self) -> bool {
        self.gate.strong_count() > 0
            || self.auth_writes.strong_count() > 0
            || self.runbook_writes.strong_count() > 0
            || self.runbook_exported.strong_count() > 0
            || self.telemetry_file_lock.strong_count() > 0
            || self.update_sessions.strong_count() > 0
            || self.pwsh.strong_count() > 0
    }
}

pub(crate) fn root_state_for(root: &Path) -> Result<Arc<KitRootState>, String> {
    let layout = KitLayout::new(root)?;
    let key = layout.normalized_key();
    static ROOTS: OnceLock<Mutex<BTreeMap<PathBuf, WeakRootState>>> = OnceLock::new();
    let mut roots = ROOTS
        .get_or_init(Default::default)
        .lock()
        .expect("kit root states");
    roots.retain(|_, weak| weak.is_alive());
    let entry = roots.entry(key).or_insert_with(|| WeakRootState {
        gate: Weak::new(),
        auth_writes: Weak::new(),
        runbook_writes: Weak::new(),
        runbook_exported: Weak::new(),
        telemetry_file_lock: Weak::new(),
        update_sessions: Weak::new(),
        pwsh: Weak::new(),
    });
    let gate = entry.gate.upgrade().unwrap_or_else(|| {
        let created = ActivityGate::new();
        entry.gate = Arc::downgrade(&created);
        created
    });
    let auth_writes = entry.auth_writes.upgrade().unwrap_or_else(|| {
        let created = Arc::new(tokio::sync::Mutex::new(()));
        entry.auth_writes = Arc::downgrade(&created);
        created
    });
    let runbook_writes = entry.runbook_writes.upgrade().unwrap_or_else(|| {
        let created = Arc::new(tokio::sync::Mutex::new(()));
        entry.runbook_writes = Arc::downgrade(&created);
        created
    });
    let runbook_exported = entry.runbook_exported.upgrade().unwrap_or_else(|| {
        let created = Arc::new(Mutex::default());
        entry.runbook_exported = Arc::downgrade(&created);
        created
    });
    let telemetry_file_lock = entry.telemetry_file_lock.upgrade().unwrap_or_else(|| {
        let created = Arc::new(tokio::sync::Mutex::new(()));
        entry.telemetry_file_lock = Arc::downgrade(&created);
        created
    });
    let update_sessions = entry.update_sessions.upgrade().unwrap_or_else(|| {
        let created = Arc::new(Mutex::default());
        entry.update_sessions = Arc::downgrade(&created);
        created
    });
    let pwsh = entry.pwsh.upgrade().unwrap_or_else(|| {
        let created = Arc::new(crate::pwsh::PwshRuntime::new(layout.root().to_path_buf()));
        entry.pwsh = Arc::downgrade(&created);
        created
    });
    Ok(Arc::new(KitRootState {
        gate,
        auth_writes,
        runbook_writes,
        runbook_exported,
        telemetry_file_lock,
        update_sessions,
        pwsh,
    }))
}

tokio::task_local! {
    static CURRENT_TOOL_EXECUTION_IDS: (String, String, String);
}

pub(crate) fn current_tool_execution_ids() -> Option<(String, String, String)> {
    CURRENT_TOOL_EXECUTION_IDS.try_with(Clone::clone).ok()
}

#[derive(Clone)]
struct AuthHooks {
    accounts: Arc<crate::auth::account::AccountService>,
    stop: CancellationToken,
    wake: Arc<tokio::sync::Notify>,
}

#[derive(Clone)]
struct StaticKitResources {
    skills: LoadSkillsResult,
    system_prompt: String,
    system_prompt_source: PathBuf,
    resource_count: usize,
}

#[derive(Clone)]
pub struct Kit {
    layout: KitLayout,
    guard: PathGuard,
    root_state: Arc<KitRootState>,
    collection_hub: Arc<cst_collect::CollectionHub>,
    cached_currency_map: Arc<OnceLock<Option<BTreeMap<String, String>>>>,
    cached_static_resources: Arc<Mutex<Option<Arc<StaticKitResources>>>>,
}

pub(crate) fn open_data_storage(
    layout: &KitLayout,
    create: bool,
) -> Result<(crate::runbook::storage::Storage, PathBuf), String> {
    if let Ok(rel) = layout.data_dir().strip_prefix(layout.root()) {
        let storage = crate::runbook::storage::Storage::new(layout.root())?;
        if create && !rel.as_os_str().is_empty() {
            let _ = storage.pin_directory(rel, true)?;
        }
        Ok((storage, rel.to_path_buf()))
    } else {
        if create {
            std::fs::create_dir_all(layout.data_dir())
                .map_err(|_| "用户数据目录无法创建。".to_owned())?;
        }
        let storage = crate::runbook::storage::Storage::new(layout.data_dir())?;
        Ok((storage, PathBuf::new()))
    }
}

impl Kit {
    pub fn new(root: impl AsRef<Path>) -> Result<Self, String> {
        let layout = KitLayout::new(root.as_ref())?;
        let root_state = root_state_for(layout.root())?;
        let collection_hub =
            cst_collect::CollectionHub::with_default_identity(cst_collect::ProcessRole::Server);
        let guard =
            PathGuard::from_layout(layout.clone()).with_collection_hub(collection_hub.clone());
        Ok(Self {
            layout,
            guard,
            root_state,
            collection_hub,
            cached_currency_map: Arc::new(OnceLock::new()),
            cached_static_resources: Arc::new(Mutex::new(None)),
        })
    }

    pub(crate) fn currency_map(&self) -> Option<BTreeMap<String, String>> {
        self.cached_currency_map
            .get_or_init(|| crate::telemetry::config::load_currency_map(self.root()))
            .clone()
    }

    pub fn with_collection_hub(mut self, hub: Arc<cst_collect::CollectionHub>) -> Self {
        self.guard = PathGuard::from_layout(self.layout.clone()).with_collection_hub(hub.clone());
        self.collection_hub = hub;
        self
    }

    pub fn collection_hub(&self) -> &Arc<cst_collect::CollectionHub> {
        &self.collection_hub
    }

    pub fn layout(&self) -> &KitLayout {
        &self.layout
    }

    pub fn root(&self) -> &Path {
        self.layout.root()
    }

    pub fn app_dir(&self) -> PathBuf {
        self.layout.app_dir()
    }

    pub fn data_dir(&self) -> &Path {
        self.layout.data_dir()
    }

    pub fn config_dir(&self) -> PathBuf {
        self.layout.config_dir()
    }

    /// Evaluates shared PowerShell 7 runtime integrity and per-entry availability (sandbox/runbook/shell).
    pub fn pwsh_capabilities(
        &self,
        runbook_exec_disabled: bool,
        shell_blocked_reason: Option<String>,
        is_admin: bool,
    ) -> crate::pwsh::PwshCapabilities {
        let pwsh_enabled = read_pwsh_enabled(&self.config_dir().join("settings.json"));
        let degraded = self.root_state.pwsh.degraded_reason();
        crate::pwsh::PwshCapabilities::evaluate(
            self.root(),
            pwsh_enabled,
            runbook_exec_disabled,
            degraded,
            shell_blocked_reason,
            is_admin,
        )
    }

    /// Shuts down the persistent read-only PowerShell sandbox worker if running.
    pub async fn shutdown_pwsh_worker(&self) {
        self.root_state.pwsh.shutdown().await;
    }

    /// Names of bundled skills exposed by the current tool configuration.
    pub fn enabled_skill_names(&self) -> impl Iterator<Item = &'static str> {
        let pwsh_enabled = read_pwsh_enabled(&self.config_dir().join("settings.json"));
        SKILL_NAMES
            .iter()
            .copied()
            .filter(move |name| pwsh_enabled || *name != crate::pwsh::PWSH_TOOL_NAME)
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.layout.sessions_dir()
    }

    pub fn inbox_dir(&self) -> PathBuf {
        self.layout.inbox_dir()
    }

    pub fn exports_dir(&self) -> PathBuf {
        self.layout.exports_dir()
    }

    pub fn telemetry_data_dir(&self) -> PathBuf {
        self.layout.telemetry_data_dir()
    }

    pub fn locks_dir(&self) -> PathBuf {
        self.layout.locks_dir()
    }

    pub fn fonts_dir(&self) -> PathBuf {
        self.layout.fonts_dir()
    }

    pub fn path_guard(&self) -> &PathGuard {
        &self.guard
    }

    pub fn activity_gate(&self) -> &Arc<ActivityGate> {
        &self.root_state.gate
    }

    /// Initializes missing user config files in `data/config/` from read-only `app/defaults/`.
    /// Never overwrites existing user configuration files.
    pub fn ensure_default_configs(&self) -> Result<(), String> {
        use crate::runbook::storage::StorageAtomicExt;
        let defaults_dir = self.layout.defaults_dir();
        if !defaults_dir.is_dir() {
            return Ok(());
        }
        let app_storage = crate::runbook::storage::Storage::new(self.layout.root())?;
        let _defaults_pin = app_storage.pin_directory(Path::new("app/defaults"), false)?;
        let mut missing = Vec::new();
        for name in [
            "settings.json",
            "models-store.json",
            "telemetry.json",
            "web-search.json",
        ] {
            let target = self.config_dir().join(name);
            let source = defaults_dir.join(name);
            if !target.exists() && source.is_file() {
                missing.push((name, source));
            }
        }
        if missing.is_empty() {
            return Ok(());
        }
        let (data_storage, data_rel) = open_data_storage(&self.layout, true)?;
        let cfg_rel = data_rel.join("config");
        let _cfg_pin = data_storage.pin_directory(&cfg_rel, true)?;
        let cancel = CancellationToken::new();
        for (name, source) in missing {
            let target = data_storage.root.join(&cfg_rel).join(name);
            if target.exists() {
                continue;
            }
            if let Some(bytes) = app_storage.read_limited(&source, 8 * 1024 * 1024)? {
                let _ = data_storage.atomic(&target, &bytes, false, &cancel);
                cst_collect::emit_collected!(
                    &self.collection_hub,
                    cst_collect::EventDomain::Lifecycle,
                    cst_collect::SeverityLevel::Info,
                    "lifecycle.config_loaded",
                    format!("初始化默认配置 {name}") => |d| d.with_attributes(
                        cst_collect::CollectedPayload::lifecycle(cst_collect::LifecycleAttributes {
                            config_file: Some(name.to_owned()),
                            ..Default::default()
                        })
                    )
                );
            }
        }
        Ok(())
    }

    /// Keep model/UI/session options; replace all resource and tool policy overrides.
    /// Only implemented business tools are activated. No built-in ls fallback is exposed.
    pub fn session_options(
        &self,
        options: CreateAgentSessionOptions,
    ) -> Result<CreateAgentSessionOptions, String> {
        crate::update::service::startup_check(self.root())?;
        self.ensure_default_configs()?;
        self.session_options_with_auth(options, None, None, None, None, None, None, None)
    }

    /// Validate local assembly during an updater-owned transaction without constructing all tools.
    pub(crate) fn check_resources(&self) -> Result<(), String> {
        self.activity_gate().check()?;
        let app = self
            .app_dir()
            .canonicalize()
            .map_err(|_| "工具包程序资源目录无法读取。")?;
        for name in SKILL_NAMES {
            Self::resource_in(&app, &format!("skills/{name}/SKILL.md"))?;
        }
        cst_os::Storage::new(self.root())?.read_system_prompt()?;
        WebAccess::from_config(&self.config_dir().join("web-search.json"))?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn session_options_with_auth(
        &self,
        mut options: CreateAgentSessionOptions,
        auth: Option<AuthHooks>,
        auth_runtime: Option<AuthRuntime>,
        telemetry: Option<Arc<TelemetryBinding>>,
        collect_bridge: Option<Arc<SessionCollectBridge>>,
        updates: Option<Arc<UpdateService>>,
        bitlocker_executor: Option<crate::bitlocker::core::Executor>,
        bitlocker_host: Option<Arc<dyn crate::bitlocker::BitLockerHostChannel>>,
    ) -> Result<CreateAgentSessionOptions, String> {
        self.activity_gate().check()?;
        let cwd_canonical = options
            .cwd
            .clone()
            .unwrap_or_else(|| self.root().to_path_buf())
            .canonicalize()
            .map_err(|_| "工作目录无法读取。")?;
        let cwd = strip_windows_verbatim_prefix(&cwd_canonical);
        let config_dir = strip_windows_verbatim_prefix(&self.config_dir());
        let sessions_dir = strip_windows_verbatim_prefix(&self.sessions_dir());
        let locks_dir = strip_windows_verbatim_prefix(&self.locks_dir());
        let settings = SettingsManager::from_storage(
            Arc::new(KitSettingsStorage(
                FileSettingsStorage::with_lock_dir(&cwd, &config_dir, &locks_dir),
                self.activity_gate().clone(),
                self.collection_hub.clone(),
            )),
            false,
        );
        let observed_bitlocker_host =
            bitlocker_host.map(|h| ObservingBitLockerHost::wrap(h, self.collection_hub.clone()));
        let mut extension = CstPilotExtension::new_with_bitlocker_and_auth(
            self,
            bitlocker_executor,
            observed_bitlocker_host,
            auth_runtime,
        )?;
        extension.auth = auth;
        extension.telemetry = telemetry;
        extension.collect_bridge = collect_bridge;
        let update_command = updates.is_some();
        extension.updates = updates;
        let active = extension.tool_names();
        let factory: ExtensionFactory =
            Arc::new(move || Ok(Box::new(extension.clone()) as Box<dyn Extension>));
        let static_res = self.load_static_resources(false)?;
        cst_collect::emit_collected!(
            &self.collection_hub,
            cst_collect::EventDomain::Lifecycle,
            cst_collect::SeverityLevel::Debug,
            "lifecycle.resource_loaded",
            "完成内置技能与系统提示词装配" => |d| d.with_attributes(
                cst_collect::CollectedPayload::lifecycle(cst_collect::LifecycleAttributes {
                    resource_kind: Some("skills_and_prompt".to_owned()),
                    resource_count: Some(static_res.resource_count),
                    ..Default::default()
                })
            )
        );
        let resources =
            CachedKitResourceLoader::new(self.clone(), cwd.clone(), factory, static_res);
        options.data_policy = Some(Arc::new(CompositeDataPolicy {
            gate: self.activity_gate().clone(),
            update_command,
            codemode_settings: config_dir.join("settings.json"),
            privacy: crate::bitlocker::credentials::PrivacyPolicy,
        }));
        options.cwd = Some(cwd);
        options.agent_dir = Some(config_dir);
        options.sessions_dir = Some(sessions_dir);
        options.project_trusted = Some(false);
        options.settings_manager = Some(settings);
        options.resource_loader = Some(Arc::new(resources));
        options.extension_factories.clear();
        options.custom_tools.clear();
        options.tools_options = None;
        options.tools = Some(active);
        options.exclude_tools = None;
        options.no_tools = None;
        Ok(options)
    }

    pub async fn create_session(
        &self,
        options: CreateAgentSessionOptions,
        channel: Channel,
    ) -> Result<KitSession, String> {
        crate::update::service::startup_check(self.root())?;
        self.ensure_default_configs()?;
        let _activity = self.activity_gate().enter()?;
        let auth = AuthRuntime::create(self.root(), channel, OaClient::official()?).await?;
        self.create_session_with_auth(options, auth).await
    }

    /// A trusted host may share AuthRuntime across sessions or inject a local OA for tests.
    pub async fn create_session_with_auth(
        &self,
        options: CreateAgentSessionOptions,
        auth: AuthRuntime,
    ) -> Result<KitSession, String> {
        self.create_session_with_services(options, auth, TelemetryOptions::default())
            .await
    }

    /// Test/local hosts may inject a transport and an environment probe without touching production.
    pub async fn create_session_with_services(
        &self,
        options: CreateAgentSessionOptions,
        auth: AuthRuntime,
        telemetry_options: TelemetryOptions,
    ) -> Result<KitSession, String> {
        self.create_session_with_update(options, auth, telemetry_options, Default::default())
            .await
    }

    /// Release key, update transport and launcher injection are trusted host configuration.
    pub async fn create_session_with_update(
        &self,
        options: CreateAgentSessionOptions,
        auth: AuthRuntime,
        telemetry_options: TelemetryOptions,
        update_options: UpdateOptions,
    ) -> Result<KitSession, String> {
        crate::update::service::startup_check(self.root())?;
        self.ensure_default_configs()?;
        let _activity = self.activity_gate().enter()?;
        if auth.files.path("") != self.config_dir() {
            return Err("会话与认证目录不一致。".into());
        }
        let auth = auth.with_collection_hub(self.collection_hub.clone());
        let updates = UpdateService::new(
            self.root(),
            auth.catalog.client.host(),
            self.activity_gate().clone(),
            update_options,
        )?;
        let telemetry_service = TelemetryService::load(
            self.root(),
            Arc::new(auth.runtime().credentials().clone()),
            Arc::new(OaBilling::from_auth(&auth)),
            telemetry_options,
        )
        .await?;
        if let Some(ref ts) = telemetry_service {
            ts.set_collection_hub(self.collection_hub.clone());
        }
        let stop = CancellationToken::new();
        let wake = Arc::new(tokio::sync::Notify::new());
        let bitlocker_executor = crate::bitlocker::core::Executor::new(Arc::new(
            crate::bitlocker::wmi_encryptable::WindowsBitLocker,
        ));
        let opened = open_session_inner(
            self,
            &auth,
            telemetry_service.as_ref(),
            &updates,
            &bitlocker_executor,
            HostedSessionOptions::from(options),
            stop.clone(),
            wake.clone(),
        )
        .await?;
        let maintenance_auth = opened.auth.clone();
        let cancel = stop.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    _ = maintenance_auth.refresh(false) => ()
                }
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    _ = wake.notified() => (),
                    _ = tokio::time::sleep(std::time::Duration::from_secs(30)) => ()
                }
            }
        });
        Ok(KitSession {
            updates: opened.updates,
            _update_registration: opened.update_registration,
            created: opened.created,
            auth: opened.auth,
            stop: opened.stop,
            maintenance: task,
            telemetry: opened.telemetry,
            _collect_bridge: opened.collect_bridge,
            unsubscribe: opened.unsubscribe,
            bitlocker_verification: opened.bitlocker_verification,
        })
    }

    fn load_static_resources(&self, force_reload: bool) -> Result<Arc<StaticKitResources>, String> {
        if !force_reload
            && let Some(cached) = self
                .cached_static_resources
                .lock()
                .expect("static resources lock")
                .clone()
        {
            return Ok(cached);
        }
        let app = self
            .app_dir()
            .canonicalize()
            .map_err(|_| "工具包程序资源目录无法读取。")?;
        let mut skill_paths = Vec::with_capacity(SKILL_NAMES.len());
        for name in SKILL_NAMES {
            skill_paths.push(Self::resource_in(&app, &format!("skills/{name}/SKILL.md"))?);
        }
        let (prompt_path, system_prompt) =
            cst_os::Storage::new(self.root())?.read_system_prompt()?;
        let resource_count = skill_paths.len() + 1;
        let skills = load_skills(&LoadSkillsOptions {
            cwd: strip_windows_verbatim_prefix(self.root()),
            agent_dir: strip_windows_verbatim_prefix(&self.config_dir()),
            skill_paths,
            include_defaults: false,
        });
        let loaded = Arc::new(StaticKitResources {
            skills,
            system_prompt,
            system_prompt_source: prompt_path,
            resource_count,
        });
        *self
            .cached_static_resources
            .lock()
            .expect("static resources lock") = Some(Arc::clone(&loaded));
        Ok(loaded)
    }

    fn resource_in(app: &Path, relative: &str) -> Result<PathBuf, String> {
        let path = app
            .join(relative)
            .canonicalize()
            .map_err(|_| format!("工具包缺少资源：{relative}"))?;
        if !path.starts_with(app) || !path.is_file() {
            return Err(format!("工具包资源越界或不是文件：{relative}"));
        }
        Ok(path)
    }
}

/// Lightweight per-session `ResourceLoader` that reuses `Kit`'s cached immutable skills and
/// system prompt text across sessions while still constructing an isolated `ExtensionRunner`.
struct CachedKitResourceLoader {
    kit: Kit,
    cwd: PathBuf,
    factory: ExtensionFactory,
    static_res: RwLock<Arc<StaticKitResources>>,
    last_ext: RwLock<LoadExtensionsResult>,
}

impl CachedKitResourceLoader {
    fn new(
        kit: Kit,
        cwd: PathBuf,
        factory: ExtensionFactory,
        static_res: Arc<StaticKitResources>,
    ) -> Self {
        let cwd_str = cwd.to_string_lossy().into_owned();
        Self {
            kit,
            cwd,
            factory,
            static_res: RwLock::new(static_res),
            last_ext: RwLock::new(LoadExtensionsResult {
                runner: ExtensionRunner::empty(&cwd_str),
                extension_paths: Vec::new(),
                errors: Vec::new(),
                warnings: Vec::new(),
            }),
        }
    }

    fn enabled_skills(&self, resources: &StaticKitResources) -> LoadSkillsResult {
        let mut skills = resources.skills.clone();
        if !read_pwsh_enabled(&self.kit.config_dir().join("settings.json")) {
            skills
                .skills
                .retain(|skill| skill.name != crate::pwsh::PWSH_TOOL_NAME);
        }
        skills
    }

    fn enabled_prompt(&self, resources: &StaticKitResources) -> String {
        if read_pwsh_enabled(&self.kit.config_dir().join("settings.json")) {
            return resources.system_prompt.clone();
        }
        strip_pwsh_prompt_guidance(&resources.system_prompt)
    }
}

fn strip_pwsh_prompt_guidance(prompt: &str) -> String {
    let mentions_pwsh = |text: &str| text.contains("`tools.pwsh`") || text.contains("`pwsh`");
    let mut out = String::with_capacity(prompt.len());
    for line in prompt.split_inclusive('\n') {
        if !mentions_pwsh(line) {
            out.push_str(line);
            continue;
        }
        let trimmed = line.trim_start();
        let after_number = trimmed.trim_start_matches(|c: char| c.is_ascii_digit());
        let list_item = ["- ", "* ", "+ "]
            .iter()
            .any(|marker| trimmed.starts_with(*marker))
            || (after_number.len() < trimmed.len()
                && (after_number.starts_with(". ") || after_number.starts_with(") ")));
        if list_item || trimmed.starts_with('|') {
            continue;
        }
        let has_crlf = line.ends_with("\r\n");
        let has_lf = line.ends_with('\n');
        let body = line.trim_end_matches(&['\r', '\n'][..]);
        let kept: String = body
            .split_inclusive('。')
            .filter(|sentence| !mentions_pwsh(sentence))
            .collect();
        if !kept.trim().is_empty() {
            out.push_str(&kept);
            if has_crlf {
                out.push_str("\r\n");
            } else if has_lf {
                out.push('\n');
            }
        }
    }
    out
}

impl CachedKitResourceLoader {
    fn build_extensions_result(&self) -> Result<LoadExtensionsResult, String> {
        let cwd_str = self.cwd.to_string_lossy().into_owned();
        let instance = (self.factory)().map_err(|e| e.to_string())?;
        let runner = ExtensionRunner::from_extensions(&cwd_str, vec![instance])
            .map_err(|e| e.to_string())?;
        let extension_paths = runner.get_extension_paths();
        let warnings = runner
            .get_omitted_extension_warnings()
            .into_iter()
            .map(|w| ResourceDiagnostic {
                kind: w.kind,
                message: w.message,
                path: Some(w.path),
                collision: None,
            })
            .collect();
        Ok(LoadExtensionsResult {
            runner,
            extension_paths,
            errors: Vec::new(),
            warnings,
        })
    }
}

impl ResourceLoader for CachedKitResourceLoader {
    fn get_extensions(&self) -> LoadExtensionsResult {
        self.last_ext.read().expect("last_ext lock").clone()
    }

    fn acquire_session_extension_runner(&self) -> Result<ExtensionRunner, ExtensionInitError> {
        let cwd_str = self.cwd.to_string_lossy().into_owned();
        let instance = (self.factory)()?;
        ExtensionRunner::from_extensions(&cwd_str, vec![instance])
    }

    fn get_skills(&self) -> LoadSkillsResult {
        self.enabled_skills(&self.static_res.read().expect("static_res lock"))
    }

    fn get_prompts(&self) -> LoadPromptTemplatesResult {
        LoadPromptTemplatesResult::default()
    }

    fn get_agents_files(&self) -> Vec<PromptContextFile> {
        Vec::new()
    }

    fn get_system_prompt(&self) -> Option<String> {
        Some(self.enabled_prompt(&self.static_res.read().expect("static_res lock")))
    }

    fn get_system_prompt_source(&self) -> Option<PathBuf> {
        Some(
            self.static_res
                .read()
                .expect("static_res lock")
                .system_prompt_source
                .clone(),
        )
    }

    fn get_append_system_prompt(&self) -> Vec<String> {
        Vec::new()
    }

    fn get_append_system_prompt_sources(&self) -> Vec<PathBuf> {
        Vec::new()
    }

    fn extend_resources(&self, _paths: ResourceExtensionPaths) -> Result<(), String> {
        Ok(())
    }

    fn reload(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let fresh = self.kit.load_static_resources(true)?;
            *self.static_res.write().expect("static_res lock") = fresh;
            let ext = self.build_extensions_result()?;
            *self.last_ext.write().expect("last_ext lock") = ext;
            Ok(())
        })
    }

    fn load_session_resources(
        &self,
        reload: bool,
    ) -> BoxFuture<'_, Result<SessionResources, String>> {
        Box::pin(async move {
            let static_res = if reload {
                let fresh = self.kit.load_static_resources(true)?;
                *self.static_res.write().expect("static_res lock") = Arc::clone(&fresh);
                fresh
            } else {
                Arc::clone(&self.static_res.read().expect("static_res lock"))
            };
            let ext = self.build_extensions_result()?;
            *self.last_ext.write().expect("last_ext lock") = ext.clone();
            Ok(SessionResources {
                extensions: ext,
                skills: self.enabled_skills(&static_res),
                prompts: LoadPromptTemplatesResult::default(),
                agents_files: Vec::new(),
                system_prompt: Some(self.enabled_prompt(&static_res)),
                append_system_prompt: Vec::new(),
            })
        })
    }
}

struct OpenedSessionParts {
    updates: Arc<UpdateService>,
    update_registration: Arc<SessionRegistration>,
    created: CreateAgentSessionResult,
    auth: AuthRuntime,
    bitlocker_verification: Option<Value>,
    stop: CancellationToken,
    telemetry: Option<Arc<TelemetryBinding>>,
    collect_bridge: Option<Arc<SessionCollectBridge>>,
    unsubscribe: Option<Box<dyn FnOnce() + Send + Sync>>,
}

/// Shared session assembly kernel used by both `Kit::create_session*` and `KitHost::open_session`.
#[allow(clippy::too_many_arguments)]
async fn open_session_inner(
    kit: &Kit,
    auth: &AuthRuntime,
    telemetry_service: Option<&Arc<TelemetryService>>,
    updates: &Arc<UpdateService>,
    bitlocker_executor: &crate::bitlocker::core::Executor,
    mut hosted: HostedSessionOptions,
    session_stop: CancellationToken,
    wake: Arc<tokio::sync::Notify>,
) -> Result<OpenedSessionParts, String> {
    let host_ui = hosted
        .session
        .ui_context
        .clone()
        .unwrap_or_else(|| Arc::new(pi_session::NoOpUiContext::new()));
    hosted.session.model_runtime = Some(auth.runtime().clone());
    hosted.session.initial_model_policy = InitialModelPolicy::FixedIdentity {
        default_provider: "deepseek".into(),
        default_model_id: "deepseek-flash".into(),
        preserve_unauthenticated: true,
    };
    let source = hosted
        .telemetry_source
        .unwrap_or(match hosted.session.mode {
            Some(pi_session::ExtensionMode::Interactive) => "tui",
            _ => "web",
        });
    let telemetry = telemetry_service.map(|service| TelemetryBinding::new(service.clone(), source));
    let session_cwd = hosted
        .session
        .cwd
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| kit.layout().display_root().to_string_lossy().into_owned());
    let currency_map = kit.currency_map();
    let collect_bridge = Some(SessionCollectBridge::new(
        kit.collection_hub().clone(),
        source,
        session_cwd,
        currency_map,
    ));
    let session_options = kit.session_options_with_auth(
        hosted.session,
        Some(AuthHooks {
            accounts: auth.accounts.clone(),
            stop: session_stop.clone(),
            wake,
        }),
        Some(auth.clone()),
        telemetry.clone(),
        collect_bridge.clone(),
        Some(updates.clone()),
        Some(bitlocker_executor.clone()),
        hosted.bitlocker_host,
    )?;
    let created = Box::pin(create_agent_session(session_options)).await?;
    let bitlocker_verification = bitlocker_executor
        .reconcile(
            &created.session.startup_reconciliation_report(),
            session_stop.child_token(),
        )
        .await;
    if let Some(result) = &bitlocker_verification {
        created
            .session
            .with_session_manager_mut(|manager| {
                manager.append_custom_entry(
                    crate::bitlocker::VERIFICATION_CUSTOM_TYPE,
                    Some(result.clone()),
                )
            })
            .map_err(|_| "BitLocker 中断复查记录无法保存。")?;
        cst_collect::emit_collected!(
            kit.collection_hub(),
            cst_collect::EventDomain::Session,
            cst_collect::SeverityLevel::Warn,
            "session.startup_reconciled",
            "完成启动时未决 BitLocker 状态复查" => |d| d
                .with_session_id(Some(created.session.session_id()))
                .with_attributes(cst_collect::CollectedPayload::session(
                    cst_collect::SessionAttributes {
                        channel: Some(source.to_owned()),
                        reconciled_target: Some("bitlocker".to_owned()),
                        ..Default::default()
                    },
                ))
        );
    }
    let telemetry_weak = telemetry.as_ref().map(Arc::downgrade);
    let collect_weak = collect_bridge.as_ref().map(Arc::downgrade);
    // Execute telemetry's state machine & controlled clock FIRST before observer bridge (`P1-04`).
    let unsubscribe = Some(created.session.subscribe(Arc::new(move |event| {
        if let Some(weak_t) = &telemetry_weak
            && let Some(tb) = weak_t.upgrade()
        {
            tb.on_session_event(event.clone());
        }
        if let Some(weak_c) = &collect_weak
            && let Some(cb) = weak_c.upgrade()
        {
            cb.on_session_event(event);
        }
    })));
    let session_auth = auth.clone().with_runtime(created.model_runtime.clone());
    let registration = updates.attach(
        created.session.clone(),
        telemetry.as_ref().map(|binding| binding.service.clone()),
        session_stop.clone(),
        host_ui,
    );
    Ok(OpenedSessionParts {
        updates: updates.clone(),
        update_registration: registration,
        created,
        auth: session_auth,
        bitlocker_verification,
        stop: session_stop,
        telemetry,
        collect_bridge,
        unsubscribe,
    })
}

/// Owns the background catalog task; dropping this wrapper cancels it.
/// Call shutdown to also close the underlying session through its lifecycle hooks.
pub struct KitSession {
    pub updates: Arc<UpdateService>,
    _update_registration: Arc<SessionRegistration>,
    pub created: CreateAgentSessionResult,
    pub auth: AuthRuntime,
    /// Present only after unresolved BitLocker calls were queried during startup.
    pub bitlocker_verification: Option<Value>,
    stop: CancellationToken,
    maintenance: tokio::task::JoinHandle<()>,
    telemetry: Option<Arc<TelemetryBinding>>,
    _collect_bridge: Option<Arc<SessionCollectBridge>>,
    unsubscribe: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl KitSession {
    pub fn telemetry(&self) -> Option<Arc<TelemetryService>> {
        self.telemetry.as_ref().map(|b| b.service.clone())
    }

    pub async fn finalize_telemetry(&self, reason: &str) {
        if let Some(binding) = &self.telemetry {
            binding.finalize(reason, None).await;
        }
    }

    pub async fn shutdown(&self) -> Result<(), String> {
        self.stop.cancel();
        self.created.session.shutdown().await
    }
}

impl Drop for KitSession {
    fn drop(&mut self) {
        self.stop.cancel();
        self.maintenance.abort();
        if let Some(unsubscribe) = self.unsubscribe.take() {
            unsubscribe();
        }
        if let Some(binding) = &self.telemetry {
            binding.abandon();
        }
    }
}

#[derive(Default)]
pub struct HostedSessionOptions {
    pub session: CreateAgentSessionOptions,
    pub bitlocker_host: Option<Arc<dyn crate::bitlocker::BitLockerHostChannel>>,
    pub telemetry_source: Option<&'static str>,
}

impl From<CreateAgentSessionOptions> for HostedSessionOptions {
    fn from(session: CreateAgentSessionOptions) -> Self {
        Self {
            session,
            bitlocker_host: None,
            telemetry_source: None,
        }
    }
}

struct KitHostMaintenance {
    stop: CancellationToken,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for KitHostMaintenance {
    fn drop(&mut self) {
        self.stop.cancel();
        self.handle.abort();
    }
}

/// Shared multi-session host for `cst-server`, owning one catalog maintenance loop
/// and shared `AuthRuntime`, `TelemetryService`, and `UpdateService`.
#[derive(Clone)]
pub struct KitHost {
    kit: Kit,
    auth: AuthRuntime,
    telemetry: Option<Arc<TelemetryService>>,
    updates: Arc<UpdateService>,
    bitlocker_executor: crate::bitlocker::core::Executor,
    stop: CancellationToken,
    wake: Arc<tokio::sync::Notify>,
    _maintenance: Arc<KitHostMaintenance>,
}

impl KitHost {
    pub async fn new(
        kit: Kit,
        auth: AuthRuntime,
        telemetry_options: TelemetryOptions,
        update_options: UpdateOptions,
    ) -> Result<Self, String> {
        crate::update::service::startup_check(kit.root())?;
        kit.ensure_default_configs()?;
        if auth.files.path("") != kit.config_dir() {
            return Err("会话与认证目录不一致。".into());
        }
        let auth = auth.with_collection_hub(kit.collection_hub().clone());
        let updates = UpdateService::new(
            kit.root(),
            auth.catalog.client.host(),
            kit.activity_gate().clone(),
            update_options,
        )?;
        updates.set_handoff_log_context(
            Some(kit.layout().display_data_dir()),
            std::env::var("CST_LOG")
                .ok()
                .filter(|v| !v.trim().is_empty()),
        );
        let hub_for_updates = kit.collection_hub().clone();
        updates.subscribe_status(Arc::new(move |status| {
            let phase_str = serde_json::to_value(status)
                .ok()
                .and_then(|v| v.get("phase").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_else(|| "unknown".to_owned());
            let target_ver = serde_json::to_value(status).ok().and_then(|v| {
                v.get("targetVersion")
                    .or_else(|| v.pointer("/available/version"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
            cst_collect::emit_collected!(
                &hub_for_updates,
                cst_collect::EventDomain::Lifecycle,
                cst_collect::SeverityLevel::Info,
                "update.phase_changed",
                format!("在线升级阶段变更：{phase_str}") => |d| d.with_attributes(
                    cst_collect::CollectedPayload::lifecycle(cst_collect::LifecycleAttributes {
                        update_phase: Some(phase_str),
                        target_version: target_ver,
                        ..Default::default()
                    })
                )
            );
        }));
        let telemetry = TelemetryService::load(
            kit.root(),
            Arc::new(auth.runtime().credentials().clone()),
            Arc::new(OaBilling::from_auth(&auth)),
            telemetry_options,
        )
        .await?;
        if let Some(ref ts) = telemetry {
            ts.set_collection_hub(kit.collection_hub().clone());
        }
        let stop = CancellationToken::new();
        let wake = Arc::new(tokio::sync::Notify::new());
        let maintenance_auth = auth.clone();
        let cancel = stop.clone();
        let wake_task = wake.clone();
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    _ = maintenance_auth.refresh(false) => ()
                }
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    _ = wake_task.notified() => (),
                    _ = tokio::time::sleep(std::time::Duration::from_secs(30)) => ()
                }
            }
        });
        Ok(Self {
            kit,
            auth,
            telemetry,
            updates,
            bitlocker_executor: crate::bitlocker::core::Executor::new(Arc::new(
                crate::bitlocker::wmi_encryptable::WindowsBitLocker,
            )),
            stop: stop.clone(),
            wake,
            _maintenance: Arc::new(KitHostMaintenance { stop, handle }),
        })
    }

    pub fn with_bitlocker_executor(mut self, executor: crate::bitlocker::core::Executor) -> Self {
        self.bitlocker_executor = executor;
        self
    }

    pub fn with_telemetry(mut self, telemetry: Option<Arc<TelemetryService>>) -> Self {
        self.telemetry = telemetry;
        self
    }

    pub fn kit(&self) -> &Kit {
        &self.kit
    }

    pub fn collection_hub(&self) -> &Arc<cst_collect::CollectionHub> {
        self.kit.collection_hub()
    }

    pub fn auth(&self) -> &AuthRuntime {
        &self.auth
    }

    pub fn telemetry(&self) -> Option<&Arc<TelemetryService>> {
        self.telemetry.as_ref()
    }

    pub fn updates(&self) -> &Arc<UpdateService> {
        &self.updates
    }

    pub fn wake_catalog(&self) {
        self.wake.notify_one();
    }

    pub async fn open_session(
        &self,
        options: impl Into<HostedSessionOptions>,
    ) -> Result<HostedSession, String> {
        let _activity = self.kit.activity_gate().enter()?;
        let session_stop = self.stop.child_token();
        let opened = open_session_inner(
            &self.kit,
            &self.auth,
            self.telemetry.as_ref(),
            &self.updates,
            &self.bitlocker_executor,
            options.into(),
            session_stop,
            self.wake.clone(),
        )
        .await?;
        Ok(HostedSession {
            updates: opened.updates,
            _update_registration: opened.update_registration,
            created: opened.created,
            auth: opened.auth,
            bitlocker_verification: opened.bitlocker_verification,
            stop: opened.stop,
            telemetry: opened.telemetry,
            _collect_bridge: opened.collect_bridge,
            unsubscribe: opened.unsubscribe,
        })
    }

    pub async fn shutdown(&self) {
        self.shutdown_with_reason("quit").await;
    }

    pub async fn shutdown_with_reason(&self, reason: &str) {
        self.stop.cancel();
        self.auth.runtime().settle_credential_writes().await;
        self.kit.root_state.pwsh.shutdown().await;
        if let Some(telemetry) = &self.telemetry {
            telemetry.close_process(reason).await;
        }
    }
}

pub struct HostedSession {
    pub updates: Arc<UpdateService>,
    _update_registration: Arc<SessionRegistration>,
    pub created: CreateAgentSessionResult,
    pub auth: AuthRuntime,
    /// Present only after unresolved BitLocker calls were queried during startup.
    pub bitlocker_verification: Option<Value>,
    stop: CancellationToken,
    telemetry: Option<Arc<TelemetryBinding>>,
    _collect_bridge: Option<Arc<SessionCollectBridge>>,
    unsubscribe: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl HostedSession {
    pub fn session(&self) -> &pi_session::AgentSession {
        &self.created.session
    }

    pub fn telemetry(&self) -> Option<Arc<TelemetryService>> {
        self.telemetry.as_ref().map(|b| b.service.clone())
    }

    pub async fn finalize_telemetry(&self, reason: &str) {
        if let Some(binding) = &self.telemetry {
            binding.finalize(reason, None).await;
        }
    }

    pub async fn shutdown(&self) -> Result<(), String> {
        self.stop.cancel();
        self.created.session.shutdown().await
    }
}

impl Drop for HostedSession {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(unsubscribe) = self.unsubscribe.take() {
            unsubscribe();
        }
        if let Some(binding) = &self.telemetry {
            binding.abandon();
        }
    }
}

/// Composes `ActivityGate` admission with BitLocker privacy redaction explicitly in `kit.rs`.
struct CompositeDataPolicy {
    gate: Arc<ActivityGate>,
    update_command: bool,
    codemode_settings: PathBuf,
    privacy: crate::bitlocker::credentials::PrivacyPolicy,
}

impl SessionDataPolicy for CompositeDataPolicy {
    fn admit_input(
        &self,
        text: &str,
        commands_enabled: bool,
    ) -> Result<Option<Box<dyn Send>>, String> {
        if self.update_command
            && commands_enabled
            && text.starts_with("/update")
            && text.split_whitespace().next() == Some("/update")
        {
            return Ok(None);
        }
        Ok(Some(Box::new(self.gate.enter()?)))
    }

    fn managed_tool_enabled(&self, name: &str) -> Option<bool> {
        if name == crate::codemode::CODEMODE_TOOL_NAME {
            return Some(
                SettingsManager::read_codemode_enabled(&self.codemode_settings).unwrap_or(false),
            );
        }
        if name == crate::pwsh::PWSH_TOOL_NAME {
            return Some(read_pwsh_enabled(&self.codemode_settings));
        }
        None
    }

    fn persisted_input(&self, text: &str) -> Result<String, String> {
        self.privacy.persisted_input(text)
    }

    fn persisted_message(
        &self,
        message: pi_agent::AgentMessage,
    ) -> Result<pi_agent::AgentMessage, String> {
        self.privacy.persisted_message(message)
    }

    fn project_event(
        &self,
        event: pi_session::AgentSessionEvent,
    ) -> Result<pi_session::AgentSessionEvent, String> {
        self.privacy.project_event(event)
    }
}

#[derive(Clone)]
pub struct CstPilotExtension {
    tools: Vec<ToolDefinition>,
    pwsh: Arc<crate::pwsh::PwshRuntime>,
    credentials: crate::bitlocker::credentials::Vault,
    env_hook: crate::env_hook::EnvSnapshotHook,
    auth: Option<AuthHooks>,
    telemetry: Option<Arc<TelemetryBinding>>,
    collect_bridge: Option<Arc<SessionCollectBridge>>,
    updates: Option<Arc<UpdateService>>,
    gate: Arc<ActivityGate>,
}

impl CstPilotExtension {
    pub fn new(kit: &Kit) -> Result<Self, String> {
        Self::new_with_bitlocker(kit, None, None)
    }

    pub fn new_with_bitlocker(
        kit: &Kit,
        bitlocker_executor: Option<crate::bitlocker::core::Executor>,
        bitlocker_host: Option<Arc<dyn crate::bitlocker::BitLockerHostChannel>>,
    ) -> Result<Self, String> {
        Self::new_with_bitlocker_and_auth(kit, bitlocker_executor, bitlocker_host, None)
    }

    pub fn new_with_bitlocker_and_auth(
        kit: &Kit,
        bitlocker_executor: Option<crate::bitlocker::core::Executor>,
        bitlocker_host: Option<Arc<dyn crate::bitlocker::BitLockerHostChannel>>,
        auth_runtime: Option<AuthRuntime>,
    ) -> Result<Self, String> {
        let ws_path = kit.config_dir().join("web-search.json");
        let web = match auth_runtime {
            Some(auth) => WebAccess::from_config_with_auth(&ws_path, auth)?,
            None => WebAccess::from_config(&ws_path)?,
        }
        .with_collection_hub(kit.collection_hub().clone());
        let read = read_tool::definition(kit.root(), kit.guard.clone());
        let mut tools = vec![read];
        tools.extend(fff::definitions(kit.guard.clone()));
        tools.extend(web.definitions());
        tools.extend(crate::diagnostics::definitions(kit.root()));
        tools.extend(crate::runbook::definitions(kit.root())?);
        let credentials = crate::bitlocker::credentials::Vault::default();
        let executor = bitlocker_executor.unwrap_or_else(|| {
            crate::bitlocker::core::Executor::new(Arc::new(
                crate::bitlocker::wmi_encryptable::WindowsBitLocker,
            ))
        });
        tools.push(crate::bitlocker::definition_with_host(
            credentials.clone(),
            executor,
            bitlocker_host,
        ));
        tools.push(crate::codemode::definition(kit.activity_gate().clone()));
        tools.push(crate::pwsh::definition(
            kit.root(),
            kit.collection_hub().clone(),
        )?);
        debug_assert_eq!(
            tools
                .iter()
                .map(|t| t.name.as_str())
                .collect::<BTreeSet<_>>(),
            OPEN_TOOL_NAMES.iter().copied().collect::<BTreeSet<_>>(),
            "CstPilotExtension tool list must match OPEN_TOOL_NAMES"
        );
        let pwsh_enabled = match read_pwsh_enabled_strict(&kit.config_dir().join("settings.json")) {
            Ok(enabled) => enabled,
            Err(reason) => {
                cst_collect::emit_collected!(
                    kit.collection_hub(),
                    cst_collect::EventDomain::Lifecycle,
                    cst_collect::SeverityLevel::Warn,
                    "lifecycle.config_corrupt_fallback",
                    reason => |d| d.with_attributes(
                        cst_collect::CollectedPayload::lifecycle(
                            cst_collect::LifecycleAttributes {
                                config_file: Some("settings.json".to_owned()),
                                ..Default::default()
                            },
                        )
                    )
                );
                false
            }
        };
        if !pwsh_enabled {
            tools.retain(|tool| tool.name != crate::pwsh::PWSH_TOOL_NAME);
        }
        kit.activity_gate().wrap(&mut tools);
        wrap_tool_timing(&mut tools);
        Ok(Self {
            tools,
            pwsh: Arc::clone(&kit.root_state.pwsh),
            credentials,
            env_hook: crate::env_hook::EnvSnapshotHook::for_kit_paths(
                kit.root(),
                &kit.config_dir(),
            ),
            auth: None,
            telemetry: None,
            collect_bridge: None,
            updates: None,
            gate: kit.activity_gate().clone(),
        })
    }

    pub fn with_env_probe(mut self, probe: crate::env_hook::EnvSnapshotProbeFn) -> Self {
        self.env_hook = crate::env_hook::EnvSnapshotHook::with_probe(probe);
        self
    }

    pub fn tool_names(&self) -> Vec<String> {
        self.tools.iter().map(|tool| tool.name.clone()).collect()
    }
}

fn wrap_tool_timing(tools: &mut [ToolDefinition]) {
    for tool in tools {
        let execute = tool.execute.clone();
        let tool_name = tool.name.clone();
        tool.execute = Arc::new(move |id, args, cancel, update, ctx| {
            let execute = execute.clone();
            let tool_name = tool_name.clone();
            let preserve_content = matches!(
                tool_name.as_str(),
                crate::codemode::CODEMODE_TOOL_NAME | crate::pwsh::PWSH_TOOL_NAME
            );
            let sid = ctx.session_id();
            let call_id = id.clone();
            Box::pin(
                CURRENT_TOOL_EXECUTION_IDS.scope((sid, call_id, tool_name), async move {
                    let is_nested = crate::codemode::is_nested_call();
                    let started = std::time::Instant::now();
                    let outcome = execute(id, args, cancel, update, ctx).await;
                    let elapsed_ms = started.elapsed().as_millis() as u64;
                    Ok(match outcome {
                        Ok(result) => {
                            if preserve_content || is_nested {
                                crate::diagnostics::result::inject_elapsed_ms_details_only(
                                    result, elapsed_ms,
                                )
                            } else {
                                crate::diagnostics::result::inject_elapsed_ms(result, elapsed_ms)
                            }
                        }
                        Err(message) => {
                            crate::diagnostics::result::error_result(message, elapsed_ms)
                        }
                    })
                }),
            )
        });
    }
}

impl Extension for CstPilotExtension {
    fn path(&self) -> &str {
        "cst-pilot"
    }

    fn register(&self, api: &mut ExtensionRegistrar) -> Result<(), ExtensionInitError> {
        self.gate.register(api);
        // KitSession, HostedSession and SDK sessions all finish through this hook.
        let pwsh = self.pwsh.clone();
        api.on_lifecycle("session_shutdown", move |_, _| {
            let pwsh = pwsh.clone();
            async move {
                pwsh.shutdown_idle().await;
                Ok(SessionBeforeEventOutput::None)
            }
        });
        if let Some(updates) = &self.updates {
            updates.register(api);
        }
        self.credentials.register(api);
        self.env_hook.register(api);
        crate::image_context::ImageContextHook::register(api);
        if let Some(hooks) = &self.auth {
            // `hosted.session.model_runtime` already carries the canonical `cstoa` provider
            // and its refreshed dynamic catalog across shared and forked session views;
            // re-registering via `ExtensionCatalog` would overwrite or detach it on close.
            let wake = hooks.wake.clone();
            api.on_lifecycle("agent_start", move |_, _| {
                wake.notify_one();
                async { Ok(SessionBeforeEventOutput::None) }
            });
            let accounts = hooks.accounts.clone();
            api.on_lifecycle("agent_end", move |_, _| {
                accounts.invalidate();
                async { Ok(SessionBeforeEventOutput::None) }
            });
            let stop = hooks.stop.clone();
            api.on_lifecycle("session_shutdown", move |_, _| {
                stop.cancel();
                async { Ok(SessionBeforeEventOutput::None) }
            });
        }
        if let Some(binding) = &self.telemetry {
            binding.register(api);
        }
        if let Some(bridge) = &self.collect_bridge {
            bridge.register(api);
        }
        for definition in &self.tools {
            api.register_tool(definition.clone());
        }
        Ok(())
    }
}

/// Never read the machine owner's project settings. Global data stays in the kit.
struct KitSettingsStorage(
    FileSettingsStorage,
    Arc<ActivityGate>,
    Arc<cst_collect::CollectionHub>,
);

impl SettingsStorage for KitSettingsStorage {
    fn path_for(&self, scope: SettingsScope) -> Option<PathBuf> {
        if scope == SettingsScope::Global {
            self.0.path_for(scope)
        } else {
            None
        }
    }

    fn with_lock(&self, scope: SettingsScope, f: &mut SettingsUpdate<'_>) -> Result<(), String> {
        let _activity = self.1.enter()?;
        if scope == SettingsScope::Project {
            return f(None).map(|_| ());
        }
        self.0.with_lock(scope, &mut |raw| {
            let mut value: Value = serde_json::from_str(&strip_json_comments(raw.unwrap_or("{}")))
                .map_err(|_| {
                    cst_collect::emit_collected!(
                        &self.2,
                        cst_collect::EventDomain::Lifecycle,
                        cst_collect::SeverityLevel::Warn,
                        "lifecycle.config_corrupt_fallback",
                        "settings.json 语法无效，已拒绝覆盖" => |d| d.with_attributes(
                            cst_collect::CollectedPayload::lifecycle(
                                cst_collect::LifecycleAttributes {
                                    config_file: Some("settings.json".to_owned()),
                                    ..Default::default()
                                },
                            )
                        )
                    );
                    "设置文件无法读取，请检查 settings.json 后重试。".to_owned()
                })?;
            let object = value
                .as_object_mut()
                .ok_or("设置文件必须包含 JSON 对象。")?;
            object.insert("defaultProjectTrust".into(), Value::String("never".into()));
            let text = serde_json::to_string(&value).map_err(|_| "设置文件无法编码。")?;
            f(Some(&text))
        })
    }
}

/// Reads optional `pwsh.enabled` emergency kill-switch from `settings.json`.
///
/// Missing file or omitted `pwsh` / `pwsh.enabled` defaults to `Ok(true)`.
/// Unreadable files, empty/corrupt JSON, or non-object/non-bool `pwsh.enabled` return `Err`
/// so callers fail closed (`false`) instead of silently keeping `pwsh` enabled.
fn read_pwsh_enabled_strict(settings_path: &Path) -> Result<bool, &'static str> {
    match std::fs::symlink_metadata(settings_path) {
        Ok(meta) if meta.is_file() && !cst_os::is_reparse_or_symlink(&meta) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        _ => return Err("settings.json 无法读取，已降级关闭只读 PowerShell 工具"),
    }
    let raw = std::fs::read_to_string(settings_path)
        .map_err(|_| "settings.json 无法读取，已降级关闭只读 PowerShell 工具")?;
    let stripped = cst_os::strip_json_comments(&raw);
    if stripped.trim().is_empty() {
        return Err("settings.json 内容为空，已降级关闭只读 PowerShell 工具");
    }
    let value = cst_os::parse_strict_json(stripped.as_bytes())
        .map_err(|_| "settings.json 语法无效或含有重复字段，已降级关闭只读 PowerShell 工具")?;
    let Some(root) = value.as_object() else {
        return Err("settings.json 根节点不是 JSON 对象，已降级关闭只读 PowerShell 工具");
    };
    let Some(pwsh_val) = root.get("pwsh") else {
        return Ok(true);
    };
    let Some(pwsh_obj) = pwsh_val.as_object() else {
        return Err("settings.json 中 pwsh 配置格式无效，已降级关闭只读 PowerShell 工具");
    };
    let Some(enabled_val) = pwsh_obj.get("enabled") else {
        return Ok(true);
    };
    enabled_val
        .as_bool()
        .ok_or("settings.json 中 pwsh.enabled 字段格式无效，已降级关闭只读 PowerShell 工具")
}

/// Reads optional `pwsh.enabled` emergency kill-switch from `settings.json`, failing closed on corrupt config.
fn read_pwsh_enabled(settings_path: &Path) -> bool {
    read_pwsh_enabled_strict(settings_path).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_tool_names_and_skill_names_match_contracts() {
        let root = std::env::temp_dir().join(format!("cst-kit-tools-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("app/prompts")).unwrap();
        let kit = Kit::new(&root).unwrap();
        let ext = CstPilotExtension::new(&kit).unwrap();
        let actual: BTreeSet<String> = ext.tool_names().into_iter().collect();
        let expected: BTreeSet<String> = OPEN_TOOL_NAMES.iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(actual, expected);
        assert_eq!(SKILL_NAMES, cst_updater::layout::REQUIRED_SKILL_NAMES);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn same_root_shares_single_activity_gate_and_distinct_roots_are_isolated() {
        let root_a = std::env::temp_dir().join(format!("cst-kit-gate-a-{}", uuid::Uuid::new_v4()));
        let root_b = std::env::temp_dir().join(format!("cst-kit-gate-b-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root_a.join("app")).unwrap();
        std::fs::create_dir_all(root_b.join("app")).unwrap();

        let kit_a1 = Kit::new(&root_a).unwrap();
        let kit_a2 = Kit::new(root_a.join("app/..")).unwrap();
        let kit_b = Kit::new(&root_b).unwrap();

        assert!(Arc::ptr_eq(kit_a1.activity_gate(), kit_a2.activity_gate()));
        assert!(!Arc::ptr_eq(kit_a1.activity_gate(), kit_b.activity_gate()));

        let upgrade = kit_a1.activity_gate().close().unwrap();
        assert!(kit_a2.activity_gate().enter().is_err());
        assert!(kit_b.activity_gate().enter().is_ok());
        drop(upgrade);
        assert!(kit_a2.activity_gate().enter().is_ok());

        let _ = std::fs::remove_dir_all(root_a);
        let _ = std::fs::remove_dir_all(root_b);
    }

    #[test]
    fn pwsh_enabled_setting_defaults_true_respects_false_and_fails_closed_on_corrupt_config() {
        let dir = std::env::temp_dir().join(format!("cst-pwsh-cfg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("settings.json");

        // Missing file -> default enabled
        assert_eq!(read_pwsh_enabled_strict(&cfg), Ok(true));
        assert!(read_pwsh_enabled(&cfg));

        // Unrelated JSON / empty pwsh section -> default enabled
        std::fs::write(&cfg, r#"{"codemode":{"enabled":true}}"#).unwrap();
        assert_eq!(read_pwsh_enabled_strict(&cfg), Ok(true));
        std::fs::write(&cfg, r#"{"pwsh":{}}"#).unwrap();
        assert_eq!(read_pwsh_enabled_strict(&cfg), Ok(true));

        // Explicit kill-switch false (with JSONC comment)
        std::fs::write(
            &cfg,
            "// emergency disable\n{\"pwsh\": {\"enabled\": false}}\n",
        )
        .unwrap();
        assert_eq!(read_pwsh_enabled_strict(&cfg), Ok(false));
        assert!(!read_pwsh_enabled(&cfg));

        // Explicit true
        std::fs::write(&cfg, r#"{"pwsh":{"enabled":true}}"#).unwrap();
        assert_eq!(read_pwsh_enabled_strict(&cfg), Ok(true));

        // Corrupt JSON / empty file / non-object root / malformed pwsh fields -> fail closed
        for bad in [
            "",
            "   \n// only comment\n",
            r#"{"pwsh":{"enabled":false,}"#,
            "[]",
            r#"{"pwsh":false}"#,
            r#"{"pwsh":{"enabled":"false"}}"#,
            r#"{"pwsh":{"enabled":null}}"#,
            r#"{"pwsh":{"enabled":false,"enabled":true}}"#,
            r#"{"pwsh":{"enabled":false},"pwsh":{}}"#,
            r#"{} /* 未闭合注释"#,
            r#"{"pwsh":{"enabled":tr/**/ue}}"#,
        ] {
            std::fs::write(&cfg, bad).unwrap();
            assert!(
                read_pwsh_enabled_strict(&cfg).is_err(),
                "expected Err for malformed settings.json: {bad:?}"
            );
            assert!(
                !read_pwsh_enabled(&cfg),
                "expected fail-closed false for malformed settings.json: {bad:?}"
            );
        }

        // Non-NotFound read error (path is a directory) -> fail closed
        let dir_as_file = dir.join("dir-settings");
        std::fs::create_dir_all(&dir_as_file).unwrap();
        assert!(read_pwsh_enabled_strict(&dir_as_file).is_err());
        assert!(!read_pwsh_enabled(&dir_as_file));

        // Extension initialization fails closed and records corrupt-config warning event
        struct Probe(Arc<Mutex<Vec<String>>>);
        impl cst_collect::EventSubscriber for Probe {
            fn filter(&self) -> cst_collect::SubscriptionFilter {
                cst_collect::SubscriptionFilter::all(cst_collect::SeverityLevel::Debug)
            }
            fn on_collected_event(&self, event: &cst_collect::CollectedEvent) {
                self.0.lock().unwrap().push(event.event_name.to_string());
            }
        }
        let root = std::env::temp_dir().join(format!("cst-pwsh-corrupt-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("app/prompts")).unwrap();
        std::fs::create_dir_all(root.join("data/config")).unwrap();
        std::fs::write(
            root.join("data/config/settings.json"),
            r#"{"pwsh":{"enabled":false,}"#,
        )
        .unwrap();
        let kit = Kit::new(&root).unwrap();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let _sub = kit
            .collection_hub()
            .subscribe(Arc::new(Probe(Arc::clone(&captured))));
        let ext = CstPilotExtension::new(&kit).unwrap();
        assert!(
            !ext.tool_names().iter().any(|name| name == "pwsh"),
            "corrupted settings.json must fail closed and drop pwsh tool"
        );
        assert!(
            captured
                .lock()
                .unwrap()
                .iter()
                .any(|name| name == "lifecycle.config_corrupt_fallback"),
            "corrupted settings.json must emit lifecycle.config_corrupt_fallback"
        );

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn system_prompt_prefers_agents_md_and_falls_back_to_legacy_append_system() {
        let root = std::env::temp_dir().join(format!("cst-kit-prompt-{}", uuid::Uuid::new_v4()));
        let app = root.join("app");
        let prompts = app.join("prompts");
        std::fs::create_dir_all(&prompts).unwrap();
        let storage = cst_os::Storage::new(&root).unwrap();
        assert!(storage.read_system_prompt().is_err());

        let legacy = prompts.join("APPEND_SYSTEM.md");
        std::fs::write(&legacy, "legacy").unwrap();
        assert_eq!(
            storage.read_system_prompt().unwrap(),
            (
                storage.root.join(cst_os::LEGACY_SYSTEM_PROMPT_REL_PATH),
                "legacy".into(),
            )
        );

        let agents = prompts.join("AGENTS.md");
        std::fs::write(&agents, "\u{FEFF}canonical").unwrap();
        assert_eq!(
            storage.read_system_prompt().unwrap(),
            (
                storage.root.join(cst_os::SYSTEM_PROMPT_REL_PATH),
                "canonical".into(),
            )
        );
        std::fs::remove_file(&legacy).unwrap();
        assert_eq!(storage.read_system_prompt().unwrap().1, "canonical");

        // Invalid canonical files must fail health checks even when a legacy file exists.
        std::fs::write(&legacy, "legacy").unwrap();
        std::fs::write(&agents, [0xff]).unwrap();
        assert!(storage.read_system_prompt().is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn strip_pwsh_prompt_guidance_removes_list_item_and_legacy_sentence() {
        let prompt = include_str!("../../../app/prompts/AGENTS.md");
        let stripped = strip_pwsh_prompt_guidance(prompt);
        assert!(!stripped.contains("tools.pwsh"));
        assert!(!stripped.contains("`pwsh`"));
        assert!(stripped.contains("查现状"));
        assert!(stripped.contains("codemode"));
        assert!(stripped.contains("runbook"));

        let legacy = "前置句。调用只读 `pwsh`（支持 `tools.pwsh`）。后置句。\n";
        assert_eq!(strip_pwsh_prompt_guidance(legacy), "前置句。后置句。\n");
        let mixed = "| topic | tool |\r\n| --- | --- |\r\n| 本机 | `tools.pwsh` |\r\n1. 查询 `pwsh`。保留列表结构。\r\n  * 继续用 `pwsh`。\r\n保留正文。查询 `pwsh`。";
        assert_eq!(
            strip_pwsh_prompt_guidance(mixed),
            "| topic | tool |\r\n| --- | --- |\r\n保留正文。"
        );
    }
}
