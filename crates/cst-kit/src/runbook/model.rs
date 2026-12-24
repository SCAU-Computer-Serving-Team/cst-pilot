use chrono::{Local, NaiveDate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const MAX_RUNBOOK_ITEMS: usize = 20;
/// Engine identifier stamped on newly generated bundled PowerShell 7 runbook plans.
pub const BUNDLED_PWSH7_ENGINE: &str = "bundled-pwsh7";

/// 风险等级："safe" 安全（仅清理可再生缓存、刷新无害状态）、"low" 较安全（可回退配置或软件调整）、"confirm" 需确认（删除文件、修改服务/注册表/网络等不可逆操作；高危破坏系统或只读诊断采集禁止写入清单）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Safe,
    Low,
    Confirm,
}
impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Self::Safe => "安全",
            Self::Low => "较安全",
            Self::Confirm => "需确认",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Shell {
    Cmd,
    Powershell,
}
impl Shell {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cmd => "cmd",
            Self::Powershell => "PowerShell",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RunbookAction {
    #[default]
    Plan,
    Deprecate,
    List,
    Export,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct RunbookItem {
    #[schemars(length(min = 1, max = 300))]
    pub summary: String,
    #[schemars(length(min = 1, max = 2000))]
    pub command: String,
    /// 新建清单仅接受 "powershell"（传 "cmd" 将被建单审查拒绝）；保留 "cmd" 仅用于历史记录回放、复制与导出兼容。
    pub shell: Shell,
    #[serde(default)]
    pub admin: bool,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunbookToolInput {
    /// 操作类型："plan" 新建命令清单（默认，总是生成新 runbookId）；"deprecate" 废弃已有清单；"list" 列举当前会话分支清单；"export" 按 runbookId 导出为 .txt。
    #[serde(default)]
    pub action: RunbookAction,
    /// 清单标题（1–48 字符），仅 plan 模式必填。
    #[schemars(length(min = 1, max = 48))]
    pub title: Option<String>,
    /// 风险等级："safe" 安全（仅清理可再生缓存、刷新无害状态）、"low" 较安全（可回退配置或软件调整）、"confirm" 需确认（删除文件、修改服务/注册表/网络等不可逆操作；高危破坏系统或只读诊断采集禁止写入清单），仅 plan 模式必填。
    pub level: Option<Level>,
    /// 命令步骤列表（1–20 项），仅 plan 模式必填。
    #[schemars(length(min = 1, max = 20))]
    pub items: Option<Vec<RunbookItem>>,
    /// 置 true 时在 plan 生成后顺带导出 .txt 文本文件至 artifacts/<日期>/runbook/，默认 false（不落盘）。
    pub export: Option<bool>,
    /// 目标清单 UUID，仅 deprecate 与 export 模式必填（plan 模式禁传）。
    pub runbook_id: Option<String>,
    /// 废弃原因短句（1–80 字符），仅 deprecate 模式可选传入，将直接展示在卡片底栏。
    #[schemars(length(min = 1, max = 80))]
    pub reason: Option<String>,
    /// 置 true 时在 list 结果中包含已废弃清单，默认 false。
    pub include_deprecated: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanInput {
    #[schemars(length(min = 1, max = 48))]
    pub title: String,
    pub level: Level,
    #[schemars(length(min = 1, max = 20))]
    pub items: Vec<RunbookItem>,
    #[serde(default)]
    pub export: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeliverInput {
    pub runbook_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub runbook_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<u16>,
    pub version: u64,
    pub day: String,
    pub created_at: String,
    pub time_text: String,
    pub title: String,
    pub level: Level,
    #[serde(default)]
    pub level_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_fingerprint: Option<String>,
    /// Execution engine identity (`Some("bundled-pwsh7")` for new plans; `None` for legacy 5.1/cmd plans).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    pub commands: Vec<RunbookItem>,
}

pub fn artifact_date(value: Option<&str>) -> Result<String, String> {
    let day = value
        .map(str::to_owned)
        .unwrap_or_else(|| Local::now().format("%Y-%m-%d").to_string());
    if day.len() != 10
        || !day.as_bytes()[0].is_ascii_digit()
        || day.starts_with('0')
        || !NaiveDate::parse_from_str(&day, "%Y-%m-%d")
            .is_ok_and(|date| date.format("%Y-%m-%d").to_string() == day)
    {
        return Err("请求的产物日期无效，请使用 YYYY-MM-DD。".into());
    }
    Ok(day)
}

pub fn validate(title: &str, items: &[RunbookItem]) -> Result<(String, Vec<RunbookItem>), String> {
    let title = text(title, "title", 48)?;
    let title: String = title
        .chars()
        .filter(|c| !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .collect();
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    // Windows ignores trailing dots/spaces in normal paths. Remove them before naming.
    let title = title.trim_end_matches(['.', ' ']);
    let title = if title.is_empty() {
        "命令清单"
    } else {
        title
    }
    .to_owned();
    if items.is_empty() || items.len() > 20 {
        return Err("命令数量必须是 1–20 条。".into());
    }
    let items = items
        .iter()
        .map(|item| {
            Ok(RunbookItem {
                summary: text(&item.summary, "说明", 300)?,
                command: text(&item.command, "命令", 2000)?,
                shell: item.shell,
                admin: item.admin,
            })
        })
        .collect::<Result<_, String>>()?;
    Ok((title, items))
}

pub fn validate_reason(value: &str) -> Result<String, String> {
    if value.contains('\t') {
        return Err("废弃原因不能包含制表符。".into());
    }
    text(value, "废弃原因", 80)
}

fn text(value: &str, field: &str, max: usize) -> Result<String, String> {
    if value.chars().any(|c| {
        matches!(c, '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}')
            || (c.is_control() && c != '\t')
    }) {
        return Err(format!("{field}不能包含换行或控制字符。"));
    }
    let value = value.trim();
    if value.is_empty() || value.chars().count() > max {
        return Err(format!("{field}必须是 1–{max} 字的单行文本。"));
    }
    Ok(value.into())
}

pub fn build_body(title: &str, level: Level, items: &[RunbookItem], time: &str) -> Vec<u8> {
    let mut lines = vec![
        format!("{title}（{}） {time}", level.label()),
        String::new(),
    ];
    for item in items {
        let privilege = if item.admin {
            "管理员"
        } else {
            "普通权限"
        };
        lines.extend([
            format!("环境：{}（{privilege}）", item.shell.label()),
            format!("说明：{}", item.summary),
            "命令：".into(),
            item.command.clone(),
            String::new(),
        ]);
    }
    format!("\u{feff}{}", lines.join("\r\n")).into_bytes()
}
