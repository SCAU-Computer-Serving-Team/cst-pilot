use std::time::Duration;

use base64::Engine;
use reqwest::{Method, Response};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::error::ClientError;
use crate::state::{
    AccountStatusDto, AppHealthDto, CodemodeSettingsDto, ConnectionProbeResultDto,
    DesktopSettingsDto, DesktopSettingsPatchDto, LifecycleReportDto, MissingKeyClaimDto,
    ModelsSnapshot, ProviderStatusDto, PwshShellCloseAllDto, PwshShellLaunchDto, SessionSummary,
    TuiSettingsDto, TuiSettingsPatchDto, UiHintsDto, UpdateStateDto, UpdateStatusDto, WebOpenDto,
    WebSearchSettingsDto,
};

/// Loopback HTTP client pinned to `127.0.0.1:<port>` with environment proxies disabled,
/// redirects disabled, `X-CST-Client: app`, and `Zeroizing` Bearer token storage.
#[derive(Clone)]
pub struct AppHttpClient {
    port: u16,
    base_url: String,
    host_header: String,
    app_token: Zeroizing<String>,
    capture_claimant: Uuid,
    client: reqwest::Client,
    hub: Option<std::sync::Arc<cst_collect::CollectionHub>>,
}

impl std::fmt::Debug for AppHttpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppHttpClient")
            .field("port", &self.port)
            .field("base_url", &self.base_url)
            .field("app_token", &"[REDACTED]")
            .finish()
    }
}

