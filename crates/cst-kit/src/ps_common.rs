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

    entries.sort_by_key(|(key, _)| env_key(key).encode_utf16().collect::<Vec<_>>());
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
pub(crate) fn read_runbook_env(
    system_dir: &Path,
    kit_root: &Path,
) -> Result<Vec<(String, OsString)>, String> {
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
    build_runbook_env_entries(
        system_dir,
        &windows_dir,
        kit_root,
        RunbookEnvSources {
            process: &process_env,
            machine: &machine_env,
            volatile_user: &volatile_user_env,
            user: &user_env,
        },
        can_create_temp_file,
    )
}

#[cfg(windows)]
fn can_create_temp_file(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::{FILE_ADD_FILE, FILE_FLAG_BACKUP_SEMANTICS};

    std::fs::OpenOptions::new()
        .access_mode(FILE_ADD_FILE.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)
        .and_then(|file| file.metadata())
        .is_ok_and(|meta| meta.is_dir())
}

#[cfg(any(windows, test))]
pub(crate) struct RunbookEnvSources<'a> {
    pub process: &'a [(String, OsString)],
    // The last field is true only for REG_EXPAND_SZ.
    pub machine: &'a [(String, String, bool)],
    pub volatile_user: &'a [(String, String, bool)],
    pub user: &'a [(String, String, bool)],
}

