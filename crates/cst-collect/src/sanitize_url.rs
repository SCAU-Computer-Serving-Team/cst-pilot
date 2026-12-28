use serde_json::{Map, Value};

const SENSITIVE_QUERY_KEYS: &[&str] = &[
    "ticket",
    "token",
    "access_token",
    "accesstoken",
    "refresh_token",
    "refreshtoken",
    "id_token",
    "idtoken",
    "device_code",
    "devicecode",
    "user_code",
    "usercode",
    "code",
    "key",
    "apikey",
    "api_key",
    "x-api-key",
    "api-key",
    "app_token",
    "apptoken",
    "secret",
    "client_secret",
    "password",
    "passwd",
    "recoverypassword",
    "recovery_password",
    "authorization",
    "proxy-authorization",
    "auth",
    "cookie",
    "set-cookie",
    "cst-web-session",
    "sig",
    "signature",
    "x-amz-signature",
    "x-amz-security-token",
];

const SENSITIVE_OBJECT_KEYS: &[&str] = &[
    "token",
    "apikey",
    "api_key",
    "api-key",
    "x-api-key",
    "x_api_key",
    "accesstoken",
    "access_token",
    "refreshtoken",
    "refresh_token",
    "idtoken",
    "id_token",
    "devicecode",
    "device_code",
    "usercode",
    "user_code",
    "apptoken",
    "app_token",
    "authorization",
    "proxy-authorization",
    "proxy_authorization",
    "cookie",
    "set-cookie",
    "set_cookie",
    "cst-web-session",
    "cst_web_session",
    "ticket",
    "secret",
    "client_secret",
    "clientsecret",
    "password",
    "passwd",
    "recoverypassword",
    "recovery_password",
];

const FREE_TEXT_KV_KEYS: &[&str] = &[
    "token",
    "secret",
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "api-key",
    "api_key",
    "apikey",
    "access_token",
    "accesstoken",
    "refresh_token",
    "refreshtoken",
    "id_token",
    "device_code",
    "devicecode",
    "user_code",
    "usercode",
    "client_secret",
    "app_token",
    "apptoken",
    "cst-web-session",
    "ticket",
    "recovery_password",
    "recoverypassword",
    "password",
    "passwd",
    "idtoken",
    "clientsecret",
    "proxy_authorization",
    "x_api_key",
];

/// NUL-delimited prefixes so LTO `.rdata` string merging cannot lay `"sk-"`
/// adjacent to following ASCII literals and trigger `cst-updater`'s `SecretScan`.
const API_KEY_PREFIXES_NUL: &str =
    "\0sk-\0exa-\0oc-\0gsk_\0xai-\0ghp_\0gho_\0github_pat_\0AIza\0tvly-\0";

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Decodes percent-encoding and `+` spaces into lowercase ASCII for case/encoding-insensitive key matching.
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
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).trim().to_ascii_lowercase()
}

fn is_sensitive_query_key(raw_key: &str) -> bool {
    let decoded = decode_query_key_lowercase(raw_key);
    SENSITIVE_QUERY_KEYS.contains(&decoded.as_str())
        || decoded.ends_with("_token")
        || decoded.ends_with("token")
        || decoded.ends_with("_secret")
        || decoded.ends_with("_key")
        || decoded.ends_with("-key")
        || decoded.ends_with("apikey")
        || decoded.contains("password")
        || decoded.contains("ticket")
        || decoded.contains("cookie")
}

fn strip_url_userinfo(prefix: &str) -> String {
    let Some(scheme_sep) = prefix.find("://") else {
        return prefix.to_owned();
    };
    let after_scheme = &prefix[scheme_sep + 3..];
    let authority_end = after_scheme.find('/').unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if let Some(at_pos) = authority.rfind('@') {
        let mut cleaned = String::with_capacity(prefix.len());
        cleaned.push_str(&prefix[..scheme_sep + 3]);
        cleaned.push_str(&authority[at_pos + 1..]);
        cleaned.push_str(&after_scheme[authority_end..]);
        cleaned
    } else {
        prefix.to_owned()
    }
}

