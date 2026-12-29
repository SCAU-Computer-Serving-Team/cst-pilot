pub mod app;
pub mod auth;
pub mod capture;
pub mod events;
pub mod exports;
pub mod insights;
pub mod lifecycle;
pub mod logs;
pub mod models;
pub mod sessions;
pub mod settings;
pub mod static_files;
pub mod usage;
pub mod voice;

use std::collections::HashMap;
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::Bytes;
use cst_kit::auth::custom_provider::{CustomProviderError, CustomProviderErrorKind};
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use http_body::{Body, Frame};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

/// Deserializes optional request DTO fields while strictly rejecting explicit `null`.
/// Combine with `#[serde(default)]` so omitted keys become `MaybeOmitted::Omitted`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum MaybeOmitted<T> {
    #[default]
    Omitted,
    Present(T),
}

impl<T> MaybeOmitted<T> {
    pub fn is_present(&self) -> bool {
        matches!(self, Self::Present(_))
    }

    pub fn into_option(self) -> Option<T> {
        match self {
            Self::Omitted => None,
            Self::Present(v) => Some(v),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for MaybeOmitted<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::deserialize(deserializer).map(Self::Present)
    }
}

use crate::auth_guard::{AuthGuardError, authenticate_api_request, validate_host_and_origin};
use crate::error::{MutationError, ServiceError, ServiceErrorKind};
use crate::locks::StorageError;
use crate::mode::ModeRejection;
use crate::session::SessionPoolError;
use crate::session::attachments::AttachmentError;
use crate::session::events::{SseStreamBody, browser_json_string};
use crate::session::inbox::InboxError;
use crate::session::interactions::BitLockerRespondError;
use crate::session::receipts::ReceiptError;
use crate::session::slot::CompactSessionError;
use crate::settings::SettingsError;
use crate::state::ServerState;

pub enum SseOrBytesBody {
    Bytes(Full<Bytes>),
    Sse(SseStreamBody),
}

impl Body for SseOrBytesBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.get_mut() {
            Self::Bytes(full) => Pin::new(full).poll_frame(cx),
            Self::Sse(sse) => Pin::new(sse).poll_frame(cx),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    pub session_id: Option<String>,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            session_id: None,
        }
    }

    pub fn with_session_id(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }

    pub fn from_config_err(msg: String) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "configuration_unavailable",
            msg,
        )
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<ServiceError> for ApiError {
    fn from(error: ServiceError) -> Self {
        let status = match error.kind {
            ServiceErrorKind::InvalidInput => StatusCode::BAD_REQUEST,
            ServiceErrorKind::Conflict => StatusCode::CONFLICT,
            ServiceErrorKind::NotFound => StatusCode::NOT_FOUND,
            ServiceErrorKind::AccessDenied => StatusCode::FORBIDDEN,
            ServiceErrorKind::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            ServiceErrorKind::Busy => StatusCode::TOO_MANY_REQUESTS,
            ServiceErrorKind::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            ServiceErrorKind::Timeout => StatusCode::GATEWAY_TIMEOUT,
            ServiceErrorKind::StorageFull => StatusCode::INSUFFICIENT_STORAGE,
            ServiceErrorKind::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self::new(status, error.code, error.message)
    }
}

impl From<MutationError<ApiError>> for ApiError {
    fn from(error: MutationError<ApiError>) -> Self {
        match error {
            MutationError::InvalidKey => Self::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "缺少有效的去重键",
            ),
            MutationError::Admission(error) => error.into(),
            MutationError::Receipt(error) => error.into(),
            MutationError::Action(error) => error,
        }
    }
}

impl From<AuthGuardError> for ApiError {
    fn from(err: AuthGuardError) -> Self {
        Self {
            status: err.status,
            code: err.code,
            message: err.message,
            session_id: None,
        }
    }
}

impl From<ModeRejection> for ApiError {
    fn from(rej: ModeRejection) -> Self {
        let status = StatusCode::from_u16(rej.status_code()).unwrap_or(StatusCode::CONFLICT);
        Self::new(status, rej.code(), rej.message())
    }
}

