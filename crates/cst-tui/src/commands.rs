use cst_client::{ModelChoiceDto, ProviderStatusDto, SessionSummary, ThemeModeDto};

pub const ALL_THINKING_LEVELS: [&str; 7] =
    ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashCategory {
    Session,
    ModelAuth,
    ViewLocal,
    Skill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlashCommandSpec {
    pub command: &'static str,
    pub usage: &'static str,
    pub description: &'static str,
    pub category: SlashCategory,
}

/// Complete catalog of 20 TUI commands + 12 built-in diagnostic skills (`app/skills/`).
pub const TUI_SLASH_CATALOG: &[SlashCommandSpec] = &[
    // Conversation & session management (8)
    SlashCommandSpec {
        command: "/new",
        usage: "/new",
        description: "新建空白对话",
        category: SlashCategory::Session,
    },
    SlashCommandSpec {
        command: "/resume",
        usage: "/resume [关键字]",
        description: "搜索并切换历史会话",
        category: SlashCategory::Session,
    },
    SlashCommandSpec {
        command: "/name",
        usage: "/name [新标题]",
        description: "重命名当前会话",
        category: SlashCategory::Session,
    },
    SlashCommandSpec {
        command: "/compact",
        usage: "/compact [说明]",
        description: "压缩早期上下文并保留关键结论",
        category: SlashCategory::Session,
    },
    SlashCommandSpec {
        command: "/context",
        usage: "/context",
        description: "查看当前上下文占比与会话累计用量",
        category: SlashCategory::Session,
    },
    SlashCommandSpec {
        command: "/fork",
        usage: "/fork",
        description: "从当前最新助手节点派生新会话",
        category: SlashCategory::Session,
    },
    SlashCommandSpec {
        command: "/tree",
        usage: "/tree",
        description: "打开同窗分支树视图",
        category: SlashCategory::Session,
    },
    SlashCommandSpec {
        command: "/export",
        usage: "/export",
        description: "打开同窗会话导出与预览",
        category: SlashCategory::Session,
    },
    // Model, thinking & auth (5)
    SlashCommandSpec {
        command: "/model",
        usage: "/model [关键字]",
        description: "切换当前会话模型",
        category: SlashCategory::ModelAuth,
    },
    SlashCommandSpec {
        command: "/thinking",
        usage: "/thinking [off|minimal|low|medium|high|xhigh|max]",
        description: "切换思考强度档位",
        category: SlashCategory::ModelAuth,
    },
    SlashCommandSpec {
        command: "/scoped-models",
        usage: "/scoped-models",
        description: "打开同窗「设置 · 模型偏好」",
        category: SlashCategory::ModelAuth,
    },
    SlashCommandSpec {
        command: "/login",
        usage: "/login [provider]",
        description: "打开同窗登录与提供商密钥配置",
        category: SlashCategory::ModelAuth,
    },
    SlashCommandSpec {
        command: "/logout",
        usage: "/logout [provider]",
        description: "退出指定已登录提供商",
        category: SlashCategory::ModelAuth,
    },
    // View, channel & local terminal controls (7)
    SlashCommandSpec {
        command: "/shell",
        usage: "/shell",
        description: "打开内置Pwsh7 终端",
        category: SlashCategory::ViewLocal,
    },
    SlashCommandSpec {
        command: "/web",
        usage: "/web",
        description: "切换至本机 Web 界面",
        category: SlashCategory::ViewLocal,
    },
    SlashCommandSpec {
        command: "/gui",
        usage: "/gui",
        description: "切回同窗桌面图形视图",
        category: SlashCategory::ViewLocal,
    },
    SlashCommandSpec {
        command: "/theme",
        usage: "/theme [light|dark|system]",
        description: "切换终端独立主题（存 tui.json）",
        category: SlashCategory::ViewLocal,
    },
    SlashCommandSpec {
        command: "/font",
        usage: "/font [12..24|+|-|reset]",
        description: "调整终端字号（存 tui.json）",
        category: SlashCategory::ViewLocal,
    },
    SlashCommandSpec {
        command: "/clear-images",
        usage: "/clear-images",
        description: "清空当前草稿中的图片附件",
        category: SlashCategory::ViewLocal,
    },
    SlashCommandSpec {
        command: "/help",
        usage: "/help",
        description: "显示命令与快捷键速查",
        category: SlashCategory::ViewLocal,
    },
    // Built-in diagnostic & search skills (12, matching `app/skills/`)
    SlashCommandSpec {
        command: "/skill:disk",
        usage: "/skill:disk",
        description: "分区容量、磁盘健康与目录空间排查",
        category: SlashCategory::Skill,
    },
    SlashCommandSpec {
        command: "/skill:ls",
        usage: "/skill:ls",
        description: "浏览指定目录结构与文件大小",
        category: SlashCategory::Skill,
    },
    SlashCommandSpec {
        command: "/skill:sys",
        usage: "/skill:sys",
        description: "整机硬件、CPU、内存、GPU 与传感器采样",
        category: SlashCategory::Skill,
    },
    SlashCommandSpec {
        command: "/skill:startup",
        usage: "/skill:startup",
        description: "开机自启项与自启服务盘点",
        category: SlashCategory::Skill,
    },
    SlashCommandSpec {
        command: "/skill:eventlog",
        usage: "/skill:eventlog",
        description: "系统、开关机、崩溃与磁盘事件日志检索",
        category: SlashCategory::Skill,
    },
    SlashCommandSpec {
        command: "/skill:driver",
        usage: "/skill:driver",
        description: "异常设备、核心硬件与外设驱动排查",
        category: SlashCategory::Skill,
    },
    SlashCommandSpec {
        command: "/skill:files",
        usage: "/skill:files",
        description: "全电脑文件查找与多编码正文正则检索",
        category: SlashCategory::Skill,
    },
    SlashCommandSpec {
        command: "/skill:web-search",
        usage: "/skill:web-search",
        description: "联网检索错误码与硬件技术资料",
        category: SlashCategory::Skill,
    },
    SlashCommandSpec {
        command: "/skill:runbook",
        usage: "/skill:runbook",
        description: "生成可审阅的内置Pwsh7 修复命令清单",
        category: SlashCategory::Skill,
    },
    SlashCommandSpec {
        command: "/skill:bitlocker",
        usage: "/skill:bitlocker",
        description: "BitLocker 卷状态核查、解锁与解密",
        category: SlashCategory::Skill,
    },
    SlashCommandSpec {
        command: "/skill:codemode",
        usage: "/skill:codemode",
        description: "只读 JavaScript 脚本沙箱并发排查与聚合",
        category: SlashCategory::Skill,
    },
    SlashCommandSpec {
        command: "/skill:pwsh",
        usage: "/skill:pwsh",
        description: "只读内置Pwsh7 诊断与网络排障",
        category: SlashCategory::Skill,
    },
];

pub fn filter_slash_commands(query: &str) -> Vec<&'static SlashCommandSpec> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() || q == "/" {
        return TUI_SLASH_CATALOG.iter().collect();
    }
    let needle = q.strip_prefix('/').unwrap_or(&q);
    const DESKTOP_ALIAS: SlashCommandSpec = SlashCommandSpec {
        command: "/desktop",
        usage: "/desktop",
        description: "切换到图形窗口",
        category: SlashCategory::ViewLocal,
    };
    let mut hits: Vec<&'static SlashCommandSpec> = TUI_SLASH_CATALOG
        .iter()
        .filter(|spec| {
            let cmd = spec.command.to_ascii_lowercase();
            let desc = spec.description.to_ascii_lowercase();
            cmd.contains(needle) || desc.contains(needle)
        })
        .collect();
    if "desktop".starts_with(needle) {
        hits.push(&DESKTOP_ALIAS);
    }
    hits.sort_by_key(|spec| {
        let cmd = spec.command.strip_prefix('/').unwrap_or(spec.command);
        if cmd.starts_with(needle) {
            0
        } else if cmd.contains(needle) {
            1
        } else {
            2
        }
    });
    hits
}