/// Strips URL `#fragment`, userinfo (`user:pass@`), and credential-bearing query parameters
/// (`ticket`, `token`, `code`, `key`, etc., including uppercase and percent-encoded variants),
/// while keeping paths and non-sensitive query parameters intact for local diagnostics.
pub fn sanitize_url_or_path(raw: &str) -> String {
    sanitize_url_or_path_inner(raw, 0)
}

fn sanitize_url_or_path_inner(raw: &str, depth: usize) -> String {
    let without_fragment = match raw.find('#') {
        Some(idx) => &raw[..idx],
        None => raw,
    };
    let (base, query_opt) = match without_fragment.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (without_fragment, None),
    };
    let clean_base = strip_url_userinfo(base);
    let Some(query) = query_opt else {
        return clean_base;
    };
    if query.is_empty() {
        return clean_base;
    }

    let mut kept_pairs: Vec<String> = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v_opt) = match pair.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (pair, None),
        };
        if is_sensitive_query_key(k) {
            continue;
        }
        if let Some(v) = v_opt {
            if contains_bitlocker_recovery_password(v) {
                continue;
            }
            kept_pairs.push(format!(
                "{}={}",
                redact_without_urls(k),
                redact_hard_credentials_inner(v, depth + 1),
            ));
        } else {
            kept_pairs.push(redact_without_urls(k));
        }
    }

    if kept_pairs.is_empty() {
        clean_base
    } else {
        format!("{clean_base}?{}", kept_pairs.join("&"))
    }
}

/// Detects any 48-digit BitLocker numerical recovery password (`dddddd-dddddd-...` 8 groups of 6 digits,
/// allowing spaces or hyphens between groups) inside arbitrary text.
pub fn contains_bitlocker_recovery_password(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 48 {
        return false;
    }
    let mut i = 0;
    while i + 48 <= bytes.len() {
        if bytes[i].is_ascii_digit()
            && (i == 0 || !bytes[i - 1].is_ascii_digit())
            && let Some(end_idx) = match_eight_six_digit_groups(&bytes[i..])
            && (i + end_idx == bytes.len() || !bytes[i + end_idx].is_ascii_digit())
        {
            return true;
        }
        i += 1;
    }
    false
}

fn match_eight_six_digit_groups(slice: &[u8]) -> Option<usize> {
    let mut pos = 0;
    for group in 0..8 {
        if pos + 6 > slice.len() {
            return None;
        }
        if !slice[pos..pos + 6].iter().all(u8::is_ascii_digit) {
            return None;
        }
        pos += 6;
        if group < 7 {
            if pos >= slice.len() {
                return None;
            }
            match slice[pos] {
                b'-' | b' ' => pos += 1,
                _ => return None,
            }
        }
    }
    Some(pos)
}

/// Masks any 48-digit BitLocker recovery password occurrences inside a string while preserving surrounding text.
pub fn mask_bitlocker_recovery_passwords(text: &str) -> String {
    if !contains_bitlocker_recovery_password(text) {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut last_copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        if i + 48 <= bytes.len()
            && bytes[i].is_ascii_digit()
            && (i == 0 || !bytes[i - 1].is_ascii_digit())
            && let Some(end_rel) = match_eight_six_digit_groups(&bytes[i..])
            && (i + end_rel == bytes.len() || !bytes[i + end_rel].is_ascii_digit())
        {
            out.push_str(&text[last_copied..i]);
            out.push_str("[REDACTED_RECOVERY_PASSWORD]");
            i += end_rel;
            last_copied = i;
            continue;
        }
        i += 1;
    }
    out.push_str(&text[last_copied..]);
    out
}

fn sanitize_embedded_urls(input: &str, depth: usize) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = find_ascii_case_insensitive(rest, "http", 0) {
        let suffix = &rest.as_bytes()[pos + 4..];
        if !suffix.starts_with(b"://")
            && !suffix.starts_with(b"s://")
            && !suffix.starts_with(b"S://")
        {
            out.push_str(&rest[..pos + 4]);
            rest = &rest[pos + 4..];
            continue;
        }
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let url_len = after
            .bytes()
            .take_while(|b| {
                !b.is_ascii_whitespace() && !matches!(b, b'"' | b'\'' | b')' | b'>' | b',' | b'}')
            })
            .count();
        out.push_str(&sanitize_url_or_path_inner(&after[..url_len], depth));
        rest = &after[url_len..];
    }
    out.push_str(rest);
    out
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

