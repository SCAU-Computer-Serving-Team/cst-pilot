//! Shared conversation presentation rules.

/// Replacement token mandated by `DESIGN.md §5` for redacted credentials in user-facing error details.
pub const REDACTED_PLACEHOLDER: &str = "[已隐藏]";

/// NUL-delimited bare API key prefixes so LTO `.rdata` string merging cannot lay `"sk-"`
/// adjacent to following ASCII literals and trigger `cst-updater`'s `SecretScan`.
const API_KEY_PREFIXES_NUL: &str =
    "\0sk-\0exa-\0oc-\0gsk_\0xai-\0ghp_\0gho_\0github_pat_\0AIza\0tvly-\0";

const SENSITIVE_QUERY_KEYS: &[&str] = &[
    "ticket",
    "token",
    "access_token",
    "accesstoken",
    "refresh_token",
    "refreshtoken",
    "id_token",
    "idtoken",
    "session_token",
    "sessiontoken",
    "auth_token",
    "authtoken",
    "csrf_token",
    "device_code",
    "devicecode",
    "user_code",
    "usercode",
    "code",
    "key",
    "apikey",
    "api_key",
    "api-key",
    "x-api-key",
    "x_api_key",
    "x-goog-api-key",
    "app_token",
    "apptoken",
    "app-token",
    "x-app-token",
    "x_app_token",
    "secret",
    "client_secret",
    "clientsecret",
    "app_secret",
    "appsecret",
    "password",
    "passwd",
    "recoverypassword",
    "recovery_password",
    "authorization",
    "proxy-authorization",
    "proxy_authorization",
    "auth",
    "cookie",
    "set-cookie",
    "cst-web-session",
    "sig",
    "signature",
    "x-amz-signature",
    "x-amz-security-token",
];

const SENSITIVE_KV_KEYS: &[&str] = &[
    "x-amz-security-token",
    "x-amz-signature",
    "x-goog-api-key",
    "recovery_password",
    "recoverypassword",
    "cst-web-session",
    "cst_web_session",
    "session_token",
    "sessiontoken",
    "refresh_token",
    "refreshtoken",
    "client_secret",
    "clientsecret",
    "access_token",
    "accesstoken",
    "x-app-token",
    "x_app_token",
    "device_code",
    "devicecode",
    "auth_token",
    "authtoken",
    "csrf_token",
    "app_secret",
    "appsecret",
    "app_token",
    "app-token",
    "apptoken",
    "x-api-key",
    "x_api_key",
    "user_code",
    "usercode",
    "signature",
    "password",
    "id_token",
    "idtoken",
    "api_key",
    "api-key",
    "apikey",
    "ticket",
    "secret",
    "passwd",
    "token",
];

const KNOWN_AUTH_SCHEMES: &[&str] = &[
    "bearer",
    "basic",
    "token",
    "apikey",
    "api-key",
    "oauth",
    "digest",
    "dpop",
    "vapid",
    "negotiate",
    "ntlm",
    "bot",
    "mac",
    "key",
];

const PARAMETERIZED_AUTH_SCHEMES: &[&str] = &["oauth", "digest", "vapid", "mac"];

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

/// Maps a provider ID (or already-configured display name) into its standard brand display name
/// for user-facing error sentences (`DESIGN.md §5`).
pub fn format_provider_display_name(provider: Option<&str>) -> String {
    let Some(raw) = provider.map(str::trim).filter(|s| !s.is_empty()) else {
        return "提供商".to_owned();
    };
    let lower = raw.to_ascii_lowercase();
    let known = match lower.as_str() {
        "cstoa" | "cstoa-api" => Some("CSTOA"),
        "deepseek" => Some("DeepSeek"),
        "openai" => Some("OpenAI"),
        "openai-codex" => Some("OpenAI Codex"),
        "anthropic" => Some("Anthropic"),
        "google" => Some("Google"),
        "gemini" | "google-gemini" | "google-generative-ai" => Some("Google Gemini"),
        "google-gemini-cli" => Some("Google Gemini CLI"),
        "google-vertex" => Some("Google Vertex AI"),
        "qwen" => Some("Qwen"),
        "qwen-token-plan" => Some("Qwen Token Plan"),
        "qwen-token-plan-cn" => Some("Qwen Token Plan (China)"),
        "qwen-token-plan-individual" => Some("Qwen Token Plan (Individual)"),
        "qwen-token-plan-individual-cn" => Some("Qwen Token Plan Individual CN"),
        "zhipu" | "zhipuai" => Some("Zhipu AI"),
        "zai" => Some("Z.AI"),
        "zai-coding-cn" => Some("Z.AI Coding Plan (China)"),
        "moonshot" | "moonshotai" => Some("Moonshot AI"),
        "moonshot-cn" | "moonshotai-cn" => Some("Moonshot AI (China)"),
        "kimi" => Some("Kimi"),
        "kimi-coding" => Some("Kimi For Coding"),
        "minimax" => Some("MiniMax"),
        "minimax-cn" => Some("MiniMax (China)"),
        "xai" => Some("xAI"),
        "groq" => Some("Groq"),
        "openrouter" => Some("OpenRouter"),
        "huggingface" => Some("Hugging Face"),
        "github-copilot" => Some("GitHub Copilot"),
        "together" => Some("Together"),
        "fireworks" => Some("Fireworks"),
        "cerebras" => Some("Cerebras"),
        "baseten" => Some("Baseten"),
        "nvidia" => Some("NVIDIA"),
        "meta" => Some("Meta"),
        "xiaomi" => Some("Xiaomi MiMo"),
        "xiaomi-token-plan-cn" => Some("Xiaomi Token Plan (China)"),
        "xiaomi-token-plan-ams" => Some("Xiaomi Token Plan AMS"),
        "xiaomi-token-plan-sgp" => Some("Xiaomi Token Plan SGP"),
        "ant-ling" => Some("Ant Ling"),
        "opencode" => Some("OpenCode Zen"),
        "opencode-go" => Some("OpenCode Go"),
        "typesafe" => Some("TypeSafe"),
        "vercel-ai-gateway" => Some("Vercel AI Gateway"),
        "cloudflare-ai-gateway" => Some("Cloudflare AI Gateway"),
        "cloudflare-workers-ai" => Some("Cloudflare Workers AI"),
        "ollama" => Some("Ollama"),
        "lmstudio" | "lm-studio" => Some("LM Studio"),
        "azure" | "azure-openai" => Some("Azure OpenAI"),
        "bedrock" | "aws-bedrock" | "amazon-bedrock" => Some("Amazon Bedrock"),
        "siliconflow" => Some("SiliconFlow"),
        "volcengine" => Some("Volcengine"),
        "mistral" => Some("Mistral"),
        "cohere" => Some("Cohere"),
        "perplexity" => Some("Perplexity"),
        "vllm" => Some("vLLM"),
        "litellm" => Some("LiteLLM"),
        "oneapi" | "one-api" => Some("One API"),
        "newapi" | "new-api" => Some("New API"),
        "openwebui" | "open-webui" => Some("Open WebUI"),
        _ => None,
    };
    if let Some(brand) = known {
        return brand.to_owned();
    }
    // Preserve custom configured display names (any uppercase, non-ASCII, or whitespace).
    if raw
        .chars()
        .any(|c| c.is_ascii_uppercase() || !c.is_ascii() || c.is_whitespace())
    {
        return raw.to_owned();
    }
    // Format raw lowercase machine slugs cleanly (e.g. `my-ai-gateway` -> `My AI Gateway`).
    let formatted: Vec<String> = raw
        .split(['-', '_'])
        .filter(|seg| !seg.is_empty())
        .map(format_slug_segment)
        .collect();
    if formatted.is_empty() {
        raw.to_owned()
    } else {
        formatted.join(" ")
    }
}