/// Active interactive modal/completion popup rendered inside the TUI viewport.
#[derive(Debug, Clone)]
pub enum TuiPopup {
    SlashCompletion {
        replace_start: usize,
        replace_end: usize,
        items: Vec<&'static SlashCommandSpec>,
        selected: usize,
    },
    FileCompletion {
        request_id: u64,
        replace_start: usize,
        replace_end: usize,
        query: String,
        items: Vec<String>,
        selected: usize,
    },
    ResumeSession {
        query: String,
        items: Vec<SessionSummary>,
        selected: usize,
    },
    SelectModel {
        query: String,
        items: Vec<ModelChoiceDto>,
        selected: usize,
    },
    SelectThinking {
        levels: Vec<String>,
        selected: usize,
    },
    LogoutProvider {
        items: Vec<ProviderStatusDto>,
        selected: usize,
        confirming: Option<Box<ProviderStatusDto>>,
    },
    RenameSession {
        draft_title: String,
    },
    ConfirmOutboxDestructive {
        session_id: Option<String>,
        client_message_id: String,
        is_edit: bool,
        expected_draft_revision: Option<u64>,
        message: String,
    },
}

impl TuiPopup {
    pub fn title(&self) -> &'static str {
        match self {
            Self::SlashCompletion { .. } => {
                "命令与技能补全（↑↓ 选择 · Tab 补全 · Enter 执行 · Esc 关闭）"
            }
            Self::FileCompletion { .. } => "文件补全（↑↓ 选择 · Tab/Enter 插入 · Esc 关闭）",
            Self::ResumeSession { .. } => {
                "切换历史会话（输入过滤 · ↑↓ 选择 · Enter 打开 · Esc 关闭）"
            }
            Self::SelectModel { .. } => {
                "选择当前会话模型（输入过滤 · ↑↓ 选择 · Enter 切换 · Esc 关闭）"
            }
            Self::SelectThinking { .. } => "选择思考强度（↑↓ 选择 · Enter 切换 · Esc 关闭）",
            Self::LogoutProvider { confirming, .. } => {
                if confirming.is_some() {
                    "确认退出提供商（Enter 确认 · Esc 取消）"
                } else {
                    "选择要退出的提供商（↑↓ 选择 · Enter 继续 · Esc 关闭）"
                }
            }
            Self::RenameSession { .. } => "重命名当前会话（Enter 提交 · Esc 取消）",
            Self::ConfirmOutboxDestructive { .. } => "确认操作（Enter 确认 · Esc 取消）",
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        let (len, sel) = match self {
            Self::SlashCompletion {
                items, selected, ..
            } => (items.len(), selected),
            Self::FileCompletion {
                items, selected, ..
            } => (items.len(), selected),
            Self::ResumeSession {
                items, selected, ..
            } => (items.len(), selected),
            Self::SelectModel {
                items, selected, ..
            } => (items.len(), selected),
            Self::SelectThinking { levels, selected } => (levels.len(), selected),
            Self::LogoutProvider {
                items,
                selected,
                confirming,
            } => {
                if confirming.is_some() {
                    return;
                }
                (items.len(), selected)
            }
            Self::RenameSession { .. } | Self::ConfirmOutboxDestructive { .. } => return,
        };
        if len == 0 {
            *sel = 0;
            return;
        }
        let next = ((*sel as isize) + delta).rem_euclid(len as isize) as usize;
        *sel = next;
    }
}

