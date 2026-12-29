mod delivery;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cst_os::{ProcessIdentity, UpdateReport};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::bootstrap::{
    BootstrapOptions, DesktopInstanceGuard, DesktopInstanceOutcome, ServerLaunchOutcome,
    VerifiedServerEndpoint, acquire_or_activate_desktop_instance, probe_or_spawn_server,
    recover_pending_update_transaction,
};
use crate::error::ClientError;
use crate::http::AppHttpClient;
use crate::outbox::{ExitCheckReport, OutboxItem, SessionOutbox, WebSwitchCheck};
use crate::session_store::{
    DEFAULT_MAX_CACHED_BYTES, DEFAULT_MAX_CACHED_SESSIONS, DEFAULT_MAX_LOADING_BUFFER_BYTES,
    FinishLoadingOutcome, SessionStore, SessionViewSnapshot,
};
use crate::sse::{
    DEFAULT_MAX_MULTIPLEX_QUEUE_BYTES, KeepaliveSignal, MultiplexSignal, SessionCursor,
    bounded_multiplex_channel, format_single_cursor, run_keepalive_sse_loop,
    run_multiplex_sse_loop,
};
use crate::state::{
    AccountStatusDto, ChannelModeDto, ClientSnapshot, DesktopSettingsDto, DesktopSettingsPatchDto,
    MissingKeyClaimDto, ModelsSnapshot, ProviderStatusDto, SessionSummary, TuiSettingsDto,
    TuiSettingsPatchDto, UiHintsDto, UpdateStateDto, UpdateStatusDto, WebOpenDto,
};
use crate::tool_presenter::ToolPresenterCache;
use crate::workspace::{ComposerDraft, DraftKey, WorkspaceState};

use self::delivery::{execute_retry_outbox, execute_send_draft, reconcile_uncertain_items};

pub const MAX_MULTIPLEX_SUBSCRIPTIONS: usize = 32;
const SUBSCRIPTION_DEBOUNCE_MS: u64 = 40;
const STATE_REFRESH_COALESCE_MS: u64 = 25;
const USAGE_REFRESH_COALESCE_MS: u64 = 60;
const STARTUP_DESKTOP_SETTINGS_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_BACKGROUND_PRELOAD_SESSIONS: usize = 10;
const BACKGROUND_PRELOAD_PACE_MS: u64 = 20;

#[derive(Debug, Clone)]
pub struct ClientRuntimeOptions {
    pub max_multiplex_queue_bytes: usize,
    pub max_loading_buffer_bytes: usize,
    pub max_cached_sessions: usize,
    pub max_cached_bytes: usize,
}

impl Default for ClientRuntimeOptions {
    fn default() -> Self {
        Self {
            max_multiplex_queue_bytes: DEFAULT_MAX_MULTIPLEX_QUEUE_BYTES,
            max_loading_buffer_bytes: DEFAULT_MAX_LOADING_BUFFER_BYTES,
            max_cached_sessions: DEFAULT_MAX_CACHED_SESSIONS,
            max_cached_bytes: DEFAULT_MAX_CACHED_BYTES,
        }
    }
}

/// Monotonically ordered operation receipt returned by ordered async queries and settings mutations.
#[derive(Debug, Clone)]
pub struct OpReceipt<T> {
    pub op_revision: u64,
    pub snapshot_revision: u64,
    pub applied_to_snapshot: bool,
    pub value: T,
}

impl<T> Deref for OpReceipt<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.value
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReconcileReport {
    pub resolved_count: usize,
    pub recovered_home_session_id: Option<String>,
    pub restored_home_draft: bool,
}

pub enum ClientBootstrapResult {
    Started(CstClient),
    ActivatedExisting { owner_pid: u32 },
}

/// Two-phase desktop bootstrap result returned immediately after UAC approval so the caller
/// can overlap GPU / Direct3D11 / font initialization with `cst-server.exe` cold boot.
pub enum PreparedBootstrap {
    Started(CstClient),
    Pending(PendingClientBootstrap),
    ActivatedExisting { owner_pid: u32 },
}

/// Background server readiness + initial settings handshake running on the client's Tokio runtime.
pub struct PendingClientBootstrap {
    instance_guard: DesktopInstanceGuard,
    runtime: tokio::runtime::Runtime,
    ready_rx: oneshot::Receiver<Result<ClientHandle, ClientError>>,
}

impl PendingClientBootstrap {
    /// Waits for the background server handshake to complete and returns the ready [`CstClient`].
    pub fn finish(self) -> Result<CstClient, ClientError> {
        let Self {
            instance_guard,
            runtime,
            ready_rx,
        } = self;
        let handle = runtime
            .block_on(ready_rx)
            .map_err(|_| ClientError::BootstrapFailed("后台服务就绪等待任务意外中断。".into()))??;
        Ok(CstClient {
            handle,
            _instance_guard: Some(instance_guard),
            runtime: Some(runtime),
        })
    }
}

enum WorkerCommand {
    ActivateSession {
        session_id: Option<String>,
        reply: oneshot::Sender<Result<Option<Arc<SessionViewSnapshot>>, ClientError>>,
    },
    ReloadSession {
        session_id: String,
        reply: oneshot::Sender<Result<Option<Arc<SessionViewSnapshot>>, ClientError>>,
    },
    RefreshSessionUsage {
        session_id: String,
    },
    UpsertRunbookExecution {
        session_id: String,
        execution: crate::state::RunbookExecutionDto,
    },
    RefreshGlobals {
        op_revision: u64,
        reply: oneshot::Sender<Result<OpReceipt<()>, ClientError>>,
    },
    RefreshModels {
        op_revision: u64,
        activation_generation: u64,
        session_id: Option<String>,
        reply: oneshot::Sender<Result<OpReceipt<Arc<ModelsSnapshot>>, ClientError>>,
    },
    QueryDesktopSettings {
        op_revision: u64,
        reply: oneshot::Sender<Result<OpReceipt<DesktopSettingsDto>, ClientError>>,
    },
    QueryTuiSettings {
        op_revision: u64,
        reply: oneshot::Sender<Result<OpReceipt<TuiSettingsDto>, ClientError>>,
    },
    SendDraft {
        activation_generation: u64,
        target: DraftKey,
        draft: ComposerDraft,
        send_tail: Option<(watch::Sender<()>, Option<watch::Receiver<()>>)>,
        reply: oneshot::Sender<Result<SendSubmissionOutcome, ClientError>>,
    },
    SendDirect {
        session_id: String,
        draft: ComposerDraft,
        send_tail: (watch::Sender<()>, Option<watch::Receiver<()>>),
        reply: oneshot::Sender<Result<SendSubmissionOutcome, ClientError>>,
    },
    RetryOutbox {
        activation_generation: u64,
        session_id: Option<String>,
        client_message_id: String,
        reply: oneshot::Sender<Result<SendSubmissionOutcome, ClientError>>,
    },
    ReconcileUncertain {
        reply: oneshot::Sender<Result<ReconcileReport, ClientError>>,
    },
    PatchDesktopSettings {
        op_revision: u64,
        patch: DesktopSettingsPatchDto,
        reply: oneshot::Sender<Result<OpReceipt<DesktopSettingsDto>, ClientError>>,
    },
    PatchTuiSettings {
        op_revision: u64,
        patch: TuiSettingsPatchDto,
        reply: oneshot::Sender<Result<OpReceipt<TuiSettingsDto>, ClientError>>,
    },
    OpenWeb {
        reply: oneshot::Sender<Result<WebOpenDto, ClientError>>,
    },
    CloseWeb {
        reply: oneshot::Sender<Result<(), ClientError>>,
    },
    ShutdownAndExit {
        reply: oneshot::Sender<Result<(), ClientError>>,
    },
}

#[derive(Debug, Clone)]
pub struct SendSubmissionOutcome {
    pub session_id: String,
    pub client_message_id: String,
}

#[derive(Default)]
struct OpWatermarks {
    state_op_rev: u64,
    auth_op_rev: u64,
    account_op_rev: u64,
    update_op_rev: u64,
    voice_package_op_rev: u64,
    models_op_rev: u64,
    desktop_settings_op_rev: u64,
    desktop_settings_write_in_flight: bool,
}

impl OpWatermarks {
    fn accept_desktop_settings_read(&mut self, revision: u64) -> bool {
        if self.desktop_settings_write_in_flight || revision < self.desktop_settings_op_rev {
            return false;
        }
        self.desktop_settings_op_rev = revision;
        true
    }
}

struct SharedClientCore {
    kit_root: PathBuf,
    app_identity: ProcessIdentity,
    rt_handle: tokio::runtime::Handle,
    http: AppHttpClient,
    next_op_revision: AtomicU64,
    op_watermarks: Mutex<OpWatermarks>,
    snapshot: Mutex<Arc<ClientSnapshot>>,
    workspace: Mutex<WorkspaceState>,
    outbox: Mutex<SessionOutbox>,
    send_tails: Mutex<BTreeMap<String, watch::Receiver<()>>>,
    pending_thinking: Mutex<BTreeMap<String, Arc<AtomicBool>>>,
    presenter_cache: Mutex<ToolPresenterCache>,
    revision_tx: watch::Sender<u64>,
    revision_rx: watch::Receiver<u64>,
    wakeup_rx: watch::Receiver<u64>,
    cmd_tx: mpsc::UnboundedSender<WorkerCommand>,
    stop: CancellationToken,
}

impl SharedClientCore {
    pub(super) fn enqueue_send_tail(
        &self,
        session_id: &str,
    ) -> (watch::Sender<()>, Option<watch::Receiver<()>>) {
        let mut tails = self.send_tails.lock().expect("send_tails lock");
        tails.retain(|_, tail| tail.has_changed().is_ok());
        let (tx, rx) = watch::channel(());
        let previous = tails.insert(session_id.to_owned(), rx);
        (tx, previous)
    }

    /// Registers a new pending thinking-level write for `session_id`, marking any immediately
    /// preceding unbarriered thinking write as superseded so redundant intermediate levels skip HTTP.
    pub(super) fn register_pending_thinking(&self, session_id: &str) -> Arc<AtomicBool> {
        let superseded = Arc::new(AtomicBool::new(false));
        let mut map = self.pending_thinking.lock().expect("pending_thinking lock");
        if let Some(prev) = map.insert(session_id.to_owned(), Arc::clone(&superseded)) {
            prev.store(true, Ordering::SeqCst);
        }
        superseded
    }

    /// Supersedes any immediately preceding unbarriered thinking-level write (used by `select_model`).
    pub(super) fn cancel_pending_thinking(&self, session_id: &str) {
        if let Some(prev) = self
            .pending_thinking
            .lock()
            .expect("pending_thinking lock")
            .remove(session_id)
        {
            prev.store(true, Ordering::SeqCst);
        }
    }

    /// Commits any pending thinking-level write prior to a message send so later model or thinking
    /// changes cannot cancel the level intended for this queued message.
    pub(super) fn commit_thinking_barrier(&self, session_id: &str) {
        self.pending_thinking
            .lock()
            .expect("pending_thinking lock")
            .remove(session_id);
    }

    fn alloc_op_revision(&self) -> u64 {
        self.next_op_revision.fetch_add(1, Ordering::SeqCst)
    }

    fn apply_tui_settings_result(
        &self,
        op_revision: u64,
        result: &Result<TuiSettingsDto, ClientError>,
    ) -> (bool, u64) {
        let (applied, revision) = {
            let mut guard = self.snapshot.lock().expect("snapshot lock");
            let mut next = (**guard).clone();
            if apply_tui_settings(&mut next, op_revision, result) {
                next.revision = next.revision.wrapping_add(1);
                let revision = next.revision;
                *guard = Arc::new(next);
                (true, revision)
            } else {
                if let Some(hub) = self.http.collection_hub() {
                    let local_wm = guard.tui_settings_op_revision;
                    cst_collect::emit_collected!(
                        hub,
                        cst_collect::EventDomain::Client,
                        cst_collect::SeverityLevel::Debug,
                        "client.watermark_conflict",
                        "丢弃过期的 TUI 设置乱序响应" => |d| d.with_attributes(
                            cst_collect::CollectedPayload::client(cst_collect::ClientAttributes {
                                incoming_revision: Some(op_revision),
                                local_watermark: Some(local_wm),
                                ..Default::default()
                            })
                        )
                    );
                }
                (false, guard.revision)
            }
        };
        if applied {
            notify_revision(&self.revision_tx, revision);
        }
        (applied, revision)
    }

    fn apply_voice_package(
        &self,
        op: u64,
        pkg: crate::state::VoicePackageStatusDto,
    ) -> Arc<crate::state::VoicePackageStatusDto> {
        let mut wm = self.op_watermarks.lock().expect("op_watermarks lock");
        let mut guard = self.snapshot.lock().expect("snapshot lock");
        if op < wm.voice_package_op_rev
            && let Some(latest) = &guard.voice_package_status
        {
            return Arc::clone(latest);
        }
        wm.voice_package_op_rev = op;
        let pkg = Arc::new(pkg);
        let mut next = (**guard).clone();
        next.voice_package_status = Some(Arc::clone(&pkg));
        next.voice_package_revision = next.voice_package_revision.wrapping_add(1);
        next.revision = next.revision.wrapping_add(1);
        let revision = next.revision;
        *guard = Arc::new(next);
        drop(guard);
        drop(wm);
        notify_revision(&self.revision_tx, revision);
        pkg
    }

    fn publish(&self, mutator: impl FnOnce(&mut ClientSnapshot)) -> u64 {
        let next_rev = {
            let mut guard = self.snapshot.lock().expect("snapshot lock");
            let mut next = (**guard).clone();
            mutator(&mut next);
            next.revision = next.revision.wrapping_add(1);
            let rev = next.revision;
            *guard = Arc::new(next);
            rev
        };
        notify_revision(&self.revision_tx, next_rev);
        next_rev
    }
}

fn apply_tui_settings(
    snapshot: &mut ClientSnapshot,
    revision: u64,
    result: &Result<TuiSettingsDto, ClientError>,
) -> bool {
    if revision < snapshot.tui_settings_op_revision {
        return false;
    }
    match result {
        Ok(settings) => {
            snapshot.tui_settings = settings.clone();
            snapshot.tui_settings_corrupt = false;
        }
        Err(ClientError::ConfigurationUnavailable(_)) => {
            snapshot.tui_settings_corrupt = true;
        }
        Err(_) => return false,
    }
    snapshot.tui_settings_op_revision = revision;
    true
}

#[cfg(test)]
mod tui_settings_watermark_tests {
    use super::*;
    use crate::ThemeModeDto;

    #[test]
    fn network_failure_does_not_discard_a_valid_read_and_corruption_keeps_last_value() {
        let mut snapshot = ClientSnapshot::default();
        let read = Ok(TuiSettingsDto {
            theme: ThemeModeDto::Light,
            font_size: 18,
        });
        assert!(!apply_tui_settings(
            &mut snapshot,
            8,
            &Err(ClientError::Disconnected("offline".into()))
        ));
        assert!(apply_tui_settings(&mut snapshot, 7, &read));
        assert_eq!(snapshot.tui_settings.font_size, 18);
        assert!(apply_tui_settings(
            &mut snapshot,
            9,
            &Err(ClientError::ConfigurationUnavailable("invalid".into()))
        ));
        assert!(snapshot.tui_settings_corrupt);
        assert_eq!(snapshot.tui_settings.font_size, 18);
        assert!(!apply_tui_settings(&mut snapshot, 7, &read));
        assert!(apply_tui_settings(&mut snapshot, 10, &read));
        assert!(!snapshot.tui_settings_corrupt);
    }
}

/// Cloneable handle shared between `cst-desktop` views and Phase 10 `cst-tui`.
#[derive(Clone)]
pub struct ClientHandle {
    core: Arc<SharedClientCore>,
}

/// Owns a server stream, including while the start response is in transit to the UI.
pub struct VoiceStream {
    client: ClientHandle,
    id: String,
}

impl VoiceStream {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub async fn push(
        &self,
        pcm: Vec<u8>,
        rate: u32,
    ) -> Result<crate::state::VoiceStreamChunkDto, ClientError> {
        let http = self.client.core.http.clone();
        let id = self.id.clone();
        self.client
            .spawn_cancelable(async move { http.push_voice_stream_chunk(&id, pcm, rate).await })
            .await
    }

    pub async fn finish(
        mut self,
        tail: Vec<u8>,
        rate: u32,
    ) -> Result<crate::state::VoiceTranscribeResultDto, ClientError> {
        let http = self.client.core.http.clone();
        let id = self.id.clone();
        let result = self
            .client
            .spawn_cancelable(async move { http.finish_voice_stream(&id, tail, rate).await })
            .await?;
        self.id.clear();
        Ok(result)
    }
}

impl Drop for VoiceStream {
    fn drop(&mut self) {
        if !self.id.is_empty() {
            let http = self.client.core.http.clone();
            let id = std::mem::take(&mut self.id);
            drop(self.client.core.rt_handle.spawn(async move {
                let _ = http.cancel_voice_stream(&id).await;
            }));
        }
    }
}

/// Owns the desktop single-instance lock and the dedicated 2-worker Tokio runtime.
pub struct CstClient {
    handle: ClientHandle,
    _instance_guard: Option<DesktopInstanceGuard>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl Drop for CstClient {
    fn drop(&mut self) {
        self.handle.core.stop.cancel();
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_timeout(Duration::from_millis(500));
        }
    }
}

impl CstClient {
    /// Two-phase startup flow optimized for instant desktop launch:
    /// 1. Acquire per-kit desktop single-instance lock (or wake existing window & return `ActivatedExisting`)
    /// 2. Recover any interrupted `.state/update/transaction.json` via `cst-updater.exe --recover`
    /// 3. Probe existing server or spawn `cst-server.exe` (via UAC if needed), returning `Pending`
    ///    immediately so the UI thread can start GPUI/D3D11/font initialization in parallel.
    pub fn prepare_bootstrap(
        kit_root: &Path,
        options: BootstrapOptions,
    ) -> Result<PreparedBootstrap, ClientError> {
        let instance_guard = match acquire_or_activate_desktop_instance(kit_root, &options)? {
            DesktopInstanceOutcome::ActivatedExisting { owner_pid } => {
                return Ok(PreparedBootstrap::ActivatedExisting { owner_pid });
            }
            DesktopInstanceOutcome::Acquired(guard) => guard,
        };

        let _recovered = recover_pending_update_transaction(kit_root, &options)?;

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("cst-client-worker")
            .build()
            .map_err(|e| ClientError::BootstrapFailed(format!("无法创建客户端异步运行时：{e}")))?;

        let launch = runtime.block_on(probe_or_spawn_server(kit_root, &options))?;
        match launch {
            ServerLaunchOutcome::Verified(endpoint) => {
                // Existing server is already warm: finish handshake immediately (<2ms).
                let initial_snapshot = runtime.block_on(load_startup_app_settings(&endpoint.http));
                let handle = spawn_client_workers(
                    runtime.handle(),
                    endpoint,
                    instance_guard.subscribe_wakeup(),
                    ClientRuntimeOptions::default(),
                    initial_snapshot,
                )?;
                Ok(PreparedBootstrap::Started(Self {
                    handle,
                    _instance_guard: Some(instance_guard),
                    runtime: Some(runtime),
                }))
            }
            ServerLaunchOutcome::Spawned(pending_server) => {
                let (ready_tx, ready_rx) = oneshot::channel();
                let rt_handle = runtime.handle().clone();
                let wakeup_rx = instance_guard.subscribe_wakeup();
                runtime.spawn(async move {
                    let res = async {
                        let endpoint = pending_server.wait_until_ready().await?;
                        let initial_snapshot = load_startup_app_settings(&endpoint.http).await;
                        spawn_client_workers(
                            &rt_handle,
                            endpoint,
                            wakeup_rx,
                            ClientRuntimeOptions::default(),
                            initial_snapshot,
                        )
                    }
                    .await;
                    let _ = ready_tx.send(res);
                });
                Ok(PreparedBootstrap::Pending(PendingClientBootstrap {
                    instance_guard,
                    runtime,
                    ready_rx,
                }))
            }
        }
    }

