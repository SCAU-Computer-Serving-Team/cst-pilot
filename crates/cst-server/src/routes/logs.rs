use std::sync::Arc;
use std::time::{Duration, Instant};

use cst_collect::{
    ErrorDetail, LifecycleAttributes, SeverityLevel, redact_hard_credentials, sanitize_url_or_path,
};
use http::{Method, Response, StatusCode};
use serde::Deserialize;

use crate::mode::CallerIdentity;
use crate::routes::{ApiError, SseOrBytesBody, current_http_request_id, empty_response};
use crate::state::ServerState;

const MAX_WEB_LOGS_PER_SECOND: u32 = 10;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WebLogRequestDto {
    level: String,
    event_name: String,
    message: String,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    attributes: Option<WebLogAttributesDto>,
    #[serde(default)]
    error: Option<WebLogErrorDto>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WebLogAttributesDto {
    #[serde(default)]
    worker_shard_count: Option<u32>,
    #[serde(default)]
    worker_state: Option<String>,
    #[serde(default)]
    route_path: Option<String>,
    #[serde(default)]
    http_status: Option<u16>,
    #[serde(default)]
    source_url: Option<String>,
    #[serde(default)]
    line_number: Option<u32>,
    #[serde(default)]
    column_number: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WebLogErrorDto {
    error_kind: String,
    #[serde(default)]
    error_code: Option<String>,
    error_message: String,
}

fn is_valid_session_id_token(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Pre-body rate limiter (`10` records/sec per `cst-web-session` epoch) invoked BEFORE reading
/// the HTTP request body so rate-limited floods are rejected early without recursive logging (`P1-07`).
pub(crate) fn precheck_web_log_admission(
    state: &ServerState,
    caller: CallerIdentity,
    method: &Method,
) -> Result<(), ApiError> {
    if *method != Method::POST {
        return Err(ApiError::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "仅支持 POST /api/logs/web",
        ));
    }
    let CallerIdentity::Web { cookie_epoch } = caller else {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "仅同源 Web 会话允许上报浏览器日志",
        ));
    };
    let mut rate_map = state.web_log_rate.lock().expect("web log rate lock");
    let now = Instant::now();
    rate_map.retain(|_, (win_start, _)| {
        now.saturating_duration_since(*win_start) < Duration::from_secs(10)
    });
    let entry = rate_map.entry(cookie_epoch).or_insert((now, 0));
    if now.saturating_duration_since(entry.0) >= Duration::from_secs(1) {
        *entry = (now, 1);
    } else if entry.1 >= MAX_WEB_LOGS_PER_SECOND {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "浏览器日志上报超过每秒限额",
        ));
    } else {
        entry.1 += 1;
    }
    Ok(())
}

pub async fn handle_logs_route(
    state: &Arc<ServerState>,
    caller: CallerIdentity,
    method: &Method,
    pathname: &str,
    raw_body: &[u8],
) -> Result<Option<Response<SseOrBytesBody>>, ApiError> {
    if pathname != "/api/logs/web" {
        return Ok(None);
    }
    if *method != Method::POST {
        return Err(ApiError::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "仅支持 POST /api/logs/web",
        ));
    }

    if !matches!(caller, CallerIdentity::Web { .. }) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "仅同源 Web 会话允许上报浏览器日志",
        ));
    }

    let payload: WebLogRequestDto = serde_json::from_slice(raw_body).map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "浏览器日志请求格式无效",
        )
    })?;

    let level = match payload.level.trim() {
        "debug" => SeverityLevel::Debug,
        "info" => SeverityLevel::Info,
        "warn" => SeverityLevel::Warn,
        "error" => SeverityLevel::Error,
        _ => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "浏览器日志级别仅允许 debug、info、warn 或 error",
            ));
        }
    };

    let canonical_event_name: &'static str = match payload.event_name.trim() {
        "web.unhandled_error" => "web.unhandled_error",
        "web.worker_state" => "web.worker_state",
        "web.api_failure" => "web.api_failure",
        _ => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "不支持的浏览器日志事件名",
            ));
        }
    };

    let message = payload.message.trim();
    if message.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "浏览器日志消息不能为空",
        ));
    }

    let verified_session_id = if let Some(raw_sid) = payload.session_id.as_deref() {
        let trimmed = raw_sid.trim();
        if trimmed.is_empty() {
            None
        } else {
            if !is_valid_session_id_token(trimmed) || !state.pool.has_known_session(trimmed).await {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "关联会话标识无效或不存在",
                ));
            }
            Some(trimmed.to_owned())
        }
    } else {
        None
    };

    // Body collection and session lookup can outlast the epoch checked at the entry point.
    let _admission = state
        .mode
        .admit_write(caller, None)
        .await
        .map_err(crate::auth_guard::AuthGuardError::from)?;

    if let Some(logger) = &state.logger {
        let attrs_in = payload.attributes.unwrap_or_default();
        let attrs = LifecycleAttributes {
            worker_shard_count: attrs_in.worker_shard_count,
            worker_state: attrs_in
                .worker_state
                .as_deref()
                .map(redact_hard_credentials),
            route_path: attrs_in
                .route_path
                .as_deref()
                .map(sanitize_url_or_path)
                .map(|s| redact_hard_credentials(&s)),
            http_status: attrs_in.http_status,
            source_url: attrs_in
                .source_url
                .as_deref()
                .map(sanitize_url_or_path)
                .map(|s| redact_hard_credentials(&s)),
            line_number: attrs_in.line_number,
            column_number: attrs_in.column_number,
            ..Default::default()
        };
        let err = payload.error.map(|e| ErrorDetail {
            error_kind: redact_hard_credentials(&e.error_kind),
            error_code_namespace: Some("web".to_owned()),
            error_code: e.error_code.as_deref().map(redact_hard_credentials),
            error_message: redact_hard_credentials(&e.error_message),
        });
        logger.record_web_event(
            level,
            canonical_event_name,
            redact_hard_credentials(message),
            verified_session_id,
            current_http_request_id(),
            attrs,
            err,
        );
    }

    Ok(Some(empty_response(StatusCode::NO_CONTENT)))
}
