//! Dedicated, language-aware syntax tokenizer for fenced code blocks.
//!
//! Runs strictly on extracted code-block text (independent of Markdown prose parsing) and
//! classifies each fence info-string into an explicit language family. Unlabeled blocks and
//! plain-text tags (`text`, `plain`, `tree`, `log`, `markdown`, unknown tags) emit zero syntax
//! tokens so directory trees, glob patterns (`*.txt`, `/*`), and prose never get miscolored.

use std::ops::Range;

/// A single highlighted byte span inside a code block.
pub type CodeTokenSpan = (Range<usize>, CodeTokenKind);

/// A single line of a code block paired with its line-relative highlighted spans.
pub type TokenizedCodeLine = (String, Vec<CodeTokenSpan>);

/// Semantic token categories produced by [`tokenize_code_block`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeTokenKind {
    Comment,
    Keyword,
    StringLiteral,
    NumberLiteral,
    LiteralValue,
    HyphenFlag,
    SlashSwitch,
    Path,
    Pipe,
    Operator,
}

/// Explicit language family resolved from a fenced code block's info string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeLanguage {
    Plain,
    PowerShell,
    Batch,
    PosixShell,
    CLike {
        line_slash_comment: bool,
        backtick_strings: bool,
        rust_lifetimes: bool,
        nested_block_comments: bool,
    },
    HashScript {
        triple_quotes: bool,
    },
    HashConfig {
        semicolon_comment: bool,
    },
    Json,
    Sql,
    Markup,
}

impl CodeLanguage {
    /// Classifies an optional fenced code block info string into a strict language mode.
    pub fn from_info(lang: Option<&str>) -> Self {
        let Some(raw) = lang.map(str::trim).filter(|s| !s.is_empty()) else {
            return Self::Plain;
        };
        let token = raw
            .split(|c: char| c.is_whitespace() || c == ',' || c == '{')
            .next()
            .unwrap_or("")
            .trim_start_matches('.')
            .to_ascii_lowercase();

        match token.as_str() {
            "ps" | "ps1" | "psm1" | "psd1" | "pwsh" | "powershell" => Self::PowerShell,
            "cmd" | "bat" | "batch" | "dos" => Self::Batch,
            "sh" | "bash" | "zsh" | "shell" | "fish" | "console" => Self::PosixShell,
            "rs" | "rust" => Self::CLike {
                line_slash_comment: true,
                backtick_strings: false,
                rust_lifetimes: true,
                nested_block_comments: true,
            },
            "js" | "javascript" | "jsx" | "mjs" | "cjs" | "ts" | "typescript" | "tsx" | "go"
            | "golang" => Self::CLike {
                line_slash_comment: true,
                backtick_strings: true,
                rust_lifetimes: false,
                nested_block_comments: false,
            },
            "swift" => Self::CLike {
                line_slash_comment: true,
                backtick_strings: false,
                rust_lifetimes: false,
                nested_block_comments: true,
            },
            "c" | "h" | "cpp" | "cc" | "cxx" | "hpp" | "hh" | "java" | "cs" | "csharp" | "kt"
            | "kotlin" | "php" | "jsonc" | "glsl" | "hlsl" | "wgsl" => Self::CLike {
                line_slash_comment: true,
                backtick_strings: false,
                rust_lifetimes: false,
                nested_block_comments: false,
            },
            "css" => Self::CLike {
                line_slash_comment: false,
                backtick_strings: false,
                rust_lifetimes: false,
                nested_block_comments: false,
            },
            "scss" | "less" => Self::CLike {
                line_slash_comment: true,
                backtick_strings: false,
                rust_lifetimes: false,
                nested_block_comments: false,
            },
            "py" | "python" => Self::HashScript {
                triple_quotes: true,
            },
            "rb" | "ruby" | "perl" | "pl" | "r" | "dockerfile" | "docker" | "makefile" | "make" => {
                Self::HashScript {
                    triple_quotes: false,
                }
            }
            "toml" | "yaml" | "yml" | "env" => Self::HashConfig {
                semicolon_comment: false,
            },
            "ini" | "conf" | "cfg" | "properties" => Self::HashConfig {
                semicolon_comment: true,
            },
            "json" => Self::Json,
            "sql" | "sqlite" | "postgres" | "postgresql" | "mysql" => Self::Sql,
            "html" | "htm" | "xml" | "svg" => Self::Markup,
            _ => Self::Plain,
        }
    }

    fn is_shell(self) -> bool {
        matches!(self, Self::PowerShell | Self::Batch | Self::PosixShell)
    }

