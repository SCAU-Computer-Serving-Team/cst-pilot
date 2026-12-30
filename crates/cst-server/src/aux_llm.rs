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

/// Replacement token mandated by `DESIGN.md §5` for redacted credentials in user-facing error text.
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

/// Maps a provider ID or configured display name into its canonical brand display name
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
    if raw
        .chars()
        .any(|c| c.is_ascii_uppercase() || !c.is_ascii() || c.is_whitespace())
    {
        return raw.to_owned();
    }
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

/// Resolves a provider's user-facing display name from the runtime catalog (honoring configured
/// custom display names) and normalizes built-in IDs to standard brand names.
pub fn resolve_provider_display_name(runtime: &ModelRuntime, provider_id: &str) -> String {
    let trimmed = provider_id.trim();
    if trimmed.is_empty() {
        return "提供商".to_owned();
    }
    if trimmed.eq_ignore_ascii_case("cstoa") || trimmed.eq_ignore_ascii_case("cstoa-api") {
        return "CSTOA".to_owned();
    }
    if let Some(provider) = runtime.models().get_provider(trimmed) {
        let configured = provider.name().trim();
        if !configured.is_empty() {
            return format_provider_display_name(Some(configured));
        }
    }
    format_provider_display_name(Some(trimmed))
}

fn is_cstoa_label(provider_label: Option<&str>) -> bool {
    provider_label.map(str::trim).is_some_and(|s| {
        s.eq_ignore_ascii_case("cstoa")
            || s.eq_ignore_ascii_case("cstoa-api")
            || s.eq_ignore_ascii_case("cstoa api")
    })
}