#[cfg(any(windows, test))]
pub(crate) fn build_runbook_env_entries(
    system_dir: &Path,
    windows_dir: &Path,
    kit_root: &Path,
    sources: RunbookEnvSources<'_>,
    temp_usable: impl Fn(&Path) -> bool,
) -> Result<Vec<(String, OsString)>, String> {
    let RunbookEnvSources {
        process: process_env,
        machine: machine_env,
        volatile_user: volatile_user_env,
        user: user_env,
    } = sources;
    let clean_system = cst_os::strip_windows_verbatim_prefix(system_dir);
    let clean_windows = cst_os::strip_windows_verbatim_prefix(windows_dir);
    let kit_key = |p: &Path| local_win_dir_key(cst_os::strip_windows_verbatim_prefix(p).to_str()?);
    let clean_kit = kit_key(kit_root);
    let canonical_kit = std::fs::canonicalize(kit_root)
        .ok()
        .as_deref()
        .and_then(kit_key);
    let path_outside_kit = |candidate: &str| {
        let key = local_win_dir_key(candidate)?;
        let under_kit = |key: &str| {
            [&clean_kit, &canonical_kit]
                .into_iter()
                .flatten()
                .any(|root| is_same_or_under_win_dir(key, root))
        };
        if under_kit(&key) {
            return None;
        }
        let resolved = resolve_existing_path_prefix(Path::new(candidate));
        let resolved_key = match resolved {
            Some(path) => {
                local_win_dir_key(cst_os::strip_windows_verbatim_prefix(&path).to_str()?)?
            }
            None => key,
        };
        (!under_kit(&resolved_key)).then_some(resolved_key)
    };

    let mut env_map: BTreeMap<String, (String, OsString)> = BTreeMap::new();
    let mut expandable = HashSet::new();

    // Layer 1 (lowest precedence): Machine registry environment.
    // Skip `USERNAME` because HKLM stores `USERNAME=SYSTEM` for non-interactive services.
    for (k, v, expand) in machine_env {
        if k.is_empty() || k.contains(['=', '\0']) {
            continue;
        }
        let upper = env_key(k);
        if upper == "USERNAME" || is_blocked_runbook_env_key(&upper) {
            continue;
        }
        if *expand {
            expandable.insert(upper.clone());
        } else {
            expandable.remove(&upper);
        }
        env_map.insert(upper, (k.clone(), OsString::from(v)));
    }

    // Layer 2: Safe inherited process environment variables from the host session.
    for (k, v) in process_env {
        if k.is_empty() || k.contains(['=', '\0']) {
            continue;
        }
        let upper = env_key(k);
        if is_blocked_runbook_env_key(&upper) {
            continue;
        }
        expandable.remove(&upper);
        env_map.insert(upper, (k.clone(), v.clone()));
    }

    // Layer 3: Interactive user logon session variables (`HKCU\Volatile Environment`),
    // restoring `HOMEDRIVE`, `HOMEPATH`, `LOGONSERVER`, `USERNAME`, `USERPROFILE`, etc.
    // even when `cst-server` was launched with `--sanitize-env`.
    for (k, v, expand) in volatile_user_env {
        if k.is_empty() || k.contains(['=', '\0']) {
            continue;
        }
        let upper = env_key(k);
        if is_blocked_runbook_env_key(&upper) {
            continue;
        }
        if *expand {
            expandable.insert(upper.clone());
        } else {
            expandable.remove(&upper);
        }
        env_map.insert(upper, (k.clone(), OsString::from(v)));
    }

    // Layer 4: Persistent user registry variables (`HKCU\Environment`: `PNPM_HOME`,
    // `GOPATH`, `JAVA_HOME`, `CARGO_HOME`, `OneDrive`, etc.). Never override session `USERNAME`.
    for (k, v, expand) in user_env {
        if k.is_empty() || k.contains(['=', '\0']) {
            continue;
        }
        let upper = env_key(k);
        if upper == "USERNAME" || is_blocked_runbook_env_key(&upper) {
            continue;
        }
        if *expand {
            expandable.insert(upper.clone());
        } else {
            expandable.remove(&upper);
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
    if let Some(drive) = extract_drive_prefix(&clean_windows) {
        expandable.remove("SYSTEMDRIVE");
        env_map.insert(
            "SYSTEMDRIVE".to_owned(),
            ("SystemDrive".to_owned(), OsString::from(drive)),
        );
    }
    if !env_map.contains_key("USERPROFILE")
        && env_map.contains_key("HOMEDRIVE")
        && env_map.contains_key("HOMEPATH")
    {
        let key = "USERPROFILE".to_owned();
        expandable.insert(key.clone());
        env_map.insert(key.clone(), (key, OsString::from("%HOMEDRIVE%%HOMEPATH%")));
    }
    if let Some(profile) = env_map
        .get("USERPROFILE")
        .and_then(|(_, value)| value.to_str())
        .filter(|path| local_win_dir_key(path).is_some())
        .map(str::to_owned)
    {
        for (key, value) in [("HOMEDRIVE", &profile[..2]), ("HOMEPATH", &profile[2..])] {
            env_map
                .entry(key.to_owned())
                .or_insert_with(|| (key.to_owned(), OsString::from(value)));
        }
    }
    for (key, anchor, value) in [
        ("APPDATA", "USERPROFILE", r"%USERPROFILE%\AppData\Roaming"),
        (
            "LOCALAPPDATA",
            "USERPROFILE",
            r"%USERPROFILE%\AppData\Local",
        ),
        ("ALLUSERSPROFILE", "PROGRAMDATA", "%PROGRAMDATA%"),
    ] {
        if env_map.contains_key(anchor) && !env_map.contains_key(key) {
            expandable.insert(key.to_owned());
            env_map.insert(key.to_owned(), (key.to_owned(), OsString::from(value)));
        }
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
    if let Some(drive_str) = env_map
        .get("SYSTEMDRIVE")
        .and_then(|(_, v)| v.to_str())
        .map(str::to_owned)
    {
        for (upper, canonical, suffix) in [
            ("PROGRAMDATA", "ProgramData", r"\ProgramData"),
            ("PROGRAMFILES", "ProgramFiles", r"\Program Files"),
            (
                "PROGRAMFILES(X86)",
                "ProgramFiles(x86)",
                r"\Program Files (x86)",
            ),
            ("PROGRAMW6432", "ProgramW6432", r"\Program Files"),
            (
                "COMMONPROGRAMFILES",
                "CommonProgramFiles",
                r"\Program Files\Common Files",
            ),
            (
                "COMMONPROGRAMFILES(X86)",
                "CommonProgramFiles(x86)",
                r"\Program Files (x86)\Common Files",
            ),
            (
                "COMMONPROGRAMW6432",
                "CommonProgramW6432",
                r"\Program Files\Common Files",
            ),
        ] {
            env_map.entry(upper.to_owned()).or_insert_with(|| {
                (
                    canonical.to_owned(),
                    OsString::from(format!("{drive_str}{suffix}")),
                )
            });
        }
    }
    if env_map.contains_key("PROGRAMDATA") && !env_map.contains_key("ALLUSERSPROFILE") {
        expandable.insert("ALLUSERSPROFILE".to_owned());
        env_map.insert(
            "ALLUSERSPROFILE".to_owned(),
            (
                "ALLUSERSPROFILE".to_owned(),
                OsString::from("%PROGRAMDATA%"),
            ),
        );
    }

    let snapshot: BTreeMap<String, String> = env_map
        .iter()
        .filter_map(|(upper, (_, v))| Some((upper.clone(), v.to_str()?.to_owned())))
        .collect();
    for key in &expandable {
        if let Some(text) = snapshot.get(key)
            && text.contains('%')
            && let Some((_, value)) = env_map.get_mut(key)
        {
            *value = OsString::from(expand_percent_vars(
                text,
                &snapshot,
                PercentExpandMode::OnlyExpandable(&expandable),
            ));
        }
    }

    let mut lookup: BTreeMap<String, String> = env_map
        .iter()
        .filter_map(|(upper, (_, v))| Some((upper.clone(), v.to_str()?.to_owned())))
        .collect();

    // Expand `%VAR%` in registry `PATH` and `TEMP`/`TMP` even when installers or `setx` saved them
    // (or referenced home vars like `PNPM_HOME`/`NVM_SYMLINK`) as `REG_SZ`, while keeping already-
    // expanded process environment literals unexpanded. Unknown or cyclic placeholders remain intact
    // so `local_win_dir_key` still rejects unresolved paths.
    let expand_candidate = |(value, expand): (&str, bool), lookup: &_| {
        if expand && value.contains('%') {
            expand_percent_vars(value, lookup, PercentExpandMode::RecursiveAll)
        } else {
            value.to_owned()
        }
    };

    // Use the session's real temp directories if available. Do not inherit a kit
    // temp path or start a command with a nonexistent or unwritable directory.
    let resolve_temp = |key| {
        let local_temp = lookup
            .get("LOCALAPPDATA")
            .map(|s| format!(r"{}\Temp", s.trim_end_matches(['\\', '/'])));
        let windows_temp = clean_windows.join("Temp");
        [
            find_env_value_ci(user_env, key).map(|(v, _)| (v, true)),
            find_env_value_ci(volatile_user_env, key).map(|(v, _)| (v, true)),
            find_os_env_value_ci(process_env, key),
            local_temp.as_deref().map(|s| (s, false)),
            find_env_value_ci(machine_env, key).map(|(v, _)| (v, true)),
            windows_temp.to_str().map(|s| (s, false)),
        ]
        .into_iter()
        .flatten()
        .find_map(|value| {
            let expanded = expand_candidate(value, &lookup);
            let path = expanded.trim().trim_matches('"').trim();
            (path_outside_kit(path).is_some() && temp_usable(Path::new(path)))
                .then(|| path.to_owned())
        })
    };
    let temp_dir = resolve_temp("TEMP");
    let tmp_dir = resolve_temp("TMP").or_else(|| temp_dir.clone());
    let tmp_dir = tmp_dir.ok_or("找不到工具包外可写的宿主 TEMP/TMP 目录。")?;
    let temp_dir = temp_dir.unwrap_or_else(|| tmp_dir.clone());
    lookup.insert("TEMP".into(), temp_dir.clone());
    lookup.insert("TMP".into(), tmp_dir.clone());

    // Keep System32 first, then add the system, user and inherited local directories.
    let ps_dir = clean_system.join("WindowsPowerShell").join("v1.0");
    let mut path_parts: Vec<String> = Vec::new();
    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut push_path_dir = |candidate: &str| {
        let trimmed = candidate.trim().trim_matches('"').trim();
        if let Some(key) = path_outside_kit(trimmed)
            && seen_paths.insert(key)
        {
            path_parts.push(trimmed.to_owned());
        }
    };

    for core in [
        clean_system.to_string_lossy().into_owned(),
        clean_windows.to_string_lossy().into_owned(),
        clean_system.join("Wbem").to_string_lossy().into_owned(),
        ps_dir.to_string_lossy().into_owned(),
    ] {
        push_path_dir(&core);
    }

    for raw_path in [
        find_env_value_ci(machine_env, "PATH").map(|(v, _)| (v, true)),
        find_env_value_ci(volatile_user_env, "PATH").map(|(v, _)| (v, true)),
        find_env_value_ci(user_env, "PATH").map(|(v, _)| (v, true)),
        find_os_env_value_ci(process_env, "PATH"),
    ]
    .into_iter()
    .flatten()
    {
        let expanded = expand_candidate(raw_path, &lookup);
        for segment in expanded.split(';') {
            push_path_dir(segment);
        }
    }

    let bundled_modules = kit_root
        .join("app")
        .join("tools")
        .join("pwsh")
        .join("Modules");
    let mut ps_module_path = OsString::new();
    ps_module_path.push(cst_os::strip_windows_verbatim_prefix(&bundled_modules));
    ps_module_path.push(";");
    ps_module_path.push(ps_dir.join("Modules"));

    let mut pinned: Vec<(&str, OsString)> = vec![
        ("PATH", OsString::from(path_parts.join(";"))),
        ("PATHEXT", OsString::from(".COM;.EXE;.BAT;.CMD")),
        ("PSModulePath", ps_module_path),
        (
            "PSExecutionPolicyPreference",
            OsString::from("RemoteSigned"),
        ),
        ("ComSpec", clean_system.join("cmd.exe").into_os_string()),
        ("TEMP", OsString::from(temp_dir)),
        ("TMP", OsString::from(tmp_dir)),
        ("DOTNET_EnableDiagnostics", OsString::from("0")),
    ];
    if !clean_system.join("icu.dll").is_file() {
        pinned.push(("DOTNET_SYSTEM_GLOBALIZATION_USENLS", OsString::from("true")));
    }
    for (k, v) in pinned {
        env_map.insert(env_key(k), (k.to_owned(), v));
    }

    Ok(env_map.into_values().collect())
}

/// Builds a sanitized host-restored environment block for the interactive built-in PowerShell 7 terminal (`--shell`).
#[cfg(windows)]
pub fn read_shell_env(
    system_dir: &Path,
    kit_root: &Path,
) -> Result<Vec<(String, OsString)>, String> {
    read_runbook_env(system_dir, kit_root)
}

#[cfg(any(windows, test))]
fn is_blocked_runbook_env_key(upper: &str) -> bool {
    if upper.starts_with("CST_")
        || upper.starts_with("PI_")
        || upper.starts_with("PROXY_")
        || upper.ends_with("_PROXY")
        || upper.starts_with("GIT_CONFIG_KEY_")
        || upper.starts_with("GIT_CONFIG_VALUE_")
        || upper.starts_with("DOTNET_")
        || upper.starts_with("COMPLUS_")
        || upper.starts_with("COREHOST_")
        || upper.starts_with("POWERSHELL_")
    {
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
            | "GIT_CONFIG_COUNT"
            | "GIT_CONFIG_PARAMETERS"
            | "DATABASE_URL"
            | "REDIS_URL"
            | "MONGODB_URI"
            | "AZURE_STORAGE_CONNECTION_STRING"
            | "AZURE_STORAGE_SAS"
            | "SLACK_WEBHOOK_URL"
            | "DISCORD_WEBHOOK_URL"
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
fn env_key(key: &str) -> String {
    key.chars()
        .map(|ch| {
            let mut upper = ch.to_uppercase();
            match (upper.next(), upper.next()) {
                (Some(folded), None) => folded,
                _ => ch,
            }
        })
        .collect()
}

#[cfg(any(windows, test))]
fn find_env_value_ci<'a>(
    entries: &'a [(String, String, bool)],
    target: &str,
) -> Option<(&'a str, bool)> {
    entries
        .iter()
        .rev()
        .find(|(k, _, _)| k.eq_ignore_ascii_case(target))
        .map(|(_, v, expand)| (v.as_str(), *expand))
}

#[cfg(any(windows, test))]
fn find_os_env_value_ci<'a>(
    entries: &'a [(String, OsString)],
    target: &str,
) -> Option<(&'a str, bool)> {
    entries
        .iter()
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case(target))
        .and_then(|(_, v)| Some((v.to_str()?, false)))
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy)]
enum PercentExpandMode<'a> {
    OnlyExpandable(&'a HashSet<String>),
    RecursiveAll,
}

#[cfg(any(windows, test))]
fn expand_percent_vars(
    input: &str,
    values: &BTreeMap<String, String>,
    mode: PercentExpandMode<'_>,
) -> String {
    const MAX_BYTES: usize = 96 * 1024;
    const MAX_UNITS: usize = 32_766;
    fn push(out: &mut String, text: &str) -> Option<()> {
        if text.len() > MAX_BYTES - out.len() {
            return None;
        }
        out.push_str(text);
        Some(())
    }

    fn expand(
        mut rest: &str,
        values: &BTreeMap<String, String>,
        mode: PercentExpandMode<'_>,
        stack: &mut Vec<String>,
        budget: &mut usize,
        out: &mut String,
    ) -> Option<()> {
        while let Some((prefix, tail)) = rest.split_once('%') {
            let Some((name, after)) = tail.split_once('%') else {
                break;
            };
            *budget = budget.checked_sub(1)?;
            push(out, prefix)?;
            let key = env_key(name);
            if let Some(value) = values.get(&key).filter(|_| !key.is_empty()) {
                let recurse = match mode {
                    PercentExpandMode::OnlyExpandable(keys) => keys.contains(&key),
                    PercentExpandMode::RecursiveAll => value.contains('%'),
                };
                if recurse {
                    if stack.len() >= 16 || stack.contains(&key) {
                        push(out, &rest[prefix.len()..rest.len() - after.len()])?;
                    } else {
                        stack.push(key);
                        expand(value, values, mode, stack, budget, out)?;
                        stack.pop();
                    }
                } else {
                    push(out, value)?;
                }
            } else {
                push(out, &rest[prefix.len()..rest.len() - after.len()])?;
            }
            rest = after;
        }
        push(out, rest)
    }

    // Unknown and cyclic references stay visible so callers reject unresolved paths.
    let mut out = String::new();
    let mut budget = 2048;
    if expand(input, values, mode, &mut Vec::new(), &mut budget, &mut out).is_some()
        && out.encode_utf16().count() <= MAX_UNITS
    {
        out
    } else {
        input.to_owned()
    }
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
fn local_win_dir_key(raw: &str) -> Option<String> {
    let b = raw.as_bytes();
    if !(b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/'))
        || raw[2..].contains(['%', ':', '"', '<', '>', '|', '*', '?', ';', '\0'])
    {
        return None;
    }
    #[cfg(windows)]
    {
        use windows::Win32::Storage::FileSystem::GetDriveTypeW;
        const DRIVE_REMOTE: u32 = 4;
        use windows::core::PCWSTR;

        let root = [b[0] as u16, b':' as u16, b'\\' as u16, 0];
        // SAFETY: `root` is a NUL-terminated drive root.
        if unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) } == DRIVE_REMOTE {
            return None;
        }
    }
    let mut components = Vec::new();
    for component in raw[3..].split(['\\', '/']) {
        match component.trim_end_matches(' ') {
            "" | "." => (),
            ".." => {
                components.pop();
            }
            part => {
                let part = part.trim_end_matches('.');
                if part.is_empty() {
                    return None;
                }
                components.push(part);
            }
        }
    }
    Some(format!(
        "{}\\{}",
        raw[..2].to_ascii_lowercase(),
        components.join("\\").to_lowercase()
    ))
}

#[cfg(any(windows, test))]
fn resolve_existing_path_prefix(path: &Path) -> Option<PathBuf> {
    for prefix in path.ancestors() {
        if let Ok(resolved) = std::fs::canonicalize(prefix) {
            return Some(resolved.join(path.strip_prefix(prefix).ok()?));
        }
    }
    None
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
) -> Vec<(String, String, bool)> {
    use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS};
    use windows::Win32::System::Registry::{
        HKEY, KEY_QUERY_VALUE, KEY_WOW64_64KEY, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
        RegEnumValueW, RegOpenKeyExW,
    };
    use windows::core::{PCWSTR, PWSTR};

    const MAX_VALUE_BYTES: usize = 64 * 1024;
    // Registry value names can have up to 16,383 UTF-16 units, plus the terminator.
    const MAX_NAME_CHARS: usize = 16_384;

    let subkey_w: Vec<u16> = subkey.encode_utf16().chain([0]).collect();
    let mut key = HKEY::default();
    // SAFETY: `subkey_w` is NUL-terminated and `key` is a writable out handle.
    let open_res = unsafe {
        RegOpenKeyExW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            KEY_QUERY_VALUE | KEY_WOW64_64KEY,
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
            let need_data = data_len as usize;
            if need_data > MAX_VALUE_BYTES {
                index += 1;
            } else if need_data > data_buf.len() {
                data_buf.resize(need_data, 0);
            } else if name_buf.len() < MAX_NAME_CHARS {
                // RegEnumValueW need not write the name length when the buffer is too small.
                name_buf.resize((name_buf.len() * 2).min(MAX_NAME_CHARS), 0);
            } else {
                index += 1;
            }
            continue;
        }
        if res.is_err() {
            // A key deleted during enumeration, or another persistent I/O error,
            // must not keep the loop spinning on every subsequent index.
            break;
        }
        index += 1;
        if value_type != REG_SZ && value_type != REG_EXPAND_SZ {
            continue;
        }
        if let (Some(name), Some(data)) = (
            name_buf.get(..name_len as usize),
            data_buf.get(..data_len as usize),
        ) && let Ok(name) = String::from_utf16(name)
            && !name.is_empty()
            && !name.contains(['\0', '='])
            && let Some(value) = decode_registry_env_value(data)
        {
            out.push((name, value, value_type == REG_EXPAND_SZ));
        }
    }

    out
}

