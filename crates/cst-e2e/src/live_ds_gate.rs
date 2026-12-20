//! Triple explicit-consent gate, single-use receipt verification, and outbound enforcing proxy
//! for live DeepSeek (`L3`) tests.
//!
//! Real network model calls are blocked unless ALL preconditions hold:
//! 1. Test is explicitly opted-in via `--ignored` (`#[ignore = "live_ds_requires_user_consent"]`).
//! 2. `CST_E2E_LIVE_DS_CONSENT=YES` is set by `scripts/dev/run-e2e-live-ds.ps1` after interactive `YES`.
//! 3. `CST_E2E_LIVE_DS_CONSENT_FILE` points to an unexpired, matching JSON receipt issued for
//!    `CST_E2E_LIVE_DS_SESSION_TOKEN`, which is atomically deleted upon consumption (single-use).
//! 4. All outbound HTTP traffic passes through [`LiveDsEnforcingProxy`], which injects the real
//!    `DEEPSEEK_API_KEY` in RAM only (zero plaintext key written to disk), enforces the hard
//!    8-request cap and 90-second deadline across probes/retries/tool loops, and clamps
//!    `max_tokens` to `<= 512`.

use std::convert::Infallible;
use std::fmt;
use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use http::{HeaderName, HeaderValue, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

pub const LIVE_DS_PROVIDER: &str = "deepseek";
pub const LIVE_DS_MODEL: &str = "deepseek-flash";
pub const LIVE_DS_OFFICIAL_BASE_URL: &str = "https://api.deepseek.com";
pub const LIVE_DS_MAX_REQUESTS: usize = 8;
pub const LIVE_DS_MAX_TOKENS: u64 = 512;
pub const LIVE_DS_SUITE_TIMEOUT: Duration = Duration::from_secs(90);

pub const ENV_CONSENT: &str = "CST_E2E_LIVE_DS_CONSENT";
pub const ENV_SESSION_TOKEN: &str = "CST_E2E_LIVE_DS_SESSION_TOKEN";
pub const ENV_CONSENT_FILE: &str = "CST_E2E_LIVE_DS_CONSENT_FILE";
pub const ENV_API_KEY: &str = "DEEPSEEK_API_KEY";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveDsConsentReceipt {
    pub token: String,
    pub issued_at_unix: u64,
    pub expires_at_unix: u64,
}

/// Verified per-run live DeepSeek authorization. Redacts secrets in `Debug`.
#[derive(Clone)]
pub struct LiveDsConsent {
    api_key: String,
    session_token: String,
}

impl LiveDsConsent {
    pub fn api_key(&self) -> &str {
        &self.api_key
    }

    pub fn session_token(&self) -> &str {
        &self.session_token
    }
}

impl fmt::Debug for LiveDsConsent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveDsConsent")
            .field("api_key", &"<redacted>")
            .field("session_token", &"<redacted>")
            .finish()
    }
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Validates and atomically consumes a single-use consent receipt.
pub fn consume_consent_receipt(
    consent_flag: &str,
    session_token: &str,
    receipt_path: &PathBuf,
    api_key: &str,
    now_unix: u64,
) -> Result<LiveDsConsent, String> {
    if consent_flag != "YES" {
        return Err(format!(
            "已拦截真实 DeepSeek 调用：缺少用户当次显式授权（{ENV_CONSENT} 必须为 YES，请通过 scripts/dev/run-e2e-live-ds.ps1 启动）。"
        ));
    }

    let token = session_token.trim();
    if token.len() < 8 {
        return Err(format!(
            "已拦截真实 DeepSeek 调用：缺少当次运行授权令牌（{ENV_SESSION_TOKEN}）。"
        ));
    }

    let raw = fs::read_to_string(receipt_path).map_err(|e| {
        format!(
            "已拦截真实 DeepSeek 调用：无法读取当次授权凭据文件 {}（可能已被消费或未由脚本签发）：{e}",
            receipt_path.display()
        )
    })?;
    // Delete immediately before parsing so a single receipt can never be replayed.
    fs::remove_file(receipt_path).map_err(|e| {
        format!(
            "已拦截真实 DeepSeek 调用：无法消费一次性授权凭据文件 {}：{e}",
            receipt_path.display()
        )
    })?;

    let receipt: LiveDsConsentReceipt = serde_json::from_str(&raw)
        .map_err(|e| format!("已拦截真实 DeepSeek 调用：授权凭据 JSON 格式无效：{e}"))?;
    if receipt.token != token {
        return Err("已拦截真实 DeepSeek 调用：授权凭据令牌与环境变量不匹配。".to_owned());
    }
    if receipt.expires_at_unix <= now_unix
        || receipt.expires_at_unix <= receipt.issued_at_unix
        || receipt.issued_at_unix > now_unix.saturating_add(60)
    {
        return Err("已拦截真实 DeepSeek 调用：一次性授权凭据已过期或时间无效。".to_owned());
    }

    let key = api_key.trim();
    if key.is_empty() {
        return Err(format!(
            "已拦截真实 DeepSeek 调用：环境变量 {ENV_API_KEY} 未设置。"
        ));
    }

    Ok(LiveDsConsent {
        api_key: key.to_owned(),
        session_token: token.to_owned(),
    })
}