impl From<StorageError> for ApiError {
    fn from(err: StorageError) -> Self {
        let status =
            StatusCode::from_u16(err.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        Self::new(status, err.code(), err.message)
    }
}

impl From<SessionPoolError> for ApiError {
    fn from(err: SessionPoolError) -> Self {
        let status = StatusCode::from_u16(err.status_code()).unwrap_or(StatusCode::BAD_REQUEST);
        Self::new(status, err.code(), err.message().to_owned())
    }
}

impl From<InboxError> for ApiError {
    fn from(err: InboxError) -> Self {
        match err {
            InboxError::InvalidInput(m) => Self::new(StatusCode::BAD_REQUEST, "invalid_request", m),
            InboxError::Conflict(m) => Self::new(StatusCode::CONFLICT, "conflict", m),
            InboxError::Corrupted(m) => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "configuration_unavailable",
                m,
            ),
            InboxError::Storage(s) => Self::from(s),
        }
    }
}

impl From<AttachmentError> for ApiError {
    fn from(err: AttachmentError) -> Self {
        match err {
            AttachmentError::InvalidInput(m) => {
                Self::new(StatusCode::BAD_REQUEST, "invalid_request", m)
            }
            AttachmentError::NotFound => {
                Self::new(StatusCode::NOT_FOUND, "not_found", "图片不存在")
            }
            AttachmentError::Storage(s) => Self::from(s),
        }
    }
}

impl From<ReceiptError> for ApiError {
    fn from(err: ReceiptError) -> Self {
        match err {
            ReceiptError::InvalidKey(m) => Self::new(StatusCode::BAD_REQUEST, "invalid_request", m),
            ReceiptError::Conflict(m) => Self::new(StatusCode::CONFLICT, "conflict", m),
            ReceiptError::Corrupted(m) => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "configuration_unavailable",
                m,
            ),
            ReceiptError::Storage(s) => Self::from(s),
            ReceiptError::Action(m) => Self::new(StatusCode::BAD_REQUEST, "invalid_request", m),
            ReceiptError::StructuredAction {
                status,
                code,
                message,
            } => Self::new(
                StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                code,
                message,
            ),
        }
    }
}

impl From<SettingsError> for ApiError {
    fn from(err: SettingsError) -> Self {
        let status = StatusCode::from_u16(err.status_code()).unwrap_or(StatusCode::BAD_REQUEST);
        Self::new(status, err.code(), err.message().to_owned())
    }
}

impl From<CompactSessionError> for ApiError {
    fn from(err: CompactSessionError) -> Self {
        let status = StatusCode::from_u16(err.status_code()).unwrap_or(StatusCode::CONFLICT);
        Self::new(status, err.code(), err.message().to_owned())
    }
}

impl From<BitLockerRespondError> for ApiError {
    fn from(err: BitLockerRespondError) -> Self {
        let status = StatusCode::from_u16(err.status_code()).unwrap_or(StatusCode::BAD_REQUEST);
        Self::new(status, err.code(), err.message())
    }
}

impl From<CustomProviderError> for ApiError {
    fn from(err: CustomProviderError) -> Self {
        match err.kind {
            CustomProviderErrorKind::Conflict => {
                Self::new(StatusCode::CONFLICT, "config_conflict", err.message)
            }
            CustomProviderErrorKind::ConfigurationUnavailable => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "configuration_unavailable",
                err.message,
            ),
            CustomProviderErrorKind::InvalidInput => {
                Self::new(StatusCode::BAD_REQUEST, "invalid_request", err.message)
            }
        }
    }
}

pub fn json_response(
    status: StatusCode,
    value: &Value,
    method: &Method,
) -> Response<SseOrBytesBody> {
    let serialized = browser_json_string(value);
    let bytes = Bytes::from(serialized.into_bytes());
    let len = bytes.len();
    let body_bytes = if *method == Method::HEAD {
        Bytes::new()
    } else {
        bytes
    };
    bytes_response(
        status,
        "application/json; charset=utf-8",
        "no-store",
        len,
        body_bytes,
    )
}

pub fn error_response(err: &ApiError) -> Response<SseOrBytesBody> {
    let mut detail = serde_json::Map::new();
    detail.insert("code".to_owned(), json!(err.code));
    detail.insert("message".to_owned(), json!(err.message));
    if let Some(ref sid) = err.session_id {
        detail.insert("sessionId".to_owned(), json!(sid));
    }
    let body = json!({ "error": Value::Object(detail) });
    json_response(err.status, &body, &Method::GET)
}

