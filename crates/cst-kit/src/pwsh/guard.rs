//! L1a lightweight Rust pre-check and multiline-aware command extractor for `pwsh`.
//!
//! Runs in < 0.5 ms before touching the persistent PowerShell Worker:
//! - Rejects blank scripts, > 16 KiB scripts, and NUL bytes.
//! - Rejects network probe commands immediately under `CST_OFFLINE=1`.
//! - Extracts candidate command heads across multiline scripts, `#` / `<# #>` comments,
//!   single/double/here strings, `$()` subexpressions, and `@()` array subexpressions
//!   to compute `needModules` via `ModuleIndex`.

use std::collections::HashSet;

use super::module_index::{
    ModuleIndex, NETWORK_PROBE_COMMANDS, is_default_runspace_module, is_denied_module,
};

pub(crate) const MAX_SCRIPT_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PrecheckOk {
    pub(crate) need_modules: Vec<String>,
    pub(crate) offline: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GuardReject {
    pub(crate) rule: &'static str,
    pub(crate) message: String,
}

pub(crate) fn precheck_script(code: &str, index: &ModuleIndex) -> Result<PrecheckOk, GuardReject> {
    precheck_script_with_offline(code, index, cst_os::is_offline_env_enabled())
}

pub(crate) fn precheck_script_with_offline(
    code: &str,
    index: &ModuleIndex,
    offline: bool,
) -> Result<PrecheckOk, GuardReject> {
    if code.trim().is_empty() {
        return Err(GuardReject {
            rule: "L1A_EMPTY",
            message: "PowerShell 脚本不能为空。".to_owned(),
        });
    }
    if code.len() > MAX_SCRIPT_BYTES {
        return Err(GuardReject {
            rule: "L1A_SIZE",
            message: format!(
                "PowerShell 脚本超过 {} KiB 上限，请精简查询或在 codemode 中分步处理。",
                MAX_SCRIPT_BYTES / 1024
            ),
        });
    }
    if code.contains('\0') {
        return Err(GuardReject {
            rule: "L1A_NUL",
            message: "PowerShell 脚本包含非法 NUL 字节。".to_owned(),
        });
    }

    let commands = extract_candidate_commands(code);

    if offline {
        for cmd in &commands {
            let bare = cmd.rsplit_once('\\').map_or(cmd.as_str(), |(_, t)| t);
            if NETWORK_PROBE_COMMANDS
                .iter()
                .any(|p| p.eq_ignore_ascii_case(bare))
            {
                return Err(GuardReject {
                    rule: "A7",
                    message: format!(
                        "当前处于离线模式（CST_OFFLINE=1），已关闭网络发包探针 {bare}。"
                    ),
                });
            }
        }
    }

    let mut need_modules = Vec::new();
    let mut seen_mods: HashSet<String> = HashSet::new();
    for cmd in &commands {
        if let Some(mod_name) = index.lookup_module(cmd)
            && !is_default_runspace_module(mod_name)
            && !is_denied_module(mod_name)
        {
            let key = mod_name.to_ascii_lowercase();
            if seen_mods.insert(key) {
                need_modules.push(mod_name.to_owned());
            }
        }
    }

    Ok(PrecheckOk {
        need_modules,
        offline,
    })
}

/// Multiline-aware coarse command-head extractor for `needModules` routing.
/// Properly skips comments (`#`, `<# #>`), single/double/here strings, and descends into
/// `"$(...)"` interpolated subexpressions so commands inside string interpolation also
/// trigger transparent System32 module loading.
pub(crate) fn extract_candidate_commands(code: &str) -> Vec<String> {
    // Process embedded expressions iteratively. Even malformed input within
    // the byte budget must not exhaust the host thread's stack.
    let mut pending = vec![code];
    let mut out = Vec::new();
    while let Some(src) = pending.pop() {
        scan_segment(src, &mut out, &mut pending);
    }
    out.sort_by_key(|s| s.as_ptr());
    out.into_iter().map(str::to_owned).collect()
}

pub(super) fn skip_block_comment(bytes: &[u8], start: usize) -> usize {
    let mut pos = start + 2;
    let mut depth = 1;
    while pos + 1 < bytes.len() {
        match &bytes[pos..pos + 2] {
            b"<#" => depth += 1,
            b"#>" => depth -= 1,
            _ => {
                pos += 1;
                continue;
            }
        }
        pos += 2;
        if depth == 0 {
            return pos;
        }
    }
    bytes.len()
}

fn scan_segment<'a>(src: &'a str, out: &mut Vec<&'a str>, pending: &mut Vec<&'a str>) {
    let bytes = src.as_bytes();
    let mut pos = 0usize;
    let mut expect_cmd = true;
    let mut pending_assign_lhs = false;

    while pos < bytes.len() {
        let b = bytes[pos];

        // Line / block comments
        if b == b'#' {
            while pos < bytes.len() && !matches!(bytes[pos], b'\n' | b'\r') {
                pos += 1;
            }
            continue;
        }
        if b == b'<' && pos + 1 < bytes.len() && bytes[pos + 1] == b'#' {
            pos = skip_block_comment(bytes, pos);
            continue;
        }

        // Backtick line continuation keeps the current command alive across lines
        if b == b'`' {
            if pos + 1 < bytes.len() && bytes[pos + 1] == b'\n' {
                pos += 2;
                continue;
            }
            if pos + 2 < bytes.len() && bytes[pos + 1] == b'\r' && bytes[pos + 2] == b'\n' {
                pos += 3;
                continue;
            }
            pos = (pos + 2).min(bytes.len());
            continue;
        }

        // Statement / pipeline / block boundaries reset command-head expectation
        if matches!(b, b'\n' | b'\r' | b';' | b'|' | b'{' | b'}' | b'(' | b')') {
            expect_cmd = !matches!(b, b')' | b'}');
            pending_assign_lhs = false;
            pos += 1;
            continue;
        }

        // Subexpression openings `$(` and `@(`
        if matches!(b, b'$' | b'@') && pos + 1 < bytes.len() && bytes[pos + 1] == b'(' {
            expect_cmd = true;
            pending_assign_lhs = false;
            pos += 2;
            continue;
        }

        // Here-strings `@' ... '@` and `@" ... "@`
        if b == b'@' && pos + 1 < bytes.len() && matches!(bytes[pos + 1], b'\'' | b'"') {
            let quote = bytes[pos + 1];
            if let Some(after_nl) = skip_here_string_header(bytes, pos + 2) {
                pos = skip_here_string_body(src, after_nl, quote, pending);
                expect_cmd = false;
                pending_assign_lhs = false;
                continue;
            }
        }

        // Single-quoted string (no interpolation)
        if expect_cmd
            && matches!(b, b'\'' | b'"')
            && src[..pos].trim_end().ends_with(['&', '.'])
            && let Some(end) = bytes[pos + 1..].iter().position(|&c| c == b)
        {
            let name = &src[pos + 1..pos + 1 + end];
            if name.bytes().all(is_cmd_cont_byte) {
                out.push(name);
            }
        }
        if single_quote_width(bytes, pos) != 0 {
            let was_expect_cmd = expect_cmd;
            pos = skip_single_quoted_string(bytes, pos);
            expect_cmd = false;
            pending_assign_lhs = was_expect_cmd && next_non_ws_is_single_eq(bytes, pos);
            continue;
        }

        // Double-quoted string (scan `$(...)` subexpressions inside)
        if double_quote_width(bytes, pos) != 0 {
            let was_expect_cmd = expect_cmd;
            pos = skip_double_quoted_string(src, pos, pending);
            expect_cmd = false;
            pending_assign_lhs = was_expect_cmd && next_non_ws_is_single_eq(bytes, pos);
            continue;
        }

        // Horizontal whitespace
        if matches!(b, b' ' | b'\t') {
            pos += 1;
            continue;
        }

        // Assignment `=` after variable LHS resets command-head expectation (e.g. `$ips = Get-NetIPAddress`)
        if b == b'=' {
            if pending_assign_lhs && bytes.get(pos + 1) != Some(&b'=') {
                expect_cmd = true;
                pending_assign_lhs = false;
            }
            pos += 1;
            continue;
        }

        // Compound assignments after a variable/member/index LHS.
        if matches!(b, b'+' | b'-' | b'*' | b'/' | b'%')
            && pending_assign_lhs
            && bytes.get(pos + 1) == Some(&b'=')
        {
            expect_cmd = true;
            pending_assign_lhs = false;
            pos += 2;
            continue;
        }

        // PS 7 null-coalescing `??` / `??=` and ternary `?` / `:` boundaries reset command-head expectation
        if b == b'?' {
            if pos + 1 < bytes.len() && bytes[pos + 1] == b'?' {
                let step = if pos + 2 < bytes.len() && bytes[pos + 2] == b'=' {
                    3
                } else {
                    2
                };
                expect_cmd = true;
                pending_assign_lhs = false;
                pos += step;
                continue;
            }
            let prev_ws = pos > 0 && matches!(bytes[pos - 1], b' ' | b'\t' | b')');
            let next_ws =
                pos + 1 < bytes.len() && matches!(bytes[pos + 1], b' ' | b'\t' | b'\r' | b'\n');
            if prev_ws && next_ws {
                expect_cmd = true;
                pending_assign_lhs = false;
                pos += 1;
                continue;
            }
        }
        if b == b':' {
            let prev_ws = pos > 0 && matches!(bytes[pos - 1], b' ' | b'\t' | b')');
            let next_ws =
                pos + 1 < bytes.len() && matches!(bytes[pos + 1], b' ' | b'\t' | b'\r' | b'\n');
            if prev_ws && next_ws {
                expect_cmd = true;
                pending_assign_lhs = false;
                pos += 1;
                continue;
            }
        }

        // Logical `&&` / `||` or call operator `&`
        if b == b'&' {
            if pos + 1 < bytes.len() && bytes[pos + 1] == b'&' {
                expect_cmd = true;
                pending_assign_lhs = false;
                pos += 2;
            } else {
                expect_cmd = true;
                pending_assign_lhs = false;
                pos += 1;
            }
            continue;
        }

        // Variable at statement head (`$x = Get-Foo`)
        if b == b'$' {
            pos = skip_variable(src, pos);
            if expect_cmd {
                pending_assign_lhs = true;
                expect_cmd = false;
            }
            continue;
        }

        // Type literal `[array]$x = Get-Foo` or indexed LHS `$r['k'] = Get-Foo`
        if b == b'[' {
            let after = skip_bracket_expr(src, pos, pending);
            if pending_assign_lhs {
                pos = after;
                expect_cmd = false;
                pending_assign_lhs = true;
                continue;
            }
            if expect_cmd {
                let mut probe = after;
                while probe < bytes.len() && matches!(bytes[probe], b' ' | b'\t') {
                    probe += 1;
                }
                pos = after;
                expect_cmd = probe < bytes.len() && matches!(bytes[probe], b'$' | b'[');
                pending_assign_lhs = false;
                continue;
            }
            pos = after;
            expect_cmd = false;
            pending_assign_lhs = false;
            continue;
        }

        // Member access on assignment LHS (`$r.adapters = Get-NetAdapter`, `$r.'k' = ...`)
        if b == b'.' && pending_assign_lhs {
            pos += 1;
            if single_quote_width(bytes, pos) != 0 {
                pos = skip_single_quoted_string(bytes, pos);
                continue;
            }
            if double_quote_width(bytes, pos) != 0 {
                pos = skip_double_quoted_string(src, pos, pending);
                continue;
            }
            if bytes.get(pos) == Some(&b'$') {
                pos = skip_variable(src, pos);
                continue;
            }
            let after = skip_name(src, pos, false);
            if after != pos {
                pos = after;
                continue;
            }
            pending_assign_lhs = false;
            continue;
        }

        // Dot sourcing operator `. cmd`
        if b == b'.'
            && expect_cmd
            && pos + 1 < bytes.len()
            && matches!(bytes[pos + 1], b' ' | b'\t')
        {
            pos += 1;
            continue;
        }

        // Word token
        if is_cmd_start_byte(b) {
            let start = pos;
            while pos < bytes.len() && is_cmd_cont_byte(bytes[pos]) {
                pos += 1;
            }
            let word = &src[start..pos];
            if expect_cmd {
                if is_keyword_before_expr(word) {
                    // Stay ready for the next statement/command after keyword
                    expect_cmd = true;
                } else {
                    pending_assign_lhs = src[pos..].trim_start().starts_with('=');
                    if !pending_assign_lhs {
                        out.push(word);
                    }
                    expect_cmd = false;
                }
            }
            continue;
        }

        // Any other punctuation / operator
        expect_cmd = false;
        pending_assign_lhs = false;
        pos += 1;
    }
}

