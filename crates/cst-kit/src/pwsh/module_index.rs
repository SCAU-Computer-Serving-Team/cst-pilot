//! Static `command/alias -> System32 module` router built once in ~5 ms
//! by scanning inbox `.psd1` manifests (with `.psm1` fallback) without spawning PowerShell.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use super::sandbox;

/// Four fast System32 modules preloaded during Worker cold start.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const PRELOADED_FAST_MODULES: &[&str] =
    &["CimCmdlets", "PnpDevice", "ScheduledTasks", "Appx"];

/// Six core Windows PowerShell 5.1 modules already loaded by `InitialSessionState::CreateDefault()`.
/// Re-importing them via `Import-Module` fails on duplicate TypeData (e.g. `Microsoft.PowerShell.Diagnostics`).
pub(crate) const DEFAULT_RUNSPACE_MODULES: &[&str] = &[
    "Microsoft.PowerShell.Core",
    "Microsoft.PowerShell.Diagnostics",
    "Microsoft.PowerShell.Host",
    "Microsoft.PowerShell.Management",
    "Microsoft.PowerShell.Security",
    "Microsoft.PowerShell.Utility",
];

/// Network probe commands subject to offline blocking and loopback guards.
pub(crate) const NETWORK_PROBE_COMMANDS: &[&str] = &[
    "test-connection",
    "test-netconnection",
    "tnc",
    "resolve-dnsname",
];

/// 41 explicit non-`Get` commands allowed inside the read-only PowerShell sandbox.
/// Kept 1:1 identical with `tools/cst-pwsh/rules.json`.
pub(crate) const ALLOWED_NON_GET_COMMANDS: &[&str] = &[
    // Pipeline & object processing (28)
    "ForEach-Object",
    "Where-Object",
    "Select-Object",
    "Sort-Object",
    "Group-Object",
    "Measure-Object",
    "Measure-Command",
    "Compare-Object",
    "Format-Table",
    "Format-List",
    "Format-Wide",
    "Format-Custom",
    "ConvertTo-Json",
    "ConvertFrom-Json",
    "ConvertTo-Csv",
    "ConvertFrom-Csv",
    "ConvertTo-Xml",
    "ConvertTo-Html",
    "ConvertFrom-StringData",
    "ConvertFrom-SddlString",
    "Select-String",
    "Out-String",
    "Out-Default",
    "Out-Null",
    "Write-Output",
    "Write-Warning",
    "Write-Error",
    "New-TimeSpan",
    // Path & registry helpers (4)
    "Test-Path",
    "Resolve-Path",
    "Join-Path",
    "Split-Path",
    // Network & security diagnostics (9)
    "Test-Connection",
    "Test-NetConnection",
    "Resolve-DnsName",
    "Find-NetRoute",
    "Find-NetIPsecRule",
    "Show-NetFirewallRule",
    "Show-NetIPsecRule",
    "Confirm-SecureBootUEFI",
    "Test-Certificate",
];

/// 6 whole-module deny list (never indexed, never loaded).
pub(crate) const DENIED_MODULES: &[&str] = &[
    "BitLocker",
    "LAPS",
    "Kds",
    "Microsoft.WSMan.Management",
    "PSDesiredStateConfiguration",
    "WindowsUpdate",
];

/// 17 special `Get-*` command names blocked inside allowed modules (incl. PS 7 additions).
pub(crate) const DENIED_GET_COMMANDS: &[&str] = &[
    "Get-WmiObject",
    "Get-Content",
    "Get-FileHash",
    "Get-PfxCertificate",
    "Get-PfxData",
    "Get-AppLockerFileInformation",
    "Get-AuthenticodeSignature",
    "Get-Certificate",
    "Get-StorageDiagnosticInfo",
    "Get-StorageDiagnosticInfoInternal",
    "Get-DeliveryOptimizationLog",
    "Get-Clipboard",
    "Get-Credential",
    "Get-PSSession",
    "Get-Error",
    "Get-CmsMessage",
    "Get-PSHostProcessInfo",
];

