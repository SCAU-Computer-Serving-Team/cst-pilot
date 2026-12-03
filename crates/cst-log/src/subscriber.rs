use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use chrono::{Local, SecondsFormat};
use cst_collect::{
    CollectedEvent, CollectionHub, ErrorDetail, EventOrigin, EventSubscriber, LifecycleAttributes,
    ProcessRole, SeverityLevel, SubscriptionFilter, SubscriptionGuard,
};
use serde_json::{Map, Value};

use crate::filter::LogFilter;
use crate::panic_hook::install_panic_hook;
use crate::projector::{
    LogRecord, project_jsonl_line, scrub_attributes_map, scrub_error_detail,
    scrub_unstructured_hard_secrets,
};
use crate::writer::{BoundedRingBuffer, SliceWriter};

pub const MAX_QUEUE_RECORDS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlushOutcome {
    Flushed,
    TimedOut { remaining_records: usize },
    ReadOnlyFallback,
    IoFailed,
}

#[derive(Clone, Debug)]
pub struct LogOptions {
    pub process_role: ProcessRole,
    pub layout: cst_os::KitLayout,
    pub retention_days: u16,
    pub max_total_bytes: u64,
    pub max_slice_bytes: u64,
    pub max_queue_bytes: usize,
    pub filter_override: Option<String>,
    pub install_panic_observer: bool,
    pub install_diagnostic_bridge: bool,
}

impl LogOptions {
    pub fn new(process_role: ProcessRole, layout: cst_os::KitLayout) -> Self {
        Self {
            process_role,
            layout,
            retention_days: 14,
            max_total_bytes: 256 * 1024 * 1024,
            max_slice_bytes: 8 * 1024 * 1024,
            max_queue_bytes: 8 * 1024 * 1024,
            filter_override: None,
            install_panic_observer: true,
            install_diagnostic_bridge: false,
        }
    }
}

struct QueuedItem {
    origin: EventOrigin,
    local_date: String,
    bytes: Vec<u8>,
}

struct AsyncQueueState {
    items: VecDeque<QueuedItem>,
    queued_bytes: usize,
    flush_requested_epoch: u64,
    flushed_epoch: u64,
    last_flush_ok: bool,
    read_only_fallback: bool,
    had_io_error: bool,
    shutdown_worker: bool,
    dropped_records: u64,
}

struct AsyncBackend {
    state: Mutex<AsyncQueueState>,
    wake_worker: Condvar,
    wake_flusher: Condvar,
    max_queue_bytes: usize,
    queued_records: AtomicUsize,
    queued_bytes_atomic: AtomicUsize,
    accepting: AtomicBool,
}

struct AsyncWorkerLifetime {
    backend: Arc<AsyncBackend>,
}

impl Drop for AsyncWorkerLifetime {
    fn drop(&mut self) {
        self.backend.accepting.store(false, Ordering::Release);
        let mut guard = match self.backend.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.shutdown_worker = true;
        guard.flush_requested_epoch = guard.flush_requested_epoch.saturating_add(1);
        drop(guard);
        self.backend.wake_worker.notify_one();
    }
}

struct SyncBackend {
    accepting: bool,
    writer: SliceWriter,
}

enum BackendKind {
    Async(Arc<AsyncBackend>),
    Sync(Box<Mutex<SyncBackend>>),
}

impl BackendKind {
    fn sync(writer: SliceWriter) -> Self {
        Self::Sync(Box::new(Mutex::new(SyncBackend {
            accepting: true,
            writer,
        })))
    }
}

struct LoggerCore {
    process_role: ProcessRole,
    pid: u32,
    instance_id: String,
    filter: LogFilter,
    ring: Arc<Mutex<BoundedRingBuffer>>,
    backend: BackendKind,
}

impl LoggerCore {
    fn local_now_rfc3339() -> String {
        Local::now().to_rfc3339_opts(SecondsFormat::Millis, false)
    }

    fn date_from_timestamp(ts: &str) -> String {
        if let Some(date) = ts.get(..10)
            && crate::cleanup::parse_date_dir_name(date).is_some()
        {
            date.to_owned()
        } else {
            Local::now().format("%Y-%m-%d").to_string()
        }
    }