    /// Full desktop startup flow:
    /// 1. Acquire per-kit desktop single-instance lock (or wake existing window & return `ActivatedExisting`)
    /// 2. Recover any interrupted `.state/update/transaction.json` via `cst-updater.exe --recover`
    /// 3. Verify or spawn `cst-server.exe` (`CREATE_NO_WINDOW`) with bidirectional token/identity checks
    /// 4. Start dedicated 2-worker Tokio runtime with isolated `/api/app/events` keepalive + on-demand skeleton load
    pub fn bootstrap(
        kit_root: &Path,
        options: BootstrapOptions,
    ) -> Result<ClientBootstrapResult, ClientError> {
        match Self::prepare_bootstrap(kit_root, options)? {
            PreparedBootstrap::ActivatedExisting { owner_pid } => {
                Ok(ClientBootstrapResult::ActivatedExisting { owner_pid })
            }
            PreparedBootstrap::Started(client) => Ok(ClientBootstrapResult::Started(client)),
            PreparedBootstrap::Pending(pending) => {
                Ok(ClientBootstrapResult::Started(pending.finish()?))
            }
        }
    }

    /// Connects to an already-verified `VerifiedServerEndpoint` on an existing Tokio runtime handle (useful for tests).
    pub fn from_verified_endpoint(
        runtime_handle: &tokio::runtime::Handle,
        endpoint: VerifiedServerEndpoint,
        wakeup_rx: Option<watch::Receiver<u64>>,
    ) -> Result<ClientHandle, ClientError> {
        Self::from_verified_endpoint_with_options(
            runtime_handle,
            endpoint,
            wakeup_rx,
            ClientRuntimeOptions::default(),
        )
    }

    pub fn from_verified_endpoint_with_options(
        runtime_handle: &tokio::runtime::Handle,
        endpoint: VerifiedServerEndpoint,
        wakeup_rx: Option<watch::Receiver<u64>>,
        options: ClientRuntimeOptions,
    ) -> Result<ClientHandle, ClientError> {
        let rx = wakeup_rx.unwrap_or_else(|| {
            let (_tx, rx) = watch::channel(0u64);
            rx
        });
        spawn_client_workers(
            runtime_handle,
            endpoint,
            rx,
            options,
            ClientSnapshot::default(),
        )
    }

    pub fn handle(&self) -> &ClientHandle {
        &self.handle
    }
}

impl ClientHandle {
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_snapshot_test(rt_handle: &tokio::runtime::Handle, snapshot: ClientSnapshot) -> Self {
        let app_identity = ProcessIdentity::current().unwrap_or(ProcessIdentity {
            pid: std::process::id(),
            created: 0,
        });
        let http = AppHttpClient::new(1, "test-token").expect("dummy loopback client");
        let (revision_tx, revision_rx) = watch::channel(snapshot.revision.max(1));
        let (_wakeup_tx, wakeup_rx) = watch::channel(0u64);
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let core = Arc::new(SharedClientCore {
            kit_root: PathBuf::from("."),
            app_identity,
            rt_handle: rt_handle.clone(),
            http,
            next_op_revision: AtomicU64::new(1),
            op_watermarks: Mutex::new(OpWatermarks::default()),
            snapshot: Mutex::new(Arc::new(snapshot)),
            workspace: Mutex::new(WorkspaceState::default()),
            outbox: Mutex::new(SessionOutbox::default()),
            send_tails: Mutex::new(BTreeMap::new()),
            pending_thinking: Mutex::new(BTreeMap::new()),
            presenter_cache: Mutex::new(ToolPresenterCache::default()),
            revision_tx,
            revision_rx,
            wakeup_rx,
            cmd_tx,
            stop: CancellationToken::new(),
        });
        Self { core }
    }

    pub fn kit_root(&self) -> &Path {
        &self.core.kit_root
    }

    pub fn app_identity(&self) -> &ProcessIdentity {
        &self.core.app_identity
    }

    pub fn http(&self) -> &AppHttpClient {
        &self.core.http
    }

    pub fn collection_hub(&self) -> Option<&Arc<cst_collect::CollectionHub>> {
        self.core.http.collection_hub()
    }

    pub fn runtime_handle(&self) -> &tokio::runtime::Handle {
        &self.core.rt_handle
    }

    /// Runs a Tokio/reqwest future on the client's dedicated Tokio runtime so non-Tokio UI executors
    /// (such as GPUI's foreground/background executors) never panic on missing Tokio reactor context.
    pub async fn spawn_tokio<F, T>(&self, fut: F) -> Result<T, ClientError>
    where
        F: std::future::Future<Output = Result<T, ClientError>> + Send + 'static,
        T: Send + 'static,
    {
        self.core
            .rt_handle
            .spawn(fut)
            .await
            .map_err(|e| ClientError::Disconnected(format!("客户端异步任务异常中止：{e}")))?
    }

    /// Like [`Self::spawn_tokio`], but aborts the spawned Tokio task when the returned future is
    /// dropped so upstream HTTP requests cancel immediately instead of detaching.
    pub async fn spawn_tokio_abort_on_drop<F, T>(&self, fut: F) -> Result<T, ClientError>
    where
        F: std::future::Future<Output = Result<T, ClientError>> + Send + 'static,
        T: Send + 'static,
    {
        struct AbortOnDrop(tokio::task::AbortHandle);
        impl Drop for AbortOnDrop {
            fn drop(&mut self) {
                self.0.abort();
            }
        }
        let handle = self.core.rt_handle.spawn(fut);
        let _guard = AbortOnDrop(handle.abort_handle());
        handle
            .await
            .map_err(|e| ClientError::Disconnected(format!("客户端异步任务异常中止：{e}")))?
    }

    /// Lock-free (nanosecond `Arc::clone`) read of the latest immutable `ClientSnapshot`.
    pub fn snapshot(&self) -> Arc<ClientSnapshot> {
        Arc::clone(&self.core.snapshot.lock().expect("snapshot lock"))
    }

    /// Subscribes to monotonically increasing snapshot revision numbers.
    pub fn subscribe_revisions(&self) -> watch::Receiver<u64> {
        self.core.revision_rx.clone()
    }

    /// Subscribes to single-instance window activation wakeup signals.
    pub fn subscribe_wakeup(&self) -> watch::Receiver<u64> {
        self.core.wakeup_rx.clone()
    }

    pub fn with_workspace<R>(&self, f: impl FnOnce(&WorkspaceState) -> R) -> R {
        let guard = self.core.workspace.lock().expect("workspace lock");
        f(&guard)
    }

    pub fn with_workspace_mut<R>(&self, f: impl FnOnce(&mut WorkspaceState) -> R) -> R {
        let mut guard = self.core.workspace.lock().expect("workspace lock");
        f(&mut guard)
    }

    pub fn with_outbox<R>(&self, f: impl FnOnce(&SessionOutbox) -> R) -> R {
        let guard = self.core.outbox.lock().expect("outbox lock");
        f(&guard)
    }