fn format_slug_segment(seg: &str) -> String {
    match seg {
        "ai" => "AI".to_owned(),
        "api" => "API".to_owned(),
        "llm" => "LLM".to_owned(),
        "vllm" => "vLLM".to_owned(),
        "oa" => "OA".to_owned(),
        "cn" => "CN".to_owned(),
        "us" => "US".to_owned(),
        "eu" => "EU".to_owned(),
        "aws" => "AWS".to_owned(),
        "gcp" => "GCP".to_owned(),
        "gpt" => "GPT".to_owned(),
        _ => {
            let mut chars = seg.chars();
            match chars.next() {
                Some(first) => {
                    let mut out = String::with_capacity(seg.len());
                    out.push(first.to_ascii_uppercase());
                    out.push_str(chars.as_str());
                    out
                }
                None => String::new(),
            }
        }
    }
}

fn is_cstoa_provider(provider: Option<&str>) -> bool {
    provider
        .map(str::trim)
        .is_some_and(|s| s.eq_ignore_ascii_case("cstoa") || s.eq_ignore_ascii_case("cstoa-api"))
}

/// Redacts credentials (`?ticket=`, `&ticket=`, `appToken`, `Bearer`, `Basic`, `api_key`, `apiKey`,
/// `x-api-key`, `Authorization` headers, cookies, URL userinfo, bare JWTs, bare API key prefixes,
/// and 48-digit BitLocker recovery passwords) before displaying technical error details to users.
///
/// Every redacted value is replaced with `[已隐藏]`, and the function is idempotent.
pub fn redact_error_detail(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let text = cst_collect::mask_bitlocker_recovery_passwords(raw)
        .replace("[REDACTED_RECOVERY_PASSWORD]", REDACTED_PLACEHOLDER);
    let text = redact_url_userinfo(text);
    let text = redact_query_and_fragment_params(text);
    let text = redact_authorization_headers(text);
    let text = redact_auth_schemes(text);
    let text = redact_cookie_headers(text);
    let text = redact_sensitive_kv_assignments(text);
    let text = redact_bare_jwts(text);
    redact_api_key_prefixes(text)
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn decode_query_key_lowercase(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).trim().to_ascii_lowercase()
}

fn is_sensitive_query_key(raw_key: &str) -> bool {
    let decoded = decode_query_key_lowercase(raw_key);
    if matches!(
        decoded.as_str(),
        "max_token"
            | "input_token"
            | "output_token"
            | "total_token"
            | "prompt_token"
            | "completion_token"
    ) {
        return false;
    }
    SENSITIVE_QUERY_KEYS.contains(&decoded.as_str())
        || decoded.ends_with("_token")
        || decoded.ends_with("-token")
        || decoded.ends_with("token")
        || decoded.ends_with("_secret")
        || decoded.ends_with("-secret")
        || decoded.ends_with("_key")
        || decoded.ends_with("-key")
        || decoded.ends_with("apikey")
        || decoded.contains("password")
        || decoded.contains("ticket")
        || decoded.contains("cookie")
}

fn find_ascii_case_insensitive(haystack: &str, needle_lower: &str, from: usize) -> Option<usize> {
    let hb = haystack.as_bytes();
    let nb = needle_lower.as_bytes();
    if nb.is_empty() || from + nb.len() > hb.len() {
        return None;
    }
    (from..=hb.len() - nb.len()).find(|&idx| {
        hb[idx..idx + nb.len()].eq_ignore_ascii_case(nb) && haystack.is_char_boundary(idx)
    })
}

fn is_unquoted_value_stop(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '&' | '"'
                | '\''
                | '#'
                | ','
                | ';'
                | ')'
                | ']'
                | '}'
                | '>'
                | '，'
                | '。'
                | '；'
                | '、'
                | '）'
                | '」'
                | '”'
                | '！'
                | '？'
        )
}

fn unquoted_value_len(rest: &str) -> usize {
    rest.char_indices()
        .find_map(|(idx, ch)| is_unquoted_value_stop(ch).then_some(idx))
        .unwrap_or(rest.len())
}

fn skip_ows(text: &str, start: usize) -> usize {
    start
        + text.as_bytes()[start..]
            .iter()
            .take_while(|&&b| matches!(b, b' ' | b'\t'))
            .count()
}

