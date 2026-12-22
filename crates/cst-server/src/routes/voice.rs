use base64::{Engine, engine::general_purpose::STANDARD};
use http::{HeaderMap, Method, Response, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::mode::CallerIdentity;
use crate::routes::{ApiError, SseOrBytesBody, json_response, read_json_body};
use crate::settings::SettingsError;
use crate::state::ServerState;
use crate::voice::VoiceControlError;
use crate::voice::settings::{VoicePolishModel, VoiceSettings, VoiceSettingsPatch};

pub const MAX_VOICE_TRANSCRIBE_BODY_BYTES: usize = 12 * 1024 * 1024;
pub const MAX_VOICE_STREAM_CHUNK_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_VOICE_POLISH_BODY_BYTES: usize = 256 * 1024;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct VoicePolishRequestBody {
    raw_text: String,
    #[serde(default)]
    segments: Vec<String>,
    #[serde(default)]
    stream_id: Option<String>,
    #[serde(default)]
    context_prefix: Option<String>,
    #[serde(default)]
    op_id: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct VoicePolishTestRequestBody {
    #[serde(default)]
    polish_model: Option<VoicePolishModel>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct VoicePolishClientEventBody {
    kind: String,
    reason: String,
    #[serde(default)]
    op_id: Option<u64>,
    #[serde(default)]
    duration_ms: u64,
    #[serde(default)]
    raw_chars: usize,
}

/// Cancels the linked upstream LLM polish stream automatically if the client disconnects and
/// Hyper drops the HTTP handler future.
struct DropCancelGuard(CancellationToken);

impl Drop for DropCancelGuard {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TranscribeJsonBody {
    #[serde(default)]
    pcm16_base64: Option<String>,
    #[serde(default)]
    wav_base64: Option<String>,
    #[serde(default)]
    sample_rate: Option<u32>,
}

pub(super) fn map_voice_err(err: VoiceControlError) -> ApiError {
    match err {
        VoiceControlError::Busy(msg) => ApiError::new(StatusCode::CONFLICT, "voice_busy", msg),
        VoiceControlError::NotInstalled(msg) => {
            ApiError::new(StatusCode::PRECONDITION_FAILED, "voice_not_installed", msg)
        }
        VoiceControlError::Disabled(msg) => {
            ApiError::new(StatusCode::CONFLICT, "voice_disabled", msg)
        }
        VoiceControlError::InvalidInput(msg) => {
            ApiError::new(StatusCode::BAD_REQUEST, "invalid_request", msg)
        }
        VoiceControlError::Failed(msg) => {
            ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "voice_failed", msg)
        }
    }
}

impl TranscribeJsonBody {
    fn remove_blank_audio(&mut self) {
        for field in [&mut self.pcm16_base64, &mut self.wav_base64] {
            if field.as_deref().is_some_and(|s| s.trim().is_empty()) {
                *field = None;
            }
        }
    }
}

fn pcm_sample_rate(headers: &HeaderMap) -> Result<u32, ApiError> {
    let mut values = headers.get_all("x-cst-sample-rate").iter();
    let Some(value) = values.next() else {
        return Ok(16_000);
    };
    value
        .to_str()
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|rate| (8_000..=192_000).contains(rate) && values.next().is_none())
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "音频采样率超出允许范围",
            )
        })
}

#[test]
fn raw_sample_rate_and_json_audio_presence_are_unambiguous() {
    let mut h = HeaderMap::new();
    assert_eq!(pcm_sample_rate(&h).unwrap(), 16000);
    h.insert("x-cst-sample-rate", "invalid".parse().unwrap());
    assert!(pcm_sample_rate(&h).is_err());
    h.insert("x-cst-sample-rate", "48000".parse().unwrap());
    assert_eq!(pcm_sample_rate(&h).unwrap(), 48000);
    h.append("x-cst-sample-rate", "44100".parse().unwrap());
    assert!(pcm_sample_rate(&h).is_err());
    let mut body: TranscribeJsonBody =
        serde_json::from_value(json!({"pcm16Base64":"AAA=","wavBase64":" "})).unwrap();
    body.remove_blank_audio();
    assert!(body.wav_base64.is_none());
    assert_eq!(body.pcm16_base64.as_deref(), Some("AAA="));
}