    /// Retains recovered content in the local outbox when the destination draft changed.
    pub fn retain_recovered_payload(
        &self,
        session_id: &str,
        draft: &ComposerDraft,
    ) -> Result<(), ClientError> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64);
        let item = OutboxItem::from_draft(Some(session_id.to_owned()), draft, now)?;
        self.core
            .outbox
            .lock()
            .expect("outbox lock")
            .retain_recovered(session_id, item);
        self.core.publish(|_| {});
        Ok(())
    }

    pub fn with_presenter_cache<R>(&self, f: impl FnOnce(&mut ToolPresenterCache) -> R) -> R {
        let mut guard = self
            .core
            .presenter_cache
            .lock()
            .expect("presenter cache lock");
        f(&mut guard)
    }

    pub fn check_web_switch(&self) -> WebSwitchCheck {
        let unresolved_local_outbox = self.with_outbox(SessionOutbox::total_unresolved_count);
        let unsent_drafts = self.with_workspace(WorkspaceState::unsent_draft_count);
        WebSwitchCheck {
            unresolved_local_outbox,
            unsent_drafts,
        }
    }

    pub async fn check_exit(&self) -> Result<ExitCheckReport, ClientError> {
        let http = self.core.http.clone();
        let lifecycle = self
            .spawn_tokio(async move { http.lifecycle().await })
            .await?;
        let unresolved_local_outbox = self.with_outbox(SessionOutbox::total_unresolved_count);
        let unsent_drafts = self.with_workspace(WorkspaceState::unsent_draft_count);
        Ok(ExitCheckReport::from_sources(
            &lifecycle,
            unresolved_local_outbox,
            unsent_drafts,
        ))
    }

    pub async fn activate_session(
        &self,
        session_id: Option<String>,
    ) -> Result<Option<Arc<SessionViewSnapshot>>, ClientError> {
        self.begin_activate_session(session_id).await
    }

    /// Forces an unconditional snapshot reload (`GET /api/sessions/<id>`) while keeping the previous
    /// snapshot visible in `SessionStore` until the fresh snapshot installs.
    pub async fn reload_session(
        &self,
        session_id: String,
    ) -> Result<Option<Arc<SessionViewSnapshot>>, ClientError> {
        let (tx, rx) = oneshot::channel();
        self.core
            .cmd_tx
            .send(WorkerCommand::ReloadSession {
                session_id,
                reply: tx,
            })
            .map_err(|_| ClientError::Disconnected("客户端后台线程已退出。".into()))?;
        rx.await
            .map_err(|_| ClientError::Disconnected("客户端后台响应中断。".into()))?
    }

    /// Changes the selected session immediately and returns its asynchronous load.
    pub fn begin_activate_session(
        &self,
        session_id: Option<String>,
    ) -> impl Future<Output = Result<Option<Arc<SessionViewSnapshot>>, ClientError>> + use<> {
        let (tx, rx) = oneshot::channel();
        let sent = {
            let mut workspace = self.core.workspace.lock().expect("workspace lock");
            let sent = self.core.cmd_tx.send(WorkerCommand::ActivateSession {
                session_id: session_id.clone(),
                reply: tx,
            });
            if sent.is_ok() {
                workspace.set_active_session(session_id);
            }
            sent
        };
        if sent.is_ok() {
            self.core.publish(|_| {});
        }
        async move {
            sent.map_err(|_| ClientError::Disconnected("客户端后台线程已退出。".into()))?;
            rx.await
                .map_err(|_| ClientError::Disconnected("客户端后台响应中断。".into()))?
        }
    }

    pub async fn refresh_globals(&self) -> Result<OpReceipt<()>, ClientError> {
        let op_revision = self.core.alloc_op_revision();
        let (tx, rx) = oneshot::channel();
        self.core
            .cmd_tx
            .send(WorkerCommand::RefreshGlobals {
                op_revision,
                reply: tx,
            })
            .map_err(|_| ClientError::Disconnected("客户端后台线程已退出。".into()))?;
        rx.await
            .map_err(|_| ClientError::Disconnected("客户端后台响应中断。".into()))?
    }

    pub async fn refresh_models(
        &self,
        session_id: Option<String>,
    ) -> Result<OpReceipt<Arc<ModelsSnapshot>>, ClientError> {
        let op_revision = self.core.alloc_op_revision();
        let activation_generation = self.with_workspace(WorkspaceState::activation_generation);
        let (tx, rx) = oneshot::channel();
        self.core
            .cmd_tx
            .send(WorkerCommand::RefreshModels {
                op_revision,
                activation_generation,
                session_id,
                reply: tx,
            })
            .map_err(|_| ClientError::Disconnected("客户端后台线程已退出。".into()))?;
        rx.await
            .map_err(|_| ClientError::Disconnected("客户端后台响应中断。".into()))?
    }

    pub async fn query_desktop_settings(
        &self,
    ) -> Result<OpReceipt<DesktopSettingsDto>, ClientError> {
        let op_revision = self.core.alloc_op_revision();
        let (tx, rx) = oneshot::channel();
        self.core
            .cmd_tx
            .send(WorkerCommand::QueryDesktopSettings {
                op_revision,
                reply: tx,
            })
            .map_err(|_| ClientError::Disconnected("客户端后台线程已退出。".into()))?;
        rx.await
            .map_err(|_| ClientError::Disconnected("客户端后台响应中断。".into()))?
    }

    pub async fn query_tui_settings(&self) -> Result<OpReceipt<TuiSettingsDto>, ClientError> {
        let op_revision = self.core.alloc_op_revision();
        let (tx, rx) = oneshot::channel();
        self.core
            .cmd_tx
            .send(WorkerCommand::QueryTuiSettings {
                op_revision,
                reply: tx,
            })
            .map_err(|_| ClientError::Disconnected("客户端后台线程已退出。".into()))?;
        rx.await
            .map_err(|_| ClientError::Disconnected("客户端后台响应中断。".into()))?
    }

    /// Takes the draft from `WorkspaceState` and executes optimistic two-phase submission through `SessionOutbox`.
    /// On home-page creation failure or `409 credentials_required`, restores the draft into `WorkspaceState`
    /// ONLY if the user has not started typing a new draft in the meantime (otherwise retains the item in `SessionOutbox`).
    pub async fn submit_draft(
        &self,
        target: DraftKey,
    ) -> Result<SendSubmissionOutcome, ClientError> {
        self.begin_submit_draft(target).await
    }

    /// Takes the draft and enqueues the send synchronously so an interactive
    /// caller can clear its editor before accepting any further input.
    pub fn begin_submit_draft(
        &self,
        target: DraftKey,
    ) -> impl Future<Output = Result<SendSubmissionOutcome, ClientError>> + use<> {
        let reply = self.enqueue_draft(target);
        async move {
            reply?
                .await
                .map_err(|_| ClientError::Disconnected("客户端后台响应中断。".into()))?
        }
    }

    /// Submits an explicit payload directly into `SessionOutbox` for `session_id` without reading or
    /// mutating `WorkspaceState` composer drafts (used by in-place turn regeneration).
    pub async fn submit_direct_payload(
        &self,
        session_id: String,
        draft: ComposerDraft,
    ) -> Result<SendSubmissionOutcome, ClientError> {
        if draft.is_empty() {
            return Err(ClientError::BadRequest {
                code: "empty_message".into(),
                message: "请输入消息内容或添加图片。".into(),
            });
        }
        let (tx, rx) = oneshot::channel();
        self.core.commit_thinking_barrier(&session_id);
        let send_tail = self.core.enqueue_send_tail(&session_id);
        self.core
            .cmd_tx
            .send(WorkerCommand::SendDirect {
                session_id,
                draft,
                send_tail,
                reply: tx,
            })
            .map_err(|_| ClientError::Disconnected("客户端后台线程已退出。".into()))?;
        rx.await
            .map_err(|_| ClientError::Disconnected("客户端后台响应中断。".into()))?
    }

    fn enqueue_draft(
        &self,
        target: DraftKey,
    ) -> Result<oneshot::Receiver<Result<SendSubmissionOutcome, ClientError>>, ClientError> {
        let (draft, activation_generation) =
            self.with_workspace_mut(|ws| (ws.take_draft(&target), ws.activation_generation()));
        if draft.is_empty() {
            return Err(ClientError::BadRequest {
                code: "empty_message".into(),
                message: "请输入消息内容或添加图片。".into(),
            });
        }
        let send_tail = match &target {
            DraftKey::Session(sid) => {
                self.core.commit_thinking_barrier(sid);
                Some(self.core.enqueue_send_tail(sid))
            }
            DraftKey::NewSession => None,
        };
        let (tx, rx) = oneshot::channel();
        if self
            .core
            .cmd_tx
            .send(WorkerCommand::SendDraft {
                activation_generation,
                target: target.clone(),
                draft: draft.clone(),
                send_tail,
                reply: tx,
            })
            .is_err()
        {
            self.with_workspace_mut(|ws| {
                let _ = ws.restore_draft_if_empty(target, draft);
            });
            return Err(ClientError::Disconnected("客户端后台线程已退出。".into()));
        }
        Ok(rx)
    }

    /// Retries a failed, storage-paused, or uncertain outbox item (`None` = Home item, `Some(sid)` = Session item).
    /// Uncertain items check read-only server receipts first so already-accepted items never duplicate.
    pub async fn retry_outbox_item(
        &self,
        session_id: Option<String>,
        client_message_id: String,
    ) -> Result<SendSubmissionOutcome, ClientError> {
        self.begin_retry_outbox_item(session_id, client_message_id)
            .await
    }

    pub fn begin_retry_outbox_item(
        &self,
        session_id: Option<String>,
        client_message_id: String,
    ) -> impl Future<Output = Result<SendSubmissionOutcome, ClientError>> + use<> {
        let (tx, rx) = oneshot::channel();
        let activation_generation = self.with_workspace(|ws| ws.activation_generation());
        let sent = self.core.cmd_tx.send(WorkerCommand::RetryOutbox {
            activation_generation,
            session_id,
            client_message_id,
            reply: tx,
        });
        async move {
            sent.map_err(|_| ClientError::Disconnected("客户端后台线程已退出。".into()))?;
            rx.await
                .map_err(|_| ClientError::Disconnected("客户端后台响应中断。".into()))?
        }
    }

    /// Moves a settled (failed/paused/uncertain) outbox item back into the target `WorkspaceState` composer draft.
    /// Returns `409 draft_not_empty` unless `force_replace_draft` is `true` when the composer already holds unsent text/images.
    pub fn edit_outbox_item(
        &self,
        session_id: Option<&str>,
        client_message_id: &str,
        force_replace_draft: bool,
    ) -> Result<ComposerDraft, ClientError> {
        self.edit_outbox_item_inner(session_id, client_message_id, force_replace_draft, None)
    }

    /// Replace only the draft revision confirmed by the user.
    pub fn edit_outbox_item_at_revision(
        &self,
        session_id: Option<&str>,
        client_message_id: &str,
        expected_revision: u64,
    ) -> Result<ComposerDraft, ClientError> {
        self.edit_outbox_item_inner(session_id, client_message_id, true, Some(expected_revision))
    }

    fn edit_outbox_item_inner(
        &self,
        session_id: Option<&str>,
        client_message_id: &str,
        force_replace_draft: bool,
        expected_revision: Option<u64>,
    ) -> Result<ComposerDraft, ClientError> {
        let target_key = match session_id {
            Some(sid) => DraftKey::Session(sid.to_owned()),
            None => DraftKey::NewSession,
        };
        let draft = {
            let mut ws = self.core.workspace.lock().expect("workspace lock");
            if expected_revision.is_some_and(|revision| {
                ws.active_draft_key() != target_key
                    || ws.draft_edit_revision(&target_key) != revision
            }) {
                return Err(ClientError::Conflict {
                    code: "draft_changed".into(),
                    message: "草稿已更改。请核对当前草稿后重新选择编辑。".into(),
                });
            }
            if !force_replace_draft
                && ws
                    .draft(&target_key)
                    .is_some_and(ComposerDraft::has_unsent_content)
            {
                return Err(ClientError::Conflict {
                    code: "draft_not_empty".into(),
                    message: "当前输入框已有未发送草稿，请先发送或清空后再编辑。".into(),
                });
            }
            let item = self
                .core
                .outbox
                .lock()
                .expect("outbox lock")
                .take_settled_item(session_id, client_message_id)?;
            let restored = item.to_composer_draft();
            ws.restore_draft(target_key, restored.clone());
            restored
        };
        bump_revision(&self.core, &self.core.revision_tx);
        Ok(draft)
    }

    /// Removes a settled (failed/paused/uncertain) item from `SessionOutbox`, releasing any attached image handles.
    pub fn remove_outbox_item(
        &self,
        session_id: Option<&str>,
        client_message_id: &str,
    ) -> Result<OutboxItem, ClientError> {
        let removed = self
            .core
            .outbox
            .lock()
            .expect("outbox lock")
            .take_settled_item(session_id, client_message_id)?;
        bump_revision(&self.core, &self.core.revision_tx);
        delivery::release_staged(&self.core, &removed);
        Ok(removed)
    }

    pub async fn reconcile_uncertain_outbox(&self) -> Result<usize, ClientError> {
        self.reconcile_uncertain_outbox_detailed()
            .await
            .map(|r| r.resolved_count)
    }

    pub async fn reconcile_uncertain_outbox_detailed(
        &self,
    ) -> Result<ReconcileReport, ClientError> {
        let (tx, rx) = oneshot::channel();
        self.core
            .cmd_tx
            .send(WorkerCommand::ReconcileUncertain { reply: tx })
            .map_err(|_| ClientError::Disconnected("客户端后台线程已退出。".into()))?;
        rx.await
            .map_err(|_| ClientError::Disconnected("客户端后台响应中断。".into()))?
    }

    pub async fn patch_desktop_settings(
        &self,
        patch: DesktopSettingsPatchDto,
    ) -> Result<OpReceipt<DesktopSettingsDto>, ClientError> {
        let op_revision = self.core.alloc_op_revision();
        let (tx, rx) = oneshot::channel();
        self.core
            .cmd_tx
            .send(WorkerCommand::PatchDesktopSettings {
                op_revision,
                patch,
                reply: tx,
            })
            .map_err(|_| ClientError::Disconnected("客户端后台线程已退出。".into()))?;
        rx.await
            .map_err(|_| ClientError::Disconnected("客户端后台响应中断。".into()))?
    }

    pub async fn patch_tui_settings(
        &self,
        patch: TuiSettingsPatchDto,
    ) -> Result<OpReceipt<TuiSettingsDto>, ClientError> {
        let op_revision = self.core.alloc_op_revision();
        let (tx, rx) = oneshot::channel();
        self.core
            .cmd_tx
            .send(WorkerCommand::PatchTuiSettings {
                op_revision,
                patch,
                reply: tx,
            })
            .map_err(|_| ClientError::Disconnected("客户端后台线程已退出。".into()))?;
        rx.await
            .map_err(|_| ClientError::Disconnected("客户端后台响应中断。".into()))?
    }

    pub async fn open_web(&self) -> Result<WebOpenDto, ClientError> {
        let (tx, rx) = oneshot::channel();
        self.core
            .cmd_tx
            .send(WorkerCommand::OpenWeb { reply: tx })
            .map_err(|_| ClientError::Disconnected("客户端后台线程已退出。".into()))?;
        rx.await
            .map_err(|_| ClientError::Disconnected("客户端后台响应中断。".into()))?
    }

    pub async fn close_web(&self) -> Result<(), ClientError> {
        let (tx, rx) = oneshot::channel();
        self.core
            .cmd_tx
            .send(WorkerCommand::CloseWeb { reply: tx })
            .map_err(|_| ClientError::Disconnected("客户端后台线程已退出。".into()))?;
        rx.await
            .map_err(|_| ClientError::Disconnected("客户端后台响应中断。".into()))?
    }

    pub async fn open_pwsh_shell(&self) -> Result<crate::state::PwshShellLaunchDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.open_pwsh_shell().await })
            .await
    }

    pub async fn close_all_pwsh_shells(
        &self,
    ) -> Result<crate::state::PwshShellCloseAllDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.close_all_pwsh_shells().await })
            .await
    }

    pub async fn rename_session(
        &self,
        session_id: String,
        name: String,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.rename_session(&session_id, &name).await })
            .await
    }

    pub async fn reset_session_title(
        &self,
        session_id: String,
    ) -> Result<crate::state::ResetSessionTitleResultDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio_abort_on_drop(async move { http.reset_session_title(&session_id).await })
            .await
    }

    pub async fn delete_session(&self, session_id: String) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.delete_session(&session_id).await })
            .await
    }

    pub async fn abort_session(&self, session_id: String) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.abort_session(&session_id).await })
            .await
    }

    pub async fn compact_session(
        &self,
        session_id: String,
        instructions: Option<String>,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.compact_session(&session_id, instructions.as_deref())
                .await
        })
        .await
    }

    pub async fn fork_session(
        &self,
        session_id: String,
        entry_id: String,
    ) -> Result<String, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.fork_session(&session_id, &entry_id).await })
            .await
    }

    pub async fn get_session_tree(&self, session_id: String) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.get_session_tree(&session_id).await })
            .await
    }

    /// Actively triggers a `GET /api/sessions/:id/usage` refresh for the given session.
    pub fn refresh_session_usage(&self, session_id: String) {
        let _ = self
            .core
            .cmd_tx
            .send(WorkerCommand::RefreshSessionUsage { session_id });
    }

    pub async fn get_insights_overview(
        &self,
        from: Option<String>,
        to: Option<String>,
        date: Option<String>,
        tz_offset_minutes: Option<i32>,
    ) -> Result<crate::insights::ContextInsightsOverviewDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.get_insights_overview(
                from.as_deref(),
                to.as_deref(),
                date.as_deref(),
                tz_offset_minutes,
            )
            .await
        })
        .await
    }

    pub async fn get_insights_session(
        &self,
        session_id: String,
        leaf_id: Option<String>,
        tz_offset_minutes: Option<i32>,
    ) -> Result<crate::insights::ContextInsightsSessionDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.get_insights_session(&session_id, leaf_id.as_deref(), tz_offset_minutes)
                .await
        })
        .await
    }

    pub async fn navigate_session_tree(
        &self,
        session_id: String,
        entry_id: String,
        summarize: bool,
        custom_instructions: Option<String>,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.navigate_session_tree(
                &session_id,
                &entry_id,
                summarize,
                custom_instructions.as_deref(),
            )
            .await
        })
        .await
    }

    pub async fn navigate_session_tree_to_leaf(
        &self,
        session_id: String,
        entry_id: String,
        expected_leaf: Option<String>,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.navigate_session_tree_to_leaf(&session_id, &entry_id, expected_leaf.as_deref())
                .await
        })
        .await
    }

    pub async fn abort_session_tree(&self, session_id: String) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.abort_session_tree(&session_id).await })
            .await
    }

    pub async fn set_session_tree_label(
        &self,
        session_id: String,
        entry_id: String,
        label: Option<String>,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.set_session_tree_label(&session_id, &entry_id, label.as_deref())
                .await
        })
        .await
    }

    pub async fn edit_queue_item(
        &self,
        session_id: String,
        item_id: String,
        version: u64,
        text: String,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.edit_queue_item(&session_id, &item_id, version, &text)
                .await
        })
        .await
    }

    pub async fn delete_queue_item(
        &self,
        session_id: String,
        item_id: String,
        version: u64,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(
            async move { http.delete_queue_item(&session_id, &item_id, version).await },
        )
        .await
    }

    pub async fn reorder_queue(
        &self,
        session_id: String,
        version: u64,
        ids: Vec<String>,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.reorder_queue(&session_id, version, &ids).await })
            .await
    }

    pub async fn steer_queue_item(
        &self,
        session_id: String,
        item_id: String,
        version: u64,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.steer_queue_item(&session_id, &item_id, version).await })
            .await
    }

    pub async fn retry_queue_item(
        &self,
        session_id: String,
        item_id: String,
        version: u64,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.retry_queue_item(&session_id, &item_id, version).await })
            .await
    }

    /// Synchronously enqueues a session model switch behind any in-flight operations for that
    /// session and invalidates older queued thinking-level writes that have not hit the wire yet.
    pub fn begin_select_model(
        &self,
        session_id: Option<String>,
        provider: String,
        model_id: String,
    ) -> impl Future<Output = Result<Value, ClientError>> + use<> {
        let http = self.core.http.clone();
        let queued = session_id.as_deref().map(|sid| {
            self.core.cancel_pending_thinking(sid);
            self.core.enqueue_send_tail(sid)
        });
        let join = self.core.rt_handle.spawn(async move {
            let (_tail, previous) = match queued {
                Some((tx, prev)) => (Some(tx), prev),
                None => (None, None),
            };
            if let Some(mut prev) = previous {
                let _ = prev.changed().await;
            }
            http.select_model(session_id.as_deref(), &provider, &model_id)
                .await
        });
        async move {
            join.await
                .map_err(|err| ClientError::Disconnected(format!("后台任务异常退出：{err}")))?
        }
    }

    pub async fn select_model(
        &self,
        session_id: Option<String>,
        provider: String,
        model_id: String,
    ) -> Result<Value, ClientError> {
        self.begin_select_model(session_id, provider, model_id)
            .await
    }

    /// Synchronously enqueues a per-session thinking-level write on the same FIFO barrier as
    /// `begin_select_model` and `begin_submit_draft`, coalescing superseded intermediate levels
    /// before hitting the wire unless locked in by a subsequent message send.
    pub fn begin_set_session_thinking_level(
        &self,
        session_id: String,
        level: String,
    ) -> impl Future<Output = Result<Value, ClientError>> + use<> {
        let http = self.core.http.clone();
        let core = Arc::clone(&self.core);
        let superseded = core.register_pending_thinking(&session_id);
        let (tail, previous) = core.enqueue_send_tail(&session_id);
        let join = self.core.rt_handle.spawn(async move {
            let _tail = tail;
            if let Some(mut prev) = previous {
                let _ = prev.changed().await;
            }
            if superseded.load(Ordering::SeqCst) {
                return Ok(serde_json::json!({
                    "level": level,
                    "superseded": true,
                }));
            }
            // Clear our pending slot once we commit to sending on the wire.
            {
                let mut map = core.pending_thinking.lock().expect("pending_thinking lock");
                if map
                    .get(&session_id)
                    .is_some_and(|cur| Arc::ptr_eq(cur, &superseded))
                {
                    map.remove(&session_id);
                }
            }
            http.set_session_thinking_level(&session_id, &level).await
        });
        async move {
            join.await
                .map_err(|err| ClientError::Disconnected(format!("后台任务异常退出：{err}")))?
        }
    }

    pub async fn set_session_thinking_level(
        &self,
        session_id: String,
        level: String,
    ) -> Result<Value, ClientError> {
        self.begin_set_session_thinking_level(session_id, level)
            .await
    }

    pub async fn get_provider_quota(
        &self,
        provider: String,
        refresh: bool,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.get_provider_quota(&provider, refresh).await })
            .await
    }

    pub async fn search_files(
        &self,
        session_id: Option<String>,
        query: String,
    ) -> Result<Vec<String>, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.search_files(session_id.as_deref(), &query).await })
            .await
    }

    pub async fn get_session_attachment_bytes(
        &self,
        session_id: String,
        attachment_id: String,
    ) -> Result<Vec<u8>, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.get_session_attachment_bytes(&session_id, &attachment_id)
                .await
        })
        .await
    }

    pub async fn export_session_runbook(
        &self,
        session_id: String,
        entry_id: String,
        tool_call_id: String,
        open: bool,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.export_session_runbook(&session_id, &entry_id, &tool_call_id, open)
                .await
        })
        .await
    }

    pub async fn open_session_runbook(
        &self,
        session_id: String,
        entry_id: String,
        tool_call_id: String,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.open_session_runbook(&session_id, &entry_id, &tool_call_id)
                .await
        })
        .await
    }

    pub async fn run_session_runbook_step(
        &self,
        session_id: String,
        entry_id: String,
        tool_call_id: String,
        step_index: usize,
        confirmed: bool,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        let cmd_tx = self.core.cmd_tx.clone();
        let sid_for_store = session_id.clone();
        self.spawn_tokio(async move {
            let res = http
                .run_session_runbook_step(
                    &session_id,
                    &entry_id,
                    &tool_call_id,
                    step_index,
                    confirmed,
                )
                .await?;
            if let Some(exec_val) = res.get("execution")
                && let Ok(execution) =
                    serde_json::from_value::<crate::state::RunbookExecutionDto>(exec_val.clone())
            {
                let _ = cmd_tx.send(WorkerCommand::UpsertRunbookExecution {
                    session_id: sid_for_store,
                    execution,
                });
            }
            Ok(res)
        })
        .await
    }

    pub async fn cancel_session_runbook_run(
        &self,
        session_id: String,
        run_id: String,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.cancel_session_runbook_run(&session_id, &run_id).await })
            .await
    }

    pub async fn respond_bitlocker_password(
        &self,
        session_id: String,
        request_id: String,
        password_buf: zeroize::Zeroizing<[u8; 55]>,
        password_len: usize,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.respond_bitlocker_password(&session_id, &request_id, password_buf, password_len)
                .await
        })
        .await
    }

    pub async fn respond_bitlocker_confirm(
        &self,
        session_id: String,
        request_id: String,
        confirm: bool,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.respond_bitlocker_confirm(&session_id, &request_id, confirm)
                .await
        })
        .await
    }

    pub async fn cancel_bitlocker_request(
        &self,
        session_id: String,
        request_id: String,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.cancel_bitlocker_request(&session_id, &request_id)
                .await
        })
        .await
    }

    pub async fn preview_session_export(
        &self,
        session_id: String,
        format: String,
        theme: String,
        include_thinking: bool,
        include_tools: bool,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.preview_session_export(
                &session_id,
                &format,
                &theme,
                include_thinking,
                include_tools,
            )
            .await
        })
        .await
    }

    pub async fn create_session_export(
        &self,
        session_id: String,
        format: String,
        theme: String,
        include_thinking: bool,
        include_tools: bool,
    ) -> Result<Value, ClientError> {
        self.create_session_export_with_compression(
            session_id,
            format,
            theme,
            include_thinking,
            include_tools,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_session_export_with_compression(
        &self,
        session_id: String,
        format: String,
        theme: String,
        include_thinking: bool,
        include_tools: bool,
        compression_preset: Option<String>,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.create_session_export_with_compression(
                &session_id,
                &format,
                &theme,
                include_thinking,
                include_tools,
                compression_preset.as_deref(),
            )
            .await
        })
        .await
    }

    pub async fn get_export_job(&self, export_id: String) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.get_export_job(&export_id).await })
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn search_sessions(
        &self,
        query: String,
        active_session_id: Option<String>,
        title_offset: usize,
        title_limit: usize,
        content_offset: usize,
        content_limit: usize,
        snapshot_token: Option<String>,
    ) -> Result<cst_search::SessionSearchResponseDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.search_sessions(
                &query,
                active_session_id.as_deref(),
                title_offset,
                title_limit,
                content_offset,
                content_limit,
                snapshot_token.as_deref(),
            )
            .await
        })
        .await
    }

    pub async fn list_recent_exports(
        &self,
        limit: usize,
    ) -> Result<Vec<crate::state::RecentExportSummary>, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.list_recent_exports(limit).await })
            .await
    }

    pub async fn open_export_directory(&self, export_id: String) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.open_export_directory(&export_id).await })
            .await
    }

    pub async fn refresh_models_catalog(&self) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.refresh_models_catalog().await })
            .await
    }

    pub async fn set_default_model(
        &self,
        provider: String,
        model_id: String,
    ) -> Result<Value, ClientError> {
        let selection = self.with_workspace(WorkspaceState::home_model_selection);
        let http = self.core.http.clone();
        let res = self
            .spawn_tokio(async move { http.set_default_model(&provider, &model_id).await })
            .await?;
        let active_sid = self.with_workspace_mut(|ws| {
            if selection == ws.home_model_selection()
                && ws.draft(&DraftKey::NewSession).is_some_and(|d| {
                    d.selected_provider.is_some()
                        || d.selected_model_id.is_some()
                        || d.selected_thinking_level.is_some()
                })
            {
                let d = ws.draft_model_mut(DraftKey::NewSession);
                d.selected_provider = None;
                d.selected_model_id = None;
                d.selected_thinking_level = None;
            }
            ws.active_session_id().map(str::to_owned)
        });
        let _ = self.refresh_models(active_sid).await;
        Ok(res)
    }

    pub async fn set_scoped_models(
        &self,
        patterns: Vec<String>,
        empty: bool,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        let res = self
            .spawn_tokio(async move { http.set_scoped_models(&patterns, empty).await })
            .await?;
        let active_sid = self.with_workspace(|ws| ws.active_session_id().map(str::to_owned));
        let _ = self.refresh_models(active_sid).await;
        Ok(res)
    }

    /// Saves an explicit scope even when it currently matches the implicit default order.
    pub async fn set_explicit_model_scope(
        &self,
        patterns: Vec<String>,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        let res = self
            .spawn_tokio(async move {
                http.save_model_scope(&patterns, patterns.is_empty(), true)
                    .await
            })
            .await?;
        let active_sid = self.with_workspace(|ws| ws.active_session_id().map(str::to_owned));
        let _ = self.refresh_models(active_sid).await;
        Ok(res)
    }

    pub async fn get_custom_provider(&self, provider_id: String) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.get_custom_provider(&provider_id).await })
            .await
    }

    pub async fn save_custom_provider(
        &self,
        payload: serde_json::Map<String, Value>,
        key: Option<zeroize::Zeroizing<String>>,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.save_custom_provider(&payload, key).await })
            .await
    }

    pub async fn delete_custom_provider(
        &self,
        provider_id: String,
        revision: String,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.delete_custom_provider(&provider_id, &revision).await })
            .await
    }

    pub async fn start_auth_flow(
        &self,
        provider_id: String,
        channel: String,
        base_url: Option<String>,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.start_auth_flow(&provider_id, &channel, base_url.as_deref())
                .await
        })
        .await
    }

    pub async fn get_auth_flow_status(
        &self,
        provider_id: String,
        channel: String,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.get_auth_flow_status(&provider_id, &channel).await })
            .await
    }

    pub async fn cancel_auth_flow(
        &self,
        provider_id: String,
        channel: String,
        flow_id: Option<String>,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.cancel_auth_flow(&provider_id, &channel, flow_id.as_deref())
                .await
        })
        .await
    }

    pub async fn respond_auth_flow(
        &self,
        provider_id: String,
        channel: String,
        flow_id: String,
        prompt_id: String,
        value: String,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.respond_auth_flow(&provider_id, &channel, &flow_id, &prompt_id, &value)
                .await
        })
        .await
    }

    pub async fn patch_provider_endpoint(
        &self,
        provider_id: String,
        base_url: Option<String>,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.patch_provider_endpoint(&provider_id, base_url.as_deref())
                .await
        })
        .await
    }

    pub async fn save_provider_api_key(
        &self,
        provider_id: String,
        api_key: zeroize::Zeroizing<String>,
        base_url: Option<String>,
    ) -> Result<Value, ClientError> {
        self.save_provider_api_key_with_cloudflare(provider_id, api_key, base_url, None, None)
            .await
    }

    pub async fn save_provider_api_key_with_cloudflare(
        &self,
        provider_id: String,
        api_key: zeroize::Zeroizing<String>,
        base_url: Option<String>,
        account_id: Option<String>,
        gateway_id: Option<String>,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.save_provider_api_key_with_cloudflare(
                &provider_id,
                api_key,
                base_url.as_deref(),
                account_id.as_deref(),
                gateway_id.as_deref(),
            )
            .await
        })
        .await
    }

    pub async fn logout_provider(&self, provider_id: String) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.logout_provider(&provider_id).await })
            .await
    }

    pub async fn test_provider_connection(
        &self,
        provider_id: Option<String>,
        api: Option<String>,
        base_url: Option<String>,
        key: Option<zeroize::Zeroizing<String>>,
        account_id: Option<String>,
        gateway_id: Option<String>,
    ) -> Result<crate::state::ConnectionProbeResultDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.test_provider_connection(
                provider_id.as_deref(),
                api.as_deref(),
                base_url.as_deref(),
                key,
                account_id.as_deref(),
                gateway_id.as_deref(),
            )
            .await
        })
        .await
    }

    pub async fn get_capture_settings(&self) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.get_capture_settings().await })
            .await
    }

    pub async fn patch_capture_settings(&self, patch: Value) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.patch_capture_settings(&patch).await })
            .await
    }

    pub fn update_voice_package_snapshot(&self, pkg: crate::state::VoicePackageStatusDto) {
        self.core
            .apply_voice_package(self.core.alloc_op_revision(), pkg);
    }

    pub async fn get_voice_settings(&self) -> Result<Value, ClientError> {
        let op = self.core.alloc_op_revision();
        let http = self.core.http.clone();
        let res = self
            .spawn_tokio(async move { http.get_voice_settings().await })
            .await?;
        Ok(self.merge_voice_response(op, res))
    }

    fn merge_voice_response(&self, op: u64, mut res: Value) -> Value {
        if let Some(pkg_val) = res.get("package")
            && let Ok(pkg_dto) =
                serde_json::from_value::<crate::state::VoicePackageStatusDto>(pkg_val.clone())
        {
            let latest = self.core.apply_voice_package(op, pkg_dto);
            res["package"] = json!(latest.as_ref());
        }
        res
    }

    pub async fn patch_voice_settings(&self, patch: Value) -> Result<Value, ClientError> {
        let op = self.core.alloc_op_revision();
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.patch_voice_settings(&patch).await })
            .await
            .map(|res| self.merge_voice_response(op, res))
    }

    pub async fn check_voice_package(&self) -> Result<Value, ClientError> {
        let op = self.core.alloc_op_revision();
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.check_voice_package().await })
            .await
            .map(|res| self.merge_voice_response(op, res))
    }

    pub async fn install_voice_package(&self) -> Result<Value, ClientError> {
        let op = self.core.alloc_op_revision();
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.install_voice_package().await })
            .await
            .map(|res| self.merge_voice_response(op, res))
    }

    pub async fn cancel_voice_package(&self) -> Result<Value, ClientError> {
        let op = self.core.alloc_op_revision();
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.cancel_voice_package().await })
            .await
            .map(|res| self.merge_voice_response(op, res))
    }

    pub async fn remove_voice_package(&self) -> Result<Value, ClientError> {
        let op = self.core.alloc_op_revision();
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.remove_voice_package().await })
            .await
            .map(|res| self.merge_voice_response(op, res))
    }

    pub async fn transcribe_voice_pcm16(
        &self,
        pcm16_le: Vec<u8>,
        sample_rate: u32,
    ) -> Result<crate::state::VoiceTranscribeResultDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_cancelable(
            async move { http.transcribe_voice_pcm16(&pcm16_le, sample_rate).await },
        )
        .await
    }

    pub async fn start_voice_stream(&self) -> Result<Option<VoiceStream>, ClientError> {
        let client = self.clone();
        // Let start obtain the ID even if the UI drops its task. Dropping the undelivered
        // result then cancels exactly that stream instead of waiting for the orphan timeout.
        self.spawn_tokio(async move {
            let started = client.core.http.start_voice_stream().await?;
            let stream = VoiceStream {
                client,
                id: started.stream_id,
            };
            Ok((started.streaming && !stream.id.is_empty()).then_some(stream))
        })
        .await
    }

    /// Invokes `/api/voice/polish` under a strict 4-second local deadline; dropping the returned
    /// future cancels the underlying HTTP request immediately so the server aborts the LLM call.
    pub async fn polish_voice(
        &self,
        req: crate::state::VoicePolishRequestDto,
    ) -> Result<crate::state::VoicePolishResponseDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_cancelable(async move { http.polish_voice(&req).await })
            .await
    }

    pub async fn test_voice_polish_connection(
        &self,
        polish_model: Option<crate::state::VoicePolishModelDto>,
    ) -> Result<crate::state::VoicePolishTestResponseDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_cancelable(async move {
            http.test_voice_polish_connection(polish_model.as_ref())
                .await
        })
        .await
    }

    /// Best-effort client telemetry log for polish invalidation / local 4s timeout (never throws).
    pub fn record_voice_polish_event(
        &self,
        kind: &'static str,
        reason: &'static str,
        op_id: Option<u64>,
        duration_ms: u64,
        raw_chars: usize,
    ) {
        let http = self.core.http.clone();
        drop(self.core.rt_handle.spawn(async move {
            let _ = http
                .record_voice_polish_event(kind, reason, op_id, duration_ms, raw_chars)
                .await;
        }));
    }

    async fn spawn_cancelable<F, T>(&self, fut: F) -> Result<T, ClientError>
    where
        F: std::future::Future<Output = Result<T, ClientError>> + Send + 'static,
        T: Send + 'static,
    {
        let cancel = CancellationToken::new();
        let _guard = cancel.clone().drop_guard();
        self.spawn_tokio(async move {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(ClientError::Disconnected(String::new())),
                result = fut => result,
            }
        })
        .await
    }

    pub async fn trigger_capture(
        &self,
        mode: impl Into<String>,
        hide_window: bool,
        dark_mode: bool,
        origin_draft_key: Option<String>,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        let mode = mode.into();
        self.spawn_tokio(async move {
            http.trigger_capture(&mode, hide_window, dark_mode, origin_draft_key.as_deref())
                .await
        })
        .await
    }

    pub async fn fetch_capture_payload(
        &self,
        capture_id: impl Into<String>,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        let capture_id = capture_id.into();
        self.spawn_tokio(async move { http.fetch_capture_payload(&capture_id).await })
            .await
    }

    pub async fn ack_capture_payload(
        &self,
        capture_id: impl Into<String>,
    ) -> Result<(), ClientError> {
        let http = self.core.http.clone();
        let capture_id = capture_id.into();
        self.spawn_tokio(async move { http.ack_capture_payload(&capture_id).await })
            .await
    }

    pub async fn get_capture_payload(
        &self,
        capture_id: impl Into<String>,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        let capture_id = capture_id.into();
        self.spawn_tokio(async move { http.get_capture_payload(&capture_id).await })
            .await
    }

    pub async fn delete_staged_capture(
        &self,
        capture_id: impl Into<String>,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        let capture_id = capture_id.into();
        self.spawn_tokio(async move { http.delete_staged_capture(&capture_id).await })
            .await
    }

    /// Fire-and-forget cleanup of a staged capture disk file on the client's Tokio runtime.
    pub fn delete_staged_capture_bg(&self, capture_id: impl Into<String>) {
        let http = self.core.http.clone();
        let capture_id = capture_id.into();
        self.core.rt_handle.spawn(async move {
            let _ = http.delete_staged_capture(&capture_id).await;
        });
    }

    pub async fn submit_capture_payload(
        &self,
        request_id: impl Into<String>,
        payload: Value,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        let request_id = request_id.into();
        self.spawn_tokio(async move { http.submit_capture_payload(&request_id, &payload).await })
            .await
    }

    pub async fn submit_capture_raw(
        &self,
        meta: Value,
        raw_bytes: Vec<u8>,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.submit_capture_raw(&meta, raw_bytes).await })
            .await
    }

    pub async fn open_saved_capture_directory(
        &self,
        capture_id: impl Into<String>,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        let capture_id = capture_id.into();
        self.spawn_tokio(async move { http.open_saved_capture_directory(&capture_id).await })
            .await
    }

    pub async fn complete_capture_overlay(
        &self,
        request_id: impl Into<String>,
        status: impl Into<String>,
        error: Option<String>,
    ) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        let request_id = request_id.into();
        let status = status.into();
        self.spawn_tokio(async move {
            http.complete_capture_overlay(&request_id, &status, error.as_deref())
                .await
        })
        .await
    }

    pub async fn get_web_search_settings(
        &self,
    ) -> Result<crate::state::WebSearchSettingsDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.get_web_search_settings().await })
            .await
    }

    pub async fn patch_web_search_settings(
        &self,
        patch: Value,
    ) -> Result<crate::state::WebSearchSettingsDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.patch_web_search_settings(&patch).await })
            .await
    }

    pub async fn get_auto_naming_settings(
        &self,
    ) -> Result<crate::state::AutoNamingSettingsDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.get_auto_naming_settings().await })
            .await
    }

    pub async fn patch_auto_naming_settings(
        &self,
        model: Option<crate::state::AutoNamingModelRefDto>,
    ) -> Result<crate::state::AutoNamingSettingsDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.patch_auto_naming_settings(model.as_ref()).await })
            .await
    }

    pub async fn get_codemode_settings(
        &self,
    ) -> Result<crate::state::CodemodeSettingsDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.get_codemode_settings().await })
            .await
    }

    pub async fn patch_codemode_settings(
        &self,
        enabled: bool,
    ) -> Result<crate::state::CodemodeSettingsDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.patch_codemode_settings(enabled).await })
            .await
    }

    pub async fn test_web_search_provider(
        &self,
        provider: String,
        api_key: Option<zeroize::Zeroizing<String>>,
        base_url: Option<String>,
        reuse_model_api_key: Option<bool>,
        clear_api_key: bool,
    ) -> Result<crate::state::ConnectionProbeResultDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move {
            http.test_web_search_provider(
                &provider,
                api_key,
                base_url.as_deref(),
                reuse_model_api_key,
                clear_api_key,
            )
            .await
        })
        .await
    }

    pub async fn refresh_account(&self) -> Result<AccountStatusDto, ClientError> {
        let op_rev = self.core.alloc_op_revision();
        let http = self.core.http.clone();
        let account = self
            .spawn_tokio(async move { http.get_account(true).await })
            .await?;
        let mut wm = self.core.op_watermarks.lock().expect("op_watermarks lock");
        if op_rev >= wm.account_op_rev {
            wm.account_op_rev = op_rev;
            self.core.publish(|snap| {
                snap.account = Some(Arc::new(account.clone()));
            });
        }
        Ok(account)
    }

    pub async fn claim_missing_key_prompt(&self) -> Result<MissingKeyClaimDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.claim_missing_key_prompt(None).await })
            .await
    }

    pub async fn get_ui_hints(&self) -> Result<UiHintsDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.get_ui_hints().await })
            .await
    }

    pub async fn get_update_status(&self) -> Result<UpdateStateDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.get_update_status().await })
            .await
    }

    /// Fetches `/api/app/update/status` (local in-memory server read) and publishes it into the
    /// client snapshot under the monotonic `update_op_rev` watermark.
    pub async fn refresh_update_status(&self) -> Result<UpdateStateDto, ClientError> {
        let op_rev = self.core.alloc_op_revision();
        let http = self.core.http.clone();
        let state = self
            .spawn_tokio(async move { http.get_update_status().await })
            .await?;
        let mut wm = self.core.op_watermarks.lock().expect("op_watermarks lock");
        if op_rev >= wm.update_op_rev {
            let mut applied = false;
            self.core.publish(|snap| {
                if should_apply_update_state(snap.update_state.as_deref(), &state) {
                    snap.update_state = Some(Arc::new(state.clone()));
                    applied = true;
                }
            });
            if applied {
                wm.update_op_rev = op_rev;
            }
        }
        drop(wm);
        Ok(state)
    }

    pub async fn check_update(&self) -> Result<UpdateStatusDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.check_update().await })
            .await
    }

    pub async fn prepare_update(&self) -> Result<UpdateStatusDto, ClientError> {
        let http = self.core.http.clone();
        self.spawn_tokio(async move { http.prepare_update().await })
            .await
    }

    pub async fn cancel_update(
        &self,
        operation_id: Option<&str>,
    ) -> Result<UpdateStatusDto, ClientError> {
        let http = self.core.http.clone();
        let op = operation_id.map(str::to_owned);
        self.spawn_tokio(async move { http.cancel_update(op.as_deref()).await })
            .await
    }

    pub async fn launch_update(&self, ui: &str) -> Result<Value, ClientError> {
        let http = self.core.http.clone();
        let pid = self.core.app_identity.pid;
        let created = self.core.app_identity.created;
        let ui_owned = ui.to_owned();
        self.spawn_tokio(async move { http.launch_update(pid, created, &ui_owned).await })
            .await
    }

    pub async fn last_update_report(&self) -> Option<UpdateReport> {
        self.snapshot()
            .update_state
            .as_ref()
            .and_then(|u| u.last_report.clone())
    }

    pub async fn shutdown_and_exit(&self) -> Result<(), ClientError> {
        let (tx, rx) = oneshot::channel();
        self.core
            .cmd_tx
            .send(WorkerCommand::ShutdownAndExit { reply: tx })
            .map_err(|_| ClientError::Disconnected("客户端后台线程已退出。".into()))?;
        rx.await
            .map_err(|_| ClientError::Disconnected("客户端后台响应中断。".into()))?
    }

    pub fn stop(&self) {
        self.core.stop.cancel();
    }
}