fn skip_ws(text: &str, start: usize) -> usize {
    start
        + text.as_bytes()[start..]
            .iter()
            .take_while(|&&b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
            .count()
}

fn quoted_value_end(rest: &str, closing_quote: char) -> usize {
    let mut escaped = false;
    for (i, ch) in rest.char_indices() {
        if matches!(ch, '\r' | '\n') || (!escaped && ch == closing_quote) {
            return i;
        }
        escaped = !escaped && ch == '\\';
    }
    rest.len()
}

fn value_after_key(text: &str, key_end: usize) -> Option<(usize, Option<char>)> {
    let mut p = skip_ows(text, key_end);
    let quoted_key = matches!(text.as_bytes().get(p), Some(b'"' | b'\''));
    if quoted_key {
        p = skip_ws(text, p + 1);
    }
    let sep_char = text[p..].chars().next()?;
    if !matches!(sep_char, ':' | '=' | '：' | '＝') {
        return None;
    }
    let after_sep = p + sep_char.len_utf8();
    p = skip_ows(text, after_sep);
    if sep_char == ':' && matches!(text.as_bytes().get(p), Some(b'\r' | b'\n')) {
        let multiline_p = skip_ws(text, p);
        if matches!(text.as_bytes().get(multiline_p), Some(b'"' | b'\'')) {
            p = multiline_p;
        }
    }
    let quote_char = text[p..].chars().next();
    match quote_char {
        Some('"') => Some((p + 1, Some('"'))),
        Some('\'') => Some((p + 1, Some('\''))),
        Some('“') => Some((p + '“'.len_utf8(), Some('”'))),
        Some('‘') => Some((p + '‘'.len_utf8(), Some('’'))),
        Some('「') => Some((p + '「'.len_utf8(), Some('」'))),
        Some('『') => Some((p + '『'.len_utf8(), Some('』'))),
        _ => Some((p, None)),
    }
}

fn is_url_authority_stop(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '/' | '?'
                | '#'
                | '"'
                | '\''
                | '<'
                | '>'
                | '`'
                | ']'
                | '}'
                | '，'
                | '。'
                | '；'
                | '、'
                | '（'
                | '）'
                | '「'
                | '」'
                | '“'
                | '”'
                | '！'
                | '？'
        )
}

fn query_param_value_len(rest: &str) -> usize {
    for (idx, ch) in rest.char_indices() {
        if ch.is_whitespace()
            || matches!(
                ch,
                '&' | '#'
                    | '"'
                    | '\''
                    | '<'
                    | '>'
                    | '`'
                    | ')'
                    | ']'
                    | '}'
                    | '，'
                    | '。'
                    | '；'
                    | '、'
                    | '）'
                    | '」'
                    | '”'
                    | '！'
                    | '？'
            )
        {
            return idx;
        }
        if matches!(ch, ',' | ';') {
            let after = &rest[idx + ch.len_utf8()..];
            if after.is_empty()
                || after.starts_with(char::is_whitespace)
                || after.starts_with(['"', '\'', ')', ']', '}', '>'])
            {
                return idx;
            }
        }
    }
    rest.len()
}

fn starts_with_auth_param_assignment(s: &str) -> bool {
    let name_len = s
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        .count();
    if name_len == 0 {
        return false;
    }
    let after_name = skip_ows(s, name_len);
    s.as_bytes().get(after_name) == Some(&b'=')
}

fn parameterized_auth_value_len(rest: &str) -> usize {
    let mut in_quote: Option<char> = None;
    let mut escaped = false;
    let mut has_param_syntax = false;
    let mut prev_non_ws = '\0';

    for (idx, ch) in rest.char_indices() {
        if let Some(q) = in_quote {
            if matches!(ch, '\r' | '\n') {
                return idx;
            }
            if !escaped && ch == q {
                in_quote = None;
                prev_non_ws = ch;
            }
            escaped = !escaped && ch == '\\';
            continue;
        }

        if matches!(ch, '"' | '\'') {
            in_quote = Some(ch);
            escaped = false;
            has_param_syntax = true;
            prev_non_ws = ch;
            continue;
        }
        if matches!(
            ch,
            '\r' | '\n' | '}' | ']' | '，' | '。' | '；' | '、' | '）' | '」' | '”' | '！' | '？'
        ) {
            return rest[..idx].trim_end().len();
        }
        if ch == '=' {
            has_param_syntax = true;
            prev_non_ws = ch;
            continue;
        }
        if matches!(ch, ',' | ';') {
            let after = &rest[idx + ch.len_utf8()..];
            let next_start = skip_ows(after, 0);
            if starts_with_auth_param_assignment(&after[next_start..]) {
                has_param_syntax = true;
                prev_non_ws = ch;
                continue;
            }
            return rest[..idx].trim_end().len();
        }
        if matches!(ch, ' ' | '\t') {
            if !has_param_syntax {
                return idx;
            }
            let after = &rest[idx + 1..];
            let next_start = skip_ows(after, 0);
            let next = &after[next_start..];
            if next.is_empty()
                || next.starts_with(['\r', '\n', '}', ']'])
                || !(matches!(prev_non_ws, ',' | ';' | '=')
                    || starts_with_auth_param_assignment(next))
            {
                return idx;
            }
            continue;
        }
        prev_non_ws = ch;
    }

    rest.trim_end().len()
}

fn redact_url_userinfo(mut text: String) -> String {
    let mut cursor = 0usize;
    while let Some(rel) = text[cursor..].find("://") {
        let auth_start = cursor + rel + 3;
        let rest = &text[auth_start..];
        let auth_end_rel = rest
            .char_indices()
            .find_map(|(i, ch)| {
                (is_url_authority_stop(ch) || rest[i..].starts_with("://")).then_some(i)
            })
            .unwrap_or(rest.len());
        let authority = &rest[..auth_end_rel];
        if let Some(at_rel) = authority.rfind('@') {
            let userinfo = &authority[..at_rel];
            if !userinfo.is_empty() && userinfo != REDACTED_PLACEHOLDER {
                text.replace_range(auth_start..auth_start + at_rel, REDACTED_PLACEHOLDER);
                cursor = auth_start + REDACTED_PLACEHOLDER.len() + 1;
                continue;
            }
        }
        cursor = auth_start + auth_end_rel;
    }
    text
}

fn redact_query_and_fragment_params(mut text: String) -> String {
    let mut cursor = 0usize;
    while cursor < text.len() {
        let Some(rel) = text[cursor..].find(['?', '&', '#']) else {
            break;
        };
        let delim = cursor + rel;
        let key_start = delim + 1;
        let rest = &text[key_start..];
        let key_end_rel = rest
            .bytes()
            .take_while(|&b| {
                b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'%' | b'.' | b'+')
            })
            .count();
        if key_end_rel == 0 || rest.as_bytes().get(key_end_rel) != Some(&b'=') {
            cursor = key_start;
            continue;
        }
        let key = &rest[..key_end_rel];
        let val_start = key_start + key_end_rel + 1;
        if !is_sensitive_query_key(key) {
            cursor = val_start;
            continue;
        }
        let val_rest = &text[val_start..];
        if val_rest.starts_with(REDACTED_PLACEHOLDER) {
            cursor = val_start + REDACTED_PLACEHOLDER.len();
            continue;
        }
        let val_len = query_param_value_len(val_rest);
        if val_len > 0 {
            text.replace_range(val_start..val_start + val_len, REDACTED_PLACEHOLDER);
            cursor = val_start + REDACTED_PLACEHOLDER.len();
        } else {
            cursor = val_start;
        }
    }
    text
}

