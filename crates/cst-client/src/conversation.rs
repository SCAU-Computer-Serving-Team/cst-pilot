//! Shared conversation presentation rules.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoRetryState {
    pub attempt: u32,
    pub max_attempts: u32,
    pub delay_ms: u64,
    pub error_message: String,
    pub provider: Option<String>,
    pub scheduled_at_ms: u64,
    pub in_flight: bool,
}

impl AutoRetryState {
    /// Whole-second countdown remaining before the scheduled retry starts (`None` once in flight or due).
    pub fn remaining_delay_secs(&self, now_ms: u64) -> Option<u64> {
        if self.in_flight {
            return None;
        }
        let target = self.scheduled_at_ms.saturating_add(self.delay_ms);
        (target > now_ms).then(|| (target - now_ms).div_ceil(1000).max(1))
    }

    pub fn attempt_tag(&self) -> String {
        if self.max_attempts > 0 {
            format!("第 {}/{} 次", self.attempt, self.max_attempts)
        } else {
            format!("第 {} 次", self.attempt)
        }
    }

    pub fn progress_badge(&self) -> String {
        if self.max_attempts > 0 {
            format!("自动重试 {}/{}", self.attempt, self.max_attempts)
        } else {
            format!("自动重试第 {} 次", self.attempt)
        }
    }
}