#[cfg(test)]
mod runbook_environment_tests {
    use super::*;

    fn build_env(sources: RunbookEnvSources<'_>) -> BTreeMap<String, OsString> {
        build_runbook_env_entries(
            Path::new(r"C:\Windows\System32"),
            Path::new(r"C:\Windows"),
            Path::new(r"C:\kit"),
            sources,
            |_| true,
        )
        .unwrap()
        .into_iter()
        .map(|(k, v)| (k.to_ascii_uppercase(), v))
        .collect()
    }

    #[test]
    fn module_analysis_cache_prefers_user_then_volatile_user_then_process_then_machine() {
        const KEY: &str = "PSMODULEANALYSISCACHEPATH";
        let machine = [(KEY.into(), r"C:\machine".into(), false)];
        let process = [("PSModuleAnalysisCachePath".into(), r"C:\process".into())];
        let volatile = [(KEY.into(), r"C:\volatile".into(), false)];
        let user = [(KEY.into(), r"C:\user".into(), false)];
        for (i, expected) in [r"C:\machine", r"C:\process", r"C:\volatile", r"C:\user"]
            .into_iter()
            .enumerate()
        {
            let env = build_env(RunbookEnvSources {
                machine: &machine,
                process: &process[..usize::from(i >= 1)],
                volatile_user: &volatile[..usize::from(i >= 2)],
                user: &user[..usize::from(i >= 3)],
            });
            assert_eq!(env[KEY], expected);
        }
    }

