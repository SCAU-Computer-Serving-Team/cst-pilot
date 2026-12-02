use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
use crate::projector::{LogRecord, project_jsonl_line, scrub_unstructured_hard_secrets};
use crate::writer::SliceWriter;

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
}

struct AsyncBackend {
    state: Mutex<AsyncQueueState>,
    wake_worker: Condvar,
    wake_flusher: Condvar,
    writer_ring_mirror: Mutex<Vec<String>>,
    max_queue_bytes: usize,
    accepting: AtomicBool,
    dropped_records: AtomicU64,
}

enum BackendKind {
    Async(Arc<AsyncBackend>),
    Sync(Box<Mutex<SliceWriter>>),
}

struct LoggerCore {
    process_role: ProcessRole,
    pid: u32,
    instance_id: String,
    filter: LogFilter,
    backend: BackendKind,
}

impl LoggerCore {
    fn local_now_rfc3339() -> String {
        Local::now().to_rfc3339_opts(SecondsFormat::Millis, false)
    }

    fn date_from_timestamp(ts: &str) -> String {
        if ts.len() >= 10 && crate::cleanup::parse_date_dir_name(&ts[..10]).is_some() {
            ts[..10].to_owned()
        } else {
            Local::now().format("%Y-%m-%d").to_string()
        }
    }