    fn try_enqueue_record(&self, record: LogRecord) {
        let level = record.level;
        let origin = record.event_origin;
        let local_date = Self::date_from_timestamp(&record.timestamp);

        match &self.backend {
            BackendKind::Sync(backend) => {
                if let Ok(mut sync) = backend.lock()
                    && sync.accepting
                {
                    sync.writer.write_projected_line(
                        origin,
                        &local_date,
                        &project_jsonl_line(record),
                    );
                }
            }
            BackendKind::Async(async_backend) => {
                if !async_backend.accepting.load(Ordering::Acquire) {
                    return;
                }
                // Fast lock-free & serialization-free admission check (`P1-02`):
                // reject congested traffic BEFORE paying JSON encoding cost!
                let high_water_records = (MAX_QUEUE_RECORDS * 3) / 4;
                let high_water_bytes =
                    async_backend.max_queue_bytes - async_backend.max_queue_bytes.div_ceil(4);
                let at_limit = |len: usize, bytes: usize| {
                    len >= MAX_QUEUE_RECORDS
                        || bytes >= async_backend.max_queue_bytes
                        || ((len >= high_water_records || bytes >= high_water_bytes)
                            && matches!(level, SeverityLevel::Debug | SeverityLevel::Info))
                };
                if at_limit(
                    async_backend.queued_records.load(Ordering::Relaxed),
                    async_backend.queued_bytes_atomic.load(Ordering::Relaxed),
                ) {
                    // Recheck under the queue lock: a stale high-water sample must not
                    // add a drop after the worker has drained the last batch.
                    let mut guard = async_backend
                        .state
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    if !async_backend.accepting.load(Ordering::Relaxed) {
                        return;
                    }
                    if at_limit(guard.items.len(), guard.queued_bytes) {
                        guard.dropped_records = guard.dropped_records.saturating_add(1);
                        return;
                    }
                }

                let line = project_jsonl_line(record);
                let mut guard = match async_backend.state.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                if !async_backend.accepting.load(Ordering::Relaxed) {
                    return;
                }
                if at_limit(guard.items.len(), guard.queued_bytes)
                    || guard.queued_bytes.saturating_add(line.len()) > async_backend.max_queue_bytes
                {
                    guard.dropped_records = guard.dropped_records.saturating_add(1);
                    return;
                }
                guard.queued_bytes += line.len();
                guard.items.push_back(QueuedItem {
                    origin,
                    local_date,
                    bytes: line,
                });
                async_backend
                    .queued_records
                    .store(guard.items.len(), Ordering::Relaxed);
                async_backend
                    .queued_bytes_atomic
                    .store(guard.queued_bytes, Ordering::Relaxed);
                drop(guard);
                async_backend.wake_worker.notify_one();
            }
        }
    }

    fn flush_and_close_inner(&self, timeout: Duration) -> FlushOutcome {
        match &self.backend {
            BackendKind::Sync(backend) => {
                let Ok(mut sync) = backend.lock() else {
                    return FlushOutcome::IoFailed;
                };
                sync.accepting = false;
                let ok = sync.writer.flush_and_close_all();
                if sync.writer.is_read_only_fallback() {
                    FlushOutcome::ReadOnlyFallback
                } else if !ok || sync.writer.had_io_error() {
                    FlushOutcome::IoFailed
                } else {
                    FlushOutcome::Flushed
                }
            }
            BackendKind::Async(async_backend) => {
                async_backend.accepting.store(false, Ordering::Release);
                let deadline = Instant::now() + timeout;
                let mut guard = match async_backend.state.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                guard.flush_requested_epoch = guard.flush_requested_epoch.saturating_add(1);
                let target_epoch = guard.flush_requested_epoch;
                async_backend.wake_worker.notify_one();

                while guard.flushed_epoch < target_epoch {
                    let now = Instant::now();
                    if now >= deadline {
                        return FlushOutcome::TimedOut {
                            remaining_records: guard.items.len(),
                        };
                    }
                    let wait_dur = deadline.saturating_duration_since(now);
                    let (next_guard, wait_res) =
                        match async_backend.wake_flusher.wait_timeout(guard, wait_dur) {
                            Ok(pair) => pair,
                            Err(p) => p.into_inner(),
                        };
                    guard = next_guard;
                    if wait_res.timed_out() && guard.flushed_epoch < target_epoch {
                        return FlushOutcome::TimedOut {
                            remaining_records: guard.items.len(),
                        };
                    }
                }

                if guard.read_only_fallback {
                    FlushOutcome::ReadOnlyFallback
                } else if !guard.last_flush_ok || guard.had_io_error {
                    FlushOutcome::IoFailed
                } else {
                    FlushOutcome::Flushed
                }
            }
        }
    }
}