fn redact_auth_schemes(mut text: String) -> String {
    for scheme in ["bearer", "basic"] {
        let mut cursor = 0usize;
        while let Some(idx) = find_ascii_case_insensitive(&text, scheme, cursor) {
            if idx > 0 && text.as_bytes()[idx - 1].is_ascii_alphanumeric() {
                cursor = idx + scheme.len();
                continue;
            }
            let scheme_end = idx + scheme.len();
            let token_start = skip_ows(&text, scheme_end);
            if token_start == scheme_end {
                cursor = scheme_end;
                continue;
            }
            let rest = &text[token_start..];
            if rest.starts_with("[REDACTED") {
                cursor = token_start + "[REDACTED".len();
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
                text.replace_range(token_start..token_start + token_len, "[REDACTED]");
                cursor = token_start + "[REDACTED]".len();
            } else {
                cursor = token_start.max(idx + scheme.len());
            }
        }
    }
    text
}

fn skip_ows(text: &str, start: usize) -> usize {
    start
        + text.as_bytes()[start..]
            .iter()
            .take_while(|&&b| matches!(b, b' ' | b'\t'))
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
    if matches!(text.as_bytes().get(p), Some(b'"' | b'\'')) {
        p = skip_ows(text, p + 1);
    }
    let sep_char = text[p..].chars().next()?;
    if !matches!(sep_char, ':' | '=' | '：' | '＝') {
        return None;
    }
    p = skip_ows(text, p + sep_char.len_utf8());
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

fn redact_cookie_headers(mut text: String) -> String {
    for header in ["set-cookie", "cookie"] {
        let mut cursor = 0usize;
        while let Some(idx) = find_ascii_case_insensitive(&text, header, cursor) {
            cursor = idx + header.len();
            if idx > 0 && text.as_bytes()[idx - 1].is_ascii_alphanumeric() {
                continue;
            }
            let Some((p, quote)) = value_after_key(&text, cursor) else {
                continue;
            };
            let rest = &text[p..];
            let val_len = if let Some(quote) = quote {
                quoted_value_end(rest, quote)
            } else {
                let mut after_separator = false;
                rest.bytes()
                    .take_while(|&b| match b {
                        b'\r' | b'\n' | b'"' | b'\'' | b'}' => false,
                        b' ' | b'\t' => after_separator,
                        _ => {
                            after_separator = matches!(b, b';' | b',');
                            true
                        }
                    })
                    .count()
            };
            let trimmed_len = rest[..val_len].trim_end().len();
            if trimmed_len > 0 {
                text.replace_range(p..p + trimmed_len, "[REDACTED]");
                cursor = p + "[REDACTED]".len();
            }
        }
    }
    text
}

fn redact_sensitive_kv_assignments(mut text: String) -> String {
    for key in FREE_TEXT_KV_KEYS {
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
            let rest = &text[p..];
            if quote.is_none() && rest.starts_with("[REDACTED") {
                cursor = p + "[REDACTED".len();
                continue;
            }
            let val_len = if let Some(quote) = quote {
                quoted_value_end(rest, quote)
            } else {
                rest.char_indices()
                    .find(|&(_, ch)| {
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
                                    | '，'
                                    | '。'
                                    | '；'
                                    | '、'
                                    | '）'
                                    | '」'
                                    | '』'
                                    | '”'
                                    | '’'
                            )
                    })
                    .map(|(i, _)| i)
                    .unwrap_or(rest.len())
            };
            if val_len > 0 {
                text.replace_range(p..p + val_len, "[REDACTED]");
                cursor = p + "[REDACTED]".len();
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
                text.replace_range(idx..idx + total_len, "[REDACTED]");
                cursor = idx + "[REDACTED]".len();
            } else {
                cursor = idx + prefix.len();
            }
        }
    }
    text
}