fn is_cmd_start_byte(b: u8) -> bool {
    b.is_ascii_alphabetic() || matches!(b, b'_' | b'\\')
}

fn skip_name(src: &str, mut pos: usize, scoped: bool) -> usize {
    for ch in src[pos..].chars() {
        if ch.is_alphanumeric() || ch == '_' || (scoped && ch == ':') {
            pos += ch.len_utf8();
        } else {
            break;
        }
    }
    pos
}

fn skip_variable(src: &str, start: usize) -> usize {
    let bytes = src.as_bytes();
    let mut pos = start + 1;
    if bytes.get(pos) != Some(&b'{') {
        return skip_name(src, pos, true);
    }
    pos += 1;
    while pos < bytes.len() {
        match bytes[pos] {
            b'}' => return pos + 1,
            b'`' => pos = (pos + 2).min(bytes.len()),
            _ => pos += 1,
        }
    }
    pos
}

fn next_non_ws_is_single_eq(bytes: &[u8], mut pos: usize) -> bool {
    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
        pos += 1;
    }
    pos < bytes.len() && bytes[pos] == b'=' && bytes.get(pos + 1) != Some(&b'=')
}

fn single_quote_width(bytes: &[u8], pos: usize) -> usize {
    match bytes.get(pos..) {
        Some([b'\'', ..]) => 1,
        Some([0xe2, 0x80, 0x98..=0x9b, ..]) => 3, // ‘ ’ ‚ ‛
        _ => 0,
    }
}

