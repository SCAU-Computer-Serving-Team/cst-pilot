#[cfg(windows)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::OnceLock;

use regex::Regex;

pub const MAX_OUTPUT_LINES: usize = 2000;
pub const MAX_OUTPUT_BYTES: usize = 50 * 1024;
pub const REDACTED_SECRET: &str = "[敏感凭据已隐藏]";

/// Resolves the fixed Windows PowerShell 5.1 binary under trusted System32.
pub fn resolve_powershell_51() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let candidate = cst_os::system_directory()
            .ok()?
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        candidate.is_file().then_some(candidate)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Encodes `(key, value)` environment pairs into a case-sorted, double-NUL-terminated
/// UTF-16LE Windows environment block suitable for `CREATE_UNICODE_ENVIRONMENT`.
#[cfg(windows)]
pub(crate) fn encode_windows_env_block(mut entries: Vec<(String, std::ffi::OsString)>) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    entries.sort_by_key(|a| a.0.to_ascii_uppercase());
    let mut block = Vec::new();
    for (k, v) in entries {
        block.extend(k.encode_utf16());
        block.push(b'=' as u16);
        block.extend(v.encode_wide());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

/// Builds a double-NUL-terminated UTF-16LE environment block containing only safe Windows system
/// variables (strips `CST_*`, `PI_*`, proxy settings, and AI/cloud credentials).
#[cfg(windows)]
pub(crate) fn build_sanitized_env_block(system_dir: &Path) -> Vec<u16> {
    const ALLOWED_KEYS: &[&str] = &[
        "ALLUSERSPROFILE",
        "APPDATA",
        "COMMONPROGRAMFILES",
        "COMMONPROGRAMFILES(X86)",
        "COMMONPROGRAMW6432",
        "COMPUTERNAME",
        "DRIVERDATA",
        "HOMEDRIVE",
        "HOMEPATH",
        "LOCALAPPDATA",
        "LOGONSERVER",
        "NUMBER_OF_PROCESSORS",
        "ONEDRIVE",
        "OS",
        "PROCESSOR_ARCHITECTURE",
        "PROCESSOR_IDENTIFIER",
        "PROCESSOR_LEVEL",
        "PROCESSOR_REVISION",
        "PROGRAMDATA",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "PROGRAMW6432",
        "PUBLIC",
        "SYSTEMDRIVE",
        "SYSTEMROOT",
        "TEMP",
        "TMP",
        "USERDOMAIN",
        "USERDOMAIN_ROAMINGPROFILE",
        "USERNAME",
        "USERPROFILE",
        "WINDIR",
    ];

    let mut entries: Vec<(String, std::ffi::OsString)> = std::env::vars_os()
        .filter_map(|(k, v)| {
            let key_str = k.to_str()?;
            let upper = key_str.to_ascii_uppercase();
            if ALLOWED_KEYS.contains(&upper.as_str()) {
                Some((key_str.to_owned(), v))
            } else {
                None
            }
        })
        .collect();
    // An elevated shell must not resolve tools or auto-load modules from the
    // caller's search paths, which can include user-writable directories.
    let ps_dir = system_dir.join("WindowsPowerShell").join("v1.0");
    let mut path = system_dir.as_os_str().to_os_string();
    path.push(";");
    path.push(system_dir.join("Wbem"));
    path.push(";");
    path.push(&ps_dir);
    entries.extend([
        ("PATH".into(), path),
        ("PATHEXT".into(), ".COM;.EXE".into()),
        (
            "PSModulePath".into(),
            ps_dir.join("Modules").into_os_string(),
        ),
        (
            "ComSpec".into(),
            system_dir.join("cmd.exe").into_os_string(),
        ),
    ]);
    encode_windows_env_block(entries)
}

/// Three-stage console byte decoder:
/// 1. Whole-buffer UTF-16LE (BOM or both head & tail pass UTF-16LE heuristic)
/// 2. Strict UTF-8
/// 3. Line-by-line UTF-16LE (consuming `0x0A 0x00` pairs cleanly) -> UTF-8 -> GB18030 fallback
pub fn decode_console_bytes(raw: &[u8]) -> String {
    if raw.is_empty() {
        return String::new();
    }

    if let Some(wide) = raw.strip_prefix(&[0xFF, 0xFE]) {
        let (decoded, _, _) = encoding_rs::UTF_16LE.decode(wide);
        return decoded.replace('\0', "");
    }
    if looks_like_utf16le_whole(raw) {
        let even_len = raw.len() & !1;
        let (decoded, _, _) = encoding_rs::UTF_16LE.decode(&raw[..even_len]);
        return decoded.replace('\0', "");
    }

    let body = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);

    if let Ok(text) = std::str::from_utf8(body) {
        return text.replace('\0', "");
    }

    // Mixed-encoding fallback: split lines while keeping UTF-16LE `0x0A 0x00` pairs together
    // so subsequent UTF-16LE lines never lose 2-byte alignment.
    let mut out = String::with_capacity(body.len());
    let mut start = 0usize;
    while start < body.len() {
        let mut end = match body[start..].iter().position(|&b| b == b'\n') {
            Some(rel) => start + rel + 1,
            None => body.len(),
        };
        if end < body.len() && body[end] == 0 {
            end += 1;
        }
        let chunk = &body[start..end];
        start = end;

        if looks_like_utf16le_slice(chunk) {
            let trimmed = chunk.strip_prefix(&[0xFF, 0xFE]).unwrap_or(chunk);
            let even_len = trimmed.len() & !1;
            let (decoded, _, _) = encoding_rs::UTF_16LE.decode(&trimmed[..even_len]);
            out.push_str(&decoded.replace('\0', ""));
        } else if let Ok(valid) = std::str::from_utf8(chunk) {
            out.push_str(&valid.replace('\0', ""));
        } else {
            let (decoded, _, _) = encoding_rs::GB18030.decode(chunk);
            out.push_str(&decoded.replace('\0', ""));
        }
    }
    out
}