    fn is_windows_shell(self) -> bool {
        matches!(self, Self::PowerShell | Self::Batch)
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8, allow_hyphen: bool) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || (allow_hyphen && b == b'-')
}

fn is_whitespace_boundary_before(bytes: &[u8], i: usize) -> bool {
    i == 0 || matches!(bytes[i - 1], b' ' | b'\t' | b'\n' | b'\r')
}

fn is_hash_comment_boundary_before(bytes: &[u8], i: usize) -> bool {
    i == 0
        || matches!(
            bytes[i - 1],
            b' ' | b'\t' | b'\n' | b'\r' | b';' | b',' | b')' | b']' | b'}'
        )
}

fn is_number_boundary_before(bytes: &[u8], i: usize) -> bool {
    if i == 0 {
        return true;
    }
    let prev = bytes[i - 1];
    if matches!(
        prev,
        b' ' | b'\t'
            | b'\n'
            | b'\r'
            | b'('
            | b'['
            | b'{'
            | b','
            | b':'
            | b'='
            | b'+'
            | b'*'
            | b'/'
            | b';'
            | b'<'
            | b'>'
    ) {
        return true;
    }
    if prev == b'-' {
        return i == 1
            || matches!(
                bytes[i - 2],
                b' ' | b'\t' | b'\n' | b'\r' | b'(' | b'[' | b',' | b':' | b'=' | b'+' | b'*'
            );
    }
    false
}

fn is_shell_path_token(tok: &str) -> bool {
    tok.contains(":\\")
        || tok.contains(":/")
        || tok.starts_with("./")
        || tok.starts_with("../")
        || tok.starts_with(".\\")
        || tok.starts_with("..\\")
}

fn is_powershell_cmdlet(word: &str) -> bool {
    let Some((verb, noun)) = word.split_once('-') else {
        return false;
    };
    if noun.is_empty() || !noun.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return false;
    }
    matches!(
        verb.to_ascii_lowercase().as_str(),
        "get"
            | "set"
            | "new"
            | "remove"
            | "clear"
            | "select"
            | "format"
            | "where"
            | "sort"
            | "group"
            | "measure"
            | "write"
            | "read"
            | "out"
            | "start"
            | "stop"
            | "restart"
            | "test"
            | "invoke"
            | "enable"
            | "disable"
            | "repair"
            | "update"
            | "install"
            | "uninstall"
            | "export"
            | "import"
            | "convertto"
            | "convertfrom"
            | "add"
            | "copy"
            | "move"
            | "rename"
            | "resolve"
            | "find"
    )
}

fn is_shell_command(lower: &str) -> bool {
    matches!(
        lower,
        "powercfg"
            | "diskpart"
            | "chkdsk"
            | "sfc"
            | "dism"
            | "netsh"
            | "ipconfig"
            | "ping"
            | "tracert"
            | "nslookup"
            | "route"
            | "arp"
            | "reg"
            | "sc"
            | "schtasks"
            | "tasklist"
            | "taskkill"
            | "bcdedit"
            | "manage-bde"
            | "wmic"
            | "wevtutil"
            | "pnputil"
            | "driverquery"
            | "systeminfo"
            | "whoami"
            | "hostname"
            | "pwsh"
            | "powershell"
            | "cmd"
            | "git"
            | "cargo"
            | "rustc"
            | "npm"
            | "npx"
            | "node"
            | "python"
            | "python3"
            | "uv"
            | "curl"
            | "ssh"
            | "scp"
            | "cd"
            | "dir"
            | "ls"
            | "mkdir"
            | "del"
            | "rm"
            | "cp"
            | "mv"
            | "cat"
            | "type"
            | "echo"
            | "set"
            | "export"
            | "grep"
            | "rg"
            | "find"
            | "chmod"
            | "chown"
            | "sudo"
            | "systemctl"
            | "docker"
            | "kubectl"
    )
}

