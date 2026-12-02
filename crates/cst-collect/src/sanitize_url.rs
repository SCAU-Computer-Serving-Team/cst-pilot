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
    "code",
    "key",
    "apikey",
    "api_key",
    "app_token",
    "apptoken",
    "secret",
    "client_secret",
    "password",
    "passwd",
    "recoverypassword",
    "recovery_password",
    "authorization",
    "auth",
    "cookie",
    "sig",
    "signature",
    "x-amz-signature",
    "x-amz-security-token",
];

const SENSITIVE_OBJECT_KEYS: &[&str] = &[
    "apikey",
    "api_key",
    "accesstoken",
    "access_token",
    "refreshtoken",
    "refresh_token",
    "devicecode",
    "device_code",
    "apptoken",
    "app_token",
    "authorization",
    "cookie",
    "set-cookie",
    "set_cookie",
    "ticket",
    "secret",
    "client_secret",
    "password",
    "recoverypassword",
    "recovery_password",
];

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
        || decoded.ends_with("apikey")
        || decoded.contains("password")
        || decoded.contains("ticket")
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
            kept_pairs.push(format!("{k}={v}"));
        } else {
            kept_pairs.push(k.to_owned());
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

fn is_sensitive_object_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    SENSITIVE_OBJECT_KEYS.contains(&lower.as_str())
        || lower.ends_with("_token")
        || lower.ends_with("apikey")
        || lower.ends_with("_secret")
        || lower.contains("password")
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
        Value::String(s) => {
            let masked = mask_bitlocker_recovery_passwords(s);
            if masked.starts_with("http://") || masked.starts_with("https://") {
                Value::String(sanitize_url_or_path(&masked))
            } else {
                Value::String(masked)
            }
        }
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
                    || (tool_name == "bitlocker" && k.eq_ignore_ascii_case("recoveryPassword"))
                {
                    continue;
                }
                if (k.eq_ignore_ascii_case("url") || k.eq_ignore_ascii_case("urls"))
                    && let Value::String(raw_url) = v
                {
                    out.insert(
                        k.clone(),
                        Value::String(sanitize_url_or_path(&mask_bitlocker_recovery_passwords(
                            raw_url,
                        ))),
                    );
                    continue;
                }
                out.insert(k.clone(), sanitize_json_value(tool_name, v, depth + 1));
            }
            Value::Object(out)
        }
    }
}