/// Validates all runtime consent preconditions from process environment and consumes the receipt.
pub fn require_live_ds_consent() -> Result<LiveDsConsent, String> {
    let consent = std::env::var(ENV_CONSENT).unwrap_or_default();
    let session_token = std::env::var(ENV_SESSION_TOKEN).unwrap_or_default();
    let receipt_raw = std::env::var(ENV_CONSENT_FILE).unwrap_or_default();
    if receipt_raw.trim().is_empty() {
        return Err(format!(
            "已拦截真实 DeepSeek 调用：缺少一次性授权凭据路径（{ENV_CONSENT_FILE}），请通过 scripts/dev/run-e2e-live-ds.ps1 启动。"
        ));
    }
    let api_key = std::env::var(ENV_API_KEY).unwrap_or_default();
    consume_consent_receipt(
        &consent,
        &session_token,
        &PathBuf::from(receipt_raw.trim()),
        &api_key,
        unix_now_secs(),
    )
}

/// Enforces hard outbound request-count and wall-clock deadline caps across a live DeepSeek run.
pub struct LiveDsBudgetGuard {
    requests_used: AtomicUsize,
    max_requests: usize,
    deadline: Instant,
    max_duration: Duration,
}

impl Default for LiveDsBudgetGuard {
    fn default() -> Self {
        Self::new(LIVE_DS_MAX_REQUESTS, LIVE_DS_SUITE_TIMEOUT)
    }
}

impl LiveDsBudgetGuard {
    pub fn new(max_requests: usize, max_duration: Duration) -> Self {
        let now = Instant::now();
        let deadline = now
            .checked_add(max_duration)
            .unwrap_or_else(|| now + LIVE_DS_SUITE_TIMEOUT);
        Self {
            requests_used: AtomicUsize::new(0),
            max_requests,
            deadline,
            max_duration,
        }
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    pub fn try_consume_request(&self) -> Result<usize, String> {
        if Instant::now() >= self.deadline {
            return Err(format!(
                "真实 DeepSeek 熔断触发：超过单轮最大时长 {:?}。",
                self.max_duration
            ));
        }
        let mut cur = self.requests_used.load(Ordering::SeqCst);
        loop {
            if cur >= self.max_requests {
                return Err(format!(
                    "真实 DeepSeek 熔断触发：出站请求次数 {} 超过硬上限 {}。",
                    cur.saturating_add(1),
                    self.max_requests
                ));
            }
            match self.requests_used.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return Ok(cur + 1),
                Err(observed) => cur = observed,
            }
        }
    }

    pub fn requests_used(&self) -> usize {
        self.requests_used.load(Ordering::SeqCst)
    }
}

/// Local loopback enforcing proxy for L3 live DeepSeek runs.
///
/// Guarantees:
/// - Real API key stays in RAM only (injected into outbound `Authorization` header, never written to disk).
/// - Upstream target is strictly pinned (official `https://api.deepseek.com` in live runs).
/// - Every real outbound HTTP request (probe, retries, completions, tool follow-ups) consumes
///   [`LiveDsBudgetGuard`] and fails closed with `429` once exhausted or past the 90s deadline.
/// - `max_tokens` / `max_completion_tokens` in JSON request bodies are clamped to `<= LIVE_DS_MAX_TOKENS`.
pub struct LiveDsEnforcingProxy {
    addr: SocketAddr,
    budget: Arc<LiveDsBudgetGuard>,
    cancel: CancellationToken,
    task: Option<JoinHandle<()>>,
}

struct ProxyState {
    upstream_base: String,
    api_key: String,
    budget: Arc<LiveDsBudgetGuard>,
    client: reqwest::Client,
}