fn double_quote_width(bytes: &[u8], pos: usize) -> usize {
    match bytes.get(pos..) {
        Some([b'"', ..]) => 1,
        Some([0xe2, 0x80, 0x9c..=0x9e, ..]) => 3, // “ ” „
        _ => 0,
    }
}

fn skip_single_quoted_string(bytes: &[u8], mut pos: usize) -> usize {
    pos += single_quote_width(bytes, pos);
    while pos < bytes.len() {
        let width = single_quote_width(bytes, pos);
        if width != 0 {
            pos += width;
            let escaped = single_quote_width(bytes, pos);
            if escaped != 0 {
                pos += escaped;
                continue;
            }
            break;
        }
        pos += 1;
    }
    pos
}

fn skip_bracket_expr<'a>(src: &'a str, mut pos: usize, pending: &mut Vec<&'a str>) -> usize {
    let bytes = src.as_bytes();
    let mut depth = 0usize;
    while pos < bytes.len() {
        match bytes[pos] {
            b'[' => {
                depth += 1;
                pos += 1;
            }
            b']' => {
                pos += 1;
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return pos;
                }
            }
            _ if single_quote_width(bytes, pos) != 0 => pos = skip_single_quoted_string(bytes, pos),
            _ if double_quote_width(bytes, pos) != 0 => {
                pos = skip_double_quoted_string(src, pos, pending)
            }
            b'(' => {
                let start = pos + 1;
                let end = find_matching_paren(bytes, start);
                pending.push(&src[start..end]);
                pos = (end + 1).min(bytes.len());
            }
            b'<' if bytes.get(pos + 1) == Some(&b'#') => pos = skip_block_comment(bytes, pos),
            b'#' => {
                while pos < bytes.len() && !matches!(bytes[pos], b'\r' | b'\n') {
                    pos += 1;
                }
            }
            b'@' if bytes
                .get(pos + 1)
                .is_some_and(|&b| matches!(b, b'\'' | b'"')) =>
            {
                if let Some(after_nl) = skip_here_string_header(bytes, pos + 2) {
                    pos = skip_here_string_body(src, after_nl, bytes[pos + 1], pending);
                } else {
                    pos += 1;
                }
            }
            _ => pos += 1,
        }
    }
    pos
}

