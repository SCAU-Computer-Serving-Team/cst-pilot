//! Shared conversation presentation rules.

#[derive(Debug, Clone)]
pub struct AssistantErrorPresentation {
    pub headline: String,
    pub raw_detail: Option<String>,
}

pub fn format_assistant_error(provider: Option<&str>, raw_err: &str) -> AssistantErrorPresentation {
    let prov = provider.filter(|s| !s.is_empty()).unwrap_or("提供商");
    let lower = raw_err.to_ascii_lowercase();
    let headline = if lower.contains("401")
        || lower.contains("403")
        || lower.contains("unauthorized")
        || lower.contains("invalid api key")
        || raw_err.contains("凭据")
        || raw_err.contains("密钥")
    {
        format!("{prov} 凭据无效或已过期，请在「设置 · 提供商」更新后重试。")
    } else if lower.contains("429") || lower.contains("rate limit") || raw_err.contains("频繁") {
        format!("{prov} 请求过于频繁，请稍后重试或切换其他模型。")
    } else {
        format!("{prov} 服务响应异常，请检查网络后重新发送。")
    };
    let detail = (!raw_err.trim().is_empty()).then(|| raw_err.trim().to_owned());
    AssistantErrorPresentation {
        headline,
        raw_detail: detail,
    }
}