fn looks_like_utf16le_whole(bytes: &[u8]) -> bool {
    if !looks_like_utf16le_slice(bytes) {
        return false;
    }
    if bytes.len() <= 1024 {
        return true;
    }
    looks_like_utf16le_tail(bytes)
}

fn looks_like_utf16le_tail(bytes: &[u8]) -> bool {
    let mut tail_start = bytes.len().saturating_sub(1024);
    tail_start &= !1;
    looks_like_utf16le_slice(&bytes[tail_start..])
}

fn looks_like_utf16le_slice(bytes: &[u8]) -> bool {
    if bytes.len() < 4 {
        return false;
    }
    let sample = &bytes[..bytes.len().min(1024)];
    let mut odd_nuls = 0usize;
    let mut even_nuls = 0usize;
    let mut ascii_nul_pairs = 0usize;
    for (idx, &b) in sample.iter().enumerate() {
        if b == 0 {
            if idx % 2 == 1 {
                odd_nuls += 1;
                let prev = sample[idx - 1];
                if prev == b'\r' || prev == b'\n' || prev == b'\t' || (0x20..=0x7E).contains(&prev)
                {
                    ascii_nul_pairs += 1;
                }
            } else {
                even_nuls += 1;
            }
        }
    }
    // CJK characters like `一` (U+4E00) have an even NUL byte in UTF-16LE, so requiring
    // `odd_nuls > even_nuls` (with >= 2 `<ascii> 0x00` pairs) cleanly distinguishes UTF-16LE
    // from UTF-8/GB18030 (zero NULs) and UTF-16BE (`even_nuls > odd_nuls`).
    ascii_nul_pairs >= 2 && odd_nuls > even_nuls
}

/// Strips PowerShell 5.1 `#< CLIXML` progress/stderr XML noise and normalizes CR/LF.
pub fn normalize_console_output(text: &str, streaming: bool) -> String {
    let stripped = strip_clixml(text, streaming);
    let normalized = stripped.replace("\r\n", "\n");
    let mut lines = Vec::new();
    for raw_line in normalized.split('\n') {
        if raw_line.contains('\r') {
            let final_frame = raw_line
                .split('\r')
                .rev()
                .find(|seg| !seg.trim().is_empty())
                .unwrap_or("");
            lines.push(final_frame);
        } else {
            lines.push(raw_line);
        }
    }
    lines.join("\n").trim_end_matches('\n').to_owned()
}