async fn load_startup_app_settings(http: &AppHttpClient) -> ClientSnapshot {
    let mut snapshot = ClientSnapshot::default();
    let (ds_res, tui_res) = tokio::join!(
        tokio::time::timeout(
            STARTUP_DESKTOP_SETTINGS_TIMEOUT,
            http.get_desktop_settings()
        ),
        tokio::time::timeout(STARTUP_DESKTOP_SETTINGS_TIMEOUT, http.get_tui_settings()),
    );
    match ds_res {
        Ok(Ok(settings)) => snapshot.desktop_settings = settings,
        Ok(Err(ClientError::ConfigurationUnavailable(_))) => {
            snapshot.desktop_settings_corrupt = true;
        }
        _ => {}
    }
    match tui_res {
        Ok(Ok(settings)) => snapshot.tui_settings = settings,
        Ok(Err(ClientError::ConfigurationUnavailable(_))) => {
            snapshot.tui_settings_corrupt = true;
        }
        _ => {}
    }
    snapshot
}

fn spawn_client_workers(
    rt_handle: &tokio::runtime::Handle,
    endpoint: VerifiedServerEndpoint,
    wakeup_rx: watch::Receiver<u64>,
    options: ClientRuntimeOptions,
    startup_snapshot: ClientSnapshot,
) -> Result<ClientHandle, ClientError> {
    let app_identity = ProcessIdentity::current().map_err(ClientError::BootstrapFailed)?;
    let initial_snapshot = Arc::new(ClientSnapshot {
        revision: 1,
        connected: false,
        reconnecting: false,
        channel_mode: ChannelModeDto::AppActive,
        version: endpoint.version.clone(),
        ..startup_snapshot
    });
    let (revision_tx, revision_rx) = watch::channel(1u64);
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let stop = CancellationToken::new();

    let core = Arc::new(SharedClientCore {
        kit_root: endpoint.kit_root.clone(),
        app_identity,
        rt_handle: rt_handle.clone(),
        http: endpoint.http.clone(),
        next_op_revision: AtomicU64::new(1),
        op_watermarks: Mutex::new(OpWatermarks::default()),
        snapshot: Mutex::new(initial_snapshot),
        workspace: Mutex::new(WorkspaceState::default()),
        outbox: Mutex::new(SessionOutbox::default()),
        send_tails: Mutex::new(BTreeMap::new()),
        pending_thinking: Mutex::new(BTreeMap::new()),
        presenter_cache: Mutex::new(ToolPresenterCache::default()),
        revision_tx: revision_tx.clone(),
        revision_rx,
        wakeup_rx,
        cmd_tx,
        stop: stop.clone(),
    });

    let (keepalive_tx, keepalive_rx) = mpsc::unbounded_channel();
    rt_handle.spawn(run_keepalive_sse_loop(
        endpoint.http.clone(),
        keepalive_tx,
        stop.clone(),
    ));

    let reducer_core = Arc::clone(&core);
    rt_handle.spawn(async move {
        run_state_reducer_loop(reducer_core, revision_tx, keepalive_rx, cmd_rx, options).await;
    });

    Ok(ClientHandle { core })
}

#[derive(Default)]
struct DirtyRefreshFlags {
    sessions_and_state: bool,
    models: bool,
    auth: bool,
    account: bool,
    desktop_settings: bool,
    tui_settings: bool,
    update_status: bool,
    voice: bool,
    auto_naming: bool,
}

impl DirtyRefreshFlags {
    fn any(&self) -> bool {
        self.sessions_and_state
            || self.models
            || self.auth
            || self.account
            || self.desktop_settings
            || self.tui_settings
            || self.update_status
            || self.voice
            || self.auto_naming
    }

    fn mark_all(&mut self) {
        self.sessions_and_state = true;
        self.models = true;
        self.auth = true;
        self.account = true;
        self.desktop_settings = true;
        self.tui_settings = true;
        self.update_status = true;
        self.voice = true;
        self.auto_naming = true;
    }

    fn mark_config_reconcile(&mut self) {
        self.models = true;
        self.auth = true;
        self.desktop_settings = true;
        self.tui_settings = true;
    }
}

type SessionLoadReply = oneshot::Sender<Result<Option<Arc<SessionViewSnapshot>>, ClientError>>;
type GlobalsRefreshReply = (
    oneshot::Sender<Result<OpReceipt<()>, ClientError>>,
    Option<ClientError>,
);

struct GlobalsFetchedPayload {
    op_revision: u64,
    from_explicit_command: bool,
    state_val: Option<Value>,
    models: Option<ModelsSnapshot>,
    auth: Option<Vec<ProviderStatusDto>>,
    account: Option<AccountStatusDto>,
    desktop_settings: Option<Result<DesktopSettingsDto, ClientError>>,
    tui_settings: Option<Result<TuiSettingsDto, ClientError>>,
    update_state: Option<UpdateStateDto>,
    reply: Option<GlobalsRefreshReply>,
}

enum InternalAsyncCompletion {
    GlobalsFetched(Box<GlobalsFetchedPayload>),
    AccountFetched {
        op_revision: u64,
        from_explicit_command: bool,
        account: Option<AccountStatusDto>,
    },
    SessionSnapshotLoaded {
        session_id: String,
        generation: u64,
        result: Result<Value, ClientError>,
    },
    RetrySessionSnapshot {
        session_id: String,
        generation: u64,
    },
    PumpBackgroundPreload,
    SessionUsageFetched {
        session_id: String,
        seq: u64,
        generation: u64,
        result: Result<Value, ClientError>,
    },
    ReconciledUncertain {
        result: Result<ReconcileReport, ClientError>,
        reply: Option<oneshot::Sender<Result<ReconcileReport, ClientError>>>,
    },
}

fn update_monotonic_session_cursor(
    map: &mut BTreeMap<String, SessionCursor>,
    session_id: &str,
    cursor: &SessionCursor,
) {
    match map.get_mut(session_id) {
        Some((cur_ep, cur_seq)) if cur_ep == &cursor.0 => {
            if cursor.1 > *cur_seq {
                *cur_seq = cursor.1;
            }
        }
        _ => {
            map.insert(session_id.to_owned(), cursor.clone());
        }
    }
}

fn build_subscription_last_event_ids(
    desired_subs: &[String],
    confirmed_subs: &BTreeSet<String>,
    session_cursors: &BTreeMap<String, SessionCursor>,
) -> serde_json::Map<String, Value> {
    let mut out = serde_json::Map::new();
    for sid in desired_subs {
        if !confirmed_subs.contains(sid)
            && let Some(cur) = session_cursors.get(sid)
        {
            out.insert(sid.clone(), Value::String(format_single_cursor(cur)));
        }
    }
    out
}

