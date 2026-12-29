use chrono::{DateTime, Datelike, Days, Duration as ChronoDuration, Local, NaiveDate, Utc};
use cst_client::InsightsCurrencyCostDto;
use gpui_kit::{Hsla, rgba};

use crate::theme::DesktopPalette;

/// 长列表默认折叠展示上限（超过后折叠，底部提供展开/收起控制）。
pub(super) const DEFAULT_LIST_FOLD_LIMIT: usize = 20;
pub(super) const MIN_CALENDAR_YEAR: i32 = 1970;
pub(super) const MAX_CALENDAR_YEAR: i32 = 2100;

/// 专属 26 项 `insight-*` 色阶（严格对齐 `design/cst-pilot-desktop.pen` `Idn2E`），不写入全局 `DesktopPalette`。
#[derive(Clone, Copy)]
pub(super) struct InsightColors {
    pub(super) cat_tool_result: Hsla,
    pub(super) cat_tool_call: Hsla,
    pub(super) cat_tool_def: Hsla,
    pub(super) cat_sys: Hsla,
    pub(super) cat_skill: Hsla,
    pub(super) cat_dialog: Hsla,
    pub(super) cat_thinking: Hsla,
    pub(super) cat_inject: Hsla,
    pub(super) cat_summary: Hsla,
    pub(super) bar: [Hsla; 5],
    pub(super) reserve_compact: Hsla,
    pub(super) reserve_output: Hsla,
    pub(super) signal_danger_soft: Hsla,
    pub(super) tint_warning: Hsla,
    pub(super) tint_danger: Hsla,
    pub(super) tint_danger_text: Hsla,
    pub(super) time_wait: Hsla,
    pub(super) time_think: Hsla,
    pub(super) time_reply: Hsla,
    pub(super) time_args: Hsla,
    pub(super) time_exec: Hsla,
    pub(super) time_other: Hsla,
}

fn hex_hsla(hex: u32) -> Hsla {
    rgba((hex << 8) | 0xFF).into()
}

impl InsightColors {
    pub(super) fn for_palette(palette: &DesktopPalette) -> Self {
        if palette.mode == crate::theme::ResolvedTheme::Dark {
            Self {
                cat_tool_result: hex_hsla(0x3B6BF5),
                cat_tool_call: hex_hsla(0x3493FB),
                cat_tool_def: hex_hsla(0x7F888C),
                cat_sys: hex_hsla(0xAAB3B7),
                cat_skill: hex_hsla(0x3CB264),
                cat_dialog: hex_hsla(0x77B4FF),
                cat_thinking: hex_hsla(0x7785DE),
                cat_inject: hex_hsla(0x9776E5),
                cat_summary: hex_hsla(0xE4A247),
                bar: [
                    hex_hsla(0x21212C),
                    hex_hsla(0x162434),
                    hex_hsla(0x1D344F),
                    hex_hsla(0x2E5787),
                    hex_hsla(0x3B6BF5),
                ],
                reserve_compact: hex_hsla(0x6F4E1F),
                reserve_output: hex_hsla(0x393948),
                signal_danger_soft: hex_hsla(0x8B3531),
                tint_warning: hex_hsla(0x2C2012),
                tint_danger: hex_hsla(0x361917),
                tint_danger_text: hex_hsla(0xFF8A80),
                time_wait: hex_hsla(0xA9D0FF),
                time_think: hex_hsla(0x3B4EA8),
                time_reply: hex_hsla(0x137BE1),
                time_args: hex_hsla(0x1B85F2),
                time_exec: hex_hsla(0x189A4E),
                time_other: hex_hsla(0x4F575B),
            }
        } else {
            Self {
                cat_tool_result: hex_hsla(0x1A4BE0),
                cat_tool_call: hex_hsla(0x3493FB),
                cat_tool_def: hex_hsla(0x7F888C),
                cat_sys: hex_hsla(0x5F676C),
                cat_skill: hex_hsla(0x20A655),
                cat_dialog: hex_hsla(0x688FF8),
                cat_thinking: hex_hsla(0x7785DE),
                cat_inject: hex_hsla(0x9776E5),
                cat_summary: hex_hsla(0xDF9520),
                bar: [
                    hex_hsla(0xF4F4F5),
                    hex_hsla(0xDDECFF),
                    hex_hsla(0xA9D0FF),
                    hex_hsla(0x688FF8),
                    hex_hsla(0x1A4BE0),
                ],
                reserve_compact: hex_hsla(0xF1D8BB),
                reserve_output: hex_hsla(0xE4E4E7),
                signal_danger_soft: hex_hsla(0xFF8A80),
                tint_warning: hex_hsla(0xFAEEDF),
                tint_danger: hex_hsla(0xFFEAE8),
                tint_danger_text: hex_hsla(0xBF091B),
                time_wait: hex_hsla(0xA9D0FF),
                time_think: hex_hsla(0x3B4EA8),
                time_reply: hex_hsla(0x137BE1),
                time_args: hex_hsla(0x0665BE),
                time_exec: hex_hsla(0x189A4E),
                time_other: hex_hsla(0xC5CED2),
            }
        }
    }