fn is_cmd_cont_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'\\')
}

fn is_keyword_before_expr(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "if" | "elseif"
            | "else"
            | "while"
            | "for"
            | "foreach"
            | "switch"
            | "try"
            | "catch"
            | "finally"
            | "return"
            | "throw"
            | "do"
            | "in"
    )
}

fn skip_here_string_header(bytes: &[u8], mut pos: usize) -> Option<usize> {
    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
        pos += 1;
    }
    if pos < bytes.len() && bytes[pos] == b'\r' {
        pos += 1;
    }
    if pos < bytes.len() && bytes[pos] == b'\n' {
        Some(pos + 1)
    } else {
        None
    }
}

fn skip_here_string_body<'a>(
    src: &'a str,
    mut pos: usize,
    quote: u8,
    pending: &mut Vec<&'a str>,
) -> usize {
    let bytes = src.as_bytes();
    let start = pos;
    while pos < bytes.len() {
        if bytes[pos..].starts_with(&[quote, b'@']) {
            break;
        }
        pos = bytes[pos..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(bytes.len(), |rel| pos + rel + 1);
    }
    if quote == b'"' {
        scan_embedded_subexpressions(&src[start..pos], pending);
    }
    (pos + 2).min(bytes.len())
}

fn skip_double_quoted_string<'a>(src: &'a str, start: usize, pending: &mut Vec<&'a str>) -> usize {
    let bytes = src.as_bytes();
    let mut pos = start + double_quote_width(bytes, start);
    while pos < bytes.len() {
        let b = bytes[pos];
        if b == b'`' && pos + 1 < bytes.len() {
            pos += 2;
            continue;
        }
        if b == b'$' && pos + 1 < bytes.len() && bytes[pos + 1] == b'(' {
            let sub_start = pos + 2;
            let sub_end = find_matching_paren(bytes, sub_start);
            pending.push(&src[sub_start..sub_end]);
            pos = (sub_end + 1).min(bytes.len());
            continue;
        }
        let width = double_quote_width(bytes, pos);
        if width != 0 {
            pos += width;
            let escaped = double_quote_width(bytes, pos);
            if escaped != 0 {
                pos += escaped;
                continue;
            }
            return pos;
        }
        pos += 1;
    }
    bytes.len()
}