/// High-level parsed command invoked when the user presses Enter on a `/...` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedSlashCommand {
    New,
    Resume(String),
    Name(Option<String>),
    Compact(Option<String>),
    Context,
    Fork,
    Tree,
    Export,
    Model(String),
    Thinking(Option<String>),
    ScopedModels,
    Login(Option<String>),
    Logout(Option<String>),
    Shell,
    ShellInvalid(String),
    Web,
    Gui,
    Theme(Option<ThemeModeDto>),
    ThemeInvalid(String),
    Font(FontCommandArg),
    ClearImages,
    Help,
    Skill { name: String, rest: String },
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FontCommandArg {
    Show,
    Increase,
    Decrease,
    Reset,
    Set(u16),
    Invalid(String),
}

pub fn parse_slash_command(raw: &str) -> Option<ParsedSlashCommand> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let head = parts.next().unwrap_or("");
    let rest = parts.next().map(str::trim).unwrap_or("");
    let head_lower = head.to_ascii_lowercase();

    if let Some(skill) = head_lower.strip_prefix("/skill:") {
        let known = TUI_SLASH_CATALOG.iter().any(|s| s.command == head_lower);
        if known && !skill.is_empty() {
            return Some(ParsedSlashCommand::Skill {
                name: skill.to_owned(),
                rest: rest.to_owned(),
            });
        }
        return Some(ParsedSlashCommand::Unknown(head.to_owned()));
    }

    Some(match head_lower.as_str() {
        "/new" => ParsedSlashCommand::New,
        "/resume" => ParsedSlashCommand::Resume(rest.to_owned()),
        "/name" => ParsedSlashCommand::Name((!rest.is_empty()).then(|| rest.to_owned())),
        "/compact" => ParsedSlashCommand::Compact((!rest.is_empty()).then(|| rest.to_owned())),
        "/context" => ParsedSlashCommand::Context,
        "/fork" => ParsedSlashCommand::Fork,
        "/tree" => ParsedSlashCommand::Tree,
        "/export" => ParsedSlashCommand::Export,
        "/model" => ParsedSlashCommand::Model(rest.to_owned()),
        "/thinking" => {
            ParsedSlashCommand::Thinking((!rest.is_empty()).then(|| rest.to_ascii_lowercase()))
        }
        "/scoped-models" => ParsedSlashCommand::ScopedModels,
        "/login" => ParsedSlashCommand::Login((!rest.is_empty()).then(|| rest.to_owned())),
        "/logout" => ParsedSlashCommand::Logout((!rest.is_empty()).then(|| rest.to_owned())),
        "/shell" => {
            if rest.is_empty() {
                ParsedSlashCommand::Shell
            } else {
                ParsedSlashCommand::ShellInvalid(rest.to_owned())
            }
        }
        "/web" => ParsedSlashCommand::Web,
        "/gui" | "/desktop" => ParsedSlashCommand::Gui,
        "/theme" => {
            if rest.is_empty() {
                ParsedSlashCommand::Theme(None)
            } else {
                match rest.to_ascii_lowercase().as_str() {
                    "light" => ParsedSlashCommand::Theme(Some(ThemeModeDto::Light)),
                    "dark" => ParsedSlashCommand::Theme(Some(ThemeModeDto::Dark)),
                    "system" => ParsedSlashCommand::Theme(Some(ThemeModeDto::System)),
                    other => ParsedSlashCommand::ThemeInvalid(other.to_owned()),
                }
            }
        }
        "/font" => {
            if rest.is_empty() {
                ParsedSlashCommand::Font(FontCommandArg::Show)
            } else {
                match rest.to_ascii_lowercase().as_str() {
                    "+" | "up" | "inc" => ParsedSlashCommand::Font(FontCommandArg::Increase),
                    "-" | "down" | "dec" => ParsedSlashCommand::Font(FontCommandArg::Decrease),
                    "reset" | "default" => ParsedSlashCommand::Font(FontCommandArg::Reset),
                    other => match other.parse::<u16>() {
                        Ok(sz) if (12..=24).contains(&sz) => {
                            ParsedSlashCommand::Font(FontCommandArg::Set(sz))
                        }
                        _ => ParsedSlashCommand::Font(FontCommandArg::Invalid(other.to_owned())),
                    },
                }
            }
        }
        "/clear-images" => ParsedSlashCommand::ClearImages,
        "/help" => ParsedSlashCommand::Help,
        _ => ParsedSlashCommand::Unknown(head.to_owned()),
    })
}