/// 9 WMI file/directory classes blocked by L1b AST rule A5.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const DENIED_WMI_FILE_CLASSES: &[&str] = &[
    "CIM_LogicalFile",
    "CIM_DataFile",
    "CIM_Directory",
    "Win32_Directory",
    "Win32_ShortcutFile",
    "Win32_CodecFile",
    "Win32_PageFile",
    "Win32_PageFileUsage",
    "Win32_NTEventLogFile",
];

const DENIED_BUILTIN_ALIASES: &[&str] = &[
    "gc", "cat", "type", "gwmi", "gcb", "gsn", "iex", "saps", "start", "icm", "ipmo",
];

const MAX_MANIFEST_BYTES: u64 = 512 * 1024;
const MAX_PSM1_BYTES: u64 = 1024 * 1024;

pub(crate) fn is_denied_module(name: &str) -> bool {
    DENIED_MODULES.iter().any(|m| m.eq_ignore_ascii_case(name))
}

pub(crate) fn is_default_runspace_module(name: &str) -> bool {
    DEFAULT_RUNSPACE_MODULES
        .iter()
        .any(|m| m.eq_ignore_ascii_case(name))
}

pub(crate) fn is_command_allowed_by_name(name: &str) -> bool {
    if DENIED_GET_COMMANDS
        .iter()
        .any(|d| d.eq_ignore_ascii_case(name))
    {
        return false;
    }
    if ALLOWED_NON_GET_COMMANDS
        .iter()
        .any(|a| a.eq_ignore_ascii_case(name))
    {
        return true;
    }
    name.len() > 4 && name.as_bytes()[..4].eq_ignore_ascii_case(b"get-")
}

fn is_safe_module_dir_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && !name.ends_with('.')
}

fn looks_like_write_alias(alias_lower: &str) -> bool {
    if DENIED_BUILTIN_ALIASES.contains(&alias_lower) {
        return true;
    }
    const WRITE_PREFIXES: &[&str] = &[
        "set-",
        "new-",
        "remove-",
        "add-",
        "clear-",
        "stop-",
        "start-",
        "restart-",
        "disable-",
        "enable-",
        "reset-",
        "rename-",
        "update-",
        "install-",
        "uninstall-",
        "invoke-",
        "register-",
        "unregister-",
        "grant-",
        "revoke-",
        "mount-",
        "dismount-",
        "format-",
        "repair-",
        "initialize-",
    ];
    WRITE_PREFIXES.iter().any(|p| alias_lower.starts_with(p))
}

/// Static lookup index mapping lowercase command/alias names to their System32 module folder name.
#[derive(Debug, Default)]
pub(crate) struct ModuleIndex {
    command_to_module: HashMap<String, String>,
}

