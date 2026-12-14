#[cfg(any(windows, test))]
use std::collections::{BTreeMap, HashSet};
#[cfg(any(windows, test))]
use std::ffi::OsString;
#[cfg(any(windows, test))]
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

/// Builds a double-NUL-terminated UTF-16LE environment block for user-confirmed Runbook execution:
/// - Restores real host Machine + User environment variables (including `PATH`, real user `TEMP`/`TMP`,
///   and third-party CLI homes like `PNPM_HOME`/`CARGO_HOME`/`JAVA_HOME`) from the Windows Registry,
///   avoiding `cst-server --sanitize-env` stripping third-party tools or redirecting `$env:TEMP` into `.state/tmp`.
/// - Keeps trusted Windows system directories first in `PATH` (`System32`, `Windows`, `Wbem`, `WindowsPowerShell\v1.0`),
///   enables `.COM;.EXE;.BAT;.CMD` in `PATHEXT`, pins `PSModulePath` to system modules, and sets process-scoped
///   `PSExecutionPolicyPreference=RemoteSigned` so local `.ps1`/`.cmd` CLI shims (`npm`/`pnpm`/`corepack`) work
///   on stock Windows machines without passing `-ExecutionPolicy Bypass`.
/// - Strips `CST_*`, `PI_*`, proxy settings, and AI/cloud/auth credential variables.
#[cfg(windows)]
pub(crate) fn build_runbook_env_block(system_dir: &Path, kit_root: &Path) -> Vec<u16> {
    let windows_dir = cst_os::windows_directory().unwrap_or_else(|_| {
        system_dir
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
    });
    let process_env: Vec<(String, OsString)> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v)))
        .collect();
    let machine_env = read_windows_registry_env(
        windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
    );
    let volatile_user_env = read_windows_registry_env(
        windows::Win32::System::Registry::HKEY_CURRENT_USER,
        "Volatile Environment",
    );
    let user_env = read_windows_registry_env(
        windows::Win32::System::Registry::HKEY_CURRENT_USER,
        "Environment",
    );
    let entries = build_runbook_env_entries(
        system_dir,
        &windows_dir,
        kit_root,
        &process_env,
        &machine_env,
        &volatile_user_env,
        &user_env,
    );
    encode_windows_env_block(entries)
}