impl LiveDsEnforcingProxy {
    pub async fn start_official(
        consent: &LiveDsConsent,
        budget: Arc<LiveDsBudgetGuard>,
    ) -> Result<Self, String> {
        Self::start_for_upstream(LIVE_DS_OFFICIAL_BASE_URL, consent.api_key(), budget, false).await
    }

    pub async fn start_for_upstream(
        upstream_base: &str,
        api_key: &str,
        budget: Arc<LiveDsBudgetGuard>,
        bypass_proxy: bool,
    ) -> Result<Self, String> {
        // The request budget covers each outbound attempt; never follow an upstream redirect.
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never());
        if bypass_proxy {
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|e| format!("无法初始化 L3 代理 HTTP 客户端: {e}"))?;

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("无法绑定 L3 代理监听端口: {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("无法获取 L3 代理监听地址: {e}"))?;

        let state = Arc::new(ProxyState {
            upstream_base: upstream_base.trim_end_matches('/').to_owned(),
            api_key: api_key.to_owned(),
            budget: Arc::clone(&budget),
            client,
        });
        let cancel = CancellationToken::new();
        let loop_cancel = cancel.clone();

        let task = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    biased;
                    _ = loop_cancel.cancelled() => break,
                    _ = connections.join_next(), if !connections.is_empty() => {},
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { continue };
                        let io = TokioIo::new(stream);
                        let st = Arc::clone(&state);
                        connections.spawn(async move {
                            let svc = service_fn(move |req| {
                                let st = Arc::clone(&st);
                                async move { Ok::<_, Infallible>(forward_enforced(req, st).await) }
                            });
                            let _ = http1::Builder::new().serve_connection(io, svc).await;
                        });
                    }
                }
            }
            connections.shutdown().await;
        });

        Ok(Self {
            addr,
            budget,
            cancel,
            task: Some(task),
        })
    }

    pub fn base_url(&self) -> String {
        format!("http://{}/v1", self.addr)
    }

    pub fn requests_used(&self) -> usize {
        self.budget.requests_used()
    }

    pub async fn shutdown(mut self) {
        self.cancel.cancel();
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for LiveDsEnforcingProxy {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn is_safe_origin_path(path_and_query: &str) -> bool {
    path_and_query.starts_with('/') && !path_and_query.starts_with("//")
}

fn clamp_max_tokens(raw_body: &[u8]) -> Option<Vec<u8>> {
    let mut val = serde_json::from_slice::<Value>(raw_body).ok()?;
    let obj = val.as_object_mut()?;
    for key in ["max_tokens", "max_completion_tokens"] {
        if let Some(limit) = obj.get_mut(key) {
            *limit = json!(limit.as_u64()?.min(LIVE_DS_MAX_TOKENS));
        }
    }
    if !obj.contains_key("max_tokens") && !obj.contains_key("max_completion_tokens") {
        obj.insert("max_tokens".to_owned(), json!(LIVE_DS_MAX_TOKENS));
    }
    serde_json::to_vec(&val).ok()
}

fn json_error_response(status: StatusCode, code: &str, message: &str) -> Response<Full<Bytes>> {
    let body = serde_json::to_vec(&json!({
        "error": { "code": code, "message": message }
    }))
    .unwrap_or_default();
    Response::builder()
        .status(status)
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body)))
        .expect("build error response")
}

