use base64::{Engine, engine::general_purpose::STANDARD};
use http::{HeaderMap, Method, Response, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::mode::CallerIdentity;
use crate::routes::{ApiError, SseOrBytesBody, json_response, read_json_body};
use crate::settings::SettingsError;
use crate::state::ServerState;
use crate::voice::VoiceControlError;
use crate::voice::settings::{VoiceSettings, VoiceSettingsPatch};

pub const MAX_VOICE_TRANSCRIBE_BODY_BYTES: usize = 12 * 1024 * 1024;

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
        .filter(|_| values.next().is_none())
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
            let mut body = json!({
                "settings": settings,
                "package": package,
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
            // Keep admission, receipt, file write and event together if HTTP disconnects.
            let state = state.clone();
            let headers = headers.clone();
            let result = tokio::spawn(async move {
                let service = state.clone();
                state
                    .write_once_keyed(
                        caller,
                        "PATCH",
                        "/api/settings/voice",
                        &body,
                        &headers,
                        "settings-voice",
                        || async move {
                            let state = service;
                            let saved = state
                                .voice
                                .settings
                                .patch(patch)
                                .await
                                .map_err(ApiError::from)?;
                            state.pool.global_events.publish(
                                "state",
                                &json!({
                                    "type": "settings_changed",
                                    "scope": "voice",
                                }),
                            );
                            Ok(json!({
                                "settings": saved,
                                "package": state.voice.package_status(),
                            }))
                        },
                    )
                    .await
                    .map_err(ApiError::from)
            })
            .await
            .map_err(|_| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "保存语音输入设置任务异常结束",
                )
            })??;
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
        let voice = state.voice.clone();
        let status = tokio::spawn(async move {
            let _lease = _admit;
            voice.remove_package().await
        })
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "移除语音包任务异常结束。",
            )
        })?
        .map_err(map_voice_err)?;
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({ "package": status }),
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
                if !(8_000..=192_000).contains(&sr) {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "音频采样率超出允许范围",
                    ));
                }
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