impl ModuleIndex {
    pub(crate) fn global() -> &'static Self {
        static INDEX: OnceLock<ModuleIndex> = OnceLock::new();
        INDEX.get_or_init(|| {
            let Ok(sys_dir) = cst_os::system_directory() else {
                return Self::default();
            };
            let modules_root = sys_dir
                .join("WindowsPowerShell")
                .join("v1.0")
                .join("Modules");
            Self::scan_dir(&modules_root)
        })
    }

    pub(crate) fn scan_dir(modules_root: &Path) -> Self {
        let mut command_to_module = HashMap::new();
        if sandbox::is_reparse_point(modules_root) {
            return Self::default();
        }
        let Ok(entries) = std::fs::read_dir(modules_root) else {
            return Self { command_to_module };
        };

        let mut module_dirs: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !is_safe_module_dir_name(&name) || is_denied_module(&name) {
                continue;
            }
            let path = entry.path();
            if sandbox::is_reparse_point(&path) || !path.is_dir() {
                continue;
            }
            module_dirs.push((name, path));
        }
        module_dirs.sort_by_key(|a| a.0.to_ascii_lowercase());

        for (mod_name, mod_dir) in module_dirs {
            let module_key = mod_name.to_ascii_lowercase();
            let (commands, aliases) = extract_module_exports(&mod_name, &mod_dir);
            let mut has_allowed_cmd = false;
            for cmd in commands {
                if is_command_allowed_by_name(&cmd) {
                    has_allowed_cmd = true;
                    let lower = cmd.to_ascii_lowercase();
                    command_to_module.insert(format!("{module_key}\\{lower}"), mod_name.clone());
                    command_to_module
                        .entry(lower)
                        .or_insert_with(|| mod_name.clone());
                }
            }
            if has_allowed_cmd {
                for alias in aliases {
                    let lower = alias.to_ascii_lowercase();
                    if !lower.is_empty() && !looks_like_write_alias(&lower) {
                        command_to_module
                            .insert(format!("{module_key}\\{lower}"), mod_name.clone());
                        command_to_module
                            .entry(lower)
                            .or_insert_with(|| mod_name.clone());
                    }
                }
            }
        }

        // Ensure `tnc` alias routes to `NetTCPIP` when present in index.
        if let Some(net_mod) = command_to_module.get("test-netconnection").cloned() {
            command_to_module.entry("tnc".to_owned()).or_insert(net_mod);
        }

        Self { command_to_module }
    }

    /// Resolve a raw command name, keeping any explicit System32 module qualifier.
    pub(crate) fn lookup_module(&self, raw_command: &str) -> Option<&str> {
        self.command_to_module
            .get(&raw_command.to_ascii_lowercase())
            .map(String::as_str)
    }

    #[cfg(all(test, windows))]
    pub(crate) fn len(&self) -> usize {
        self.command_to_module.len()
    }
}