fn is_keyword(word: &str, lang: CodeLanguage, at_cmd_pos: bool) -> bool {
    let lower = word.to_ascii_lowercase();
    match lang {
        CodeLanguage::Plain
        | CodeLanguage::Json
        | CodeLanguage::HashConfig { .. }
        | CodeLanguage::Markup => false,
        CodeLanguage::PowerShell => {
            if is_powershell_cmdlet(word) {
                return true;
            }
            if matches!(
                lower.as_str(),
                "function"
                    | "param"
                    | "begin"
                    | "process"
                    | "end"
                    | "if"
                    | "elseif"
                    | "else"
                    | "switch"
                    | "for"
                    | "foreach"
                    | "while"
                    | "do"
                    | "break"
                    | "continue"
                    | "return"
                    | "try"
                    | "catch"
                    | "finally"
                    | "throw"
                    | "in"
            ) {
                return true;
            }
            at_cmd_pos && is_shell_command(&lower)
        }
        CodeLanguage::Batch => {
            if matches!(
                lower.as_str(),
                "if" | "else"
                    | "for"
                    | "in"
                    | "do"
                    | "goto"
                    | "call"
                    | "set"
                    | "echo"
                    | "exit"
                    | "setlocal"
                    | "endlocal"
            ) {
                return true;
            }
            at_cmd_pos && is_shell_command(&lower)
        }
        CodeLanguage::PosixShell => {
            if matches!(
                lower.as_str(),
                "if" | "then"
                    | "elif"
                    | "else"
                    | "fi"
                    | "for"
                    | "in"
                    | "do"
                    | "done"
                    | "while"
                    | "until"
                    | "case"
                    | "esac"
                    | "function"
                    | "local"
                    | "export"
                    | "return"
                    | "exit"
                    | "break"
                    | "continue"
            ) {
                return true;
            }
            at_cmd_pos && is_shell_command(&lower)
        }
        CodeLanguage::CLike { .. } => matches!(
            word,
            "fn" | "let"
                | "mut"
                | "const"
                | "static"
                | "pub"
                | "struct"
                | "enum"
                | "trait"
                | "impl"
                | "match"
                | "if"
                | "else"
                | "for"
                | "in"
                | "while"
                | "loop"
                | "break"
                | "continue"
                | "return"
                | "async"
                | "await"
                | "use"
                | "mod"
                | "where"
                | "type"
                | "as"
                | "ref"
                | "move"
                | "unsafe"
                | "function"
                | "var"
                | "class"
                | "interface"
                | "export"
                | "import"
                | "from"
                | "default"
                | "new"
                | "try"
                | "catch"
                | "finally"
                | "throw"
                | "switch"
                | "case"
                | "package"
                | "func"
                | "defer"
                | "go"
                | "chan"
                | "select"
                | "void"
                | "public"
                | "private"
                | "protected"
                | "extends"
                | "implements"
        ),
        CodeLanguage::HashScript { triple_quotes } => {
            matches!(
                lower.as_str(),
                "def"
                    | "class"
                    | "if"
                    | "elif"
                    | "else"
                    | "for"
                    | "in"
                    | "while"
                    | "break"
                    | "continue"
                    | "return"
                    | "import"
                    | "from"
                    | "as"
                    | "with"
                    | "try"
                    | "except"
                    | "finally"
                    | "raise"
                    | "yield"
                    | "lambda"
                    | "pass"
                    | "and"
                    | "or"
                    | "not"
                    | "async"
                    | "await"
            ) || (!triple_quotes
                && matches!(
                    lower.as_str(),
                    "end"
                        | "do"
                        | "module"
                        | "run"
                        | "copy"
                        | "workdir"
                        | "cmd"
                        | "entrypoint"
                        | "env"
                        | "arg"
                        | "expose"
                ))
        }
        CodeLanguage::Sql => matches!(
            lower.as_str(),
            "select"
                | "from"
                | "where"
                | "insert"
                | "into"
                | "values"
                | "update"
                | "set"
                | "delete"
                | "create"
                | "drop"
                | "alter"
                | "table"
                | "index"
                | "view"
                | "join"
                | "left"
                | "right"
                | "inner"
                | "outer"
                | "on"
                | "as"
                | "order"
                | "group"
                | "by"
                | "having"
                | "limit"
                | "offset"
                | "and"
                | "or"
                | "not"
                | "in"
                | "is"
                | "distinct"
                | "union"
                | "case"
                | "when"
                | "then"
                | "else"
                | "end"
        ),
    }
}

fn is_literal_value(word: &str, lang: CodeLanguage) -> bool {
    let lower = word.to_ascii_lowercase();
    match lang {
        CodeLanguage::Plain | CodeLanguage::Markup => false,
        CodeLanguage::Json => matches!(word, "true" | "false" | "null"),
        CodeLanguage::PowerShell | CodeLanguage::Batch | CodeLanguage::PosixShell => matches!(
            lower.as_str(),
            "true" | "false" | "null" | "on" | "off" | "yes" | "no"
        ),
        CodeLanguage::HashConfig { .. } => matches!(
            lower.as_str(),
            "true" | "false" | "null" | "none" | "nil" | "on" | "off" | "yes" | "no"
        ),
        CodeLanguage::CLike { .. } => matches!(
            word,
            "true" | "false" | "null" | "nil" | "undefined" | "None" | "Some" | "Ok" | "Err"
        ),
        CodeLanguage::HashScript { .. } => {
            matches!(lower.as_str(), "true" | "false" | "none" | "nil" | "null")
        }
        CodeLanguage::Sql => matches!(lower.as_str(), "true" | "false" | "null"),
    }
}