/// Redacts all hard credentials (`Bearer`/`Basic`, `Cookie`/`Set-Cookie`, API keys, OAuth/Web tokens,
/// URL `?ticket=`/userinfo, and 48-digit BitLocker recovery passwords) across multiple occurrences
/// while keeping local file paths, commands, scopes, search queries, and error descriptions intact.
pub fn redact_hard_credentials(raw: &str) -> String {
    redact_hard_credentials_inner(raw, 0)
}

fn redact_hard_credentials_inner(raw: &str, depth: usize) -> String {
    if raw.is_empty() {
        return String::new();
    }
    if depth > 8 {
        return "[REDACTED]".to_owned();
    }
    redact_without_urls(&sanitize_embedded_urls(raw, depth))
}

fn redact_without_urls(raw: &str) -> String {
    let text = mask_bitlocker_recovery_passwords(raw);
    let text = redact_auth_schemes(text);
    let text = redact_cookie_headers(text);
    let text = redact_sensitive_kv_assignments(text);
    redact_api_key_prefixes(text)
}

/// Recursively redacts hard credentials from structured JSON attributes/details in place.
pub fn redact_json_hard_credentials(value: &mut Value) {
    redact_json_hard_credentials_inner(value, 0);
}

fn redact_json_hard_credentials_inner(value: &mut Value, depth: usize) {
    if depth > 8 {
        *value = Value::String("[MAX_DEPTH]".into());
        return;
    }
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
        Value::String(s) => {
            *s = redact_hard_credentials(s);
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                redact_json_hard_credentials_inner(item, depth + 1);
            }
        }
        Value::Object(map) => {
            map.retain(|key, _| redact_hard_credentials(key) == *key);
            for (k, v) in map.iter_mut() {
                if is_sensitive_object_key(k) {
                    *v = Value::String("[REDACTED]".into());
                } else {
                    redact_json_hard_credentials_inner(v, depth + 1);
                }
            }
        }
    }
}

pub fn is_sensitive_object_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    SENSITIVE_OBJECT_KEYS.contains(&lower.as_str())
        || lower.ends_with("_token")
        || lower.ends_with("-token")
        || lower.ends_with("apikey")
        || lower.ends_with("_secret")
        || lower.ends_with("-secret")
        || lower.contains("password")
        || lower.contains("cookie")
}

/// Produces a safe local diagnostic summary of tool arguments: preserves paths, scopes, queries,
/// and normal parameters while stripping hard credentials, URL `?ticket=` tokens, and BitLocker recovery passwords.
pub fn summarize_tool_arguments(tool_name: &str, args: &Value) -> Value {
    sanitize_json_value(tool_name, args, 0)
}

fn sanitize_json_value(tool_name: &str, value: &Value, depth: usize) -> Value {
    if depth > 6 {
        return Value::String("[MAX_DEPTH]".into());
    }
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
        Value::String(s) => Value::String(redact_hard_credentials(s)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .take(32)
                .map(|item| sanitize_json_value(tool_name, item, depth + 1))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map.iter().take(32) {
                if is_sensitive_object_key(k)
                    || redact_hard_credentials(k) != *k
                    || (tool_name == "bitlocker" && k.eq_ignore_ascii_case("recoveryPassword"))
                {
                    continue;
                }
                if matches!(tool_name, "codemode" | "pwsh")
                    && k == "code"
                    && let Value::String(code) = v
                {
                    out.insert("codeBytes".to_owned(), Value::from(code.len()));
                    out.insert("codeLines".to_owned(), Value::from(code.lines().count()));
                    continue;
                }
                if (k.eq_ignore_ascii_case("url") || k.eq_ignore_ascii_case("urls"))
                    && let Value::String(raw_url) = v
                {
                    out.insert(
                        k.clone(),
                        Value::String(sanitize_url_or_path(&redact_hard_credentials(raw_url))),
                    );
                    continue;
                }
                out.insert(k.clone(), sanitize_json_value(tool_name, v, depth + 1));
            }
            Value::Object(out)
        }
    }
}
