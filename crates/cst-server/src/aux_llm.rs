//! Shared single-turn silent LLM helpers for auxiliary server tasks (voice transcript polishing
//! and session auto-naming).
//!
//! Keeps `pi-*` zero-business-dependency (`ADR-001`) while centralizing:
//! - credential availability checks (`collect_unavailable_providers`) & model resolution
//! - sensitive data redaction (BitLocker recovery passwords, hard credentials, JWTs, CN secret labels)
//! - isolated one-shot `ModelRuntime::stream_simple` execution (`tools: None`, `CacheRetention::None`,
//!   `disable_continuation: Some(true)`, isolated `session_id`, thinking clamped to `Off`, wall-clock
//!   deadline + `CancellationToken`, and error classification).

use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::time::Instant;

use cst_kit::KitHost;
use pi_ai::{
    AssistantMessage, CacheRetention, Context, Message, Model, ModelThinkingLevel,
    SimpleStreamOptions, StopReason, StreamOptions, ThinkingLevel, UserMessage,
    clamp_thinking_level, normalize_context,
};
use pi_runtime::ModelRuntime;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuxLlmErrorKind {
    Auth,
    RateLimited,
    Timeout,
    Cancelled,
    ModelUnavailable,
    Provider,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuxLlmError {
    pub kind: AuxLlmErrorKind,
    pub raw_message: String,
}

impl AuxLlmError {
    pub fn new(kind: AuxLlmErrorKind, raw_message: impl Into<String>) -> Self {
        Self {
            kind,
            raw_message: raw_message.into(),
        }
    }

    pub fn auth(msg: impl Into<String>) -> Self {
        Self::new(AuxLlmErrorKind::Auth, msg)
    }

    pub fn rate_limited(msg: impl Into<String>) -> Self {
        Self::new(AuxLlmErrorKind::RateLimited, msg)
    }

    pub fn timeout() -> Self {
        Self::new(AuxLlmErrorKind::Timeout, "timeout")
    }

    pub fn cancelled() -> Self {
        Self::new(AuxLlmErrorKind::Cancelled, "cancelled")
    }

    pub fn model_unavailable(msg: impl Into<String>) -> Self {
        Self::new(AuxLlmErrorKind::ModelUnavailable, msg)
    }

    pub fn provider(msg: impl Into<String>) -> Self {
        Self::new(AuxLlmErrorKind::Provider, msg)
    }

    /// Standard Chinese user-facing error message conforming to `DESIGN.md` tone rules.
    pub fn user_facing_reason(&self) -> String {
        self.user_facing_reason_with_provider(None)
    }

    pub fn user_facing_reason_with_provider(&self, provider_label: Option<&str>) -> String {
        let svc = provider_label
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("（{s}）"))
            .unwrap_or_default();
        match self.kind {
            AuxLlmErrorKind::Auth => {
                format!(
                    "模型服务{svc}登录态或 API 密钥无效，请前往「设置 · 提供商」检查凭据后重试。"
                )
            }
            AuxLlmErrorKind::RateLimited => {
                format!("模型服务{svc}请求过于频繁，请稍后重试。")
            }
            AuxLlmErrorKind::Timeout => {
                format!("模型服务{svc}响应超时，请稍后重试。")
            }
            AuxLlmErrorKind::Cancelled => "已取消本次生成。".to_owned(),
            AuxLlmErrorKind::ModelUnavailable => {
                if self.raw_message.trim().is_empty() {
                    "当前所选模型不可用，请检查模型与凭据配置后重试。".to_owned()
                } else {
                    self.raw_message.clone()
                }
            }
            AuxLlmErrorKind::Provider => {
                format!("模型服务{svc}调用失败，请检查网络连接或模型配置后重试。")
            }
        }
    }
}

impl std::fmt::Display for AuxLlmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.raw_message.is_empty() {
            f.write_str(&self.user_facing_reason())
        } else {
            f.write_str(&self.raw_message)
        }
    }
}

impl std::error::Error for AuxLlmError {}

pub fn is_auth_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("cstoa_login_required")
        || lower.contains("401")
        || lower.contains("403")
        || lower.contains("unauthorized")
        || lower.contains("invalid api key")
        || lower.contains("invalid_api_key")
        || lower.contains("authentication failed")
        || lower.contains("authentication_failed")
        || msg.contains("登录状态已失效")
        || msg.contains("登录已失效")
        || msg.contains("凭据无效")
}

pub fn is_rate_limit_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("429")
        || lower.contains("rate limit")
        || lower.contains("rate_limit")
        || lower.contains("too many requests")
        || msg.contains("请求过于频繁")
}