fn parse_subscribed_set(resp: &Value, fallback: &[String]) -> BTreeSet<String> {
    resp.get("subscribedSessions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_else(|| fallback.iter().cloned().collect())
}

async fn run_state_reducer_loop(
    core: Arc<SharedClientCore>,
    revision_tx: watch::Sender<u64>,
    mut keepalive_rx: mpsc::UnboundedReceiver<KeepaliveSignal>,
    mut cmd_rx: mpsc::UnboundedReceiver<WorkerCommand>,
    options: ClientRuntimeOptions,
) {
    let mut client_id = Uuid::new_v4().to_string();
    let (mux_tx, mut mux_rx) = bounded_multiplex_channel(options.max_multiplex_queue_bytes);
    let (done_tx, mut done_rx) = mpsc::unbounded_channel::<InternalAsyncCompletion>();

    let mut session_store = SessionStore::with_limits(
        options.max_cached_sessions,
        options.max_cached_bytes,
        options.max_loading_buffer_bytes,
    );
    let mut session_cursors: BTreeMap<String, SessionCursor> = BTreeMap::new();
    let mut confirmed_subs: BTreeSet<String> = BTreeSet::new();
    let mut pending_session_waiters: BTreeMap<String, Vec<SessionLoadReply>> = BTreeMap::new();
    let mut desired_subs: Vec<String> = Vec::new();
    let mut sub_debounce_pending = false;
    let mut dirty = DirtyRefreshFlags::default();
    dirty.mark_all();
    let mut initial_globals_dispatched = false;
    let mut state_sync_required_since = None;
    let mut refresh_in_flight = false;
    let mut account_refresh_in_flight = false;
    let mut account_dirty = false;
    let mut preload_queue: VecDeque<String> = VecDeque::new();
    let mut preload_in_flight: Option<(String, u64)> = None;
    let mut preload_pace_scheduled = false;
    let mut tui_patch_tail: Option<watch::Receiver<()>> = None;
    let mut desktop_patch_tail: Option<watch::Receiver<()>> = None;

    let mut mux_cancel: Option<CancellationToken> = None;
    let mut active_mux_generation = 0u64;
    let mut usage_fetches = UsageFetches::default();
    let mut pending_usage_sessions: BTreeSet<String> = BTreeSet::new();

    let publish = |core: &Arc<SharedClientCore>,
                   revision_tx: &watch::Sender<u64>,
                   mutator: &mut dyn FnMut(&mut ClientSnapshot)|
     -> u64 {
        let next_rev = {
            let mut guard = core.snapshot.lock().expect("snapshot lock");
            let mut next = (**guard).clone();
            mutator(&mut next);
            next.revision = next.revision.wrapping_add(1);
            let rev = next.revision;
            *guard = Arc::new(next);
            rev
        };
        notify_revision(revision_tx, next_rev);
        next_rev
    };

    let mut observed_mode = None;
    let mut web_return_reload: Option<(String, u64)> = None;

    const STREAM_PUBLISH_COALESCE_MS: u64 = 16;
    const CONFIG_RECONCILE_INTERVAL_SECS: u64 = 5;
    let sub_sleep = tokio::time::sleep(Duration::from_secs(3600));
    tokio::pin!(sub_sleep);
    let refresh_sleep = tokio::time::sleep(Duration::from_millis(1));
    tokio::pin!(refresh_sleep);
    let mut refresh_timer_armed = true;
    let config_reconcile_sleep =
        tokio::time::sleep(Duration::from_secs(CONFIG_RECONCILE_INTERVAL_SECS));
    tokio::pin!(config_reconcile_sleep);
    let usage_refresh_sleep = tokio::time::sleep(Duration::from_secs(3600));
    tokio::pin!(usage_refresh_sleep);
    let mut usage_timer_armed = false;
    let stream_publish_sleep = tokio::time::sleep(Duration::from_secs(3600));
    tokio::pin!(stream_publish_sleep);
    let mut stream_publish_dirty = false;
    let mut last_stream_publish = tokio::time::Instant::now()
        .checked_sub(Duration::from_millis(STREAM_PUBLISH_COALESCE_MS))
        .unwrap_or_else(tokio::time::Instant::now);

    loop {
        let mode = core.snapshot.lock().expect("snapshot lock").channel_mode;
        if observed_mode != Some(mode) {
            // SSE, explicit open/close, and state reconciliation all update the same mode.
            if let Some(tok) = mux_cancel.take() {
                tok.cancel();
            }
            active_mux_generation = active_mux_generation.wrapping_add(1);
            confirmed_subs.clear();
            web_return_reload = None;

            if observed_mode.is_some() {
                // Ignore state requests started before this mode change.
                let since = core.alloc_op_revision();
                core.op_watermarks
                    .lock()
                    .expect("op_watermarks lock")
                    .state_op_rev = since;
                state_sync_required_since = Some(since);
                dirty.sessions_and_state = true;
                if mode == ChannelModeDto::AppActive {
                    dirty.auth = true;
                    dirty.models = true;
                    let active = core
                        .workspace
                        .lock()
                        .expect("workspace lock")
                        .active_session_id()
                        .map(str::to_owned);
                    for sid in session_store.tracked_session_ids() {
                        if Some(sid.as_str()) != active.as_deref() {
                            session_store.remove(&sid);
                            for waiter in pending_session_waiters.remove(&sid).unwrap_or_default() {
                                let _ = waiter.send(Ok(None));
                            }
                        }
                    }
                    session_cursors.clear();
                    preload_queue.clear();
                    preload_in_flight = None;
                    pending_usage_sessions.clear();
                    usage_fetches.cancel_all();
                    web_return_reload = active.map(|sid| {
                        let generation = session_store.reset_to_loading(&sid);
                        (sid, generation)
                    });
                    publish(&core, &revision_tx, &mut |snap| {
                        snap.loaded_sessions = Arc::new(session_store.export_ready_map());
                    });

                    // The server retains disconnected slots. Start with fresh subscriptions
                    // and load the active snapshot only after its subscription is installed.
                    client_id = Uuid::new_v4().to_string();
                    desired_subs = compute_desired_subscriptions(&core);
                    sub_debounce_pending = true;
                    sub_sleep.as_mut().reset(tokio::time::Instant::now());
                }
                if !refresh_timer_armed {
                    refresh_sleep
                        .as_mut()
                        .reset(tokio::time::Instant::now() + Duration::from_millis(10));
                    refresh_timer_armed = true;
                }
            }

            if mode == ChannelModeDto::AppActive {
                let tok = core.stop.child_token();
                mux_cancel = Some(tok.clone());
                tokio::spawn(run_multiplex_sse_loop(
                    core.http.clone(),
                    client_id.clone(),
                    active_mux_generation,
                    None,
                    mux_tx.clone(),
                    tok,
                ));
            }
            observed_mode = Some(mode);
        }

        tokio::select! {
            biased;
            _ = core.stop.cancelled() => {
                if let Some(tok) = mux_cancel.take() {
                    tok.cancel();
                }
                break;
            }
            Some(sig) = keepalive_rx.recv() => {
                match sig {
                    KeepaliveSignal::Connected => {
                        let was_reconnecting = core.snapshot.lock().expect("snapshot lock").reconnecting;
                        publish(&core, &revision_tx, &mut |snap| {
                            snap.connected = true;
                            snap.reconnecting = false;
                        });
                        // A snapshot requested before the SSE subscription cannot cover this gap.
                        state_sync_required_since = Some(core.alloc_op_revision());
                        dirty.sessions_and_state = true;
                        if was_reconnecting || !initial_globals_dispatched {
                            dirty.mark_all();
                        }
                        if !refresh_timer_armed {
                            refresh_sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(5));
                            refresh_timer_armed = true;
                        }
                        if was_reconnecting {
                            let c_clone = Arc::clone(&core);
                            let done_tx_clone = done_tx.clone();
                            tokio::spawn(async move {
                                let result = reconcile_uncertain_items(&c_clone).await;
                                let _ = done_tx_clone.send(InternalAsyncCompletion::ReconciledUncertain {
                                    result,
                                    reply: None,
                                });
                            });
                            if let Some(active_sid) = core
                                .workspace
                                .lock()
                                .expect("workspace lock")
                                .active_session_id()
                                .map(str::to_owned)
                                && session_store.has_ready(&active_sid)
                            {
                                usage_fetches.start(&core, &done_tx, &session_store, active_sid);
                            }
                        }
                    }
                    KeepaliveSignal::Disconnected => {
                        publish(&core, &revision_tx, &mut |snap| {
                            snap.connected = false;
                            snap.reconnecting = true;
                        });
                    }
                    KeepaliveSignal::Reset => {
                        dirty.mark_all();
                        if !refresh_timer_armed {
                            refresh_sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(STATE_REFRESH_COALESCE_MS));
                            refresh_timer_armed = true;
                        }
                        if let Some(active_sid) = core
                            .workspace
                            .lock()
                            .expect("workspace lock")
                            .active_session_id()
                            .map(str::to_owned)
                            && session_store.has_ready(&active_sid)
                        {
                            usage_fetches.start(&core, &done_tx, &session_store, active_sid);
                        }
                    }
                    KeepaliveSignal::StateEvent { payload } => {
                        if let Some(usage_sid) = handle_global_state_payload(
                            &core,
                            &revision_tx,
                            &payload,
                            &mut dirty,
                        ) && session_store.has_ready(&usage_sid)
                        {
                            pending_usage_sessions.insert(usage_sid);
                            if !usage_timer_armed {
                                usage_refresh_sleep.as_mut().reset(
                                    tokio::time::Instant::now()
                                        + Duration::from_millis(USAGE_REFRESH_COALESCE_MS),
                                );
                                usage_timer_armed = true;
                            }
                        }
                        if dirty.any() && !refresh_timer_armed {
                            refresh_sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(STATE_REFRESH_COALESCE_MS));
                            refresh_timer_armed = true;
                        }
                    }
                }
            }
            Some(first_envelope) = mux_rx.recv() => {
                let mut batch = Vec::with_capacity(8);
                batch.push(first_envelope);
                for _ in 0..64 {
                    let Some(next) = mux_rx.try_recv() else {
                        break;
                    };
                    batch.push(next);
                }

                let mut session_dirty = false;
                let mut needs_immediate_publish = false;
                let mut reload_sessions = BTreeSet::new();
                let mut immediate_usage_sessions = BTreeSet::new();
                let mut coalesce_usage_sessions = BTreeSet::new();
                for envelope in batch {
                    if envelope.mux_generation != active_mux_generation {
                        continue;
                    }
                    for (source, cur) in &envelope.vector_cursors {
                        if source != "global" {
                            update_monotonic_session_cursor(&mut session_cursors, source, cur);
                        }
                    }
                    match envelope.signal {
                        MultiplexSignal::StreamReady { subscribed_sessions } => {
                            confirmed_subs = subscribed_sessions.into_iter().collect();
                            if let Some(active_sid) = core
                                .workspace
                                .lock()
                                .expect("workspace lock")
                                .active_session_id()
                                .map(str::to_owned)
                                && session_store.has_ready(&active_sid)
                            {
                                immediate_usage_sessions.insert(active_sid);
                            }
                            let current_desired = compute_desired_subscriptions(&core);
                            if confirmed_subs.len() != current_desired.len()
                                || current_desired.iter().any(|id| !confirmed_subs.contains(id))
                            {
                                desired_subs = current_desired;
                                sub_debounce_pending = true;
                                sub_sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(5));
                            }
                        }
                        // The independent app stream is the sole source of global state.
                        MultiplexSignal::StateEvent => {}
                        MultiplexSignal::SessionEvent {
                            session_cursor,
                            session_id,
                            event,
                            approx_bytes,
                        } => {
                            if let Some(ref cur) = session_cursor {
                                update_monotonic_session_cursor(&mut session_cursors, &session_id, cur);
                            }
                            let ev_type = event.get("type").and_then(Value::as_str);
                            let committed_message = match ev_type {
                                Some("message_end") => event.get("message"),
                                Some("entry_appended") => event.get("entry").and_then(|e| e.get("message")),
                                _ => None,
                            };
                            if let Some(cmid) = committed_message
                                .and_then(|m| m.get("clientMessageId"))
                                .and_then(Value::as_str)
                                && delivery::accept(&core,&session_id,cmid,true)
                            {
                                session_dirty = true;
                                needs_immediate_publish = true;
                            }
                            let is_high_freq_delta = matches!(
                                ev_type,
                                Some("message_update" | "tool_execution_update")
                            );
                            let is_assistant_reply_finished = (ev_type == Some("message_end")
                                && event
                                    .get("message")
                                    .and_then(|m| m.get("role"))
                                    .and_then(Value::as_str)
                                    == Some("assistant"))
                                || matches!(ev_type, Some("turn_end" | "agent_end"));
                            let needs_snapshot_reload = committed_message
                                .and_then(|msg| msg.get("contentPending"))
                                .and_then(Value::as_bool) == Some(true) || matches!(
                                ev_type,
                                Some("session_tree" | "compaction_end")
                            ) || (ev_type == Some("entry_appended")
                                && matches!(
                                    event
                                        .get("entry")
                                        .and_then(|e| e.get("type"))
                                        .and_then(Value::as_str),
                                    Some("compaction" | "branch_summary")
                                ));
                            let will_retry = event
                                .get("willRetry")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            let starts_live_turn = matches!(
                                ev_type,
                                Some("agent_start" | "turn_start" | "message_start" | "message_update")
                            );
                            let settles_live_turn = ev_type == Some("agent_settled")
                                || (ev_type == Some("agent_end") && !will_retry);
                            let is_context_usage_event = ev_type == Some("context_usage_updated");
                            let prev_leaf = session_store.leaf_id(&session_id);
                            let is_entry_appended_branch_jump = ev_type == Some("entry_appended")
                                && prev_leaf.as_ref().is_some_and(|prev| {
                                    let entry_parent = event
                                        .pointer("/entry/parentId")
                                        .and_then(Value::as_str)
                                        .filter(|s| !s.is_empty());
                                    entry_parent != prev.as_deref()
                                });
                            let applied = session_store.apply_session_event(
                                &session_id,
                                session_cursor,
                                event,
                                approx_bytes,
                            );
                            let after_leaf = session_store.leaf_id(&session_id);
                            let leaf_switched_on_usage =
                                is_context_usage_event && prev_leaf != after_leaf;
                            if applied {
                                if starts_live_turn
                                    && let Some(started_ms) = core
                                        .outbox
                                        .lock()
                                        .expect("outbox lock")
                                        .take_accepted_turn_start(&session_id)
                                {
                                    session_store.seed_active_turn_started_ms(&session_id, started_ms);
                                }
                                session_dirty = true;
                                if !is_high_freq_delta {
                                    needs_immediate_publish = true;
                                }
                            }
                            if settles_live_turn {
                                core.outbox
                                    .lock()
                                    .expect("outbox lock")
                                    .clear_accepted_turn_start(&session_id);
                            }
                            if needs_snapshot_reload
                                && (session_store.has_ready(&session_id)
                                    || session_store.is_loading(&session_id))
                            {
                                reload_sessions.insert(session_id);
                            } else if (is_assistant_reply_finished
                                || leaf_switched_on_usage
                                || is_entry_appended_branch_jump)
                                && (session_store.has_ready(&session_id)
                                    || session_store.is_loading(&session_id))
                            {
                                coalesce_usage_sessions.insert(session_id);
                            }
                        }
                        MultiplexSignal::QueueEvent {
                            session_cursor,
                            session_id,
                            queue,
                            approx_bytes,
                        } => {
                            if let Some(ref cur) = session_cursor {
                                update_monotonic_session_cursor(&mut session_cursors, &session_id, cur);
                            }
                            let paused = queue.get("paused").and_then(Value::as_bool) == Some(true);
                            if paused {
                                core.outbox.lock().expect("outbox lock").clear_accepted_turn_start(&session_id);
                            }
                            if let Some(items) = queue.get("items").and_then(Value::as_array) {
                                for item in items {
                                    if let Some(id) = item.get("id").and_then(Value::as_str) {
                                        delivery::accept(&core, &session_id, id, !paused && delivery::receipt_may_start_turn(item));
                                    }
                                }
                            }
                            if session_store.apply_queue_snapshot(&session_id, session_cursor, queue, approx_bytes) {
                                session_dirty = true;
                                needs_immediate_publish = true;
                            }
                        }
                        MultiplexSignal::ResetGlobal => {
                            dirty.mark_all();
                            if !refresh_timer_armed {
                                refresh_sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(STATE_REFRESH_COALESCE_MS));
                                refresh_timer_armed = true;
                            }
                        }
                        MultiplexSignal::ResetSession { session_id } => {
                            if !session_store.has_ready(&session_id) && !session_store.is_loading(&session_id) {
                                continue;
                            }
                            let generation = session_store.reset_to_loading(&session_id);
                            spawn_session_snapshot_fetch(
                                core.http.clone(),
                                done_tx.clone(),
                                session_id,
                                generation,
                            );
                        }
                        MultiplexSignal::QueueOverflow => {
                            // Bounded multiplex channel hit byte cap: perform targeted reload of tracked subscribed sessions + globals.
                            dirty.mark_all();
                            if !refresh_timer_armed {
                                refresh_sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(5));
                                refresh_timer_armed = true;
                            }
                            let tracked = session_store.tracked_session_ids();
                            for sid in tracked {
                                if desired_subs.contains(&sid) || confirmed_subs.contains(&sid) {
                                    let generation = session_store.reset_to_loading(&sid);
                                    spawn_session_snapshot_fetch(
                                        core.http.clone(),
                                        done_tx.clone(),
                                        sid,
                                        generation,
                                    );
                                }
                            }
                        }
                        MultiplexSignal::Disconnected => {
                            confirmed_subs.clear();
                        }
                    }
                }

                for session_id in reload_sessions {
                    let generation = session_store.reset_to_loading(&session_id);
                    spawn_session_snapshot_fetch(core.http.clone(), done_tx.clone(), session_id, generation);
                }
                for session_id in immediate_usage_sessions {
                    pending_usage_sessions.remove(&session_id);
                    usage_fetches.start(&core, &done_tx, &session_store, session_id);
                }
                if !coalesce_usage_sessions.is_empty() {
                    pending_usage_sessions.extend(coalesce_usage_sessions);
                    if !usage_timer_armed {
                        usage_refresh_sleep.as_mut().reset(
                            tokio::time::Instant::now()
                                + Duration::from_millis(USAGE_REFRESH_COALESCE_MS),
                        );
                        usage_timer_armed = true;
                    }
                }
                if session_dirty {
                    let now = tokio::time::Instant::now();
                    let min_gap = Duration::from_millis(STREAM_PUBLISH_COALESCE_MS);
                    if needs_immediate_publish || now.saturating_duration_since(last_stream_publish) >= min_gap {
                        stream_publish_dirty = false;
                        last_stream_publish = now;
                        let map = Arc::new(session_store.export_ready_map());
                        publish(&core, &revision_tx, &mut |snap| {
                            snap.loaded_sessions = Arc::clone(&map);
                        });
                    } else if !stream_publish_dirty {
                        stream_publish_dirty = true;
                        stream_publish_sleep.as_mut().reset(last_stream_publish + min_gap);
                    }
                }
            }
            Some(done) = done_rx.recv() => {
                match done {
                    InternalAsyncCompletion::GlobalsFetched(fetched) => {
                        let GlobalsFetchedPayload {
                            op_revision,
                            from_explicit_command,
                            state_val,
                            models,
                            auth,
                            account,
                            desktop_settings,
                            tui_settings,
                            update_state,
                            reply,
                        } = *fetched;
                        if !from_explicit_command {
                            refresh_in_flight = false;
                            if dirty.any() && !refresh_timer_armed {
                                refresh_sleep.as_mut().reset(
                                    tokio::time::Instant::now()
                                        + Duration::from_millis(STATE_REFRESH_COALESCE_MS),
                                );
                                refresh_timer_armed = true;
                            }
                        }

                        // Keep validation and publication atomic with refresh_account.
                        let mut wm = core.op_watermarks.lock().expect("op_watermarks lock");
                        let (
                            apply_state,
                            apply_auth,
                            apply_account,
                            apply_update,
                            apply_models,
                            apply_ds,
                        ) = {
                            let a_state = if state_val.is_some() && op_revision >= wm.state_op_rev {
                                wm.state_op_rev = op_revision;
                                if state_sync_required_since.is_some_and(|since| op_revision >= since)
                                    && state_val.as_ref().is_some_and(|value| value.get("sessions").is_some() && value.get("channelMode").is_some())
                                {
                                    state_sync_required_since = None;
                                }
                                true
                            } else {
                                false
                            };
                            let a_auth = if auth.is_some() && op_revision >= wm.auth_op_rev {
                                wm.auth_op_rev = op_revision;
                                true
                            } else {
                                false
                            };
                            let a_account =
                                if account.is_some() && op_revision >= wm.account_op_rev {
                                    wm.account_op_rev = op_revision;
                                    true
                                } else {
                                    false
                                };
                            let a_update =
                                if update_state.is_some() && op_revision >= wm.update_op_rev {
                                    wm.update_op_rev = op_revision;
                                    true
                                } else {
                                    false
                                };
                            let am = if models.is_some() && op_revision >= wm.models_op_rev {
                                wm.models_op_rev = op_revision;
                                true
                            } else {
                                false
                            };
                            let ads = matches!(desktop_settings, Some(Ok(_) | Err(ClientError::ConfigurationUnavailable(_))))
                                && wm.accept_desktop_settings_read(op_revision);
                            (a_state, a_auth, a_account, a_update, am, ads)
                        };

                        let applied_any = apply_state
                            || apply_auth
                            || apply_account
                            || apply_update
                            || apply_models
                            || apply_ds
                            || matches!(tui_settings, Some(Ok(_) | Err(ClientError::ConfigurationUnavailable(_))));
                        let snap_rev = if applied_any {
                            let mut guard = core.snapshot.lock().expect("snapshot lock");
                            let mut next = (**guard).clone();
                            let mut changed = from_explicit_command;
                            if apply_state && let Some(ref st) = state_val {
                                if let Some(v) = st.get("version").and_then(Value::as_str)
                                    && next.version != v
                                {
                                    next.version = v.to_owned();
                                    changed = true;
                                }
                                if let Some(elev) = st.get("elevated").and_then(Value::as_bool)
                                    && next.elevated != Some(elev)
                                {
                                    next.elevated = Some(elev);
                                    changed = true;
                                }
                                if let Some(cm) = st.get("channelMode").and_then(Value::as_str) {
                                    let next_mode = if cm == "web_active" {
                                        ChannelModeDto::WebActive
                                    } else {
                                        ChannelModeDto::AppActive
                                    };
                                    if next.channel_mode != next_mode {
                                        next.channel_mode = next_mode;
                                        next.channel_mode_revision =
                                            next.channel_mode_revision.wrapping_add(1);
                                        changed = true;
                                    }
                                }
                                if let Some(cmds) = st.get("commands").and_then(Value::as_array) {
                                    let parsed_cmds: Vec<String> = cmds
                                        .iter()
                                        .filter_map(Value::as_str)
                                        .map(str::to_owned)
                                        .collect();
                                    if next.commands.as_ref() != &parsed_cmds {
                                        next.commands = Arc::new(parsed_cmds);
                                        changed = true;
                                    }
                                }
                                if let Some(sess_arr) = st.get("sessions").and_then(Value::as_array)
                                    && let Ok(parsed) = serde_json::from_value::<Vec<SessionSummary>>(Value::Array(sess_arr.clone()))
                                    && next.sessions.as_ref() != &parsed
                                {
                                    next.sessions = Arc::new(parsed);
                                    changed = true;
                                }
                            }
                            if apply_auth && let Some(a) = auth.clone()
                                && next.auth_providers.as_deref() != Some(&a)
                            {
                                next.auth_providers = Some(Arc::new(a));
                                changed = true;
                            }
                            if apply_account && let Some(acc) = account.clone()
                                && next.account.as_deref() != Some(&acc)
                            {
                                next.account = Some(Arc::new(acc));
                                changed = true;
                            }
                            if apply_update
                                && let Some(us) = update_state.clone()
                                && should_apply_update_state(next.update_state.as_deref(), &us)
                                && next.update_state.as_deref() != Some(&us)
                            {
                                next.update_state = Some(Arc::new(us));
                                changed = true;
                            }
                            if apply_models && let Some(m) = models.clone()
                                && next.models.as_deref() != Some(&m)
                            {
                                next.models = Some(Arc::new(m));
                                changed = true;
                            }
                            if apply_ds && let Some(ref ds_res) = desktop_settings {
                                match ds_res {
                                    Ok(ds) => {
                                        if next.desktop_settings != *ds || next.desktop_settings_corrupt {
                                            next.desktop_settings = ds.clone();
                                            next.desktop_settings_corrupt = false;
                                            changed = true;
                                        }
                                    }
                                    Err(ClientError::ConfigurationUnavailable(_)) => {
                                        if !next.desktop_settings_corrupt {
                                            next.desktop_settings_corrupt = true;
                                            changed = true;
                                        }
                                    }
                                    Err(_) => {}
                                }
                            }
                            if let Some(ref result) = tui_settings {
                                let prev_tui = next.tui_settings.clone();
                                let prev_corrupt = next.tui_settings_corrupt;
                                if apply_tui_settings(&mut next, op_revision, result)
                                    && (next.tui_settings != prev_tui
                                        || next.tui_settings_corrupt != prev_corrupt)
                                {
                                    changed = true;
                                }
                            }
                            if changed {
                                next.revision = next.revision.wrapping_add(1);
                                let rev = next.revision;
                                *guard = Arc::new(next);
                                drop(guard);
                                notify_revision(&revision_tx, rev);
                                rev
                            } else {
                                guard.revision
                            }
                        } else {
                            core.snapshot.lock().expect("snapshot lock").revision
                        };

                        drop(wm);
                        if let Some((reply_tx, maybe_err)) = reply {
                            let _ = reply_tx.send(match maybe_err {
                                Some(e) => Err(e),
                                None => Ok(OpReceipt {
                                    op_revision,
                                    snapshot_revision: snap_rev,
                                    applied_to_snapshot: applied_any,
                                    value: (),
                                }),
                            });
                        }

                        let cur_mode = core.snapshot.lock().expect("snapshot lock").channel_mode;
                        let next_subs = compute_desired_subscriptions(&core);
                        if cur_mode == ChannelModeDto::AppActive && next_subs != desired_subs {
                            desired_subs = next_subs;
                            sub_debounce_pending = true;
                            sub_sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(SUBSCRIPTION_DEBOUNCE_MS));
                        }
                        // Serially warm up to 10 recent sessions in the background with gentle
                        // pacing so opening any recent session is instant without contending with
                        // startup or explicit user session switches.
                        if cur_mode == ChannelModeDto::AppActive {
                            let recent_ids: Vec<String> = {
                                let guard = core.snapshot.lock().expect("snapshot lock");
                                guard
                                    .sessions
                                    .iter()
                                    .take(MAX_BACKGROUND_PRELOAD_SESSIONS)
                                    .map(|s| s.id.clone())
                                    .collect()
                            };
                            for sid in recent_ids {
                                if !session_store.has_ready(&sid)
                                    && !session_store.is_loading(&sid)
                                    && !preload_queue.iter().any(|queued| queued == &sid)
                                {
                                    preload_queue.push_back(sid);
                                }
                            }
                            if !preload_pace_scheduled {
                                pump_background_preload(
                                    &core,
                                    &done_tx,
                                    &mut session_store,
                                    &pending_session_waiters,
                                    &mut preload_queue,
                                    &mut preload_in_flight,
                                );
                            }
                        } else {
                            preload_queue.clear();
                        }
                        if dirty.any() && !refresh_timer_armed {
                            refresh_sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(STATE_REFRESH_COALESCE_MS));
                            refresh_timer_armed = true;
                        }
                    }
                    InternalAsyncCompletion::AccountFetched {
                        op_revision,
                        from_explicit_command,
                        account,
                    } => {
                        if !from_explicit_command {
                            account_refresh_in_flight = false;
                            if account_dirty {
                                account_dirty = false;
                                account_refresh_in_flight = true;
                                let next_rev = core.alloc_op_revision();
                                let http = core.http.clone();
                                let done_tx_clone = done_tx.clone();
                                tokio::spawn(async move {
                                    let account = http.get_account(false).await.ok();
                                    let _ = done_tx_clone.send(InternalAsyncCompletion::AccountFetched {
                                        op_revision: next_rev,
                                        from_explicit_command: false,
                                        account,
                                    });
                                });
                            }
                        }
                        if let Some(acc) = account {
                            let mut wm = core.op_watermarks.lock().expect("op_watermarks lock");
                            if op_revision >= wm.account_op_rev {
                                wm.account_op_rev = op_revision;
                                let acc_arc = Arc::new(acc);
                                publish(&core, &revision_tx, &mut |snap| {
                                    snap.account = Some(Arc::clone(&acc_arc));
                                });
                            }
                        }
                    }
                    InternalAsyncCompletion::SessionSnapshotLoaded {
                        session_id,
                        generation,
                        result,
                    } => {
                        if preload_in_flight
                            .as_ref()
                            .is_some_and(|(sid, pre_gen)| sid == &session_id && *pre_gen == generation)
                        {
                            preload_in_flight = None;
                        }
                        let result = result.and_then(|payload| {
                            match session_store.finish_loading_snapshot(&session_id, generation, payload) {
                                FinishLoadingOutcome::InvalidPayload => Err(ClientError::Server {
                                    status: 200,
                                    code: "invalid_response".into(),
                                    message: "后台返回的会话快照不匹配。".into(),
                                }),
                                outcome => Ok(outcome),
                            }
                        });
                        match result {
                            Ok(FinishLoadingOutcome::StaleGeneration)
                            | Err(_) if session_store.loading_generation(&session_id) != Some(generation) => {
                                // Waiters remain registered for the replacement generation.
                            }
                            Ok(FinishLoadingOutcome::BufferOverflowNeedsReload) => {
                                let next_gen = session_store.reset_to_loading(&session_id);
                                spawn_session_snapshot_fetch(core.http.clone(), done_tx.clone(), session_id, next_gen);
                            }
                            Ok(FinishLoadingOutcome::Installed(loaded)) => {
                                let waiters = pending_session_waiters.remove(&session_id).unwrap_or_default();
                                if let Some(ref cur) = loaded.event_cursor {
                                    update_monotonic_session_cursor(&mut session_cursors, &session_id, cur);
                                }
                                if loaded.running
                                    && let Some(started_ms) = core
                                        .outbox
                                        .lock()
                                        .expect("outbox lock")
                                        .take_accepted_turn_start(&session_id)
                                {
                                    session_store.seed_active_turn_started_ms(&session_id, started_ms);
                                }
                                let paused = loaded.queue.as_ref().and_then(|queue| queue.get("paused")).and_then(Value::as_bool) == Some(true);
                                for id in loaded.server_inbox_ids() {
                                    let may_start = !loaded.running && !paused && loaded.queue
                                        .as_ref().and_then(|queue| queue.get("items")).and_then(Value::as_array)
                                        .and_then(|items| items.iter().find(|item| item.get("id").and_then(Value::as_str) == Some(id.as_str())))
                                        .is_some_and(delivery::receipt_may_start_turn);
                                    delivery::accept(&core, &session_id, &id, may_start);
                                }
                                let pinned = collect_pinned_sessions(&core);
                                session_store.evict_lru(&pinned);
                                let map = Arc::new(session_store.export_ready_map());
                                publish(&core, &revision_tx, &mut |snap| {
                                    snap.loaded_sessions = Arc::clone(&map);
                                });
                                let active = core.workspace.lock().expect("workspace lock").active_session_id() == Some(session_id.as_str());
                                if active {
                                    pending_usage_sessions.remove(&session_id);
                                    usage_fetches.start(&core, &done_tx, &session_store, session_id);
                                }
                                for waiter in waiters {
                                    let _ = waiter.send(Ok(Some(loaded.clone())));
                                }
                            }
                            Err(err) => {
                                for waiter in pending_session_waiters.remove(&session_id).unwrap_or_default() {
                                    let _ = waiter.send(Err(err.clone()));
                                }
                                if session_store.has_reload_fallback(&session_id)
                                    && !matches!(err, ClientError::NotFound { .. })
                                {
                                    let done_tx = done_tx.clone();
                                    let stop = core.stop.clone();
                                    tokio::spawn(async move {
                                        tokio::select! {
                                            () = stop.cancelled() => {}
                                            () = tokio::time::sleep(Duration::from_secs(1)) => {
                                                let _ = done_tx.send(InternalAsyncCompletion::RetrySessionSnapshot { session_id, generation });
                                            }
                                        }
                                    });
                                } else {
                                    session_store.cancel_loading_if_generation(&session_id, generation);
                                }
                            }
                            Ok(FinishLoadingOutcome::StaleGeneration | FinishLoadingOutcome::InvalidPayload) => {
                                unreachable!("completion was classified above");
                            }
                        }
                        if core.snapshot.lock().expect("snapshot lock").channel_mode
                            == ChannelModeDto::AppActive
                            && !preload_queue.is_empty()
                            && preload_in_flight.is_none()
                            && !preload_pace_scheduled
                        {
                            preload_pace_scheduled = true;
                            let done_tx_pace = done_tx.clone();
                            let stop_pace = core.stop.clone();
                            tokio::spawn(async move {
                                tokio::select! {
                                    () = stop_pace.cancelled() => {}
                                    () = tokio::time::sleep(Duration::from_millis(BACKGROUND_PRELOAD_PACE_MS)) => {
                                        let _ = done_tx_pace.send(InternalAsyncCompletion::PumpBackgroundPreload);
                                    }
                                }
                            });
                        }
                    }
                    InternalAsyncCompletion::PumpBackgroundPreload => {
                        preload_pace_scheduled = false;
                        if core.snapshot.lock().expect("snapshot lock").channel_mode
                            == ChannelModeDto::AppActive
                        {
                            pump_background_preload(
                                &core,
                                &done_tx,
                                &mut session_store,
                                &pending_session_waiters,
                                &mut preload_queue,
                                &mut preload_in_flight,
                            );
                        }
                    }
                    InternalAsyncCompletion::RetrySessionSnapshot { session_id, generation } => {
                        if session_store.loading_generation(&session_id) != Some(generation) {
                            continue;
                        }
                        if compute_desired_subscriptions(&core).contains(&session_id) {
                            spawn_session_snapshot_fetch(core.http.clone(), done_tx.clone(), session_id, generation);
                        } else {
                            session_store.cancel_loading_if_generation(&session_id, generation);
                            if let Some(waiters) = pending_session_waiters.remove(&session_id) {
                                let existing = session_store.export_ready_map().get(&session_id).cloned();
                                for waiter in waiters {
                                    let _ = waiter.send(Ok(existing.clone()));
                                }
                            }
                        }
                    }
                    InternalAsyncCompletion::SessionUsageFetched {
                        session_id,
                        seq,
                        generation,
                        result,
                    } => {
                        if !usage_fetches.finish(&session_id, seq) {
                            continue;
                        }
                        if let Ok(payload) = result
                            && payload["sessionId"].as_str() == Some(session_id.as_str())
                            && let (Some(context), Some(usage)) = (payload.get("contextUsage"), payload.get("usage"))
                        {
                            let mut merged_usage = (!usage.is_null()).then(|| usage.clone());
                            if let Some(totals) = payload.get("sessionTotals").filter(|v| !v.is_null())
                                && let Some(obj) = merged_usage
                                    .get_or_insert_with(|| json!({}))
                                    .as_object_mut()
                            {
                                obj.insert("sessionTotals".to_owned(), totals.clone());
                            }
                            let incoming_leaf = match payload.get("leafId") {
                                None => None,
                                Some(Value::Null) => Some(None),
                                Some(Value::String(s)) => Some((!s.is_empty()).then_some(s.as_str())),
                                Some(_) => None,
                            };
                            if session_store.apply_session_usage_with_revision(
                                &session_id,
                                generation,
                                payload.get("revision").and_then(Value::as_u64).unwrap_or(0),
                                incoming_leaf,
                                (!context.is_null()).then(|| context.clone()),
                                merged_usage,
                            ) {
                                let map = Arc::new(session_store.export_ready_map());
                                publish(&core, &revision_tx, &mut |snap| {
                                    snap.loaded_sessions = Arc::clone(&map);
                                });
                            }
                        }
                    }
                    InternalAsyncCompletion::ReconciledUncertain { result, reply } => {
                        if let Ok(ref report) = result
                            && report.resolved_count > 0
                        {
                            if report.recovered_home_session_id.is_some() {
                                dirty.sessions_and_state = true;
                                if !refresh_timer_armed {
                                    refresh_sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(5));
                                    refresh_timer_armed = true;
                                }
                            }
                            bump_revision(&core, &revision_tx);
                        }
                        if let Some(tx) = reply {
                            let _ = tx.send(result);
                        }
                    }
                }
            }
            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    WorkerCommand::ActivateSession { session_id, reply } => {
                        let Some(sid) = session_id else {
                            desired_subs = compute_desired_subscriptions(&core);
                            sub_debounce_pending = true;
                            sub_sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(SUBSCRIPTION_DEBOUNCE_MS));
                            let _ = reply.send(Ok(None));
                            continue;
                        };

                        if session_store.has_ready(&sid) {
                            let is_app_active = core.snapshot.lock().expect("snapshot lock").channel_mode == ChannelModeDto::AppActive;
                            let already_subscribed = confirmed_subs.contains(&sid);
                            let has_known_cursor = session_cursors.contains_key(&sid)
                                || session_store.ready_cursor(&sid).is_some();

                            if !is_app_active || already_subscribed || has_known_cursor {
                                session_store.touch(&sid);
                                let existing = session_store.export_ready_map().get(&sid).cloned();
                                desired_subs = compute_desired_subscriptions(&core);
                                if is_app_active && !already_subscribed {
                                    let last_ids = build_subscription_last_event_ids(
                                        &desired_subs,
                                        &confirmed_subs,
                                        &session_cursors,
                                    );
                                    sub_debounce_pending = false;
                                    if let Ok(subscribed) = core
                                        .http
                                        .put_multiplex_subscriptions(&client_id, &desired_subs, Some(&last_ids))
                                        .await
                                    {
                                        confirmed_subs = parse_subscribed_set(&subscribed, &desired_subs);
                                    } else {
                                        sub_debounce_pending = true;
                                        sub_sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(SUBSCRIPTION_DEBOUNCE_MS));
                                    }
                                } else {
                                    sub_debounce_pending = true;
                                    sub_sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(SUBSCRIPTION_DEBOUNCE_MS));
                                }
                                usage_fetches.start(&core, &done_tx, &session_store, sid);
                                let _ = reply.send(Ok(existing));
                                continue;
                            }
                            // Ready snapshot lacked an eventCursor while unsubscribed: refresh cleanly.
                            session_store.remove(&sid);
                        }

                        let is_app_active = core.snapshot.lock().expect("snapshot lock").channel_mode == ChannelModeDto::AppActive;
                        let already_loading = session_store.is_loading(&sid);
                        if already_loading && (!is_app_active || confirmed_subs.contains(&sid)) {
                            pending_session_waiters.entry(sid).or_default().push(reply);
                            continue;
                        }

                        // Zero-gap initial subscription:
                        // 1. Mark session as `Loading(generation)` to buffer incoming SSE frames
                        // 2. Submit `PUT /subscriptions` FIRST (in AppActive)
                        // 3. Fetch `GET /api/sessions/<sid>` and merge buffered frames past `eventCursor`
                        let generation = session_store.begin_loading_if_absent(&sid);
                        desired_subs = compute_desired_subscriptions(&core);
                        sub_debounce_pending = false;
                        if is_app_active {
                            let last_ids = build_subscription_last_event_ids(
                                &desired_subs,
                                &confirmed_subs,
                                &session_cursors,
                            );
                            match core
                                .http
                                .put_multiplex_subscriptions(&client_id, &desired_subs, Some(&last_ids))
                                .await
                            {
                                Ok(subscribed) => {
                                    confirmed_subs = parse_subscribed_set(&subscribed, &desired_subs);
                                }
                                Err(error) => {
                                    if let Some(generation) = generation {
                                        session_store.cancel_loading_if_generation(&sid, generation);
                                    }
                                    sub_debounce_pending = true;
                                    sub_sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(SUBSCRIPTION_DEBOUNCE_MS));
                                    let _ = reply.send(Err(error));
                                    continue;
                                }
                            }
                        }
                        // A speculative GET may have captured its snapshot before the subscription
                        // existed. Supersede it after subscribing so no intervening frame is lost.
                        preload_queue.retain(|queued| queued != &sid);
                        if preload_in_flight
                            .as_ref()
                            .is_some_and(|(pre_sid, _)| pre_sid == &sid)
                        {
                            preload_in_flight = None;
                        }
                        let generation = generation.unwrap_or_else(|| session_store.reset_to_loading(&sid));
                        pending_session_waiters.entry(sid.clone()).or_default().push(reply);
                        spawn_session_snapshot_fetch(
                            core.http.clone(),
                            done_tx.clone(),
                            sid,
                            generation,
                        );
                    }
                    WorkerCommand::ReloadSession { session_id, reply } => {
                        let generation = session_store.reset_to_loading(&session_id);
                        pending_session_waiters.entry(session_id.clone()).or_default().push(reply);
                        spawn_session_snapshot_fetch(
                            core.http.clone(),
                            done_tx.clone(),
                            session_id,
                            generation,
                        );
                    }
                    WorkerCommand::RefreshSessionUsage { session_id } => {
                        pending_usage_sessions.remove(&session_id);
                        usage_fetches.start(&core, &done_tx, &session_store, session_id);
                    }
                    WorkerCommand::UpsertRunbookExecution {
                        session_id,
                        execution,
                    } => {
                        if session_store.upsert_runbook_execution(&session_id, execution) {
                            let map = Arc::new(session_store.export_ready_map());
                            publish(&core, &revision_tx, &mut |snap| {
                                snap.loaded_sessions = Arc::clone(&map);
                            });
                        }
                    }
                    WorkerCommand::RefreshGlobals { op_revision, reply } => {
                        let http = core.http.clone();
                        let done_tx_clone = done_tx.clone();
                        let active_sid = core
                            .workspace
                            .lock()
                            .expect("workspace lock")
                            .active_session_id()
                            .map(str::to_owned);
                        // Decouple remote `/api/account` from local endpoints so slow upstream OA
                        // latency never blocks sessions, models, auth providers, or settings.
                        let acc_http = http.clone();
                        let acc_done_tx = done_tx_clone.clone();
                        tokio::spawn(async move {
                            let account = acc_http.get_account(false).await.ok();
                            let _ = acc_done_tx.send(InternalAsyncCompletion::AccountFetched {
                                op_revision,
                                from_explicit_command: true,
                                account,
                            });
                        });
                        tokio::spawn(async move {
                            let (state_res, models_res, auth_res, ds_res, ts_res, upd_res) = tokio::join!(
                                http.state(),
                                http.get_models(active_sid.as_deref()),
                                http.get_auth_providers(),
                                http.get_desktop_settings(),
                                http.get_tui_settings(),
                                http.get_update_status(),
                            );
                            let first_err = state_res.as_ref().err().cloned();
                            let _ = done_tx_clone.send(InternalAsyncCompletion::GlobalsFetched(
                                Box::new(GlobalsFetchedPayload {
                                    op_revision,
                                    from_explicit_command: true,
                                    state_val: state_res.ok(),
                                    models: models_res.ok(),
                                    auth: auth_res.ok(),
                                    account: None,
                                    desktop_settings: Some(ds_res),
                                    tui_settings: Some(ts_res),
                                    update_state: upd_res.ok(),
                                    reply: Some((reply, first_err)),
                                }),
                            ));
                        });
                    }
                    WorkerCommand::RefreshModels {
                        op_revision,
                        activation_generation,
                        session_id,
                        reply,
                    } => {
                        let http = core.http.clone();
                        let core_clone = Arc::clone(&core);
                        let rev_tx = revision_tx.clone();
                        tokio::spawn(async move {
                            match http.get_models(session_id.as_deref()).await {
                                Ok(models) => {
                                    let arc = Arc::new(models);
                                    let (cur_active_sid, cur_gen) = {
                                        let ws = core_clone
                                            .workspace
                                            .lock()
                                            .expect("workspace lock");
                                        (
                                            ws.active_session_id().map(str::to_owned),
                                            ws.activation_generation(),
                                        )
                                    };
                                    let session_still_valid = match session_id.as_deref() {
                                        Some(req_sid) => {
                                            let switched_to_other = cur_active_sid
                                                .as_deref()
                                                .is_some_and(|active| active != req_sid);
                                            let left_session = cur_gen != activation_generation
                                                && cur_active_sid.as_deref() != Some(req_sid);
                                            !switched_to_other && !left_session
                                        }
                                        None => true,
                                    };
                                    let (applied, snap_rev) = {
                                        let mut wm = core_clone.op_watermarks.lock().expect("op_watermarks lock");
                                        let mut guard = core_clone.snapshot.lock().expect("snapshot lock");
                                        if session_still_valid && op_revision >= wm.models_op_rev {
                                            wm.models_op_rev = op_revision;
                                            let mut next = (**guard).clone();
                                            next.models = Some(Arc::clone(&arc));
                                            next.revision = next.revision.wrapping_add(1);
                                            let r = next.revision;
                                            *guard = Arc::new(next);
                                            (true, r)
                                        } else {
                                            (false, guard.revision)
                                        }
                                    };
                                    if applied {
                                        notify_revision(&rev_tx, snap_rev);
                                    }
                                    let _ = reply.send(Ok(OpReceipt {
                                        op_revision,
                                        snapshot_revision: snap_rev,
                                        applied_to_snapshot: applied,
                                        value: arc,
                                    }));
                                }
                                Err(e) => {
                                    let _ = reply.send(Err(e));
                                }
                            }
                        });
                    }
                    WorkerCommand::QueryDesktopSettings { op_revision, reply } => {
                        let http = core.http.clone();
                        let core_clone = Arc::clone(&core);
                        let rev_tx = revision_tx.clone();
                        tokio::spawn(async move {
                            let res = http.get_desktop_settings().await;
                            match res {
                                Ok(ds) => {
                                    let (applied, snap_rev) = {
                                        let mut wm = core_clone.op_watermarks.lock().expect("op_watermarks lock");
                                        let mut guard = core_clone.snapshot.lock().expect("snapshot lock");
                                        if wm.accept_desktop_settings_read(op_revision) {
                                            let mut next = (**guard).clone();
                                            next.desktop_settings = ds.clone();
                                            next.desktop_settings_corrupt = false;
                                            next.revision = next.revision.wrapping_add(1);
                                            let r = next.revision;
                                            *guard = Arc::new(next);
                                            (true, r)
                                        } else {
                                            (false, guard.revision)
                                        }
                                    };
                                    if applied {
                                        notify_revision(&rev_tx, snap_rev);
                                    }
                                    let _ = reply.send(Ok(OpReceipt {
                                        op_revision,
                                        snapshot_revision: snap_rev,
                                        applied_to_snapshot: applied,
                                        value: ds,
                                    }));
                                }
                                Err(err) => {
                                    if matches!(err, ClientError::ConfigurationUnavailable(_)) {
                                        let (applied, snap_rev) = {
                                            let mut wm = core_clone.op_watermarks.lock().expect("op_watermarks lock");
                                            let mut guard = core_clone.snapshot.lock().expect("snapshot lock");
                                            if wm.accept_desktop_settings_read(op_revision) {
                                                let mut next = (**guard).clone();
                                                next.desktop_settings_corrupt = true;
                                                next.revision = next.revision.wrapping_add(1);
                                                let r = next.revision;
                                                *guard = Arc::new(next);
                                                (true, r)
                                            } else {
                                                (false, guard.revision)
                                            }
                                        };
                                        if applied {
                                            notify_revision(&rev_tx, snap_rev);
                                        }
                                    }
                                    let _ = reply.send(Err(err));
                                }
                            }
                        });
                    }
                    WorkerCommand::QueryTuiSettings { op_revision, reply } => {
                        let core = Arc::clone(&core);
                        tokio::spawn(async move {
                            let result = core.http.get_tui_settings().await;
                            let (applied, snapshot_revision) = core.apply_tui_settings_result(op_revision, &result);
                            let _ = reply.send(result.map(|value| OpReceipt {
                                op_revision, snapshot_revision, applied_to_snapshot: applied, value,
                            }));
                        });
                    }
                    WorkerCommand::SendDraft {
                        activation_generation,
                        target,
                        draft,
                        send_tail,
                        reply,
                    } => {
                        let (tail, previous) = match send_tail {
                            Some((tx, prev)) => (Some(tx), prev),
                            None => (None, None),
                        };
                        let core_clone = Arc::clone(&core);
                        let rev_tx = revision_tx.clone();
                        tokio::spawn(async move {
                            let res = execute_send_draft(&core_clone, &rev_tx, target, &draft, previous, false, activation_generation).await;
                            let _ = reply.send(res);
                            drop(tail);
                        });
                    }
                    WorkerCommand::SendDirect {
                        session_id,
                        draft,
                        send_tail,
                        reply,
                    } => {
                        let (tx, previous) = send_tail;
                        let tail = Some(tx);
                        let core_clone = Arc::clone(&core);
                        let rev_tx = revision_tx.clone();
                        tokio::spawn(async move {
                            let res = execute_send_draft(
                                &core_clone,
                                &rev_tx,
                                DraftKey::Session(session_id),
                                &draft,
                                previous,
                                true,
                                0,
                            )
                            .await;
                            let _ = reply.send(res);
                            drop(tail);
                        });
                    }
                    WorkerCommand::RetryOutbox {
                        activation_generation,
                        session_id,
                        client_message_id,
                        reply,
                    } => {
                        let (tail, previous) = if let Some(ref sid) = session_id {
                            let (tx, prev) = core.enqueue_send_tail(sid);
                            (Some(tx), prev)
                        } else {
                            (None, None)
                        };
                        let core_clone = Arc::clone(&core);
                        let rev_tx = revision_tx.clone();
                        tokio::spawn(async move {
                            let res = execute_retry_outbox(
                                &core_clone,
                                &rev_tx,
                                session_id,
                                &client_message_id,
                                previous,
                                activation_generation,
                            )
                            .await;
                            let _ = reply.send(res);
                            drop(tail);
                        });
                    }
                    WorkerCommand::ReconcileUncertain { reply } => {
                        let core_clone = Arc::clone(&core);
                        let done_tx_clone = done_tx.clone();
                        tokio::spawn(async move {
                            let result = reconcile_uncertain_items(&core_clone).await;
                            let _ = done_tx_clone.send(InternalAsyncCompletion::ReconciledUncertain {
                                result,
                                reply: Some(reply),
                            });
                        });
                    }
                    WorkerCommand::PatchDesktopSettings {
                        op_revision,
                        patch,
                        reply,
                    } => {
                        let core = Arc::clone(&core);
                        let (done, tail) = watch::channel(());
                        let previous = desktop_patch_tail.replace(tail);
                        tokio::spawn(async move {
                            if let Some(mut previous) = previous {
                                let _ = previous.changed().await;
                            }
                            core.op_watermarks.lock().expect("op_watermarks lock").desktop_settings_write_in_flight = true;
                            let result = core.http.patch_desktop_settings(&patch).await;
                            let receipt = {
                                let mut wm = core.op_watermarks.lock().expect("op_watermarks lock");
                                wm.desktop_settings_write_in_flight = false;
                                result.map(|value| {
                                    // Reads issued during the write may still complete after it.
                                    wm.desktop_settings_op_rev = core.alloc_op_revision();
                                    let snapshot_revision = core.publish(|next| {
                                        next.desktop_settings = value.clone();
                                        next.desktop_settings_corrupt = false;
                                    });
                                    OpReceipt { op_revision, snapshot_revision, applied_to_snapshot: true, value }
                                })
                            };
                            let _ = reply.send(receipt);
                            drop(done);
                        });
                    }
                    WorkerCommand::PatchTuiSettings { op_revision, patch, reply } => {
                        let core = Arc::clone(&core);
                        let (done, tail) = watch::channel(());
                        let previous = tui_patch_tail.replace(tail);
                        tokio::spawn(async move {
                            if let Some(mut previous) = previous {
                                let _ = previous.changed().await;
                            }
                            let result = core.http.patch_tui_settings(&patch).await;
                            // A read launched while this write was in flight may have observed
                            // the previous file contents. Stamp the committed response on arrival.
                            let committed_revision = core.alloc_op_revision();
                            let (applied, snapshot_revision) = core.apply_tui_settings_result(committed_revision, &result);
                            let _ = reply.send(result.map(|value| OpReceipt {
                                op_revision, snapshot_revision, applied_to_snapshot: applied, value,
                            }));
                            drop(done);
                        });
                    }
                    WorkerCommand::OpenWeb { reply } => {
                        let res = core.http.open_web().await;
                        if let Ok(ref opened) = res {
                            publish(&core, &revision_tx, &mut |snap| {
                                if snap.channel_mode != opened.mode {
                                    snap.channel_mode = opened.mode;
                                    snap.channel_mode_revision =
                                        snap.channel_mode_revision.wrapping_add(1);
                                }
                            });
                        }
                        let _ = reply.send(res);
                    }
                    WorkerCommand::CloseWeb { reply } => {
                        let res = core.http.close_web().await;
                        if res.is_ok() {
                            publish(&core, &revision_tx, &mut |snap| {
                                if snap.channel_mode != ChannelModeDto::AppActive {
                                    snap.channel_mode = ChannelModeDto::AppActive;
                                    snap.channel_mode_revision =
                                        snap.channel_mode_revision.wrapping_add(1);
                                }
                            });
                        }
                        let _ = reply.send(res.map(|_| ()));
                    }
                    WorkerCommand::ShutdownAndExit { reply } => {
                        let res = core.http.app_exit(Duration::from_millis(5_500)).await;
                        let exited = res.is_ok();
                        let _ = reply.send(res.map(|_| ()));
                        if exited {
                            core.stop.cancel();
                            break;
                        }
                    }
                }
            }
            () = &mut stream_publish_sleep, if stream_publish_dirty => {
                stream_publish_dirty = false;
                last_stream_publish = tokio::time::Instant::now();
                let map = Arc::new(session_store.export_ready_map());
                publish(&core, &revision_tx, &mut |snap| {
                    snap.loaded_sessions = Arc::clone(&map);
                });
            }
            () = &mut usage_refresh_sleep, if usage_timer_armed => {
                usage_timer_armed = false;
                let batch = std::mem::take(&mut pending_usage_sessions);
                for sid in batch {
                    usage_fetches.start(&core, &done_tx, &session_store, sid);
                }
            }
            () = &mut sub_sleep, if sub_debounce_pending => {
                sub_debounce_pending = false;
                let cur_mode = core.snapshot.lock().expect("snapshot lock").channel_mode;
                if cur_mode == ChannelModeDto::AppActive {
                    let last_ids = build_subscription_last_event_ids(
                        &desired_subs,
                        &confirmed_subs,
                        &session_cursors,
                    );
                    match core
                        .http
                        .put_multiplex_subscriptions(&client_id, &desired_subs, Some(&last_ids))
                        .await
                    {
                        Ok(subscribed) => {
                            confirmed_subs = parse_subscribed_set(&subscribed, &desired_subs);
                            if let Some((sid, generation)) = web_return_reload.take()
                                && confirmed_subs.contains(&sid)
                                && session_store.loading_generation(&sid) == Some(generation)
                            {
                                spawn_session_snapshot_fetch(core.http.clone(), done_tx.clone(), sid, generation);
                            }
                        }
                        Err(error) if error.is_disconnected() || web_return_reload.is_some() => {
                            sub_debounce_pending = true;
                            sub_sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(500));
                        }
                        Err(_) => {}
                    }
                }
            }
            () = &mut config_reconcile_sleep => {
                config_reconcile_sleep.as_mut().reset(
                    tokio::time::Instant::now()
                        + Duration::from_secs(CONFIG_RECONCILE_INTERVAL_SECS),
                );
                let (connected, is_app_active) = {
                    let guard = core.snapshot.lock().expect("snapshot lock");
                    (
                        guard.connected,
                        guard.channel_mode == ChannelModeDto::AppActive,
                    )
                };
                if connected && initial_globals_dispatched && !refresh_in_flight {
                    if is_app_active {
                        dirty.mark_config_reconcile();
                    }
                    dirty.sessions_and_state |= state_sync_required_since.is_some();
                    if dirty.any() && !refresh_timer_armed {
                        refresh_sleep.as_mut().reset(tokio::time::Instant::now());
                        refresh_timer_armed = true;
                    }
                }
            }
            () = &mut refresh_sleep, if refresh_timer_armed => {
                refresh_timer_armed = false;
                if !dirty.any() || refresh_in_flight {
                    continue;
                }
                initial_globals_dispatched = true;
                refresh_in_flight = true;
                let flags = std::mem::take(&mut dirty);
                let op_revision = core.alloc_op_revision();
                let http = core.http.clone();
                let done_tx_clone = done_tx.clone();
                if flags.account {
                    if account_refresh_in_flight {
                        account_dirty = true;
                    } else {
                        account_refresh_in_flight = true;
                        let acc_http = http.clone();
                        let acc_done_tx = done_tx_clone.clone();
                        tokio::spawn(async move {
                            let account = acc_http.get_account(false).await.ok();
                            let _ = acc_done_tx.send(InternalAsyncCompletion::AccountFetched {
                                op_revision,
                                from_explicit_command: false,
                                account,
                            });
                        });
                    }
                }
                if flags.voice {
                    let client = ClientHandle { core: Arc::clone(&core) };
                    core.publish(|snapshot| {
                        snapshot.voice_settings_revision = snapshot.voice_settings_revision.wrapping_add(1);
                    });
                    tokio::spawn(async move {
                        let _ = client.get_voice_settings().await;
                    });
                }
                if flags.auto_naming {
                    core.publish(|snapshot| {
                        snapshot.auto_naming_settings_revision =
                            snapshot.auto_naming_settings_revision.wrapping_add(1);
                    });
                }
                let is_web_active = core.snapshot.lock().expect("snapshot lock").channel_mode == ChannelModeDto::WebActive;
                let active_sid = core
                    .workspace
                    .lock()
                    .expect("workspace lock")
                    .active_session_id()
                    .map(str::to_owned);
                tokio::spawn(async move {
                    let state_fut = async {
                        if flags.sessions_and_state {
                            if is_web_active {
                                let (st, sess) = tokio::join!(http.state(), http.list_sessions());
                                match (st, sess) {
                                    (Ok(mut st_val), Ok(rows)) => {
                                        if let Some(obj) = st_val.as_object_mut() {
                                            obj.insert(
                                                "sessions".into(),
                                                serde_json::to_value(rows).unwrap_or(json!([])),
                                            );
                                        }
                                        Some(st_val)
                                    }
                                    (Ok(st_val), Err(_)) => Some(st_val),
                                    _ => None,
                                }
                            } else {
                                http.state().await.ok()
                            }
                        } else {
                            None
                        }
                    };
                    let models_fut = async {
                        if flags.models {
                            http.get_models(active_sid.as_deref()).await.ok()
                        } else {
                            None
                        }
                    };
                    let auth_fut = async {
                        if flags.auth {
                            http.get_auth_providers().await.ok()
                        } else {
                            None
                        }
                    };
                    let ds_fut = async {
                        if flags.desktop_settings {
                            Some(http.get_desktop_settings().await)
                        } else {
                            None
                        }
                    };
                    let ts_fut = async {
                        if flags.tui_settings {
                            Some(http.get_tui_settings().await)
                        } else {
                            None
                        }
                    };
                    let upd_fut = async {
                        if flags.update_status {
                            http.get_update_status().await.ok()
                        } else {
                            None
                        }
                    };
                    let (
                        state_val,
                        models,
                        auth,
                        desktop_settings,
                        tui_settings,
                        update_state,
                    ) = tokio::join!(
                        state_fut, models_fut, auth_fut, ds_fut, ts_fut, upd_fut
                    );
                    let _ = done_tx_clone.send(InternalAsyncCompletion::GlobalsFetched(
                        Box::new(GlobalsFetchedPayload {
                            op_revision,
                            from_explicit_command: false,
                            state_val,
                            models,
                            auth,
                            account: None,
                            desktop_settings,
                            tui_settings,
                            update_state,
                            reply: None,
                        }),
                    ));
                });
            }
        }
    }
}