/// Replaces Chinese exclamation marks (`！`) with periods (`。`) without introducing duplicates,
/// enforcing `DESIGN.md §5` calm tone rules.
pub fn strip_chinese_exclamations(input: &str) -> String {
    if !input.contains('\u{FF01}') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if ch == '\u{FF01}' {
            let prev = out.chars().next_back();
            if !matches!(prev, Some('。' | '？' | '；' | '，' | '.' | '?' | ';')) {
                out.push('。');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Redacts credentials (`?ticket=`, `&ticket=`, `appToken`, `Bearer`, `Basic`, `api_key`, `apiKey`,
/// `x-api-key`, `Authorization` headers, cookies, JWTs, BitLocker recovery passwords) into `[已隐藏]`
/// and removes Chinese exclamation marks before surfacing any error reason to callers.
pub fn sanitize_error_text(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let redacted = redact_error_credentials(raw);
    strip_chinese_exclamations(&redacted)
}

fn redact_error_credentials(raw: &str) -> String {
    let text = cst_collect::mask_bitlocker_recovery_passwords(raw)
        .replace("[REDACTED_RECOVERY_PASSWORD]", REDACTED_PLACEHOLDER);
    let text = redact_url_userinfo(text);
    let text = redact_query_ticket_and_creds(text);
    let text = redact_authorization_header_values(text);
    let text = redact_auth_schemes(text);
    let text = redact_cookie_headers(text);
    let text = redact_sensitive_kv_assignments(text);
    let text = redact_extra_credentials(&text).replace("[REDACTED]", REDACTED_PLACEHOLDER);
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
                | '\u{FF01}'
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
                | '\u{FF01}'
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
                    | '\u{FF01}'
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
            '\r' | '\n'
                | '}'
                | ']'
                | '，'
                | '。'
                | '；'
                | '、'
                | '）'
                | '」'
                | '”'
                | '\u{FF01}'
                | '？'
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

fn redact_query_ticket_and_creds(mut text: String) -> String {
    let mut cursor = 0usize;
    while cursor < text.len() {
        let Some(rel) = text[cursor..].find(['?', '&', '#']) else {
            break;
        };
        let key_start = cursor + rel + 1;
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

fn find_ascii_ci(haystack: &str, needle_lower: &str, from: usize) -> Option<usize> {
    let hb = haystack.as_bytes();
    let nb = needle_lower.as_bytes();
    if nb.is_empty() || from + nb.len() > hb.len() {
        return None;
    }
    (from..=hb.len() - nb.len()).find(|&idx| {
        hb[idx..idx + nb.len()].eq_ignore_ascii_case(nb) && haystack.is_char_boundary(idx)
    })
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

fn redact_authorization_header_values(mut text: String) -> String {
    for header in [
        "proxy-authorization",
        "proxy_authorization",
        "authorization",
    ] {
        let mut cursor = 0usize;
        while let Some(idx) = find_ascii_ci(&text, header, cursor) {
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
                let val_len = if is_header_boundary(&text, idx) {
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
                                    | '\u{FF01}'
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

fn redact_auth_schemes(mut text: String) -> String {
    for scheme in ["bearer", "basic"] {
        let mut cursor = 0usize;
        while let Some(idx) = find_ascii_ci(&text, scheme, cursor) {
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
        while let Some(idx) = find_ascii_ci(&text, header, cursor) {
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
            while let Some(idx) = find_ascii_ci(&text, key, cursor) {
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

impl AuxLlmError {
    pub fn new(kind: AuxLlmErrorKind, raw_message: impl Into<String>) -> Self {
        Self {
            kind,
            raw_message: sanitize_error_text(&raw_message.into()),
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

    /// Standard Chinese user-facing error message conforming to `DESIGN.md §5`.
    pub fn user_facing_reason(&self) -> String {
        self.user_facing_reason_with_provider(None)
    }

    pub fn user_facing_reason_with_provider(&self, provider_label: Option<&str>) -> String {
        let raw_prov = provider_label.map(str::trim).filter(|s| !s.is_empty());
        let prov = format_provider_display_name(raw_prov);
        match self.kind {
            AuxLlmErrorKind::Auth => {
                format!("{prov} 凭据无效或已过期，请在「设置 · 提供商」更新后重试。")
            }
            AuxLlmErrorKind::RateLimited => {
                format!("{prov} 请求过于频繁，请稍后重试或切换其他模型。")
            }
            AuxLlmErrorKind::Timeout => {
                format!("{prov} 响应超时，请检查网络后重试。")
            }
            AuxLlmErrorKind::Cancelled => "已取消本次生成。".to_owned(),
            AuxLlmErrorKind::ModelUnavailable => {
                let sanitized = sanitize_error_text(self.raw_message.trim());
                if sanitized.is_empty() {
                    format!("{prov} 所选模型不可用，请切换其他模型或检查「设置 · 提供商」配置。")
                } else {
                    sanitized
                }
            }
            AuxLlmErrorKind::Provider => {
                let detail = sanitize_error_text(&self.raw_message);
                if is_balance_error(&detail) {
                    if is_cstoa_label(raw_prov) {
                        format!("{prov} 积分不足，请补充积分或切换其他模型。")
                    } else if raw_prov.is_some() {
                        format!("{prov} 账户余额不足，请充值或切换其他模型。")
                    } else {
                        format!("{prov} 余额或积分不足，请充值或切换其他模型。")
                    }
                } else if is_model_not_found_error(&detail) {
                    format!("{prov} 所选模型不可用，请切换其他模型或检查「设置 · 提供商」配置。")
                } else if is_context_overflow_error(&detail) {
                    format!("{prov} 上下文长度超出上限，请缩短对话内容或切换其他模型。")
                } else if is_timeout_error(&detail) {
                    format!("{prov} 响应超时，请检查网络后重试。")
                } else {
                    format!("{prov} 服务响应异常，请检查网络后重试。")
                }
            }
        }
    }
}

impl std::fmt::Display for AuxLlmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.raw_message.is_empty() {
            f.write_str(&self.user_facing_reason())
        } else {
            f.write_str(&sanitize_error_text(&self.raw_message))
        }
    }
}

impl std::error::Error for AuxLlmError {}

fn has_ascii_word(lower: &str, target: &str) -> bool {
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word == target)
}

pub fn is_auth_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("cstoa_login_required")
        || has_ascii_word(&lower, "401")
        || has_ascii_word(&lower, "403")
        || lower.contains("unauthorized")
        || lower.contains("invalid api key")
        || lower.contains("invalid_api_key")
        || lower.contains("authentication failed")
        || lower.contains("authentication_failed")
        || lower.contains("authentication error")
        || msg.contains("登录状态已失效")
        || msg.contains("登录已失效")
        || msg.contains("凭据无效")
}

pub fn is_rate_limit_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    has_ascii_word(&lower, "429")
        || lower.contains("rate limit")
        || lower.contains("rate_limit")
        || lower.contains("ratelimit")
        || lower.contains("too many requests")
        || lower.contains("too_many_requests")
        || lower.contains("resource exhausted")
        || lower.contains("resource_exhausted")
        || lower.contains("resourceexhausted")
        || msg.contains("请求过于频繁")
        || msg.contains("限流")
}

fn is_balance_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    has_ascii_word(&lower, "402")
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
        || msg.contains("余额不足")
        || msg.contains("积分不足")
        || msg.contains("欠费")
}

fn is_model_not_found_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    has_ascii_word(&lower, "404")
        || lower.contains("model_not_found")
        || lower.contains("model not found")
        || lower.contains("unknown model")
        || lower.contains("model is not available")
        || lower.contains("model_unavailable")
        || lower.contains("not_found_error")
        || lower.contains("does not exist")
        || msg.contains("模型不存在")
        || msg.contains("模型不可用")
}

fn is_context_overflow_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    has_ascii_word(&lower, "413")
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
        || msg.contains("上下文超限")
        || msg.contains("上下文长度")
        || msg.contains("超出上下文")
        || msg.contains("对话过长")
}

fn is_timeout_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    has_ascii_word(&lower, "408")
        || has_ascii_word(&lower, "504")
        || lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("time out")
        || lower.contains("deadline exceeded")
        || lower.contains("deadline_exceeded")
        || lower.contains("etimedout")
        || msg.contains("响应超时")
        || msg.contains("请求超时")
        || msg.contains("连接超时")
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
    let prov = resolve_provider_display_name(runtime, provider);
    let Some(model) = runtime.get_model(provider, model_id) else {
        let msg = if is_explicit {
            format!("{prov} 指定的自动命名模型不可用，请在「设置 · 常规」重新选择。")
        } else {
            format!("{prov} 默认模型不可用，请在「设置 · 模型偏好」重新选择。")
        };
        return Err(AuxLlmError::model_unavailable(msg));
    };
    if unavailable.contains(provider) || !runtime.has_configured_auth(provider) {
        return Err(AuxLlmError::auth(format!(
            "{prov} 凭据无效或已过期，请在「设置 · 提供商」更新后重试。"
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
        let sanitized = sanitize_error_text(err_text);
        if is_auth_error(&sanitized) {
            return Err(AuxLlmError::auth(sanitized));
        }
        if is_rate_limit_error(&sanitized) {
            return Err(AuxLlmError::rate_limited(sanitized));
        }
        if is_timeout_error(&sanitized) {
            return Err(AuxLlmError::new(AuxLlmErrorKind::Timeout, sanitized));
        }
        return Err(AuxLlmError::provider(sanitized));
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
    fn classifies_auth_and_rate_limit_errors_with_word_boundaries() {
        assert!(is_auth_error("cstoa_login_required: 登录状态已失效"));
        assert!(is_auth_error("HTTP 401 Unauthorized"));
        assert!(is_rate_limit_error("HTTP 429 Too Many Requests"));
        assert!(is_rate_limit_error("ResourceExhausted trace=abc403xyz"));
        assert!(!is_auth_error("ResourceExhausted trace=abc403xyz"));
        assert!(!is_rate_limit_error("upstream trace=abc429xyz"));
        assert!(!is_auth_error("connection reset by peer"));
    }

    #[test]
    fn formats_brand_names_and_design_compliant_error_reasons() {
        assert_eq!(
            AuxLlmError::auth("401 unauthorized")
                .user_facing_reason_with_provider(Some("deepseek")),
            "DeepSeek 凭据无效或已过期，请在「设置 · 提供商」更新后重试。"
        );
        assert_eq!(
            AuxLlmError::rate_limited("HTTP 429")
                .user_facing_reason_with_provider(Some("deepseek")),
            "DeepSeek 请求过于频繁，请稍后重试或切换其他模型。"
        );
        assert_eq!(
            AuxLlmError::timeout().user_facing_reason_with_provider(Some("openai")),
            "OpenAI 响应超时，请检查网络后重试。"
        );
        assert_eq!(
            AuxLlmError::provider("HTTP 502 Bad Gateway")
                .user_facing_reason_with_provider(Some("anthropic")),
            "Anthropic 服务响应异常，请检查网络后重试。"
        );
        assert_eq!(
            AuxLlmError::provider("HTTP 402 insufficient credits")
                .user_facing_reason_with_provider(Some("cstoa")),
            "CSTOA 积分不足，请补充积分或切换其他模型。"
        );
        assert_eq!(
            AuxLlmError::provider("HTTP 402 Insufficient Balance")
                .user_facing_reason_with_provider(Some("deepseek")),
            "DeepSeek 账户余额不足，请充值或切换其他模型。"
        );
        assert_eq!(
            AuxLlmError::provider("HTTP 404 model_not_found")
                .user_facing_reason_with_provider(Some("google")),
            "Google 所选模型不可用，请切换其他模型或检查「设置 · 提供商」配置。"
        );
        assert_eq!(
            AuxLlmError::provider("context_length_exceeded")
                .user_facing_reason_with_provider(Some("qwen")),
            "Qwen 上下文长度超出上限，请缩短对话内容或切换其他模型。"
        );
        assert_eq!(
            AuxLlmError::provider("500").user_facing_reason_with_provider(Some("公司内网网关")),
            "公司内网网关 服务响应异常，请检查网络后重试。"
        );
        assert_eq!(
            AuxLlmError::provider("500").user_facing_reason_with_provider(None),
            "提供商 服务响应异常，请检查网络后重试。"
        );
    }

    #[test]
    fn sanitizes_credentials_and_chinese_exclamations_in_error_reasons() {
        let raw_with_bang = format!(
            "配置异常：https://127.0.0.1:8080/?ticket=tkt_secret_1&appToken=app_secret_2 Authorization: Bearer bearer_secret_3 x-api-key: key_secret_4{}",
            '\u{FF01}'
        );
        let err = AuxLlmError::model_unavailable(raw_with_bang);
        let reason = err.user_facing_reason_with_provider(Some("deepseek"));
        for leaked in [
            "tkt_secret_1",
            "app_secret_2",
            "bearer_secret_3",
            "key_secret_4",
        ] {
            assert!(!reason.contains(leaked), "leaked `{leaked}` in {reason}");
        }
        assert!(reason.contains("?ticket=[已隐藏]&appToken=[已隐藏]"));
        assert!(reason.contains("Authorization: Bearer [已隐藏]"));
        assert!(reason.contains("x-api-key: [已隐藏]"));
        assert!(!reason.contains('\u{FF01}'));
        assert!(reason.ends_with('。'));
        assert_eq!(sanitize_error_text(&reason), reason);

        let custom_auth = sanitize_error_text(&format!(
            "Authorization: CustomScheme custom_secret_9{}",
            '\u{FF01}'
        ));
        assert_eq!(custom_auth, "Authorization: [已隐藏]。");
        assert_eq!(sanitize_error_text(&custom_auth), custom_auth);
    }

    #[test]
    fn sanitizes_url_userinfo_with_commas_semicolon_query_and_parameterized_auth_and_quoted_cookies()
     {
        let raw = concat!(
            "GET https://alice:pa,ss@example.test/api?ticket=abc;DEF123&ok=1 ",
            "normal=https://plain.example.test/docs?page=2\n",
            "Authorization: OAuth oauth_token=\"tok_secret_1\", oauth_signature=\"sig_secret_2\"\n",
            "Authorization: Digest username=\"alice\", realm=\"r\", response=\"opaque_digest_3\"\n",
            "Authorization: Bearer bearer_ctrl_4\n",
            "Cookie: session=\"opaque cookie value\"; theme=dark; prefs=\"a b\"\n",
        );
        let sanitized = sanitize_error_text(raw);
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
                !sanitized.contains(leaked),
                "leaked `{leaked}` in:\n{sanitized}"
            );
        }
        assert!(sanitized.contains("https://[已隐藏]@example.test/api?ticket=[已隐藏]&ok=1"));
        assert!(sanitized.contains("https://plain.example.test/docs?page=2"));
        assert!(sanitized.contains("Authorization: OAuth [已隐藏]"));
        assert!(sanitized.contains("Authorization: Digest [已隐藏]"));
        assert!(sanitized.contains("Authorization: Bearer [已隐藏]"));
        assert!(sanitized.contains("Cookie: [已隐藏]"));
    }

    #[test]
    fn sanitizes_url_userinfo_with_parens_and_multiline_json_secrets() {
        let raw = concat!(
            "proxy failed: https://user:abc)def@example.com/v1 ",
            "(https://bob:pw123@example.org/test)\n",
            "{\n  \"api_key\":\n    \"opaque-multiline-secret\",\n  \"token\"\n  :\n  \"tok-multiline-2\"\n}",
        );
        let sanitized = sanitize_error_text(raw);
        for leaked in [
            "user",
            "abc)def",
            "bob",
            "pw123",
            "opaque-multiline-secret",
            "tok-multiline-2",
        ] {
            assert!(
                !sanitized.contains(leaked),
                "leaked `{leaked}` in:\n{sanitized}"
            );
        }
        assert!(sanitized.contains("https://[已隐藏]@example.com/v1"));
        assert!(sanitized.contains("(https://[已隐藏]@example.org/test)"));
        assert!(sanitized.contains("\"api_key\":\n    \"[已隐藏]\""));
        assert!(sanitized.contains("\"token\"\n  :\n  \"[已隐藏]\""));
    }
}
