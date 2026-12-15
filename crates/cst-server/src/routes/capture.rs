use base64::Engine;
use bytes::Bytes;
use cst_capture::{CaptureTrigger, CapturedPayload, RawCapturedImage, RegionCaptureMode};
use http::header::HeaderValue;
use http::{HeaderMap, Method, Response, StatusCode};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::capture::{CaptureClaimError, CaptureSettingsPatch, OverlaySubmitError};
use crate::mode::CallerIdentity;
use crate::routes::{ApiError, SseOrBytesBody, bytes_response, json_response, read_json_body};
use crate::settings::SettingsError;
use crate::state::ServerState;

const SAVED_CAPTURE_CSP: &str = "default-src 'none'; sandbox";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OverlaySubmitRawMeta {
    request_id: String,
    id: String,
    trigger: CaptureTrigger,
    mime_type: String,
    width: u32,
    height: u32,
    original_bytes: usize,
    #[serde(default)]
    sha256: String,
    #[serde(default)]
    copied_to_clipboard: bool,
    #[serde(default)]
    focus_app: bool,
    #[serde(default)]
    notify: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OverlaySubmitBody {
    request_id: String,
    payload: CapturedPayload,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OverlayCompleteBody {
    request_id: String,
    status: String,
    #[serde(default)]
    error: Option<String>,
}

pub async fn handle_capture_route(
    state: &ServerState,
    caller: CallerIdentity,
    method: &Method,
    pathname: &str,
    query: Option<&str>,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> Result<Option<Response<SseOrBytesBody>>, ApiError> {
    if pathname == "/api/settings/capture" {
        if *method == Method::GET || *method == Method::HEAD {
            let (settings, config_error) = match state.capture.settings.read().await {
                Ok(cfg) => (cfg, None),
                Err(SettingsError::ConfigurationUnavailable(msg)) => {
                    (cst_capture::CaptureSettings::default(), Some(msg))
                }
                Err(err) => return Err(ApiError::from(err)),
            };
            let hotkey_status = state.capture.hotkey_status();
            let mut body = json!({
                "settings": settings,
                "hotkeyStatus": hotkey_status,
            });
            if let Some(err_msg) = config_error.or_else(|| state.capture.config_error())
                && let Some(obj) = body.as_object_mut()
            {
                obj.insert("configError".to_owned(), json!(err_msg));
            }
            return Ok(Some(json_response(StatusCode::OK, &body, method)));
        }
        if *method == Method::PATCH {
            let body = read_json_body(raw_body, 64 * 1024)?;
            let patch: CaptureSettingsPatch =
                serde_json::from_value(body.clone()).map_err(|_| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "请求的截图与压缩配置格式无效",
                    )
                })?;
            let result = state
                .write_once_keyed(
                    caller,
                    method.as_str(),
                    pathname,
                    &body,
                    headers,
                    "settings-capture",
                    || async move {
                        let saved = state
                            .capture
                            .settings
                            .patch(patch)
                            .await
                            .map_err(ApiError::from)?;
                        let hotkey_status = state.capture.reload_daemon(saved.clone());
                        state.pool.global_events.publish(
                            "state",
                            &json!({
                                "type": "settings_changed",
                                "scope": "capture",
                            }),
                        );
                        Ok(json!({
                            "settings": saved,
                            "hotkeyStatus": hotkey_status,
                        }))
                    },
                )
                .await?;
            return Ok(Some(json_response(StatusCode::OK, &result, method)));
        }
    }

    if pathname == "/api/capture/trigger" && *method == Method::POST {
        let body = read_json_body(raw_body, 16 * 1024)?;
        let trigger = match body.get("mode").and_then(Value::as_str).unwrap_or("region") {
            "region" => CaptureTrigger::Region,
            "quick" => {
                if matches!(caller, CallerIdentity::Web { .. }) {
                    return Err(ApiError::new(
                        StatusCode::FORBIDDEN,
                        "forbidden",
                        "网页端不支持直接触发静默快速截图，请使用全局双 Ctrl 快捷键",
                    ));
                }
                CaptureTrigger::Quick
            }
            _ => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "截图模式仅支持 region 或 quick",
                ));
            }
        };
        let delay_hide = body
            .get("hideWindow")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let hide_pid = if delay_hide && matches!(caller, CallerIdentity::App) {
            match body.get("hidePid").and_then(Value::as_u64) {
                Some(pid_u64) if pid_u64 > 0 && pid_u64 <= u64::from(u32::MAX) => {
                    let pid = pid_u64 as u32;
                    let valid = cst_os::current_process_token_info()
                        .ok()
                        .zip(cst_os::query_process_token_info(pid).ok().flatten())
                        .is_some_and(|(cur, target)| {
                            cur.session_id == target.session_id && cur.user_sid == target.user_sid
                        });
                    if !valid {
                        return Err(ApiError::new(
                            StatusCode::FORBIDDEN,
                            "forbidden",
                            "仅允许隐藏当前用户会话内的桌面端窗口",
                        ));
                    }
                    Some(pid)
                }
                Some(_) => {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "hidePid 参数无效",
                    ));
                }
                None => None,
            }
        } else {
            None
        };
        let dark_mode = body
            .get("darkMode")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let parse_origin_field = |key: &str| -> Result<Option<String>, ApiError> {
            match body.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(raw)) => {
                    let trimmed = raw.trim();
                    if trimmed.is_empty()
                        || trimmed.len() > 128
                        || !trimmed
                            .bytes()
                            .all(|b| b.is_ascii_graphic() && !b.is_ascii_control())
                    {
                        return Err(ApiError::new(
                            StatusCode::BAD_REQUEST,
                            "invalid_request",
                            format!("{key} 参数无效"),
                        ));
                    }
                    Ok(Some(trimmed.to_owned()))
                }
                Some(_) => Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    format!("{key} 参数无效"),
                )),
            }
        };
        let origin = crate::capture::CaptureOrigin {
            tab_id: parse_origin_field("originTabId")?,
            draft_key: parse_origin_field("originDraftKey")?,
        };
        let outcome = state
            .capture
            .trigger_capture(
                trigger,
                RegionCaptureMode::ReturnForComposer,
                delay_hide,
                hide_pid,
                dark_mode,
                Some(caller),
                origin,
            )
            .await
            .map_err(|err| {
                let status = match err {
                    cst_capture::CaptureError::GraphicsUnavailable(_)
                    | cst_capture::CaptureError::ConfigUnavailable(_) => {
                        StatusCode::SERVICE_UNAVAILABLE
                    }
                    _ => StatusCode::INTERNAL_SERVER_ERROR,
                };
                ApiError::new(status, "capture_failed", err.to_string())
            })?;
        return Ok(Some(json_response(StatusCode::OK, &outcome, method)));
    }

    if pathname == "/api/capture/submit" && *method == Method::POST {
        if !matches!(caller, CallerIdentity::App) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "仅桌面端原生进程允许提交叠加层截图",
            ));
        }
        let body = read_json_body(raw_body, 17 * 1024 * 1024)?;
        let parsed: OverlaySubmitBody = serde_json::from_value(body).map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "提交的截图数据格式无效，需包含 requestId 与 payload",
            )
        })?;
        let meta = state
            .capture
            .submit_from_overlay(&parsed.request_id, parsed.payload)
            .await
            .map_err(|err| match err {
                OverlaySubmitError::RequestMismatch => ApiError::new(
                    StatusCode::CONFLICT,
                    "overlay_request_mismatch",
                    "叠加层请求已失效或不匹配",
                ),
                OverlaySubmitError::UnexpectedMode => ApiError::new(
                    StatusCode::CONFLICT,
                    "overlay_mode_mismatch",
                    "当前叠加层模式不接受回传图片",
                ),
                OverlaySubmitError::StageFailed => ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "capture_stage_failed",
                    "暂存截图失败",
                ),
            })?;
        return Ok(Some(json_response(StatusCode::OK, &meta, method)));
    }

    if pathname == "/api/capture/submit-raw" && *method == Method::POST {
        if !matches!(caller, CallerIdentity::App) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "仅桌面端原生进程允许提交二进制叠加层截图",
            ));
        }
        if raw_body.is_empty() || raw_body.len() > cst_capture::MAX_LOSSLESS_CAPTURE_BYTES {
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "提交的截图体积无效或超过安全上限",
            ));
        }
        let meta_b64 = headers
            .get("x-cst-capture-meta")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "缺少 X-CST-Capture-Meta 截图元数据头",
                )
            })?;
        let meta_bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(meta_b64)
            .or_else(|_| base64::engine::general_purpose::STANDARD.decode(meta_b64))
            .map_err(|_| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "X-CST-Capture-Meta 编码无效",
                )
            })?;
        if meta_bytes.len() > 8192 {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "X-CST-Capture-Meta 元数据超出上限",
            ));
        }
        let parsed: OverlaySubmitRawMeta = serde_json::from_slice(&meta_bytes).map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "X-CST-Capture-Meta 格式无效",
            )
        })?;
        let actual_sha = format!("{:x}", Sha256::digest(raw_body));
        if !parsed.sha256.is_empty() && parsed.sha256 != actual_sha {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "截图二进制校验和不一致",
            ));
        }
        let raw_img = RawCapturedImage {
            id: parsed.id,
            trigger: parsed.trigger,
            mime_type: parsed.mime_type,
            bytes: raw_body.to_vec(),
            width: parsed.width,
            height: parsed.height,
            original_bytes: parsed.original_bytes,
            sha256: actual_sha,
            env_context: None,
            copied_to_clipboard: parsed.copied_to_clipboard,
            focus_app: parsed.focus_app,
            notify: parsed.notify,
        };
        let meta = state
            .capture
            .submit_raw_from_overlay(&parsed.request_id, raw_img)
            .await
            .map_err(|err| match err {
                OverlaySubmitError::RequestMismatch => ApiError::new(
                    StatusCode::CONFLICT,
                    "overlay_request_mismatch",
                    "叠加层请求已失效或不匹配",
                ),
                OverlaySubmitError::UnexpectedMode => ApiError::new(
                    StatusCode::CONFLICT,
                    "overlay_mode_mismatch",
                    "当前叠加层模式不接受回传图片",
                ),
                OverlaySubmitError::StageFailed => ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "capture_stage_failed",
                    "保存或暂存截图失败",
                ),
            })?;
        return Ok(Some(json_response(StatusCode::OK, &meta, method)));
    }

    if let Some(rest) = pathname.strip_prefix("/api/capture/saved/") {
        if let Some(id) = rest.strip_suffix("/download")
            && (*method == Method::GET || *method == Method::HEAD)
        {
            let file = state
                .capture
                .oversized
                .read_for_caller(id, caller, *method == Method::HEAD)
                .await
                .map_err(map_claim_err)?;
            let len = file.content_length;
            let body = if *method == Method::HEAD {
                Bytes::new()
            } else {
                Bytes::from(file.bytes)
            };
            let mut resp = bytes_response(StatusCode::OK, &file.mime_type, "no-store", len, body);
            let encoded_name = utf8_percent_encode(&file.file_name, NON_ALPHANUMERIC);
            if let Ok(cd) =
                HeaderValue::from_str(&format!("attachment; filename*=UTF-8''{encoded_name}"))
            {
                resp.headers_mut()
                    .insert(http::header::CONTENT_DISPOSITION, cd);
            }
            resp.headers_mut().insert(
                "content-security-policy",
                HeaderValue::from_static(SAVED_CAPTURE_CSP),
            );
            return Ok(Some(resp));
        }
        if let Some(id) = rest.strip_suffix("/open-directory")
            && *method == Method::POST
        {
            let target = state
                .capture
                .oversized
                .open_target_for_caller(id, caller)
                .map_err(map_claim_err)?;
            (state.open_export_directory)(target).await.map_err(|_| {
                ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "capture_open_failed",
                    "无法打开原图所在目录，请按提示路径手动查看",
                )
            })?;
            return Ok(Some(json_response(
                StatusCode::OK,
                &json!({ "launched": true }),
                method,
            )));
        }
        return Ok(None);
    }

    if pathname == "/api/capture/overlay-complete" && *method == Method::POST {
        if !matches!(caller, CallerIdentity::App) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "仅桌面端原生进程允许回传叠加层完成状态",
            ));
        }
        let body = read_json_body(raw_body, 16 * 1024)?;
        let parsed: OverlayCompleteBody = serde_json::from_value(body).map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "叠加层完成状态格式无效",
            )
        })?;
        let matched =
            state
                .capture
                .complete_overlay(&parsed.request_id, &parsed.status, parsed.error);
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({ "ok": true, "matched": matched }),
            method,
        )));
    }

    if let Some(rest) = pathname.strip_prefix("/api/capture/") {
        let params = crate::routes::parse_query_params(query);
        let claimant = params.get("claimant").map(String::as_str);
        if let Some(id) = rest.strip_suffix("/ack")
            && *method == Method::POST
        {
            let body = if raw_body.is_empty() {
                Value::Null
            } else {
                read_json_body(raw_body, 4096)?
            };
            let owner = claimant
                .or_else(|| body.get("claimant")?.as_str())
                .ok_or_else(|| map_claim_err(CaptureClaimError::InvalidId))?;
            state
                .capture
                .staging
                .acknowledge(id, caller, owner)
                .map_err(map_claim_err)?;
            return Ok(Some(json_response(
                StatusCode::OK,
                &json!({"ok":true}),
                method,
            )));
        }
        let staged = rest.strip_suffix("/staged");
        let capture_id = staged.unwrap_or(rest);
        if capture_id.contains('/') {
            return Ok(None);
        }
        if *method == Method::GET || *method == Method::HEAD {
            let payload = state
                .capture
                .staging
                .fetch(
                    capture_id,
                    caller,
                    claimant,
                    staged.is_some(),
                    *method == Method::HEAD,
                )
                .await
                .map_err(map_claim_err)?;
            let result = if staged.is_some() {
                json!({"id":payload.id,"mimeType":payload.mime_type,"dataBase64":payload.data_base64,"trigger":payload.trigger,"envContext":payload.env_context})
            } else {
                json!(payload)
            };
            return Ok(Some(json_response(StatusCode::OK, &result, method)));
        }
        if staged.is_none() && *method == Method::DELETE {
            let deleted = state
                .capture
                .staging
                .delete_for_caller(capture_id, caller, claimant)
                .await
                .map_err(map_claim_err)?;
            return Ok(Some(json_response(
                StatusCode::OK,
                &json!({ "deleted": deleted }),
                method,
            )));
        }
    }

    Ok(None)
}

fn map_claim_err(err: CaptureClaimError) -> ApiError {
    match err {
        CaptureClaimError::InvalidId => {
            ApiError::new(StatusCode::BAD_REQUEST, "invalid_request", "截图标识无效")
        }
        CaptureClaimError::NotFound => ApiError::new(
            StatusCode::NOT_FOUND,
            "capture_not_found",
            "截图缓存已过期或不存在",
        ),
        CaptureClaimError::Forbidden => {
            ApiError::new(StatusCode::FORBIDDEN, "forbidden", "当前会话无权访问该截图")
        }
        CaptureClaimError::AlreadyClaimed => ApiError::new(
            StatusCode::CONFLICT,
            "capture_already_claimed",
            "该截图已被其他页面领取",
        ),
        CaptureClaimError::IoFailed => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "capture_read_failed",
            "读取暂存截图文件失败",
        ),
    }
}