pub fn build_help_text() -> String {
    let mut lines = vec![
        "### 内置终端命令与快捷键".to_owned(),
        String::new(),
        "- **会话**：`/new` 新建 · `/resume [词]` 切换 · `/name [名]` 重命名 · `/compact [说明]` 压缩 · `/context` 上下文洞察 · `/fork` 派生 · `/tree` 分支树 · `/export` 导出".to_owned(),
        "- **模型与认证**：`/model [词]` 换模型 · `/thinking [档位]` 思考强度（7 档含 `xhigh`）· `/scoped-models` 模型偏好 · `/login` 登录 · `/logout` 退出单服务".to_owned(),
        "- **视图与终端**：`/shell` 打开内置Pwsh7 终端 · `/gui` 切回桌面 · `/web` 打开网页 · `/theme [light|dark|system]` 终端主题 · `/font [12..24|+|-|reset]` 字号 · `/clear-images` 清草稿图片".to_owned(),
        "- **技能**：输入 `/skill:` 补全 12 项诊断与检索技能；输入 `@` 补全工作目录文件。".to_owned(),
        "- **快捷键**：`Enter` 发送 · `Shift+Enter` 换行 · `Ctrl+Enter` 立即插话 · `Shift+Tab` 切换思考强度 · `Ctrl+A` 全选 · `Ctrl+Backspace`/`Ctrl+W`/`Alt+Backspace` 向左删词 · `Ctrl+Delete`/`Alt+D` 向右删词 · `Ctrl+U`/`Ctrl+K` 删至行首/行尾 · `Ctrl+←/→`/`Alt+B/F` 按词移动 · `Home`/`Ctrl+E` 行首/行尾 · `Ctrl+↑/↓` 队列导航 · `Ctrl+=/-/0` 调字号 · `Ctrl+C`/`Ctrl+Shift+C` 复制选区 · `F6` 切换操作焦点 · `Alt+M` 切换界面视图 · `Tab` 补全或切换 BitLocker 密码焦点 · `Esc` 逐层退出浮层或停止生成。".to_owned(),
    ];
    lines.push(String::new());
    lines.join("\n")
}

