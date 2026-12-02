use std::borrow::Cow;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::domain::{EventDomain, EventOrigin, ProcessRole, SeverityLevel};

/// Structured error detail with non-abbreviated camelCase field names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorDetail {
    pub error_kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code_namespace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    pub error_message: String,
}

impl ErrorDetail {
    pub fn new(error_kind: impl Into<String>, error_message: impl Into<String>) -> Self {
        Self {
            error_kind: error_kind.into(),
            error_code_namespace: None,
            error_code: None,
            error_message: error_message.into(),
        }
    }

    pub fn with_code(
        error_kind: impl Into<String>,
        namespace: impl Into<String>,
        code: impl Into<String>,
        error_message: impl Into<String>,
    ) -> Self {
        Self {
            error_kind: error_kind.into(),
            error_code_namespace: Some(namespace.into()),
            error_code: Some(code.into()),
            error_message: error_message.into(),
        }
    }
}

/// Domain 1 (`process.*`) structured attributes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessAttributes {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kit_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_admin: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_platform: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_display_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_arch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_windows_pe: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logical_width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logical_height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dpi_scale: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wakeup_outcome: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_origin: Option<String>,
}

/// Domain 2 (`desktop.*` / `tui.*`) structured attributes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopAttributes {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_view: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logical_width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logical_height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shader_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pipeline_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ime_active: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reject_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachment_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setting_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setting_value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub columns: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<u16>,
}

/// Domain 3 (`client.*`) structured attributes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientAttributes {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discovery_outcome: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spawned_by_client: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elevation_result: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sse_stream: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reconnect_attempt: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay_gap_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incoming_revision: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_watermark: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt_status: Option<String>,
}

/// Domain 4 (`server.*` / `inbox.*` / `search.*` / `export.*`) structured attributes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerAttributes {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caller_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reject_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_app_connections: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_operation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inbox_item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inbox_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query_chars: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_session_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub export_stage: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub export_format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact_path: Option<String>,
}

/// Domain 5 (`session.*`) structured attributes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionAttributes {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_generation: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_chars: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachment_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_entry_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens_before_compaction: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub triggered_by_overflow: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compaction_outcome: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reconciled_target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_entry_id: Option<String>,
}

/// Domain 6 (`model.*`) structured attributes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelAttributes {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt_index: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_delay_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_delta_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delta_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_cost: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint_url: Option<String>,
}

/// Domain 7 (`tool.*`) structured attributes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAttributes {
    pub tool_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_scope: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments_summary: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub substage_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_wait_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unreadable_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scan_truncated: Option<bool>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub encoding_counts: BTreeMap<String, u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guard_policy: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rejected_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_action: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_degraded: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_truncated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivered_item_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runbook_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_fetch_mode: Option<String>,
}

/// Domain 8 (`lifecycle.*` / `auth.*` / `update.*` / `telemetry.*` / `web.*`) structured attributes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleAttributes {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oauth_step: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_passed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downloaded_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archive_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rejected_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker_shard_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_number: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column_number: Option<u32>,
}

/// Typed structured event payload serialized directly as the `attributes` JSON object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CollectedPayload {
    Process(Box<ProcessAttributes>),
    Desktop(Box<DesktopAttributes>),
    Client(Box<ClientAttributes>),
    Server(Box<ServerAttributes>),
    Session(Box<SessionAttributes>),
    Model(Box<ModelAttributes>),
    Tool(Box<ToolAttributes>),
    Lifecycle(Box<LifecycleAttributes>),
    Custom(Map<String, Value>),
}

impl CollectedPayload {
    pub fn process(attrs: ProcessAttributes) -> Self {
        Self::Process(Box::new(attrs))
    }

    pub fn desktop(attrs: DesktopAttributes) -> Self {
        Self::Desktop(Box::new(attrs))
    }

    pub fn client(attrs: ClientAttributes) -> Self {
        Self::Client(Box::new(attrs))
    }