fn handle_global_state_payload(
    core: &Arc<SharedClientCore>,
    revision_tx: &watch::Sender<u64>,
    payload: &Value,
    dirty: &mut DirtyRefreshFlags,
) -> Option<String> {
    let ev_type = payload.get("type").and_then(Value::as_str)?;
    let mut usage_session_id = None;
    let bump_web_search_rev = || {
        let mut guard = core.snapshot.lock().expect("snapshot lock");
        let mut next = (**guard).clone();
        next.web_search_revision = next.web_search_revision.wrapping_add(1);
        next.revision = next.revision.wrapping_add(1);
        let r = next.revision;
        *guard = Arc::new(next);
        drop(guard);
        notify_revision(revision_tx, r);
    };
    match ev_type {
        "sessions_changed" => {
            dirty.sessions_and_state = true;
        }
        "models_changed" => {
            dirty.models = true;
            dirty.auto_naming = true;
            bump_web_search_rev();
        }
        "usage_changed" => {
            usage_session_id = payload
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        }
        "quota_changed" => {
            dirty.auth = true;
            dirty.account = true;
        }
        "auth_changed" => {
            dirty.auth = true;
            dirty.account = true;
            dirty.models = true;
            dirty.auto_naming = true;
            bump_web_search_rev();
        }
        "settings_changed" => match payload.get("scope").and_then(Value::as_str) {
            Some("desktop") => dirty.desktop_settings = true,
            Some("tui") => dirty.tui_settings = true,
            Some("shared") => dirty.models = true,
            Some("web-search") | Some("codemode") => bump_web_search_rev(),
            Some("capture") => {
                let mut guard = core.snapshot.lock().expect("snapshot lock");
                let mut next = (**guard).clone();
                next.capture_settings_revision = next.capture_settings_revision.wrapping_add(1);
                next.revision = next.revision.wrapping_add(1);
                let r = next.revision;
                *guard = Arc::new(next);
                drop(guard);
                notify_revision(revision_tx, r);
            }
            Some("voice") => {
                let mut guard = core.snapshot.lock().expect("snapshot lock");
                let mut next = (**guard).clone();
                next.voice_settings_revision = next.voice_settings_revision.wrapping_add(1);
                next.revision = next.revision.wrapping_add(1);
                let r = next.revision;
                *guard = Arc::new(next);
                drop(guard);
                notify_revision(revision_tx, r);
            }
            Some("auto_naming") => {
                let mut guard = core.snapshot.lock().expect("snapshot lock");
                let mut next = (**guard).clone();
                next.auto_naming_settings_revision =
                    next.auto_naming_settings_revision.wrapping_add(1);
                next.revision = next.revision.wrapping_add(1);
                let r = next.revision;
                *guard = Arc::new(next);
                drop(guard);
                notify_revision(revision_tx, r);
            }
            Some("web") => {}
            _ => {
                dirty.desktop_settings = true;
                dirty.tui_settings = true;
                dirty.models = true;
            }
        },
        "title_generation_failed" => {
            const MAX_TITLE_FAILURES: usize = 16;
            let session_id = payload
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let title = payload
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let reason = payload
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("自动生成会话标题失败，请稍后重试。")
                .to_owned();
            let automatic = payload
                .get("automatic")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let mut guard = core.snapshot.lock().expect("snapshot lock");
            // Drop background title failures generated while Web owns the active channel so a
            // rapid Web -> App transition cannot replay Web errors on Desktop after watch coalescing.
            if guard.channel_mode == ChannelModeDto::WebActive {
                return None;
            }
            let mut next = (**guard).clone();
            let seq = next.title_failure_revision.wrapping_add(1);
            next.title_failure_revision = seq;
            let mut list = (*next.title_generation_failures).clone();
            list.push(crate::state::TitleGenerationFailedEventDto {
                seq,
                session_id,
                title,
                reason,
                automatic,
            });
            if list.len() > MAX_TITLE_FAILURES {
                let drain = list.len() - MAX_TITLE_FAILURES;
                list.drain(0..drain);
            }
            next.title_generation_failures = Arc::new(list);
            next.revision = next.revision.wrapping_add(1);
            let r = next.revision;
            *guard = Arc::new(next);
            drop(guard);
            notify_revision(revision_tx, r);
        }
        "channel_mode_changed" => {
            let new_mode = match payload.get("mode").and_then(Value::as_str) {
                Some("web_active") => ChannelModeDto::WebActive,
                Some("app_active") => ChannelModeDto::AppActive,
                _ => return None,
            };
            let mut guard = core.snapshot.lock().expect("snapshot lock");
            if guard.channel_mode != new_mode {
                let mut next = (**guard).clone();
                next.channel_mode = new_mode;
                next.channel_mode_revision = next.channel_mode_revision.wrapping_add(1);
                if new_mode == ChannelModeDto::WebActive
                    && !next.title_generation_failures.is_empty()
                {
                    next.title_generation_failures = Arc::new(Vec::new());
                }
                next.revision = next.revision.wrapping_add(1);
                let revision = next.revision;
                *guard = Arc::new(next);
                drop(guard);
                notify_revision(revision_tx, revision);
            }
        }
        "update_changed" => {
            if let Some(status_val) = payload.get("status")
                && let Ok(status_dto) =
                    serde_json::from_value::<UpdateStatusDto>(status_val.clone())
            {
                apply_sse_update_status(core, revision_tx, status_dto);
            } else {
                dirty.update_status = true;
            }
        }
        "voice_changed" => {
            if let Some(pkg_val) = payload.get("package")
                && let Ok(pkg_dto) =
                    serde_json::from_value::<crate::state::VoicePackageStatusDto>(pkg_val.clone())
            {
                core.apply_voice_package(core.alloc_op_revision(), pkg_dto);
            }
        }
        "capture_overlay_cancel" => {
            if let Some(id) = payload.get("requestId").and_then(Value::as_str) {
                cst_os::overlay_control::cancel(id);
            }
        }
        "capture_started"
        | "capture_ready"
        | "capture_oversized"
        | "capture_overlay_request"
        | "capture_blocked"
        | "capture_failed" => {
            if ev_type == "capture_overlay_request"
                && let Some(id) = payload.get("requestId").and_then(Value::as_str)
                && !cst_os::overlay_control::begin(id)
            {
                return None;
            }
            const MAX_CAPTURE_EVENTS: usize = 32;
            let mut guard = core.snapshot.lock().expect("snapshot lock");
            let mut next = (**guard).clone();
            let seq = next.capture_revision.wrapping_add(1);
            let ev = Arc::new(payload.clone());
            let mut queue = (*next.capture_events).clone();
            queue.push((seq, ev.clone()));
            if queue.len() > MAX_CAPTURE_EVENTS {
                let excess = queue.len() - MAX_CAPTURE_EVENTS;
                queue.drain(..excess);
            }
            next.capture_events = Arc::new(queue);
            next.last_capture_event = Some(ev);
            next.capture_revision = seq;
            next.revision = next.revision.wrapping_add(1);
            let r = next.revision;
            *guard = Arc::new(next);
            drop(guard);
            notify_revision(revision_tx, r);
        }
        "oauth_state" | "oauth_device_code" | "oauth_result" => {
            let mut guard = core.snapshot.lock().expect("snapshot lock");
            let mut next = (**guard).clone();
            next.last_oauth_event = Some(Arc::new(payload.clone()));
            next.revision = next.revision.wrapping_add(1);
            let r = next.revision;
            *guard = Arc::new(next);
            drop(guard);
            notify_revision(revision_tx, r);
            if ev_type == "oauth_result" {
                dirty.auth = true;
                dirty.account = true;
                dirty.models = true;
            }
        }
        _ => {}
    }
    usage_session_id
}