    #[test]
    fn path_temp_and_tmp_expand_registry_entries_but_not_process_literals() {
        for (registry, expand, should_expand) in [
            (true, false, true),
            (true, true, true),
            (false, false, false),
        ] {
            let values = [
                ("PATH", r"%BASE%\bin"),
                ("TEMP", r"%BASE%\temp"),
                ("TMP", r"%BASE%\tmp"),
            ];
            let mut machine = vec![
                ("BASE".into(), r"C:\env-typed".into(), false),
                ("TEMP".into(), r"C:\fallback-temp".into(), false),
                ("TMP".into(), r"C:\fallback-tmp".into(), false),
            ];
            let mut process = Vec::new();
            if registry {
                machine.extend(values.map(|(k, v)| (k.into(), v.into(), expand)));
            } else {
                process.extend(values.map(|(k, v)| (k.into(), v.into())));
            }
            // Use HKCU for the candidates so invalid literal values can fall back to HKLM.
            let user = if registry {
                machine.split_off(3)
            } else {
                Vec::new()
            };
            let env = build_env(RunbookEnvSources {
                machine: &machine,
                process: &process,
                volatile_user: &[],
                user: &user,
            });
            assert_eq!(
                env["PATH"]
                    .to_str()
                    .unwrap()
                    .split(';')
                    .any(|p| p == r"C:\env-typed\bin"),
                should_expand
            );
            assert_eq!(
                env["TEMP"],
                if should_expand {
                    r"C:\env-typed\temp"
                } else {
                    r"C:\fallback-temp"
                }
            );
            assert_eq!(
                env["TMP"],
                if should_expand {
                    r"C:\env-typed\tmp"
                } else {
                    r"C:\fallback-tmp"
                }
            );
        }
    }