    pub fn server(attrs: ServerAttributes) -> Self {
        Self::Server(Box::new(attrs))
    }

    pub fn session(attrs: SessionAttributes) -> Self {
        Self::Session(Box::new(attrs))
    }

    pub fn model(attrs: ModelAttributes) -> Self {
        Self::Model(Box::new(attrs))
    }

    pub fn tool(attrs: ToolAttributes) -> Self {
        Self::Tool(Box::new(attrs))
    }

    pub fn lifecycle(attrs: LifecycleAttributes) -> Self {
        Self::Lifecycle(Box::new(attrs))
    }

    pub fn to_json_object(&self) -> Option<Map<String, Value>> {
        match serde_json::to_value(self).ok()? {
            Value::Object(map) if !map.is_empty() => Some(map),
            _ => None,
        }
    }
}

/// Canonical event envelope produced across all 8 domains (`doc/collect/API.md`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectedEvent {
    pub timestamp: String,
    pub domain: EventDomain,
    pub level: SeverityLevel,
    pub process_name: ProcessRole,
    pub process_id: u32,
    pub process_instance_id: String,
    pub event_origin: EventOrigin,
    pub crate_name: Cow<'static, str>,
    pub module_path: Cow<'static, str>,
    pub event_name: Cow<'static, str>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gateway_request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attributes: Option<CollectedPayload>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorDetail>,
}

/// Ergonomic builder stamped by [`crate::CollectionHub`] with process identity and timestamp.
#[derive(Clone, Debug)]
pub struct EventDraft {
    pub domain: EventDomain,
    pub level: SeverityLevel,
    pub event_origin: EventOrigin,
    pub crate_name: Cow<'static, str>,
    pub module_path: Cow<'static, str>,
    pub event_name: Cow<'static, str>,
    pub message: String,
    pub session_id: Option<String>,
    pub gateway_request_id: Option<String>,
    pub http_request_id: Option<String>,
    pub tool_call_id: Option<String>,
    pub duration_ms: Option<u64>,
    pub attributes: Option<CollectedPayload>,
    pub error: Option<ErrorDetail>,
}

impl EventDraft {
    pub fn new(
        domain: EventDomain,
        level: SeverityLevel,
        crate_name: &'static str,
        module_path: &'static str,
        event_name: &'static str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            domain,
            level,
            event_origin: EventOrigin::NativeProcess,
            crate_name: Cow::Borrowed(crate_name),
            module_path: Cow::Borrowed(module_path),
            event_name: Cow::Borrowed(event_name),
            message: message.into(),
            session_id: None,
            gateway_request_id: None,
            http_request_id: None,
            tool_call_id: None,
            duration_ms: None,
            attributes: None,
            error: None,
        }
    }

    pub fn with_origin(mut self, origin: EventOrigin) -> Self {
        self.event_origin = origin;
        self
    }

    pub fn with_session_id(mut self, session_id: Option<String>) -> Self {
        self.session_id = session_id.filter(|s| !s.is_empty());
        self
    }

    pub fn with_gateway_request_id(mut self, gateway_request_id: Option<String>) -> Self {
        self.gateway_request_id = gateway_request_id.filter(|s| !s.is_empty());
        self
    }

    pub fn with_http_request_id(mut self, http_request_id: Option<String>) -> Self {
        self.http_request_id = http_request_id
            .and_then(|id| crate::validate_http_request_id(&id).map(str::to_owned));
        self
    }

    pub fn with_tool_call_id(mut self, tool_call_id: Option<String>) -> Self {
        self.tool_call_id = tool_call_id.filter(|s| !s.is_empty());
        self
    }

    pub fn with_duration_ms(mut self, duration_ms: Option<u64>) -> Self {
        self.duration_ms = duration_ms;
        self
    }

    pub fn with_attributes(mut self, attributes: CollectedPayload) -> Self {
        self.attributes = Some(attributes);
        self
    }

    pub fn with_error(mut self, error: ErrorDetail) -> Self {
        self.error = Some(error);
        self
    }
}