/// Redacts bare JWTs and Chinese credential label-value pairs (e.g. `密码：abc123`).
pub fn redact_extra_credentials(input: &str) -> String {
    const CN_CRED_LABELS: &[&str] = &[
        "账号密码",
        "登录密码",
        "开机密码",
        "密码",
        "口令",
        "密钥",
        "秘钥",
        "令牌",
        "凭证",
    ];
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < input.len() {
        // 1. Bare JWT (`eyJ<header>.<payload>.<sig>`).
        if input[i..].starts_with("eyJ")
            && (i == 0 || {
                let prev = input[..i].chars().next_back().unwrap_or(' ');
                !(prev.is_ascii_alphanumeric() || prev == '_' || prev == '-')
            })
        {
            let rest = &input[i..];
            let token_len = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
                .unwrap_or(rest.len());
            let token = rest[..token_len].trim_end_matches('.');
            let parts: Vec<&str> = token.split('.').collect();
            if parts.len() == 3 && parts.iter().all(|p| !p.is_empty()) {
                out.push_str("[REDACTED]");
                i += token.len();
                continue;
            }
        }

        // 2. Chinese credential labels followed by `:` / `：` / `=` / `＝` and a secret value
        // (supports both unquoted single tokens and quoted multi-word values).
        let mut matched_cn = false;
        for &label in CN_CRED_LABELS {
            if let Some(after_label) = input[i..].strip_prefix(label) {
                let mut offset = label.len();
                let ws_before: usize = after_label
                    .chars()
                    .take_while(|&c| c == ' ' || c == '\t')
                    .map(char::len_utf8)
                    .sum();
                let after_ws = &after_label[ws_before..];
                let sep_len = match after_ws.chars().next() {
                    Some('：') => '：'.len_utf8(),
                    Some('＝') => '＝'.len_utf8(),
                    Some(':' | '=') => 1,
                    _ => 0,
                };
                if sep_len > 0 {
                    offset += ws_before + sep_len;
                    let after_sep = &input[i + offset..];
                    let ws_after: usize = after_sep
                        .chars()
                        .take_while(|&c| c == ' ' || c == '\t')
                        .map(char::len_utf8)
                        .sum();
                    let val_start = i + offset + ws_after;
                    let val_rest = &input[val_start..];
                    let quote_pair: Option<(usize, char)> = match val_rest.chars().next() {
                        Some('"') => Some((1, '"')),
                        Some('\'') => Some((1, '\'')),
                        Some('“') => Some(('“'.len_utf8(), '”')),
                        Some('‘') => Some(('‘'.len_utf8(), '’')),
                        Some('「') => Some(('「'.len_utf8(), '」')),
                        Some('『') => Some(('『'.len_utf8(), '』')),
                        _ => None,
                    };
                    if let Some((open_len, close_ch)) = quote_pair {
                        let inner_start = val_start + open_len;
                        let inner_rest = &input[inner_start..];
                        let mut escaped = false;
                        let inner_len = inner_rest
                            .char_indices()
                            .find_map(|(idx, ch)| {
                                if matches!(ch, '\r' | '\n') || (!escaped && ch == close_ch) {
                                    Some(idx)
                                } else {
                                    escaped = !escaped && ch == '\\';
                                    None
                                }
                            })
                            .unwrap_or(inner_rest.len());
                        if inner_len > 0 {
                            out.push_str(&input[i..inner_start]);
                            out.push_str("[REDACTED]");
                            i = inner_start + inner_len;
                            matched_cn = true;
                            break;
                        }
                    } else {
                        let val_len = val_rest
                            .find(|c: char| c.is_whitespace() || matches!(c, ',' | ';'))
                            .unwrap_or(val_rest.len());
                        if val_len > 0 {
                            out.push_str(&input[i..val_start]);
                            out.push_str("[REDACTED]");
                            i = val_start + val_len;
                            matched_cn = true;
                            break;
                        }
                    }
                }
            }
        }
        if matched_cn {
            continue;
        }

        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// Scrubs control characters (preserving `\n`), BitLocker recovery passwords, hard credentials,
/// bare JWTs, and Chinese credential label-value pairs before sending text to an auxiliary model.
pub fn redact_sensitive_text(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
        .collect();
    let masked = cst_collect::mask_bitlocker_recovery_passwords(&cleaned);
    let extra = redact_extra_credentials(&masked);
    cst_collect::redact_hard_credentials(&extra)
}

/// Collects providers that cannot currently authenticate (marked invalid or holding a locally
/// expired OAuth credential without a refresh token or fallback API key).
pub async fn collect_unavailable_providers(
    host: &KitHost,
    invalid_auth: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut blocked = invalid_auth.clone();
    let runtime = host.auth().runtime();
    let now = pi_ai::now_ms();
    if let Ok(creds) = pi_ai::CredentialStore::list(runtime.credentials()).await {
        for item in creds {
            if item.auth_type != pi_ai::AuthType::OAuth {
                continue;
            }
            if let Ok(Some(pi_ai::Credential::OAuth(oauth))) =
                pi_ai::CredentialStore::read(runtime.credentials(), &item.provider_id).await
                && oauth.refresh.trim().is_empty()
                && now >= oauth.expires
                && !runtime.credentials().has_runtime_api_key(&item.provider_id)
                && pi_ai::get_env_api_key(&item.provider_id, None).is_none()
            {
                blocked.insert(item.provider_id);
            }
        }
    }
    blocked
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuxModelTarget<'a> {
    FollowDefault {
        provider: &'a str,
        model_id: &'a str,
    },
    Explicit {
        provider: &'a str,
        model_id: &'a str,
    },
}

/// Resolves a configured `Model` and verifies its provider credentials are currently usable.
pub fn resolve_aux_model(
    runtime: &ModelRuntime,
    target: AuxModelTarget<'_>,
    unavailable: &BTreeSet<String>,
) -> Result<Model, AuxLlmError> {
    let (provider, model_id, is_explicit) = match target {
        AuxModelTarget::FollowDefault { provider, model_id } => (provider, model_id, false),
        AuxModelTarget::Explicit { provider, model_id } => (provider, model_id, true),
    };
    let Some(model) = runtime.get_model(provider, model_id) else {
        let msg = if is_explicit {
            "指定的自动命名模型已不可用，请前往「设置 · 常规」重新选择。"
        } else {
            "默认模型当前不可用，请前往「设置 · 模型偏好」重新选择。"
        };
        return Err(AuxLlmError::model_unavailable(msg));
    };
    if unavailable.contains(provider) || !runtime.has_configured_auth(provider) {
        return Err(AuxLlmError::auth(format!(
            "尚未配置 {provider} 的提供商凭据，请前往「设置 · 提供商」完成配置。"
        )));
    }
    Ok(model)
}

pub fn map_thinking_for_aux(model: &Model) -> Option<ThinkingLevel> {
    match clamp_thinking_level(model, ModelThinkingLevel::Off) {
        ModelThinkingLevel::Off => None,
        ModelThinkingLevel::Minimal => Some(ThinkingLevel::Minimal),
        ModelThinkingLevel::Low => Some(ThinkingLevel::Low),
        ModelThinkingLevel::Medium => Some(ThinkingLevel::Medium),
        ModelThinkingLevel::High => Some(ThinkingLevel::High),
        ModelThinkingLevel::XHigh => Some(ThinkingLevel::XHigh),
        ModelThinkingLevel::Max => Some(ThinkingLevel::Max),
    }
}

pub fn classify_assistant_result(msg: &AssistantMessage) -> Result<String, AuxLlmError> {
    if msg.stop_reason == StopReason::Stop {
        return Ok(msg.text());
    }
    if msg.stop_reason == StopReason::Aborted {
        return Err(AuxLlmError::cancelled());
    }
    if let Some(err_text) = msg.error_message.as_deref() {
        if is_auth_error(err_text) {
            return Err(AuxLlmError::auth(err_text));
        }
        if is_rate_limit_error(err_text) {
            return Err(AuxLlmError::rate_limited(err_text));
        }
        return Err(AuxLlmError::provider(err_text));
    }
    Err(AuxLlmError::provider(format!(
        "unexpected stop reason: {:?}",
        msg.stop_reason
    )))
}

pub struct AuxLlmRequest<'a> {
    pub kind: &'static str,
    pub system_prompt: &'a str,
    pub user_prompt: &'a str,
    pub temperature: f64,
    pub max_tokens: Option<u64>,
    pub deadline: Instant,
    pub cancel: CancellationToken,
}

/// Abstracts a single-turn silent LLM completion so server tests can mock responses hermetically.
pub trait AuxLlmExecutor: Send + Sync {
    fn complete<'a>(
        &'a self,
        model: &'a Model,
        req: AuxLlmRequest<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<String, AuxLlmError>> + Send + 'a>>;
}

pub struct RuntimeAuxLlmExecutor {
    host: KitHost,
}

impl RuntimeAuxLlmExecutor {
    pub fn new(host: KitHost) -> Self {
        Self { host }
    }
}

impl AuxLlmExecutor for RuntimeAuxLlmExecutor {
    fn complete<'a>(
        &'a self,
        model: &'a Model,
        req: AuxLlmRequest<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<String, AuxLlmError>> + Send + 'a>> {
        Box::pin(async move {
            let Some(remaining) = req.deadline.checked_duration_since(Instant::now()) else {
                return Err(AuxLlmError::timeout());
            };
            if remaining.is_zero() {
                return Err(AuxLlmError::timeout());
            }
            if req.cancel.is_cancelled() {
                return Err(AuxLlmError::cancelled());
            }

            // Defense-in-depth redaction on final assembled prompt before dispatching to any provider.
            let sanitized_user_prompt = redact_sensitive_text(req.user_prompt);
            let ctx = normalize_context(&Context {
                system_prompt: Some(req.system_prompt.to_owned()),
                messages: vec![Message::User(UserMessage::new(sanitized_user_prompt))],
                tools: None,
            });
            let options = SimpleStreamOptions {
                base: StreamOptions {
                    cancel_token: Some(req.cancel.clone()),
                    timeout_ms: Some(remaining.as_millis().max(1) as u64),
                    max_retries: Some(0),
                    temperature: Some(req.temperature),
                    max_tokens: req.max_tokens,
                    cache_retention: Some(CacheRetention::None),
                    session_id: Some(format!("aux-{}-{}", req.kind, uuid::Uuid::new_v4())),
                    disable_continuation: Some(true),
                    ..Default::default()
                },
                tool_choice: None,
                reasoning: map_thinking_for_aux(model),
                thinking_budgets: None,
            };

            let runtime = self.host.auth().runtime();
            let stream_fut = runtime.stream_simple(model.clone(), ctx, options);
            let stream = tokio::select! {
                biased;
                _ = req.cancel.cancelled() => return Err(AuxLlmError::cancelled()),
                _ = tokio::time::sleep_until(tokio::time::Instant::from_std(req.deadline)) => {
                    req.cancel.cancel();
                    return Err(AuxLlmError::timeout());
                }
                stream = stream_fut => stream,
            };

            let msg = tokio::select! {
                biased;
                _ = req.cancel.cancelled() => return Err(AuxLlmError::cancelled()),
                _ = tokio::time::sleep_until(tokio::time::Instant::from_std(req.deadline)) => {
                    req.cancel.cancel();
                    return Err(AuxLlmError::timeout());
                }
                msg = stream.result() => msg,
            };

            if req.cancel.is_cancelled() {
                return Err(AuxLlmError::cancelled());
            }
            classify_assistant_result(&msg)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_bitlocker_jwt_and_chinese_credentials() {
        let bitlocker = "恢复密钥 123456-123456-123456-123456-123456-123456-123456-123456 帮我看下";
        let masked = redact_sensitive_text(bitlocker);
        assert!(!masked.contains("123456-123456"));

        let jwt = "token eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjMifQ.signature_part 排查";
        let masked_jwt = redact_sensitive_text(jwt);
        assert!(masked_jwt.contains("[REDACTED]"));
        assert!(!masked_jwt.contains("eyJhbGciOiJIUzI1NiJ9"));

        let cn = "开机密码：MySecret123，请帮我修复登录";
        let masked_cn = redact_sensitive_text(cn);
        assert!(masked_cn.contains("开机密码：[REDACTED]"));
        assert!(!masked_cn.contains("MySecret123"));

        let cn_quoted = "登录密码：「my multi word secret」请帮我看下";
        let masked_cn_q = redact_sensitive_text(cn_quoted);
        assert!(masked_cn_q.contains("登录密码：「[REDACTED]」"));
        assert!(!masked_cn_q.contains("multi"));
        assert!(!masked_cn_q.contains("secret"));

        let fw_en = "appToken：live_tok_987654，API_KEY：「super secret val」";
        let masked_fw = redact_sensitive_text(fw_en);
        assert!(!masked_fw.contains("live_tok_987654"));
        assert!(!masked_fw.contains("super"));
        assert!(!masked_fw.contains("secret"));

        for sample in ["密码=abc，ExampleSecret123", "密码=，ExampleSecret123"] {
            let masked_sample = redact_sensitive_text(sample);
            assert!(
                !masked_sample.contains("ExampleSecret123"),
                "CN secret leaked from `{sample}` -> `{masked_sample}`"
            );
            assert!(masked_sample.contains("[REDACTED]"), "{masked_sample}");
        }
    }

    #[test]
    fn classifies_auth_and_rate_limit_errors() {
        assert!(is_auth_error("cstoa_login_required: 登录状态已失效"));
        assert!(is_auth_error("HTTP 401 Unauthorized"));
        assert!(is_rate_limit_error("HTTP 429 Too Many Requests"));
        assert!(!is_auth_error("connection reset by peer"));
    }
}
