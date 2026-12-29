use std::collections::HashMap;

use bytes::Bytes;
use chrono::NaiveDate;
use http::{Method, Response, StatusCode};
use percent_encoding::percent_decode_str;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::routes::{ApiError, SseOrBytesBody, bytes_response};
use crate::session::attachments::is_valid_session_id_key;
use crate::session::events::sanitize_browser_json_in_place;
use crate::session::insights::InsightsOverviewQuery;
use crate::state::ServerState;

/// 将大型上下文洞察响应的序列化与原地脱敏放到阻塞池执行，避免阻塞 Tokio 异步线程并避免二次深拷贝（M3-P2-02）。
async fn serialize_insights_response<T: Serialize + Send + 'static>(
    payload: T,
    method: &Method,
) -> Result<Response<SseOrBytesBody>, ApiError> {
    let is_head = *method == Method::HEAD;
    let bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, ApiError> {
        let mut value = serde_json::to_value(payload).map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "上下文洞察响应序列化失败",
            )
        })?;
        sanitize_browser_json_in_place(&mut value);
        serde_json::to_vec(&value).map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "上下文洞察响应编码失败",
            )
        })
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "上下文洞察序列化任务异常退出",
        )
    })??;
    let len = bytes.len();
    let body_bytes = if is_head {
        Bytes::new()
    } else {
        Bytes::from(bytes)
    };
    Ok(bytes_response(
        StatusCode::OK,
        "application/json; charset=utf-8",
        "no-store",
        len,
        body_bytes,
    ))
}

fn parse_query_map(query: Option<&str>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(raw) = query else {
        return map;
    };
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let dk = percent_decode_str(k).decode_utf8_lossy().into_owned();
        let dv = percent_decode_str(v).decode_utf8_lossy().into_owned();
        if !dk.is_empty() {
            map.insert(dk, dv);
        }
    }
    map
}

fn parse_strict_tz_offset(params: &HashMap<String, String>) -> Result<Option<i32>, ApiError> {
    let Some(raw) = params.get("tzOffsetMinutes").map(|s| s.trim()) else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "tzOffsetMinutes 不能为空",
        ));
    }
    let val = raw.parse::<i32>().map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "tzOffsetMinutes 参数格式无效",
        )
    })?;
    if !(-840..=840).contains(&val) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "tzOffsetMinutes 超出有效范围（-840 至 840）",
        ));
    }
    Ok(Some(val))
}

fn parse_strict_date_param(
    params: &HashMap<String, String>,
    key: &str,
) -> Result<Option<String>, ApiError> {
    let Some(raw) = params.get(key).map(|s| s.trim()) else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            format!("{key} 日期不能为空"),
        ));
    }
    let bytes = raw.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes[..4].iter().all(u8::is_ascii_digit)
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            format!("{key} 日期格式无效，应为 YYYY-MM-DD"),
        ));
    }
    NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            format!("{key} 日期格式无效，应为 YYYY-MM-DD"),
        )
    })?;
    Ok(Some(raw.to_owned()))
}

/// 请求 Future 被断开连接丢弃时自动取消子令牌，确保后台阻塞聚合与文件扫描及时停止（R3-P1-04）。
struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// 处理上下文洞察只读接口：
/// - `GET /api/insights/overview`（支持 `from`, `to`, `date`, `tzOffsetMinutes`）
/// - `GET /api/insights/sessions/:id`（支持 `leafId`, `tzOffsetMinutes`）
pub async fn handle_insights_route(
    state: &ServerState,
    method: &Method,
    pathname: &str,
    query: Option<&str>,
    cancel: CancellationToken,
) -> Result<Option<Response<SseOrBytesBody>>, ApiError> {
    if *method != Method::GET && *method != Method::HEAD {
        return Ok(None);
    }

    let req_cancel = cancel.child_token();
    let _cancel_guard = CancelOnDrop(req_cancel.clone());

    if pathname == "/api/insights/overview" {
        let params = parse_query_map(query);
        let tz_offset_minutes = parse_strict_tz_offset(&params)?;
        let from = parse_strict_date_param(&params, "from")?;
        let to = parse_strict_date_param(&params, "to")?;
        let date = parse_strict_date_param(&params, "date")?;
        let q = InsightsOverviewQuery {
            from,
            to,
            date,
            tz_offset_minutes,
        };
        let payload = state
            .pool
            .read_insights_overview(q, req_cancel)
            .await
            .map_err(ApiError::from)?;
        return Ok(Some(serialize_insights_response(payload, method).await?));
    }

    if let Some(session_id) = pathname.strip_prefix("/api/insights/sessions/") {
        if session_id.contains('/') || !is_valid_session_id_key(session_id) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求的会话 ID 无效",
            ));
        }
        let params = parse_query_map(query);
        let leaf_id = match params.get("leafId").map(|s| s.trim()) {
            None => None,
            Some("") => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "leafId 不能为空",
                ));
            }
            Some(v) => Some(v),
        };
        let tz_offset_minutes = parse_strict_tz_offset(&params)?;
        let payload = state
            .pool
            .read_insights_session(session_id, leaf_id, tz_offset_minutes, req_cancel)
            .await
            .map_err(ApiError::from)?;
        return Ok(Some(serialize_insights_response(payload, method).await?));
    }

    Ok(None)
}
