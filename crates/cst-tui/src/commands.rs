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

/// Complete catalog of 19 TUI commands + 12 built-in diagnostic skills (`app/skills/`).
pub const TUI_SLASH_CATALOG: &[SlashCommandSpec] = &[
    // Conversation & session management (7)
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
        description: "打开内置 PowerShell 终端",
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
        description: "生成可审阅的内置 PowerShell 7 修复命令清单",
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
        description: "只读内置 PowerShell 7 诊断与网络排障",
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
        "- **会话**：`/new` 新建 · `/resume [词]` 切换 · `/name [名]` 重命名 · `/compact [说明]` 压缩 · `/fork` 派生 · `/tree` 分支树 · `/export` 导出".to_owned(),
        "- **模型与认证**：`/model [词]` 换模型 · `/thinking [档位]` 思考强度（7 档含 `xhigh`）· `/scoped-models` 模型偏好 · `/login` 登录 · `/logout` 退出单服务".to_owned(),
        "- **视图与终端**：`/shell` 打开内置 PowerShell 终端 · `/gui` 切回桌面 · `/web` 打开网页 · `/theme [light|dark|system]` 终端主题 · `/font [12..24|+|-|reset]` 字号 · `/clear-images` 清草稿图片".to_owned(),
        "- **技能**：输入 `/skill:` 补全 12 项诊断与检索技能；输入 `@` 补全工作目录文件。".to_owned(),
        "- **快捷键**：`Enter` 发送 · `Shift+Enter` 换行 · `Ctrl+Enter` 立即插话 · `Shift+Tab` 切换思考强度 · `Ctrl+A` 全选 · `Ctrl+Backspace`/`Ctrl+W`/`Alt+Backspace` 向左删词 · `Ctrl+Delete`/`Alt+D` 向右删词 · `Ctrl+U`/`Ctrl+K` 删至行首/行尾 · `Ctrl+←/→`/`Alt+B/F` 按词移动 · `Home`/`Ctrl+E` 行首/行尾 · `Ctrl+↑/↓` 队列导航 · `Ctrl+=/-/0` 调字号 · `Ctrl+C`/`Ctrl+Shift+C` 复制选区 · `F6` 切换操作焦点 · `Alt+M` 切换界面视图 · `Tab` 补全或切换 BitLocker 密码焦点 · `Esc` 逐层退出浮层或停止生成。".to_owned(),
    ];
    lines.push(String::new());
    lines.join("\n")
}