impl AppHttpClient {
    pub fn new(port: u16, app_token: impl Into<String>) -> Result<Self, ClientError> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .build()
            .map_err(|e| {
                ClientError::BootstrapFailed(format!("无法初始化本机 HTTP 客户端：{e}"))
            })?;
        Ok(Self {
            port,
            base_url: format!("http://127.0.0.1:{port}"),
            host_header: format!("127.0.0.1:{port}"),
            app_token: Zeroizing::new(app_token.into()),
            capture_claimant: Uuid::new_v4(),
            client,
            hub: None,
        })
    }

    pub fn with_collection_hub(mut self, hub: std::sync::Arc<cst_collect::CollectionHub>) -> Self {
        self.hub = Some(hub);
        self
    }

    pub fn collection_hub(&self) -> Option<&std::sync::Arc<cst_collect::CollectionHub>> {
        self.hub.as_ref()
    }

    fn next_http_request_id() -> String {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!("app_{:x}_{n:x}", std::process::id())
    }

    fn emit_http_roundtrip(
        &self,
        method: &str,
        path_and_query: &str,
        req_id: &str,
        status: Option<u16>,
        duration_ms: u64,
        err_msg: Option<&str>,
    ) {
        let Some(hub) = &self.hub else {
            return;
        };
        let sanitized = cst_collect::sanitize_url_or_path(path_and_query);
        let lvl = if err_msg.is_some() || status.is_some_and(|s| s >= 500) {
            cst_collect::SeverityLevel::Error
        } else if status.is_some_and(|s| !(200..300).contains(&s)) {
            cst_collect::SeverityLevel::Warn
        } else {
            cst_collect::SeverityLevel::Debug
        };
        cst_collect::emit_collected!(
            hub,
            cst_collect::EventDomain::Client,
            lvl,
            "client.http_completed",
            format!("{method} {sanitized}") => |d| {
                let mut draft = d
                    .with_http_request_id(Some(req_id.to_owned()))
                    .with_duration_ms(Some(duration_ms))
                    .with_attributes(cst_collect::CollectedPayload::client(
                        cst_collect::ClientAttributes {
                            server_port: Some(self.port),
                            http_method: Some(method.to_owned()),
                            route_path: Some(sanitized),
                            http_status: status,
                            ..Default::default()
                        },
                    ));
                if let Some(msg) = err_msg {
                    draft = draft.with_error(cst_collect::ErrorDetail::new("client_http_error", msg));
                }
                draft
            }
        );
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn auth_header_value(&self) -> String {
        format!("Bearer {}", self.app_token.as_str())
    }

    fn loopback_url(&self, path_and_query: &str) -> Result<String, ClientError> {
        if !path_and_query.starts_with('/') {
            return Err(ClientError::BadRequest {
                code: "invalid_path".into(),
                message: "本机接口路径必须以 / 开头。".into(),
            });
        }
        Ok(format!("{}{}", self.base_url, path_and_query))
    }

    pub async fn request_json<T: DeserializeOwned>(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<&Value>,
        idempotency_key: Option<&str>,
        timeout: Option<Duration>,
    ) -> Result<T, ClientError> {
        let val = self
            .request_value(method, path_and_query, body, idempotency_key, timeout)
            .await?;
        serde_json::from_value(val).map_err(|e| ClientError::Server {
            status: 200,
            code: "invalid_response".into(),
            message: format!("解析服务端响应失败：{e}"),
        })
    }

    pub async fn request_value(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<&Value>,
        idempotency_key: Option<&str>,
        timeout: Option<Duration>,
    ) -> Result<Value, ClientError> {
        let body = body.map(|value| reqwest::Body::from(value.to_string()));
        self.request_json_body(method, path_and_query, body, idempotency_key, timeout)
            .await
    }

    async fn request_json_body(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<reqwest::Body>,
        idempotency_key: Option<&str>,
        timeout: Option<Duration>,
    ) -> Result<Value, ClientError> {
        let started = std::time::Instant::now();
        let req_id = Self::next_http_request_id();
        let method_str = method.as_str().to_owned();
        let url = self.loopback_url(path_and_query)?;
        let is_read = method == Method::GET || method == Method::HEAD;
        let mut req = self
            .client
            .request(method, url)
            .header("Host", &self.host_header)
            .header("X-CST-Client", "app")
            .header("X-CST-Request-Id", &req_id)
            .header("Authorization", self.auth_header_value());

        if let Some(dur) = timeout {
            req = req.timeout(dur);
        } else {
            req = req.timeout(Duration::from_secs(30));
        }

        if !is_read {
            let key = idempotency_key
                .map(str::to_owned)
                .unwrap_or_else(|| format!("app-{}", Uuid::now_v7().simple()));
            req = req
                .header("Idempotency-Key", key)
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body.unwrap_or_else(|| reqwest::Body::from("{}")));
        }

        let resp = req.send().await.map_err(|e| {
            let msg = format!("无法连接本机后台服务：{e}");
            self.emit_http_roundtrip(
                &method_str,
                path_and_query,
                &req_id,
                None,
                started.elapsed().as_millis() as u64,
                Some(&msg),
            );
            ClientError::Disconnected(msg)
        })?;
        let status = resp.status().as_u16();
        let bytes = resp.bytes().await.map_err(|e| {
            let msg = format!("读取本机后台服务响应中断：{e}");
            self.emit_http_roundtrip(
                &method_str,
                path_and_query,
                &req_id,
                Some(status),
                started.elapsed().as_millis() as u64,
                Some(&msg),
            );
            ClientError::Disconnected(msg)
        })?;
        let parsed: Option<Value> = serde_json::from_slice(&bytes).ok();
        let dur_ms = started.elapsed().as_millis() as u64;

        if !(200..300).contains(&status) {
            let err = ClientError::from_http_response(status, parsed.as_ref());
            self.emit_http_roundtrip(
                &method_str,
                path_and_query,
                &req_id,
                Some(status),
                dur_ms,
                Some(&err.to_string()),
            );
            return Err(err);
        }
        self.emit_http_roundtrip(
            &method_str,
            path_and_query,
            &req_id,
            Some(status),
            dur_ms,
            None,
        );
        Ok(parsed.unwrap_or(Value::Null))
    }

    /// Sends a strict empty-body `POST` request (no `Content-Type`, zero bytes in body),
    /// required by parameterless endpoints such as `/api/pwsh/shell`.
    pub async fn request_empty_post<T: DeserializeOwned>(
        &self,
        path: &str,
        timeout: Option<Duration>,
    ) -> Result<T, ClientError> {
        let started = std::time::Instant::now();
        let req_id = Self::next_http_request_id();
        let url = self.loopback_url(path)?;
        let key = format!("app-{}", Uuid::now_v7().simple());
        let resp = self
            .client
            .post(url)
            .header("Host", &self.host_header)
            .header("X-CST-Client", "app")
            .header("X-CST-Request-Id", &req_id)
            .header("Authorization", self.auth_header_value())
            .header("Idempotency-Key", key)
            .timeout(timeout.unwrap_or(Duration::from_secs(15)))
            .send()
            .await
            .map_err(|e| {
                let msg = format!("无法连接本机后台服务：{e}");
                self.emit_http_roundtrip(
                    "POST",
                    path,
                    &req_id,
                    None,
                    started.elapsed().as_millis() as u64,
                    Some(&msg),
                );
                ClientError::Disconnected(msg)
            })?;
        let status = resp.status().as_u16();
        let bytes = resp.bytes().await.map_err(|e| {
            let msg = format!("读取本机后台服务响应中断：{e}");
            self.emit_http_roundtrip(
                "POST",
                path,
                &req_id,
                Some(status),
                started.elapsed().as_millis() as u64,
                Some(&msg),
            );
            ClientError::Disconnected(msg)
        })?;
        let parsed: Option<Value> = serde_json::from_slice(&bytes).ok();
        let dur_ms = started.elapsed().as_millis() as u64;
        if !(200..300).contains(&status) {
            let err = ClientError::from_http_response(status, parsed.as_ref());
            self.emit_http_roundtrip(
                "POST",
                path,
                &req_id,
                Some(status),
                dur_ms,
                Some(&err.to_string()),
            );
            return Err(err);
        }
        self.emit_http_roundtrip("POST", path, &req_id, Some(status), dur_ms, None);
        serde_json::from_value(parsed.unwrap_or(Value::Null)).map_err(|e| ClientError::Server {
            status: 200,
            code: "invalid_response".into(),
            message: format!("解析服务端响应失败：{e}"),
        })
    }

    pub async fn open_pwsh_shell(&self) -> Result<PwshShellLaunchDto, ClientError> {
        self.request_empty_post("/api/pwsh/shell", Some(Duration::from_secs(10)))
            .await
    }

    pub async fn close_all_pwsh_shells(&self) -> Result<PwshShellCloseAllDto, ClientError> {
        self.request_empty_post("/api/pwsh/shell/close-all", Some(Duration::from_secs(10)))
            .await
    }

    pub async fn request_bytes(
        &self,
        path_and_query: &str,
        timeout: Option<Duration>,
    ) -> Result<Vec<u8>, ClientError> {
        let started = std::time::Instant::now();
        let req_id = Self::next_http_request_id();
        let url = self.loopback_url(path_and_query)?;
        let req = self
            .client
            .get(url)
            .header("Host", &self.host_header)
            .header("X-CST-Client", "app")
            .header("X-CST-Request-Id", &req_id)
            .header("Authorization", self.auth_header_value())
            .timeout(timeout.unwrap_or(Duration::from_secs(15)));
        let resp = req.send().await.map_err(|e| {
            let msg = format!("无法连接本机后台服务：{e}");
            self.emit_http_roundtrip(
                "GET",
                path_and_query,
                &req_id,
                None,
                started.elapsed().as_millis() as u64,
                Some(&msg),
            );
            ClientError::Disconnected(msg)
        })?;
        let status = resp.status().as_u16();
        let bytes = resp.bytes().await.map_err(|e| {
            let msg = format!("读取本机后台服务响应中断：{e}");
            self.emit_http_roundtrip(
                "GET",
                path_and_query,
                &req_id,
                Some(status),
                started.elapsed().as_millis() as u64,
                Some(&msg),
            );
            ClientError::Disconnected(msg)
        })?;
        let dur_ms = started.elapsed().as_millis() as u64;
        if !(200..300).contains(&status) {
            let parsed: Option<Value> = serde_json::from_slice(&bytes).ok();
            let err = ClientError::from_http_response(status, parsed.as_ref());
            self.emit_http_roundtrip(
                "GET",
                path_and_query,
                &req_id,
                Some(status),
                dur_ms,
                Some(&err.to_string()),
            );
            return Err(err);
        }
        self.emit_http_roundtrip("GET", path_and_query, &req_id, Some(status), dur_ms, None);
        Ok(bytes.to_vec())
    }

    pub async fn open_sse_stream(
        &self,
        path_and_query: &str,
        last_event_id: Option<&str>,
    ) -> Result<Response, ClientError> {
        let started = std::time::Instant::now();
        let req_id = Self::next_http_request_id();
        let url = self.loopback_url(path_and_query)?;
        let mut req = self
            .client
            .get(url)
            .header("Host", &self.host_header)
            .header("X-CST-Client", "app")
            .header("X-CST-Request-Id", &req_id)
            .header("Accept", "text/event-stream")
            .header("Authorization", self.auth_header_value());
        if let Some(id) = last_event_id.filter(|s| !s.is_empty()) {
            req = req.header("Last-Event-ID", id);
        }
        let resp = req.send().await.map_err(|e| {
            let msg = format!("建立事件流连接失败：{e}");
            self.emit_http_roundtrip(
                "GET",
                path_and_query,
                &req_id,
                None,
                started.elapsed().as_millis() as u64,
                Some(&msg),
            );
            ClientError::Disconnected(msg)
        })?;
        let status = resp.status().as_u16();
        let dur_ms = started.elapsed().as_millis() as u64;
        if !(200..300).contains(&status) {
            let bytes = resp.bytes().await.unwrap_or_default();
            let parsed: Option<Value> = serde_json::from_slice(&bytes).ok();
            let err = ClientError::from_http_response(status, parsed.as_ref());
            self.emit_http_roundtrip(
                "GET",
                path_and_query,
                &req_id,
                Some(status),
                dur_ms,
                Some(&err.to_string()),
            );
            return Err(err);
        }
        self.emit_http_roundtrip("GET", path_and_query, &req_id, Some(status), dur_ms, None);
        Ok(resp)
    }

    pub async fn health(&self, timeout: Duration) -> Result<AppHealthDto, ClientError> {
        self.request_json(Method::GET, "/api/health", None, None, Some(timeout))
            .await
    }

    pub async fn state(&self) -> Result<Value, ClientError> {
        self.request_value(Method::GET, "/api/state", None, None, None)
            .await
    }

    pub async fn lifecycle(&self) -> Result<LifecycleReportDto, ClientError> {
        self.request_json(
            Method::GET,
            "/api/lifecycle",
            None,
            None,
            Some(Duration::from_secs(3)),
        )
        .await
    }

    pub async fn list_sessions(&self) -> Result<Vec<SessionSummary>, ClientError> {
        let val = self
            .request_value(Method::GET, "/api/sessions", None, None, None)
            .await?;
        if let Some(arr) = val.get("sessions").or(Some(&val)).and_then(Value::as_array) {
            serde_json::from_value(Value::Array(arr.clone())).map_err(|e| ClientError::Server {
                status: 200,
                code: "invalid_response".into(),
                message: e.to_string(),
            })
        } else {
            Ok(Vec::new())
        }
    }

    pub async fn get_session_snapshot(&self, session_id: &str) -> Result<Value, ClientError> {
        let encoded = encode_segment(session_id);
        self.request_value(
            Method::GET,
            &format!("/api/sessions/{encoded}"),
            None,
            None,
            None,
        )
        .await
    }

    pub async fn create_session(
        &self,
        request_key: &str,
        provider: Option<&str>,
        model_id: Option<&str>,
        thinking_level: Option<&str>,
    ) -> Result<String, ClientError> {
        let mut body = serde_json::Map::new();
        if let (Some(p), Some(m)) = (provider, model_id) {
            body.insert("provider".into(), Value::String(p.to_owned()));
            body.insert("modelId".into(), Value::String(m.to_owned()));
        }
        if let Some(t) = thinking_level {
            body.insert("thinkingLevel".into(), Value::String(t.to_owned()));
        }
        let val = self
            .request_value(
                Method::POST,
                "/api/sessions",
                Some(&Value::Object(body)),
                Some(request_key),
                None,
            )
            .await?;
        val.get("session")
            .and_then(|s| s.get("id"))
            .or_else(|| val.get("sessionId"))
            .or_else(|| val.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| ClientError::Server {
                status: 200,
                code: "invalid_response".into(),
                message: "新建会话未返回有效会话 ID。".into(),
            })
    }

    pub async fn rename_session(&self, session_id: &str, name: &str) -> Result<Value, ClientError> {
        let encoded = encode_segment(session_id);
        let key = uuid::Uuid::new_v4().to_string();
        self.request_value(
            Method::PATCH,
            &format!("/api/sessions/{encoded}"),
            Some(&json!({ "name": name })),
            Some(&key),
            Some(Duration::from_secs(5)),
        )
        .await
    }

    pub async fn reset_session_title(
        &self,
        session_id: &str,
    ) -> Result<crate::state::ResetSessionTitleResultDto, ClientError> {
        let encoded = encode_segment(session_id);
        self.request_json(
            Method::POST,
            &format!("/api/sessions/{encoded}/reset-title"),
            Some(&json!({})),
            None,
            Some(Duration::from_secs(30)),
        )
        .await
    }

    pub async fn delete_session(&self, session_id: &str) -> Result<Value, ClientError> {
        let encoded = encode_segment(session_id);
        let key = uuid::Uuid::new_v4().to_string();
        self.request_value(
            Method::DELETE,
            &format!("/api/sessions/{encoded}"),
            None,
            Some(&key),
            Some(Duration::from_secs(5)),
        )
        .await
    }

    pub async fn check_session_creation(
        &self,
        request_key: &str,
    ) -> Result<(String, Option<String>), ClientError> {
        let encoded = encode_segment(request_key);
        let val = self
            .request_value(
                Method::GET,
                &format!("/api/sessions/creation/{encoded}"),
                None,
                None,
                Some(Duration::from_secs(5)),
            )
            .await?;
        let status = val
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("missing")
            .to_owned();
        let session_id = val
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok((status, session_id))
    }

    pub async fn post_session_message(
        &self,
        session_id: &str,
        client_message_id: &str,
        payload: &Value,
    ) -> Result<Value, ClientError> {
        let encoded = encode_segment(session_id);
        self.request_value(
            Method::POST,
            &format!("/api/sessions/{encoded}/messages"),
            Some(payload),
            Some(client_message_id),
            None,
        )
        .await
    }

    pub async fn check_message_receipt(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> Result<Option<Value>, ClientError> {
        let sid = encode_segment(session_id);
        let mid = encode_segment(message_id);
        let val = self
            .request_value(
                Method::GET,
                &format!("/api/sessions/{sid}/messages/{mid}"),
                None,
                None,
                Some(Duration::from_secs(5)),
            )
            .await?;
        Ok(val.get("item").filter(|v| !v.is_null()).cloned())
    }

    pub async fn put_multiplex_subscriptions(
        &self,
        client_id: &str,
        sessions: &[String],
        last_event_ids: Option<&serde_json::Map<String, Value>>,
    ) -> Result<Value, ClientError> {
        let cid = encode_segment(client_id);
        let mut body = serde_json::Map::new();
        body.insert(
            "sessions".into(),
            Value::Array(sessions.iter().cloned().map(Value::String).collect()),
        );
        if let Some(ids) = last_event_ids
            && !ids.is_empty()
        {
            body.insert("lastEventIds".into(), Value::Object(ids.clone()));
        }
        self.request_value(
            Method::PUT,
            &format!("/api/events/stream/{cid}/subscriptions"),
            Some(&Value::Object(body)),
            None,
            Some(Duration::from_secs(5)),
        )
        .await
    }

    pub async fn get_models(
        &self,
        session_id: Option<&str>,
    ) -> Result<ModelsSnapshot, ClientError> {
        let path = match session_id {
            Some(sid) => format!("/api/models?sessionId={}", encode_segment(sid)),
            None => "/api/models".into(),
        };
        self.request_json(Method::GET, &path, None, None, None)
            .await
    }

    pub async fn get_auth_providers(&self) -> Result<Vec<ProviderStatusDto>, ClientError> {
        let val = self
            .request_value(Method::GET, "/api/auth", None, None, None)
            .await?;
        let arr = val
            .get("providers")
            .or(Some(&val))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        serde_json::from_value(Value::Array(arr)).map_err(|e| ClientError::Server {
            status: 200,
            code: "invalid_response".into(),
            message: e.to_string(),
        })
    }

    pub async fn get_account(&self, refresh: bool) -> Result<AccountStatusDto, ClientError> {
        let path = if refresh {
            "/api/account?refresh=1"
        } else {
            "/api/account"
        };
        self.request_json(Method::GET, path, None, None, None).await
    }

    pub async fn get_desktop_settings(&self) -> Result<DesktopSettingsDto, ClientError> {
        self.request_json(Method::GET, "/api/app/settings", None, None, None)
            .await
    }

    pub async fn patch_desktop_settings(
        &self,
        patch: &DesktopSettingsPatchDto,
    ) -> Result<DesktopSettingsDto, ClientError> {
        let body = serde_json::to_value(patch).unwrap_or_else(|_| json!({}));
        self.request_json(
            Method::PATCH,
            "/api/app/settings",
            Some(&body),
            None,
            Some(Duration::from_secs(5)),
        )
        .await
    }

    pub async fn get_tui_settings(&self) -> Result<TuiSettingsDto, ClientError> {
        self.request_json(Method::GET, "/api/app/tui-settings", None, None, None)
            .await
    }

    pub async fn patch_tui_settings(
        &self,
        patch: &TuiSettingsPatchDto,
    ) -> Result<TuiSettingsDto, ClientError> {
        let body = serde_json::to_value(patch).unwrap_or_else(|_| json!({}));
        self.request_json(
            Method::PATCH,
            "/api/app/tui-settings",
            Some(&body),
            None,
            Some(Duration::from_secs(5)),
        )
        .await
    }

    pub async fn open_web(&self) -> Result<WebOpenDto, ClientError> {
        self.request_json(
            Method::POST,
            "/api/app/web/open",
            Some(&json!({})),
            None,
            Some(Duration::from_secs(5)),
        )
        .await
    }

    pub async fn close_web(&self) -> Result<Value, ClientError> {
        self.request_value(
            Method::POST,
            "/api/app/web/close",
            Some(&json!({})),
            None,
            Some(Duration::from_secs(5)),
        )
        .await
    }

    pub async fn app_exit(&self, timeout: Duration) -> Result<Value, ClientError> {
        self.request_value(
            Method::POST,
            "/api/app/exit",
            Some(&json!({})),
            None,
            Some(timeout),
        )
        .await
    }

    pub async fn get_ui_hints(&self) -> Result<UiHintsDto, ClientError> {
        self.request_json(Method::GET, "/api/ui-hints", None, None, None)
            .await
    }

    pub async fn claim_missing_key_prompt(
        &self,
        client_last_prompted_at_ms: Option<u64>,
    ) -> Result<MissingKeyClaimDto, ClientError> {
        let body = match client_last_prompted_at_ms {
            Some(ts) => json!({ "clientLastPromptedAtMs": ts }),
            None => json!({}),
        };
        self.request_json(
            Method::POST,
            "/api/ui-hints/missing-key-prompt/claim",
            Some(&body),
            None,
            Some(Duration::from_secs(5)),
        )
        .await
    }

    pub async fn get_update_status(&self) -> Result<UpdateStateDto, ClientError> {
        self.request_json(Method::GET, "/api/app/update/status", None, None, None)
            .await
    }

    pub async fn check_update(&self) -> Result<UpdateStatusDto, ClientError> {
        self.request_json(
            Method::POST,
            "/api/app/update/check",
            Some(&json!({})),
            None,
            Some(Duration::from_secs(30)),
        )
        .await
    }

    pub async fn prepare_update(&self) -> Result<UpdateStatusDto, ClientError> {
        self.request_json(
            Method::POST,
            "/api/app/update/prepare",
            Some(&json!({})),
            None,
            Some(Duration::from_secs(660)),
        )
        .await
    }

    pub async fn cancel_update(
        &self,
        operation_id: Option<&str>,
    ) -> Result<UpdateStatusDto, ClientError> {
        let body = match operation_id {
            Some(id) => json!({ "operationId": id }),
            None => json!({}),
        };
        self.request_json(
            Method::POST,
            "/api/app/update/cancel",
            Some(&body),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn launch_update(
        &self,
        app_pid: u32,
        app_created: u64,
        ui: &str,
    ) -> Result<Value, ClientError> {
        let body = json!({
            "appPid": app_pid,
            "appCreated": app_created,
            "ui": ui,
        });
        self.request_value(
            Method::POST,
            "/api/app/update/launch",
            Some(&body),
            None,
            Some(Duration::from_secs(15)),
        )
        .await
    }

    pub async fn abort_session(&self, session_id: &str) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        self.request_value(
            Method::POST,
            &format!("/api/sessions/{sid}/abort"),
            Some(&json!({})),
            None,
            Some(Duration::from_secs(5)),
        )
        .await
    }

    pub async fn compact_session(
        &self,
        session_id: &str,
        instructions: Option<&str>,
    ) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        let body = match instructions.filter(|s| !s.trim().is_empty()) {
            Some(inst) => json!({ "instructions": inst }),
            None => json!({}),
        };
        self.request_value(
            Method::POST,
            &format!("/api/sessions/{sid}/compact"),
            Some(&body),
            None,
            Some(Duration::from_secs(120)),
        )
        .await
    }

    pub async fn fork_session(
        &self,
        session_id: &str,
        entry_id: &str,
    ) -> Result<String, ClientError> {
        let sid = encode_segment(session_id);
        let val = self
            .request_value(
                Method::POST,
                &format!("/api/sessions/{sid}/fork"),
                Some(&json!({ "entryId": entry_id })),
                None,
                Some(Duration::from_secs(10)),
            )
            .await?;
        val.get("id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| ClientError::Server {
                status: 200,
                code: "invalid_response".into(),
                message: "派生会话未返回新会话 ID。".into(),
            })
    }

    pub async fn get_session_tree(&self, session_id: &str) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        self.request_value(
            Method::GET,
            &format!("/api/sessions/{sid}/tree?format=flat"),
            None,
            None,
            Some(Duration::from_secs(15)),
        )
        .await
    }

    pub async fn get_session_usage(&self, session_id: &str) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        self.request_value(
            Method::GET,
            &format!("/api/sessions/{sid}/usage"),
            None,
            None,
            Some(Duration::from_secs(5)),
        )
        .await
    }

    pub async fn get_insights_overview(
        &self,
        from: Option<&str>,
        to: Option<&str>,
        date: Option<&str>,
        tz_offset_minutes: Option<i32>,
    ) -> Result<crate::insights::ContextInsightsOverviewDto, ClientError> {
        let mut params = Vec::new();
        if let Some(d) = date.filter(|s| !s.trim().is_empty()) {
            params.push(format!("date={}", encode_segment(d)));
        } else {
            if let Some(f) = from.filter(|s| !s.trim().is_empty()) {
                params.push(format!("from={}", encode_segment(f)));
            }
            if let Some(t) = to.filter(|s| !s.trim().is_empty()) {
                params.push(format!("to={}", encode_segment(t)));
            }
        }
        if let Some(tz) = tz_offset_minutes {
            params.push(format!("tzOffsetMinutes={tz}"));
        }
        let path = if params.is_empty() {
            "/api/insights/overview".to_owned()
        } else {
            format!("/api/insights/overview?{}", params.join("&"))
        };
        let value = self
            .request_value(
                Method::GET,
                &path,
                None,
                None,
                Some(Duration::from_secs(15)),
            )
            .await?;
        serde_json::from_value(value).map_err(|e| ClientError::Server {
            status: 500,
            code: "invalid_response".to_owned(),
            message: format!("解析上下文洞察概览响应失败：{e}"),
        })
    }

    pub async fn get_insights_session(
        &self,
        session_id: &str,
        leaf_id: Option<&str>,
        tz_offset_minutes: Option<i32>,
    ) -> Result<crate::insights::ContextInsightsSessionDto, ClientError> {
        let sid = encode_segment(session_id);
        let mut params = Vec::new();
        if let Some(lid) = leaf_id.filter(|s| !s.trim().is_empty()) {
            params.push(format!("leafId={}", encode_segment(lid)));
        }
        if let Some(tz) = tz_offset_minutes {
            params.push(format!("tzOffsetMinutes={tz}"));
        }
        let path = if params.is_empty() {
            format!("/api/insights/sessions/{sid}")
        } else {
            format!("/api/insights/sessions/{sid}?{}", params.join("&"))
        };
        let value = self
            .request_value(
                Method::GET,
                &path,
                None,
                None,
                Some(Duration::from_secs(15)),
            )
            .await?;
        serde_json::from_value(value).map_err(|e| ClientError::Server {
            status: 500,
            code: "invalid_response".to_owned(),
            message: format!("解析会话上下文洞察响应失败：{e}"),
        })
    }

    pub async fn navigate_session_tree(
        &self,
        session_id: &str,
        entry_id: &str,
        summarize: bool,
        custom_instructions: Option<&str>,
    ) -> Result<Value, ClientError> {
        self.navigate_tree_request(session_id, entry_id, summarize, custom_instructions, None)
            .await
    }

    pub async fn navigate_session_tree_to_leaf(
        &self,
        session_id: &str,
        entry_id: &str,
        expected_leaf: Option<&str>,
    ) -> Result<Value, ClientError> {
        self.navigate_tree_request(session_id, entry_id, false, None, Some(expected_leaf))
            .await
    }

    async fn navigate_tree_request(
        &self,
        session_id: &str,
        entry_id: &str,
        summarize: bool,
        custom_instructions: Option<&str>,
        expected_leaf: Option<Option<&str>>,
    ) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        let mut body = serde_json::Map::new();
        body.insert("entryId".into(), Value::String(entry_id.to_owned()));
        if let Some(expected) = expected_leaf {
            body.insert("expectedLeafId".into(), json!(expected));
        }
        if summarize {
            body.insert("summarize".into(), Value::Bool(true));
        }
        if let Some(inst) = custom_instructions.filter(|s| !s.trim().is_empty()) {
            body.insert("customInstructions".into(), Value::String(inst.to_owned()));
        }
        self.request_value(
            Method::POST,
            &format!("/api/sessions/{sid}/tree/navigate"),
            Some(&Value::Object(body)),
            None,
            Some(Duration::from_secs(120)),
        )
        .await
    }

    pub async fn abort_session_tree(&self, session_id: &str) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        self.request_value(
            Method::POST,
            &format!("/api/sessions/{sid}/tree/abort"),
            Some(&json!({})),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn set_session_tree_label(
        &self,
        session_id: &str,
        entry_id: &str,
        label: Option<&str>,
    ) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        let body = json!({
            "entryId": entry_id,
            "label": label,
        });
        self.request_value(
            Method::POST,
            &format!("/api/sessions/{sid}/tree/label"),
            Some(&body),
            None,
            Some(Duration::from_secs(15)),
        )
        .await
    }

    pub async fn edit_queue_item(
        &self,
        session_id: &str,
        item_id: &str,
        version: u64,
        text: &str,
    ) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        let iid = encode_segment(item_id);
        self.request_value(
            Method::PATCH,
            &format!("/api/sessions/{sid}/queue/{iid}"),
            Some(&json!({ "version": version, "text": text })),
            None,
            Some(Duration::from_secs(5)),
        )
        .await
    }

    pub async fn delete_queue_item(
        &self,
        session_id: &str,
        item_id: &str,
        version: u64,
    ) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        let iid = encode_segment(item_id);
        self.request_value(
            Method::DELETE,
            &format!("/api/sessions/{sid}/queue/{iid}"),
            Some(&json!({ "version": version })),
            None,
            Some(Duration::from_secs(5)),
        )
        .await
    }

    pub async fn reorder_queue(
        &self,
        session_id: &str,
        version: u64,
        ids: &[String],
    ) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        self.request_value(
            Method::PUT,
            &format!("/api/sessions/{sid}/queue/order"),
            Some(&json!({ "version": version, "ids": ids })),
            None,
            Some(Duration::from_secs(5)),
        )
        .await
    }

    pub async fn steer_queue_item(
        &self,
        session_id: &str,
        item_id: &str,
        version: u64,
    ) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        let iid = encode_segment(item_id);
        self.request_value(
            Method::POST,
            &format!("/api/sessions/{sid}/queue/{iid}/steer"),
            Some(&json!({ "version": version })),
            None,
            Some(Duration::from_secs(5)),
        )
        .await
    }

    pub async fn retry_queue_item(
        &self,
        session_id: &str,
        item_id: &str,
        version: u64,
    ) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        let iid = encode_segment(item_id);
        self.request_value(
            Method::POST,
            &format!("/api/sessions/{sid}/queue/{iid}/retry"),
            Some(&json!({ "version": version })),
            None,
            Some(Duration::from_secs(5)),
        )
        .await
    }

    pub async fn select_model(
        &self,
        session_id: Option<&str>,
        provider: &str,
        model_id: &str,
    ) -> Result<Value, ClientError> {
        let mut body = serde_json::Map::new();
        body.insert("provider".into(), Value::String(provider.to_owned()));
        body.insert("modelId".into(), Value::String(model_id.to_owned()));
        if let Some(sid) = session_id {
            body.insert("sessionId".into(), Value::String(sid.to_owned()));
        }
        self.request_value(
            Method::POST,
            "/api/models/select",
            Some(&Value::Object(body)),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn set_session_thinking_level(
        &self,
        session_id: &str,
        level: &str,
    ) -> Result<Value, ClientError> {
        self.request_value(
            Method::POST,
            "/api/models/thinking",
            Some(&json!({ "sessionId": session_id, "level": level })),
            None,
            Some(Duration::from_secs(5)),
        )
        .await
    }

    pub async fn get_provider_quota(
        &self,
        provider: &str,
        refresh: bool,
    ) -> Result<Value, ClientError> {
        let p = encode_segment(provider);
        let path = if refresh {
            format!("/api/quota?provider={p}&refresh=1")
        } else {
            format!("/api/quota?provider={p}")
        };
        self.request_value(
            Method::GET,
            &path,
            None,
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn search_files(
        &self,
        session_id: Option<&str>,
        query: &str,
    ) -> Result<Vec<String>, ClientError> {
        let q = encode_segment(query);
        let path = match session_id {
            Some(sid) => format!("/api/files?sessionId={}&query={q}", encode_segment(sid)),
            None => format!("/api/files?query={q}"),
        };
        let val = self
            .request_value(Method::GET, &path, None, None, Some(Duration::from_secs(5)))
            .await?;
        let files = val
            .get("files")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| item.get("path").and_then(Value::as_str).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        Ok(files)
    }

    pub async fn get_session_attachment_bytes(
        &self,
        session_id: &str,
        attachment_id: &str,
    ) -> Result<Vec<u8>, ClientError> {
        let sid = encode_segment(session_id);
        let aid = encode_segment(attachment_id);
        self.request_bytes(&format!("/api/sessions/{sid}/attachments/{aid}"), None)
            .await
    }

    pub async fn export_session_runbook(
        &self,
        session_id: &str,
        entry_id: &str,
        tool_call_id: &str,
        open: bool,
    ) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        self.request_value(
            Method::POST,
            &format!("/api/sessions/{sid}/runbook/export"),
            Some(&json!({
                "entryId": entry_id,
                "toolCallId": tool_call_id,
                "open": open,
            })),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn open_session_runbook(
        &self,
        session_id: &str,
        entry_id: &str,
        tool_call_id: &str,
    ) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        self.request_value(
            Method::POST,
            &format!("/api/sessions/{sid}/runbook/open"),
            Some(&json!({
                "entryId": entry_id,
                "toolCallId": tool_call_id
            })),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn run_session_runbook_step(
        &self,
        session_id: &str,
        entry_id: &str,
        tool_call_id: &str,
        step_index: usize,
        confirmed: bool,
    ) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        self.request_value(
            Method::POST,
            &format!("/api/sessions/{sid}/runbook/run"),
            Some(&json!({
                "entryId": entry_id,
                "toolCallId": tool_call_id,
                "stepIndex": step_index,
                "confirmed": confirmed,
            })),
            None,
            Some(Duration::from_secs(15)),
        )
        .await
    }

    pub async fn cancel_session_runbook_run(
        &self,
        session_id: &str,
        run_id: &str,
    ) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        self.request_value(
            Method::POST,
            &format!("/api/sessions/{sid}/runbook/cancel"),
            Some(&json!({
                "runId": run_id,
            })),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    /// Submits a BitLocker recovery password directly over a short-lived loopback TCP socket using
    /// stack-backed `Zeroizing` buffers — skipping `SessionOutbox`, `reqwest::Body` `Bytes` clones,
    /// and automatic disconnect retries.
    pub async fn respond_bitlocker_password(
        &self,
        session_id: &str,
        request_id: &str,
        password_buf: zeroize::Zeroizing<[u8; 55]>,
        password_len: usize,
    ) -> Result<Value, ClientError> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let len = password_len.min(55);
        let pw_slice = &password_buf[..len];
        if pw_slice.is_empty() || !pw_slice.iter().all(|b| b.is_ascii_digit() || *b == b'-') {
            return Err(ClientError::BadRequest {
                code: "invalid_bitlocker_input".into(),
                message: "恢复密码必须为八组六位数字，用连字符分隔".into(),
            });
        }

        let sid = encode_segment(session_id);
        let rid = encode_segment(request_id);
        let path = format!("/api/sessions/{sid}/bitlocker/{rid}");

        let mut json_buf = zeroize::Zeroizing::new([0u8; 96]);
        let prefix = b"{\"password\":\"";
        let suffix = b"\"}";
        let body_len = prefix.len() + len + suffix.len();
        json_buf[..prefix.len()].copy_from_slice(prefix);
        json_buf[prefix.len()..prefix.len() + len].copy_from_slice(pw_slice);
        json_buf[prefix.len() + len..body_len].copy_from_slice(suffix);
        drop(password_buf);

        let auth_hdr = zeroize::Zeroizing::new(self.auth_header_value());
        let head = zeroize::Zeroizing::new(format!(
            "POST {path} HTTP/1.1\r\nHost: {}\r\nX-CST-Client: app\r\nAuthorization: {}\r\nContent-Type: application/json\r\nContent-Length: {body_len}\r\nConnection: close\r\n\r\n",
            self.host_header,
            auth_hdr.as_str()
        ));

        let addr = format!("127.0.0.1:{}", self.port);
        let io_fut = async {
            let mut stream = tokio::net::TcpStream::connect(&addr)
                .await
                .map_err(|e| ClientError::Disconnected(format!("无法连接本机后台服务：{e}")))?;
            stream.write_all(head.as_bytes()).await.map_err(|e| {
                ClientError::Disconnected(format!("提交 BitLocker 请求头失败：{e}"))
            })?;
            stream.write_all(&json_buf[..body_len]).await.map_err(|e| {
                ClientError::Disconnected(format!("提交 BitLocker 请求体失败：{e}"))
            })?;
            drop(json_buf);

            let mut resp_buf = Vec::with_capacity(1024);
            stream
                .read_to_end(&mut resp_buf)
                .await
                .map_err(|e| ClientError::Disconnected(format!("读取 BitLocker 响应中断：{e}")))?;
            Ok::<Vec<u8>, ClientError>(resp_buf)
        };

        let raw_resp = tokio::time::timeout(Duration::from_secs(10), io_fut)
            .await
            .map_err(|_| ClientError::Disconnected("BitLocker 响应超时。".into()))??;

        let split_pos = raw_resp
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|p| p + 4)
            .unwrap_or(raw_resp.len());
        let status_line = std::str::from_utf8(&raw_resp[..split_pos]).unwrap_or("");
        let status = status_line
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(500);
        let parsed: Option<Value> = serde_json::from_slice(&raw_resp[split_pos..]).ok();
        if !(200..300).contains(&status) {
            return Err(ClientError::from_http_response(status, parsed.as_ref()));
        }
        Ok(parsed.unwrap_or(Value::Null))
    }

    pub async fn respond_bitlocker_confirm(
        &self,
        session_id: &str,
        request_id: &str,
        confirm: bool,
    ) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        let rid = encode_segment(request_id);
        self.request_value(
            Method::POST,
            &format!("/api/sessions/{sid}/bitlocker/{rid}"),
            Some(&json!({ "confirm": confirm })),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn cancel_bitlocker_request(
        &self,
        session_id: &str,
        request_id: &str,
    ) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        let rid = encode_segment(request_id);
        self.request_value(
            Method::POST,
            &format!("/api/sessions/{sid}/bitlocker/{rid}"),
            Some(&json!({ "cancel": true })),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn preview_session_export(
        &self,
        session_id: &str,
        format: &str,
        theme: &str,
        include_thinking: bool,
        include_tools: bool,
    ) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        self.request_value(
            Method::POST,
            &format!("/api/sessions/{sid}/exports/preview"),
            Some(&json!({
                "format": format,
                "theme": theme,
                "includeThinking": include_thinking,
                "includeTools": include_tools,
            })),
            None,
            Some(Duration::from_secs(20)),
        )
        .await
    }

    pub async fn create_session_export(
        &self,
        session_id: &str,
        format: &str,
        theme: &str,
        include_thinking: bool,
        include_tools: bool,
    ) -> Result<Value, ClientError> {
        self.create_session_export_with_compression(
            session_id,
            format,
            theme,
            include_thinking,
            include_tools,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_session_export_with_compression(
        &self,
        session_id: &str,
        format: &str,
        theme: &str,
        include_thinking: bool,
        include_tools: bool,
        compression_preset: Option<&str>,
    ) -> Result<Value, ClientError> {
        let sid = encode_segment(session_id);
        let mut body = json!({
            "format": format,
            "theme": theme,
            "includeThinking": include_thinking,
            "includeTools": include_tools,
        });
        if format != "html"
            && let Some(obj) = body.as_object_mut()
            && let Some(p) = compression_preset
        {
            obj.insert("compressionPreset".to_owned(), json!(p));
        }
        self.request_value(
            Method::POST,
            &format!("/api/sessions/{sid}/exports"),
            Some(&body),
            None,
            Some(Duration::from_secs(30)),
        )
        .await
    }

    pub async fn get_export_job(&self, export_id: &str) -> Result<Value, ClientError> {
        let eid = encode_segment(export_id);
        self.request_value(
            Method::GET,
            &format!("/api/exports/{eid}"),
            None,
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn search_sessions(
        &self,
        query: &str,
        active_session_id: Option<&str>,
        title_offset: usize,
        title_limit: usize,
        content_offset: usize,
        content_limit: usize,
        snapshot_token: Option<&str>,
    ) -> Result<cst_search::SessionSearchResponseDto, ClientError> {
        let qs = {
            let mut ser = url::form_urlencoded::Serializer::new(String::new());
            ser.append_pair("q", query);
            if let Some(active) = active_session_id.filter(|s| !s.is_empty()) {
                ser.append_pair("activeSessionId", active);
            }
            ser.append_pair("titleOffset", &title_offset.to_string());
            ser.append_pair("titleLimit", &title_limit.clamp(1, 50).to_string());
            ser.append_pair("contentOffset", &content_offset.to_string());
            ser.append_pair("contentLimit", &content_limit.clamp(1, 50).to_string());
            if let Some(tok) = snapshot_token.filter(|s| !s.is_empty()) {
                ser.append_pair("snapshotToken", tok);
            }
            ser.finish()
        };
        self.request_json(
            Method::GET,
            &format!("/api/sessions/search?{qs}"),
            None,
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn list_recent_exports(
        &self,
        limit: usize,
    ) -> Result<Vec<crate::state::RecentExportSummary>, ClientError> {
        let clamped = limit.clamp(1, 50);
        let value = self
            .request_value(
                Method::GET,
                &format!("/api/exports/recent?limit={clamped}"),
                None,
                None,
                Some(Duration::from_secs(10)),
            )
            .await?;
        let exports = value
            .get("exports")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        serde_json::from_value(exports).map_err(|err| ClientError::Server {
            status: 200,
            code: "invalid_response".to_owned(),
            message: format!("解析近期导出列表失败：{err}"),
        })
    }

    pub async fn open_export_directory(&self, export_id: &str) -> Result<Value, ClientError> {
        let eid = encode_segment(export_id);
        self.request_value(
            Method::POST,
            &format!("/api/exports/{eid}/open"),
            Some(&json!({})),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn refresh_models_catalog(&self) -> Result<Value, ClientError> {
        self.request_value(
            Method::POST,
            "/api/models/refresh",
            Some(&json!({})),
            None,
            Some(Duration::from_secs(60)),
        )
        .await
    }

    pub async fn set_default_model(
        &self,
        provider: &str,
        model_id: &str,
    ) -> Result<Value, ClientError> {
        self.request_value(
            Method::POST,
            "/api/models/default",
            Some(&json!({
                "provider": provider,
                "modelId": model_id,
            })),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn set_scoped_models(
        &self,
        patterns: &[String],
        empty: bool,
    ) -> Result<Value, ClientError> {
        self.save_model_scope(patterns, empty, false).await
    }

    pub(crate) async fn save_model_scope(
        &self,
        patterns: &[String],
        empty: bool,
        preserve_explicit: bool,
    ) -> Result<Value, ClientError> {
        let mut body = serde_json::Map::new();
        body.insert(
            "patterns".into(),
            Value::Array(patterns.iter().cloned().map(Value::String).collect()),
        );
        if empty {
            body.insert("empty".into(), Value::Bool(true));
        }
        if preserve_explicit {
            body.insert("preserveExplicit".into(), Value::Bool(true));
        }
        self.request_value(
            Method::POST,
            "/api/models/scoped",
            Some(&Value::Object(body)),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn get_custom_provider(&self, provider_id: &str) -> Result<Value, ClientError> {
        let pid = encode_segment(provider_id);
        self.request_value(
            Method::GET,
            &format!("/api/auth/custom/{pid}"),
            None,
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn save_custom_provider(
        &self,
        payload: &serde_json::Map<String, Value>,
        key: Option<zeroize::Zeroizing<String>>,
    ) -> Result<Value, ClientError> {
        #[derive(serde::Serialize)]
        struct CustomProviderBody<'a> {
            #[serde(flatten)]
            config: &'a serde_json::Map<String, Value>,
            #[serde(rename = "apiKey", skip_serializing_if = "Option::is_none")]
            key: Option<&'a str>,
        }

        let body = secret_json_body(&CustomProviderBody {
            config: payload,
            key: key.as_ref().map(|k| k.as_str()),
        })?;
        drop(key);
        self.request_json_body(
            Method::POST,
            "/api/auth/custom",
            Some(body),
            None,
            Some(Duration::from_secs(20)),
        )
        .await
    }

    pub async fn delete_custom_provider(
        &self,
        provider_id: &str,
        revision: &str,
    ) -> Result<Value, ClientError> {
        let pid = encode_segment(provider_id);
        self.request_value(
            Method::DELETE,
            &format!("/api/auth/custom/{pid}"),
            Some(&json!({ "revision": revision })),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn start_auth_flow(
        &self,
        provider_id: &str,
        channel: &str,
        base_url: Option<&str>,
    ) -> Result<Value, ClientError> {
        let pid = encode_segment(provider_id);
        let ch = encode_segment(channel);
        let body = match base_url.filter(|s| !s.trim().is_empty()) {
            Some(u) => json!({ "baseUrl": u }),
            None => json!({}),
        };
        self.request_value(
            Method::POST,
            &format!("/api/auth/{pid}/{ch}/start"),
            Some(&body),
            None,
            Some(Duration::from_secs(20)),
        )
        .await
    }

    pub async fn get_auth_flow_status(
        &self,
        provider_id: &str,
        channel: &str,
    ) -> Result<Value, ClientError> {
        let pid = encode_segment(provider_id);
        let ch = encode_segment(channel);
        self.request_value(
            Method::GET,
            &format!("/api/auth/{pid}/{ch}/status"),
            None,
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn cancel_auth_flow(
        &self,
        provider_id: &str,
        channel: &str,
        flow_id: Option<&str>,
    ) -> Result<Value, ClientError> {
        let pid = encode_segment(provider_id);
        let ch = encode_segment(channel);
        let body = match flow_id.filter(|s| !s.trim().is_empty()) {
            Some(fid) => json!({ "flowId": fid }),
            None => json!({}),
        };
        self.request_value(
            Method::POST,
            &format!("/api/auth/{pid}/{ch}/cancel"),
            Some(&body),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn respond_auth_flow(
        &self,
        provider_id: &str,
        channel: &str,
        flow_id: &str,
        prompt_id: &str,
        value: &str,
    ) -> Result<Value, ClientError> {
        let pid = encode_segment(provider_id);
        let ch = encode_segment(channel);
        self.request_value(
            Method::POST,
            &format!("/api/auth/{pid}/{ch}/respond"),
            Some(&json!({
                "flowId": flow_id,
                "promptId": prompt_id,
                "value": value,
            })),
            None,
            Some(Duration::from_secs(15)),
        )
        .await
    }

    pub async fn save_provider_api_key(
        &self,
        provider_id: &str,
        api_key: zeroize::Zeroizing<String>,
        base_url: Option<&str>,
    ) -> Result<Value, ClientError> {
        self.save_provider_api_key_with_cloudflare(provider_id, api_key, base_url, None, None)
            .await
    }

    pub async fn save_provider_api_key_with_cloudflare(
        &self,
        provider_id: &str,
        api_key: zeroize::Zeroizing<String>,
        base_url: Option<&str>,
        account_id: Option<&str>,
        gateway_id: Option<&str>,
    ) -> Result<Value, ClientError> {
        let pid = encode_segment(provider_id);
        #[derive(serde::Serialize)]
        struct ApiKeyBody<'a> {
            key: &'a str,
            #[serde(rename = "baseUrl", skip_serializing_if = "Option::is_none")]
            base_url: Option<&'a str>,
            #[serde(rename = "accountId", skip_serializing_if = "Option::is_none")]
            account_id: Option<&'a str>,
            #[serde(rename = "gatewayId", skip_serializing_if = "Option::is_none")]
            gateway_id: Option<&'a str>,
        }

        let body = secret_json_body(&ApiKeyBody {
            key: api_key.as_str(),
            base_url: base_url.filter(|s| !s.trim().is_empty()),
            account_id: account_id.map(str::trim).filter(|s| !s.is_empty()),
            gateway_id: gateway_id.map(str::trim).filter(|s| !s.is_empty()),
        })?;
        drop(api_key);
        self.request_json_body(
            Method::PUT,
            &format!("/api/auth/{pid}/api-key"),
            Some(body),
            None,
            Some(Duration::from_secs(15)),
        )
        .await
    }

    pub async fn patch_provider_endpoint(
        &self,
        provider_id: &str,
        base_url: Option<&str>,
    ) -> Result<Value, ClientError> {
        let pid = encode_segment(provider_id);
        let body = match base_url.map(str::trim).filter(|s| !s.is_empty()) {
            Some(u) => json!({ "baseUrl": u }),
            None => json!({ "baseUrl": Value::Null }),
        };
        self.request_value(
            Method::PATCH,
            &format!("/api/auth/{pid}/endpoint"),
            Some(&body),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn get_capture_settings(&self) -> Result<Value, ClientError> {
        self.request_value(
            Method::GET,
            "/api/settings/capture",
            None,
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn patch_capture_settings(&self, patch: &Value) -> Result<Value, ClientError> {
        self.request_value(
            Method::PATCH,
            "/api/settings/capture",
            Some(patch),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn get_voice_settings(&self) -> Result<Value, ClientError> {
        self.request_value(
            Method::GET,
            "/api/settings/voice",
            None,
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn patch_voice_settings(&self, patch: &Value) -> Result<Value, ClientError> {
        self.request_value(
            Method::PATCH,
            "/api/settings/voice",
            Some(patch),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn check_voice_package(&self) -> Result<Value, ClientError> {
        self.request_value(
            Method::POST,
            "/api/voice/package/check",
            Some(&json!({})),
            None,
            Some(Duration::from_secs(20)),
        )
        .await
    }

    pub async fn install_voice_package(&self) -> Result<Value, ClientError> {
        self.request_value(
            Method::POST,
            "/api/voice/package/install",
            Some(&json!({})),
            None,
            Some(Duration::from_secs(20)),
        )
        .await
    }

    pub async fn cancel_voice_package(&self) -> Result<Value, ClientError> {
        self.request_value(
            Method::POST,
            "/api/voice/package/cancel",
            Some(&json!({})),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn remove_voice_package(&self) -> Result<Value, ClientError> {
        self.request_value(
            Method::DELETE,
            "/api/voice/package",
            None,
            None,
            Some(Duration::from_secs(20)),
        )
        .await
    }

    pub async fn transcribe_voice_pcm16(
        &self,
        pcm16_le: &[u8],
        sample_rate: u32,
    ) -> Result<crate::state::VoiceTranscribeResultDto, ClientError> {
        self.post_voice_pcm_raw(
            "/api/voice/transcribe",
            pcm16_le.to_vec(),
            sample_rate,
            Duration::from_secs(60),
        )
        .await
    }

    pub async fn start_voice_stream(
        &self,
    ) -> Result<crate::state::VoiceStreamStartDto, ClientError> {
        self.request_json(
            Method::POST,
            "/api/voice/stream/start",
            None,
            None,
            Some(Duration::from_secs(35)),
        )
        .await
    }

    pub async fn push_voice_stream_chunk(
        &self,
        stream_id: &str,
        pcm16_le: Vec<u8>,
        sample_rate: u32,
    ) -> Result<crate::state::VoiceStreamChunkDto, ClientError> {
        let path = format!("/api/voice/stream/{}/chunk", encode_segment(stream_id));
        self.post_voice_pcm_raw(&path, pcm16_le, sample_rate, Duration::from_secs(12))
            .await
    }

    pub async fn finish_voice_stream(
        &self,
        stream_id: &str,
        tail_pcm16_le: Vec<u8>,
        sample_rate: u32,
    ) -> Result<crate::state::VoiceTranscribeResultDto, ClientError> {
        let path = format!("/api/voice/stream/{}/finish", encode_segment(stream_id));
        self.post_voice_pcm_raw(&path, tail_pcm16_le, sample_rate, Duration::from_secs(30))
            .await
    }

    pub async fn cancel_voice_stream(&self, stream_id: &str) -> Result<Value, ClientError> {
        let path = format!("/api/voice/stream/{}/cancel", encode_segment(stream_id));
        self.request_value(
            Method::POST,
            &path,
            None,
            None,
            Some(Duration::from_secs(3)),
        )
        .await
    }

    pub async fn polish_voice(
        &self,
        req: &crate::state::VoicePolishRequestDto,
    ) -> Result<crate::state::VoicePolishResponseDto, ClientError> {
        let body = serde_json::to_value(req).map_err(|e| ClientError::BadRequest {
            code: "invalid_request".to_owned(),
            message: format!("序列化语音整理请求失败：{e}"),
        })?;
        self.request_json(
            Method::POST,
            "/api/voice/polish",
            Some(&body),
            None,
            Some(Duration::from_millis(
                crate::voice_fsm::VOICE_POLISH_HARD_TIMEOUT_MS,
            )),
        )
        .await
    }

    pub async fn test_voice_polish_connection(
        &self,
        polish_model: Option<&crate::state::VoicePolishModelDto>,
    ) -> Result<crate::state::VoicePolishTestResponseDto, ClientError> {
        let body = match polish_model {
            Some(model) => json!({ "polishModel": model }),
            None => json!({}),
        };
        self.request_json(
            Method::POST,
            "/api/voice/polish/test",
            Some(&body),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn record_voice_polish_event(
        &self,
        kind: &str,
        reason: &str,
        op_id: Option<u64>,
        duration_ms: u64,
        raw_chars: usize,
    ) -> Result<Value, ClientError> {
        let body = json!({
            "kind": kind,
            "reason": reason,
            "opId": op_id,
            "durationMs": duration_ms,
            "rawChars": raw_chars,
        });
        self.request_value(
            Method::POST,
            "/api/voice/polish/event",
            Some(&body),
            None,
            Some(Duration::from_secs(2)),
        )
        .await
    }

    async fn post_voice_pcm_raw<T: DeserializeOwned>(
        &self,
        path_and_query: &str,
        pcm16_le: Vec<u8>,
        sample_rate: u32,
        timeout: Duration,
    ) -> Result<T, ClientError> {
        let started = std::time::Instant::now();
        let req_id = Self::next_http_request_id();
        let url = self.loopback_url(path_and_query)?;
        let req = self
            .client
            .post(url)
            .header("Host", &self.host_header)
            .header("X-CST-Client", "app")
            .header("X-CST-Request-Id", &req_id)
            .header("Authorization", self.auth_header_value())
            .header("Content-Type", "application/octet-stream")
            .header("X-CST-Sample-Rate", sample_rate.to_string())
            .timeout(timeout)
            .body(pcm16_le);
        let resp = req.send().await.map_err(|e| {
            let msg = format!("无法连接本机后台服务：{e}");
            self.emit_http_roundtrip(
                "POST",
                path_and_query,
                &req_id,
                None,
                started.elapsed().as_millis() as u64,
                Some(&msg),
            );
            ClientError::Disconnected(msg)
        })?;
        let status = resp.status().as_u16();
        let bytes = resp.bytes().await.map_err(|e| {
            let msg = format!("读取本机后台服务响应中断：{e}");
            self.emit_http_roundtrip(
                "POST",
                path_and_query,
                &req_id,
                Some(status),
                started.elapsed().as_millis() as u64,
                Some(&msg),
            );
            ClientError::Disconnected(msg)
        })?;
        let dur_ms = started.elapsed().as_millis() as u64;
        if !(200..300).contains(&status) {
            let parsed: Option<Value> = serde_json::from_slice(&bytes).ok();
            let err = ClientError::from_http_response(status, parsed.as_ref());
            self.emit_http_roundtrip(
                "POST",
                path_and_query,
                &req_id,
                Some(status),
                dur_ms,
                Some(&err.to_string()),
            );
            return Err(err);
        }
        let parsed = serde_json::from_slice::<T>(&bytes).map_err(|e| ClientError::Server {
            status,
            code: "invalid_response".into(),
            message: format!("解析语音识别响应失败：{e}"),
        })?;
        self.emit_http_roundtrip("POST", path_and_query, &req_id, Some(status), dur_ms, None);
        Ok(parsed)
    }

    pub async fn trigger_capture(
        &self,
        mode: &str,
        hide_window: bool,
        dark_mode: bool,
        origin_draft_key: Option<&str>,
    ) -> Result<Value, ClientError> {
        let mut body = json!({
            "mode": mode,
            "hideWindow": hide_window,
            "darkMode": dark_mode,
        });
        if let Some(obj) = body.as_object_mut() {
            if hide_window {
                obj.insert("hidePid".to_owned(), json!(std::process::id()));
            }
            if let Some(draft_key) = origin_draft_key
                && !draft_key.trim().is_empty()
            {
                obj.insert("originDraftKey".to_owned(), json!(draft_key));
            }
        }
        self.request_value(
            Method::POST,
            "/api/capture/trigger",
            Some(&body),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn fetch_capture_payload(&self, capture_id: &str) -> Result<Value, ClientError> {
        let cid = encode_segment(capture_id);
        let url = format!("/api/capture/{cid}?claimant={}", self.capture_claimant);
        let fetch =
            || self.request_value(Method::GET, &url, None, None, Some(Duration::from_secs(15)));
        match fetch().await {
            Err(e) if e.is_disconnected() => fetch().await,
            result => result,
        }
    }

    pub async fn ack_capture_payload(&self, capture_id: &str) -> Result<(), ClientError> {
        let cid = encode_segment(capture_id);
        let ack = format!("/api/capture/{cid}/ack?claimant={}", self.capture_claimant);
        let confirm =
            || self.request_value(Method::POST, &ack, None, None, Some(Duration::from_secs(5)));
        if let Err(err) = confirm().await {
            if !err.is_disconnected() {
                return Err(err);
            }
            confirm().await?;
        }
        Ok(())
    }

    pub async fn get_capture_payload(&self, capture_id: &str) -> Result<Value, ClientError> {
        let image = self.fetch_capture_payload(capture_id).await?;
        self.ack_capture_payload(capture_id).await?;
        Ok(image)
    }

    pub async fn lifecycle_exit(&self, timeout: Duration) -> Result<Value, ClientError> {
        self.request_value(
            Method::POST,
            "/api/lifecycle/exit",
            Some(&json!({ "confirm": "stop" })),
            None,
            Some(timeout),
        )
        .await
    }

    pub async fn delete_staged_capture(&self, capture_id: &str) -> Result<Value, ClientError> {
        let cid = encode_segment(capture_id);
        self.request_value(
            Method::DELETE,
            &format!("/api/capture/{cid}?claimant={}", self.capture_claimant),
            None,
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn submit_capture_payload(
        &self,
        request_id: &str,
        payload: &Value,
    ) -> Result<Value, ClientError> {
        self.request_value(
            Method::POST,
            "/api/capture/submit",
            Some(&json!({
                "requestId": request_id,
                "payload": payload,
            })),
            None,
            Some(Duration::from_secs(15)),
        )
        .await
    }

    /// Submits raw overlay image bytes directly without Base64 expansion so 4K/8K lossless captures
    /// transfer cleanly over loopback and are gated uniformly at the server boundary.
    pub async fn submit_capture_raw(
        &self,
        meta: &Value,
        raw_bytes: Vec<u8>,
    ) -> Result<Value, ClientError> {
        let path_and_query = "/api/capture/submit-raw";
        let started = std::time::Instant::now();
        let req_id = Self::next_http_request_id();
        let url = self.loopback_url(path_and_query)?;
        let meta_bytes = serde_json::to_vec(meta).map_err(|e| ClientError::Server {
            status: 400,
            code: "invalid_request".into(),
            message: format!("序列化截图元数据失败：{e}"),
        })?;
        let meta_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&meta_bytes);
        let req = self
            .client
            .post(url)
            .header("Host", &self.host_header)
            .header("X-CST-Client", "app")
            .header("X-CST-Request-Id", &req_id)
            .header("Authorization", self.auth_header_value())
            .header("Content-Type", "application/octet-stream")
            .header("X-CST-Capture-Meta", meta_b64)
            .timeout(Duration::from_secs(30))
            .body(raw_bytes);
        let resp = req.send().await.map_err(|e| {
            let msg = format!("无法连接本机后台服务：{e}");
            self.emit_http_roundtrip(
                "POST",
                path_and_query,
                &req_id,
                None,
                started.elapsed().as_millis() as u64,
                Some(&msg),
            );
            ClientError::Disconnected(msg)
        })?;
        let status = resp.status().as_u16();
        let bytes = resp.bytes().await.map_err(|e| {
            let msg = format!("读取本机后台服务响应中断：{e}");
            self.emit_http_roundtrip(
                "POST",
                path_and_query,
                &req_id,
                Some(status),
                started.elapsed().as_millis() as u64,
                Some(&msg),
            );
            ClientError::Disconnected(msg)
        })?;
        let dur_ms = started.elapsed().as_millis() as u64;
        let parsed: Option<Value> = if bytes.is_empty() {
            None
        } else {
            serde_json::from_slice(&bytes).ok()
        };
        if !(200..300).contains(&status) {
            let err = ClientError::from_http_response(status, parsed.as_ref());
            self.emit_http_roundtrip(
                "POST",
                path_and_query,
                &req_id,
                Some(status),
                dur_ms,
                Some(&err.to_string()),
            );
            return Err(err);
        }
        self.emit_http_roundtrip("POST", path_and_query, &req_id, Some(status), dur_ms, None);
        Ok(parsed.unwrap_or(Value::Null))
    }

    pub async fn open_saved_capture_directory(
        &self,
        capture_id: &str,
    ) -> Result<Value, ClientError> {
        let cid = encode_segment(capture_id);
        self.request_value(
            Method::POST,
            &format!("/api/capture/saved/{cid}/open-directory"),
            Some(&json!({})),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn complete_capture_overlay(
        &self,
        request_id: &str,
        status: &str,
        error: Option<&str>,
    ) -> Result<Value, ClientError> {
        let status = if status == "copied" && cst_os::overlay_control::cancelled_for(request_id) {
            "cancelled"
        } else {
            status
        };
        let mut body = json!({
            "requestId": request_id,
            "status": status,
        });
        if let Some(err) = error
            && let Some(obj) = body.as_object_mut()
        {
            obj.insert("error".to_owned(), json!(err));
        }
        self.request_value(
            Method::POST,
            "/api/capture/overlay-complete",
            Some(&body),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn logout_provider(&self, provider_id: &str) -> Result<Value, ClientError> {
        let pid = encode_segment(provider_id);
        self.request_value(
            Method::POST,
            &format!("/api/auth/{pid}/logout"),
            Some(&json!({})),
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn test_provider_connection(
        &self,
        provider_id: Option<&str>,
        api: Option<&str>,
        base_url: Option<&str>,
        key: Option<zeroize::Zeroizing<String>>,
        account_id: Option<&str>,
        gateway_id: Option<&str>,
    ) -> Result<ConnectionProbeResultDto, ClientError> {
        #[derive(serde::Serialize)]
        struct ProbeBody<'a> {
            #[serde(rename = "providerId", skip_serializing_if = "Option::is_none")]
            provider_id: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            api: Option<&'a str>,
            #[serde(rename = "baseUrl", skip_serializing_if = "Option::is_none")]
            base_url: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            key: Option<&'a str>,
            #[serde(rename = "accountId", skip_serializing_if = "Option::is_none")]
            account_id: Option<&'a str>,
            #[serde(rename = "gatewayId", skip_serializing_if = "Option::is_none")]
            gateway_id: Option<&'a str>,
        }

        let body = secret_json_body(&ProbeBody {
            provider_id: provider_id.map(str::trim).filter(|s| !s.is_empty()),
            api: api.map(str::trim).filter(|s| !s.is_empty()),
            base_url: base_url.map(str::trim).filter(|s| !s.is_empty()),
            key: key
                .as_ref()
                .map(|s| s.as_str().trim())
                .filter(|s| !s.is_empty()),
            account_id: account_id.map(str::trim).filter(|s| !s.is_empty()),
            gateway_id: gateway_id.map(str::trim).filter(|s| !s.is_empty()),
        })?;
        drop(key);
        let val = self
            .request_json_body(
                Method::POST,
                "/api/auth/test",
                Some(body),
                None,
                Some(Duration::from_secs(15)),
            )
            .await?;
        serde_json::from_value(val).map_err(|e| ClientError::Server {
            status: 200,
            code: "invalid_response".into(),
            message: format!("解析连接测试响应失败：{e}"),
        })
    }

    pub async fn get_auto_naming_settings(
        &self,
    ) -> Result<crate::state::AutoNamingSettingsDto, ClientError> {
        self.request_json(
            Method::GET,
            "/api/settings/auto-naming",
            None,
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn patch_auto_naming_settings(
        &self,
        model: Option<&crate::state::AutoNamingModelRefDto>,
    ) -> Result<crate::state::AutoNamingSettingsDto, ClientError> {
        let key = uuid::Uuid::new_v4().to_string();
        self.request_json(
            Method::PATCH,
            "/api/settings/auto-naming",
            Some(&json!({ "model": model })),
            Some(&key),
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn get_web_search_settings(&self) -> Result<WebSearchSettingsDto, ClientError> {
        self.request_json(
            Method::GET,
            "/api/settings/web-search",
            None,
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn patch_web_search_settings(
        &self,
        patch: &Value,
    ) -> Result<WebSearchSettingsDto, ClientError> {
        let body = secret_json_body(patch)?;
        let val = self
            .request_json_body(
                Method::PATCH,
                "/api/settings/web-search",
                Some(body),
                None,
                Some(Duration::from_secs(15)),
            )
            .await?;
        serde_json::from_value(val).map_err(|e| ClientError::Server {
            status: 200,
            code: "invalid_response".into(),
            message: format!("解析联网检索配置响应失败：{e}"),
        })
    }

    pub async fn get_codemode_settings(&self) -> Result<CodemodeSettingsDto, ClientError> {
        self.request_json(
            Method::GET,
            "/api/settings/codemode",
            None,
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    }

    pub async fn patch_codemode_settings(
        &self,
        enabled: bool,
    ) -> Result<CodemodeSettingsDto, ClientError> {
        self.request_json(
            Method::PATCH,
            "/api/settings/codemode",
            Some(&json!({ "enabled": enabled })),
            None,
            Some(Duration::from_secs(15)),
        )
        .await
    }

    pub async fn test_web_search_provider(
        &self,
        provider: &str,
        api_key: Option<zeroize::Zeroizing<String>>,
        base_url: Option<&str>,
        reuse_model_api_key: Option<bool>,
        clear_api_key: bool,
    ) -> Result<ConnectionProbeResultDto, ClientError> {
        #[derive(serde::Serialize)]
        struct WebSearchProbeBody<'a> {
            provider: &'a str,
            #[serde(rename = "apiKey", skip_serializing_if = "Option::is_none")]
            api_key: Option<&'a str>,
            #[serde(rename = "baseUrl", skip_serializing_if = "Option::is_none")]
            base_url: Option<&'a str>,
            #[serde(rename = "reuseModelApiKey", skip_serializing_if = "Option::is_none")]
            reuse_model_api_key: Option<bool>,
            #[serde(rename = "clearApiKey", skip_serializing_if = "std::ops::Not::not")]
            clear_api_key: bool,
        }

        let body = secret_json_body(&WebSearchProbeBody {
            provider,
            api_key: api_key
                .as_ref()
                .map(|s| s.as_str().trim())
                .filter(|s| !s.is_empty()),
            base_url: base_url.map(str::trim).filter(|s| !s.is_empty()),
            reuse_model_api_key,
            clear_api_key,
        })?;
        drop(api_key);
        let val = self
            .request_json_body(
                Method::POST,
                "/api/settings/web-search/test",
                Some(body),
                None,
                Some(Duration::from_secs(35)),
            )
            .await?;
        serde_json::from_value(val).map_err(|e| ClientError::Server {
            status: 200,
            code: "invalid_response".into(),
            message: format!("解析联网检索探测响应失败：{e}"),
        })
    }
}

fn secret_json_body(value: &impl serde::Serialize) -> Result<reqwest::Body, ClientError> {
    let mut buffer = zeroize::Zeroizing::new(Vec::new());
    serde_json::to_writer(&mut *buffer, value)
        .map_err(|_| ClientError::Disconnected("无法编码凭据请求。".into()))?;
    Ok(reqwest::Body::from(bytes::Bytes::from_owner(buffer)))
}

fn encode_segment(raw: &str) -> String {
    url::form_urlencoded::byte_serialize(raw.as_bytes()).collect()
}