fn compute_desired_subscriptions(core: &Arc<SharedClientCore>) -> Vec<String> {
    let mut ordered: Vec<String> = Vec::new();
    if let Some(active) = core
        .workspace
        .lock()
        .expect("workspace lock")
        .active_session_id()
    {
        ordered.push(active.to_owned());
    }
    let snap = Arc::clone(&core.snapshot.lock().expect("snapshot lock"));
    for s in snap.sessions.iter() {
        if s.running && !ordered.contains(&s.id) && ordered.len() < MAX_MULTIPLEX_SUBSCRIPTIONS {
            ordered.push(s.id.clone());
        }
    }
    ordered
}

fn collect_pinned_sessions(core: &Arc<SharedClientCore>) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    {
        let ws = core.workspace.lock().expect("workspace lock");
        if let Some(active) = ws.active_session_id() {
            set.insert(active.to_owned());
        }
        let snap = Arc::clone(&core.snapshot.lock().expect("snapshot lock"));
        for s in snap.sessions.iter() {
            if ws.has_non_empty_draft(&s.id) {
                set.insert(s.id.clone());
            }
        }
    }
    {
        let ob = core.outbox.lock().expect("outbox lock");
        let snap = Arc::clone(&core.snapshot.lock().expect("snapshot lock"));
        for s in snap.sessions.iter() {
            if ob.has_unresolved_for_session(&s.id) {
                set.insert(s.id.clone());
            }
        }
    }
    set
}