pub fn strip_clixml(text: &str, streaming: bool) -> String {
    if !text.contains("#< CLIXML") && !text.contains("<Objs Version=\"1.1.0.1\"") {
        return text.to_owned();
    }
    static CLIXML_RE: OnceLock<Regex> = OnceLock::new();
    static STREAM_TAG_RE: OnceLock<Regex> = OnceLock::new();

    let clixml_re = CLIXML_RE.get_or_init(|| {
        Regex::new(r"(?s)(?:#< CLIXML\r?\n?)?<Objs\s+Version=[^>]*>.*?</Objs>\r?\n?")
            .expect("clixml regex")
    });
    let stream_tag_re = STREAM_TAG_RE.get_or_init(|| {
        Regex::new(r#"(?s)<S\s+S="(?:Error|Warning|Verbose|Information)">(.*?)</S>"#)
            .expect("clixml stream regex")
    });

    let mut out = String::with_capacity(text.len());
    let mut last = 0usize;
    for m in clixml_re.find_iter(text) {
        out.push_str(&text[last..m.start()]);
        let block = m.as_str();
        let mut extracted = Vec::new();
        for cap in stream_tag_re.captures_iter(block) {
            if let Some(inner) = cap.get(1) {
                // Decode specific entities BEFORE `&amp;` to prevent double-unescaping.
                let decoded = inner
                    .as_str()
                    .replace("_x000D__x000A_", "\n")
                    .replace("_x000D_", "\r")
                    .replace("_x000A_", "\n")
                    .replace("_x0009_", "\t")
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&quot;", "\"")
                    .replace("&apos;", "'")
                    .replace("&amp;", "&");
                if !decoded.trim().is_empty() {
                    extracted.push(decoded);
                }
            }
        }
        if !extracted.is_empty() {
            out.push_str(&extracted.join(""));
        }
        last = m.end();
    }
    let tail = &text[last..];
    // During streaming, suppress incomplete trailing `#< CLIXML` / `<Objs ...` until closing `</Objs>` arrives.
    if streaming
        && let Some(pos) = tail
            .find("#< CLIXML")
            .or_else(|| tail.find("<Objs Version="))
    {
        out.push_str(&tail[..pos]);
    } else {
        out.push_str(tail);
    }
    out.replace("#< CLIXML\r\n", "").replace("#< CLIXML\n", "")
}

/// Redacts sensitive credentials from both streaming previews and final persisted outputs:
/// - 48-digit BitLocker recovery passwords (reusing `bitlocker::credentials::redact`)
/// - Bearer tokens & common API key prefixes
/// - `password=` / `token=` / `secret=` / `api_key=` (including JSON `"key": "value"` syntax)
/// - `netsh wlan show profile ... key=clear` plaintext Wi-Fi passwords (`Key Content` / `关键内容`)
pub fn redact_output(text: &str, streaming: bool) -> String {
    let mut safe = crate::bitlocker::credentials::redact(text);

    static BEARER_RE: OnceLock<Regex> = OnceLock::new();
    static API_KEY_RE: OnceLock<Regex> = OnceLock::new();
    static KV_SECRET_RE: OnceLock<Regex> = OnceLock::new();
    static WIFI_KEY_RE: OnceLock<Regex> = OnceLock::new();
    static STREAM_TAIL_RE: OnceLock<Regex> = OnceLock::new();

    let bearer_re = BEARER_RE
        .get_or_init(|| Regex::new(r"(?i)\b(Bearer\s+)[A-Za-z0-9._~+/=-]+").expect("bearer regex"));
    safe = bearer_re
        .replace_all(&safe, format!("${{1}}{REDACTED_SECRET}"))
        .into_owned();

    let api_key_re = API_KEY_RE.get_or_init(|| {
        Regex::new(r"\b(?:sk-[A-Za-z0-9_-]{16,}|AIza[0-9A-Za-z_-]{20,}|gh[po]_[A-Za-z0-9]{20,}|AKIA[0-9A-Z]{16})\b")
            .expect("api key regex")
    });
    safe = api_key_re.replace_all(&safe, REDACTED_SECRET).into_owned();

    let kv_re = KV_SECRET_RE.get_or_init(|| {
        Regex::new(
            r#"(?i)("(?:password|passwd|pwd|token|app[_-]?token|ticket|api[_-]?key|secret|access[_-]?token|refresh[_-]?token|auth[_-]?token|client[_-]?secret)"\s*:\s*|\b(?:password|passwd|pwd|token|app[_-]?token|ticket|api[_-]?key|secret|access[_-]?token|refresh[_-]?token|auth[_-]?token|client[_-]?secret)\s*[:=]\s*)(?:"(?:\\.|[^"\\\r\n])*"|'(?:''|[^'\r\n])*'|[^\s,;\}\r\n]+)"#,
        )
        .expect("kv secret regex")
    });
    safe = kv_re
        .replace_all(&safe, format!("${{1}}{REDACTED_SECRET}"))
        .into_owned();

    let wifi_re = WIFI_KEY_RE.get_or_init(|| {
        Regex::new(r"(?im)^(\s*(?:Key Content|关键内容)\s*[:：]\s*).+$").expect("wifi key regex")
    });
    safe = wifi_re
        .replace_all(&safe, format!("${{1}}{REDACTED_SECRET}"))
        .into_owned();

    if streaming {
        // Mask incomplete trailing credentials on the final streaming line before newline arrives.
        let tail_re = STREAM_TAIL_RE.get_or_init(|| {
            Regex::new(
                r#"(?i)((?:Bearer\s+|(?:password|passwd|pwd|token|app[_-]?token|ticket|api[_-]?key|secret|access[_-]?token|refresh[_-]?token|auth[_-]?token|client[_-]?secret)"?\s*[:=]\s*["']?|(?:Key Content|关键内容)\s*[:：]\s*|sk-|AIza|gh[po]_|AKIA)[^\r\n]*)$"#,
            )
            .expect("stream tail secret regex")
        });
        safe = tail_re.replace(&safe, REDACTED_SECRET).into_owned();

        // Guard against a BitLocker 48-digit recovery password split across a streaming chunk boundary
        // (matching `bitlocker::credentials` >= 1 digit tail threshold).
        let suffix = safe
            .trim_end_matches(|c: char| c.is_ascii_digit() || c == '-')
            .len();
        if safe[suffix..].bytes().any(|b| b.is_ascii_digit()) {
            safe.truncate(suffix);
            safe.push_str(crate::bitlocker::credentials::HIDDEN);
        }
    }

    safe
}