fn rust_char_literal_end(code: &str, quote_pos: usize) -> Option<usize> {
    let rest = code.get(quote_pos + 1..)?;
    let mut chars = rest.char_indices();
    let (_, first) = chars.next()?;
    if first == '\'' || first == '\n' || first == '\r' {
        return None;
    }
    if first == '\\' {
        for (rel, ch) in chars.by_ref() {
            if ch == '\n' || ch == '\r' {
                return None;
            }
            if ch == '\'' {
                return Some(quote_pos + 1 + rel + 1);
            }
            if rel > 12 {
                return None;
            }
        }
        return None;
    }
    let (rel, second) = chars.next()?;
    (second == '\'').then_some(quote_pos + 1 + rel + 1)
}

fn advance_escaped_char(code: &str, escape_pos: usize) -> usize {
    let next = escape_pos + 1;
    let char_len = code
        .get(next..)
        .and_then(|s| s.chars().next())
        .map_or(0, char::len_utf8);
    next + char_len
}

fn scan_quoted_string(code: &str, start: usize, lang: CodeLanguage) -> usize {
    let bytes = code.as_bytes();
    let len = bytes.len();
    let quote = bytes[start];
    if matches!(
        lang,
        CodeLanguage::HashScript {
            triple_quotes: true
        }
    ) && start + 2 < len
        && bytes[start + 1] == quote
        && bytes[start + 2] == quote
    {
        let mut i = start + 3;
        while i < len {
            let c = bytes[i];
            if c == b'\\' && i + 1 < len {
                i = advance_escaped_char(code, i);
                continue;
            }
            if c == quote && i + 2 < len && bytes[i + 1] == quote && bytes[i + 2] == quote {
                return i + 3;
            }
            i += 1;
        }
        return len;
    }

    let allow_multiline = quote == b'`';
    let allow_backslash_in_single = matches!(
        lang,
        CodeLanguage::HashScript { .. } | CodeLanguage::CLike { .. }
    );
    let mut i = start + 1;
    while i < len {
        let c = bytes[i];
        if lang == CodeLanguage::PowerShell {
            if quote == b'"' && c == b'`' && i + 1 < len {
                i = advance_escaped_char(code, i);
                continue;
            }
            if quote == b'\'' && c == b'\'' && i + 1 < len && bytes[i + 1] == b'\'' {
                i += 2;
                continue;
            }
        } else if lang == CodeLanguage::Sql {
            if c == quote && i + 1 < len && bytes[i + 1] == quote {
                i += 2;
                continue;
            }
        } else if c == b'\\' && (quote != b'\'' || allow_backslash_in_single) && i + 1 < len {
            i = advance_escaped_char(code, i);
            continue;
        }
        i += 1;
        if c == quote {
            break;
        }
        if c == b'\n' && !allow_multiline {
            break;
        }
    }
    i
}