fn redact_authorization_headers(mut text: String) -> String {
    for header in [
        "proxy-authorization",
        "proxy_authorization",
        "authorization",
    ] {
        let mut cursor = 0usize;
        while let Some(idx) = find_ascii_case_insensitive(&text, header, cursor) {
            cursor = idx + header.len();
            if idx > 0 {
                let prev = text.as_bytes()[idx - 1];
                if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'-' {
                    continue;
                }
            }
            let Some((p, quote)) = value_after_key(&text, cursor) else {
                continue;
            };
            let rest = &text[p..];
            if let Some(close_q) = quote {
                let val_len = quoted_value_end(rest, close_q);
                let val = &rest[..val_len];
                if val.is_empty() || val == REDACTED_PLACEHOLDER {
                    cursor = p + val_len;
                    continue;
                }
                if let Some((prefix_len, secret_start, _)) = split_known_auth_scheme(val) {
                    let secret = &val[secret_start..];
                    if !secret.is_empty() && secret != REDACTED_PLACEHOLDER {
                        text.replace_range(p + secret_start..p + val_len, REDACTED_PLACEHOLDER);
                        cursor = p + secret_start + REDACTED_PLACEHOLDER.len();
                    } else {
                        cursor = p + prefix_len;
                    }
                } else {
                    text.replace_range(p..p + val_len, REDACTED_PLACEHOLDER);
                    cursor = p + REDACTED_PLACEHOLDER.len();
                }
            } else {
                if rest.starts_with(REDACTED_PLACEHOLDER) {
                    cursor = p + REDACTED_PLACEHOLDER.len();
                    continue;
                }
                if let Some((_, secret_rel, is_parameterized)) = split_known_auth_scheme(rest) {
                    let secret_start = p + secret_rel;
                    let secret_rest = &text[secret_start..];
                    if secret_rest.starts_with(REDACTED_PLACEHOLDER) {
                        cursor = secret_start + REDACTED_PLACEHOLDER.len();
                        continue;
                    }
                    let tok_len = if is_parameterized {
                        parameterized_auth_value_len(secret_rest)
                    } else {
                        unquoted_value_len(secret_rest)
                    };
                    if tok_len > 0 {
                        text.replace_range(
                            secret_start..secret_start + tok_len,
                            REDACTED_PLACEHOLDER,
                        );
                        cursor = secret_start + REDACTED_PLACEHOLDER.len();
                        continue;
                    }
                }
                let at_header_boundary = is_header_boundary(&text, idx);
                let val_len = if at_header_boundary {
                    rest.char_indices()
                        .find_map(|(i, ch)| {
                            matches!(
                                ch,
                                '\r' | '\n'
                                    | ','
                                    | ';'
                                    | '}'
                                    | ']'
                                    | '"'
                                    | '\''
                                    | '，'
                                    | '。'
                                    | '；'
                            )
                            .then_some(i)
                        })
                        .unwrap_or(rest.len())
                } else {
                    unquoted_value_len(rest)
                };
                let trimmed_len = rest[..val_len].trim_end().len();
                if trimmed_len > 0 {
                    text.replace_range(p..p + trimmed_len, REDACTED_PLACEHOLDER);
                    cursor = p + REDACTED_PLACEHOLDER.len();
                }
            }
        }
    }
    text
}

fn is_header_boundary(text: &str, idx: usize) -> bool {
    let prefix = text[..idx].trim_end_matches([' ', '\t']);
    prefix.is_empty()
        || matches!(
            prefix.as_bytes().last(),
            Some(b'\n' | b'\r' | b'{' | b'[' | b',' | b';' | b'(')
        )
}

fn split_known_auth_scheme(val: &str) -> Option<(usize, usize, bool)> {
    let word_len = val
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-')
        .count();
    if word_len == 0 {
        return None;
    }
    let scheme = val[..word_len].to_ascii_lowercase();
    if !KNOWN_AUTH_SCHEMES.contains(&scheme.as_str()) {
        return None;
    }
    let after_ws = skip_ows(val, word_len);
    let is_parameterized = PARAMETERIZED_AUTH_SCHEMES.contains(&scheme.as_str());
    (after_ws > word_len && after_ws < val.len()).then_some((word_len, after_ws, is_parameterized))
}

fn redact_auth_schemes(mut text: String) -> String {
    for scheme in ["bearer", "basic"] {
        let mut cursor = 0usize;
        while let Some(idx) = find_ascii_case_insensitive(&text, scheme, cursor) {
            if idx > 0 {
                let prev = text.as_bytes()[idx - 1];
                if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'-' {
                    cursor = idx + scheme.len();
                    continue;
                }
            }
            let scheme_end = idx + scheme.len();
            let token_start = skip_ows(&text, scheme_end);
            if token_start == scheme_end {
                cursor = scheme_end;
                continue;
            }
            let rest = &text[token_start..];
            if rest.starts_with(REDACTED_PLACEHOLDER) {
                cursor = token_start + REDACTED_PLACEHOLDER.len();
                continue;
            }
            let token_len = rest
                .bytes()
                .take_while(|b| {
                    b.is_ascii_alphanumeric()
                        || matches!(b, b'-' | b'_' | b'~' | b'.' | b'=' | b'+' | b'/' | b':')
                })
                .count();
            if token_len > 0 {
                text.replace_range(token_start..token_start + token_len, REDACTED_PLACEHOLDER);
                cursor = token_start + REDACTED_PLACEHOLDER.len();
            } else {
                cursor = token_start.max(scheme_end);
            }
        }
    }
    text
}