impl EventSubscriber for LoggerCore {
    fn filter(&self) -> SubscriptionFilter {
        self.filter.subscription_filter()
    }

    fn on_collected_event(&self, event: &CollectedEvent) {
        if !self.filter.allows_collected(
            event.domain,
            &event.crate_name,
            &event.module_path,
            event.level,
        ) {
            return;
        }
        self.try_enqueue_record(LogRecord::from_collected(event));
    }
}

fn try_spawn_async_worker(
    async_backend: Arc<AsyncBackend>,
    writer: SliceWriter,
    process_role: ProcessRole,
    pid: u32,
    instance_id: String,
) -> Result<(), Box<SliceWriter>> {
    let writer_slot = Arc::new(Mutex::new(Some(writer)));
    let slot_for_thread = writer_slot.clone();
    let low_water_records = MAX_QUEUE_RECORDS / 2;
    let low_water_bytes = async_backend.max_queue_bytes / 2;

    let spawn_res = std::thread::Builder::new()
        .name("cst-log-writer".to_owned())
        .spawn(move || {
            let Some(mut writer) = slot_for_thread.lock().ok().and_then(|mut g| g.take()) else {
                return;
            };
            let mut batch: Vec<QueuedItem> = Vec::with_capacity(64);
            loop {
                let (target_flush_epoch, dropped) = {
                    let mut guard = match async_backend.state.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    while guard.items.is_empty()
                        && guard.flushed_epoch == guard.flush_requested_epoch
                        && !guard.shutdown_worker
                    {
                        guard = match async_backend.wake_worker.wait(guard) {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                    }
                    if guard.shutdown_worker
                        && guard.items.is_empty()
                        && guard.flushed_epoch == guard.flush_requested_epoch
                    {
                        break;
                    }
                    while let Some(item) = guard.items.pop_front() {
                        guard.queued_bytes = guard.queued_bytes.saturating_sub(item.bytes.len());
                        batch.push(item);
                        if batch.len() >= 128 {
                            break;
                        }
                    }
                    async_backend
                        .queued_records
                        .store(guard.items.len(), Ordering::Relaxed);
                    async_backend
                        .queued_bytes_atomic
                        .store(guard.queued_bytes, Ordering::Relaxed);
                    let recovered_low = guard.items.len() <= low_water_records
                        && guard.queued_bytes <= low_water_bytes;
                    let flush_epoch = if guard.items.is_empty()
                        && guard.flush_requested_epoch > guard.flushed_epoch
                    {
                        Some(guard.flush_requested_epoch)
                    } else {
                        None
                    };
                    let dropped = if recovered_low || flush_epoch.is_some() {
                        std::mem::take(&mut guard.dropped_records)
                    } else {
                        0
                    };
                    (flush_epoch, dropped)
                };

                for item in batch.drain(..) {
                    writer.write_projected_line(item.origin, &item.local_date, &item.bytes);
                }

                // Emit a single backpressure recovery summary ONLY once queue drops back to
                // low-water (`<= 50%`) or during explicit flush (`P1-02`).
                if dropped > 0 {
                    let now = LoggerCore::local_now_rfc3339();
                    let date = LoggerCore::date_from_timestamp(&now);
                    let mut attrs = Map::new();
                    attrs.insert("droppedRecordCount".to_owned(), Value::from(dropped));
                    let summary = LogRecord {
                        timestamp: now,
                        level: SeverityLevel::Warn,
                        domain: "lifecycle".to_owned(),
                        process_name: process_role,
                        process_id: pid,
                        process_instance_id: instance_id.clone(),
                        event_origin: EventOrigin::NativeProcess,
                        crate_name: "cst-log".to_owned(),
                        module_path: "cst_log::subscriber".to_owned(),
                        event_name: "lifecycle.log_backpressure_dropped".to_owned(),
                        message: format!("日志异步队列恢复低水位，本轮共丢弃 {dropped} 条记录"),
                        session_id: None,
                        gateway_request_id: None,
                        http_request_id: None,
                        tool_call_id: None,
                        duration_ms: None,
                        log_truncated: None,
                        original_bytes: None,
                        attributes: Some(attrs),
                        error: None,
                        panic: None,
                    };
                    let line = project_jsonl_line(summary);
                    writer.write_projected_line(EventOrigin::NativeProcess, &date, &line);
                }

                if let Some(req_epoch) = target_flush_epoch {
                    let should_close = {
                        let guard = match async_backend.state.lock() {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                        guard.items.is_empty() && req_epoch > guard.flushed_epoch
                    };
                    if should_close {
                        let flush_ok = writer.flush_and_close_all();
                        let mut guard = match async_backend.state.lock() {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                        if guard.items.is_empty() && req_epoch >= guard.flushed_epoch {
                            guard.flushed_epoch = req_epoch;
                            guard.last_flush_ok = flush_ok;
                            guard.read_only_fallback = writer.is_read_only_fallback();
                            guard.had_io_error = writer.had_io_error();
                            async_backend.wake_flusher.notify_all();
                        }
                    }
                }
            }
        });

    if spawn_res.is_ok() {
        Ok(())
    } else {
        let recovered = writer_slot
            .lock()
            .ok()
            .and_then(|mut g| g.take())
            .expect("writer still in slot on thread spawn failure");
        Err(Box::new(recovered))
    }
}

/// Active logger handle attached to a [`CollectionHub`].
#[derive(Clone)]
pub struct LoggerHandle {
    hub: Arc<CollectionHub>,
    core: Arc<LoggerCore>,
    _subscription: Arc<SubscriptionGuard>,
    _worker_lifetime: Option<Arc<AsyncWorkerLifetime>>,
}

impl LoggerHandle {
    /// Initializes a [`CollectionHub`] with local millisecond RFC3339 timestamps and attaches the logger.
    pub fn init(options: LogOptions) -> (Arc<CollectionHub>, Self) {
        let pid = std::process::id();
        let instance_id = cst_collect::generate_process_instance_id(options.process_role, pid);
        let hub = CollectionHub::new(
            options.process_role,
            pid,
            instance_id,
            Arc::new(LoggerCore::local_now_rfc3339),
        );
        let handle = Self::attach_to_hub(hub.clone(), options);
        (hub, handle)
    }

    /// Attaches a logger instance to an existing [`CollectionHub`].
    pub fn attach_to_hub(hub: Arc<CollectionHub>, options: LogOptions) -> Self {
        let filter = match &options.filter_override {
            Some(explicit) => LogFilter::parse(Some(explicit)),
            None => LogFilter::from_env(),
        };
        let pid = hub.process_id();
        let instance_id = hub.process_instance_id().to_owned();
        let sync_mode = options.process_role == ProcessRole::Updater;
        let ring = Arc::new(Mutex::new(BoundedRingBuffer::default()));

        let writer = SliceWriter::new(
            options.layout.clone(),
            options.process_role,
            pid,
            instance_id.clone(),
            options.retention_days,
            options.max_total_bytes,
            options.max_slice_bytes,
            sync_mode,
            options.install_panic_observer,
            ring.clone(),
        );

        let (backend, worker_lifetime) = if sync_mode {
            (BackendKind::sync(writer), None)
        } else {
            let initial_ro = writer.is_read_only_fallback();
            let async_backend = Arc::new(AsyncBackend {
                state: Mutex::new(AsyncQueueState {
                    items: VecDeque::new(),
                    queued_bytes: 0,
                    flush_requested_epoch: 0,
                    flushed_epoch: 0,
                    last_flush_ok: true,
                    read_only_fallback: initial_ro,
                    had_io_error: writer.had_io_error(),
                    shutdown_worker: false,
                    dropped_records: 0,
                }),
                wake_worker: Condvar::new(),
                wake_flusher: Condvar::new(),
                max_queue_bytes: options.max_queue_bytes.max(16 * 1024),
                queued_records: AtomicUsize::new(0),
                queued_bytes_atomic: AtomicUsize::new(0),
                accepting: AtomicBool::new(true),
            });
            match try_spawn_async_worker(
                async_backend.clone(),
                writer,
                options.process_role,
                pid,
                instance_id.clone(),
            ) {
                Ok(()) => {
                    let lifetime = Arc::new(AsyncWorkerLifetime {
                        backend: async_backend.clone(),
                    });
                    (BackendKind::Async(async_backend), Some(lifetime))
                }
                // Thread spawn failure degrades gracefully to synchronous `SliceWriter` (`P1-02`).
                Err(recovered_writer) => (BackendKind::sync(*recovered_writer), None),
            }
        };

        let core = Arc::new(LoggerCore {
            process_role: options.process_role,
            pid,
            instance_id,
            filter,
            ring,
            backend,
        });
        let sub_guard = hub.subscribe(core.clone());

        if options.install_panic_observer {
            install_panic_hook();
        }
        let handle = Self {
            hub,
            core,
            _subscription: Arc::new(sub_guard),
            _worker_lifetime: worker_lifetime,
        };
        if options.install_diagnostic_bridge {
            install_global_diagnostic_bridge(&handle);
        }
        handle
    }

    pub fn hub(&self) -> &Arc<CollectionHub> {
        &self.hub
    }

    /// Ordered shutdown sequence (`doc/log/ARCHITECTURE.md`):
    /// stops accepting new ordinary records, drains queued records up to `timeout` (`<= 500ms`),
    /// flushes and closes all open slice handles, and never blocks application exit or updater handoff.
    pub fn flush_and_close(&self, timeout: Duration) -> FlushOutcome {
        self.core.flush_and_close_inner(timeout)
    }

    /// Re-enables log acceptance if server shutdown was cancelled because an active session was busy.
    pub fn resume_accepting(&self) {
        match &self.core.backend {
            BackendKind::Async(backend) => backend.accepting.store(true, Ordering::Release),
            BackendKind::Sync(backend) => {
                if let Ok(mut sync) = backend.lock() {
                    sync.accepting = true;
                }
            }
        }
    }

    /// Diagnostic snapshot of the `2 MiB` bounded ring buffer when running on read-only media.
    pub fn ring_snapshot(&self) -> Vec<String> {
        self.core
            .ring
            .lock()
            .map(|r| r.snapshot())
            .unwrap_or_default()
    }

    /// Records a validated same-origin browser runtime event into `web-<serverPid>.<seq>.jsonl`
    /// (`processName = "server"`, `eventOrigin = "web"`, `crateName = "web-frontend"`).
    #[allow(clippy::too_many_arguments)]
    pub fn record_web_event(
        &self,
        level: SeverityLevel,
        event_name: &'static str,
        message: String,
        session_id: Option<String>,
        http_request_id: Option<String>,
        attributes: LifecycleAttributes,
        error: Option<ErrorDetail>,
    ) {
        if level == SeverityLevel::Fatal {
            return;
        }
        if !self.core.filter.allows_collected(
            cst_collect::EventDomain::Lifecycle,
            "web-frontend",
            "web",
            level,
        ) {
            return;
        }
        let attrs_obj = cst_collect::CollectedPayload::lifecycle(attributes)
            .to_json_object()
            .map(scrub_attributes_map);
        let record = LogRecord {
            timestamp: LoggerCore::local_now_rfc3339(),
            level,
            domain: "lifecycle".to_owned(),
            process_name: self.core.process_role,
            process_id: self.core.pid,
            process_instance_id: self.core.instance_id.clone(),
            event_origin: EventOrigin::WebFrontend,
            crate_name: "web-frontend".to_owned(),
            module_path: "web".to_owned(),
            event_name: event_name.to_owned(),
            message: scrub_unstructured_hard_secrets(&message),
            session_id,
            gateway_request_id: None,
            http_request_id,
            tool_call_id: None,
            duration_ms: None,
            log_truncated: None,
            original_bytes: None,
            attributes: attrs_obj,
            error: error.as_ref().map(scrub_error_detail),
            panic: None,
        };
        self.core.try_enqueue_record(record);
    }
}

// ---- Global `tracing::Subscriber` + `log::Log` diagnostic bridge ----

static ACTIVE_DIAGNOSTIC_CORE: OnceLock<RwLock<Option<std::sync::Weak<LoggerCore>>>> =
    OnceLock::new();
static BRIDGE_INSTALLED: OnceLock<()> = OnceLock::new();

static STATIC_LOG_BRIDGE: DiagnosticLogBridge = DiagnosticLogBridge;

pub fn install_global_diagnostic_bridge(handle: &LoggerHandle) {
    let slot = ACTIVE_DIAGNOSTIC_CORE.get_or_init(|| RwLock::new(None));
    if let Ok(mut guard) = slot.write() {
        // Do not overwrite an already-active host logger with a transient/secondary instance (`P2-04`).
        let has_live = guard.as_ref().and_then(std::sync::Weak::upgrade).is_some();
        if !has_live {
            *guard = Some(Arc::downgrade(&handle.core));
        }
    }
    BRIDGE_INSTALLED.get_or_init(|| {
        let _ = tracing::subscriber::set_global_default(DiagnosticTracingSubscriber);
        let _ = log::set_logger(&STATIC_LOG_BRIDGE);
        log::set_max_level(log::LevelFilter::Debug);
    });
}

fn infer_diagnostic_origin(module_path: Option<&str>, target: &str) -> (String, String) {
    let mod_clean = module_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown");
    let source_for_crate = if mod_clean != "unknown" {
        mod_clean
    } else {
        target.trim()
    };
    let head = source_for_crate.split("::").next().unwrap_or("").trim();
    let crate_name = if head.is_empty()
        || !head
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        "unknown".to_owned()
    } else if head.starts_with("gpui") {
        "gpui".to_owned()
    } else if head.starts_with("cst_") || head.starts_with("pi_") {
        head.replace('_', "-")
    } else {
        head.to_owned()
    };
    (crate_name, mod_clean.to_owned())
}

/// Only extracts `cst_collect_emitted` dedup marker and redacted `message` from legacy `tracing`
/// events — NEVER dumps arbitrary debug fields (`HeaderMap`, request structs, etc.) (`P0-01`).
struct DiagnosticFieldVisitor {
    skip_dedup: bool,
    message: String,
}

impl tracing_core::field::Visit for DiagnosticFieldVisitor {
    fn record_bool(&mut self, field: &tracing_core::Field, value: bool) {
        if field.name() == "cst_collect_emitted" && value {
            self.skip_dedup = true;
        }
    }

    fn record_str(&mut self, field: &tracing_core::Field, value: &str) {
        if field.name() == "message" {
            self.message = scrub_unstructured_hard_secrets(value);
        }
    }

    fn record_debug(&mut self, field: &tracing_core::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = scrub_unstructured_hard_secrets(&format!("{value:?}"));
        }
    }
}

struct DiagnosticTracingSubscriber;

impl tracing_core::Subscriber for DiagnosticTracingSubscriber {
    fn enabled(&self, metadata: &tracing_core::Metadata<'_>) -> bool {
        if metadata.target() == "cst_collect" {
            return false;
        }
        let Some(slot) = ACTIVE_DIAGNOSTIC_CORE.get() else {
            return false;
        };
        let Ok(guard) = slot.read() else {
            return false;
        };
        let Some(core) = guard.as_ref().and_then(std::sync::Weak::upgrade) else {
            return false;
        };
        let level = map_tracing_level(*metadata.level());
        let (crate_name, module_path) =
            infer_diagnostic_origin(metadata.module_path(), metadata.target());
        core.filter
            .allows_diagnostic(&crate_name, &module_path, level)
    }

    fn new_span(&self, _span: &tracing_core::span::Attributes<'_>) -> tracing_core::span::Id {
        tracing_core::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing_core::span::Id, _values: &tracing_core::span::Record<'_>) {}

    fn record_follows_from(
        &self,
        _span: &tracing_core::span::Id,
        _follows: &tracing_core::span::Id,
    ) {
    }

    fn event(&self, event: &tracing_core::Event<'_>) {
        let meta = event.metadata();
        if meta.target() == "cst_collect" {
            return;
        }
        let Some(slot) = ACTIVE_DIAGNOSTIC_CORE.get() else {
            return;
        };
        let core = {
            let Ok(guard) = slot.read() else {
                return;
            };
            let Some(c) = guard.as_ref().and_then(std::sync::Weak::upgrade) else {
                return;
            };
            c
        };
        let level = map_tracing_level(*meta.level());
        let (crate_name, module_path) = infer_diagnostic_origin(meta.module_path(), meta.target());
        if !core
            .filter
            .allows_diagnostic(&crate_name, &module_path, level)
        {
            return;
        }
        let mut visitor = DiagnosticFieldVisitor {
            skip_dedup: false,
            message: String::new(),
        };
        event.record(&mut visitor);
        if visitor.skip_dedup {
            return;
        }
        let record = LogRecord {
            timestamp: LoggerCore::local_now_rfc3339(),
            level,
            domain: "diagnostic".to_owned(),
            process_name: core.process_role,
            process_id: core.pid,
            process_instance_id: core.instance_id.clone(),
            event_origin: EventOrigin::NativeProcess,
            crate_name,
            module_path,
            event_name: "diagnostic.log".to_owned(),
            message: if visitor.message.is_empty() {
                scrub_unstructured_hard_secrets(meta.name())
            } else {
                visitor.message
            },
            session_id: None,
            gateway_request_id: None,
            http_request_id: None,
            tool_call_id: None,
            duration_ms: None,
            log_truncated: None,
            original_bytes: None,
            attributes: None,
            error: None,
            panic: None,
        };
        core.try_enqueue_record(record);
    }

    fn enter(&self, _span: &tracing_core::span::Id) {}
    fn exit(&self, _span: &tracing_core::span::Id) {}
}

struct DiagnosticLogBridge;

impl log::Log for DiagnosticLogBridge {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        if metadata.target() == "cst_collect" {
            return false;
        }
        let Some(slot) = ACTIVE_DIAGNOSTIC_CORE.get() else {
            return false;
        };
        let Ok(guard) = slot.read() else {
            return false;
        };
        let Some(core) = guard.as_ref().and_then(std::sync::Weak::upgrade) else {
            return false;
        };
        let level = map_log_level(metadata.level());
        let (crate_name, module_path) = infer_diagnostic_origin(None, metadata.target());
        core.filter
            .allows_diagnostic(&crate_name, &module_path, level)
    }

    fn log(&self, record: &log::Record<'_>) {
        if record.target() == "cst_collect" {
            return;
        }
        let Some(slot) = ACTIVE_DIAGNOSTIC_CORE.get() else {
            return;
        };
        let core = {
            let Ok(guard) = slot.read() else {
                return;
            };
            let Some(c) = guard.as_ref().and_then(std::sync::Weak::upgrade) else {
                return;
            };
            c
        };
        let level = map_log_level(record.level());
        let (crate_name, module_path) =
            infer_diagnostic_origin(record.module_path(), record.target());
        if !core
            .filter
            .allows_diagnostic(&crate_name, &module_path, level)
        {
            return;
        }
        let log_rec = LogRecord {
            timestamp: LoggerCore::local_now_rfc3339(),
            level,
            domain: "diagnostic".to_owned(),
            process_name: core.process_role,
            process_id: core.pid,
            process_instance_id: core.instance_id.clone(),
            event_origin: EventOrigin::NativeProcess,
            crate_name,
            module_path,
            event_name: "diagnostic.log".to_owned(),
            message: scrub_unstructured_hard_secrets(&record.args().to_string()),
            session_id: None,
            gateway_request_id: None,
            http_request_id: None,
            tool_call_id: None,
            duration_ms: None,
            log_truncated: None,
            original_bytes: None,
            attributes: None,
            error: None,
            panic: None,
        };
        core.try_enqueue_record(log_rec);
    }

    /// Bounded `150ms` flush invoked by OS session-end (`WM_ENDSESSION`) or `log::logger().flush()`.
    fn flush(&self) {
        let Some(slot) = ACTIVE_DIAGNOSTIC_CORE.get() else {
            return;
        };
        let core = {
            let Ok(guard) = slot.read() else {
                return;
            };
            let Some(c) = guard.as_ref().and_then(std::sync::Weak::upgrade) else {
                return;
            };
            c
        };
        let _ = core.flush_and_close_inner(Duration::from_millis(150));
    }
}

const fn map_tracing_level(level: tracing_core::Level) -> SeverityLevel {
    match level {
        tracing_core::Level::TRACE | tracing_core::Level::DEBUG => SeverityLevel::Debug,
        tracing_core::Level::INFO => SeverityLevel::Info,
        tracing_core::Level::WARN => SeverityLevel::Warn,
        tracing_core::Level::ERROR => SeverityLevel::Error,
    }
}

const fn map_log_level(level: log::Level) -> SeverityLevel {
    match level {
        log::Level::Trace | log::Level::Debug => SeverityLevel::Debug,
        log::Level::Info => SeverityLevel::Info,
        log::Level::Warn => SeverityLevel::Warn,
        log::Level::Error => SeverityLevel::Error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TempKit;
    use cst_collect::{EventDomain, emit_collected};

    #[test]
    fn async_flush_accounts_for_each_dropped_record() {
        let kit = TempKit::new("drop-summary");
        let layout =
            cst_os::KitLayout::with_data_dir(&kit.0, kit.0.join("app/disallowed")).unwrap();
        let mut options = LogOptions::new(ProcessRole::Server, layout);
        options.max_queue_bytes = 16 * 1024;
        options.install_panic_observer = false;
        options.filter_override = Some("info".into());
        let (hub, logger) = LoggerHandle::init(options);
        let BackendKind::Async(backend) = &logger.core.backend else {
            panic!("test requires an async logger");
        };

        // Model a producer reading stale high-water hints after the consumer drained the queue.
        backend
            .queued_records
            .store(MAX_QUEUE_RECORDS, Ordering::Relaxed);
        emit_collected!(
            &hub,
            EventDomain::Process,
            SeverityLevel::Info,
            "process.start",
            "kept"
        );

        // Hold the fallback ring to slow the writer and deterministically cause queue pressure.
        let guard = logger.core.ring.lock().unwrap();
        let message = "payload".repeat(256);
        const ATTEMPTS: u64 = 80;
        for _ in 0..ATTEMPTS {
            emit_collected!(
                &hub,
                EventDomain::Process,
                SeverityLevel::Info,
                "process.start",
                &message
            );
        }
        drop(guard);
        assert_eq!(
            logger.flush_and_close(Duration::from_secs(1)),
            FlushOutcome::ReadOnlyFallback
        );

        let mut kept = false;
        let mut delivered = 0;
        let mut dropped = 0;
        for line in logger.ring_snapshot() {
            let record: Value = serde_json::from_str(&line).unwrap();
            match record["eventName"].as_str().unwrap() {
                "process.start" if record["message"] == "kept" => kept = true,
                "process.start" => delivered += 1,
                "lifecycle.log_backpressure_dropped" => {
                    dropped += record["attributes"]["droppedRecordCount"].as_u64().unwrap();
                }
                other => panic!("unexpected event: {other}"),
            }
        }
        assert!(kept);
        assert!(dropped > 0);
        assert_eq!(delivered + dropped, ATTEMPTS);
    }
}