async fn forward_enforced(req: Request<Incoming>, state: Arc<ProxyState>) -> Response<Full<Bytes>> {
    if let Err(msg) = state.budget.try_consume_request() {
        return json_error_response(
            StatusCode::TOO_MANY_REQUESTS,
            "live_ds_budget_exceeded",
            &msg,
        );
    }

    let method = req.method().clone();
    let path_and_query = req
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str().to_owned())
        .unwrap_or_else(|| "/".to_owned());
    if !is_safe_origin_path(&path_and_query) {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "invalid_path",
            "代理仅允许转发以单个斜杠开头的相对路径",
        );
    }
    let content_type = req
        .headers()
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let accept = req
        .headers()
        .get(http::header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    let body_bytes =
        match tokio::time::timeout_at(state.budget.deadline(), req.into_body().collect()).await {
            Err(_) => {
                return json_error_response(
                    StatusCode::GATEWAY_TIMEOUT,
                    "live_ds_timeout",
                    "读取请求体超时",
                );
            }
            Ok(Ok(collected)) => collected.to_bytes(),
            Ok(Err(e)) => {
                return json_error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_body",
                    &format!("读取请求体失败: {e}"),
                );
            }
        };
    let outbound_body = if method == http::Method::POST
        && path_and_query.to_ascii_lowercase().contains("completions")
    {
        let Some(body) = clamp_max_tokens(&body_bytes) else {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                "invalid_body",
                "请求体或输出上限无效",
            );
        };
        body
    } else {
        body_bytes.to_vec()
    };

    if state.budget.remaining().is_zero() {
        return json_error_response(
            StatusCode::GATEWAY_TIMEOUT,
            "live_ds_timeout",
            "请求已超过截止时间",
        );
    }
    let target_url = format!("{}{}", state.upstream_base, path_and_query);
    let mut outbound = state
        .client
        .request(method, &target_url)
        .bearer_auth(&state.api_key)
        .body(outbound_body);
    if let Some(ct) = content_type {
        outbound = outbound.header(reqwest::header::CONTENT_TYPE, ct);
    }
    if let Some(acc) = accept {
        outbound = outbound.header(reqwest::header::ACCEPT, acc);
    }

    let resp = match tokio::time::timeout_at(state.budget.deadline(), outbound.send()).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            return json_error_response(
                StatusCode::BAD_GATEWAY,
                "upstream_failed",
                &format!("上游请求失败: {e}"),
            );
        }
        Err(_) => {
            return json_error_response(
                StatusCode::GATEWAY_TIMEOUT,
                "live_ds_timeout",
                "真实 DeepSeek 熔断触发：超过单轮 90 秒截止时间。",
            );
        }
    };

    let status = resp.status();
    let resp_ct = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    let resp_bytes = match tokio::time::timeout_at(state.budget.deadline(), resp.bytes()).await {
        Ok(Ok(b)) => b,
        Ok(Err(e)) => {
            return json_error_response(
                StatusCode::BAD_GATEWAY,
                "upstream_stream_failed",
                &format!("读取上游响应失败: {e}"),
            );
        }
        Err(_) => {
            return json_error_response(
                StatusCode::GATEWAY_TIMEOUT,
                "live_ds_timeout",
                "真实 DeepSeek 熔断触发：响应读取超过单轮 90 秒截止时间。",
            );
        }
    };

    let mut builder = Response::builder().status(status);
    if let Some(ct) = resp_ct
        && let Ok(val) = HeaderValue::from_str(&ct)
    {
        builder = builder.header(HeaderName::from_static("content-type"), val);
    }
    builder
        .body(Full::new(resp_bytes))
        .unwrap_or_else(|_| json_error_response(StatusCode::INTERNAL_SERVER_ERROR, "build", "err"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_llm::{MockLlmServer, MockTurn};
    use uuid::Uuid;

    #[test]
    fn budget_guard_trips_immediately_when_request_cap_exceeded() {
        let guard = LiveDsBudgetGuard::new(2, Duration::from_secs(30));
        assert_eq!(guard.try_consume_request().unwrap(), 1);
        assert_eq!(guard.try_consume_request().unwrap(), 2);
        assert!(guard.try_consume_request().is_err());
        assert_eq!(guard.requests_used(), 2);
    }

    #[test]
    fn consent_receipt_is_single_use_enforces_expiry_and_redacts_debug() {
        let now = unix_now_secs();
        let path = std::env::temp_dir().join(format!("cst-e2e-receipt-{}.json", Uuid::new_v4()));
        let receipt = LiveDsConsentReceipt {
            token: "live-ds-test-token-12345".into(),
            issued_at_unix: now,
            expires_at_unix: now + 60,
        };
        fs::write(&path, serde_json::to_vec(&receipt).unwrap()).unwrap();

        let consent = consume_consent_receipt(
            "YES",
            &receipt.token,
            &path,
            "sk-fake-secret-do-not-print",
            now,
        )
        .expect("first consumption succeeds");
        assert!(
            !path.exists(),
            "receipt file must be deleted after single use"
        );

        let debug_str = format!("{consent:?}");
        assert!(!debug_str.contains("sk-fake-secret-do-not-print"));
        assert!(!debug_str.contains("live-ds-test-token-12345"));

        // Replay must fail immediately.
        assert!(
            consume_consent_receipt("YES", &receipt.token, &path, "sk-fake", now).is_err(),
            "replayed receipt must be rejected"
        );

        fs::write(&path, serde_json::to_vec(&receipt).unwrap()).unwrap();
        assert!(
            consume_consent_receipt(
                "YES",
                &receipt.token,
                &path,
                "sk-fake",
                receipt.expires_at_unix
            )
            .is_err()
        );

        // Expired receipt must fail.
        let expired_path =
            std::env::temp_dir().join(format!("cst-e2e-expired-{}.json", Uuid::new_v4()));
        let expired = LiveDsConsentReceipt {
            token: "live-ds-expired-token-123".into(),
            issued_at_unix: now.saturating_sub(120),
            expires_at_unix: now.saturating_sub(10),
        };
        fs::write(&expired_path, serde_json::to_vec(&expired).unwrap()).unwrap();
        assert!(
            consume_consent_receipt("YES", &expired.token, &expired_path, "sk-fake", now).is_err()
        );
        assert!(!expired_path.exists());
    }

    #[test]
    fn completion_budget_rejects_unbounded_payloads() {
        for malformed in [
            "{",
            "[]",
            r#"{"max_tokens":null}"#,
            r#"{"max_completion_tokens":-1}"#,
        ] {
            assert!(clamp_max_tokens(malformed.as_bytes()).is_none());
        }
        let capped = clamp_max_tokens(br#"{"max_tokens":16,"max_completion_tokens":999}"#).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&capped).unwrap(),
            json!({"max_tokens":16,"max_completion_tokens":512})
        );
        assert!(is_safe_origin_path("/v1/chat/completions"));
        assert!(!is_safe_origin_path("//evil.example/v1/chat/completions"));
        assert!(!is_safe_origin_path("@evil.example/v1/chat/completions"));
    }

    #[tokio::test]
    async fn proxy_checks_injected_key_before_redaction_and_does_not_follow_redirects() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let upstream = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let svc = service_fn(|req: Request<Incoming>| async move {
                let mut response = Response::new(Full::new(Bytes::new()));
                *response.status_mut() = if req
                    .headers()
                    .get("authorization")
                    .is_some_and(|v| v == "Bearer test-injected")
                {
                    StatusCode::TEMPORARY_REDIRECT
                } else {
                    StatusCode::UNAUTHORIZED
                };
                response.headers_mut().insert(
                    http::header::LOCATION,
                    HeaderValue::from_static("/redirect"),
                );
                Ok::<_, Infallible>(response)
            });
            http1::Builder::new()
                .serve_connection(TokioIo::new(stream), svc)
                .await
                .unwrap();
        });
        let proxy = LiveDsEnforcingProxy::start_for_upstream(
            &origin,
            "test-injected",
            Arc::new(LiveDsBudgetGuard::default()),
            true,
        )
        .await
        .unwrap();
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let response = client
            .get(format!("{}/models", proxy.base_url()))
            .bearer_auth("test-placeholder")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::TEMPORARY_REDIRECT);
        proxy.shutdown().await;
        tokio::time::timeout(Duration::from_secs(3), upstream)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn enforcing_proxy_clamps_max_tokens_and_blocks_over_cap() {
        let mock = MockLlmServer::start().await.expect("start mock upstream");
        mock.enqueue(MockTurn::text("first ok"));
        mock.enqueue(MockTurn::text("second ok"));

        let budget = Arc::new(LiveDsBudgetGuard::new(2, Duration::from_secs(30)));
        let upstream_origin = mock.base_url().trim_end_matches("/v1").to_owned();
        let proxy = LiveDsEnforcingProxy::start_for_upstream(
            &upstream_origin,
            "sk-ram-only-injected-key",
            Arc::clone(&budget),
            true,
        )
        .await
        .expect("start enforcing proxy");

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for _ in 0..2 {
            let resp = client
                .post(format!("{}/chat/completions", proxy.base_url()))
                .bearer_auth("cst-e2e-live-proxy-ram-only")
                .json(&json!({
                    "model": LIVE_DS_MODEL,
                    "max_tokens": 4096,
                    "messages": [{"role": "user", "content": "hi"}]
                }))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), reqwest::StatusCode::OK);
        }

        // 3rd request MUST be blocked by the hard breaker before reaching upstream.
        let blocked = client
            .post(format!("{}/chat/completions", proxy.base_url()))
            .bearer_auth("cst-e2e-live-proxy-ram-only")
            .json(&json!({
                "model": LIVE_DS_MODEL,
                "messages": [{"role": "user", "content": "over budget"}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(blocked.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            mock.request_count(),
            2,
            "over-cap request must never reach upstream"
        );

        let recorded = mock.recorded_requests();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0].body["max_tokens"], json!(LIVE_DS_MAX_TOKENS));
        assert!(
            recorded[0]
                .headers
                .get("authorization")
                .is_some_and(|v| v == "[REDACTED]")
        );

        proxy.shutdown().await;
        mock.shutdown().await;
    }
}