#[derive(Default)]
struct UsageFetches {
    sequence: u64,
    in_flight: BTreeMap<String, (u64, tokio::task::AbortHandle)>,
}

impl UsageFetches {
    fn start(
        &mut self,
        core: &SharedClientCore,
        done_tx: &mpsc::UnboundedSender<InternalAsyncCompletion>,
        sessions: &SessionStore,
        session_id: String,
    ) {
        if core.snapshot.lock().expect("snapshot lock").channel_mode != ChannelModeDto::AppActive {
            return;
        }
        let http = &core.http;
        // Snapshot and usage reads overlap on the server. Refresh after loading
        // instead of letting one generation's response overwrite another's snapshot.
        let Some(generation) = sessions.ready_generation(&session_id) else {
            return;
        };
        if let Some((_, previous)) = self.in_flight.remove(&session_id) {
            previous.abort();
        }
        self.sequence = self.sequence.wrapping_add(1);
        let seq = self.sequence;
        let id = session_id.clone();
        let http = http.clone();
        let done_tx = done_tx.clone();
        let task = tokio::spawn(async move {
            let result = http.get_session_usage(&id).await;
            let _ = done_tx.send(InternalAsyncCompletion::SessionUsageFetched {
                session_id: id,
                seq,
                generation,
                result,
            });
        });
        self.in_flight
            .insert(session_id, (seq, task.abort_handle()));
    }

    fn cancel_all(&mut self) {
        for (_, (_, task)) in std::mem::take(&mut self.in_flight) {
            task.abort();
        }
    }

    fn finish(&mut self, session_id: &str, seq: u64) -> bool {
        if self
            .in_flight
            .get(session_id)
            .is_some_and(|(current, _)| *current == seq)
        {
            self.in_flight.remove(session_id);
            true
        } else {
            false
        }
    }
}

impl Drop for UsageFetches {
    fn drop(&mut self) {
        self.cancel_all();
    }
}

fn pump_background_preload(
    core: &Arc<SharedClientCore>,
    done_tx: &mpsc::UnboundedSender<InternalAsyncCompletion>,
    session_store: &mut SessionStore,
    pending_session_waiters: &BTreeMap<String, Vec<SessionLoadReply>>,
    preload_queue: &mut VecDeque<String>,
    preload_in_flight: &mut Option<(String, u64)>,
) {
    if preload_in_flight.is_some() || !pending_session_waiters.is_empty() {
        return;
    }
    while let Some(sid) = preload_queue.pop_front() {
        if session_store.has_ready(&sid) || session_store.is_loading(&sid) {
            continue;
        }
        if let Some(generation) = session_store.begin_loading_if_absent(&sid) {
            *preload_in_flight = Some((sid.clone(), generation));
            spawn_session_snapshot_fetch(core.http.clone(), done_tx.clone(), sid, generation);
            break;
        }
    }
}

fn spawn_session_snapshot_fetch(
    http: AppHttpClient,
    done_tx: mpsc::UnboundedSender<InternalAsyncCompletion>,
    session_id: String,
    generation: u64,
) {
    tokio::spawn(async move {
        let result = http.get_session_snapshot(&session_id).await;
        let _ = done_tx.send(InternalAsyncCompletion::SessionSnapshotLoaded {
            session_id,
            generation,
            result,
        });
    });
}

fn bump_revision(core: &Arc<SharedClientCore>, revision_tx: &watch::Sender<u64>) {
    let next_rev = {
        let mut guard = core.snapshot.lock().expect("snapshot lock");
        let mut next = (**guard).clone();
        next.revision = next.revision.wrapping_add(1);
        let r = next.revision;
        *guard = Arc::new(next);
        r
    };
    notify_revision(revision_tx, next_rev);
}

fn is_terminal_exit_required(state: &UpdateStateDto) -> bool {
    state.status.phase == crate::state::UpdatePhaseDto::ExitRequired
        && state.status.launch.is_some()
}

fn should_apply_update_state(current: Option<&UpdateStateDto>, incoming: &UpdateStateDto) -> bool {
    if let Some(cur) = current
        && is_terminal_exit_required(cur)
        && !is_terminal_exit_required(incoming)
    {
        return false;
    }
    true
}

/// Applies a live `update_changed` SSE event under the same `op_watermarks -> snapshot` lock
/// hierarchy as `GlobalsFetched`, advancing `update_op_rev` so any older in-flight HTTP snapshot
/// (e.g. a slow `RefreshGlobals` carrying stale `Phase::Checking`) cannot overwrite the newer SSE state.
fn apply_sse_update_status(
    core: &Arc<SharedClientCore>,
    revision_tx: &watch::Sender<u64>,
    status_dto: UpdateStatusDto,
) -> bool {
    let op_rev = core.alloc_op_revision();
    apply_sse_update_status_parts(
        op_rev,
        &core.op_watermarks,
        &core.snapshot,
        revision_tx,
        status_dto,
    )
}

fn apply_sse_update_status_parts(
    op_rev: u64,
    op_watermarks: &Mutex<OpWatermarks>,
    snapshot: &Mutex<Arc<ClientSnapshot>>,
    revision_tx: &watch::Sender<u64>,
    status_dto: UpdateStatusDto,
) -> bool {
    let mut wm = op_watermarks.lock().expect("op_watermarks lock");
    let mut guard = snapshot.lock().expect("snapshot lock");
    let mut next = (**guard).clone();
    let current_ver = if !next.version.is_empty() {
        next.version.clone()
    } else {
        next.update_state
            .as_ref()
            .map(|u| u.current_version.clone())
            .unwrap_or_default()
    };
    let last_report = next
        .update_state
        .as_ref()
        .and_then(|u| u.last_report.clone());
    let incoming = UpdateStateDto {
        current_version: current_ver,
        status: status_dto,
        last_report,
    };
    if should_apply_update_state(next.update_state.as_deref(), &incoming) {
        wm.update_op_rev = wm.update_op_rev.max(op_rev);
        next.update_state = Some(Arc::new(incoming));
        next.revision = next.revision.wrapping_add(1);
        let r = next.revision;
        *guard = Arc::new(next);
        drop(guard);
        drop(wm);
        notify_revision(revision_tx, r);
        true
    } else {
        false
    }
}

fn notify_revision(tx: &watch::Sender<u64>, revision: u64) {
    // Concurrent HTTP completions may publish out of order after releasing the snapshot lock.
    tx.send_if_modified(|current| {
        if revision <= *current {
            return false;
        }
        *current = revision;
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{UpdatePhaseDto, UpdateStatusDto};
    use cst_os::LaunchReceipt;

    #[tokio::test]
    async fn voice_replay_gap_and_late_get_preserve_newer_package_and_revision() {
        let mut dirty = DirtyRefreshFlags::default();
        dirty.mark_all();
        assert!(dirty.voice);
        let client = ClientHandle::for_snapshot_test(
            &tokio::runtime::Handle::current(),
            ClientSnapshot::default(),
        );
        let rev = client.subscribe_revisions();
        let op = client.core.alloc_op_revision();
        handle_global_state_payload(
            &client.core,
            &client.core.revision_tx,
            &json!({"type":"voice_changed","package":{"installed":true}}),
            &mut dirty,
        );
        let before = client.snapshot();
        let stale = client.merge_voice_response(
            op,
            json!({"package":{"installed":false,"state":"downloading"}}),
        );
        assert_eq!(stale["package"]["installed"], true);
        assert_eq!(
            client.snapshot().voice_package_revision,
            before.voice_package_revision
        );
        notify_revision(&client.core.revision_tx, 100);
        client.update_voice_package_snapshot(Default::default());
        assert_eq!(*rev.borrow(), 100);
    }

    #[tokio::test]
    async fn dropping_cancelable_request_drops_the_inner_future() {
        let client = ClientHandle::for_snapshot_test(
            &tokio::runtime::Handle::current(),
            ClientSnapshot::default(),
        );
        let (started, ready) = oneshot::channel();
        let (held, released) = oneshot::channel::<()>();
        let mut task = Box::pin(client.spawn_cancelable(async move {
            let _held = held;
            let _ = started.send(());
            std::future::pending::<Result<(), ClientError>>().await
        }));
        tokio::select! { _ = ready => (), _ = &mut task => panic!("unexpected completion") }
        drop(task);
        assert!(
            tokio::time::timeout(Duration::from_secs(2), released)
                .await
                .unwrap()
                .is_err()
        );
    }

    fn status_with(phase: UpdatePhaseDto, launch: Option<LaunchReceipt>) -> UpdateStateDto {
        UpdateStateDto {
            current_version: "v0.9.5".into(),
            status: UpdateStatusDto {
                phase,
                channel: crate::state::UpdateChannelDto::Stable,
                version: Some("v0.9.6".into()),
                archive_bytes: None,
                downloaded_bytes: None,
                release_notes: None,
                operation_id: None,
                message: String::new(),
                error_kind: None,
                launch,
            },
            last_report: None,
        }
    }

    #[test]
    fn terminal_exit_required_receipt_is_not_overwritten_by_stale_snapshot() {
        let receipt = LaunchReceipt {
            updater_pid: 4242,
            request_id: "req-1".into(),
        };
        let terminal = status_with(UpdatePhaseDto::ExitRequired, Some(receipt.clone()));
        let stale_launching = status_with(UpdatePhaseDto::Launching, None);
        let stale_ready = status_with(UpdatePhaseDto::Ready, None);
        let incomplete_exit = status_with(UpdatePhaseDto::ExitRequired, None);
        let same_terminal = status_with(UpdatePhaseDto::ExitRequired, Some(receipt));

        assert!(!should_apply_update_state(
            Some(&terminal),
            &stale_launching
        ));
        assert!(!should_apply_update_state(Some(&terminal), &stale_ready));
        assert!(!should_apply_update_state(
            Some(&terminal),
            &incomplete_exit
        ));
        assert!(should_apply_update_state(Some(&terminal), &same_terminal));
        assert!(should_apply_update_state(Some(&stale_launching), &terminal));
        assert!(should_apply_update_state(None, &stale_launching));
    }

    #[test]
    fn sse_update_changed_advances_watermark_blocking_stale_checking_snapshot() {
        let (rev_tx, rev_rx) = watch::channel(0u64);
        let op_watermarks = Mutex::new(OpWatermarks::default());
        let snapshot = Mutex::new(Arc::new(ClientSnapshot {
            version: "v0.7.0-alpha.2".into(),
            ..Default::default()
        }));

        // Simulate an in-flight `GlobalsFetched` starting while the server is still in `Checking`.
        let stale_globals_op = 1u64;
        let sse_op = 2u64;

        // Before `GlobalsFetched` completes, SSE pushes `Available`.
        let applied = apply_sse_update_status_parts(
            sse_op,
            &op_watermarks,
            &snapshot,
            &rev_tx,
            UpdateStatusDto {
                phase: UpdatePhaseDto::Available,
                channel: crate::state::UpdateChannelDto::Stable,
                version: Some("v0.7.0-alpha.3".into()),
                archive_bytes: Some(43_000_000),
                downloaded_bytes: None,
                release_notes: Some("notes".into()),
                operation_id: None,
                message: "发现新版本".into(),
                error_kind: None,
                launch: None,
            },
        );
        assert!(applied);
        assert_eq!(*rev_rx.borrow(), 1);
        assert_eq!(
            snapshot
                .lock()
                .unwrap()
                .update_state
                .as_ref()
                .map(|u| (u.current_version.as_str(), u.status.phase)),
            Some(("v0.7.0-alpha.2", UpdatePhaseDto::Available))
        );

        // The older `GlobalsFetched` watermark check must reject stale `Checking`.
        let wm_after_sse = op_watermarks.lock().unwrap().update_op_rev;
        assert!(stale_globals_op < wm_after_sse);

        // A later explicit refresh (newer op_rev) is accepted cleanly.
        let newer_refresh_op = 3u64;
        assert!(newer_refresh_op >= wm_after_sse);
    }
}