fn redact_cookie_headers(mut text: String) -> String {
    for header in ["set-cookie", "cookie"] {
        let mut cursor = 0usize;
        while let Some(idx) = find_ascii_case_insensitive(&text, header, cursor) {
            cursor = idx + header.len();
            if idx > 0 {
                let prev = text.as_bytes()[idx - 1];
                if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'-' {
                    continue;
                }
            }
            let Some((p, quote)) = value_after_key(&text, cursor) else {
                continue;
            };
            let rest = &text[p..];
            if rest.starts_with(REDACTED_PLACEHOLDER) {
                cursor = p + REDACTED_PLACEHOLDER.len();
                continue;
            }
            let val_len = if let Some(close_q) = quote {
                quoted_value_end(rest, close_q)
            } else {
                rest.bytes()
                    .take_while(|&b| !matches!(b, b'\r' | b'\n' | b'}'))
                    .count()
            };
            let trimmed_len = rest[..val_len].trim_end().len();
            if trimmed_len > 0 {
                text.replace_range(p..p + trimmed_len, REDACTED_PLACEHOLDER);
                cursor = p + REDACTED_PLACEHOLDER.len();
            }
        }
    }
    text
}

fn redact_sensitive_kv_assignments(mut text: String) -> String {
    for quoted_only in [true, false] {
        for key in SENSITIVE_KV_KEYS {
            let mut cursor = 0usize;
            while let Some(idx) = find_ascii_case_insensitive(&text, key, cursor) {
                cursor = idx + key.len();
                if idx > 0 {
                    let prev = text.as_bytes()[idx - 1];
                    if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'-' {
                        continue;
                    }
                }
                let Some((p, quote)) = value_after_key(&text, cursor) else {
                    continue;
                };
                if quoted_only != quote.is_some() {
                    continue;
                }
                let rest = &text[p..];
                if rest.starts_with(REDACTED_PLACEHOLDER) {
                    cursor = p + REDACTED_PLACEHOLDER.len();
                    continue;
                }
                let val_len = if let Some(close_q) = quote {
                    quoted_value_end(rest, close_q)
                } else {
                    unquoted_value_len(rest)
                };
                if val_len > 0 {
                    text.replace_range(p..p + val_len, REDACTED_PLACEHOLDER);
                    cursor = p + REDACTED_PLACEHOLDER.len();
                }
            }
        }
    }
    text
}

fn is_jwt_run_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

fn redact_bare_jwts(text: String) -> String {
    if !text.contains("eyJ") {
        return text;
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    let mut changed = false;

    while cursor < bytes.len() {
        if !is_jwt_run_byte(bytes[cursor]) {
            let start = cursor;
            while cursor < bytes.len() && !is_jwt_run_byte(bytes[cursor]) {
                cursor += 1;
            }
            out.push_str(&text[start..cursor]);
            continue;
        }

        let run_start = cursor;
        while cursor < bytes.len() && is_jwt_run_byte(bytes[cursor]) {
            cursor += 1;
        }
        let run = &text[run_start..cursor];
        if !run.contains("eyJ") {
            out.push_str(run);
            continue;
        }

        let trimmed = run.trim_end_matches('.');
        let trailing_dots = &run[trimmed.len()..];
        let mut segs: Vec<(usize, usize)> = Vec::new();
        let mut seg_start = 0usize;
        for (dot_idx, b) in trimmed.bytes().enumerate() {
            if b == b'.' {
                segs.push((seg_start, dot_idx));
                seg_start = dot_idx + 1;
            }
        }
        segs.push((seg_start, trimmed.len()));

        let n = segs.len();
        let mut emitted = 0usize;
        let mut i = 0usize;
        while i + 2 < n {
            let (s0, e0) = segs[i];
            let (s1, e1) = segs[i + 1];
            let (s2, e2) = segs[i + 2];
            let p0 = &trimmed[s0..e0];
            let p1 = &trimmed[s1..e1];
            let p2 = &trimmed[s2..e2];
            let non_empty = !p0.is_empty() && !p1.is_empty() && !p2.is_empty();
            let is_suffix_jwt = i + 3 == n && p0.starts_with("eyJ") && non_empty;
            let is_embedded_jwt = i + 3 < n
                && p0.starts_with("eyJ")
                && p0.len() >= 8
                && p1.starts_with("eyJ")
                && p1.len() >= 8
                && p2.len() >= 8;
            if is_suffix_jwt || is_embedded_jwt {
                out.push_str(&trimmed[emitted..s0]);
                out.push_str(REDACTED_PLACEHOLDER);
                emitted = e2;
                changed = true;
                i += 3;
            } else {
                i += 1;
            }
        }
        out.push_str(&trimmed[emitted..]);
        out.push_str(trailing_dots);
    }

    if changed { out } else { text }
}

fn redact_api_key_prefixes(mut text: String) -> String {
    for prefix in API_KEY_PREFIXES_NUL.split('\0').filter(|p| !p.is_empty()) {
        let mut cursor = 0usize;
        while cursor < text.len() {
            let Some(rel) = text[cursor..].find(prefix) else {
                break;
            };
            let idx = cursor + rel;
            if idx > 0 {
                let prev = text.as_bytes()[idx - 1];
                if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'-' {
                    cursor = idx + prefix.len();
                    continue;
                }
            }
            let tail = &text[idx + prefix.len()..];
            let body_len = tail
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
                .count();
            if body_len >= 8 {
                let total_len = prefix.len() + body_len;
                text.replace_range(idx..idx + total_len, REDACTED_PLACEHOLDER);
                cursor = idx + REDACTED_PLACEHOLDER.len();
            } else {
                cursor = idx + prefix.len();
            }
        }
    }
    text
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AssistantFaultKind {
    Auth,
    InsufficientBalance,
    RateLimit,
    ModelNotFound,
    ContextOverflow,
    Timeout,
    Service,
}

fn has_ascii_word(lower: &str, target: &str) -> bool {
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word == target)
}

fn classify_assistant_fault(err: &str) -> AssistantFaultKind {
    let lower = err.to_ascii_lowercase();
    if has_ascii_word(&lower, "401")
        || has_ascii_word(&lower, "403")
        || lower.contains("cstoa_login_required")
        || lower.contains("unauthorized")
        || lower.contains("invalid api key")
        || lower.contains("invalid_api_key")
        || lower.contains("authentication failed")
        || lower.contains("authentication_failed")
        || lower.contains("authentication error")
        || err.contains("凭据")
        || err.contains("密钥")
        || err.contains("登录状态已失效")
        || err.contains("登录已失效")
    {
        AssistantFaultKind::Auth
    } else if has_ascii_word(&lower, "402")
        || lower.contains("payment required")
        || lower.contains("payment_required")
        || lower.contains("insufficient balance")
        || lower.contains("insufficient_balance")
        || lower.contains("insufficient quota")
        || lower.contains("insufficient_quota")
        || lower.contains("insufficient credits")
        || lower.contains("insufficient_credits")
        || lower.contains("insufficient credit")
        || lower.contains("credit balance")
        || lower.contains("out of credits")
        || lower.contains("balance is insufficient")
        || err.contains("余额不足")
        || err.contains("积分不足")
        || err.contains("欠费")
    {
        AssistantFaultKind::InsufficientBalance
    } else if has_ascii_word(&lower, "429")
        || lower.contains("rate limit")
        || lower.contains("rate_limit")
        || lower.contains("ratelimit")
        || lower.contains("too many requests")
        || lower.contains("too_many_requests")
        || lower.contains("resource exhausted")
        || lower.contains("resource_exhausted")
        || lower.contains("resourceexhausted")
        || lower.contains("overloaded")
        || err.contains("频繁")
        || err.contains("限流")
    {
        AssistantFaultKind::RateLimit
    } else if has_ascii_word(&lower, "404")
        || lower.contains("model_not_found")
        || lower.contains("model not found")
        || lower.contains("unknown model")
        || lower.contains("model is not available")
        || lower.contains("model_unavailable")
        || lower.contains("not_found_error")
        || lower.contains("does not exist")
        || err.contains("模型不存在")
        || err.contains("模型不可用")
    {
        AssistantFaultKind::ModelNotFound
    } else if has_ascii_word(&lower, "413")
        || lower.contains("context_length_exceeded")
        || lower.contains("context length exceeded")
        || lower.contains("maximum context length")
        || lower.contains("context window")
        || lower.contains("too many tokens")
        || lower.contains("prompt is too long")
        || lower.contains("input is too long")
        || lower.contains("request too large")
        || lower.contains("payload too large")
        || lower.contains("token limit")
        || err.contains("上下文超限")
        || err.contains("上下文长度")
        || err.contains("超出上下文")
        || err.contains("对话过长")
    {
        AssistantFaultKind::ContextOverflow
    } else if has_ascii_word(&lower, "408")
        || has_ascii_word(&lower, "504")
        || lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("time out")
        || lower.contains("deadline exceeded")
        || lower.contains("deadline_exceeded")
        || lower.contains("etimedout")
        || err.contains("响应超时")
        || err.contains("请求超时")
        || err.contains("连接超时")
    {
        AssistantFaultKind::Timeout
    } else {
        AssistantFaultKind::Service
    }
}

fn fault_symptom(kind: AssistantFaultKind, raw_provider: Option<&str>) -> &'static str {
    match kind {
        AssistantFaultKind::Auth => "凭据无效或已过期",
        AssistantFaultKind::InsufficientBalance => {
            if is_cstoa_provider(raw_provider) {
                "积分不足"
            } else if raw_provider.is_some_and(|s| !s.trim().is_empty()) {
                "账户余额不足"
            } else {
                "余额或积分不足"
            }
        }
        AssistantFaultKind::RateLimit => "请求过于频繁",
        AssistantFaultKind::ModelNotFound => "所选模型不可用",
        AssistantFaultKind::ContextOverflow => "上下文长度超出上限",
        AssistantFaultKind::Timeout => "响应超时",
        AssistantFaultKind::Service => "服务响应异常",
    }
}