#[derive(Debug, Clone)]
pub struct AssistantErrorPresentation {
    pub headline: String,
    pub raw_detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AssistantFaultKind {
    Auth,
    RateLimit,
    Service,
}

fn classify_assistant_fault(raw_err: &str) -> AssistantFaultKind {
    let lower = raw_err.to_ascii_lowercase();
    let mut code_fields = lower.split(|c: char| !c.is_ascii_alphanumeric());
    if code_fields
        .clone()
        .any(|word| matches!(word, "401" | "403"))
        || lower.contains("unauthorized")
        || lower.contains("invalid api key")
        || raw_err.contains("凭据")
        || raw_err.contains("密钥")
    {
        AssistantFaultKind::Auth
    } else if code_fields.any(|word| word == "429")
        || lower.contains("rate limit")
        || lower.contains("resource exhausted")
        || lower.contains("resource_exhausted")
        || lower.contains("resourceexhausted")
        || raw_err.contains("频繁")
    {
        AssistantFaultKind::RateLimit
    } else {
        AssistantFaultKind::Service
    }
}

pub fn format_assistant_error(provider: Option<&str>, raw_err: &str) -> AssistantErrorPresentation {
    let prov = provider.filter(|s| !s.is_empty()).unwrap_or("提供商");
    let headline = match classify_assistant_fault(raw_err) {
        AssistantFaultKind::Auth => {
            format!("{prov} 凭据无效或已过期，请在「设置 · 提供商」更新后重试。")
        }
        AssistantFaultKind::RateLimit => {
            format!("{prov} 请求过于频繁，请稍后重试或切换其他模型。")
        }
        AssistantFaultKind::Service => {
            format!("{prov} 服务响应异常，请检查网络后重新发送。")
        }
    };
    let detail = (!raw_err.trim().is_empty()).then(|| raw_err.trim().to_owned());
    AssistantErrorPresentation {
        headline,
        raw_detail: detail,
    }
}

pub fn format_assistant_error_with_retry(
    provider: Option<&str>,
    raw_err: &str,
    retry: Option<&AutoRetryState>,
    now_ms: u64,
) -> AssistantErrorPresentation {
    let Some(retry) = retry else {
        return format_assistant_error(provider, raw_err);
    };
    let prov = provider
        .filter(|s| !s.is_empty())
        .or(retry.provider.as_deref().filter(|s| !s.is_empty()))
        .unwrap_or("模型服务");
    let effective_err = if raw_err.trim().is_empty() {
        retry.error_message.as_str()
    } else {
        raw_err
    };
    let symptom = match classify_assistant_fault(effective_err) {
        AssistantFaultKind::Auth => "凭据无效或已过期",
        AssistantFaultKind::RateLimit => "请求过于频繁",
        AssistantFaultKind::Service => "服务响应异常",
    };
    let attempt_tag = retry.attempt_tag();
    let action = match retry.remaining_delay_secs(now_ms) {
        Some(secs) => format!("将在 {secs}s 后自动重试（{attempt_tag}）"),
        None => format!("正在自动重试（{attempt_tag}）"),
    };
    let detail = (!effective_err.trim().is_empty()).then(|| effective_err.trim().to_owned());
    AssistantErrorPresentation {
        headline: format!("{prov} {symptom}，{action}。"),
        raw_detail: detail,
    }
}

/// Formats expanded `<skill name="..." location="...">...</skill>` user messages
/// back into a concise `/skill:<name> <tail>` form for conversation display.
pub fn format_skill_user_message(raw: &str) -> String {
    let trimmed = raw.trim_start();
    let Some(rest) = trimmed.strip_prefix("<skill") else {
        return raw.to_owned();
    };
    let Some(open_end) = rest.find('>') else {
        return raw.to_owned();
    };
    let header = &rest[..open_end];
    let after_open = &rest[open_end + 1..];
    let Some(close_idx) = after_open.find("</skill>") else {
        return raw.to_owned();
    };
    let skill_name = header
        .split("name=\"")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let tail = after_open[close_idx + "</skill>".len()..].trim();
    match (skill_name, tail.is_empty()) {
        (Some(name), false) => format!("/skill:{name} {tail}"),
        (Some(name), true) => format!("/skill:{name}"),
        (None, false) => tail.to_owned(),
        (None, true) => raw.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AutoRetryState, format_assistant_error, format_assistant_error_with_retry,
        format_skill_user_message,
    };

    #[test]
    fn skill_user_message_collapses_xml_envelope_to_slash_command() {
        let expanded = "<skill name=\"disk\" location=\"E:/kit/app/skills/disk/SKILL.md\">\nReferences are relative to dir.\n\n# Disk Skill\n</skill>\n\n列出本机磁盘占用";
        assert_eq!(
            format_skill_user_message(expanded),
            "/skill:disk 列出本机磁盘占用"
        );
        let no_tail = "<skill name=\"runbook\" location=\"x\">\nbody\n</skill>";
        assert_eq!(format_skill_user_message(no_tail), "/skill:runbook");
        assert_eq!(format_skill_user_message("普通问题"), "普通问题");
    }

    #[test]
    fn rate_limit_handles_vertex_status_and_ignores_embedded_http_digits() {
        assert!(
            format_assistant_error(None, "ResourceExhausted trace=abc403xyz")
                .headline
                .contains("请求过于频繁")
        );
        assert!(
            format_assistant_error(None, "upstream error: trace=abcdef429abc")
                .headline
                .contains("服务响应异常")
        );
    }

    #[test]
    fn retry_presentation_shows_countdown_in_flight_and_settled_copy() {
        let waiting = AutoRetryState {
            attempt: 1,
            max_attempts: 3,
            delay_ms: 4000,
            error_message: "HTTP 429: Resource exhausted".to_owned(),
            provider: Some("google-vertex".to_owned()),
            scheduled_at_ms: 10_000,
            in_flight: false,
        };
        let p_wait = format_assistant_error_with_retry(
            Some("google-vertex"),
            "HTTP 429: Resource exhausted",
            Some(&waiting),
            11_200,
        );
        assert_eq!(
            p_wait.headline,
            "google-vertex 请求过于频繁，将在 3s 后自动重试（第 1/3 次）。"
        );
        assert_eq!(waiting.progress_badge(), "自动重试 1/3");

        let mut in_flight = waiting.clone();
        in_flight.in_flight = true;
        let p_fly = format_assistant_error_with_retry(None, "", Some(&in_flight), 15_000);
        assert_eq!(
            p_fly.headline,
            "google-vertex 请求过于频繁，正在自动重试（第 1/3 次）。"
        );
        assert_eq!(
            p_fly.raw_detail.as_deref(),
            Some("HTTP 429: Resource exhausted")
        );

        let settled = format_assistant_error(Some("google-vertex"), "HTTP 429: Resource exhausted");
        assert_eq!(
            settled.headline,
            "google-vertex 请求过于频繁，请稍后重试或切换其他模型。"
        );
    }
}