    #[test]
    fn registry_value_decoding_checks_utf16_and_terminators() {
        let bytes = |units: &[u16]| {
            units
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            decode_registry_env_value(&bytes(&[0x4E2D, 0, 0])).as_deref(),
            Some("中")
        );
        assert_eq!(
            decode_registry_env_value(&bytes(&[65])).as_deref(),
            Some("A")
        );
        assert!(decode_registry_env_value(&[65]).is_none());
        assert!(decode_registry_env_value(&bytes(&[0xD800, 0])).is_none());
        assert!(decode_registry_env_value(&bytes(&[65, 0, 66])).is_none());
    }

    #[test]
    fn percent_expansion_keeps_unknown_pairs_and_bounds_growth() {
        let lookup = BTreeMap::from([
            ("VAR".into(), "中文".into()),
            ("A".into(), "%B%".into()),
            ("B".into(), "%A%".into()),
            ("CHAIN1".into(), "%CHAIN2%\\bin".into()),
            ("CHAIN2".into(), "C:\\Tools".into()),
            ("BIG".into(), "x".repeat(50_000)),
        ]);
        let none = HashSet::new();
        assert_eq!(
            expand_percent_vars(
                "%MISSING%%VAR%/%%VAR%%/",
                &lookup,
                PercentExpandMode::OnlyExpandable(&none)
            ),
            "%MISSING%中文/%%VAR%%/"
        );
        let expandable = HashSet::from(["A".into(), "B".into()]);
        assert!(
            expand_percent_vars(
                "%A%/x",
                &lookup,
                PercentExpandMode::OnlyExpandable(&expandable)
            )
            .contains('%')
        );
        assert_eq!(
            expand_percent_vars("%A%/x", &lookup, PercentExpandMode::OnlyExpandable(&none)),
            "%B%/x"
        );
        assert_eq!(
            expand_percent_vars("%CHAIN1%", &lookup, PercentExpandMode::RecursiveAll),
            "C:\\Tools\\bin"
        );
        assert!(
            expand_percent_vars("%A%/x", &lookup, PercentExpandMode::RecursiveAll).contains('%')
        );
        assert_eq!(
            expand_percent_vars(
                "%BIG%%BIG%",
                &lookup,
                PercentExpandMode::OnlyExpandable(&none)
            ),
            "%BIG%%BIG%"
        );
    }
}

#[cfg(any(windows, test))]
fn decode_registry_env_value(data: &[u8]) -> Option<String> {
    let (units, remainder) = data.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let wide: Vec<_> = units.iter().copied().map(u16::from_le_bytes).collect();
    let end = wide.iter().position(|&u| u == 0).unwrap_or(wide.len());
    if end > 32_766 || wide[end..].iter().any(|&u| u != 0) {
        return None;
    }
    String::from_utf16(&wide[..end]).ok()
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
    // Native tools and direct console writes can bypass the PowerShell host UI.
    // Strip CSI and OSC after reassembly, including an unfinished preview suffix.
    static ANSI: OnceLock<Regex> = OnceLock::new();
    let plain = ANSI
        .get_or_init(|| {
            Regex::new(
                r"\x1b(?:\[[0-?]*[ -/]*(?:[@-~]|\z)|\][^\x07\x1b\r\n]*(?:\x07|\x1b\\|\z)|\z)",
            )
            .expect("ANSI terminal sequences")
        })
        .replace_all(text, "");
    let stripped = strip_clixml(&plain, streaming);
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