#[cfg(any(windows, test))]
pub(crate) fn build_runbook_env_entries(
    system_dir: &Path,
    windows_dir: &Path,
    kit_root: &Path,
    process_env: &[(String, OsString)],
    machine_env: &[(String, String)],
    volatile_user_env: &[(String, String)],
    user_env: &[(String, String)],
) -> Vec<(String, OsString)> {
    let clean_system = cst_os::strip_windows_verbatim_prefix(system_dir);
    let clean_windows = cst_os::strip_windows_verbatim_prefix(windows_dir);
    let clean_kit = normalize_win_dir_key(&cst_os::strip_windows_verbatim_prefix(kit_root));

    let mut env_map: BTreeMap<String, (String, OsString)> = BTreeMap::new();

    // Layer 1 (lowest precedence): Machine registry environment.
    // Skip `USERNAME` because HKLM stores `USERNAME=SYSTEM` for non-interactive services.
    for (k, v) in machine_env {
        if k.is_empty() || k.starts_with('=') {
            continue;
        }
        let upper = k.to_ascii_uppercase();
        if upper == "USERNAME" || is_blocked_runbook_env_key(&upper) {
            continue;
        }
        env_map.insert(upper, (k.clone(), OsString::from(v)));
    }

    // Layer 2: Safe inherited process environment variables from the host session.
    for (k, v) in process_env {
        if k.is_empty() || k.starts_with('=') {
            continue;
        }
        let upper = k.to_ascii_uppercase();
        if is_blocked_runbook_env_key(&upper) {
            continue;
        }
        env_map.insert(upper, (k.clone(), v.clone()));
    }

    // Layer 3: Interactive user logon session variables (`HKCU\Volatile Environment`),
    // restoring `HOMEDRIVE`, `HOMEPATH`, `LOGONSERVER`, `USERNAME`, `USERPROFILE`, etc.
    // even when `cst-server` was launched with `--sanitize-env`.
    for (k, v) in volatile_user_env {
        if k.is_empty() || k.starts_with('=') {
            continue;
        }
        let upper = k.to_ascii_uppercase();
        if is_blocked_runbook_env_key(&upper) {
            continue;
        }
        env_map.insert(upper, (k.clone(), OsString::from(v)));
    }

    // Layer 4: Persistent user registry variables (`HKCU\Environment`: `PNPM_HOME`,
    // `GOPATH`, `JAVA_HOME`, `CARGO_HOME`, `OneDrive`, etc.). Never override session `USERNAME`.
    for (k, v) in user_env {
        if k.is_empty() || k.starts_with('=') {
            continue;
        }
        let upper = k.to_ascii_uppercase();
        if upper == "USERNAME" || is_blocked_runbook_env_key(&upper) {
            continue;
        }
        env_map.insert(upper, (k.clone(), OsString::from(v)));
    }

    // Pin trusted Windows base anchors before expanding registry `%VAR%` references.
    env_map.insert(
        "SYSTEMROOT".to_owned(),
        (
            "SystemRoot".to_owned(),
            clean_windows.as_os_str().to_os_string(),
        ),
    );
    env_map.insert(
        "WINDIR".to_owned(),
        (
            "WINDIR".to_owned(),
            clean_windows.as_os_str().to_os_string(),
        ),
    );
    if !env_map.contains_key("SYSTEMDRIVE")
        && let Some(drive) = extract_drive_prefix(&clean_windows)
    {
        env_map.insert(
            "SYSTEMDRIVE".to_owned(),
            ("SystemDrive".to_owned(), OsString::from(drive)),
        );
    }
    if !env_map.contains_key("ALLUSERSPROFILE")
        && let Some((_, prog_data)) = env_map.get("PROGRAMDATA").cloned()
    {
        env_map.insert(
            "ALLUSERSPROFILE".to_owned(),
            ("ALLUSERSPROFILE".to_owned(), prog_data),
        );
    }
    if !env_map.contains_key("PUBLIC")
        && let Some((_, sys_drive)) = env_map.get("SYSTEMDRIVE")
        && let Some(drive_str) = sys_drive.to_str()
    {
        env_map.insert(
            "PUBLIC".to_owned(),
            (
                "PUBLIC".to_owned(),
                OsString::from(format!(r"{drive_str}\Users\Public")),
            ),
        );
    }

    // Resolve `%VAR%` placeholders inside merged values in bounded passes (handles nested refs
    // such as `%PNPM_HOME%` -> `%LOCALAPPDATA%\pnpm` -> `C:\Users\...\AppData\Local\pnpm`).
    for _ in 0..4 {
        let snapshot: BTreeMap<String, String> = env_map
            .iter()
            .filter_map(|(upper, (_, v))| Some((upper.clone(), v.to_str()?.to_owned())))
            .collect();
        let mut changed = false;
        for (_, val) in env_map.values_mut() {
            if let Some(text) = val.to_str()
                && text.contains('%')
            {
                let expanded = expand_percent_vars(text, &snapshot);
                if expanded != text {
                    *val = OsString::from(expanded);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    let lookup: BTreeMap<String, String> = env_map
        .iter()
        .filter_map(|(upper, (_, v))| Some((upper.clone(), v.to_str()?.to_owned())))
        .collect();

    // Resolve real host user `TEMP` / `TMP`, never redirecting into `<kit_root>\.state\tmp`.
    let temp_dir = resolve_host_temp_dir(
        "TEMP",
        &clean_windows,
        &clean_kit,
        process_env,
        machine_env,
        user_env,
        &lookup,
    );
    let tmp_dir = resolve_host_temp_dir(
        "TMP",
        &clean_windows,
        &clean_kit,
        process_env,
        machine_env,
        user_env,
        &lookup,
    )
    .or_else(|| temp_dir.clone())
    .unwrap_or_else(|| clean_windows.join("Temp").to_string_lossy().into_owned());
    let temp_dir = temp_dir.unwrap_or_else(|| tmp_dir.clone());

    // Build System32-first `PATH`: trusted Windows directories first, followed by Machine,
    // User, and inherited non-kit local absolute paths (deduplicated case-insensitively).
    let ps_dir = clean_system.join("WindowsPowerShell").join("v1.0");
    let mut path_parts: Vec<String> = Vec::new();
    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut push_path_dir = |candidate: &str, allow_kit: bool| {
        let trimmed = candidate.trim().trim_matches('"').trim();
        if trimmed.is_empty() || trimmed.contains('%') || !is_absolute_local_win_path(trimmed) {
            return;
        }
        let key = normalize_win_dir_key(Path::new(trimmed));
        if key.is_empty() {
            return;
        }
        if !allow_kit && !clean_kit.is_empty() && is_same_or_under_win_dir(&key, &clean_kit) {
            return;
        }
        if seen_paths.insert(key) {
            path_parts.push(trimmed.to_owned());
        }
    };

    for core in [
        clean_system.to_string_lossy().into_owned(),
        clean_windows.to_string_lossy().into_owned(),
        clean_system.join("Wbem").to_string_lossy().into_owned(),
        ps_dir.to_string_lossy().into_owned(),
    ] {
        push_path_dir(&core, true);
    }

    for raw_path in [
        find_env_value_ci(machine_env, "PATH"),
        find_env_value_ci(user_env, "PATH"),
        find_os_env_value_ci(process_env, "PATH"),
    ]
    .into_iter()
    .flatten()
    {
        let expanded = expand_percent_vars_bounded(&raw_path, &lookup);
        for segment in expanded.split(';') {
            push_path_dir(segment, false);
        }
    }

    let pinned: [(&str, OsString); 7] = [
        ("PATH", OsString::from(path_parts.join(";"))),
        ("PATHEXT", OsString::from(".COM;.EXE;.BAT;.CMD")),
        ("PSModulePath", ps_dir.join("Modules").into_os_string()),
        (
            "PSExecutionPolicyPreference",
            OsString::from("RemoteSigned"),
        ),
        ("ComSpec", clean_system.join("cmd.exe").into_os_string()),
        ("TEMP", OsString::from(temp_dir)),
        ("TMP", OsString::from(tmp_dir)),
    ];
    for (k, v) in pinned {
        env_map.insert(k.to_ascii_uppercase(), (k.to_owned(), v));
    }

    env_map.into_values().collect()
}

#[cfg(any(windows, test))]
fn is_blocked_runbook_env_key(upper: &str) -> bool {
    if upper.starts_with("CST_") || upper.starts_with("PI_") {
        return true;
    }
    if matches!(
        upper,
        "PATH"
            | "PATHEXT"
            | "PSMODULEPATH"
            | "PSEXECUTIONPOLICYPREFERENCE"
            | "COMSPEC"
            | "SYSTEMROOT"
            | "WINDIR"
            | "TEMP"
            | "TMP"
            | "HTTP_PROXY"
            | "HTTPS_PROXY"
            | "ALL_PROXY"
            | "FTP_PROXY"
            | "NO_PROXY"
            | "SOCKS_PROXY"
            | "KUBECONFIG"
    ) {
        return true;
    }
    const BLOCKED_PREFIXES: &[&str] = &[
        "OPENAI_",
        "ANTHROPIC_",
        "CLAUDE_",
        "GEMINI_",
        "GOOGLE_API_",
        "DEEPSEEK_",
        "OPENROUTER_",
        "AZURE_OPENAI_",
        "AWS_ACCESS_KEY",
        "AWS_SECRET",
        "AWS_SESSION_",
        "HUGGING_FACE_",
        "HF_TOKEN",
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "GITLAB_TOKEN",
        "NPM_TOKEN",
        "NODE_AUTH_TOKEN",
        "CARGO_REGISTRY_TOKEN",
        "TWINE_",
        "DOCKER_AUTH",
    ];
    if BLOCKED_PREFIXES.iter().any(|p| upper.starts_with(p)) {
        return true;
    }
    const BLOCKED_SUBSTRINGS: &[&str] = &[
        "API_KEY",
        "PRIVATE_KEY",
        "ACCESS_KEY",
        "SIGNING_KEY",
        "MASTER_KEY",
        "ENCRYPTION_KEY",
        "CLIENT_SECRET",
        "AUTH_TOKEN",
        "AUTH_HEADER",
        "AUTH_KEY",
        "SESSION_KEY",
    ];
    if BLOCKED_SUBSTRINGS.iter().any(|s| upper.contains(s)) {
        return true;
    }
    if upper.split('_').any(|seg| {
        matches!(
            seg,
            "SECRET"
                | "SECRETS"
                | "TOKEN"
                | "TOKENS"
                | "PASSWORD"
                | "PASSWD"
                | "APIKEY"
                | "CREDENTIAL"
                | "CREDENTIALS"
                | "BEARER"
                | "COOKIE"
                | "PASSPHRASE"
        )
    }) {
        return true;
    }
    is_secret_key(upper)
}

#[cfg(any(windows, test))]
fn find_env_value_ci(entries: &[(String, String)], target: &str) -> Option<String> {
    entries
        .iter()
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case(target))
        .map(|(_, v)| v.clone())
}

#[cfg(any(windows, test))]
fn find_os_env_value_ci(entries: &[(String, OsString)], target: &str) -> Option<String> {
    entries
        .iter()
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case(target))
        .and_then(|(_, v)| v.to_str().map(str::to_owned))
}

#[cfg(any(windows, test))]
fn resolve_host_temp_dir(
    key: &str,
    clean_windows: &Path,
    clean_kit: &str,
    process_env: &[(String, OsString)],
    machine_env: &[(String, String)],
    user_env: &[(String, String)],
    lookup: &BTreeMap<String, String>,
) -> Option<String> {
    let valid = |raw: &str| -> Option<String> {
        let expanded = expand_percent_vars_bounded(raw, lookup);
        let trimmed = expanded.trim().trim_matches('"').trim();
        if trimmed.is_empty() || trimmed.contains('%') || !is_absolute_local_win_path(trimmed) {
            return None;
        }
        let dir_key = normalize_win_dir_key(Path::new(trimmed));
        if !clean_kit.is_empty() && is_same_or_under_win_dir(&dir_key, clean_kit) {
            return None;
        }
        Some(trimmed.to_owned())
    };

    if let Some(u) = find_env_value_ci(user_env, key).and_then(|v| valid(&v)) {
        return Some(u);
    }
    if let Some(local) = lookup.get("LOCALAPPDATA") {
        let candidate = format!("{}\\Temp", local.trim_end_matches(['\\', '/']));
        if let Some(v) = valid(&candidate) {
            return Some(v);
        }
    }
    if let Some(m) = find_env_value_ci(machine_env, key).and_then(|v| valid(&v)) {
        return Some(m);
    }
    if let Some(p) = find_os_env_value_ci(process_env, key).and_then(|v| valid(&v)) {
        return Some(p);
    }
    let fallback = clean_windows.join("Temp");
    Some(fallback.to_string_lossy().into_owned())
}

#[cfg(any(windows, test))]
fn expand_percent_vars_bounded(input: &str, vars: &BTreeMap<String, String>) -> String {
    let mut cur = input.to_owned();
    for _ in 0..4 {
        if !cur.contains('%') {
            break;
        }
        let next = expand_percent_vars(&cur, vars);
        if next == cur {
            break;
        }
        cur = next;
    }
    cur
}

#[cfg(any(windows, test))]
fn expand_percent_vars(input: &str, vars: &BTreeMap<String, String>) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(end_rel) = input[i + 1..].find('%')
        {
            let name = &input[i + 1..i + 1 + end_rel];
            if !name.is_empty()
                && let Some(val) = vars.get(&name.to_ascii_uppercase())
            {
                out.push_str(val);
                i = i + 2 + end_rel;
                continue;
            }
        }
        let ch = input[i..].chars().next().expect("valid utf-8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(any(windows, test))]
fn extract_drive_prefix(path: &Path) -> Option<String> {
    let s = path.to_string_lossy();
    let b = s.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        Some(s[..2].to_owned())
    } else {
        None
    }
}

#[cfg(any(windows, test))]
fn is_absolute_local_win_path(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/')
}

#[cfg(any(windows, test))]
fn normalize_win_dir_key(path: &Path) -> String {
    let s = path
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    if s.len() <= 3 {
        s
    } else {
        s.trim_end_matches('\\').to_owned()
    }
}

#[cfg(any(windows, test))]
fn is_same_or_under_win_dir(candidate_key: &str, root_key: &str) -> bool {
    if candidate_key == root_key {
        return true;
    }
    candidate_key
        .strip_prefix(root_key)
        .is_some_and(|rest| root_key.ends_with('\\') || rest.starts_with('\\'))
}

#[cfg(windows)]
fn read_windows_registry_env(
    root: windows::Win32::System::Registry::HKEY,
    subkey: &str,
) -> Vec<(String, String)> {
    use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS};
    use windows::Win32::System::Registry::{
        HKEY, KEY_READ, KEY_WOW64_64KEY, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
        RegEnumValueW, RegOpenKeyExW,
    };
    use windows::core::{PCWSTR, PWSTR};

    const MAX_VALUE_BYTES: usize = 64 * 1024;
    const MAX_NAME_CHARS: usize = 1024;

    let subkey_w: Vec<u16> = subkey.encode_utf16().chain([0]).collect();
    let mut key = HKEY::default();
    // SAFETY: `subkey_w` is NUL-terminated and `key` is a writable out handle.
    let open_res = unsafe {
        RegOpenKeyExW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            KEY_READ | KEY_WOW64_64KEY,
            &mut key,
        )
    };
    if open_res.is_err() {
        return Vec::new();
    }

    struct RegKeyGuard(HKEY);
    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            // SAFETY: Owns the key opened above and closes it once.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
    let _guard = RegKeyGuard(key);

    let mut out = Vec::new();
    let mut name_buf = vec![0u16; 256];
    let mut data_buf = vec![0u8; 4096];
    let mut index = 0u32;

    loop {
        let mut name_len = name_buf.len() as u32;
        let mut data_len = data_buf.len() as u32;
        let mut value_type = REG_VALUE_TYPE::default();
        // SAFETY: `key` is live; `name_buf` and `data_buf` capacities match the passed lengths.
        let res = unsafe {
            RegEnumValueW(
                key,
                index,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut value_type.0),
                Some(data_buf.as_mut_ptr()),
                Some(&mut data_len),
            )
        };
        if res == ERROR_NO_MORE_ITEMS {
            break;
        }
        if res == ERROR_MORE_DATA {
            let need_name = (name_len as usize).saturating_add(1).min(MAX_NAME_CHARS);
            let need_data = (data_len as usize).min(MAX_VALUE_BYTES);
            let grew = (need_name > name_buf.len()) || (need_data > data_buf.len());
            if !grew {
                index += 1;
                continue;
            }
            if need_name > name_buf.len() {
                name_buf.resize(need_name, 0);
            }
            if need_data > data_buf.len() {
                data_buf.resize(need_data, 0);
            }
            continue;
        }
        index += 1;
        if res.is_err() {
            continue;
        }
        if value_type != REG_SZ && value_type != REG_EXPAND_SZ {
            continue;
        }
        let name = String::from_utf16_lossy(&name_buf[..(name_len as usize).min(name_buf.len())]);
        let byte_len = (data_len as usize).min(data_buf.len()) & !1;
        let wide: Vec<u16> = data_buf[..byte_len]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .take_while(|&u| u != 0)
            .collect();
        let value = String::from_utf16_lossy(&wide);
        if !name.is_empty() {
            out.push((name, value));
        }
    }

    out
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