fn format_compact_count(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.2}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.1}k", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

fn format_context_bar(percent: f64, width: usize) -> String {
    let filled = ((percent.clamp(0.0, 100.0) / 100.0) * width as f64).round() as usize;
    let filled = filled.min(width);
    let mut out = String::with_capacity(width * 3);
    for _ in 0..filled {
        out.push('█');
    }
    for _ in filled..width {
        out.push('░');
    }
    out
}

fn truncate_display_width(text: &str, max_cols: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    if max_cols == 0 {
        return String::new();
    }
    let mut width = 0usize;
    let mut out = String::new();
    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if width + w > max_cols {
            if max_cols >= 1 {
                while !out.is_empty() && width + 1 > max_cols {
                    if let Some(popped) = out.pop() {
                        width = width.saturating_sub(popped.width().unwrap_or(0));
                    }
                }
                if width < max_cols {
                    out.push('…');
                }
            }
            break;
        }
        out.push(ch);
        width += w;
    }
    out
}

/// 生成内置 TUI `/context` 固定 2 行输出（对齐 `tKT2C → Uu7Wp → tHOr1`）。
pub fn build_context_command_output(session: Option<&cst_client::SessionViewSnapshot>) -> String {
    build_context_command_output_for_width(session, 120)
}

/// 按可用终端列宽生成严格 2 行的 `/context` 文本，避免窄屏折行。
pub fn build_context_command_output_for_width(
    session: Option<&cst_client::SessionViewSnapshot>,
    max_cols: usize,
) -> String {
    use unicode_width::UnicodeWidthStr;
    let budget = max_cols.max(40);
    let Some(session) = session else {
        return "当前上下文 ░░░░░░░░░░░░░░░░░░░░  暂无活跃会话\n会话累计   计费 0 · 缓存命中 — · API计费 —".to_owned();
    };

    let ctx_usage = session.context_usage.as_ref();
    let used = ctx_usage
        .and_then(|u| u.get("tokens"))
        .and_then(serde_json::Value::as_u64);
    let window = ctx_usage
        .and_then(|u| u.get("contextWindow").or_else(|| u.get("limit")))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let estimated = ctx_usage
        .and_then(|u| u.get("source"))
        .and_then(serde_json::Value::as_str)
        == Some("estimated");
    let pct = ctx_usage
        .and_then(|u| u.get("percent"))
        .and_then(serde_json::Value::as_f64)
        .or_else(|| {
            let u = used?;
            (window > 0).then(|| (u as f64 / window as f64) * 100.0)
        })
        .unwrap_or(0.0)
        .clamp(0.0, 100.0);

    let bar_width = if budget < 64 { 12 } else { 20 };
    let raw_line1 = match used {
        Some(tokens) if window > 0 => {
            let prefix = if estimated { "~" } else { "" };
            format!(
                "当前上下文 {}  {prefix}{} / {} ({pct:.1}%)",
                format_context_bar(pct, bar_width),
                format_compact_count(tokens),
                format_compact_count(window)
            )
        }
        _ => format!(
            "当前上下文 {}  用量未知",
            format_context_bar(0.0, bar_width)
        ),
    };
    let line1 = if raw_line1.width() > budget {
        truncate_display_width(&raw_line1, budget)
    } else {
        raw_line1
    };

    let totals = session.usage.as_ref().and_then(|u| u.get("sessionTotals"));

    let mut total_tokens = totals
        .and_then(|t| t.get("totalTokens"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let mut cache_hit = totals
        .and_then(|t| t.get("cacheHitRate"))
        .and_then(serde_json::Value::as_f64);
    let tok_s = totals
        .and_then(|t| t.get("avgOutputTokPerSec"))
        .and_then(serde_json::Value::as_f64);
    let cny = totals
        .and_then(|t| t.pointer("/apiCost/cny"))
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0);
    let usd = totals
        .and_then(|t| t.pointer("/apiCost/usd"))
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0);
    let mut cstoa_used = totals
        .and_then(|t| t.get("cstoaUsed"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let cstoa_points = totals
        .and_then(|t| t.get("cstoaPoints"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let mut compactions = totals
        .and_then(|t| t.get("compactionCount"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);

    // 兜底：若尚未刷新 `/usage` 中的 sessionTotals，按服务端一致口径扫描本地条目汇总
    if totals.is_none() {
        let mut cache_read_sum = 0u64;
        let mut total_in_sum = 0u64;
        for entry in session.entries.iter() {
            let entry_type = entry.get("type").and_then(serde_json::Value::as_str);
            let outer_role = entry.get("role").and_then(serde_json::Value::as_str);
            let msg = entry.get("message");
            let msg_role = msg
                .and_then(|m| m.get("role"))
                .and_then(serde_json::Value::as_str);
            if entry_type == Some("compaction")
                || outer_role == Some("compactionSummary")
                || msg_role == Some("compactionSummary")
            {
                compactions = compactions.saturating_add(1);
                continue;
            }
            if let Some(msg) = msg
                && msg_role == Some("assistant")
            {
                // 先登记 CSTOA 使用标记再过滤失败/中止用量，确保仅失败尝试仍显示 CSTOA 未知（R4-P2-05）。
                if msg.get("provider").and_then(serde_json::Value::as_str) == Some("cstoa") {
                    cstoa_used = true;
                }
                if matches!(
                    msg.get("stopReason").and_then(serde_json::Value::as_str),
                    Some("error" | "aborted")
                ) {
                    continue;
                }
                if let Some(u) = msg.get("usage") {
                    let inp = u
                        .get("input")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0);
                    let out = u
                        .get("output")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0);
                    let cr = u
                        .get("cacheRead")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0);
                    let cw = u
                        .get("cacheWrite")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0);
                    let component_sum = inp
                        .saturating_add(out)
                        .saturating_add(cr)
                        .saturating_add(cw);
                    let tot = u
                        .get("totalTokens")
                        .and_then(serde_json::Value::as_u64)
                        .filter(|v| *v > 0)
                        .unwrap_or(component_sum);
                    total_tokens = total_tokens.saturating_add(tot);
                    cache_read_sum = cache_read_sum.saturating_add(cr);
                    total_in_sum = total_in_sum
                        .saturating_add(inp)
                        .saturating_add(cr)
                        .saturating_add(cw);
                }
            }
        }
        if total_in_sum > 0 {
            cache_hit = Some(cache_read_sum as f64 / total_in_sum as f64);
        }
    }

    let build_line2 = |compact: bool| -> String {
        let mut segs = Vec::new();
        segs.push(format!("计费 {}", format_compact_count(total_tokens)));
        if let Some(rate) = cache_hit {
            if compact {
                segs.push(format!("命中 {:.1}%", (rate * 100.0).clamp(0.0, 100.0)));
            } else {
                segs.push(format!("缓存命中 {:.1}%", (rate * 100.0).clamp(0.0, 100.0)));
            }
        } else if compact {
            segs.push("命中 —".to_owned());
        } else {
            segs.push("缓存命中 —".to_owned());
        }
        if let Some(rate) = tok_s
            && rate > 0.0
        {
            if compact {
                segs.push(format!("{:.0} tok/s", rate));
            } else {
                segs.push(format!("平均输出 {:.0} tok/s", rate));
            }
        }
        let cost_text = if totals.is_none() {
            "API计费 未知".to_owned()
        } else {
            match (cny > 0.0, usd > 0.0) {
                (true, true) => format!("API计费 ¥{cny:.2} · ${usd:.2}"),
                (false, true) => format!("API计费 ${usd:.2}"),
                _ => format!("API计费 ¥{cny:.2}"),
            }
        };
        segs.push(cost_text);
        if cstoa_used {
            if totals.is_none() {
                segs.push("CSTOA 未知".to_owned());
            } else if compact {
                segs.push(format!("CSTOA {cstoa_points}"));
            } else {
                segs.push(format!("CSTOA {cstoa_points} 积分"));
            }
        }
        if compactions > 0 {
            segs.push(format!("压缩 {compactions} 次"));
        }
        if compact {
            format!("累计 {}", segs.join(" · "))
        } else {
            format!("会话累计   {}", segs.join(" · "))
        }
    };

    let full_line2 = build_line2(false);
    let line2 = if full_line2.width() <= budget {
        full_line2
    } else {
        let compact_line2 = build_line2(true);
        if compact_line2.width() <= budget {
            compact_line2
        } else {
            truncate_display_width(&compact_line2, budget)
        }
    };
    format!("{line1}\n{line2}")
}