    fn try_enqueue_record(&self, record: LogRecord) {
        let level = record.level;
        let origin = record.event_origin;
        let local_date = Self::date_from_timestamp(&record.timestamp);
        let line = project_jsonl_line(record);

        match &self.backend {
            BackendKind::Sync(writer_lock) => {
                if let Ok(mut writer) = writer_lock.lock() {
                    writer.write_projected_line(origin, &local_date, &line);
                }
            }
            BackendKind::Async(async_backend) => {
                if !async_backend.accepting.load(Ordering::Acquire) {
                    return;
                }
                let mut guard = match async_backend.state.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                if !async_backend.accepting.load(Ordering::Relaxed) {
                    return;
                }
                let high_water_records = (MAX_QUEUE_RECORDS * 3) / 4;
                let high_water_bytes = (async_backend.max_queue_bytes * 3) / 4;
                let above_75 = guard.items.len() >= high_water_records
                    || guard.queued_bytes >= high_water_bytes;
                if above_75 && matches!(level, SeverityLevel::Debug | SeverityLevel::Info) {
                    async_backend.dropped_records.fetch_add(1, Ordering::Relaxed);
                    return;
                }
                if guard.items.len() >= MAX_QUEUE_RECORDS
                    || guard.queued_bytes.saturating_add(line.len()) > async_backend.max_queue_bytes
                {
                    async_backend.dropped_records.fetch_add(1, Ordering::Relaxed);
                    return;
                }
                guard.queued_bytes += line.len();
                guard.items.push_back(QueuedItem {
                    origin,
                    local_date,
                    bytes: line,
                });
                async_backend.wake_worker.notify_one();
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

fn spawn_async_worker(
    async_backend: Arc<AsyncBackend>,
    mut writer: SliceWriter,
    process_role: ProcessRole,
    pid: u32,
    instance_id: String,
) {
    let _ = std::thread::Builder::new()
        .name("cst-log-writer".to_owned())
        .spawn(move || {
            let mut batch: Vec<QueuedItem> = Vec::with_capacity(64);
            loop {
                let target_flush_epoch = {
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
                    if guard.items.is_empty() {
                        Some(guard.flush_requested_epoch)
                    } else {
                        None
                    }
                };

                for item in batch.drain(..) {
                    writer.write_projected_line(item.origin, &item.local_date, &item.bytes);
                }

                // Emit backpressure summary line directly to SliceWriter once queue recovers.
                let dropped = async_backend.dropped_records.swap(0, Ordering::AcqRel);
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
                        message: format!("日志异步队列高水位保护已丢弃 {dropped} 条记录"),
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

                if writer.is_read_only_fallback()
                    && let Ok(mut mirror) = async_backend.writer_ring_mirror.lock()
                {
                    *mirror = writer.ring_snapshot();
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
                        if writer.is_read_only_fallback()
                            && let Ok(mut mirror) = async_backend.writer_ring_mirror.lock()
                        {
                            *mirror = writer.ring_snapshot();
                        }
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
}

/// Active logger handle attached to a [`CollectionHub`].
#[derive(Clone)]
pub struct LoggerHandle {
    hub: Arc<CollectionHub>,
    core: Arc<LoggerCore>,
    _subscription: Arc<SubscriptionGuard>,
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

        let writer = SliceWriter::new(
            options.layout.clone(),
            options.process_role,
            pid,
            instance_id.clone(),
            options.retention_days,
            options.max_total_bytes,
            options.max_slice_bytes,
            sync_mode,
        );

        let backend = if sync_mode {
            BackendKind::Sync(Box::new(Mutex::new(writer)))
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
                }),
                wake_worker: Condvar::new(),
                wake_flusher: Condvar::new(),
                writer_ring_mirror: Mutex::new(Vec::new()),
                max_queue_bytes: options.max_queue_bytes.max(64 * 1024),
                accepting: AtomicBool::new(true),
                dropped_records: AtomicU64::new(0),
            });
            spawn_async_worker(
                async_backend.clone(),
                writer,
                options.process_role,
                pid,
                instance_id.clone(),
            );
            BackendKind::Async(async_backend)
        };

        let core = Arc::new(LoggerCore {
            process_role: options.process_role,
            pid,
            instance_id,
            filter,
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
        match &self.core.backend {
            BackendKind::Sync(writer_lock) => {
                let Ok(mut writer) = writer_lock.lock() else {
                    return FlushOutcome::IoFailed;
                };
                let ok = writer.flush_and_close_all();
                if writer.is_read_only_fallback() {
                    FlushOutcome::ReadOnlyFallback
                } else if !ok || writer.had_io_error() {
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
                    let (next_guard, wait_res) = match async_backend
                        .wake_flusher
                        .wait_timeout(guard, wait_dur)
                    {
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

    /// Re-enables log acceptance if server shutdown was cancelled because an active session was busy.
    pub fn resume_accepting(&self) {
        if let BackendKind::Async(async_backend) = &self.core.backend {
            async_backend.accepting.store(true, Ordering::Release);
        }
    }

    /// Diagnostic snapshot of the `2 MiB` bounded ring buffer when running on read-only media.
    pub fn ring_snapshot(&self) -> Vec<String> {
        match &self.core.backend {
            BackendKind::Sync(writer_lock) => writer_lock
                .lock()
                .map(|w| w.ring_snapshot())
                .unwrap_or_default(),
            BackendKind::Async(async_backend) => async_backend
                .writer_ring_mirror
                .lock()
                .map(|v| v.clone())
                .unwrap_or_default(),
        }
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
        let attrs_obj = cst_collect::CollectedPayload::lifecycle(attributes).to_json_object();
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
            error: error.map(|e| ErrorDetail {
                error_kind: e.error_kind,
                error_code_namespace: e.error_code_namespace,
                error_code: e.error_code,
                error_message: scrub_unstructured_hard_secrets(&e.error_message),
            }),
            panic: None,
        };
        self.core.try_enqueue_record(record);
    }
}

// ---- Global `tracing::Subscriber` + `log::Log` diagnostic bridge ----

static ACTIVE_DIAGNOSTIC_CORE: OnceLock<RwLock<Option< std::sync::Weak<LoggerCore> >>> = OnceLock::new();
static BRIDGE_INSTALLED: OnceLock<()> = OnceLock::new();

static STATIC_LOG_BRIDGE: DiagnosticLogBridge = DiagnosticLogBridge;

pub fn install_global_diagnostic_bridge(handle: &LoggerHandle) {
    let slot = ACTIVE_DIAGNOSTIC_CORE.get_or_init(|| RwLock::new(None));
    if let Ok(mut guard) = slot.write() {
        *guard = Some(Arc::downgrade(&handle.core));
    }
    BRIDGE_INSTALLED.get_or_init(|| {
        let _ = tracing::subscriber::set_global_default(DiagnosticTracingSubscriber);
        let _ = log::set_logger(&STATIC_LOG_BRIDGE);
        log::set_max_level(log::LevelFilter::Debug);
    });
}

fn target_to_crate_name(target: &str) -> String {
    let head = target.split("::").next().unwrap_or("").trim();
    if head.is_empty() {
        return "unknown".to_owned();
    }
    if head.starts_with("gpui") {
        return "gpui".to_owned();
    }
    if head.starts_with("cst_") || head.starts_with("pi_") {
        return head.replace('_', "-");
    }
    head.to_owned()
}

struct DiagnosticFieldVisitor {
    skip_dedup: bool,
    message: String,
    attrs: Map<String, Value>,
}

impl tracing_core::field::Visit for DiagnosticFieldVisitor {
    fn record_bool(&mut self, field: &tracing_core::Field, value: bool) {
        if field.name() == "cst_collect_emitted" && value {
            self.skip_dedup = true;
            return;
        }
        self.attrs
            .insert(field.name().to_owned(), Value::Bool(value));
    }

    fn record_i64(&mut self, field: &tracing_core::Field, value: i64) {
        self.attrs
            .insert(field.name().to_owned(), Value::from(value));
    }

    fn record_u64(&mut self, field: &tracing_core::Field, value: u64) {
        self.attrs
            .insert(field.name().to_owned(), Value::from(value));
    }

    fn record_f64(&mut self, field: &tracing_core::Field, value: f64) {
        if value.is_finite() {
            self.attrs
                .insert(field.name().to_owned(), Value::from(value));
        }
    }

    fn record_str(&mut self, field: &tracing_core::Field, value: &str) {
        let clean = scrub_unstructured_hard_secrets(value);
        if field.name() == "message" {
            self.message = clean;
        } else {
            self.attrs.insert(field.name().to_owned(), Value::String(clean));
        }
    }

    fn record_debug(&mut self, field: &tracing_core::Field, value: &dyn std::fmt::Debug) {
        let formatted = scrub_unstructured_hard_secrets(&format!("{value:?}"));
        if field.name() == "message" {
            self.message = formatted;
        } else {
            self.attrs
                .insert(field.name().to_owned(), Value::String(formatted));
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
        let crate_name = target_to_crate_name(metadata.target());
        let module_path = metadata.module_path().unwrap_or(metadata.target());
        core.filter.allows_diagnostic(&crate_name, module_path, level)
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
        let crate_name = target_to_crate_name(meta.target());
        let module_path = meta.module_path().unwrap_or(meta.target());
        if !core.filter.allows_diagnostic(&crate_name, module_path, level) {
            return;
        }
        let mut visitor = DiagnosticFieldVisitor {
            skip_dedup: false,
            message: String::new(),
            attrs: Map::new(),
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
            module_path: module_path.to_owned(),
            event_name: "diagnostic.log".to_owned(),
            message: if visitor.message.is_empty() {
                meta.name().to_owned()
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
            attributes: (!visitor.attrs.is_empty()).then_some(visitor.attrs),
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
        let crate_name = target_to_crate_name(metadata.target());
        core.filter
            .allows_diagnostic(&crate_name, metadata.target(), level)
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
        let crate_name = target_to_crate_name(record.target());
        let module_path = record.module_path().unwrap_or(record.target());
        if !core.filter.allows_diagnostic(&crate_name, module_path, level) {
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
            module_path: module_path.to_owned(),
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

    fn flush(&self) {}
}

fn map_tracing_level(level: tracing_core::Level) -> SeverityLevel {
    match level {
        tracing_core::Level::TRACE | tracing_core::Level::DEBUG => SeverityLevel::Debug,
        tracing_core::Level::INFO => SeverityLevel::Info,
        tracing_core::Level::WARN => SeverityLevel::Warn,
        tracing_core::Level::ERROR => SeverityLevel::Error,
    }
}

fn map_log_level(level: log::Level) -> SeverityLevel {
    match level {
        log::Level::Trace | log::Level::Debug => SeverityLevel::Debug,
        log::Level::Info => SeverityLevel::Info,
        log::Level::Warn => SeverityLevel::Warn,
        log::Level::Error => SeverityLevel::Error,
    }
}
