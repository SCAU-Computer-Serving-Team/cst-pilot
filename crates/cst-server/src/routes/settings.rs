use http::{HeaderMap, HeaderValue, Method, Response, StatusCode};
use serde_json::{Value, json};

use crate::auth_guard::WEB_THEME_COOKIE_NAME;
use crate::aux_llm::collect_unavailable_providers;
use crate::mode::CallerIdentity;
use crate::routes::{ApiError, SseOrBytesBody, json_response, parse_query_params, read_json_body};
use crate::session::attachments::is_valid_session_id_key;
use crate::session::default_model_reference;
use crate::settings::{
    AutoNamingSettingsData, AutoNamingSettingsStore, KeyboardFocusStyle, ThemeMode,
};
use crate::state::ServerState;

async fn build_auto_naming_settings_payload(
    state: &ServerState,
    data: &AutoNamingSettingsData,
) -> Result<Value, ApiError> {
    let settings_mgr = state
        .pool
        .refresh_services()
        .await
        .map_err(ApiError::from)?;
    let runtime = state.host.auth().runtime();
    let invalid = state
        .pool
        .invalid_auth
        .lock()
        .expect("invalid_auth lock")
        .clone();
    let unavailable = collect_unavailable_providers(&state.host, &invalid).await;

    let (eff_provider, eff_model_id, following_default) = match &data.model {
        Some(m) => (m.provider.clone(), m.model_id.clone(), false),
        None => {
            let (p, m) = default_model_reference(&settings_mgr);
            (p, m, true)
        }
    };
    let catalog_model = runtime.get_model(&eff_provider, &eff_model_id);
    let provider_name = runtime
        .models()
        .get_providers()
        .into_iter()
        .find(|p| p.id() == eff_provider)
        .map(|p| p.name().to_owned())
        .unwrap_or_else(|| eff_provider.clone());
    let model_name = catalog_model
        .as_ref()
        .map(|m| m.name.clone())
        .unwrap_or_else(|| eff_model_id.clone());
    let available = catalog_model.is_some()
        && !unavailable.contains(&eff_provider)
        && runtime.has_configured_auth(&eff_provider);

    Ok(json!({
        "model": data.model,
        "followingDefault": following_default,
        "effectiveModel": {
            "provider": eff_provider,
            "modelId": eff_model_id,
            "name": model_name,
            "providerName": provider_name,
            "available": available,
        },
    }))
}