fn read_text_bounded(path: &Path, max_bytes: u64) -> Option<String> {
    if sandbox::is_reparse_point(path) {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > max_bytes {
        return None;
    }
    Some(crate::ps_common::decode_console_bytes(&bytes))
}

fn locate_module_manifest_dir(mod_name: &str, mod_dir: &Path) -> (PathBuf, Option<PathBuf>) {
    let manifest = format!("{mod_name}.psd1");
    let script = format!("{mod_name}.psm1");
    let mut candidates = Vec::new();
    for entry in std::fs::read_dir(mod_dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let Some(version) = name.to_str().and_then(|v| {
            if !v.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
                return None;
            }
            v.split('.')
                .map(str::parse::<i32>)
                .collect::<Result<Vec<_>, _>>()
                .ok()
        }) else {
            continue;
        };
        if (2..=4).contains(&version.len()) && !sandbox::is_reparse_point(&path) && path.is_dir() {
            candidates.push((version, path));
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    for dir in std::iter::once(mod_dir.to_owned()).chain(candidates.into_iter().map(|(_, p)| p)) {
        let psd1 = dir.join(&manifest);
        if !sandbox::is_reparse_point(&psd1) && psd1.is_file() {
            return (dir, Some(psd1));
        }
        let psm1 = dir.join(&script);
        if !sandbox::is_reparse_point(&psm1) && psm1.is_file() {
            return (dir, None);
        }
    }
    (mod_dir.to_path_buf(), None)
}

fn extract_module_exports(mod_name: &str, mod_dir: &Path) -> (Vec<String>, Vec<String>) {
    let (base_dir, manifest_path) = locate_module_manifest_dir(mod_name, mod_dir);
    let mut commands = Vec::new();
    let mut aliases = Vec::new();
    let mut need_psm1_fallback = false;

    if let Some(psd1) = manifest_path
        && let Some(text) = read_text_bounded(&psd1, MAX_MANIFEST_BYTES)
    {
        for field in ["CmdletsToExport", "FunctionsToExport"] {
            let vals = parse_psd1_string_list(&text, field);
            if vals.iter().any(|v| v == "*") {
                need_psm1_fallback = true;
            }
            for v in vals {
                if v != "*" && !v.contains('*') {
                    commands.push(v);
                }
            }
        }
        for v in parse_psd1_string_list(&text, "AliasesToExport") {
            if v != "*" && !v.contains('*') {
                aliases.push(v);
            }
        }
    } else {
        need_psm1_fallback = true;
    }

    if need_psm1_fallback || commands.is_empty() {
        let psm_cmds = scan_psm1_functions(&base_dir);
        let seen: HashSet<String> = commands.iter().map(|c| c.to_ascii_lowercase()).collect();
        for cmd in psm_cmds {
            if !seen.contains(&cmd.to_ascii_lowercase()) {
                commands.push(cmd);
            }
        }
    }

    (commands, aliases)
}

fn skip_trivia(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() {
        match bytes[pos] {
            b if b.is_ascii_whitespace() => pos += 1,
            b'#' => {
                while pos < bytes.len() && !matches!(bytes[pos], b'\r' | b'\n') {
                    pos += 1;
                }
            }
            b'<' if bytes.get(pos + 1) == Some(&b'#') => {
                pos = super::guard::skip_block_comment(bytes, pos);
            }
            _ => break,
        }
    }
    pos
}

/// Parse only literal export lists at the manifest root. A comma continues
/// a bare list across lines; nested metadata is not an export declaration.
fn parse_psd1_string_list(text: &str, field_name: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut pos = 0;
    let mut depth = 0usize;
    let mut out = Vec::new();
    loop {
        pos = skip_trivia(bytes, pos);
        let Some(&ch) = bytes.get(pos) else { break };
        let key = match ch {
            b'\'' | b'"' => {
                let (key, end) = read_quoted_literal(text, pos);
                pos = end;
                key
            }
            b if b.is_ascii_alphabetic() || b == b'_' => {
                let start = pos;
                while pos < bytes.len()
                    && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_')
                {
                    pos += 1;
                }
                text[start..pos].to_owned()
            }
            _ => {
                if ch == b'{' {
                    depth += 1;
                }
                if ch == b'}' {
                    depth = depth.saturating_sub(1);
                }
                pos += 1;
                continue;
            }
        };
        if depth != 1 || !key.eq_ignore_ascii_case(field_name) {
            continue;
        }
        pos = skip_trivia(bytes, pos);
        if bytes.get(pos) != Some(&b'=') {
            continue;
        }
        pos = skip_trivia(bytes, pos + 1);
        let array = bytes[pos..].starts_with(b"@(");
        if array {
            pos += 2;
        }
        loop {
            pos = skip_trivia(bytes, pos);
            if !matches!(bytes.get(pos), Some(b'\'' | b'"')) {
                break;
            }
            let (value, end) = read_quoted_literal(text, pos);
            if !value.is_empty() {
                out.push(value);
            }
            pos = skip_trivia(bytes, end);
            if bytes.get(pos) == Some(&b',') {
                pos += 1;
            } else if !array {
                break;
            }
        }
    }
    out
}

fn read_quoted_literal(text: &str, start: usize) -> (String, usize) {
    let bytes = text.as_bytes();
    let quote = bytes[start];
    let mut pos = start + 1;
    let mut buf = String::new();
    while pos < bytes.len() {
        let ch = text[pos..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        if quote == b'"' && ch == '`' && pos + 1 < bytes.len() {
            let next_ch = text[pos + 1..].chars().next().unwrap();
            buf.push(next_ch);
            pos += 1 + next_ch.len_utf8();
            continue;
        }
        if ch as u32 == u32::from(quote) {
            pos += ch_len;
            if quote == b'\'' && pos < bytes.len() && bytes[pos] == b'\'' {
                buf.push('\'');
                pos += 1;
                continue;
            }
            break;
        }
        buf.push(ch);
        pos += ch_len;
    }
    (buf.trim().to_owned(), pos)
}

/// Fallback scanner for inbox modules lacking `.psd1` (e.g. `UEV`, `AppvClient`, `HostNetworkingService`).
fn scan_psm1_functions(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_psm1 = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("psm1"));
        if !is_psm1 {
            continue;
        }
        let Some(text) = read_text_bounded(&path, MAX_PSM1_BYTES) else {
            continue;
        };
        for line in text.lines() {
            let trimmed = line.trim_start();
            let Some((keyword, rest)) = trimmed.split_once(char::is_whitespace) else {
                continue;
            };
            if !keyword.eq_ignore_ascii_case("function") && !keyword.eq_ignore_ascii_case("filter")
            {
                continue;
            }
            let rest = rest.trim_start();
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                .collect();
            if name.contains('-') && !name.starts_with('-') {
                found.push(name);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json_string_array(root: &serde_json::Value, key: &str) -> Vec<String> {
        root.get(key)
            .and_then(serde_json::Value::as_array)
            .unwrap_or_else(|| panic!("missing array {key} in tools/cst-pwsh/rules.json"))
            .iter()
            .map(|v| {
                v.as_str()
                    .unwrap_or_else(|| panic!("non-string element in {key}"))
                    .to_owned()
            })
            .collect()
    }

    #[test]
    fn rust_and_rules_json_match_exactly() {
        let raw = include_str!("../../../../tools/cst-pwsh/rules.json");
        let rules: serde_json::Value =
            serde_json::from_str(raw).expect("valid tools/cst-pwsh/rules.json");

        let json_allowed = json_string_array(&rules, "allowedNonGet");
        let rust_allowed: Vec<String> = ALLOWED_NON_GET_COMMANDS
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        assert_eq!(rust_allowed.len(), 41);
        assert_eq!(json_allowed, rust_allowed, "ALLOWED_NON_GET mismatch");

        let json_denied_mods = json_string_array(&rules, "deniedModules");
        let rust_denied_mods: Vec<String> =
            DENIED_MODULES.iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(rust_denied_mods.len(), 6);
        assert_eq!(
            json_denied_mods, rust_denied_mods,
            "DENIED_MODULES mismatch"
        );

        let json_denied_get = json_string_array(&rules, "deniedGet");
        let rust_denied_get: Vec<String> = DENIED_GET_COMMANDS
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        assert_eq!(rust_denied_get.len(), 17);
        assert_eq!(json_denied_get, rust_denied_get, "DENIED_GET mismatch");

        let json_denied_wmi = json_string_array(&rules, "deniedWmiFileClasses");
        let rust_denied_wmi: Vec<String> = DENIED_WMI_FILE_CLASSES
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        assert_eq!(rust_denied_wmi.len(), 9);
        assert_eq!(
            json_denied_wmi, rust_denied_wmi,
            "DENIED_WMI_FILE_CLASSES mismatch"
        );

        let json_fast = json_string_array(&rules, "fastModules");
        let rust_fast: Vec<String> = PRELOADED_FAST_MODULES
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        assert_eq!(json_fast, rust_fast, "FAST_MODULES mismatch");

        let json_default = json_string_array(&rules, "defaultRunspaceModules");
        let rust_default: Vec<String> = DEFAULT_RUNSPACE_MODULES
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        assert_eq!(
            json_default, rust_default,
            "DEFAULT_RUNSPACE_MODULES mismatch"
        );
    }

    #[test]
    fn manifest_export_lists_support_quoted_keys_comments_and_unicode() {
        assert_eq!(
            parse_psd1_string_list(
                r#"@{ 'CmdletsToExport' = 'Get-One', # note
                       "Get-Two"; Description = 'Get-Note' }"#,
                "CmdletsToExport",
            ),
            ["Get-One", "Get-Two"]
        );
        assert_eq!(
            parse_psd1_string_list(
                "@{ FunctionsToExport = @('Get-A', <# 'Get-Fake' #> 'Get-B') }",
                "FunctionsToExport",
            ),
            ["Get-A", "Get-B"]
        );
        assert!(!is_command_allowed_by_name("诊断模块"));
    }

    #[test]
    fn parses_psd1_lists_and_excludes_denied_modules_and_write_commands() {
        let dir = std::env::temp_dir().join(format!("cst-modidx-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("NetTCPIP")).unwrap();
        std::fs::create_dir_all(dir.join("BitLocker")).unwrap();
        std::fs::create_dir_all(dir.join("CustomPsmOnly")).unwrap();

        std::fs::write(
            dir.join("NetTCPIP/NetTCPIP.psd1"),
            r#"@{
                # comment mentioning CmdletsToExport = @('Fake-Cmd')
                CmdletsToExport = @(
                    'Get-NetIPAddress',
                    'Set-NetIPAddress',
                    'Test-NetConnection',
                    'Find-NetRoute'
                )
                AliasesToExport = @('tnc', 'Set-BadAlias')
            }"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("BitLocker/BitLocker.psd1"),
            r#"@{ FunctionsToExport = @('Get-BitLockerVolume') }"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("CustomPsmOnly/CustomPsmOnly.psm1"),
            "# 本地化说明\nfunction Get-CustomDiag {\n}\nfunction Set-CustomDiag {\n}\nfunction Get-NetIPAddress {\n}\n",
        )
        .unwrap();

        for (version, export) in [
            ("2.0", "Get-Old"),
            ("10.0", "Get-Current"),
            ("2147483648.0", "Get-OutOfRange"),
            ("+20.0.0", "Get-InvalidVersion"),
            ("docs", "Get-Note"),
        ] {
            let child = dir.join("Versioned").join(version);
            std::fs::create_dir_all(&child).unwrap();
            std::fs::write(
                child.join("Versioned.psd1"),
                format!("@{{ CmdletsToExport = '{export}' }}"),
            )
            .unwrap();
        }
        let idx = ModuleIndex::scan_dir(&dir);
        assert_eq!(idx.lookup_module("Get-Current"), Some("Versioned"));
        assert_eq!(idx.lookup_module("Get-Old"), None);
        assert_eq!(idx.lookup_module("Get-Note"), None);
        assert_eq!(idx.lookup_module("Get-NetIPAddress"), Some("CustomPsmOnly"));
        assert_eq!(idx.lookup_module("Unknown\\Get-NetIPAddress"), None);
        assert_eq!(
            idx.lookup_module("NetTCPIP\\Get-NetIPAddress"),
            Some("NetTCPIP")
        );
        assert_eq!(idx.lookup_module("Test-NetConnection"), Some("NetTCPIP"));
        assert_eq!(idx.lookup_module("tnc"), Some("NetTCPIP"));
        assert_eq!(idx.lookup_module("Find-NetRoute"), Some("NetTCPIP"));
        assert_eq!(idx.lookup_module("Set-NetIPAddress"), None);
        assert_eq!(idx.lookup_module("Set-BadAlias"), None);
        assert_eq!(idx.lookup_module("Get-BitLockerVolume"), None);
        assert_eq!(idx.lookup_module("Get-CustomDiag"), Some("CustomPsmOnly"));
        assert_eq!(idx.lookup_module("Set-CustomDiag"), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn global_system32_index_resolves_inbox_modules_and_blocks_denied() {
        let idx = ModuleIndex::global();
        assert!(
            idx.len() > 100,
            "expected >100 inbox commands, got {}",
            idx.len()
        );
        assert_eq!(idx.lookup_module("Get-NetIPAddress"), Some("NetTCPIP"));
        assert_eq!(idx.lookup_module("Test-NetConnection"), Some("NetTCPIP"));
        assert_eq!(idx.lookup_module("tnc"), Some("NetTCPIP"));
        assert_eq!(idx.lookup_module("Resolve-DnsName"), Some("DnsClient"));
        assert_eq!(
            idx.lookup_module("Get-DnsClientServerAddress"),
            Some("DnsClient")
        );
        assert_eq!(idx.lookup_module("Get-Disk"), Some("Storage"));
        assert_eq!(idx.lookup_module("Format-Volume"), None);
        assert_eq!(idx.lookup_module("Format-SecureBootUEFI"), None);
        assert_eq!(idx.lookup_module("Get-BitLockerVolume"), None);
        assert_eq!(idx.lookup_module("Get-WindowsUpdateLog"), None);
        assert_eq!(idx.lookup_module("Get-StorageDiagnosticInfo"), None);
        assert_eq!(idx.lookup_module("Get-DeliveryOptimizationLog"), None);
        assert_eq!(idx.lookup_module("Test-WSMan"), None);
    }
}