#[test]
fn streaming_validates_even_empty_tails_and_rejects_wav() {
    let mut h = HeaderMap::new();
    assert!(parse_stream_pcm_body(&h, &[], true).is_ok());
    assert!(parse_stream_pcm_body(&h, &[], false).is_err());
    for body in [
        r#"{"wavBase64":"AAA="}"#,
        r#"{"pcm16Base64":"AAA=","wavBase64":"AAA="}"#,
    ] {
        assert!(parse_stream_pcm_body(&h, body.as_bytes(), true).is_err());
    }
    h.insert("x-cst-sample-rate", "0".parse().unwrap());
    assert!(parse_stream_pcm_body(&h, &[], true).is_err());
    h.insert("content-type", "audio/pcm".parse().unwrap());
    h.insert("x-cst-sample-rate", "16000".parse().unwrap());
    assert!(parse_stream_pcm_body(&h, &[1], false).is_err());
    assert_eq!(
        parse_stream_pcm_body(&h, &[0, 0], false).unwrap(),
        ("AAA=".into(), 16_000)
    );
}

fn parse_media_type(headers: &HeaderMap) -> String {
    headers
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

pub async fn handle_voice_route(
    state: &std::sync::Arc<ServerState>,
    caller: CallerIdentity,
    method: &Method,
    pathname: &str,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> Result<Option<Response<SseOrBytesBody>>, ApiError> {
    if pathname == "/api/settings/voice" {
        if *method == Method::GET || *method == Method::HEAD {
            let (settings, config_error) = match state.voice.settings.read().await {
                Ok(cfg) => (cfg, None),
                Err(SettingsError::ConfigurationUnavailable(msg)) => {
                    (VoiceSettings::default(), Some(msg))
                }
                Err(err) => return Err(ApiError::from(err)),
            };
            let package = state.voice.package_status();
            let (polish_models, resolved_auto) = state.voice.list_polish_models().await;
            let mut body = json!({
                "settings": settings,
                "package": package,
                "polishModels": polish_models,
                "resolvedAutoPolishModel": resolved_auto,
            });
            if let Some(msg) = config_error
                && let Some(obj) = body.as_object_mut()
            {
                obj.insert("configError".to_owned(), json!(msg));
            }
            return Ok(Some(json_response(StatusCode::OK, &body, method)));
        }
        if *method == Method::PATCH {
            let body = read_json_body(raw_body, 64 * 1024)?;
            let patch: VoiceSettingsPatch = serde_json::from_value(body.clone()).map_err(|_| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "请求的语音输入配置格式无效",
                )
            })?;
            let result = state
                .write_once_keyed(
                    caller,
                    "PATCH",
                    "/api/settings/voice",
                    &body,
                    headers,
                    "settings-voice",
                    || async {
                        let reset_polish = patch.ai_polish.is_some()
                            || patch.polish_model.is_some()
                            || patch.reset == Some(true);
                        let saved = state
                            .voice
                            .settings
                            .patch(patch)
                            .await
                            .map_err(ApiError::from)?;
                        if !saved.enabled {
                            state.voice.stream_cancel(None).await;
                        } else {
                            if reset_polish {
                                state.voice.invalidate_polish();
                            }
                            state.voice.spawn_background_warmup();
                        }
                        state.pool.global_events.publish(
                            "state",
                            &json!({
                                "type": "settings_changed",
                                "scope": "voice",
                            }),
                        );
                        let (polish_models, resolved_auto) = state.voice.list_polish_models().await;
                        Ok(json!({
                            "settings": saved,
                            "package": state.voice.package_status(),
                            "polishModels": polish_models,
                            "resolvedAutoPolishModel": resolved_auto,
                        }))
                    },
                )
                .await?;
            return Ok(Some(json_response(StatusCode::OK, &result, method)));
        }
    }

    if pathname == "/api/voice/status" && (*method == Method::GET || *method == Method::HEAD) {
        let package = state.voice.package_status();
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({ "package": package }),
            method,
        )));
    }

    if pathname == "/api/voice/package/check" && *method == Method::POST {
        let _admit = state
            .mode
            .admit_write(caller, Some(state.host.kit().activity_gate()))
            .await
            .map_err(ApiError::from)?;
        let status = state.voice.check_package().await.map_err(map_voice_err)?;
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({ "package": status }),
            method,
        )));
    }

    if pathname == "/api/voice/package/install" && *method == Method::POST {
        let _admit = state
            .mode
            .admit_write(caller, Some(state.host.kit().activity_gate()))
            .await
            .map_err(ApiError::from)?;
        let status = state.voice.start_install().await.map_err(map_voice_err)?;
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({ "package": status }),
            method,
        )));
    }

    if pathname == "/api/voice/package/cancel" && *method == Method::POST {
        let _admit = state
            .mode
            .admit_write(caller, Some(state.host.kit().activity_gate()))
            .await
            .map_err(ApiError::from)?;
        let status = state.voice.cancel_install();
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({ "package": status }),
            method,
        )));
    }

    if pathname == "/api/voice/package" && *method == Method::DELETE {
        let _admit = state
            .mode
            .admit_write(caller, Some(state.host.kit().activity_gate()))
            .await
            .map_err(ApiError::from)?;
        let status = state.voice.remove_package().await.map_err(map_voice_err)?;
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({ "package": status }),
            method,
        )));
    }

    if pathname == "/api/voice/warmup" && *method == Method::POST {
        let _admit = state
            .mode
            .admit_write(caller, Some(state.host.kit().activity_gate()))
            .await
            .map_err(ApiError::from)?;
        let streaming = state.voice.warm_up().await.map_err(map_voice_err)?;
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({ "ok": true, "streaming": streaming }),
            method,
        )));
    }

    if pathname == "/api/voice/stream/start" && *method == Method::POST {
        let _admit = state
            .mode
            .admit_write(caller, Some(state.host.kit().activity_gate()))
            .await
            .map_err(ApiError::from)?;
        let started = state.voice.stream_start().await.map_err(map_voice_err)?;
        return Ok(Some(json_response(
            StatusCode::OK,
            &serde_json::to_value(started).unwrap_or(Value::Null),
            method,
        )));
    }

    if let Some(rest) = pathname.strip_prefix("/api/voice/stream/")
        && *method == Method::POST
        && let Some((stream_id, action)) = rest.split_once('/')
        && !stream_id.is_empty()
        && !stream_id.contains('/')
    {
        let _admit = state
            .mode
            .admit_write(caller, Some(state.host.kit().activity_gate()))
            .await
            .map_err(ApiError::from)?;
        match action {
            "chunk" => {
                let (pcm_b64, sample_rate) = parse_stream_pcm_body(headers, raw_body, false)?;
                let out = state
                    .voice
                    .stream_chunk(stream_id, &pcm_b64, sample_rate)
                    .await
                    .map_err(map_voice_err)?;
                return Ok(Some(json_response(
                    StatusCode::OK,
                    &serde_json::to_value(out).unwrap_or(Value::Null),
                    method,
                )));
            }
            "finish" => {
                let (pcm_b64, sample_rate) = parse_stream_pcm_body(headers, raw_body, true)?;
                let tail = (!pcm_b64.is_empty()).then_some(pcm_b64.as_str());
                let out = state
                    .voice
                    .stream_finish(stream_id, tail, sample_rate)
                    .await
                    .map_err(map_voice_err)?;
                return Ok(Some(json_response(
                    StatusCode::OK,
                    &serde_json::to_value(out).unwrap_or(Value::Null),
                    method,
                )));
            }
            "cancel" => {
                state.voice.stream_cancel(Some(stream_id)).await;
                return Ok(Some(json_response(
                    StatusCode::OK,
                    &json!({ "ok": true }),
                    method,
                )));
            }
            _ => {}
        }
    }

    if pathname == "/api/voice/polish" && *method == Method::POST {
        let _admit = state
            .mode
            .admit_write(caller, Some(state.host.kit().activity_gate()))
            .await
            .map_err(ApiError::from)?;
        let body = read_json_body(raw_body, MAX_VOICE_POLISH_BODY_BYTES)?;
        let parsed: VoicePolishRequestBody = serde_json::from_value(body).map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "语音文本整理请求格式无效",
            )
        })?;
        let cancel = state.server_stop.child_token();
        let _drop_guard = DropCancelGuard(cancel.clone());
        let out = state
            .voice
            .polish_text(
                &parsed.raw_text,
                &parsed.segments,
                parsed.stream_id.as_deref(),
                parsed.context_prefix.as_deref(),
                parsed.op_id,
                cancel,
            )
            .await;
        return Ok(Some(json_response(
            StatusCode::OK,
            &serde_json::to_value(out).unwrap_or(Value::Null),
            method,
        )));
    }

    if pathname == "/api/voice/polish/test" && *method == Method::POST {
        let _admit = state
            .mode
            .admit_write(caller, Some(state.host.kit().activity_gate()))
            .await
            .map_err(ApiError::from)?;
        let parsed = if raw_body.iter().all(u8::is_ascii_whitespace) {
            VoicePolishTestRequestBody::default()
        } else {
            let body = read_json_body(raw_body, 16 * 1024)?;
            serde_json::from_value(body).map_err(|_| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "语音整理连接测试参数格式无效",
                )
            })?
        };
        let cancel = state.server_stop.child_token();
        let _drop_guard = DropCancelGuard(cancel.clone());
        let out = state
            .voice
            .test_polish_connection(parsed.polish_model, cancel)
            .await;
        return Ok(Some(json_response(
            StatusCode::OK,
            &serde_json::to_value(out).unwrap_or(Value::Null),
            method,
        )));
    }

    if pathname == "/api/voice/polish/event" && *method == Method::POST {
        let _admit = state
            .mode
            .admit_write(caller, Some(state.host.kit().activity_gate()))
            .await
            .map_err(ApiError::from)?;
        let body = read_json_body(raw_body, 16 * 1024)?;
        let parsed: VoicePolishClientEventBody = serde_json::from_value(body).map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "语音整理事件格式无效",
            )
        })?;
        let allowed_reason = matches!(
            parsed.reason.as_str(),
            "edited_inside"
                | "sent"
                | "draft_switched"
                | "timeout_4s"
                | "no_provider"
                | "guard_rejected"
                | "network_error"
                | "final_verify_mismatch"
                | "disabled"
        );
        if !allowed_reason {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "语音整理事件原因不受支持",
            ));
        }
        state.voice.record_polish_client_event(
            &parsed.kind,
            &parsed.reason,
            parsed.op_id,
            parsed.duration_ms,
            parsed.raw_chars,
        );
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({ "ok": true }),
            method,
        )));
    }

    if pathname == "/api/voice/transcribe" && *method == Method::POST {
        let _admit = state
            .mode
            .admit_write(caller, Some(state.host.kit().activity_gate()))
            .await
            .map_err(ApiError::from)?;

        let media_type = parse_media_type(headers);
        let (pcm_b64, wav_b64, sample_rate) = match media_type.as_str() {
            "audio/wav" | "audio/x-wav" => {
                if raw_body.len() < 44 {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "WAV 音频数据为空或不完整",
                    ));
                }
                (None, Some(STANDARD.encode(raw_body)), None)
            }
            "application/octet-stream" | "audio/pcm" => {
                if raw_body.is_empty() || !raw_body.len().is_multiple_of(2) {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "原始 PCM 音频长度无效",
                    ));
                }
                let sr = pcm_sample_rate(headers)?;
                (Some(STANDARD.encode(raw_body)), None, Some(sr))
            }
            "application/json" => {
                let body: Value = read_json_body(raw_body, MAX_VOICE_TRANSCRIBE_BODY_BYTES)?;
                let mut parsed: TranscribeJsonBody =
                    serde_json::from_value(body).map_err(|_| {
                        ApiError::new(
                            StatusCode::BAD_REQUEST,
                            "invalid_request",
                            "转写请求格式无效",
                        )
                    })?;
                parsed.remove_blank_audio();
                let has_pcm = parsed.pcm16_base64.is_some();
                if has_pcm == parsed.wav_base64.is_some() {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "请仅提供非空的 pcm16Base64 或 wavBase64 之一",
                    ));
                }
                if has_pcm
                    && let Some(sr) = parsed.sample_rate
                    && !(8_000..=192_000).contains(&sr)
                {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "音频采样率超出允许范围",
                    ));
                }
                (parsed.pcm16_base64, parsed.wav_base64, parsed.sample_rate)
            }
            _ => {
                return Err(ApiError::new(
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "unsupported_media_type",
                    "不支持的音频请求媒体类型",
                ));
            }
        };

        let result = state
            .voice
            .transcribe(pcm_b64.as_deref(), wav_b64.as_deref(), sample_rate)
            .await
            .map_err(map_voice_err)?;
        return Ok(Some(json_response(
            StatusCode::OK,
            &serde_json::to_value(result).unwrap_or(Value::Null),
            method,
        )));
    }

    Ok(None)
}