pub async fn handle_settings_route(
    state: &ServerState,
    caller: CallerIdentity,
    method: &Method,
    pathname: &str,
    query: Option<&str>,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> Result<Option<Response<SseOrBytesBody>>, ApiError> {
    if pathname == "/api/settings" {
        if *method == Method::GET {
            let settings = state.web_settings.read().await.map_err(ApiError::from)?;
            return Ok(Some(json_response(
                StatusCode::OK,
                &json!({
                    "theme": settings.theme,
                    "keyboardFocusStyle": settings.keyboard_focus_style,
                }),
                method,
            )));
        }
        if *method == Method::PATCH {
            let body = read_json_body(raw_body, 128 * 1024)?;
            let Some(obj) = body.as_object() else {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "请求的外观设置无效",
                ));
            };
            if obj.is_empty()
                || obj
                    .keys()
                    .any(|k| k != "theme" && k != "keyboardFocusStyle")
            {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "请求的外观设置无效",
                ));
            }
            let theme = match obj.get("theme") {
                None => None,
                Some(v) => Some(v.as_str().and_then(ThemeMode::parse).ok_or_else(|| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "请求的主题设置无效",
                    )
                })?),
            };
            let keyboard_focus_style = match obj.get("keyboardFocusStyle") {
                None => None,
                Some(v) => Some(v.as_str().and_then(KeyboardFocusStyle::parse).ok_or_else(
                    || {
                        ApiError::new(
                            StatusCode::BAD_REQUEST,
                            "invalid_request",
                            "请求的方向键选中样式无效",
                        )
                    },
                )?),
            };
            let result = state
                .write_once(
                    caller,
                    method.as_str(),
                    pathname,
                    &body,
                    Some(headers),
                    || async move {
                        let saved = state
                            .web_settings
                            .save_preferences(theme, keyboard_focus_style)
                            .await
                            .map_err(ApiError::from)?;
                        state.pool.global_events.publish(
                            "state",
                            &json!({
                                "type": "settings_changed",
                                "scope": "web",
                            }),
                        );
                        Ok(json!({
                            "theme": saved.theme,
                            "keyboardFocusStyle": saved.keyboard_focus_style,
                        }))
                    },
                )
                .await?;
            let mut resp = json_response(StatusCode::OK, &result, method);
            if let Some(theme) = theme {
                let cookie = format!(
                    "{WEB_THEME_COOKIE_NAME}={}; Path=/; SameSite=Strict",
                    theme.as_str()
                );
                if let Ok(val) = HeaderValue::from_str(&cookie) {
                    resp.headers_mut().insert(http::header::SET_COOKIE, val);
                }
            }
            return Ok(Some(resp));
        }
    }

    if pathname == "/api/settings/web-search" {
        if *method == Method::GET || *method == Method::HEAD {
            state
                .host
                .auth()
                .runtime()
                .refresh(Some(pi_ai::ModelsRefreshOptions {
                    allow_network: Some(false),
                    providers: None,
                    force: Some(false),
                }))
                .await;
            let masked = state
                .web_search_settings
                .read_masked()
                .await
                .map_err(ApiError::from)?;
            return Ok(Some(json_response(StatusCode::OK, &masked, method)));
        }
        if *method == Method::PATCH {
            let body = read_json_body(raw_body, cst_kit::tools::web_access::MAX_CONFIG_BYTES)?;
            let patch_body = body.clone();
            let result = state
                .write_once(
                    caller,
                    method.as_str(),
                    pathname,
                    &body,
                    Some(headers),
                    || async move {
                        let saved = state
                            .web_search_settings
                            .patch(patch_body)
                            .await
                            .map_err(ApiError::from)?;
                        state.pool.global_events.publish(
                            "state",
                            &json!({
                                "type": "settings_changed",
                                "scope": "web-search",
                            }),
                        );
                        Ok(saved)
                    },
                )
                .await?;
            return Ok(Some(json_response(StatusCode::OK, &result, method)));
        }
    }

    if pathname == "/api/settings/web-search/test" && *method == Method::POST {
        let body = read_json_body(raw_body, cst_kit::tools::web_access::MAX_CONFIG_BYTES)?;
        let provider = match body.get("provider").and_then(Value::as_str) {
            Some("deepseek") => cst_kit::tools::web_access::WebSearchProvider::Deepseek,
            Some("exa") => cst_kit::tools::web_access::WebSearchProvider::Exa,
            None => {
                state
                    .web_search_settings
                    .read_config()
                    .await
                    .map_err(ApiError::from)?
                    .default_provider
            }
            Some(_) => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "不支持的联网检索提供商",
                ));
            }
        };
        let candidate_key = match body.get("apiKey") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "apiKey 必须为字符串",
                ));
            }
        };
        let candidate_base = match body.get("baseUrl") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "baseUrl 必须为字符串",
                ));
            }
        };
        let candidate_reuse = match body.get("reuseModelApiKey") {
            None | Some(Value::Null) => None,
            Some(Value::Bool(b)) => Some(*b),
            Some(_) => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "reuseModelApiKey 必须为布尔值",
                ));
            }
        };
        let candidate_clear_api_key = match body.get("clearApiKey") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "clearApiKey 必须为布尔值",
                ));
            }
        };
        state
            .host
            .auth()
            .runtime()
            .refresh(Some(pi_ai::ModelsRefreshOptions {
                allow_network: Some(false),
                providers: None,
                force: Some(false),
            }))
            .await;
        let probed = state
            .web_search_settings
            .probe(
                provider,
                candidate_key,
                candidate_base,
                candidate_reuse,
                candidate_clear_api_key,
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .map_err(ApiError::from)?;
        return Ok(Some(json_response(StatusCode::OK, &probed, method)));
    }

    if pathname == "/api/settings/auto-naming" {
        if *method == Method::GET || *method == Method::HEAD {
            let saved = state
                .auto_naming_settings
                .read()
                .await
                .map_err(ApiError::from)?;
            let payload = build_auto_naming_settings_payload(state, &saved).await?;
            return Ok(Some(json_response(StatusCode::OK, &payload, method)));
        }
        if *method == Method::PATCH {
            let body = read_json_body(raw_body, 64 * 1024)?;
            let parsed_model =
                AutoNamingSettingsStore::parse_patch_body(&body).map_err(ApiError::from)?;
            let _ = state
                .pool
                .refresh_services()
                .await
                .map_err(ApiError::from)?;
            if let Some(ref target) = parsed_model
                && state
                    .host
                    .auth()
                    .runtime()
                    .get_model(&target.provider, &target.model_id)
                    .is_none()
            {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "请求的自动命名模型不存在",
                ));
            }
            let result = state
                .write_once_keyed(
                    caller,
                    method.as_str(),
                    pathname,
                    &body,
                    headers,
                    "settings-auto-naming",
                    || async move {
                        let saved = state
                            .auto_naming_settings
                            .save_model(parsed_model)
                            .await
                            .map_err(ApiError::from)?;
                        state.pool.global_events.publish(
                            "state",
                            &json!({
                                "type": "settings_changed",
                                "scope": "auto_naming",
                            }),
                        );
                        build_auto_naming_settings_payload(state, &saved).await
                    },
                )
                .await?;
            return Ok(Some(json_response(StatusCode::OK, &result, method)));
        }
    }

    if pathname == "/api/settings/codemode" {
        if *method == Method::GET || *method == Method::HEAD {
            let path = state.host.kit().config_dir().join("settings.json");
            let enabled =
                pi_runtime::SettingsManager::read_codemode_enabled(&path).map_err(|_| {
                    ApiError::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "settings_read_failed",
                        "无法读取 settings.json，请检查文件权限与格式。",
                    )
                })?;
            return Ok(Some(json_response(
                StatusCode::OK,
                &json!({ "enabled": enabled }),
                method,
            )));
        }
        if *method == Method::PATCH {
            let body = read_json_body(raw_body, 64 * 1024)?;
            let Some(obj) = body.as_object() else {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "请求的脚本沙箱配置无效",
                ));
            };
            if obj.len() != 1 || !obj.contains_key("enabled") {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "脚本沙箱配置仅接受 enabled 开关字段",
                ));
            }
            let Some(enabled) = obj.get("enabled").and_then(Value::as_bool) else {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "enabled 必须为布尔值",
                ));
            };
            let result = state
                .write_once_keyed(
                    caller,
                    method.as_str(),
                    pathname,
                    &body,
                    headers,
                    "settings-codemode",
                    || async move {
                        let settings = state.pool.settings_manager();
                        if !settings.get_errors().is_empty() {
                            return Err(ApiError::new(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "settings_write_failed",
                                "settings.json 配置无法解析，原文件已保留，请修正后重试。",
                            ));
                        }
                        settings
                            .set_codemode_enabled(enabled, pi_runtime::SettingsScope::Global)
                            .map_err(|msg| {
                                ApiError::new(
                                    StatusCode::INTERNAL_SERVER_ERROR,
                                    "settings_write_failed",
                                    msg,
                                )
                            })?;
                        state.pool.refresh_tool_availability().await;
                        state.pool.global_events.publish(
                            "state",
                            &json!({
                                "type": "settings_changed",
                                "scope": "codemode",
                            }),
                        );
                        Ok(json!({ "enabled": enabled }))
                    },
                )
                .await?;
            return Ok(Some(json_response(StatusCode::OK, &result, method)));
        }
    }

    if pathname == "/api/ui-hints" && (*method == Method::GET || *method == Method::HEAD) {
        let hints = state.ui_hints.read().await;
        return Ok(Some(json_response(
            StatusCode::OK,
            &serde_json::to_value(hints).unwrap_or(Value::Null),
            method,
        )));
    }

    if pathname == "/api/ui-hints/missing-key-prompt/claim" && *method == Method::POST {
        let body = read_json_body(raw_body, 128 * 1024)?;
        let Some(obj) = body.as_object() else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求的界面提示参数无效",
            ));
        };
        if obj.keys().any(|k| k != "clientLastPromptedAtMs") {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求的界面提示参数无效",
            ));
        }
        let client_last = match obj.get("clientLastPromptedAtMs") {
            None => None,
            Some(v) => Some(v.as_u64().ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "请求的界面提示时间戳无效",
                )
            })?),
        };
        let (_web_admission, _app_lease) =
            match caller {
                CallerIdentity::Web { .. } => (
                    Some(
                        state
                            .mode
                            .admit_write(caller, Some(state.host.kit().activity_gate()))
                            .await
                            .map_err(ApiError::from)?,
                    ),
                    None,
                ),
                CallerIdentity::App => {
                    if state.mode.is_stopping() {
                        return Err(ApiError::from(crate::mode::ModeRejection::Stopping));
                    }
                    let lease =
                        state.host.kit().activity_gate().enter().map_err(|msg| {
                            ApiError::from(crate::mode::ModeRejection::Updating(msg))
                        })?;
                    (None, Some(lease))
                }
            };
        let claimed = state
            .ui_hints
            .claim_missing_key_prompt(client_last, pi_ai::now_ms())
            .await
            .map_err(ApiError::from)?;
        return Ok(Some(json_response(
            StatusCode::OK,
            &serde_json::to_value(claimed).unwrap_or(Value::Null),
            method,
        )));
    }

    if pathname == "/api/files" && *method == Method::GET {
        let params = parse_query_params(query);
        let q = params
            .get("query")
            .map(|s| s.to_lowercase())
            .unwrap_or_default();
        let target_cwd = if let Some(sid) = params.get("sessionId") {
            if !is_valid_session_id_key(sid) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "请求的会话ID无效",
                ));
            }
            let slot = state.pool.open_saved(sid).await.map_err(ApiError::from)?;
            let raw = slot
                .session()
                .with_session_manager(|sm| sm.get_cwd().to_owned());
            std::path::PathBuf::from(raw)
        } else {
            state.pool.default_cwd().to_path_buf()
        };
        let all = state
            .file_cache
            .list(state.host.kit().layout(), &target_cwd);
        let total = all.len();
        let matches: Vec<Value> = all
            .into_iter()
            .filter(|p| q.is_empty() || p.to_lowercase().contains(&q))
            .take(50)
            .map(|path| {
                let dir = path
                    .rfind('/')
                    .map(|idx| path[..idx].to_owned())
                    .unwrap_or_default();
                json!({
                    "path": path,
                    "dir": dir,
                })
            })
            .collect();
        return Ok(Some(json_response(
            StatusCode::OK,
            &json!({
                "total": total,
                "files": matches,
            }),
            method,
        )));
    }

    Ok(None)
}