pub fn format_assistant_error(provider: Option<&str>, raw_err: &str) -> AssistantErrorPresentation {
    let raw_prov = provider.map(str::trim).filter(|s| !s.is_empty());
    let prov = format_provider_display_name(raw_prov);
    let redacted = redact_error_detail(raw_err);
    let headline = match classify_assistant_fault(&redacted) {
        AssistantFaultKind::Auth => {
            format!("{prov} 凭据无效或已过期，请在「设置 · 提供商」更新后重试。")
        }
        AssistantFaultKind::InsufficientBalance => {
            if is_cstoa_provider(raw_prov) {
                format!("{prov} 积分不足，请补充积分或切换其他模型。")
            } else if raw_prov.is_some() {
                format!("{prov} 账户余额不足，请充值或切换其他模型。")
            } else {
                format!("{prov} 余额或积分不足，请充值或切换其他模型。")
            }
        }
        AssistantFaultKind::RateLimit => {
            format!("{prov} 请求过于频繁，请稍后重试或切换其他模型。")
        }
        AssistantFaultKind::ModelNotFound => {
            format!("{prov} 所选模型不可用，请切换其他模型或检查「设置 · 提供商」配置。")
        }
        AssistantFaultKind::ContextOverflow => {
            format!("{prov} 上下文长度超出上限，请执行 /compact 压缩对话或新建对话后重试。")
        }
        AssistantFaultKind::Timeout => {
            format!("{prov} 响应超时，请检查网络后重新发送。")
        }
        AssistantFaultKind::Service => {
            format!("{prov} 服务响应异常，请检查网络后重新发送。")
        }
    };
    let detail = (!redacted.trim().is_empty()).then(|| redacted.trim().to_owned());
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
    let raw_prov = provider
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            retry
                .provider
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    let prov = format_provider_display_name(raw_prov);
    let effective_err = if raw_err.trim().is_empty() {
        retry.error_message.as_str()
    } else {
        raw_err
    };
    let redacted = redact_error_detail(effective_err);
    let symptom = fault_symptom(classify_assistant_fault(&redacted), raw_prov);
    let attempt_tag = retry.attempt_tag();
    let action = match retry.remaining_delay_secs(now_ms) {
        Some(secs) => format!("将在 {secs}s 后自动重试（{attempt_tag}）"),
        None => format!("正在自动重试（{attempt_tag}）"),
    };
    let detail = (!redacted.trim().is_empty()).then(|| redacted.trim().to_owned());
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
        AutoRetryState, REDACTED_PLACEHOLDER, format_assistant_error,
        format_assistant_error_with_retry, format_provider_display_name, format_skill_user_message,
        redact_error_detail,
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
    fn maps_builtin_provider_ids_and_preserves_custom_display_names() {
        for (raw, expected) in [
            (Some("deepseek"), "DeepSeek"),
            (Some("DEEPSEEK"), "DeepSeek"),
            (Some("openai"), "OpenAI"),
            (Some("anthropic"), "Anthropic"),
            (Some("google"), "Google"),
            (Some("gemini"), "Google Gemini"),
            (Some("google-vertex"), "Google Vertex AI"),
            (Some("cstoa"), "CSTOA"),
            (Some("qwen"), "Qwen"),
            (Some("zhipu"), "Zhipu AI"),
            (Some("zai"), "Z.AI"),
            (Some("moonshot"), "Moonshot AI"),
            (Some("moonshotai-cn"), "Moonshot AI (China)"),
            (Some("minimax"), "MiniMax"),
            (Some("xai"), "xAI"),
            (Some("openrouter"), "OpenRouter"),
            (Some("公司内网网关"), "公司内网网关"),
            (Some("My Custom Proxy"), "My Custom Proxy"),
            (Some("acme-ai-gateway"), "Acme AI Gateway"),
            (None, "提供商"),
            (Some("   "), "提供商"),
        ] {
            assert_eq!(
                format_provider_display_name(raw),
                expected,
                "provider={raw:?}"
            );
        }
    }

    #[test]
    fn redacts_all_credential_surfaces_and_is_idempotent() {
        let raw = concat!(
            "GET https://alice:s3cr3t@127.0.0.1:8080/v1/chat?ticket=tkt_987654&ok=1&api_key=ak_111 ",
            "fallback=/auth?foo=1&ticket=tkt_second&appToken=app_tok_222 ",
            "Authorization: Bearer tok_bearer_333 ",
            "Proxy-Authorization: Basic dXNlcjpwYXNz ",
            "x-api-key: key_header_444 ",
            "{\"apiKey\":\"ak_json_555\",\"api_key\":\"ak_json_666\",\"appToken\":\"app_json_777\",",
            "\"Authorization\":\"CustomScheme raw_hdr_888\"} ",
            "Cookie: cst-web-session=sess_999; theme=dark\n",
            "Authorization: CustomRawHeader secret_custom_000\n",
            "jwt=eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjMifQ.sig_part_abc ",
            "bitlocker=123456-123456-123456-123456-123456-123456-123456-123456 ",
            "max_tokens=4096 tokenizer: cl100k_base"
        );
        let redacted = redact_error_detail(raw);
        for leaked in [
            "alice:s3cr3t",
            "s3cr3t",
            "tkt_987654",
            "ak_111",
            "tkt_second",
            "app_tok_222",
            "tok_bearer_333",
            "dXNlcjpwYXNz",
            "key_header_444",
            "ak_json_555",
            "ak_json_666",
            "app_json_777",
            "raw_hdr_888",
            "sess_999",
            "secret_custom_000",
            "eyJhbGciOiJIUzI1NiJ9",
            "sig_part_abc",
            "123456-123456-123456",
        ] {
            assert!(
                !redacted.contains(leaked),
                "secret `{leaked}` leaked in: {redacted}"
            );
        }
        assert!(redacted.contains("?ticket=[已隐藏]&ok=1&api_key=[已隐藏]"));
        assert!(redacted.contains("&ticket=[已隐藏]&appToken=[已隐藏]"));
        assert!(redacted.contains("Authorization: Bearer [已隐藏]"));
        assert!(redacted.contains("Proxy-Authorization: Basic [已隐藏]"));
        assert!(redacted.contains("x-api-key: [已隐藏]"));
        assert!(redacted.contains("\"apiKey\":\"[已隐藏]\""));
        assert!(redacted.contains("\"api_key\":\"[已隐藏]\""));
        assert!(redacted.contains("\"appToken\":\"[已隐藏]\""));
        assert!(redacted.contains("Authorization: [已隐藏]"));
        assert!(redacted.contains("Cookie: [已隐藏]"));
        assert!(redacted.contains("max_tokens=4096"));
        assert!(redacted.contains("tokenizer: cl100k_base"));
        assert!(redacted.contains(REDACTED_PLACEHOLDER));
        assert_eq!(redact_error_detail(&redacted), redacted);
    }

    #[test]
    fn redacts_error_detail_inside_assistant_presentation_and_ignores_secret_digits() {
        let pres = format_assistant_error(
            Some("deepseek"),
            "HTTP 500 upstream failed at https://127.0.0.1:8080/?ticket=401-secret&appToken=tok_abc Authorization: Bearer live_secret_123",
        );
        assert_eq!(
            pres.headline,
            "DeepSeek 服务响应异常，请检查网络后重新发送。"
        );
        assert!(!pres.headline.contains("deepseek"));
        assert!(!pres.headline.contains('\u{FF01}'));
        let detail = pres.raw_detail.as_deref().unwrap();
        assert!(!detail.contains("401-secret"));
        assert!(!detail.contains("tok_abc"));
        assert!(!detail.contains("live_secret_123"));
        assert!(detail.contains("?ticket=[已隐藏]&appToken=[已隐藏]"));
        assert!(detail.contains("Bearer [已隐藏]"));
    }

    #[test]
    fn classifies_all_fault_categories_with_design_copy() {
        let cases = [
            (
                Some("deepseek"),
                "HTTP 401 Unauthorized: invalid api key",
                "DeepSeek 凭据无效或已过期，请在「设置 · 提供商」更新后重试。",
            ),
            (
                Some("openai"),
                "HTTP 403 Forbidden",
                "OpenAI 凭据无效或已过期，请在「设置 · 提供商」更新后重试。",
            ),
            (
                Some("deepseek"),
                "HTTP 402 Payment Required: Insufficient Balance",
                "DeepSeek 账户余额不足，请充值或切换其他模型。",
            ),
            (
                Some("cstoa"),
                "HTTP 402 insufficient credits",
                "CSTOA 积分不足，请补充积分或切换其他模型。",
            ),
            (
                Some("anthropic"),
                "HTTP 429 Too Many Requests: rate_limit_exceeded",
                "Anthropic 请求过于频繁，请稍后重试或切换其他模型。",
            ),
            (
                Some("google"),
                "HTTP 404 Not Found: model_not_found",
                "Google 所选模型不可用，请切换其他模型或检查「设置 · 提供商」配置。",
            ),
            (
                Some("qwen"),
                "HTTP 400: maximum context length exceeded (context_length_exceeded)",
                "Qwen 上下文长度超出上限，请执行 /compact 压缩对话或新建对话后重试。",
            ),
            (
                Some("moonshot"),
                "HTTP 504 Gateway Timeout: request timed out",
                "Moonshot AI 响应超时，请检查网络后重新发送。",
            ),
            (
                Some("minimax"),
                "HTTP 502 Bad Gateway",
                "MiniMax 服务响应异常，请检查网络后重新发送。",
            ),
        ];
        for (prov, raw_err, expected_headline) in cases {
            let pres = format_assistant_error(prov, raw_err);
            assert_eq!(pres.headline, expected_headline, "raw_err={raw_err}");
            assert!(!pres.headline.contains('\u{FF01}'));
        }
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
    fn retry_presentation_shows_countdown_in_flight_redacted_detail_and_brand_name() {
        let waiting = AutoRetryState {
            attempt: 1,
            max_attempts: 3,
            delay_ms: 4000,
            error_message: "HTTP 429: Resource exhausted Authorization: Bearer secret_retry_tok"
                .to_owned(),
            provider: Some("google-vertex".to_owned()),
            scheduled_at_ms: 10_000,
            in_flight: false,
        };
        let p_wait = format_assistant_error_with_retry(
            Some("google-vertex"),
            "HTTP 429: Resource exhausted Authorization: Bearer secret_retry_tok",
            Some(&waiting),
            11_200,
        );
        assert_eq!(
            p_wait.headline,
            "Google Vertex AI 请求过于频繁，将在 3s 后自动重试（第 1/3 次）。"
        );
        assert_eq!(
            p_wait.raw_detail.as_deref(),
            Some("HTTP 429: Resource exhausted Authorization: Bearer [已隐藏]")
        );
        assert_eq!(waiting.progress_badge(), "自动重试 1/3");

        let mut in_flight = waiting.clone();
        in_flight.in_flight = true;
        let p_fly = format_assistant_error_with_retry(None, "", Some(&in_flight), 15_000);
        assert_eq!(
            p_fly.headline,
            "Google Vertex AI 请求过于频繁，正在自动重试（第 1/3 次）。"
        );
        assert_eq!(
            p_fly.raw_detail.as_deref(),
            Some("HTTP 429: Resource exhausted Authorization: Bearer [已隐藏]")
        );

        let settled = format_assistant_error(Some("google-vertex"), "HTTP 429: Resource exhausted");
        assert_eq!(
            settled.headline,
            "Google Vertex AI 请求过于频繁，请稍后重试或切换其他模型。"
        );
    }

    #[test]
    fn redacts_url_userinfo_with_commas_semicolon_query_and_parameterized_auth_and_quoted_cookies()
    {
        let raw = concat!(
            "GET https://alice:pa,ss@example.test/api?ticket=abc;DEF123&ok=1 ",
            "normal=https://plain.example.test/docs?page=2\n",
            "Authorization: OAuth oauth_token=\"tok_secret_1\", oauth_signature=\"sig_secret_2\"\n",
            "Authorization: Digest username=\"alice\", realm=\"r\", response=\"opaque_digest_3\"\n",
            "Authorization: Bearer bearer_ctrl_4\n",
            "Cookie: session=\"opaque cookie value\"; theme=dark; prefs=\"a b\"\n",
        );
        let redacted = redact_error_detail(raw);
        for leaked in [
            "alice",
            "pa,ss",
            "abc",
            "DEF123",
            "tok_secret_1",
            "sig_secret_2",
            "opaque_digest_3",
            "bearer_ctrl_4",
            "opaque cookie value",
            "theme=dark",
            "a b",
        ] {
            assert!(
                !redacted.contains(leaked),
                "leaked `{leaked}` in:\n{redacted}"
            );
        }
        assert!(redacted.contains("https://[已隐藏]@example.test/api?ticket=[已隐藏]&ok=1"));
        assert!(redacted.contains("https://plain.example.test/docs?page=2"));
        assert!(redacted.contains("Authorization: OAuth [已隐藏]"));
        assert!(redacted.contains("Authorization: Digest [已隐藏]"));
        assert!(redacted.contains("Authorization: Bearer [已隐藏]"));
        assert!(redacted.contains("Cookie: [已隐藏]"));
    }

    #[test]
    fn redacts_url_userinfo_with_parens_and_multiline_json_secrets() {
        let raw = concat!(
            "proxy failed: https://user:abc)def@example.com/v1 ",
            "(https://bob:pw123@example.org/test)\n",
            "{\n  \"api_key\":\n    \"opaque-multiline-secret\",\n  \"token\"\n  :\n  \"tok-multiline-2\"\n}",
        );
        let redacted = redact_error_detail(raw);
        for leaked in [
            "user",
            "abc)def",
            "bob",
            "pw123",
            "opaque-multiline-secret",
            "tok-multiline-2",
        ] {
            assert!(
                !redacted.contains(leaked),
                "leaked `{leaked}` in:\n{redacted}"
            );
        }
        assert!(redacted.contains("https://[已隐藏]@example.com/v1"));
        assert!(redacted.contains("(https://[已隐藏]@example.org/test)"));
        assert!(redacted.contains("\"api_key\":\n    \"[已隐藏]\""));
        assert!(redacted.contains("\"token\"\n  :\n  \"[已隐藏]\""));
    }

    #[test]
    fn redacts_dot_joined_embedded_jwt_and_scales_linearly_on_long_eyj_runs() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjMifQ.sig_part_abc";
        let dot_joined = format!("prefix eyJ.bad.{jwt} middle eyJ.bad.{jwt}.tail end {jwt}.");
        let redacted = redact_error_detail(&dot_joined);
        assert!(
            !redacted.contains("eyJhbGciOiJIUzI1NiJ9") && !redacted.contains("sig_part_abc"),
            "embedded JWT leaked in: {redacted}"
        );
        assert_eq!(
            redacted,
            "prefix eyJ.bad.[已隐藏] middle eyJ.bad.[已隐藏].tail end [已隐藏]."
        );

        let long_probe = format!("{} bad", "eyJ.".repeat(20_000));
        let started = std::time::Instant::now();
        let out = super::redact_bare_jwts(long_probe);
        assert!(
            started.elapsed().as_millis() < 500,
            "expected linear bare-JWT scan, took {:?}",
            started.elapsed()
        );
        assert!(out.ends_with("[已隐藏]. bad"));

        let no_match_probe = format!("{}x.y", "eyJ.bad.".repeat(10_000));
        let started_no_match = std::time::Instant::now();
        let out_no_match = super::redact_bare_jwts(no_match_probe.clone());
        assert!(
            started_no_match.elapsed().as_millis() < 500,
            "expected linear non-matching scan, took {:?}",
            started_no_match.elapsed()
        );
        assert_eq!(out_no_match, no_match_probe);
    }
}