pub(crate) fn is_secret_key(key: &str) -> bool {
    cst_collect::is_sensitive_object_key(key)
        || matches!(
            key.trim().to_ascii_lowercase().as_str(),
            "pwd" | "token" | "authtoken"
        )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailTruncation {
    pub content: String,
    pub truncated: bool,
    pub hit_bytes: bool,
    pub total_lines: usize,
    pub output_lines: usize,
}

/// Tail truncation matching `pi-runtime::tools::truncate::truncate_tail` semantics:
/// keeps the last `max_lines` / `max_bytes` (whichever hits first) along UTF-8 boundaries.
pub fn truncate_tail_output(content: &str, max_lines: usize, max_bytes: usize) -> TailTruncation {
    if content.is_empty() {
        return TailTruncation {
            content: String::new(),
            truncated: false,
            hit_bytes: false,
            total_lines: 0,
            output_lines: 0,
        };
    }
    let mut lines: Vec<&str> = content.split('\n').collect();
    if content.ends_with('\n') {
        lines.pop();
    }
    let total_lines = lines.len();
    if total_lines <= max_lines && content.len() <= max_bytes {
        return TailTruncation {
            content: content.to_owned(),
            truncated: false,
            hit_bytes: false,
            total_lines,
            output_lines: total_lines,
        };
    }

    let mut kept: Vec<String> = Vec::new();
    let mut kept_bytes = 0usize;
    let mut hit_bytes = false;
    for &line in lines.iter().rev() {
        if kept.len() >= max_lines {
            break;
        }
        let add = line.len() + usize::from(!kept.is_empty());
        if kept_bytes + add > max_bytes {
            hit_bytes = true;
            if kept.is_empty() {
                let bytes = line.as_bytes();
                let mut start = bytes.len().saturating_sub(max_bytes);
                while start < bytes.len() && (bytes[start] & 0xC0) == 0x80 {
                    start += 1;
                }
                kept.push(String::from_utf8_lossy(&bytes[start..]).into_owned());
            }
            break;
        }
        kept.push(line.to_owned());
        kept_bytes += add;
    }
    kept.reverse();
    let output_lines = kept.len();
    TailTruncation {
        content: kept.join("\n"),
        truncated: true,
        hit_bytes,
        total_lines,
        output_lines,
    }
}
