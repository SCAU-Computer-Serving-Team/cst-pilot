//! Triple explicit-consent gate and hard cost circuit breaker for live DeepSeek (`L3`) tests.
//!
//! Even when `DEEPSEEK_API_KEY` is present in the environment, real network model calls are blocked
//! unless ALL three conditions are met:
//! 1. Test is explicitly opted-in via `--ignored` (all L3 tests carry `#[ignore]`).
//! 2. `CST_E2E_LIVE_DS_CONSENT=YES` is set for this invocation.
//! 3. `CST_E2E_LIVE_DS_SESSION_TOKEN` is issued for this run by `scripts/dev/run-e2e-live-ds.ps1`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

pub const LIVE_DS_PROVIDER: &str = "deepseek";
pub const LIVE_DS_MODEL: &str = "deepseek-flash";
pub const LIVE_DS_MAX_REQUESTS: usize = 8;
pub const LIVE_DS_MAX_TOKENS: u32 = 512;
pub const LIVE_DS_SUITE_TIMEOUT: Duration = Duration::from_secs(90);

pub const ENV_CONSENT: &str = "CST_E2E_LIVE_DS_CONSENT";
pub const ENV_SESSION_TOKEN: &str = "CST_E2E_LIVE_DS_SESSION_TOKEN";
pub const ENV_API_KEY: &str = "DEEPSEEK_API_KEY";

#[derive(Debug, Clone)]
pub struct LiveDsConsent {
    pub api_key: String,
    pub session_token: String,
}

/// Validates all three runtime consent preconditions before any real DeepSeek request is permitted.
pub fn require_live_ds_consent() -> Result<LiveDsConsent, String> {
    let consent = std::env::var(ENV_CONSENT).unwrap_or_default();
    if consent != "YES" {
        return Err(format!(
            "已拦截真实 DeepSeek 调用：缺少用户当次显式授权（{ENV_CONSENT} 必须为 YES，请通过 scripts/dev/run-e2e-live-ds.ps1 启动）。"
        ));
    }

    let session_token = std::env::var(ENV_SESSION_TOKEN).unwrap_or_default();
    if session_token.trim().len() < 8 {
        return Err(format!(
            "已拦截真实 DeepSeek 调用：缺少当次运行授权令牌（{ENV_SESSION_TOKEN}）。"
        ));
    }

    let api_key = std::env::var(ENV_API_KEY).unwrap_or_default();
    if api_key.trim().is_empty() {
        return Err(format!(
            "已拦截真实 DeepSeek 调用：环境变量 {ENV_API_KEY} 未设置。"
        ));
    }

    Ok(LiveDsConsent {
        api_key: api_key.trim().to_owned(),
        session_token: session_token.trim().to_owned(),
    })
}

/// Enforces hard request-count and wall-clock caps across a live DeepSeek validation run.
pub struct LiveDsBudgetGuard {
    requests_used: AtomicUsize,
    max_requests: usize,
    started_at: Instant,
    max_duration: Duration,
}

impl Default for LiveDsBudgetGuard {
    fn default() -> Self {
        Self::new(LIVE_DS_MAX_REQUESTS, LIVE_DS_SUITE_TIMEOUT)
    }
}

impl LiveDsBudgetGuard {
    pub fn new(max_requests: usize, max_duration: Duration) -> Self {
        Self {
            requests_used: AtomicUsize::new(0),
            max_requests,
            started_at: Instant::now(),
            max_duration,
        }
    }

    pub fn try_consume_request(&self) -> Result<usize, String> {
        if self.started_at.elapsed() > self.max_duration {
            return Err(format!(
                "真实 DeepSeek 熔断触发：超过单轮最大时长 {:?}。",
                self.max_duration
            ));
        }
        let next = self.requests_used.fetch_add(1, Ordering::SeqCst) + 1;
        if next > self.max_requests {
            return Err(format!(
                "真实 DeepSeek 熔断触发：请求次数 {next} 超过硬上限 {}。",
                self.max_requests
            ));
        }
        Ok(next)
    }

    pub fn requests_used(&self) -> usize {
        self.requests_used.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_guard_trips_immediately_when_request_cap_exceeded() {
        let guard = LiveDsBudgetGuard::new(2, Duration::from_secs(30));
        assert_eq!(guard.try_consume_request().unwrap(), 1);
        assert_eq!(guard.try_consume_request().unwrap(), 2);
        assert!(guard.try_consume_request().is_err());
    }
}