pub fn bytes_response(
    status: StatusCode,
    content_type: &str,
    cache_control: &str,
    content_length: usize,
    body: Bytes,
) -> Response<SseOrBytesBody> {
    let mut resp = Response::new(SseOrBytesBody::Bytes(Full::new(body)));
    *resp.status_mut() = status;
    let headers = resp.headers_mut();
    if let Ok(ct) = HeaderValue::from_str(content_type) {
        headers.insert(http::header::CONTENT_TYPE, ct);
    }
    if let Ok(cc) = HeaderValue::from_str(cache_control) {
        headers.insert(http::header::CACHE_CONTROL, cc);
    }
    if let Ok(cl) = HeaderValue::from_str(&content_length.to_string()) {
        headers.insert(http::header::CONTENT_LENGTH, cl);
    }
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    headers.insert(http::header::CONNECTION, HeaderValue::from_static("close"));
    resp
}

pub fn empty_response(status: StatusCode) -> Response<SseOrBytesBody> {
    let mut resp = Response::new(SseOrBytesBody::Bytes(Full::new(Bytes::new())));
    *resp.status_mut() = status;
    let headers = resp.headers_mut();
    headers.insert(
        http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    headers.insert(http::header::CONNECTION, HeaderValue::from_static("close"));
    resp
}

pub fn sse_response(sse_body: SseStreamBody) -> Response<SseOrBytesBody> {
    let mut resp = Response::new(SseOrBytesBody::Sse(sse_body));
    *resp.status_mut() = StatusCode::OK;
    let headers = resp.headers_mut();
    headers.insert(
        http::header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    headers.insert(
        http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    headers.insert(
        http::header::CONNECTION,
        HeaderValue::from_static("keep-alive"),
    );
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    resp
}

pub fn read_json_body(raw_body: &[u8], max_bytes: usize) -> Result<Value, ApiError> {
    if raw_body.len() > max_bytes {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "invalid_request",
            "请求体超出允许体积上限",
        ));
    }
    if raw_body.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(raw_body)
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid_json", "请求须为有效 JSON"))
}

pub fn parse_query_params(query: Option<&str>) -> HashMap<String, String> {
    let Some(q) = query else {
        return HashMap::new();
    };
    url::form_urlencoded::parse(q.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

async fn collect_request_body(
    mut body: Incoming,
    max_bytes: usize,
) -> Result<zeroize::Zeroizing<Vec<u8>>, ApiError> {
    let mut buf = zeroize::Zeroizing::new(Vec::new());
    while let Some(frame_res) = body.frame().await {
        let frame = frame_res.map_err(|_| {
            ApiError::new(StatusCode::BAD_REQUEST, "invalid_request", "请求体读取失败")
        })?;
        if let Ok(data) = frame.into_data() {
            if buf.len().saturating_add(data.len()) > max_bytes {
                return Err(ApiError::new(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "invalid_request",
                    "请求体超出允许体积上限",
                ));
            }
            buf.extend_from_slice(&data);
        }
    }
    Ok(buf)
}

tokio::task_local! {
    static CURRENT_HTTP_REQUEST_ID: Option<String>;
}

/// Returns the single-request `X-CST-Request-Id` bound to the active HTTP handler (never inherited by spawned background tasks).
pub fn current_http_request_id() -> Option<String> {
    CURRENT_HTTP_REQUEST_ID
        .try_with(Clone::clone)
        .ok()
        .flatten()
}

fn resolve_or_mint_http_request_id(headers: &HeaderMap) -> String {
    if let Some(valid) = headers
        .get("x-cst-request-id")
        .and_then(|v| v.to_str().ok())
        .and_then(cst_collect::validate_http_request_id)
    {
        return valid.to_owned();
    }
    static REQ_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = REQ_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("srv_{:x}_{seq:x}", std::process::id())
}

fn extract_route_session_id(pathname: &str) -> Option<String> {
    let rest = pathname.strip_prefix("/api/sessions/")?;
    let seg = rest.split('/').next().unwrap_or("").trim();
    if seg.is_empty()
        || seg == "search"
        || seg.len() > 64
        || !seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    Some(seg.to_owned())
}

fn attach_request_id_header(
    mut resp: Response<SseOrBytesBody>,
    req_id: &str,
) -> Response<SseOrBytesBody> {
    if let Ok(val) = HeaderValue::from_str(req_id) {
        resp.headers_mut().insert("x-cst-request-id", val);
    }
    resp
}

pub async fn handle_http_request(
    state: Arc<ServerState>,
    req: Request<Incoming>,
    conn_cancel: CancellationToken,
) -> Result<Response<SseOrBytesBody>, Infallible> {
    let started = std::time::Instant::now();
    let method = req.method().clone();
    let raw_path = req.uri().path().to_owned();
    let query = req.uri().query().map(str::to_owned);
    let headers: HeaderMap = req.headers().clone();
    let req_id = resolve_or_mint_http_request_id(&headers);
    let sanitized_route = match &query {
        Some(q) if !q.is_empty() => cst_collect::sanitize_url_or_path(&format!("{raw_path}?{q}")),
        _ => cst_collect::sanitize_url_or_path(&raw_path),
    };

    let port = state.port();
    if let Err(err) = validate_host_and_origin(&method, &headers, port) {
        let api_err = ApiError::from(err);
        emit_http_rejected(
            &state,
            &method,
            &sanitized_route,
            api_err.status.as_u16(),
            api_err.code,
            &api_err.message,
            &req_id,
        );
        return Ok(attach_request_id_header(error_response(&api_err), &req_id));
    }

    let Ok(decoded_cow) = percent_decode_str(&raw_path).decode_utf8() else {
        let api_err = ApiError::new(StatusCode::BAD_REQUEST, "invalid_path", "页面地址无效。");
        emit_http_rejected(
            &state,
            &method,
            &sanitized_route,
            400,
            "invalid_path",
            "页面地址无效。",
            &req_id,
        );
        return Ok(attach_request_id_header(error_response(&api_err), &req_id));
    };
    let pathname = decoded_cow.into_owned();

    if pathname != "/api" && !pathname.starts_with("/api/") {
        let resp = static_files::serve_static_or_spa(
            &method,
            &pathname,
            query.as_deref(),
            &headers,
            state.static_dir(),
            state.fonts_dir(),
            &state.mode,
        )
        .await;
        return Ok(attach_request_id_header(resp, &req_id));
    }

    let caller = match authenticate_api_request(
        &method,
        &pathname,
        &headers,
        port,
        state.app_token(),
        &state.mode,
    )
    .await
    {
        Ok(c) => c,
        Err(err) => {
            let api_err = ApiError::from(err);
            emit_http_rejected(
                &state,
                &method,
                &sanitized_route,
                api_err.status.as_u16(),
                api_err.code,
                &api_err.message,
                &req_id,
            );
            return Ok(attach_request_id_header(error_response(&api_err), &req_id));
        }
    };

    // Pre-body rate & caller gate for `/api/logs/web` (`P1-07`, never recursively self-logs).
    if pathname == "/api/logs/web"
        && let Err(err) = logs::precheck_web_log_admission(&state, caller, &method)
    {
        return Ok(attach_request_id_header(error_response(&err), &req_id));
    }

    let is_messages_post = method == Method::POST
        && pathname.starts_with("/api/sessions/")
        && pathname.ends_with("/messages");
    let is_capture_submit = method == Method::POST && pathname == "/api/capture/submit";
    let is_capture_submit_raw = method == Method::POST
        && pathname == "/api/capture/submit-raw"
        && matches!(caller, crate::mode::CallerIdentity::App);
    let is_voice_transcribe = method == Method::POST && pathname == "/api/voice/transcribe";
    let is_voice_polish = method == Method::POST && pathname == "/api/voice/polish";
    let is_voice_stream_data = method == Method::POST
        && pathname.starts_with("/api/voice/stream/")
        && (pathname.ends_with("/chunk") || pathname.ends_with("/finish"));
    let max_body_limit = if pathname == "/api/logs/web" {
        8 * 1024
    } else if is_capture_submit_raw {
        cst_capture::MAX_LOSSLESS_CAPTURE_BYTES
    } else if is_voice_transcribe {
        voice::MAX_VOICE_TRANSCRIBE_BODY_BYTES
    } else if is_voice_polish {
        voice::MAX_VOICE_POLISH_BODY_BYTES
    } else if is_voice_stream_data {
        voice::MAX_VOICE_STREAM_CHUNK_BYTES
    } else if is_messages_post || is_capture_submit {
        17 * 1024 * 1024
    } else {
        128 * 1024
    };

    let raw_body = match collect_request_body(req.into_body(), max_body_limit).await {
        Ok(b) => b,
        Err(err) => {
            if pathname != "/api/logs/web" {
                emit_http_rejected(
                    &state,
                    &method,
                    &sanitized_route,
                    err.status.as_u16(),
                    err.code,
                    &err.message,
                    &req_id,
                );
            }
            return Ok(attach_request_id_header(error_response(&err), &req_id));
        }
    };

    let route_res = CURRENT_HTTP_REQUEST_ID
        .scope(
            Some(req_id.clone()),
            Box::pin(dispatch_api_route(
                &state,
                caller,
                &method,
                &pathname,
                query.as_deref(),
                &headers,
                &raw_body,
                conn_cancel,
            )),
        )
        .await;

    let resp = match route_res {
        Ok(Some(resp)) => resp,
        Ok(None) => error_response(&ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "接口不存在",
        )),
        Err(err) => {
            if matches!(
                err.code,
                "update_in_progress"
                    | "configuration_unavailable"
                    | "conflict"
                    | "web_mode_active"
                    | "web_mode_inactive"
                    | "forbidden"
                    | "unauthorized"
            ) {
                emit_http_rejected(
                    &state,
                    &method,
                    &sanitized_route,
                    err.status.as_u16(),
                    err.code,
                    &err.message,
                    &req_id,
                );
            }
            error_response(&err)
        }
    };

    let status_u16 = resp.status().as_u16();
    // Avoid recursive self-logging on `/api/logs/web` and keep high-frequency `/api/health` at debug.
    if pathname != "/api/logs/web" {
        let dur_ms = started.elapsed().as_millis() as u64;
        let caller_kind = match caller {
            crate::mode::CallerIdentity::App => "app",
            crate::mode::CallerIdentity::Web { .. } => "web",
        };
        let lvl = if status_u16 >= 500 {
            cst_collect::SeverityLevel::Error
        } else if pathname == "/api/health" {
            cst_collect::SeverityLevel::Debug
        } else {
            cst_collect::SeverityLevel::Info
        };
        let route_sid = extract_route_session_id(&pathname);
        cst_collect::emit_collected!(
            state.host.collection_hub(),
            cst_collect::EventDomain::Server,
            lvl,
            "server.http_completed",
            format!("{} {} -> {status_u16}", method.as_str(), pathname) => |d| d
                .with_session_id(route_sid)
                .with_http_request_id(Some(req_id.clone()))
                .with_duration_ms(Some(dur_ms))
                .with_attributes(cst_collect::CollectedPayload::server(
                    cst_collect::ServerAttributes {
                        http_method: Some(method.as_str().to_owned()),
                        route_path: Some(sanitized_route),
                        http_status: Some(status_u16),
                        caller_kind: Some(caller_kind.to_owned()),
                        ..Default::default()
                    },
                ))
        );
    }

    Ok(attach_request_id_header(resp, &req_id))
}

fn emit_http_rejected(
    state: &ServerState,
    method: &Method,
    sanitized_route: &str,
    status: u16,
    code: &str,
    message: &str,
    req_id: &str,
) {
    if sanitized_route.starts_with("/api/logs/web") {
        return;
    }
    if code == "update_in_progress" {
        cst_collect::emit_collected!(
            state.host.collection_hub(),
            cst_collect::EventDomain::Server,
            cst_collect::SeverityLevel::Warn,
            "server.activity_gate_blocked",
            format!("升级切换期间已阻断写入请求：{sanitized_route}") => |d| d
                .with_http_request_id(Some(req_id.to_owned()))
                .with_attributes(cst_collect::CollectedPayload::server(
                    cst_collect::ServerAttributes {
                        http_method: Some(method.as_str().to_owned()),
                        route_path: Some(sanitized_route.to_owned()),
                        blocked_operation: Some(format!("{} {sanitized_route}", method.as_str())),
                        ..Default::default()
                    },
                ))
        );
    } else if code == "configuration_unavailable" {
        cst_collect::emit_collected!(
            state.host.collection_hub(),
            cst_collect::EventDomain::Lifecycle,
            cst_collect::SeverityLevel::Warn,
            "lifecycle.config_corrupt_fallback",
            format!("配置读取不可用并保留原文件：{sanitized_route}") => |d| d
                .with_http_request_id(Some(req_id.to_owned()))
                .with_attributes(cst_collect::CollectedPayload::lifecycle(
                    cst_collect::LifecycleAttributes {
                        config_file: Some(sanitized_route.to_owned()),
                        ..Default::default()
                    },
                ))
        );
    } else if code == "conflict"
        && (sanitized_route.starts_with("/api/settings")
            || sanitized_route.starts_with("/api/app/settings")
            || sanitized_route.starts_with("/api/models"))
    {
        cst_collect::emit_collected!(
            state.host.collection_hub(),
            cst_collect::EventDomain::Lifecycle,
            cst_collect::SeverityLevel::Warn,
            "lifecycle.config_conflict",
            format!("配置写请求发生版本冲突：{sanitized_route}") => |d| d
                .with_http_request_id(Some(req_id.to_owned()))
                .with_attributes(cst_collect::CollectedPayload::lifecycle(
                    cst_collect::LifecycleAttributes {
                        config_file: Some(sanitized_route.to_owned()),
                        ..Default::default()
                    },
                ))
        );
    }
    cst_collect::emit_collected!(
        state.host.collection_hub(),
        cst_collect::EventDomain::Server,
        cst_collect::SeverityLevel::Warn,
        "server.http_rejected",
        format!("本机 HTTP 请求被拒绝：{code}") => |d| d
            .with_http_request_id(Some(req_id.to_owned()))
            .with_attributes(cst_collect::CollectedPayload::server(
                cst_collect::ServerAttributes {
                    http_method: Some(method.as_str().to_owned()),
                    route_path: Some(sanitized_route.to_owned()),
                    http_status: Some(status),
                    reject_reason: Some(code.to_owned()),
                    ..Default::default()
                },
            ))
            .with_error(cst_collect::ErrorDetail::with_code(
                "http_rejected",
                "server_guard",
                code,
                message,
            ))
    );
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_api_route(
    state: &Arc<ServerState>,
    caller: crate::mode::CallerIdentity,
    method: &Method,
    pathname: &str,
    query: Option<&str>,
    headers: &HeaderMap,
    raw_body: &[u8],
    conn_cancel: CancellationToken,
) -> Result<Option<Response<SseOrBytesBody>>, ApiError> {
    if pathname == "/api/app" || pathname.starts_with("/api/app/") {
        return Box::pin(app::handle_app_route(
            state,
            method,
            pathname,
            headers,
            raw_body,
            conn_cancel,
        ))
        .await;
    }

    if let Some(resp) = Box::pin(logs::handle_logs_route(
        state, caller, method, pathname, raw_body,
    ))
    .await?
    {
        return Ok(Some(resp));
    }

    if let Some(resp) = Box::pin(lifecycle::handle_lifecycle_route(
        state, caller, method, pathname, query, raw_body,
    ))
    .await?
    {
        return Ok(Some(resp));
    }

    if let Some(resp) = Box::pin(events::handle_events_route(
        state,
        caller,
        method,
        pathname,
        query,
        headers,
        raw_body,
        conn_cancel.clone(),
    ))
    .await?
    {
        return Ok(Some(resp));
    }

    if let Some(resp) = Box::pin(capture::handle_capture_route(
        state, caller, method, pathname, query, headers, raw_body,
    ))
    .await?
    {
        return Ok(Some(resp));
    }

    if let Some(resp) = Box::pin(voice::handle_voice_route(
        state, caller, method, pathname, headers, raw_body,
    ))
    .await?
    {
        return Ok(Some(resp));
    }

    if let Some(resp) = Box::pin(settings::handle_settings_route(
        state, caller, method, pathname, query, headers, raw_body,
    ))
    .await?
    {
        return Ok(Some(resp));
    }

    if let Some(resp) = Box::pin(models::handle_models_route(
        state, caller, method, pathname, query, headers, raw_body,
    ))
    .await?
    {
        return Ok(Some(resp));
    }

    if let Some(resp) = Box::pin(auth::handle_auth_route(
        state,
        caller,
        method,
        pathname,
        query,
        headers,
        raw_body,
        conn_cancel.clone(),
    ))
    .await?
    {
        return Ok(Some(resp));
    }

    if let Some(resp) = Box::pin(exports::handle_exports_route(
        state, caller, method, pathname, query, headers, raw_body,
    ))
    .await?
    {
        return Ok(Some(resp));
    }

    if let Some(resp) = Box::pin(insights::handle_insights_route(
        state,
        method,
        pathname,
        query,
        conn_cancel.clone(),
    ))
    .await?
    {
        return Ok(Some(resp));
    }

    if let Some(resp) = Box::pin(usage::handle_usage_route(state, method, pathname)).await? {
        return Ok(Some(resp));
    }

    if let Some(resp) = Box::pin(sessions::handle_sessions_route(
        state,
        caller,
        method,
        pathname,
        query,
        headers,
        raw_body,
        conn_cancel,
    ))
    .await?
    {
        return Ok(Some(resp));
    }

    Ok(None)
}