    pub(super) fn token_cat(&self, key: &str) -> Hsla {
        match key {
            "tool_definitions" => self.cat_tool_def,
            "tool_results" => self.cat_tool_result,
            "tool_calls" => self.cat_tool_call,
            "system" => self.cat_sys,
            "skills" => self.cat_skill,
            "messages" | "dialog" => self.cat_dialog,
            "thinking" => self.cat_thinking,
            "hooks" => self.cat_inject,
            "compaction_summary" | "inject_and_summary" => self.cat_summary,
            _ => self.bar[2],
        }
    }

    pub(super) fn time_seg(&self, key: &str) -> Hsla {
        match key {
            "wait" => self.time_wait,
            "think" => self.time_think,
            "reply" => self.time_reply,
            "args" => self.time_args,
            "exec" => self.time_exec,
            _ => self.time_other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsightsTopic {
    Overview,
    Composition,
    Session,
}

impl InsightsTopic {
    pub(super) fn index(self) -> usize {
        match self {
            Self::Overview => 0,
            Self::Composition => 1,
            Self::Session => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DatePreset {
    Today,
    Yesterday,
    Day7,
    Day14,
    Day30,
    All,
    Custom,
}

impl DatePreset {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Today => "今天",
            Self::Yesterday => "1 天",
            Self::Day7 => "7 天",
            Self::Day14 => "14 天",
            Self::Day30 => "30 天",
            Self::All => "全部",
            Self::Custom => "自定义",
        }
    }

    pub(super) fn resolve_bounds_for(self, today: NaiveDate) -> (Option<String>, Option<String>) {
        let fmt = |d: NaiveDate| d.format("%Y-%m-%d").to_string();
        match self {
            Self::Today => (Some(fmt(today)), Some(fmt(today))),
            Self::Yesterday => {
                let y = today - ChronoDuration::days(1);
                (Some(fmt(y)), Some(fmt(y)))
            }
            Self::Day7 => (Some(fmt(today - ChronoDuration::days(6))), Some(fmt(today))),
            Self::Day14 => (
                Some(fmt(today - ChronoDuration::days(13))),
                Some(fmt(today)),
            ),
            Self::Day30 => (
                Some(fmt(today - ChronoDuration::days(29))),
                Some(fmt(today)),
            ),
            Self::All | Self::Custom => (None, None),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TrendMetric {
    Tokens,
    Cache,
    Points,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HeatMetric {
    Session,
    Token,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SessionSort {
    Updated,
    Tokens,
    Context,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EvoMode {
    Total,
    Delta,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BreakdownView {
    Groups,
    Dna,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StepFilter {
    All,
    Compaction,
    Anomaly,
    Event,
}

#[derive(Debug, Clone)]
pub enum InsightsViewEvent {
    OpenSessionChat(String),
}

pub(super) fn parse_valid_ymd_date(raw: &str) -> Option<NaiveDate> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() != 10
        || !matches!(bytes[4], b'/' | b'-')
        || bytes[4] != bytes[7]
    {
        return None;
    }
    if !bytes[..4].iter().all(u8::is_ascii_digit)
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let year: i32 = trimmed[0..4].parse().ok()?;
    let month: u32 = trimmed[5..7].parse().ok()?;
    let day: u32 = trimmed[8..10].parse().ok()?;
    if !(MIN_CALENDAR_YEAR..=MAX_CALENDAR_YEAR).contains(&year) {
        return None;
    }
    NaiveDate::from_ymd_opt(year, month, day)
}

pub(super) fn parse_valid_ymd(raw: &str) -> Option<String> {
    parse_valid_ymd_date(raw).map(|d| d.format("%Y-%m-%d").to_string())
}

pub(super) fn fmt_ymd_slash(ymd: &str) -> String {
    ymd.replace('-', "/")
}

pub(super) fn shift_calendar_month(year: i32, month: u32, delta: i32) -> (i32, u32) {
    let min_total = MIN_CALENDAR_YEAR * 12;
    let max_total = MAX_CALENDAR_YEAR * 12 + 11;
    let clamped_year = year.clamp(MIN_CALENDAR_YEAR, MAX_CALENDAR_YEAR);
    let clamped_month = month.clamp(1, 12) as i32;
    let total = (clamped_year * 12 + (clamped_month - 1))
        .saturating_add(delta)
        .clamp(min_total, max_total);
    (total.div_euclid(12), (total.rem_euclid(12) + 1) as u32)
}

pub(super) fn build_calendar_cells(year: i32, month: u32) -> Vec<Option<(String, u32, bool)>> {
    if !(MIN_CALENDAR_YEAR..=MAX_CALENDAR_YEAR).contains(&year) {
        return Vec::new();
    }
    let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) else {
        return Vec::new();
    };
    let lead = u64::from(first.weekday().num_days_from_monday());
    let mut out = Vec::with_capacity(42);
    for idx in 0..42u64 {
        let day_opt = if idx < lead {
            first.checked_sub_days(Days::new(lead - idx))
        } else {
            first.checked_add_days(Days::new(idx - lead))
        };
        let cell = day_opt.and_then(|day| {
            let y = day.year();
            if !(MIN_CALENDAR_YEAR..=MAX_CALENDAR_YEAR).contains(&y) {
                return None;
            }
            let muted = y != year || day.month() != month;
            Some((day.format("%Y-%m-%d").to_string(), day.day(), muted))
        });
        out.push(cell);
    }
    out
}

pub(super) fn fmt_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 100_000 {
        format!("{}k", (n as f64 / 1_000.0).round() as u64)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub(super) fn fmt_delta_tokens(d: Option<i64>) -> String {
    match d {
        Some(v) if v > 0 => format!("+{}", fmt_tokens(v as u64)),
        Some(v) if v < 0 => format!("-{}", fmt_tokens(v.unsigned_abs())),
        _ => String::new(),
    }
}

pub(super) fn fmt_percent(rate: Option<f64>) -> String {
    match rate {
        Some(r) if r.is_finite() => format!("{:.1}%", (r * 100.0).clamp(0.0, 100.0)),
        _ => "—".to_owned(),
    }
}

pub(super) fn fmt_duration_ms(ms: u64) -> String {
    if ms == 0 {
        "0ms".to_owned()
    } else if ms < 1_000 {
        format!("{ms}ms")
    } else {
        let deci = ((ms as f64 / 100.0).round()) / 10.0;
        if deci < 60.0 {
            format!("{deci:.1}s")
        } else {
            let whole = (ms as f64 / 1_000.0).round() as u64;
            let mins = whole / 60;
            let rem = whole % 60;
            if mins < 60 {
                format!("{mins}m {rem}s")
            } else {
                format!("{}h {}m", mins / 60, mins % 60)
            }
        }
    }
}

pub(super) fn fmt_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub(super) fn fmt_thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, ch) in s.chars().enumerate() {
        if idx > 0 && (s.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub(super) fn fmt_relative_time(iso: Option<&str>) -> String {
    let Some(raw) = iso else {
        return "—".to_owned();
    };
    let Ok(parsed) = DateTime::parse_from_rfc3339(raw) else {
        return "—".to_owned();
    };
    let diff = Utc::now().signed_duration_since(parsed.with_timezone(&Utc));
    let secs = diff.num_seconds().max(0);
    if secs < 60 {
        "刚刚".to_owned()
    } else if secs < 3600 {
        format!("{} 分钟前", secs / 60)
    } else if secs < 86_400 {
        format!("{} 小时前", secs / 3600)
    } else if secs < 30 * 86_400 {
        format!("{} 天前", secs / 86_400)
    } else {
        parsed.with_timezone(&Local).format("%m/%d").to_string()
    }
}

pub(super) fn fmt_cost_parts(cost: &InsightsCurrencyCostDto) -> (String, Option<String>) {
    match (cost.cny > 0.0, cost.usd > 0.0) {
        (true, true) => (
            format!("¥{:.2}", cost.cny),
            Some(format!("${:.2}", cost.usd)),
        ),
        (false, true) => (format!("${:.2}", cost.usd), None),
        _ => (format!("¥{:.2}", cost.cny), None),
    }
}

pub(super) fn fmt_cost_inline(cost: &InsightsCurrencyCostDto) -> String {
    let (p, s) = fmt_cost_parts(cost);
    match s {
        Some(sec) => format!("{p} · {sec}"),
        None => p,
    }
}

pub(super) fn fmt_md(ymd: &str) -> String {
    let parts: Vec<&str> = ymd.split('-').collect();
    if parts.len() == 3 {
        format!("{}/{}", parts[1], parts[2])
    } else {
        ymd.to_owned()
    }
}

pub(super) fn fmt_span(from: &str, to: &str) -> String {
    if from.get(0..4) == to.get(0..4) {
        format!("{} – {}", fmt_ymd_slash(from), fmt_md(to))
    } else {
        format!("{} – {}", fmt_ymd_slash(from), fmt_ymd_slash(to))
    }
}

pub(super) fn fmt_time_segment_label<'a>(key: &str, fallback: &'a str) -> &'a str {
    match key {
        "wait" => "模型等待",
        "think" => "模型思考",
        "reply" => "模型回复",
        "args" => "工具参数",
        "exec" => "工具执行",
        "other" => "其他开销",
        _ => fallback,
    }
}