fn parse_stream_pcm_body(
    headers: &HeaderMap,
    raw_body: &[u8],
    allow_empty: bool,
) -> Result<(String, u32), ApiError> {
    if raw_body.is_empty() {
        if allow_empty {
            let sr = pcm_sample_rate(headers)?;
            return Ok((String::new(), sr));
        }
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "原始 PCM 音频分片为空",
        ));
    }
    let media_type = parse_media_type(headers);
    match media_type.as_str() {
        "application/octet-stream" | "audio/pcm" => {
            if !raw_body.len().is_multiple_of(2) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "原始 PCM 音频长度无效",
                ));
            }
            let sr = pcm_sample_rate(headers)?;
            Ok((STANDARD.encode(raw_body), sr))
        }
        "application/json" => {
            let body: Value = read_json_body(raw_body, MAX_VOICE_STREAM_CHUNK_BYTES)?;
            let mut parsed: TranscribeJsonBody = serde_json::from_value(body).map_err(|_| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "流式音频请求格式无效",
                )
            })?;
            parsed.remove_blank_audio();
            if parsed.wav_base64.is_some() {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "流式识别仅支持 PCM16 音频",
                ));
            }
            let sr = parsed.sample_rate.unwrap_or(16_000);
            if !(8_000..=192_000).contains(&sr) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "音频采样率超出允许范围",
                ));
            }
            match parsed.pcm16_base64 {
                Some(b64) => Ok((b64, sr)),
                None if allow_empty => Ok((String::new(), sr)),
                None => Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "缺少 pcm16Base64 音频分片",
                )),
            }
        }
        _ => Err(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            "不支持的流式音频媒体类型",
        )),
    }
}