/// Tokenizes `code` into sorted, non-overlapping UTF-8 byte ranges according to `lang`.
///
/// Unlabeled blocks and plain-text tags return an empty vector so they render strictly as plain
/// verbatim monospace text.
pub fn tokenize_code_block(code: &str, lang: Option<&str>) -> Vec<CodeTokenSpan> {
    let lang = CodeLanguage::from_info(lang);
    if lang == CodeLanguage::Plain || code.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let bytes = code.as_bytes();
    let len = bytes.len();
    let shell_like = lang.is_shell();
    let win_shell = lang.is_windows_shell();

    let mut i = 0usize;
    let mut at_line_start = true;
    let mut at_cmd_pos = true;
    let mut prev_was_flag = false;

    while i < len {
        let b = bytes[i];

        if b == b'\n' || b == b'\r' {
            i += 1;
            at_line_start = true;
            at_cmd_pos = true;
            prev_was_flag = false;
            continue;
        }

        if b == b' ' || b == b'\t' {
            i += 1;
            continue;
        }

        // Markup comments: `<!-- ... -->`
        if lang == CodeLanguage::Markup && code[i..].starts_with("<!--") {
            let start = i;
            i += 4;
            if let Some(rel) = code[i..].find("-->") {
                i += rel + 3;
            } else {
                i = len;
            }
            out.push((start..i, CodeTokenKind::Comment));
            at_line_start = false;
            at_cmd_pos = false;
            prev_was_flag = false;
            continue;
        }

        // PowerShell block comments: `<# ... #>`
        if lang == CodeLanguage::PowerShell && b == b'<' && i + 1 < len && bytes[i + 1] == b'#' {
            let start = i;
            i += 2;
            if let Some(rel) = code[i..].find("#>") {
                i += rel + 2;
            } else {
                i = len;
            }
            out.push((start..i, CodeTokenKind::Comment));
            at_line_start = false;
            at_cmd_pos = false;
            prev_was_flag = false;
            continue;
        }

        // Batch `:: ...` line comment at line start
        if lang == CodeLanguage::Batch
            && at_line_start
            && b == b':'
            && i + 1 < len
            && bytes[i + 1] == b':'
        {
            let start = i;
            while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            out.push((start..i, CodeTokenKind::Comment));
            at_line_start = false;
            at_cmd_pos = false;
            prev_was_flag = false;
            continue;
        }

        // `# ...` line comments (PowerShell, POSIX shell, Python/Ruby/Dockerfile/Make, YAML/TOML/INI)
        if b == b'#'
            && matches!(
                lang,
                CodeLanguage::PowerShell
                    | CodeLanguage::PosixShell
                    | CodeLanguage::HashScript { .. }
                    | CodeLanguage::HashConfig { .. }
            )
            && is_hash_comment_boundary_before(bytes, i)
        {
            let start = i;
            while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            out.push((start..i, CodeTokenKind::Comment));
            at_line_start = false;
            at_cmd_pos = false;
            prev_was_flag = false;
            continue;
        }

        // INI `; ...` line comment at line start
        if matches!(
            lang,
            CodeLanguage::HashConfig {
                semicolon_comment: true
            }
        ) && at_line_start
            && b == b';'
        {
            let start = i;
            while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            out.push((start..i, CodeTokenKind::Comment));
            at_line_start = false;
            at_cmd_pos = false;
            prev_was_flag = false;
            continue;
        }

        // SQL `-- ...` line comments
        if lang == CodeLanguage::Sql && b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            let start = i;
            while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            out.push((start..i, CodeTokenKind::Comment));
            at_line_start = false;
            at_cmd_pos = false;
            prev_was_flag = false;
            continue;
        }

        // C-like `// ...` line comments (NEVER inside URLs like `https://` or non-C languages)
        if matches!(
            lang,
            CodeLanguage::CLike {
                line_slash_comment: true,
                ..
            }
        ) && b == b'/'
            && i + 1 < len
            && bytes[i + 1] == b'/'
            && (i == 0 || bytes[i - 1] != b':')
        {
            let start = i;
            while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            out.push((start..i, CodeTokenKind::Comment));
            at_line_start = false;
            at_cmd_pos = false;
            prev_was_flag = false;
            continue;
        }

        // C-like and SQL `/* ... */` block comments (strictly forbidden in shells/text/config)
        if matches!(lang, CodeLanguage::CLike { .. } | CodeLanguage::Sql)
            && b == b'/'
            && i + 1 < len
            && bytes[i + 1] == b'*'
        {
            let start = i;
            let nested = matches!(
                lang,
                CodeLanguage::CLike {
                    nested_block_comments: true,
                    ..
                }
            );
            i += 2;
            if nested {
                let mut depth = 1usize;
                while i + 1 < len && depth > 0 {
                    if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                        depth += 1;
                        i += 2;
                    } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                if depth > 0 {
                    i = len;
                }
            } else if let Some(rel) = code[i..].find("*/") {
                i += rel + 2;
            } else {
                i = len;
            }
            out.push((start..i, CodeTokenKind::Comment));
            at_line_start = false;
            at_cmd_pos = false;
            prev_was_flag = false;
            continue;
        }

        // Quoted strings
        let is_quote = match lang {
            CodeLanguage::Json => b == b'"',
            CodeLanguage::Batch | CodeLanguage::Markup => b == b'"' || b == b'\'',
            CodeLanguage::PowerShell
            | CodeLanguage::HashScript { .. }
            | CodeLanguage::HashConfig { .. }
            | CodeLanguage::Sql => b == b'"' || b == b'\'',
            CodeLanguage::PosixShell => b == b'"' || b == b'\'' || b == b'`',
            CodeLanguage::CLike {
                backtick_strings, ..
            } => b == b'"' || b == b'\'' || (backtick_strings && b == b'`'),
            CodeLanguage::Plain => false,
        };
        if is_quote {
            if b == b'\''
                && matches!(
                    lang,
                    CodeLanguage::CLike {
                        rust_lifetimes: true,
                        ..
                    }
                )
            {
                if let Some(end) = rust_char_literal_end(code, i) {
                    out.push((i..end, CodeTokenKind::StringLiteral));
                    i = end;
                    at_line_start = false;
                    at_cmd_pos = false;
                    prev_was_flag = false;
                    continue;
                }
                // Rust lifetime (`'a`, `'static`, `'_`): advance past `'` without swallowing line.
                i += 1;
                at_line_start = false;
                at_cmd_pos = false;
                prev_was_flag = false;
                continue;
            }

            let start = i;
            i = scan_quoted_string(code, start, lang);
            out.push((start..i, CodeTokenKind::StringLiteral));
            at_line_start = false;
            at_cmd_pos = false;
            prev_was_flag = false;
            continue;
        }

        // Pipes & logical / arrow operators
        if (shell_like || matches!(lang, CodeLanguage::CLike { .. })) && b == b'|' {
            let start = i;
            i += if i + 1 < len && bytes[i + 1] == b'|' {
                2
            } else {
                1
            };
            out.push((start..i, CodeTokenKind::Pipe));
            at_line_start = false;
            at_cmd_pos = shell_like;
            prev_was_flag = false;
            continue;
        }
        if (shell_like || matches!(lang, CodeLanguage::CLike { .. }))
            && b == b'&'
            && i + 1 < len
            && bytes[i + 1] == b'&'
        {
            out.push((i..(i + 2), CodeTokenKind::Operator));
            i += 2;
            at_line_start = false;
            at_cmd_pos = shell_like;
            prev_was_flag = false;
            continue;
        }
        if (shell_like || matches!(lang, CodeLanguage::CLike { .. } | CodeLanguage::Sql))
            && b == b';'
        {
            out.push((i..(i + 1), CodeTokenKind::Operator));
            i += 1;
            at_line_start = false;
            at_cmd_pos = shell_like;
            prev_was_flag = false;
            continue;
        }
        if matches!(
            lang,
            CodeLanguage::CLike { .. } | CodeLanguage::HashScript { .. }
        ) && (b == b'-' || b == b'=')
            && i + 1 < len
            && bytes[i + 1] == b'>'
        {
            out.push((i..(i + 2), CodeTokenKind::Operator));
            i += 2;
            at_line_start = false;
            at_cmd_pos = false;
            prev_was_flag = false;
            continue;
        }

        // Shell paths (`C:\Temp`, `./runbook/*.txt`, `../foo`): consume as one atomic token so
        // embedded `/`, `-`, or `*` inside a path never trigger switches or operators.
        if shell_like && !at_cmd_pos && is_whitespace_boundary_before(bytes, i) {
            let mut end = i;
            while end < len {
                let c = bytes[end];
                if c.is_ascii_whitespace()
                    || matches!(c, b'|' | b';' | b'&' | b'"' | b'\'' | b')' | b']')
                {
                    break;
                }
                end += 1;
            }
            let tok = &code[i..end];
            if is_shell_path_token(tok) {
                out.push((i..end, CodeTokenKind::Path));
                i = end;
                at_line_start = false;
                at_cmd_pos = false;
                prev_was_flag = false;
                continue;
            }
        }

        // Windows slash switches (`/h`, `/f`, `/scannow`): strictly PowerShell/Batch, preceded by
        // whitespace, and containing no second `/` or glob/path punctuation.
        if win_shell
            && !at_cmd_pos
            && b == b'/'
            && is_whitespace_boundary_before(bytes, i)
            && i + 1 < len
            && bytes[i + 1].is_ascii_alphanumeric()
        {
            let mut end = i + 1;
            while end < len {
                let c = bytes[end];
                if c.is_ascii_whitespace()
                    || matches!(c, b'|' | b';' | b'&' | b'"' | b'\'' | b')' | b']')
                {
                    break;
                }
                end += 1;
            }
            let switch_body = &code[i + 1..end];
            let is_clean_switch = !switch_body.is_empty()
                && switch_body
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b':'));
            if is_clean_switch {
                out.push((i..end, CodeTokenKind::SlashSwitch));
                i = end;
                at_line_start = false;
                prev_was_flag = true;
                continue;
            }
        }

        // Hyphen flags (`-Name`, `-Recurse`, `--release`): shell only, preceded by whitespace.
        if shell_like
            && !at_cmd_pos
            && b == b'-'
            && is_whitespace_boundary_before(bytes, i)
            && i + 1 < len
            && (bytes[i + 1].is_ascii_alphanumeric() || bytes[i + 1] == b'-')
        {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_')
            {
                i += 1;
            }
            out.push((start..i, CodeTokenKind::HyphenFlag));
            at_line_start = false;
            prev_was_flag = true;
            continue;
        }

        // Numeric literals: `25.4`, `0x1F`, `100` (only at clean non-identifier boundaries)
        if b.is_ascii_digit() && lang != CodeLanguage::Markup && is_number_boundary_before(bytes, i)
        {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.' || bytes[i] == b'_')
            {
                i += 1;
            }
            // Reject version/unit-free words with trailing path separators or non-hex letters
            // unless it looks like a real number (`100`, `25.4`, `0x1F`, `1e5`, `100u64`).
            let tok = &code[start..i];
            let valid_num = tok.starts_with("0x")
                || tok.starts_with("0X")
                || tok.starts_with("0b")
                || tok.starts_with("0B")
                || tok.starts_with("0o")
                || tok.starts_with("0O")
                || tok.bytes().all(|c| {
                    c.is_ascii_digit()
                        || matches!(c, b'.' | b'_' | b'e' | b'E' | b'u' | b'i' | b'f')
                });
            if valid_num {
                out.push((start..i, CodeTokenKind::NumberLiteral));
            }
            at_line_start = false;
            at_cmd_pos = false;
            prev_was_flag = false;
            continue;
        }

        // Identifiers, keywords, cmdlets, drive letters
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < len && is_ident_continue(bytes[i], shell_like) {
                i += 1;
            }
            let word = &code[start..i];

            if lang == CodeLanguage::Batch && at_cmd_pos && word.eq_ignore_ascii_case("rem") {
                while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                }
                out.push((start..i, CodeTokenKind::Comment));
                at_line_start = false;
                at_cmd_pos = false;
                prev_was_flag = false;
                continue;
            }

            if is_keyword(word, lang, at_cmd_pos) {
                out.push((start..i, CodeTokenKind::Keyword));
            } else if is_literal_value(word, lang)
                || (win_shell
                    && !at_cmd_pos
                    && (prev_was_flag
                        || (word.len() == 1
                            && word.as_bytes()[0].is_ascii_uppercase()
                            && is_whitespace_boundary_before(bytes, start)
                            && (i == len || bytes[i].is_ascii_whitespace() || bytes[i] == b':'))))
            {
                out.push((start..i, CodeTokenKind::LiteralValue));
            }
            at_line_start = false;
            at_cmd_pos = false;
            prev_was_flag = false;
            continue;
        }

        // Advance safely by one UTF-8 scalar
        let ch_len = code[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
        at_line_start = false;
        at_cmd_pos = false;
        prev_was_flag = false;
    }

    out
}