fn scan_embedded_subexpressions<'a>(line: &'a str, pending: &mut Vec<&'a str>) {
    let bytes = line.as_bytes();
    let mut pos = 0usize;
    while pos + 1 < bytes.len() {
        if bytes[pos] == b'`' {
            pos += 2;
            continue;
        }
        if bytes[pos] == b'$' && bytes[pos + 1] == b'(' {
            let sub_start = pos + 2;
            let sub_end = find_matching_paren(bytes, sub_start);
            pending.push(&line[sub_start..sub_end]);
            pos = (sub_end + 1).min(bytes.len());
            continue;
        }
        pos += 1;
    }
}

fn find_matching_paren(bytes: &[u8], start: usize) -> usize {
    let mut depth = 1usize;
    let mut pos = start;
    let mut in_single = false;
    let mut in_double = false;
    while pos < bytes.len() {
        let b = bytes[pos];
        if in_single {
            if b == b'\'' {
                if pos + 1 < bytes.len() && bytes[pos + 1] == b'\'' {
                    pos += 2;
                    continue;
                }
                in_single = false;
            }
            pos += 1;
            continue;
        }
        if in_double {
            if b == b'`' {
                pos += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
            pos += 1;
            continue;
        }
        match b {
            b'<' if bytes.get(pos + 1) == Some(&b'#') => {
                pos = skip_block_comment(bytes, pos);
                continue;
            }
            b'#' => {
                while pos < bytes.len() && !matches!(bytes[pos], b'\r' | b'\n') {
                    pos += 1;
                }
                continue;
            }
            b'`' => {
                pos += 2;
                continue;
            }
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return pos;
                }
            }
            _ => {}
        }
        pos += 1;
    }
    bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_oversized_and_nul_scripts() {
        let idx = ModuleIndex::default();
        assert_eq!(
            precheck_script_with_offline("   \n\t ", &idx, false)
                .unwrap_err()
                .rule,
            "L1A_EMPTY"
        );
        let huge = "a".repeat(MAX_SCRIPT_BYTES + 1);
        assert_eq!(
            precheck_script_with_offline(&huge, &idx, false)
                .unwrap_err()
                .rule,
            "L1A_SIZE"
        );
        assert_eq!(
            precheck_script_with_offline("Get-Date\0", &idx, false)
                .unwrap_err()
                .rule,
            "L1A_NUL"
        );
    }

    #[test]
    fn offline_blocks_network_probes_before_worker_while_ignoring_comments_and_strings() {
        let idx = ModuleIndex::default();
        for probe in [
            "Test-Connection 8.8.8.8 -Count 1",
            "Test-NetConnection 223.5.5.5 -Port 53",
            "tnc 8.8.8.8 -Port 443",
            "Resolve-DnsName example.com",
            "Write-Output \"$(Test-Connection 8.8.8.8 -Count 1)\"",
        ] {
            let err = precheck_script_with_offline(probe, &idx, true).unwrap_err();
            assert_eq!(err.rule, "A7", "expected offline block for: {probe}");
        }
        // Comments or plain string literals mentioning probe names must NOT trigger offline block
        let benign = "# Test-Connection 8.8.8.8\n<# Resolve-DnsName foo #>\nWrite-Output 'Test-NetConnection'";
        assert!(precheck_script_with_offline(benign, &idx, true).is_ok());
    }

    #[test]
    fn distinguishes_static_calls_here_string_boundaries_and_literal_probe_names() {
        let idx = ModuleIndex::default();
        for code in [
            "& 'tnc' example.invalid",
            ". \"Resolve-DnsName\" example.invalid",
            "# note\rTest-Connection example.invalid",
            "@'\ntext\n'@\ntnc example.invalid",
            "@\"\n$(\nResolve-DnsName example.invalid\n)\n\"@",
            "@{ result = Test-Connection example.invalid }",
        ] {
            assert_eq!(
                precheck_script_with_offline(code, &idx, true)
                    .unwrap_err()
                    .rule,
                "A7",
                "{code}"
            );
        }
        for code in [
            "'tnc'",
            "Write-Output 'tnc'",
            "@{ tnc = 1 }",
            "Write-Output (1) tnc",
            "Write-Output label=tnc",
        ] {
            assert!(
                precheck_script_with_offline(code, &idx, true).is_ok(),
                "{code}"
            );
        }
        assert_eq!(
            extract_candidate_commands("@'\ntext\n'@ | Get-Disk\n& 'Get-Volume'"),
            ["Get-Disk", "Get-Volume"]
        );
    }

    #[test]
    fn extracts_multiline_comments_assignments_interpolation_and_ipv6_cleanly() {
        let script = r#"
# Top comment: Get-NetFirewallProfile should be ignored
<# Block comment:
   Get-Printer should be ignored
#>
$ips = Get-NetIPAddress -AddressFamily IPv6 | Where-Object { $_.IPAddress -like 'fe80::*' }
$summary = @(
    "DNS=$( (Get-DnsClientServerAddress).ServerAddresses -join ',' )"
    "Route=$((Find-NetRoute -RemoteIPAddress 'fe80::1').InterfaceAlias)"
)
Write-Output 'Get-Disk inside literal'
$summary | ConvertTo-Json -Compress
"#;
        let cmds = extract_candidate_commands(script);
        let lower: Vec<String> = cmds.iter().map(|c| c.to_ascii_lowercase()).collect();
        assert!(
            lower.contains(&"get-netipaddress".to_owned()),
            "cmds={lower:?}"
        );
        assert!(lower.contains(&"where-object".to_owned()), "cmds={lower:?}");
        assert!(
            lower.contains(&"get-dnsclientserveraddress".to_owned()),
            "cmds={lower:?}"
        );
        assert!(
            lower.contains(&"find-netroute".to_owned()),
            "cmds={lower:?}"
        );
        assert!(lower.contains(&"write-output".to_owned()), "cmds={lower:?}");
        assert!(
            lower.contains(&"convertto-json".to_owned()),
            "cmds={lower:?}"
        );
        assert!(
            !lower.contains(&"get-netfirewallprofile".to_owned()),
            "comment leaked: {lower:?}"
        );
        assert!(
            !lower.contains(&"get-printer".to_owned()),
            "block comment leaked: {lower:?}"
        );
        assert!(
            !lower.contains(&"get-disk".to_owned()),
            "string literal leaked: {lower:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn resolves_deduplicated_need_modules_excluding_default_and_denied() {
        let idx = ModuleIndex::global();
        let script = r#"
$a = Get-PnpDevice
$b = Get-NetIPAddress
$c = Test-NetConnection 8.8.8.8 -Port 53
$d = Get-DnsClientServerAddress
$e = Get-BitLockerVolume
$f = Get-WinEvent -LogName System -MaxEvents 1
"#;
        let ok = precheck_script_with_offline(script, idx, false).unwrap();
        // Fast modules (`PnpDevice`) remain in `need_modules` so `worker.rs` can reconcile against actual `ready.loadedModules`.
        assert_eq!(
            ok.need_modules,
            vec![
                "PnpDevice".to_owned(),
                "NetTCPIP".to_owned(),
                "DnsClient".to_owned(),
            ]
        );
    }

    #[test]
    fn extracts_ps7_operators_and_blocks_offline_probes_in_branches() {
        let idx = ModuleIndex::default();
        let script = r#"
$a = $null ?? (Get-NetIPAddress)
$b ??= Get-Disk
$c = $ok ? (Get-DnsClientServerAddress) : (Get-NetFirewallProfile)
Get-Date || (Test-Connection 8.8.8.8 -Count 1)
"#;
        let cmds: Vec<String> = extract_candidate_commands(script)
            .into_iter()
            .map(|c| c.to_ascii_lowercase())
            .collect();
        for expected in [
            "get-netipaddress",
            "get-disk",
            "get-dnsclientserveraddress",
            "get-netfirewallprofile",
            "test-connection",
        ] {
            assert!(
                cmds.contains(&expected.to_owned()),
                "missing PS 7 branch command {expected} in {cmds:?}"
            );
        }
        let offline_err = precheck_script_with_offline(
            "$x = $null ?? (Test-Connection 8.8.8.8 -Count 1)",
            &idx,
            true,
        )
        .unwrap_err();
        assert_eq!(offline_err.rule, "A7");

        let ternary_err = precheck_script_with_offline(
            "$x = $true ? (Resolve-DnsName example.com) : 1",
            &idx,
            true,
        )
        .unwrap_err();
        assert_eq!(ternary_err.rule, "A7");
    }

    #[test]
    fn extracts_rhs_commands_after_smart_quoted_properties() {
        for prop in [
            "‘key’",
            "‚key‛",
            "“key”",
            "„key”",
            "'key’’word’",
            "\"key`\"word”",
        ] {
            let script = format!("$r.{prop} = Get-NetIPAddress");
            assert_eq!(extract_candidate_commands(&script), ["Get-NetIPAddress"]);
        }
    }

    #[test]
    fn extracts_commands_after_property_index_typed_and_quoted_key_assignments() {
        let script = r#"
$r = [ordered]@{}
$r.adapters = Get-NetAdapter | Select-Object Name
$r.nested.ip = Get-NetIPConfiguration
$r['dns'] = Get-DnsClientServerAddress -AddressFamily IPv4
$r["route"] = Get-NetRoute -DestinationPrefix "0.0.0.0/0"
$r[(Get-DnsClient)] = 1
$r.适配器 += Get-NetAdapterStatistics
${network state}['options' <# [ ] #>] = Get-DnsClientGlobalSetting
$r.'probe' = Resolve-DnsName -Name 'example.com'
[array]$fw = Get-NetFirewallProfile
$h = @{ 'tasks' = Get-ScheduledTask; "def" = Get-MpComputerStatus }
try { $r.tnc = Test-NetConnection example.com -Port 443 } catch {}
"#;
        let cmds: Vec<String> = extract_candidate_commands(script)
            .into_iter()
            .map(|c| c.to_ascii_lowercase())
            .collect();
        for expected in [
            "get-netadapter",
            "get-netipconfiguration",
            "get-dnsclientserveraddress",
            "get-netroute",
            "get-dnsclient",
            "get-netadapterstatistics",
            "get-dnsclientglobalsetting",
            "resolve-dnsname",
            "get-netfirewallprofile",
            "get-scheduledtask",
            "get-mpcomputerstatus",
            "test-netconnection",
        ] {
            assert!(
                cmds.contains(&expected.to_owned()),
                "missing {expected} in {cmds:?}"
            );
        }

        // Offline precheck must also catch probes assigned to properties or indexed keys.
        let idx = ModuleIndex::default();
        for probe in [
            "$r.ping = Test-Connection 223.5.5.5 -Count 1",
            "$r['dns'] = Resolve-DnsName example.com",
            "$r[(Resolve-DnsName example.com)] = 1",
            "$r.结果 += Test-Connection example.com",
            "${dns state}['ping'] = Test-Connection example.com",
            "[object]$x = Test-NetConnection example.com -Port 443",
        ] {
            let err = precheck_script_with_offline(probe, &idx, true).unwrap_err();
            assert_eq!(err.rule, "A7", "offline missed: {probe}");
        }
    }
}