/// Splits block-level tokens from [`tokenize_code_block`] into per-line byte ranges matching
/// `code.lines()` (or `[""]` when `code` is empty). Preserves multi-line constructs such as
/// `/* ... */`, `<# ... #>`, and `<!-- ... -->`.
pub fn tokenize_code_lines(code: &str, lang: Option<&str>) -> Vec<TokenizedCodeLine> {
    if code.is_empty() {
        return vec![(String::new(), Vec::new())];
    }
    let tokens = tokenize_code_block(code, lang);
    let mut result = Vec::new();
    let mut tok_idx = 0usize;
    let mut offset = 0usize;

    for raw_line in code.split('\n') {
        let line_end_raw = offset + raw_line.len();
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let line_start = offset;
        let line_end = line_start + line.len();

        while tok_idx < tokens.len() && tokens[tok_idx].0.end <= line_start {
            tok_idx += 1;
        }

        let mut line_tokens = Vec::new();
        let mut scan = tok_idx;
        while scan < tokens.len() && tokens[scan].0.start < line_end {
            let (ref r, kind) = tokens[scan];
            let s = r.start.max(line_start) - line_start;
            let e = r.end.min(line_end) - line_start;
            if s < e && line.is_char_boundary(s) && line.is_char_boundary(e) {
                line_tokens.push((s..e, kind));
            }
            if r.end <= line_end {
                tok_idx = scan + 1;
            }
            scan += 1;
        }

        result.push((line.to_owned(), line_tokens));
        offset = line_end_raw + 1;
    }

    // Match `str::lines()` trailing-newline behavior: drop the empty sentinel after a final `\n`.
    if code.ends_with('\n') && result.len() > 1 {
        result.pop();
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_unlabeled_and_text_tree_blocks_emit_no_syntax_tokens() {
        let tree = concat!(
            "├── artifacts/              # 现场交付产物区\n",
            "│   └── <日期>/runbook/*.txt   # UTF-8 BOM + CRLF 命令清单\n",
            "├── design/                 # 109.9 MB\n",
            "└── .git/                   # 72.4 MB\n",
        );
        for lang in [
            None,
            Some(""),
            Some("text"),
            Some("plain"),
            Some("tree"),
            Some("markdown"),
        ] {
            assert!(
                tokenize_code_block(tree, lang).is_empty(),
                "plain language {lang:?} must emit zero syntax highlights"
            );
        }
    }

    #[test]
    fn shell_globs_and_paths_never_trigger_c_block_comment_or_slash_switches() {
        let sample = concat!(
            "Get-ChildItem <日期>/runbook/*.txt # UTF-8 BOM + CRLF 命令清单\n",
            "Get-ChildItem design/cst-pilot-desktop.pen\n",
        );
        let ps_tokens = tokenize_code_block(sample, Some("powershell"));
        let comments: Vec<&str> = ps_tokens
            .iter()
            .filter(|(_, k)| *k == CodeTokenKind::Comment)
            .map(|(r, _)| &sample[r.clone()])
            .collect();
        assert_eq!(comments, vec!["# UTF-8 BOM + CRLF 命令清单"]);
        assert!(
            !ps_tokens
                .iter()
                .any(|(_, k)| *k == CodeTokenKind::SlashSwitch),
            "path segment `/runbook` must not be tokenized as a Windows slash switch"
        );

        let bash = "ls <日期>/runbook/*.txt # glob\necho design/\n";
        let bash_tokens = tokenize_code_block(bash, Some("bash"));
        let bash_comments: Vec<&str> = bash_tokens
            .iter()
            .filter(|(_, k)| *k == CodeTokenKind::Comment)
            .map(|(r, _)| &bash[r.clone()])
            .collect();
        assert_eq!(bash_comments, vec!["# glob"]);
    }

    #[test]
    fn clike_block_comments_and_rust_lifetimes_work_without_corrupting_lines() {
        let rust = "fn borrow<'a>(s: &'a str) -> usize {\n    /* multi\n       line */\n    let n = 42; // tail\n    n\n}";
        let tokens = tokenize_code_block(rust, Some("rust"));
        let by_kind = |kind: CodeTokenKind| -> Vec<&str> {
            tokens
                .iter()
                .filter(|(_, k)| *k == kind)
                .map(|(r, _)| &rust[r.clone()])
                .collect()
        };
        assert_eq!(by_kind(CodeTokenKind::Keyword), vec!["fn", "let"]);
        assert_eq!(by_kind(CodeTokenKind::StringLiteral), Vec::<&str>::new());
        assert_eq!(by_kind(CodeTokenKind::NumberLiteral), vec!["42"]);
        assert_eq!(
            by_kind(CodeTokenKind::Comment),
            vec!["/* multi\n       line */", "// tail"]
        );
    }

    #[test]
    fn rust_nested_block_comments_and_python_multiline_triple_quotes() {
        let rust = "/* outer /* inner 注释 */ still comment */\nlet x = 1;";
        let rust_tokens = tokenize_code_block(rust, Some("rust"));
        let rust_comments: Vec<&str> = rust_tokens
            .iter()
            .filter(|(_, k)| *k == CodeTokenKind::Comment)
            .map(|(r, _)| &rust[r.clone()])
            .collect();
        let rust_keywords: Vec<&str> = rust_tokens
            .iter()
            .filter(|(_, k)| *k == CodeTokenKind::Keyword)
            .map(|(r, _)| &rust[r.clone()])
            .collect();
        assert_eq!(
            rust_comments,
            vec!["/* outer /* inner 注释 */ still comment */"]
        );
        assert_eq!(rust_keywords, vec!["let"]);

        let py = "def run():\n    \"\"\"说明文档\n    def not_keyword(): return 99\n    含转义\\\"与\\中\n    \"\"\"\n    return 1\n";
        let py_tokens = tokenize_code_block(py, Some("python"));
        let py_keywords: Vec<&str> = py_tokens
            .iter()
            .filter(|(_, k)| *k == CodeTokenKind::Keyword)
            .map(|(r, _)| &py[r.clone()])
            .collect();
        let py_strings: Vec<&str> = py_tokens
            .iter()
            .filter(|(_, k)| *k == CodeTokenKind::StringLiteral)
            .map(|(r, _)| &py[r.clone()])
            .collect();
        assert_eq!(py_keywords, vec!["def", "return"]);
        assert_eq!(py_strings.len(), 1);
        assert!(py_strings[0].starts_with("\"\"\"说明文档"));
        assert!(py_strings[0].ends_with("\"\"\""));
        let py_lines = tokenize_code_lines(py, Some("python"));
        assert_eq!(py_lines.len(), 6);
        assert!(
            py_lines[2]
                .1
                .iter()
                .all(|(_, k)| *k == CodeTokenKind::StringLiteral),
            "middle line of Python triple-quoted string must stay StringLiteral"
        );
    }
}
