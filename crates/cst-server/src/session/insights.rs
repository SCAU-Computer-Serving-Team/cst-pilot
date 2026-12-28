use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use chrono::{DateTime, Datelike, Days, FixedOffset, Local, NaiveDate, TimeZone, Utc};
use cst_kit::telemetry::billing::{
    BillingLedgerEntry, read_billing_ledger, read_billing_ledger_cancellable,
};
use cst_kit::telemetry::config::load_currency_map;
use pi_agent::{AgentMessage, get_agent_current_system_message};
use pi_ai::{
    AssistantMessage, ContentBlock, Context as AiContext, Model, ModelThinkingLevel,
    SimpleStreamOptions, StopReason, StreamOptions, ThinkingBudgets, ThinkingLevel, ToolCall,
    ToolResultMessage, UserContent, UserContentBlock, adjust_max_tokens_for_thinking,
    api::{build_base_options, clamp_max_tokens_to_context, clamp_thinking_level},
    calculate_cost, normalize_context,
};
use pi_runtime::ModelRuntime;
use pi_session::{
    CompactionSettings, ContextBreakdown, CustomMessage, CustomMessageContent, FileEntry,
    SessionEntry, SessionHeader, SessionManager, SessionTreeNode, build_session_projection,
    calculate_context_tokens, compute_context_breakdown_with_options, convert_to_llm,
    estimate_tokens, find_latest_response, is_virtual_model,
    live_context_usage_for_branch_with_options, parse_iso_timestamp_ms, parse_skill_block,
    parse_system_message_segments, resolve_skill_name_for_read,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::{SessionPool, SessionPoolError, default_model_reference, explicit_model};

const IMAGE_ENV_CONTEXT_CUSTOM_TYPE: &str = "cst-image-env-context";
const RUNBOOK_EXEC_CUSTOM_TYPE: &str = "cst-runbook-exec";
const IMAGE_ENV_CONTEXT_FENCE_PREFIX: &str = "[附图环境信息]\n";

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsOverviewQuery {
    pub from: Option<String>,
    pub to: Option<String>,
    pub date: Option<String>,
    pub tz_offset_minutes: Option<i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrencyCostDto {
    pub cny: f64,
    pub usd: f64,
    pub priced_models: usize,
    pub total_models: usize,
}

impl CurrencyCostDto {
    fn round_amounts(&mut self) {
        self.cny = (self.cny * 10_000.0).round() / 10_000.0;
        self.usd = (self.usd * 10_000.0).round() / 10_000.0;
    }
}

/// 供输入框上下文浮层（`CwuSQ`）与内置 TUI `/context` 复用的会话累计摘要。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTotalsSummary {
    pub total_tokens: u64,
    pub cache_hit_rate: Option<f64>,
    pub avg_output_tok_per_sec: Option<f64>,
    pub api_cost: CurrencyCostDto,
    pub cstoa_used: bool,
    pub cstoa_points: u64,
    pub compaction_count: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsDateRangeDto {
    pub from: Option<String>,
    pub to: Option<String>,
    pub session_count: usize,
    pub total_session_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverviewKpiDto {
    pub total_tokens: u64,
    pub api_cost: CurrencyCostDto,
    pub cache_hit_rate: Option<f64>,
    pub tool_calls: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyTrendBucketDto {
    pub date: String,
    pub tokens: u64,
    pub cache_hit_rate: Option<f64>,
    pub cstoa_points: u64,
    pub sessions: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CstoaModelShareDto {
    pub model: String,
    pub points: u64,
    pub share: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CstoaOverviewDto {
    pub used_in_range: bool,
    pub balance: Option<u64>,
    pub total_points: u64,
    pub models: Vec<CstoaModelShareDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeatmapDayDto {
    pub date: String,
    pub sessions: usize,
    pub tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInsightRowDto {
    pub provider: String,
    pub model: String,
    pub requests: u64,
    pub total_tokens: u64,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: Option<u64>,
    #[serde(default)]
    pub unsplit_output_tokens: u64,
    pub cache_hit_rate: Option<f64>,
    pub api_cost: CurrencyCostDto,
    pub avg_ttft_ms: Option<u64>,
    #[serde(default)]
    pub avg_thinking_ms: Option<u64>,
    pub avg_output_tok_per_sec: Option<f64>,
    pub total_duration_ms: u64,
    pub truncated_count: u64,
    pub error_count: u64,
    pub aborted_count: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QualitySignalsDto {
    pub tool_failures: u64,
    pub output_truncated: u64,
    pub model_errors: u64,
    pub tool_degraded: u64,
    pub user_aborted: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInsightRowDto {
    pub id: String,
    pub title: String,
    pub provider: String,
    pub model: String,
    pub thinking_level: String,
    pub current_context_tokens: u64,
    pub context_window: u64,
    pub context_percent: f64,
    pub total_tokens: u64,
    pub api_cost: CurrencyCostDto,
    pub cstoa_points: u64,
    pub updated_at: String,
    pub updated_at_ms: u64,
    pub search_preview: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenCategoryDto {
    pub key: String,
    pub label: String,
    pub tokens: u64,
    pub share: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeSegmentDto {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub count: u64,
    pub duration_ms: u64,
    pub share: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeBreakdownDto {
    pub total_ms: u64,
    pub avg_output_tok_per_sec: Option<f64>,
    pub segments: Vec<TimeSegmentDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolInsightRowDto {
    pub name: String,
    pub calls: u64,
    pub total_ms: u64,
    pub result_bytes: u64,
    pub failures: u64,
    pub degraded: u64,
    pub truncated: u64,
    pub last_used_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NestedCallInsightDto {
    pub name: String,
    pub calls: u64,
    pub total_ms: u64,
    pub failures: u64,
    pub last_used_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunbookInsightDto {
    pub command: String,
    pub calls: u64,
    pub total_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillInsightRowDto {
    pub name: String,
    pub loads: u64,
    pub estimated_tokens_per_load: u64,
    pub last_loaded_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionStatsDto {
    pub auto_compactions: u64,
    pub context_edits: u64,
    pub branch_summaries: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextInsightsOverviewDto {
    pub range: InsightsDateRangeDto,
    pub kpi: OverviewKpiDto,
    pub daily_trend: Vec<DailyTrendBucketDto>,
    pub cstoa: CstoaOverviewDto,
    pub activity_heatmap: Vec<HeatmapDayDto>,
    pub models: Vec<ModelInsightRowDto>,
    pub quality_signals: QualitySignalsDto,
    pub sessions: Vec<SessionInsightRowDto>,
    pub token_composition: Vec<TokenCategoryDto>,
    pub time_breakdown: TimeBreakdownDto,
    pub tools: Vec<ToolInsightRowDto>,
    pub nested_calls: Vec<NestedCallInsightDto>,
    pub runbooks: Vec<RunbookInsightDto>,
    pub skills: Vec<SkillInsightRowDto>,
    pub compaction_stats: CompactionStatsDto,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionBranchOptionDto {
    pub leaf_id: String,
    pub leaf_index: usize,
    pub label: String,
    pub updated_at: String,
    pub is_active: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionCapacityDto {
    pub current_tokens: u64,
    pub context_window: u64,
    pub percent: f64,
    pub reserve_compact_tokens: u64,
    pub reserve_output_tokens: u64,
    pub breakdown: ContextBreakdown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDetailKpiDto {
    pub total_tokens: u64,
    pub cache_hit_rate: Option<f64>,
    pub active_duration_ms: u64,
    pub tool_calls: u64,
    pub api_cost: CurrencyCostDto,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionCstoaDto {
    pub used: bool,
    pub total_points: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvolutionStepDto {
    pub step_index: usize,
    pub entry_id: String,
    pub kind: String,
    pub turn_number: usize,
    pub tokens_after: u64,
    pub delta_tokens: i64,
    pub is_compaction: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compaction_before: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compaction_after: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compaction_duration_ms: Option<u64>,
    pub timestamp: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextGroupItemDto {
    pub label: String,
    pub detail: String,
    pub tokens: u64,
    pub estimated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextGroupDetailDto {
    pub key: String,
    pub label: String,
    pub tokens: u64,
    pub share: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delta_tokens: Option<i64>,
    pub items: Vec<ContextGroupItemDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DnaItemDto {
    pub index: usize,
    pub category: String,
    pub category_label: String,
    pub label: String,
    pub tokens: u64,
    pub estimated: bool,
    pub preview: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepSubCallDto {
    pub name: String,
    pub scope: Option<String>,
    pub status: String,
    pub status_label: String,
    pub status_detail: Option<String>,
    pub duration_ms: Option<u64>,
    pub result_bytes: u64,
    pub nested_calls: Vec<StepNestedCallDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepNestedCallDto {
    pub name: String,
    pub status: String,
    pub status_label: String,
    pub duration_ms: Option<u64>,
    pub degraded: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStepRecordDto {
    pub step_number: usize,
    pub entry_id: String,
    pub kind: String,
    pub category: String,
    pub title: String,
    pub status: String,
    pub status_label: String,
    pub status_detail: Option<String>,
    pub timestamp: String,
    pub duration_ms: Option<u64>,
    pub ttft_ms: Option<u64>,
    pub thinking_ms: Option<u64>,
    pub reply_ms: Option<u64>,
    pub tool_args_ms: Option<u64>,
    pub context_tokens: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    #[serde(default)]
    pub cache_write_tokens: Option<u64>,
    #[serde(default)]
    pub total_input_tokens: Option<u64>,
    #[serde(default)]
    pub cache_hit_rate: Option<f64>,
    pub sub_calls: Vec<StepSubCallDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextInsightsSessionDto {
    pub session_id: String,
    pub title: String,
    pub leaf_id: Option<String>,
    pub branches: Vec<SessionBranchOptionDto>,
    pub provider: String,
    pub model: String,
    pub thinking_level: String,
    pub capacity: SessionCapacityDto,
    pub kpi: SessionDetailKpiDto,
    pub cstoa: SessionCstoaDto,
    pub evolution: Vec<EvolutionStepDto>,
    pub breakdown_groups: Vec<ContextGroupDetailDto>,
    pub dna: Vec<DnaItemDto>,
    pub time_breakdown: TimeBreakdownDto,
    pub steps: Vec<SessionStepRecordDto>,
    pub tools: Vec<ToolInsightRowDto>,
}

pub struct LoadedSessionTranscript {
    pub id: String,
    pub title: String,
    pub updated_at: String,
    pub updated_at_ms: u64,
    pub manager: SessionManager,
}

struct PricingCatalog {
    currency_map: Option<BTreeMap<String, String>>,
    models_by_key: HashMap<(String, String), Model>,
    /// 仅按 `(model_id, currency)` 索引非零单价模型，杜绝同名模型跨币种误计费（R3-P0-03）。
    models_by_id_currency: HashMap<(String, &'static str), Model>,
}

fn resolve_provider_currency_static(
    provider: &str,
    currency_map: Option<&BTreeMap<String, String>>,
) -> &'static str {
    match cst_collect::resolve_provider_currency(provider, currency_map) {
        "CNY" => "CNY",
        "USD" => "USD",
        _ => match provider {
            "cstoa"
            | "ant-ling"
            | "deepseek"
            | "kimi-coding"
            | "minimax-cn"
            | "moonshotai-cn"
            | "qwen-token-plan-cn"
            | "xiaomi-token-plan-cn"
            | "zai-coding-cn" => "CNY",
            _ => "USD",
        },
    }
}

impl PricingCatalog {
    fn from_runtime(kit_root: &Path, runtime: &ModelRuntime) -> Self {
        let currency_map = load_currency_map(kit_root);
        let mut models_by_key = HashMap::new();
        let mut models_by_id_currency: HashMap<(String, &'static str), Model> = HashMap::new();
        for model in runtime.get_all_models() {
            let cur = resolve_provider_currency_static(&model.provider, currency_map.as_ref());
            let key = (model.provider.clone(), model.id.clone());
            models_by_key.insert(key, model.clone());
            if has_nonzero_cost(&model.cost) {
                models_by_id_currency
                    .entry((model.id.clone(), cur))
                    .or_insert(model);
            }
        }
        Self {
            currency_map,
            models_by_key,
            models_by_id_currency,
        }
    }

    fn currency_for(&self, provider: &str) -> &'static str {
        resolve_provider_currency_static(provider, self.currency_map.as_ref())
    }

    fn resolve_priced_model(
        &self,
        provider: &str,
        model_id: &str,
        currency: &'static str,
    ) -> Option<&Model> {
        if let Some(exact) = self
            .models_by_key
            .get(&(provider.to_owned(), model_id.to_owned()))
            && has_nonzero_cost(&exact.cost)
        {
            return Some(exact);
        }
        self.models_by_id_currency
            .get(&(model_id.to_owned(), currency))
    }

    /// 计算单条回复的官方等效费用与币种；返回 `(currency, Option<cost>)`，`None` 表示缺少同币种价格表或缺少计价分项。
    fn cost_for_assistant(&self, msg: &AssistantMessage) -> (&'static str, Option<f64>) {
        let currency = self.currency_for(&msg.provider);
        if msg.usage.cost.total.is_finite() && msg.usage.cost.total > 0.0 {
            return (currency, Some(msg.usage.cost.total));
        }
        let total_tokens = effective_total_tokens(msg);
        let has_token_breakdown = msg.usage.input > 0
            || msg.usage.output > 0
            || msg.usage.cache_read > 0
            || msg.usage.cache_write > 0;
        // 仅有 totalTokens 而无分项且无明确总费用时缺乏计价依据，不得误算成已计价 0 元（R3-P1-11）。
        if total_tokens > 0 && !has_token_breakdown {
            return (currency, None);
        }
        if let Some(model) = self.resolve_priced_model(&msg.provider, &msg.model, currency) {
            if total_tokens == 0 {
                return (currency, Some(0.0));
            }
            let mut usage = msg.usage.clone();
            calculate_cost(&model.cost, &mut usage);
            if usage.cost.total.is_finite() && usage.cost.total >= 0.0 {
                return (currency, Some(usage.cost.total));
            }
        }
        (currency, None)
    }
}

fn has_nonzero_cost(cost: &pi_ai::ModelCost) -> bool {
    cost.input > 0.0 || cost.output > 0.0 || cost.cache_read > 0.0 || cost.cache_write > 0.0
}

fn effective_total_tokens(msg: &AssistantMessage) -> u64 {
    if msg.usage.total_tokens > 0 {
        msg.usage.total_tokens
    } else {
        msg.usage
            .input
            .saturating_add(msg.usage.output)
            .saturating_add(msg.usage.cache_read)
            .saturating_add(msg.usage.cache_write)
    }
}

#[derive(Debug, Clone, Copy)]
enum InsightsTz {
    /// 遵循本机操作系统在各事件时间戳上的历史夏令时规则（M1-P1-06）。
    SystemLocal,
    /// 调用方显式指定固定分钟偏移时的兼容路径。
    Fixed(FixedOffset),
}

fn resolve_tz(tz_offset_minutes: Option<i32>) -> InsightsTz {
    if let Some(mins) = tz_offset_minutes {
        let clamped = mins.clamp(-14 * 60, 14 * 60);
        if let Some(offset) = FixedOffset::east_opt(clamped * 60) {
            return InsightsTz::Fixed(offset);
        }
    }
    InsightsTz::SystemLocal
}

fn today_for_tz(tz: InsightsTz) -> NaiveDate {
    match tz {
        InsightsTz::SystemLocal => Local::now().date_naive(),
        InsightsTz::Fixed(offset) => Utc::now().with_timezone(&offset).date_naive(),
    }
}

fn ms_to_local_date(ms: u64, tz: InsightsTz) -> Option<NaiveDate> {
    let millis = i64::try_from(ms).ok()?;
    match tz {
        InsightsTz::SystemLocal => Local
            .timestamp_millis_opt(millis)
            .single()
            .or_else(|| Local.timestamp_millis_opt(millis).earliest())
            .map(|dt| dt.date_naive()),
        InsightsTz::Fixed(offset) => offset
            .timestamp_millis_opt(millis)
            .single()
            .map(|dt| dt.date_naive()),
    }
}

fn checked_signed_delta(after: u64, before: u64) -> i64 {
    ((after as i128) - (before as i128)).clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

fn entry_timestamp_ms(entry: &SessionEntry) -> Option<u64> {
    // 2000-01-01T00:00:00Z in epoch ms; smaller synthetic/relative message timestamps fall back to ISO entry timestamp.
    const MIN_REAL_EPOCH_MS: u64 = 946_684_800_000;
    if let SessionEntry::Message(m) = entry {
        let ts = m.message.timestamp();
        if ts >= MIN_REAL_EPOCH_MS {
            return Some(ts);
        }
    }
    parse_iso_timestamp_ms(entry.timestamp()).or_else(|| {
        if let SessionEntry::Message(m) = entry {
            let ts = m.message.timestamp();
            (ts > 0).then_some(ts)
        } else {
            None
        }
    })
}

fn parse_date_opt(raw: Option<&str>) -> Option<NaiveDate> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
}

fn date_in_range(date: NaiveDate, from: Option<NaiveDate>, to: Option<NaiveDate>) -> bool {
    if let Some(f) = from
        && date < f
    {
        return false;
    }
    if let Some(t) = to
        && date > t
    {
        return false;
    }
    true
}

fn format_ms_iso(ms: u64, tz: InsightsTz) -> String {
    let Ok(v) = i64::try_from(ms) else {
        return String::new();
    };
    match tz {
        InsightsTz::SystemLocal => Local
            .timestamp_millis_opt(v)
            .single()
            .or_else(|| Local.timestamp_millis_opt(v).earliest())
            .map(|dt| dt.to_rfc3339())
            .unwrap_or_default(),
        InsightsTz::Fixed(offset) => offset
            .timestamp_millis_opt(v)
            .single()
            .map(|dt: DateTime<FixedOffset>| dt.to_rfc3339())
            .unwrap_or_default(),
    }
}

fn stop_reason_label(reason: StopReason) -> (&'static str, &'static str) {
    match reason {
        StopReason::Pending => ("pending", "进行中"),
        StopReason::Stop => ("stop", "成功"),
        StopReason::ToolUse => ("toolUse", "工具调用"),
        StopReason::Length => ("length", "截断"),
        StopReason::Error => ("error", "失败"),
        StopReason::Aborted => ("aborted", "中止"),
        StopReason::Deferred => ("deferred", "挂起"),
    }
}

fn pwsh_error_label(kind: &str) -> &'static str {
    match kind {
        "blocked" => "拦截",
        "unavailable" => "不可用",
        "timeout" => "超时",
        "cancelled" => "中止",
        "runtime" => "失败",
        "worker_crash" => "进程崩溃",
        _ => "失败",
    }
}

fn nested_status_label(status: &str) -> &'static str {
    match status {
        "running" => "进行中",
        "ok" => "成功",
        "error" => "失败",
        "cancelled" => "中止",
        "unfinished" => "未完成",
        _ => "未知",
    }
}

fn value_indicates_degraded(val: &Value) -> bool {
    val.get("degraded").and_then(Value::as_bool) == Some(true)
        || val.get("isDegraded").and_then(Value::as_bool) == Some(true)
        || val.get("status").and_then(Value::as_str) == Some("degraded")
        || val
            .get("degradedFrom")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
}

fn object_or_child_indicates_degraded(val: &Value) -> bool {
    if value_indicates_degraded(val) {
        return true;
    }
    if let Some(map) = val.as_object() {
        for child in map.values() {
            if child.is_object() && value_indicates_degraded(child) {
                return true;
            }
        }
    }
    false
}

fn detect_nested_call_degraded(obj: &Value) -> bool {
    if object_or_child_indicates_degraded(obj) {
        return true;
    }
    // codemode bridge 在 status == "ok" 时会把子工具返回的降级 JSON 保存在 detail 字符串中（含 query.degraded / usage.degradedFrom 等，R3-P1-07）。
    if let Some(detail_str) = obj.get("detail").and_then(Value::as_str)
        && let Ok(parsed) = serde_json::from_str::<Value>(detail_str)
    {
        return object_or_child_indicates_degraded(&parsed);
    }
    false
}

/// 统一解析并合并嵌套子调用（`tr.nested_calls` 与 `tr.details.calls` 按 ID 精确合并，无 ID 才按位置匹配，R3-P1-07）。
fn extract_nested_calls_for_tool_result(tr: &ToolResultMessage) -> Vec<StepNestedCallDto> {
    let details_calls = tr
        .details
        .as_ref()
        .and_then(|d| d.get("calls"))
        .and_then(Value::as_array);
    let mut details_by_id: HashMap<&str, (usize, &Value)> = HashMap::new();
    let mut consumed_details: Vec<bool> = details_calls
        .map(|arr| vec![false; arr.len()])
        .unwrap_or_default();
    if let Some(arr) = details_calls {
        for (idx, c) in arr.iter().enumerate() {
            if let Some(id) = c
                .get("id")
                .or_else(|| c.get("callId"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                details_by_id.entry(id).or_insert((idx, c));
            }
        }
    }

    let mut out = Vec::new();
    let mut emitted_ids: BTreeSet<String> = BTreeSet::new();

    if let Some(nested) = &tr.nested_calls {
        for (idx, nc) in nested.calls.iter().enumerate() {
            let matched_detail = if !nc.id.is_empty() {
                emitted_ids.insert(nc.id.clone());
                details_by_id.get(nc.id.as_str()).map(|&(d_idx, v)| {
                    if let Some(flag) = consumed_details.get_mut(d_idx) {
                        *flag = true;
                    }
                    v
                })
            } else if let Some(arr) = details_calls
                && let Some(v) = arr.get(idx)
                && !consumed_details.get(idx).copied().unwrap_or(true)
                && v.get("id")
                    .or_else(|| v.get("callId"))
                    .and_then(Value::as_str)
                    .is_none_or(str::is_empty)
            {
                consumed_details[idx] = true;
                Some(v)
            } else {
                None
            };

            let own_degraded =
                matched_detail.is_some_and(detect_nested_call_degraded) || nc.status == "degraded";
            let duration_ms = nc.duration_ms.or_else(|| {
                matched_detail.and_then(|d| d.get("durationMs").and_then(Value::as_u64))
            });
            out.push(StepNestedCallDto {
                name: nc.name.clone(),
                status: nc.status.clone(),
                status_label: nested_status_label(&nc.status).to_owned(),
                duration_ms,
                degraded: own_degraded,
            });
        }
    }

    // 追加 details.calls 中未被 nested_calls 覆盖的剩余子调用（含混合部分重叠或 nested_calls 为空场景）。
    if let Some(arr) = details_calls {
        for (idx, c) in arr.iter().enumerate() {
            if consumed_details.get(idx).copied().unwrap_or(false) {
                continue;
            }
            if let Some(id) = c
                .get("id")
                .or_else(|| c.get("callId"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                && !emitted_ids.insert(id.to_owned())
            {
                continue;
            }
            let Some(name) = c.get("name").and_then(Value::as_str) else {
                continue;
            };
            let status = c
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned();
            let degraded = detect_nested_call_degraded(c);
            out.push(StepNestedCallDto {
                name: name.to_owned(),
                status_label: nested_status_label(&status).to_owned(),
                status,
                duration_ms: c.get("durationMs").and_then(Value::as_u64),
                degraded,
            });
        }
    }

    out
}

/// 截断错误详情前统一对凭据、Authorization/Proxy-Authorization 整行认证头与赋值格式、Bearer Token、API Key 与 BitLocker 密钥做脱敏（R3-P1-08）。
fn sanitize_error_detail(raw: &str) -> String {
    static SECRET_RE: OnceLock<Regex> = OnceLock::new();
    let re = SECRET_RE.get_or_init(|| {
        Regex::new(r"(?i)(\b(?:proxy-)?authorization\s*:\s*[^\r\n]+|\b(?:proxy-)?authorization\s*=\s*[^\s,;]+|\bBearer\s+[A-Za-z0-9._~+/=-]{6,}|(?:api[_-]?key|access[_-]?token|secret|password|token)\s*[:=]\s*[^\s,;]+|\bsk-[A-Za-z0-9_-]{10,}\b)")
            .expect("valid secret regex")
    });
    let step1 = cst_kit::bitlocker::credentials::redact(raw);
    let step2 = cst_kit::ps_common::redact_output(&step1, false);
    let step3 = re.replace_all(&step2, "[REDACTED]");
    truncate_preview(&step3, 60)
}

fn runbook_status_label(status: &str) -> &'static str {
    match status {
        "running" => "进行中",
        "succeeded" => "成功",
        "failed" => "失败",
        "timed_out" => "超时",
        "cancelled" => "中止",
        "blocked" => "拦截",
        _ => "失败",
    }
}

fn effective_tool_duration_ms(tr: &ToolResultMessage) -> Option<u64> {
    tr.duration_ms.or_else(|| {
        tr.details
            .as_ref()
            .and_then(|d| d.get("elapsedMs"))
            .and_then(Value::as_u64)
    })
}

fn tool_result_plain_text(tr: &ToolResultMessage) -> String {
    tr.content
        .iter()
        .filter_map(|b| match b {
            UserContentBlock::Text(t) => Some(t.text.as_str()),
            UserContentBlock::Image(_) => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

fn read_skill_file_tokens(kit_root: &Path, skill_name: &str) -> Option<u64> {
    if skill_name.is_empty()
        || skill_name.contains('/')
        || skill_name.contains('\\')
        || skill_name.contains("..")
    {
        return None;
    }
    let path = kit_root
        .join("app")
        .join("skills")
        .join(skill_name)
        .join("SKILL.md");
    let meta = fs::metadata(path).ok()?;
    Some(meta.len().div_ceil(4))
}

/// 流式折叠空白并截断预览，到达 `max_chars + 1` 即停，避免对超大工具输出做整段分词拷贝（M3-P2-04）。
fn truncate_preview(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if count > 0 {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            if count >= max_chars {
                out.push('…');
                return out;
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count >= max_chars {
            out.push('…');
            return out;
        }
        out.push(ch);
        count += 1;
    }
    out
}

/// 直接在 `ToolResultMessage` 的多个文本块上流式截断预览，避免先拼接整段 MB 级输出（M3-P2-04）。
fn truncate_tool_result_preview(tr: &ToolResultMessage, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut pending_space = false;
    for block in &tr.content {
        let UserContentBlock::Text(t) = block else {
            continue;
        };
        for ch in t.text.chars() {
            if ch.is_whitespace() {
                if count > 0 {
                    pending_space = true;
                }
                continue;
            }
            if pending_space {
                if count >= max_chars {
                    out.push('…');
                    return out;
                }
                out.push(' ');
                count += 1;
                pending_space = false;
            }
            if count >= max_chars {
                out.push('…');
                return out;
            }
            out.push(ch);
            count += 1;
        }
    }
    out
}

fn extract_read_path(tc: &ToolCall) -> Option<&str> {
    tc.arguments
        .get("path")
        .or_else(|| tc.arguments.get("file_path"))
        .or_else(|| tc.arguments.get("filePath"))
        .and_then(Value::as_str)
}

/// 复用真实请求链路的 `convert_to_llm` + `normalize_context` + `build_base_options` 估算输出预留，
/// 仅对非自适应 `anthropic-messages` 推理模型叠加上思考预算再按 UTF-16 `2/7` 窗口安全边际裁剪（R3-P2-02）。
fn compute_reserve_output_tokens(
    model: &Model,
    thinking_level: &str,
    expanded_messages: &[AgentMessage],
    explicit_max_tokens: Option<u64>,
    thinking_budgets: Option<&ThinkingBudgets>,
) -> u64 {
    let llm_messages = convert_to_llm(expanded_messages);
    let transcript_ctx = normalize_context(&AiContext {
        system_prompt: None,
        messages: llm_messages,
        tools: None,
    });
    let parsed = match thinking_level {
        "minimal" => Some(ThinkingLevel::Minimal),
        "low" => Some(ThinkingLevel::Low),
        "medium" => Some(ThinkingLevel::Medium),
        "high" => Some(ThinkingLevel::High),
        "xhigh" => Some(ThinkingLevel::XHigh),
        "max" => Some(ThinkingLevel::Max),
        _ => None,
    };
    let simple_opts = SimpleStreamOptions {
        base: StreamOptions {
            max_tokens: explicit_max_tokens,
            ..StreamOptions::default()
        },
        reasoning: parsed,
        thinking_budgets: thinking_budgets.cloned(),
        tool_choice: None,
    };
    let base = build_base_options(model, &transcript_ctx, Some(&simple_opts));
    let mut max_tokens = base.max_tokens.unwrap_or(model.max_tokens);
    let force_adaptive = model
        .compat
        .as_ref()
        .and_then(|c| c.force_adaptive_thinking)
        .unwrap_or(false);
    if model.api == "anthropic-messages"
        && model.reasoning
        && !force_adaptive
        && let Some(level) = parsed
    {
        let clamped = clamp_thinking_level(model, ModelThinkingLevel::from(level));
        let req_level = match clamped {
            ModelThinkingLevel::Off => None,
            ModelThinkingLevel::Minimal => Some(ThinkingLevel::Minimal),
            ModelThinkingLevel::Low => Some(ThinkingLevel::Low),
            ModelThinkingLevel::Medium => Some(ThinkingLevel::Medium),
            ModelThinkingLevel::High => Some(ThinkingLevel::High),
            ModelThinkingLevel::XHigh => Some(ThinkingLevel::XHigh),
            ModelThinkingLevel::Max => Some(ThinkingLevel::Max),
        };
        if let Some(eff_level) = req_level {
            let (adj_max, _) = adjust_max_tokens_for_thinking(
                base.max_tokens,
                model.max_tokens,
                eff_level,
                thinking_budgets,
            );
            max_tokens = clamp_max_tokens_to_context(model, &transcript_ctx, adj_max);
        }
    }
    max_tokens
}

/// 与 `pi-ai/src/transform_messages.rs:598-622` 一致：判断不会在后续请求中被重发的助手回复（R3-P1-03）。
fn is_unsent_assistant_message(a: &AssistantMessage) -> bool {
    if matches!(a.stop_reason, StopReason::Error | StopReason::Aborted) {
        return true;
    }
    a.steered == Some(true)
        && !a.content.iter().any(|b| match b {
            ContentBlock::Text(t) => !t.text.trim().is_empty(),
            ContentBlock::ToolCall(_) => true,
            ContentBlock::Thinking(_) => false,
        })
}

fn filter_sent_ancestor_messages(messages: &[AgentMessage]) -> Vec<AgentMessage> {
    messages
        .iter()
        .filter(|msg| !matches!(msg, AgentMessage::Assistant(a) if is_unsent_assistant_message(a)))
        .cloned()
        .collect()
}

fn assistant_output_breakdown(a: &AssistantMessage) -> ContextBreakdown {
    let mut bd = ContextBreakdown::default();
    let mut text_chars = 0usize;
    let mut thinking_chars = 0usize;
    let mut tool_call_chars = 0usize;
    for block in &a.content {
        match block {
            ContentBlock::Text(t) => text_chars += t.text.len(),
            ContentBlock::Thinking(th) => thinking_chars += th.thinking.len(),
            ContentBlock::ToolCall(tc) => {
                tool_call_chars +=
                    tc.name.len() + serde_json::to_string(&tc.arguments).map_or(0, |s| s.len());
            }
        }
    }
    if text_chars > 0 {
        bd.messages = (text_chars as u64).div_ceil(4);
    }
    if thinking_chars > 0 {
        bd.thinking = (thinking_chars as u64).div_ceil(4);
    }
    if tool_call_chars > 0 {
        bd.tool_calls = (tool_call_chars as u64).div_ceil(4);
    }
    bd
}

#[derive(Default)]
struct CostTracker {
    cny: f64,
    usd: f64,
    seen_models: BTreeSet<(String, String)>,
    priced_models: BTreeSet<(String, String)>,
    /// 记录存在任一缺价请求的 `(provider, model)`，确保部分缺价时不会误报为全覆盖（M1-P1-01）。
    unpriced_models: BTreeSet<(String, String)>,
}

impl CostTracker {
    fn record(&mut self, pricing: &PricingCatalog, msg: &AssistantMessage) {
        let key = (msg.provider.clone(), msg.model.clone());
        self.seen_models.insert(key.clone());
        let (currency, cost_opt) = pricing.cost_for_assistant(msg);
        if let Some(cost) = cost_opt {
            self.priced_models.insert(key);
            if currency == "USD" {
                self.usd += cost;
            } else {
                self.cny += cost;
            }
        } else {
            self.unpriced_models.insert(key);
        }
    }

    fn finish(self) -> CurrencyCostDto {
        let full_priced = self.priced_models.difference(&self.unpriced_models).count();
        let mut dto = CurrencyCostDto {
            cny: self.cny,
            usd: self.usd,
            priced_models: full_priced,
            total_models: self.seen_models.len(),
        };
        dto.round_amounts();
        dto
    }
}

/// 统一计算输出速率有效生成耗时：有分阶段计时时严格取 `thinking + reply + tool_args`，
/// 仅旧格式无任何分阶段计时字段时回退 `duration_ms`，确保模型行与耗时分布口径一致（M1-P1-02）。
fn effective_output_rate_ms(msg: &AssistantMessage) -> Option<u64> {
    if msg.usage.output == 0 {
        return None;
    }
    let has_phases = msg.ttft_ms.is_some()
        || msg.thinking_ms.is_some()
        || msg.reply_ms.is_some()
        || msg.tool_args_ms.is_some();
    if has_phases {
        let gen_ms = msg
            .thinking_ms
            .unwrap_or(0)
            .saturating_add(msg.reply_ms.unwrap_or(0))
            .saturating_add(msg.tool_args_ms.unwrap_or(0));
        (gen_ms > 0).then_some(gen_ms)
    } else {
        msg.duration_ms.filter(|&d| d > 0)
    }
}

#[derive(Default)]
struct TimeAccumulator {
    wait_ms: u64,
    wait_count: u64,
    think_ms: u64,
    think_count: u64,
    reply_ms: u64,
    reply_count: u64,
    args_ms: u64,
    args_count: u64,
    exec_ms: u64,
    exec_count: u64,
    other_ms: u64,
    other_count: u64,
    output_tokens_for_rate: u64,
    gen_ms_for_rate: u64,
}

impl TimeAccumulator {
    fn record_assistant(&mut self, msg: &AssistantMessage) {
        let total_dur = msg.duration_ms.unwrap_or(0);
        let has_phases = msg.ttft_ms.is_some()
            || msg.thinking_ms.is_some()
            || msg.reply_ms.is_some()
            || msg.tool_args_ms.is_some();

        if has_phases {
            let ttft = msg.ttft_ms.unwrap_or(0);
            let think = msg.thinking_ms.unwrap_or(0);
            let reply = msg.reply_ms.unwrap_or(0);
            let args = msg.tool_args_ms.unwrap_or(0);
            self.wait_ms = self.wait_ms.saturating_add(ttft);
            if msg.ttft_ms.is_some() {
                self.wait_count = self.wait_count.saturating_add(1);
            }
            self.think_ms = self.think_ms.saturating_add(think);
            if think > 0 {
                self.think_count = self.think_count.saturating_add(1);
            }
            self.reply_ms = self.reply_ms.saturating_add(reply);
            if reply > 0 {
                self.reply_count = self.reply_count.saturating_add(1);
            }
            self.args_ms = self.args_ms.saturating_add(args);
            if args > 0 {
                self.args_count = self.args_count.saturating_add(1);
            }
            let sum = ttft
                .saturating_add(think)
                .saturating_add(reply)
                .saturating_add(args);
            if total_dur > sum {
                self.other_ms = self.other_ms.saturating_add(total_dur - sum);
                self.other_count = self.other_count.saturating_add(1);
            }
        } else if total_dur > 0 {
            self.other_ms = self.other_ms.saturating_add(total_dur);
            self.other_count = self.other_count.saturating_add(1);
        }
        if let Some(gen_ms) = effective_output_rate_ms(msg) {
            self.output_tokens_for_rate =
                self.output_tokens_for_rate.saturating_add(msg.usage.output);
            self.gen_ms_for_rate = self.gen_ms_for_rate.saturating_add(gen_ms);
        }
    }

    fn record_tool_exec(&mut self, duration_ms: Option<u64>) {
        if let Some(ms) = duration_ms {
            self.exec_ms = self.exec_ms.saturating_add(ms);
            self.exec_count = self.exec_count.saturating_add(1);
        }
    }

    fn finish(self) -> TimeBreakdownDto {
        let total_ms = self
            .wait_ms
            .saturating_add(self.think_ms)
            .saturating_add(self.reply_ms)
            .saturating_add(self.args_ms)
            .saturating_add(self.exec_ms)
            .saturating_add(self.other_ms);
        let share = |v: u64| {
            if total_ms == 0 {
                0.0
            } else {
                ((v as f64 / total_ms as f64) * 1000.0).round() / 10.0
            }
        };
        let avg_output_tok_per_sec = (self.gen_ms_for_rate > 0 && self.output_tokens_for_rate > 0)
            .then(|| {
                let raw =
                    self.output_tokens_for_rate as f64 / (self.gen_ms_for_rate as f64 / 1000.0);
                (raw * 10.0).round() / 10.0
            });
        TimeBreakdownDto {
            total_ms,
            avg_output_tok_per_sec,
            segments: vec![
                TimeSegmentDto {
                    key: "wait".to_owned(),
                    label: "模型等待 (TTFT)".to_owned(),
                    count: self.wait_count,
                    duration_ms: self.wait_ms,
                    share: share(self.wait_ms),
                },
                TimeSegmentDto {
                    key: "think".to_owned(),
                    label: "模型思考".to_owned(),
                    count: self.think_count,
                    duration_ms: self.think_ms,
                    share: share(self.think_ms),
                },
                TimeSegmentDto {
                    key: "reply".to_owned(),
                    label: "模型回复".to_owned(),
                    count: self.reply_count,
                    duration_ms: self.reply_ms,
                    share: share(self.reply_ms),
                },
                TimeSegmentDto {
                    key: "args".to_owned(),
                    label: "工具参数生成".to_owned(),
                    count: self.args_count,
                    duration_ms: self.args_ms,
                    share: share(self.args_ms),
                },
                TimeSegmentDto {
                    key: "exec".to_owned(),
                    label: "工具执行".to_owned(),
                    count: self.exec_count,
                    duration_ms: self.exec_ms,
                    share: share(self.exec_ms),
                },
                TimeSegmentDto {
                    key: "other".to_owned(),
                    label: "其他开销".to_owned(),
                    count: self.other_count,
                    duration_ms: self.other_ms,
                    share: share(self.other_ms),
                },
            ],
        }
    }
}

#[derive(Default)]
struct ToolBucket {
    calls: u64,
    total_ms: u64,
    result_bytes: u64,
    failures: u64,
    degraded: u64,
    truncated: u64,
    last_used_ms: u64,
}

#[derive(Default)]
struct ToolAccumulator {
    by_tool: BTreeMap<String, ToolBucket>,
}

impl ToolAccumulator {
    #[allow(clippy::too_many_arguments)]
    fn record(
        &mut self,
        name: &str,
        duration_ms: u64,
        result_bytes: u64,
        is_error: bool,
        is_degraded: bool,
        is_truncated: bool,
        timestamp_ms: u64,
    ) {
        let b = self.by_tool.entry(name.to_owned()).or_default();
        b.calls = b.calls.saturating_add(1);
        b.total_ms = b.total_ms.saturating_add(duration_ms);
        b.result_bytes = b.result_bytes.saturating_add(result_bytes);
        if is_error {
            b.failures = b.failures.saturating_add(1);
        }
        if is_degraded {
            b.degraded = b.degraded.saturating_add(1);
        }
        if is_truncated {
            b.truncated = b.truncated.saturating_add(1);
        }
        b.last_used_ms = b.last_used_ms.max(timestamp_ms);
    }

    fn finish(self, tz: InsightsTz) -> Vec<ToolInsightRowDto> {
        let mut rows: Vec<ToolInsightRowDto> = self
            .by_tool
            .into_iter()
            .map(|(name, bucket)| ToolInsightRowDto {
                name,
                calls: bucket.calls,
                total_ms: bucket.total_ms,
                result_bytes: bucket.result_bytes,
                failures: bucket.failures,
                degraded: bucket.degraded,
                truncated: bucket.truncated,
                last_used_at: (bucket.last_used_ms > 0)
                    .then(|| format_ms_iso(bucket.last_used_ms, tz)),
            })
            .collect();
        rows.sort_by(|a, b| {
            b.calls
                .cmp(&a.calls)
                .then_with(|| b.total_ms.cmp(&a.total_ms))
                .then_with(|| a.name.cmp(&b.name))
        });
        rows
    }
}

fn breakdown_to_8_categories(b: &ContextBreakdown) -> Vec<TokenCategoryDto> {
    let inject_summary = b
        .hooks
        .saturating_add(b.compaction_summary)
        .saturating_add(b.branch_summary);
    let raw = [
        ("tool_definitions", "工具定义", b.tool_definitions),
        ("tool_results", "工具结果", b.tool_results),
        ("tool_calls", "工具调用", b.tool_calls),
        ("system", "系统提示词", b.system),
        ("skills", "技能注入", b.skills),
        ("messages", "对话消息", b.messages),
        ("thinking", "模型思考", b.thinking),
        ("inject_and_summary", "注入与摘要", inject_summary),
    ];
    let total: u64 = raw.iter().map(|(_, _, v)| *v).sum();
    raw.into_iter()
        .map(|(key, label, tokens)| TokenCategoryDto {
            key: key.to_owned(),
            label: label.to_owned(),
            tokens,
            share: if total == 0 {
                0.0
            } else {
                ((tokens as f64 / total as f64) * 1000.0).round() / 10.0
            },
        })
        .collect()
}

fn merge_breakdown(target: &mut ContextBreakdown, src: &ContextBreakdown) {
    target.system = target.system.saturating_add(src.system);
    target.tool_definitions = target.tool_definitions.saturating_add(src.tool_definitions);
    target.messages = target.messages.saturating_add(src.messages);
    target.thinking = target.thinking.saturating_add(src.thinking);
    target.tool_calls = target.tool_calls.saturating_add(src.tool_calls);
    target.tool_results = target.tool_results.saturating_add(src.tool_results);
    target.skills = target.skills.saturating_add(src.skills);
    target.hooks = target.hooks.saturating_add(src.hooks);
    target.compaction_summary = target
        .compaction_summary
        .saturating_add(src.compaction_summary);
    target.branch_summary = target.branch_summary.saturating_add(src.branch_summary);
}

/// 计算单会话累计摘要（供 `GET /api/sessions/:id/usage`、浮层 `CwuSQ` 与内置 TUI `/context` 使用）。
pub fn compute_session_totals_summary(
    kit_root: &Path,
    data_dir: &Path,
    runtime: &ModelRuntime,
    session_id: &str,
    branch: &[SessionEntry],
) -> SessionTotalsSummary {
    let pricing = PricingCatalog::from_runtime(kit_root, runtime);
    let ledger = read_billing_ledger(data_dir);
    let mut total_tokens = 0u64;
    let mut cache_read_sum = 0u64;
    let mut total_input_sum = 0u64;
    let mut time_acc = TimeAccumulator::default();
    let mut cost_tracker = CostTracker::default();
    let mut cstoa_used = false;
    let mut compaction_count = 0u64;

    for entry in branch {
        match entry {
            SessionEntry::Compaction(_) => {
                compaction_count = compaction_count.saturating_add(1);
            }
            SessionEntry::Message(m) => {
                if let AgentMessage::Assistant(a) = &m.message {
                    if a.provider == "cstoa" {
                        cstoa_used = true;
                    }
                    if matches!(a.stop_reason, StopReason::Aborted | StopReason::Error) {
                        continue;
                    }
                    total_tokens = total_tokens.saturating_add(effective_total_tokens(a));
                    let total_in = a
                        .usage
                        .input
                        .saturating_add(a.usage.cache_read)
                        .saturating_add(a.usage.cache_write);
                    cache_read_sum = cache_read_sum.saturating_add(a.usage.cache_read);
                    total_input_sum = total_input_sum.saturating_add(total_in);
                    time_acc.record_assistant(a);
                    cost_tracker.record(&pricing, a);
                }
            }
            _ => {}
        }
    }

    let mut cstoa_points = 0u64;
    for entry in &ledger {
        if entry.session_id == session_id {
            cstoa_used = true;
            if let Some(pts) = entry.quota_points {
                cstoa_points = cstoa_points.saturating_add(pts);
            }
        }
    }

    let time_dto = time_acc.finish();
    SessionTotalsSummary {
        total_tokens,
        cache_hit_rate: (total_input_sum > 0)
            .then(|| cache_read_sum as f64 / total_input_sum as f64),
        avg_output_tok_per_sec: time_dto.avg_output_tok_per_sec,
        api_cost: cost_tracker.finish(),
        cstoa_used,
        cstoa_points,
        compaction_count,
    }
}

#[derive(Default)]
struct ModelRowAcc {
    provider: String,
    model: String,
    requests: u64,
    total_tokens: u64,
    input_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    output_tokens: u64,
    reasoning_sum: u64,
    has_reasoning: bool,
    unsplit_output_sum: u64,
    cost: CostTracker,
    ttft_sum: u64,
    ttft_count: u64,
    thinking_sum: u64,
    thinking_count: u64,
    rate_output_sum: u64,
    rate_gen_ms_sum: u64,
    total_duration_ms: u64,
    truncated_count: u64,
    error_count: u64,
    aborted_count: u64,
}

#[derive(Default)]
struct DailyAcc {
    tokens: u64,
    cache_read: u64,
    total_input: u64,
    cstoa_points: u64,
    sessions: BTreeSet<String>,
}

#[derive(Default)]
struct HeatmapAcc {
    sessions: BTreeSet<String>,
    tokens: u64,
}

#[derive(Default)]
struct NestedAcc {
    calls: u64,
    total_ms: u64,
    failures: u64,
    last_used_ms: u64,
}

#[derive(Default)]
struct RunbookAcc {
    display: String,
    calls: u64,
    total_ms: u64,
}

/// 按 PowerShell 词法规则提取 Runbook 首个有效命令词（M1-P1-03）：
/// - 跳过空行与 `#` 注释行，忽略引号外行内注释；
/// - 完整保留单/双引号路径（如 `& "C:\Program Files\A.exe" -x` → `C:\Program Files\A.exe`）；
/// - 跳过调用符 `&` / `.` 以及前置变量赋值语句（如 `$env:X=1; Get-Item .` → `Get-Item`）。
fn extract_runbook_first_word(raw: &str) -> Option<String> {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut statements: Vec<Vec<String>> = vec![Vec::new()];
    let mut cur = String::new();
    let mut cur_quoted = false;
    let mut in_comment = false;

    let flush_tok = |cur: &mut String, cur_quoted: &mut bool, stmts: &mut Vec<Vec<String>>| {
        if !cur.is_empty() || *cur_quoted {
            if let Some(last) = stmts.last_mut() {
                last.push(std::mem::take(cur));
            }
            *cur_quoted = false;
        }
    };

    for ch in raw.chars() {
        if in_comment {
            if ch == '\n' {
                in_comment = false;
                flush_tok(&mut cur, &mut cur_quoted, &mut statements);
                if statements.last().is_some_and(|s| !s.is_empty()) {
                    statements.push(Vec::new());
                }
            }
            continue;
        }
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                cur.push(ch);
            }
            continue;
        }
        if in_double {
            if ch == '`' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            } else {
                cur.push(ch);
            }
            continue;
        }
        match ch {
            '#' if cur.is_empty() && !cur_quoted => {
                in_comment = true;
            }
            '\'' => {
                in_single = true;
                cur_quoted = true;
            }
            '"' => {
                in_double = true;
                cur_quoted = true;
            }
            '`' => {
                escaped = true;
            }
            ';' | '|' | '\n' | '\r' => {
                flush_tok(&mut cur, &mut cur_quoted, &mut statements);
                if statements.last().is_some_and(|s| !s.is_empty()) {
                    statements.push(Vec::new());
                }
            }
            c if c.is_whitespace() => {
                flush_tok(&mut cur, &mut cur_quoted, &mut statements);
            }
            other => cur.push(other),
        }
    }
    flush_tok(&mut cur, &mut cur_quoted, &mut statements);

    for stmt in statements {
        let mut idx = 0usize;
        while idx < stmt.len() {
            let tok = stmt[idx].trim();
            if tok.is_empty() || matches!(tok, "&" | ".") {
                idx += 1;
                continue;
            }
            // 跳过 `$var=...` / `$env:KEY=...` 或 `$var = ...` 前置赋值语句，转向下一条语句
            if tok.starts_with('$')
                && (tok.contains('=')
                    || stmt.get(idx + 1).is_some_and(|next| next.starts_with('=')))
            {
                break;
            }
            return Some(tok.to_owned());
        }
    }
    None
}

#[derive(Default)]
struct SkillAcc {
    loads: u64,
    estimated_tokens_per_load: u64,
    last_loaded_ms: u64,
}

/// 纯内存全局聚合核心（与磁盘/网络隔离，便于确定性单元测试）。
struct OverviewAccumulator<'a> {
    kit_root: &'a Path,
    skills_root: std::path::PathBuf,
    runtime: &'a ModelRuntime,
    default_model_ref: (String, String),
    pricing: PricingCatalog,
    tz: InsightsTz,
    today: NaiveDate,
    from_date: Option<NaiveDate>,
    to_date: Option<NaiveDate>,
    heatmap_map: BTreeMap<NaiveDate, HeatmapAcc>,
    total_tokens: u64,
    kpi_cache_read: u64,
    kpi_total_input: u64,
    kpi_tool_calls: u64,
    kpi_cost: CostTracker,
    daily_map: BTreeMap<NaiveDate, DailyAcc>,
    model_map: BTreeMap<(String, String), ModelRowAcc>,
    quality: QualitySignalsDto,
    token_comp_acc: ContextBreakdown,
    time_acc: TimeAccumulator,
    tool_acc: ToolAccumulator,
    nested_map: BTreeMap<String, NestedAcc>,
    runbook_map: BTreeMap<String, RunbookAcc>,
    skill_map: BTreeMap<String, SkillAcc>,
    compaction_stats: CompactionStatsDto,
    session_rows: Vec<SessionInsightRowDto>,
    cstoa_used_in_range: bool,
    session_cstoa_points: HashMap<String, u64>,
    cstoa_model_points: BTreeMap<String, u64>,
    cstoa_total_points: u64,
    total_session_count: usize,
}

impl<'a> OverviewAccumulator<'a> {
    fn new(
        kit_root: &'a Path,
        runtime: &'a ModelRuntime,
        default_model_ref: (String, String),
        ledger: &[BillingLedgerEntry],
        query: &InsightsOverviewQuery,
        today_override: Option<NaiveDate>,
    ) -> Self {
        let pricing = PricingCatalog::from_runtime(kit_root, runtime);
        let tz = resolve_tz(query.tz_offset_minutes);
        let today = today_override.unwrap_or_else(|| today_for_tz(tz));

        let (from_date, to_date) = if let Some(single) = parse_date_opt(query.date.as_deref()) {
            (Some(single), Some(single))
        } else {
            let mut f = parse_date_opt(query.from.as_deref());
            let mut t = parse_date_opt(query.to.as_deref());
            if let (Some(fv), Some(tv)) = (f, t)
                && fv > tv
            {
                std::mem::swap(&mut f, &mut t);
            }
            (f, t)
        };

        // 近半年（26 周）热力图窗口：以包含 today 的那周周日为终点，共 182 天（受检日期运算防极值溢出，R3-P2-01）。
        let days_from_monday = today.weekday().num_days_from_monday() as u64;
        let current_week_sunday = today
            .checked_add_days(Days::new(6u64.saturating_sub(days_from_monday)))
            .unwrap_or(today);
        let heat_start = current_week_sunday
            .checked_sub_days(Days::new(181))
            .unwrap_or(NaiveDate::MIN);
        let mut heatmap_map: BTreeMap<NaiveDate, HeatmapAcc> = BTreeMap::new();
        for i in 0..182u64 {
            if let Some(day) = heat_start.checked_add_days(Days::new(i)) {
                heatmap_map.insert(day, HeatmapAcc::default());
            }
        }

        let mut daily_map: BTreeMap<NaiveDate, DailyAcc> = BTreeMap::new();
        let mut cstoa_used_in_range = false;
        let mut session_cstoa_points: HashMap<String, u64> = HashMap::new();
        let mut cstoa_model_points: BTreeMap<String, u64> = BTreeMap::new();
        let mut cstoa_total_points = 0u64;

        for entry in ledger {
            let entry_date = entry.timestamp.and_then(|ts| ms_to_local_date(ts, tz));
            let in_range = match entry_date {
                Some(d) => date_in_range(d, from_date, to_date),
                None => from_date.is_none() && to_date.is_none(),
            };
            if !in_range {
                continue;
            }
            cstoa_used_in_range = true;
            if let Some(pts) = entry.quota_points {
                cstoa_total_points = cstoa_total_points.saturating_add(pts);
                let mname = entry
                    .model
                    .clone()
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| "unknown".to_owned());
                let mp = cstoa_model_points.entry(mname).or_insert(0);
                *mp = mp.saturating_add(pts);
                if !entry.session_id.is_empty() {
                    let sp = session_cstoa_points
                        .entry(entry.session_id.clone())
                        .or_insert(0);
                    *sp = sp.saturating_add(pts);
                }
                if let Some(d) = entry_date {
                    let day = daily_map.entry(d).or_default();
                    day.cstoa_points = day.cstoa_points.saturating_add(pts);
                }
            }
        }

        Self {
            kit_root,
            skills_root: kit_root.join("app").join("skills"),
            runtime,
            default_model_ref,
            pricing,
            tz,
            today,
            from_date,
            to_date,
            heatmap_map,
            total_tokens: 0,
            kpi_cache_read: 0,
            kpi_total_input: 0,
            kpi_tool_calls: 0,
            kpi_cost: CostTracker::default(),
            daily_map,
            model_map: BTreeMap::new(),
            quality: QualitySignalsDto::default(),
            token_comp_acc: ContextBreakdown::default(),
            time_acc: TimeAccumulator::default(),
            tool_acc: ToolAccumulator::default(),
            nested_map: BTreeMap::new(),
            runbook_map: BTreeMap::new(),
            skill_map: BTreeMap::new(),
            compaction_stats: CompactionStatsDto::default(),
            session_rows: Vec::new(),
            cstoa_used_in_range,
            session_cstoa_points,
            cstoa_model_points,
            cstoa_total_points,
            total_session_count: 0,
        }
    }

    fn ingest_session(
        &mut self,
        sess: &LoadedSessionTranscript,
        cancel: &CancellationToken,
    ) -> Result<(), SessionPoolError> {
        if cancel.is_cancelled() {
            return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
        }
        let all_entries = sess.manager.get_entries();
        let session_cwd_str = sess.manager.get_cwd().trim();
        let session_cwd_opt = (!session_cwd_str.is_empty()).then(|| Path::new(session_cwd_str));

        // 预扫描：仅有效模型回复（非 Aborted / Error）才计入活跃会话、近半年热力图与时间窗命中（M1-P2-02 / M3-P1-04）。
        // 空会话、仅含用户消息或仅含错误/中止请求的会话不计入会话数、热力图与单日列表。
        let mut has_any_valid_assistant = false;
        let mut has_valid_assistant_in_range = false;
        let mut seen_pre: BTreeSet<&str> = BTreeSet::new();
        for (idx, entry) in all_entries.iter().enumerate() {
            if idx & 127 == 0 && cancel.is_cancelled() {
                return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
            }
            if !seen_pre.insert(entry.id()) {
                continue;
            }
            let Some(a) = (match entry {
                SessionEntry::Message(m) => match &m.message {
                    AgentMessage::Assistant(a)
                        if !matches!(a.stop_reason, StopReason::Aborted | StopReason::Error) =>
                    {
                        Some(a)
                    }
                    _ => None,
                },
                _ => None,
            }) else {
                continue;
            };
            has_any_valid_assistant = true;
            let entry_ms = entry_timestamp_ms(entry).unwrap_or(sess.updated_at_ms);
            let entry_date = ms_to_local_date(entry_ms, self.tz);
            if let Some(d) = entry_date
                && let Some(heat) = self.heatmap_map.get_mut(&d)
            {
                heat.sessions.insert(sess.id.clone());
                heat.tokens = heat.tokens.saturating_add(effective_total_tokens(a));
            }
            let in_range = match entry_date {
                Some(d) => date_in_range(d, self.from_date, self.to_date),
                None => self.from_date.is_none() && self.to_date.is_none(),
            };
            if in_range {
                has_valid_assistant_in_range = true;
            }
        }
        drop(seen_pre);

        if has_any_valid_assistant {
            self.total_session_count = self.total_session_count.saturating_add(1);
        }
        if !has_valid_assistant_in_range {
            return Ok(());
        }

        // 仅对命中区间的会话构建父链思考档位、工具调用索引、活动分支与上下文投影。
        let branch = sess.manager.get_branch(None);
        let mut projection = sess.manager.build_session_projection();

        let mut thinking_by_entry_id: HashMap<&str, String> = HashMap::new();
        let mut tool_calls_by_id: HashMap<&str, &ToolCall> = HashMap::new();
        let mut has_image_env_entries = false;
        for entry in &all_entries {
            if matches!(entry, SessionEntry::Custom(c) if c.custom_type == IMAGE_ENV_CONTEXT_CUSTOM_TYPE)
            {
                has_image_env_entries = true;
            }
            let inherited = entry
                .parent_id()
                .and_then(|pid| thinking_by_entry_id.get(pid))
                .cloned()
                .unwrap_or_else(|| "off".to_owned());
            let current = match entry {
                SessionEntry::ThinkingLevelChange(t) => t.thinking_level.clone(),
                SessionEntry::Message(m) => {
                    if let AgentMessage::Assistant(a) = &m.message {
                        for block in &a.content {
                            if let ContentBlock::ToolCall(tc) = block {
                                tool_calls_by_id.insert(tc.id.as_str(), tc);
                            }
                        }
                        a.thinking_level
                            .map(|l| l.as_str().to_owned())
                            .unwrap_or(inherited)
                    } else {
                        inherited
                    }
                }
                _ => inherited,
            };
            thinking_by_entry_id.insert(entry.id(), current);
        }

        // 全局消费按全会话唯一条目累计（共享祖先仅计一次，不因切换分支丢掉另一分支已计费请求）
        let mut sess_total_tokens_in_range = 0u64;
        let mut sess_cost = CostTracker::default();
        let mut preview_snippets: Vec<String> = Vec::new();
        let mut seen_entry_ids: BTreeSet<&str> = BTreeSet::new();
        let mut in_range_assistant_ids: Vec<&str> = Vec::new();

        for (idx, entry) in all_entries.iter().enumerate() {
            if idx & 127 == 0 && cancel.is_cancelled() {
                return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
            }
            if !seen_entry_ids.insert(entry.id()) {
                continue;
            }
            let entry_ms = entry_timestamp_ms(entry).unwrap_or(sess.updated_at_ms);
            let entry_date = ms_to_local_date(entry_ms, self.tz);
            let in_range = match entry_date {
                Some(d) => date_in_range(d, self.from_date, self.to_date),
                None => self.from_date.is_none() && self.to_date.is_none(),
            };
            if !in_range {
                continue;
            }

            match entry {
                SessionEntry::Compaction(c) => {
                    // 仅将自动阈值/溢出触发计入自动压缩，手动压缩与未知旧条目不误计（R3-P1-09）。
                    if matches!(c.trigger.as_deref(), Some("threshold") | Some("overflow")) {
                        self.compaction_stats.auto_compactions =
                            self.compaction_stats.auto_compactions.saturating_add(1);
                    }
                }
                SessionEntry::ContextEdit(_) => {
                    self.compaction_stats.context_edits =
                        self.compaction_stats.context_edits.saturating_add(1);
                }
                SessionEntry::BranchSummary(_) => {
                    self.compaction_stats.branch_summaries =
                        self.compaction_stats.branch_summaries.saturating_add(1);
                }
                SessionEntry::CustomMessage(cm) => {
                    if cm.custom_type == RUNBOOK_EXEC_CUSTOM_TYPE
                        && let Some(details) = cm.details.as_ref()
                    {
                        let command = details
                            .get("command")
                            .and_then(Value::as_str)
                            .or_else(|| details.get("title").and_then(Value::as_str))
                            .unwrap_or("");
                        let display = extract_runbook_first_word(command)
                            .unwrap_or_else(|| "(未知命令)".to_owned());
                        let key = display.to_ascii_lowercase();
                        let dur = details
                            .get("durationMs")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        let acc = self.runbook_map.entry(key).or_insert_with(|| RunbookAcc {
                            display,
                            calls: 0,
                            total_ms: 0,
                        });
                        acc.calls = acc.calls.saturating_add(1);
                        acc.total_ms = acc.total_ms.saturating_add(dur);
                    }
                }
                SessionEntry::Message(m) => match &m.message {
                    AgentMessage::User(u) => {
                        let kit_root = self.kit_root;
                        let collect_text =
                            |text: &str,
                             skill_map: &mut BTreeMap<String, SkillAcc>,
                             preview_snippets: &mut Vec<String>| {
                                if let Some(parsed) = parse_skill_block(text) {
                                    let est = read_skill_file_tokens(kit_root, &parsed.name)
                                        .unwrap_or_else(|| {
                                            (parsed.content.len() as u64).div_ceil(4)
                                        });
                                    let acc = skill_map.entry(parsed.name).or_default();
                                    acc.loads = acc.loads.saturating_add(1);
                                    acc.estimated_tokens_per_load = est;
                                    acc.last_loaded_ms = acc.last_loaded_ms.max(entry_ms);
                                    if let Some(um) = parsed.user_message
                                        && preview_snippets.len() < 4
                                    {
                                        preview_snippets.push(truncate_preview(&um, 80));
                                    }
                                } else if !text.starts_with(IMAGE_ENV_CONTEXT_FENCE_PREFIX)
                                    && preview_snippets.len() < 4
                                {
                                    preview_snippets.push(truncate_preview(text, 80));
                                }
                            };
                        match &u.content {
                            UserContent::Text(t) => {
                                collect_text(t, &mut self.skill_map, &mut preview_snippets);
                            }
                            UserContent::Blocks(blocks) => {
                                for block in blocks {
                                    if let UserContentBlock::Text(t) = block {
                                        collect_text(
                                            &t.text,
                                            &mut self.skill_map,
                                            &mut preview_snippets,
                                        );
                                    }
                                }
                            }
                        }
                    }
                    AgentMessage::Assistant(a) => {
                        if a.provider == "cstoa" {
                            self.cstoa_used_in_range = true;
                        }
                        let mkey = (a.provider.clone(), a.model.clone());
                        let macc = self.model_map.entry(mkey).or_insert_with(|| ModelRowAcc {
                            provider: a.provider.clone(),
                            model: a.model.clone(),
                            ..ModelRowAcc::default()
                        });
                        macc.requests = macc.requests.saturating_add(1);
                        macc.total_duration_ms = macc
                            .total_duration_ms
                            .saturating_add(a.duration_ms.unwrap_or(0));

                        match a.stop_reason {
                            StopReason::Length => {
                                self.quality.output_truncated =
                                    self.quality.output_truncated.saturating_add(1);
                                macc.truncated_count = macc.truncated_count.saturating_add(1);
                            }
                            StopReason::Error => {
                                self.quality.model_errors =
                                    self.quality.model_errors.saturating_add(1);
                                macc.error_count = macc.error_count.saturating_add(1);
                            }
                            StopReason::Aborted => {
                                self.quality.user_aborted =
                                    self.quality.user_aborted.saturating_add(1);
                                macc.aborted_count = macc.aborted_count.saturating_add(1);
                            }
                            _ => {}
                        }

                        if !matches!(a.stop_reason, StopReason::Aborted | StopReason::Error) {
                            in_range_assistant_ids.push(entry.id());
                            let msg_tokens = effective_total_tokens(a);
                            let total_in = a
                                .usage
                                .input
                                .saturating_add(a.usage.cache_read)
                                .saturating_add(a.usage.cache_write);
                            self.total_tokens = self.total_tokens.saturating_add(msg_tokens);
                            sess_total_tokens_in_range =
                                sess_total_tokens_in_range.saturating_add(msg_tokens);
                            self.kpi_cache_read =
                                self.kpi_cache_read.saturating_add(a.usage.cache_read);
                            self.kpi_total_input = self.kpi_total_input.saturating_add(total_in);
                            self.kpi_cost.record(&self.pricing, a);
                            sess_cost.record(&self.pricing, a);
                            self.time_acc.record_assistant(a);

                            macc.total_tokens = macc.total_tokens.saturating_add(msg_tokens);
                            macc.input_tokens = macc.input_tokens.saturating_add(a.usage.input);
                            macc.cache_read_tokens =
                                macc.cache_read_tokens.saturating_add(a.usage.cache_read);
                            macc.cache_write_tokens =
                                macc.cache_write_tokens.saturating_add(a.usage.cache_write);
                            macc.output_tokens = macc.output_tokens.saturating_add(a.usage.output);
                            if let Some(r) = a.usage.reasoning {
                                macc.has_reasoning = true;
                                macc.reasoning_sum = macc.reasoning_sum.saturating_add(r);
                            } else {
                                macc.unsplit_output_sum =
                                    macc.unsplit_output_sum.saturating_add(a.usage.output);
                            }
                            macc.cost.record(&self.pricing, a);
                            if let Some(ttft) = a.ttft_ms {
                                macc.ttft_sum = macc.ttft_sum.saturating_add(ttft);
                                macc.ttft_count = macc.ttft_count.saturating_add(1);
                            }
                            if let Some(think) = a.thinking_ms {
                                macc.thinking_sum = macc.thinking_sum.saturating_add(think);
                                macc.thinking_count = macc.thinking_count.saturating_add(1);
                            }
                            if let Some(eff_gen) = effective_output_rate_ms(a) {
                                macc.rate_output_sum =
                                    macc.rate_output_sum.saturating_add(a.usage.output);
                                macc.rate_gen_ms_sum = macc.rate_gen_ms_sum.saturating_add(eff_gen);
                            }

                            if let Some(d) = entry_date {
                                let day = self.daily_map.entry(d).or_default();
                                day.tokens = day.tokens.saturating_add(msg_tokens);
                                day.cache_read = day.cache_read.saturating_add(a.usage.cache_read);
                                day.total_input = day.total_input.saturating_add(total_in);
                                day.sessions.insert(sess.id.clone());
                            }
                        }
                    }
                    AgentMessage::ToolResult(tr) => {
                        self.kpi_tool_calls = self.kpi_tool_calls.saturating_add(1);
                        let dur_ms = effective_tool_duration_ms(tr);
                        self.time_acc.record_tool_exec(dur_ms);

                        let call = tool_calls_by_id.get(tr.tool_call_id.as_str()).copied();
                        let args_val = call
                            .map(|c| Value::Object(c.arguments.clone()))
                            .unwrap_or(Value::Null);
                        let scope = cst_collect::normalize_tool_scope(&tr.tool_name, &args_val);
                        let text = tool_result_plain_text(tr);
                        let features = cst_collect::extract_tool_result_features(
                            &tr.tool_name,
                            scope.as_deref(),
                            tr.is_error,
                            &text,
                            tr.details.as_ref().unwrap_or(&Value::Null),
                        );
                        if tr.is_error {
                            self.quality.tool_failures =
                                self.quality.tool_failures.saturating_add(1);
                        }
                        if features.is_degraded {
                            self.quality.tool_degraded =
                                self.quality.tool_degraded.saturating_add(1);
                        }

                        self.tool_acc.record(
                            &tr.tool_name,
                            dur_ms.unwrap_or(0),
                            features.result_bytes,
                            tr.is_error,
                            features.is_degraded,
                            features.is_truncated,
                            entry_ms,
                        );

                        // 统计 read 读取真实应用技能根下 app/skills/*/SKILL.md（优先 details.path，缺失时按会话 cwd 解析，R1-P2-02）
                        if !tr.is_error
                            && tr.tool_name == "read"
                            && let Some(skill_name) = resolve_skill_name_for_read(
                                tr.details
                                    .as_ref()
                                    .and_then(|d| d.get("path"))
                                    .and_then(Value::as_str),
                                call.and_then(extract_read_path),
                                Some(&self.skills_root),
                                session_cwd_opt,
                            )
                        {
                            let est = read_skill_file_tokens(self.kit_root, &skill_name)
                                .unwrap_or_else(|| (text.len() as u64).div_ceil(4));
                            let acc = self.skill_map.entry(skill_name).or_default();
                            acc.loads = acc.loads.saturating_add(1);
                            acc.estimated_tokens_per_load = est;
                            acc.last_loaded_ms = acc.last_loaded_ms.max(entry_ms);
                        }

                        // 统计 codemode 嵌套子调用：仅将明确失败/中止计为 failures，不把 unfinished/unknown 误判失败（R3-P1-07）
                        for nc in extract_nested_calls_for_tool_result(tr) {
                            let acc = self.nested_map.entry(nc.name).or_default();
                            acc.calls = acc.calls.saturating_add(1);
                            acc.total_ms = acc.total_ms.saturating_add(nc.duration_ms.unwrap_or(0));
                            if matches!(nc.status.as_str(), "error" | "failed" | "cancelled") {
                                acc.failures = acc.failures.saturating_add(1);
                            }
                            acc.last_used_ms = acc.last_used_ms.max(entry_ms);
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }

        // 区间 Token 构成按父链增量缓存 O(N) 计算：
        // - `system_messages` 以 `Arc` 共享并在系统消息变化时写时复制（M3-P1-01）；
        // - 按子节点引用计数及时释放无后续引用的前缀状态，内存降至分支宽度（M3-P1-01）；
        // - 连续 `ContextEdit` / 附图环境条目惰性标脏，合并到下次区间有效回复前才重算一次（M3-P1-02）。
        if !in_range_assistant_ids.is_empty() {
            let in_range_set: BTreeSet<&str> = in_range_assistant_ids.iter().copied().collect();
            let by_id: BTreeMap<String, SessionEntry> = all_entries
                .iter()
                .map(|e| (e.id().to_owned(), e.clone()))
                .collect();
            let empty_hooks = HashMap::new();

            let mut remaining_children: HashMap<&str, usize> =
                HashMap::with_capacity(all_entries.len());
            for e in &all_entries {
                if let Some(pid) = e.parent_id() {
                    *remaining_children.entry(pid).or_insert(0) += 1;
                }
            }

            // 仅在存在附图环境条目时预计算不歧义时间戳对应的图片 SHA-256，避免多轮投影重复解码哈希（R3-P1-04）。
            let unique_ts_shas: HashMap<u64, Vec<Option<String>>> = if has_image_env_entries {
                let mut ts_counts: HashMap<u64, usize> = HashMap::new();
                for e in &all_entries {
                    if let SessionEntry::Message(m) = e
                        && let AgentMessage::User(u) = &m.message
                    {
                        *ts_counts.entry(u.timestamp).or_insert(0) += 1;
                    }
                }
                let mut map = HashMap::new();
                for e in &all_entries {
                    if let SessionEntry::Message(m) = e
                        && let AgentMessage::User(u) = &m.message
                        && ts_counts.get(&u.timestamp) == Some(&1)
                        && matches!(&u.content, UserContent::Blocks(blocks) if blocks.iter().any(|b| matches!(b, UserContentBlock::Image(_))))
                    {
                        map.insert(
                            u.timestamp,
                            cst_kit::image_context::compute_user_image_shas(u),
                        );
                    }
                }
                map
            } else {
                HashMap::new()
            };

            #[derive(Clone, Default)]
            struct PrefixState {
                breakdown: ContextBreakdown,
                system_messages: Arc<Vec<AgentMessage>>,
                dirty: bool,
            }

            let recompute_prefix_state = |leaf_id: &str| -> PrefixState {
                let mut proj =
                    build_session_projection(&all_entries, Some(Some(leaf_id)), Some(&by_id));
                proj.messages = filter_sent_ancestor_messages(&proj.messages);
                if has_image_env_entries {
                    let branch_for_leaf = sess.manager.get_branch(Some(leaf_id));
                    cst_kit::image_context::expand_image_env_contexts_with_sha_cache(
                        &branch_for_leaf,
                        &mut proj.messages,
                        &unique_ts_shas,
                    );
                }
                let sys_messages: Vec<AgentMessage> = proj
                    .messages
                    .iter()
                    .filter(|m| matches!(m, AgentMessage::System(_)))
                    .cloned()
                    .collect();
                let breakdown = compute_context_breakdown_with_options(
                    &proj.messages,
                    &[],
                    0,
                    Some(&empty_hooks),
                    Some(&self.skills_root),
                    session_cwd_opt,
                );
                PrefixState {
                    breakdown,
                    system_messages: Arc::new(sys_messages),
                    dirty: false,
                }
            };

            let mut prefix_cache: HashMap<&str, PrefixState> = HashMap::new();

            for (entry_idx, entry) in all_entries.iter().enumerate() {
                if entry_idx & 63 == 0 && cancel.is_cancelled() {
                    return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
                }
                let parent_state_opt: Option<PrefixState> = match entry.parent_id() {
                    None => Some(PrefixState::default()),
                    Some(pid) => {
                        let rem = remaining_children.get_mut(pid);
                        let is_last_child = if let Some(cnt) = rem {
                            *cnt = cnt.saturating_sub(1);
                            *cnt == 0
                        } else {
                            false
                        };
                        if is_last_child {
                            prefix_cache.remove(pid)
                        } else {
                            prefix_cache.get(pid).cloned()
                        }
                    }
                };

                let is_structural_reset = matches!(
                    entry,
                    SessionEntry::Compaction(_)
                        | SessionEntry::BranchSummary(_)
                        | SessionEntry::ContextEdit(_)
                ) || matches!(
                    entry,
                    SessionEntry::Custom(c) if c.custom_type == IMAGE_ENV_CONTEXT_CUSTOM_TYPE
                ) || (has_image_env_entries
                    && matches!(
                        entry,
                        SessionEntry::Message(m)
                            if matches!(&m.message, AgentMessage::User(u) if matches!(&u.content, UserContent::Blocks(bs) if bs.iter().any(|b| matches!(b, UserContentBlock::Image(_)))))
                    ));

                let next_state = if is_structural_reset {
                    PrefixState {
                        breakdown: ContextBreakdown::default(),
                        system_messages: Arc::default(),
                        dirty: true,
                    }
                } else {
                    let mut st = match parent_state_opt {
                        Some(p) => p,
                        None => PrefixState {
                            breakdown: ContextBreakdown::default(),
                            system_messages: Arc::default(),
                            dirty: true,
                        },
                    };
                    if st.dirty {
                        if in_range_set.contains(entry.id())
                            && let SessionEntry::Message(m) = entry
                            && let AgentMessage::Assistant(a) = &m.message
                        {
                            // 仅在到达区间有效回复时惰性重算一次父状态（合并连续 ContextEdit / 附图条目，M3-P1-02）。
                            let mut parent_clean = match entry.parent_id() {
                                None => PrefixState::default(),
                                Some(pid) => recompute_prefix_state(pid),
                            };
                            merge_breakdown(&mut self.token_comp_acc, &parent_clean.breakdown);
                            let own = assistant_output_breakdown(a);
                            merge_breakdown(&mut self.token_comp_acc, &own);
                            if !is_unsent_assistant_message(a) {
                                merge_breakdown(&mut parent_clean.breakdown, &own);
                            }
                            parent_clean
                        } else {
                            st
                        }
                    } else {
                        match entry {
                            SessionEntry::Message(m) => match &m.message {
                                AgentMessage::System(_) => {
                                    let mut next_sys = (*st.system_messages).clone();
                                    next_sys.push(m.message.clone());
                                    let sys_bd = compute_context_breakdown_with_options(
                                        &next_sys,
                                        &[],
                                        0,
                                        Some(&empty_hooks),
                                        Some(&self.skills_root),
                                        session_cwd_opt,
                                    );
                                    st.system_messages = Arc::new(next_sys);
                                    st.breakdown.system = sys_bd.system;
                                    st.breakdown.tool_definitions = sys_bd.tool_definitions;
                                }
                                AgentMessage::User(_) => {
                                    let delta = compute_context_breakdown_with_options(
                                        std::slice::from_ref(&m.message),
                                        &[],
                                        0,
                                        Some(&empty_hooks),
                                        Some(&self.skills_root),
                                        session_cwd_opt,
                                    );
                                    merge_breakdown(&mut st.breakdown, &delta);
                                }
                                AgentMessage::Assistant(a) => {
                                    if in_range_set.contains(entry.id()) {
                                        merge_breakdown(&mut self.token_comp_acc, &st.breakdown);
                                        let own = assistant_output_breakdown(a);
                                        merge_breakdown(&mut self.token_comp_acc, &own);
                                        if !is_unsent_assistant_message(a) {
                                            merge_breakdown(&mut st.breakdown, &own);
                                        }
                                    } else if !is_unsent_assistant_message(a) {
                                        let own = assistant_output_breakdown(a);
                                        merge_breakdown(&mut st.breakdown, &own);
                                    }
                                }
                                AgentMessage::ToolResult(tr) => {
                                    let tokens = estimate_tokens(&m.message);
                                    let call_path = tool_calls_by_id
                                        .get(tr.tool_call_id.as_str())
                                        .copied()
                                        .and_then(extract_read_path);
                                    let details_path = tr
                                        .details
                                        .as_ref()
                                        .and_then(|d| d.get("path"))
                                        .and_then(Value::as_str);
                                    if !tr.is_error
                                        && tr.tool_name == "read"
                                        && resolve_skill_name_for_read(
                                            details_path,
                                            call_path,
                                            Some(&self.skills_root),
                                            session_cwd_opt,
                                        )
                                        .is_some()
                                    {
                                        st.breakdown.skills =
                                            st.breakdown.skills.saturating_add(tokens);
                                    } else {
                                        st.breakdown.tool_results =
                                            st.breakdown.tool_results.saturating_add(tokens);
                                    }
                                }
                                AgentMessage::Custom(_) => {
                                    let delta = compute_context_breakdown_with_options(
                                        std::slice::from_ref(&m.message),
                                        &[],
                                        0,
                                        Some(&empty_hooks),
                                        Some(&self.skills_root),
                                        session_cwd_opt,
                                    );
                                    merge_breakdown(&mut st.breakdown, &delta);
                                }
                            },
                            SessionEntry::CustomMessage(cm) => {
                                let as_msg = CustomMessage {
                                    custom_type: cm.custom_type.clone(),
                                    content: cm.content.clone(),
                                    display: cm.display,
                                    details: cm.details.clone(),
                                    timestamp: parse_iso_timestamp_ms(&cm.timestamp).unwrap_or(0),
                                }
                                .to_agent_message();
                                st.breakdown.hooks =
                                    st.breakdown.hooks.saturating_add(estimate_tokens(&as_msg));
                            }
                            _ => {}
                        }
                        st
                    }
                };

                if remaining_children.get(entry.id()).copied().unwrap_or(0) > 0 {
                    prefix_cache.insert(entry.id(), next_state);
                }
            }
        }

        let (provider, model_id) = projection
            .model
            .as_ref()
            .map(|m| (m.provider.clone(), m.model_id.clone()))
            .unwrap_or_else(|| self.default_model_ref.clone());
        let model = explicit_model(self.runtime, &provider, &model_id);
        let window = if is_virtual_model(&model) {
            find_latest_response(&projection.messages)
                .and_then(|reply| self.runtime.get_model(&reply.provider, &reply.model))
                .map_or(model.context_window, |physical| physical.context_window)
        } else {
            model.context_window
        };
        if has_image_env_entries {
            cst_kit::image_context::expand_image_env_contexts(&branch, &mut projection.messages);
        }
        let empty_hooks = HashMap::new();
        let live = live_context_usage_for_branch_with_options(
            &projection,
            &branch,
            window,
            0,
            Some(&empty_hooks),
            Some(&self.skills_root),
            session_cwd_opt,
        );
        let (ctx_tokens, ctx_window, ctx_pct) = match &live {
            Some(l) => (
                l.tokens,
                l.context_window,
                (l.percent * 10.0).round() / 10.0,
            ),
            None => (0, window, 0.0),
        };
        let active_thinking = branch
            .iter()
            .rev()
            .find_map(|e| thinking_by_entry_id.get(e.id()).cloned())
            .unwrap_or_else(|| "off".to_owned());

        self.session_rows.push(SessionInsightRowDto {
            id: sess.id.clone(),
            title: sess.title.clone(),
            provider,
            model: model_id,
            thinking_level: active_thinking,
            current_context_tokens: ctx_tokens,
            context_window: ctx_window,
            context_percent: ctx_pct,
            total_tokens: sess_total_tokens_in_range,
            api_cost: sess_cost.finish(),
            cstoa_points: *self.session_cstoa_points.get(&sess.id).unwrap_or(&0),
            updated_at: sess.updated_at.clone(),
            updated_at_ms: sess.updated_at_ms,
            search_preview: preview_snippets.join(" · "),
        });
        Ok(())
    }

    fn finish(mut self, cstoa_balance: Option<u64>) -> ContextInsightsOverviewDto {
        self.session_rows
            .sort_by_key(|a| std::cmp::Reverse(a.updated_at_ms));

        // 生成与查询范围口径一致的连续每日趋势桶，保留多年范围并采用受检日期运算防极值溢出（R3-P2-01）。
        const MAX_TREND_SPAN_DAYS: u64 = 3650;
        let earliest_active = self.daily_map.keys().next().copied();
        let (trend_start, trend_end) = match (self.from_date, self.to_date) {
            (Some(f), Some(t)) => {
                let min_start = t
                    .checked_sub_days(Days::new(MAX_TREND_SPAN_DAYS))
                    .unwrap_or(NaiveDate::MIN);
                (f.max(min_start), t)
            }
            (Some(f), None) => {
                let end = self.today.max(f);
                let min_start = end
                    .checked_sub_days(Days::new(MAX_TREND_SPAN_DAYS))
                    .unwrap_or(NaiveDate::MIN);
                (f.max(min_start), end)
            }
            (None, Some(t)) => {
                let default_start = t.checked_sub_days(Days::new(13)).unwrap_or(NaiveDate::MIN);
                let min_start = t
                    .checked_sub_days(Days::new(MAX_TREND_SPAN_DAYS))
                    .unwrap_or(NaiveDate::MIN);
                let start = earliest_active
                    .map(|e| e.min(default_start).max(min_start))
                    .unwrap_or(default_start);
                (start, t)
            }
            (None, None) => {
                let default_start = self
                    .today
                    .checked_sub_days(Days::new(13))
                    .unwrap_or(NaiveDate::MIN);
                let min_start = self
                    .today
                    .checked_sub_days(Days::new(MAX_TREND_SPAN_DAYS))
                    .unwrap_or(NaiveDate::MIN);
                let start = earliest_active
                    .map(|e| e.min(default_start).max(min_start))
                    .unwrap_or(default_start);
                (start, self.today)
            }
        };
        let mut daily_trend = Vec::new();
        let mut cursor = Some(trend_start);
        while let Some(day) = cursor {
            if day > trend_end {
                break;
            }
            let acc = self.daily_map.remove(&day);
            let (tokens, cache_hit_rate, cstoa_points, sess_cnt) = match acc {
                Some(a) => (
                    a.tokens,
                    (a.total_input > 0).then(|| a.cache_read as f64 / a.total_input as f64),
                    a.cstoa_points,
                    a.sessions.len(),
                ),
                None => (0, None, 0, 0),
            };
            daily_trend.push(DailyTrendBucketDto {
                date: day.format("%Y-%m-%d").to_string(),
                tokens,
                cache_hit_rate,
                cstoa_points,
                sessions: sess_cnt,
            });
            cursor = day.checked_add_days(Days::new(1));
        }

        // 近半年活跃度输出（26 周 · 182 天）
        let activity_heatmap: Vec<HeatmapDayDto> = self
            .heatmap_map
            .into_iter()
            .map(|(date, acc)| HeatmapDayDto {
                date: date.format("%Y-%m-%d").to_string(),
                sessions: acc.sessions.len(),
                tokens: acc.tokens,
            })
            .collect();

        // CSTOA 积分按模型拆分
        let mut cstoa_models: Vec<CstoaModelShareDto> = self
            .cstoa_model_points
            .into_iter()
            .map(|(model, points)| CstoaModelShareDto {
                model,
                points,
                share: if self.cstoa_total_points == 0 {
                    0.0
                } else {
                    ((points as f64 / self.cstoa_total_points as f64) * 1000.0).round() / 10.0
                },
            })
            .collect();
        cstoa_models.sort_by(|a, b| b.points.cmp(&a.points).then_with(|| a.model.cmp(&b.model)));

        // 模型行排序
        let mut models: Vec<ModelInsightRowDto> =
            self.model_map
                .into_values()
                .map(|m| {
                    let total_in = m
                        .input_tokens
                        .saturating_add(m.cache_read_tokens)
                        .saturating_add(m.cache_write_tokens);
                    ModelInsightRowDto {
                        provider: m.provider,
                        model: m.model,
                        requests: m.requests,
                        total_tokens: m.total_tokens,
                        input_tokens: m.input_tokens,
                        cache_read_tokens: m.cache_read_tokens,
                        cache_write_tokens: m.cache_write_tokens,
                        output_tokens: m.output_tokens,
                        reasoning_tokens: m.has_reasoning.then_some(m.reasoning_sum),
                        unsplit_output_tokens: m.unsplit_output_sum,
                        cache_hit_rate: (total_in > 0)
                            .then(|| m.cache_read_tokens as f64 / total_in as f64),
                        api_cost: m.cost.finish(),
                        avg_ttft_ms: (m.ttft_count > 0).then(|| m.ttft_sum / m.ttft_count),
                        avg_thinking_ms: (m.thinking_count > 0)
                            .then(|| m.thinking_sum / m.thinking_count),
                        avg_output_tok_per_sec: (m.rate_gen_ms_sum > 0 && m.rate_output_sum > 0)
                            .then(|| {
                                let raw =
                                    m.rate_output_sum as f64 / (m.rate_gen_ms_sum as f64 / 1000.0);
                                (raw * 10.0).round() / 10.0
                            }),
                        total_duration_ms: m.total_duration_ms,
                        truncated_count: m.truncated_count,
                        error_count: m.error_count,
                        aborted_count: m.aborted_count,
                    }
                })
                .collect();
        models.sort_by(|a, b| {
            b.total_tokens
                .cmp(&a.total_tokens)
                .then_with(|| b.requests.cmp(&a.requests))
        });

        self.quality.total = self
            .quality
            .tool_failures
            .saturating_add(self.quality.output_truncated)
            .saturating_add(self.quality.model_errors)
            .saturating_add(self.quality.tool_degraded)
            .saturating_add(self.quality.user_aborted);

        let mut nested_calls: Vec<NestedCallInsightDto> = self
            .nested_map
            .into_iter()
            .map(|(name, acc)| NestedCallInsightDto {
                name,
                calls: acc.calls,
                total_ms: acc.total_ms,
                failures: acc.failures,
                last_used_at: (acc.last_used_ms > 0)
                    .then(|| format_ms_iso(acc.last_used_ms, self.tz)),
            })
            .collect();
        nested_calls.sort_by(|a, b| {
            b.total_ms
                .cmp(&a.total_ms)
                .then_with(|| b.calls.cmp(&a.calls))
        });

        let mut runbooks: Vec<RunbookInsightDto> = self
            .runbook_map
            .into_values()
            .map(|acc| RunbookInsightDto {
                command: acc.display,
                calls: acc.calls,
                total_ms: acc.total_ms,
            })
            .collect();
        runbooks.sort_by(|a, b| {
            b.calls
                .cmp(&a.calls)
                .then_with(|| b.total_ms.cmp(&a.total_ms))
                .then_with(|| a.command.cmp(&b.command))
        });

        let mut skills: Vec<SkillInsightRowDto> = self
            .skill_map
            .into_iter()
            .map(|(name, acc)| SkillInsightRowDto {
                name,
                loads: acc.loads,
                estimated_tokens_per_load: acc.estimated_tokens_per_load,
                last_loaded_at: (acc.last_loaded_ms > 0)
                    .then(|| format_ms_iso(acc.last_loaded_ms, self.tz)),
            })
            .collect();
        skills.sort_by(|a, b| b.loads.cmp(&a.loads).then_with(|| a.name.cmp(&b.name)));

        ContextInsightsOverviewDto {
            range: InsightsDateRangeDto {
                from: self.from_date.map(|d| d.format("%Y-%m-%d").to_string()),
                to: self.to_date.map(|d| d.format("%Y-%m-%d").to_string()),
                session_count: self.session_rows.len(),
                total_session_count: self.total_session_count,
            },
            kpi: OverviewKpiDto {
                total_tokens: self.total_tokens,
                api_cost: self.kpi_cost.finish(),
                cache_hit_rate: (self.kpi_total_input > 0)
                    .then(|| self.kpi_cache_read as f64 / self.kpi_total_input as f64),
                tool_calls: self.kpi_tool_calls,
            },
            daily_trend,
            cstoa: CstoaOverviewDto {
                used_in_range: self.cstoa_used_in_range,
                balance: cstoa_balance,
                total_points: self.cstoa_total_points,
                models: cstoa_models,
            },
            activity_heatmap,
            models,
            quality_signals: self.quality,
            sessions: self.session_rows,
            token_composition: breakdown_to_8_categories(&self.token_comp_acc),
            time_breakdown: self.time_acc.finish(),
            tools: self.tool_acc.finish(self.tz),
            nested_calls,
            runbooks,
            skills,
            compaction_stats: self.compaction_stats,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn build_overview_from_transcripts(
    kit_root: &Path,
    runtime: &ModelRuntime,
    default_model_ref: (String, String),
    sessions: &[LoadedSessionTranscript],
    ledger: &[BillingLedgerEntry],
    query: &InsightsOverviewQuery,
    cstoa_balance: Option<u64>,
    today_override: Option<NaiveDate>,
) -> ContextInsightsOverviewDto {
    let mut acc = OverviewAccumulator::new(
        kit_root,
        runtime,
        default_model_ref,
        ledger,
        query,
        today_override,
    );
    let cancel = CancellationToken::new();
    for sess in sessions {
        let _ = acc.ingest_session(sess, &cancel);
    }
    acc.finish(cstoa_balance)
}

/// 使用显式栈迭代收集全部叶节点，避免深层线性会话树耗尽线程栈（R3-P0-01）。
fn collect_tree_leaves(
    nodes: &[SessionTreeNode],
    active_leaf: Option<&str>,
    out: &mut Vec<SessionBranchOptionDto>,
) {
    let mut stack: Vec<&SessionTreeNode> = nodes.iter().rev().collect();
    while let Some(node) = stack.pop() {
        if node.children.is_empty() {
            let idx = out.len() + 1;
            let leaf_id = node.entry.id().to_owned();
            let label = node
                .label
                .clone()
                .filter(|l| !l.trim().is_empty())
                .unwrap_or_else(|| format!("分支 #{idx}"));
            out.push(SessionBranchOptionDto {
                is_active: active_leaf == Some(leaf_id.as_str()),
                leaf_id,
                leaf_index: idx,
                label,
                updated_at: node.entry.timestamp().to_owned(),
            });
        } else {
            for child in node.children.iter().rev() {
                stack.push(child);
            }
        }
    }
}

fn build_context_groups_and_dna(
    messages: &[AgentMessage],
    _branch: &[SessionEntry],
    prev_breakdown: Option<&ContextBreakdown>,
    cur_breakdown: &ContextBreakdown,
    skills_root: &Path,
    session_cwd: Option<&Path>,
    tz: InsightsTz,
) -> (Vec<ContextGroupDetailDto>, Vec<DnaItemDto>) {
    let mut sys_items = Vec::new();
    let mut hook_items = Vec::new();
    let mut tool_def_items = Vec::new();
    let mut skill_items = Vec::new();
    let mut tool_res_items = Vec::new();
    let mut dialog_items = Vec::new();
    let mut summary_items = Vec::new();
    let mut dna = Vec::new();

    let mut tool_call_map: HashMap<String, ToolCall> = HashMap::new();
    for msg in messages {
        if let AgentMessage::Assistant(a) = msg {
            for block in &a.content {
                if let ContentBlock::ToolCall(tc) = block {
                    tool_call_map.insert(tc.id.clone(), tc.clone());
                }
            }
        }
    }

    // `messages` 已经过 `cst_kit::image_context::expand_image_env_contexts` 展开，
    // 静态与展开后的附图环境信息均以一致顺序作为 `[附图环境信息]\n` 文本块呈现（R1-P1-02 / R3-P1-06）。
    if let Some(sys) = get_agent_current_system_message(messages) {
        let segments = parse_system_message_segments(&sys);
        for seg in segments {
            sys_items.push(ContextGroupItemDto {
                label: seg.label.clone(),
                detail: seg.preview.clone(),
                tokens: seg.tokens,
                estimated: true,
            });
            dna.push(DnaItemDto {
                index: dna.len() + 1,
                category: "system".to_owned(),
                category_label: "系统提示词".to_owned(),
                label: seg.label,
                tokens: seg.tokens,
                estimated: true,
                preview: seg.preview,
                timestamp: (sys.timestamp > 0).then(|| format_ms_iso(sys.timestamp, tz)),
            });
        }
        if let Some(tools) = &sys.tools_added {
            for tool in tools {
                let tok = (serde_json::to_string(tool).map_or(0, |s| s.len()) as u64).div_ceil(4);
                tool_def_items.push(ContextGroupItemDto {
                    label: tool.name.clone(),
                    detail: truncate_preview(&tool.description, 80),
                    tokens: tok,
                    estimated: true,
                });
            }
            if cur_breakdown.tool_definitions > 0 {
                dna.push(DnaItemDto {
                    index: dna.len() + 1,
                    category: "tool_definitions".to_owned(),
                    category_label: "工具定义".to_owned(),
                    label: format!("工具定义（{} 项）", tools.len()),
                    tokens: cur_breakdown.tool_definitions,
                    estimated: true,
                    preview: tools
                        .iter()
                        .take(6)
                        .map(|t| t.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    timestamp: (sys.timestamp > 0).then(|| format_ms_iso(sys.timestamp, tz)),
                });
            }
        }
    }

    let mut user_turn_seq = 0usize;
    let mut asst_turn_seq = 0usize;
    for msg in messages {
        match msg {
            AgentMessage::System(_) => {}
            AgentMessage::User(u) => {
                user_turn_seq += 1;
                let ts = (u.timestamp > 0).then(|| format_ms_iso(u.timestamp, tz));
                let mut dialog_parts = Vec::new();
                let mut dialog_chars = 0usize;
                let mut deferred_fences: Vec<(u64, String)> = Vec::new();

                let handle_text = |text: &str,
                                   deferred_fences: &mut Vec<(u64, String)>,
                                   skill_items: &mut Vec<ContextGroupItemDto>,
                                   dialog_parts: &mut Vec<String>,
                                   dialog_chars: &mut usize,
                                   dna: &mut Vec<DnaItemDto>| {
                    if text.starts_with(IMAGE_ENV_CONTEXT_FENCE_PREFIX) {
                        let tok = (text.len() as u64).div_ceil(4);
                        let preview = truncate_preview(
                            text.trim_start_matches(IMAGE_ENV_CONTEXT_FENCE_PREFIX),
                            80,
                        );
                        deferred_fences.push((tok, preview));
                    } else if let Some(parsed) = parse_skill_block(text) {
                        let user_len = parsed.user_message.as_ref().map_or(0, String::len);
                        let skill_tok = (text.len().saturating_sub(user_len) as u64).div_ceil(4);
                        skill_items.push(ContextGroupItemDto {
                            label: parsed.name.clone(),
                            detail: parsed.location.clone(),
                            tokens: skill_tok,
                            estimated: true,
                        });
                        dna.push(DnaItemDto {
                            index: dna.len() + 1,
                            category: "skills".to_owned(),
                            category_label: "技能注入".to_owned(),
                            label: format!("skill: {}", parsed.name),
                            tokens: skill_tok,
                            estimated: true,
                            preview: truncate_preview(&parsed.content, 80),
                            timestamp: ts.clone(),
                        });
                        if let Some(um) = parsed.user_message {
                            *dialog_chars += um.len();
                            dialog_parts.push(um);
                        }
                    } else {
                        *dialog_chars += text.len();
                        dialog_parts.push(text.to_owned());
                    }
                };

                match &u.content {
                    UserContent::Text(t) => handle_text(
                        t,
                        &mut deferred_fences,
                        &mut skill_items,
                        &mut dialog_parts,
                        &mut dialog_chars,
                        &mut dna,
                    ),
                    UserContent::Blocks(blocks) => {
                        for b in blocks {
                            match b {
                                UserContentBlock::Text(t) => handle_text(
                                    &t.text,
                                    &mut deferred_fences,
                                    &mut skill_items,
                                    &mut dialog_parts,
                                    &mut dialog_chars,
                                    &mut dna,
                                ),
                                UserContentBlock::Image(_) => {
                                    dialog_chars += pi_session::ESTIMATED_IMAGE_CHARS;
                                    dialog_parts.push("[图片附件]".to_owned());
                                }
                            }
                        }
                    }
                }

                if dialog_chars > 0 {
                    let tok = (dialog_chars as u64).div_ceil(4);
                    let preview = truncate_preview(&dialog_parts.join(" "), 80);
                    dialog_items.push(ContextGroupItemDto {
                        label: format!("用户 #{user_turn_seq}"),
                        detail: preview.clone(),
                        tokens: tok,
                        estimated: true,
                    });
                    dna.push(DnaItemDto {
                        index: dna.len() + 1,
                        category: "messages".to_owned(),
                        category_label: "对话消息".to_owned(),
                        label: format!("用户 #{user_turn_seq}"),
                        tokens: tok,
                        estimated: true,
                        preview,
                        timestamp: ts.clone(),
                    });
                }

                // 附图环境信息始终紧随所属用户正文输出，确保静态与展开形态 DNA 顺序一致。
                for (tok, preview) in deferred_fences {
                    hook_items.push(ContextGroupItemDto {
                        label: IMAGE_ENV_CONTEXT_CUSTOM_TYPE.to_owned(),
                        detail: preview.clone(),
                        tokens: tok,
                        estimated: true,
                    });
                    dna.push(DnaItemDto {
                        index: dna.len() + 1,
                        category: "hooks".to_owned(),
                        category_label: "Hooks 注入".to_owned(),
                        label: IMAGE_ENV_CONTEXT_CUSTOM_TYPE.to_owned(),
                        tokens: tok,
                        estimated: true,
                        preview,
                        timestamp: ts.clone(),
                    });
                }
            }
            AgentMessage::Assistant(a) => {
                asst_turn_seq += 1;
                let ts = (a.timestamp > 0).then(|| format_ms_iso(a.timestamp, tz));
                let mut text_chars = 0usize;
                let mut thinking_chars = 0usize;
                let mut tool_call_chars = 0usize;
                let mut text_preview = String::new();
                let mut think_preview = String::new();
                let mut call_names = Vec::new();
                // DNA 按真实内容块顺序逐块生成，保留「正文 → 工具 → 正文」等交错结构（R3-P1-06）。
                for block in &a.content {
                    match block {
                        ContentBlock::Thinking(th) => {
                            let len = th.thinking.len();
                            if len > 0 {
                                thinking_chars += len;
                                let preview = truncate_preview(&th.thinking, 80);
                                if think_preview.is_empty() && !preview.is_empty() {
                                    think_preview = preview.clone();
                                }
                                dna.push(DnaItemDto {
                                    index: dna.len() + 1,
                                    category: "thinking".to_owned(),
                                    category_label: "模型思考".to_owned(),
                                    label: format!("思考 #{asst_turn_seq}"),
                                    tokens: (len as u64).div_ceil(4),
                                    estimated: true,
                                    preview,
                                    timestamp: ts.clone(),
                                });
                            }
                        }
                        ContentBlock::Text(t) => {
                            let len = t.text.len();
                            if len > 0 {
                                text_chars += len;
                                let preview = truncate_preview(&t.text, 80);
                                if text_preview.is_empty() && !preview.is_empty() {
                                    text_preview = preview.clone();
                                }
                                dna.push(DnaItemDto {
                                    index: dna.len() + 1,
                                    category: "messages".to_owned(),
                                    category_label: "对话消息".to_owned(),
                                    label: format!("助手 #{asst_turn_seq}"),
                                    tokens: (len as u64).div_ceil(4),
                                    estimated: true,
                                    preview,
                                    timestamp: ts.clone(),
                                });
                            }
                        }
                        ContentBlock::ToolCall(tc) => {
                            let len = tc.name.len()
                                + serde_json::to_string(&tc.arguments).map_or(0, |s| s.len());
                            tool_call_chars += len;
                            call_names.push(tc.name.clone());
                            dna.push(DnaItemDto {
                                index: dna.len() + 1,
                                category: "tool_calls".to_owned(),
                                category_label: "工具调用".to_owned(),
                                label: format!("调用: {}", truncate_preview(&tc.name, 36)),
                                tokens: (len as u64).div_ceil(4),
                                estimated: true,
                                preview: tc.name.clone(),
                                timestamp: ts.clone(),
                            });
                        }
                    }
                }
                if thinking_chars > 0 {
                    dialog_items.push(ContextGroupItemDto {
                        label: format!("思考 #{asst_turn_seq}"),
                        detail: think_preview,
                        tokens: (thinking_chars as u64).div_ceil(4),
                        estimated: true,
                    });
                }
                if text_chars > 0 {
                    dialog_items.push(ContextGroupItemDto {
                        label: format!("助手 #{asst_turn_seq}"),
                        detail: text_preview,
                        tokens: (text_chars as u64).div_ceil(4),
                        estimated: true,
                    });
                }
                if tool_call_chars > 0 {
                    dialog_items.push(ContextGroupItemDto {
                        label: format!("工具调用 #{asst_turn_seq}"),
                        detail: call_names.join(", "),
                        tokens: (tool_call_chars as u64).div_ceil(4),
                        estimated: true,
                    });
                }
            }
            AgentMessage::ToolResult(tr) => {
                let tok = estimate_tokens(msg);
                let ts = (tr.timestamp > 0).then(|| format_ms_iso(tr.timestamp, tz));
                let preview = truncate_tool_result_preview(tr, 80);
                let call_path = tool_call_map
                    .get(&tr.tool_call_id)
                    .and_then(extract_read_path);
                let details_path = tr
                    .details
                    .as_ref()
                    .and_then(|d| d.get("path"))
                    .and_then(Value::as_str);
                if !tr.is_error
                    && tr.tool_name == "read"
                    && let Some(sname) = resolve_skill_name_for_read(
                        details_path,
                        call_path,
                        Some(skills_root),
                        session_cwd,
                    )
                {
                    skill_items.push(ContextGroupItemDto {
                        label: sname.clone(),
                        detail: preview.clone(),
                        tokens: tok,
                        estimated: true,
                    });
                    dna.push(DnaItemDto {
                        index: dna.len() + 1,
                        category: "skills".to_owned(),
                        category_label: "技能注入".to_owned(),
                        label: format!("read: {sname}"),
                        tokens: tok,
                        estimated: true,
                        preview,
                        timestamp: ts,
                    });
                } else {
                    let scope = tool_call_map.get(&tr.tool_call_id).and_then(|c| {
                        cst_collect::normalize_tool_scope(
                            &tr.tool_name,
                            &Value::Object(c.arguments.clone()),
                        )
                    });
                    let lbl = match scope {
                        Some(sc) => format!("{} ({sc})", tr.tool_name),
                        None => tr.tool_name.clone(),
                    };
                    tool_res_items.push(ContextGroupItemDto {
                        label: lbl.clone(),
                        detail: preview.clone(),
                        tokens: tok,
                        estimated: true,
                    });
                    dna.push(DnaItemDto {
                        index: dna.len() + 1,
                        category: "tool_results".to_owned(),
                        category_label: "工具结果".to_owned(),
                        label: lbl,
                        tokens: tok,
                        estimated: true,
                        preview,
                        timestamp: ts,
                    });
                }
            }
            AgentMessage::Custom(c) => {
                let tok = estimate_tokens(msg);
                let ts = (c.timestamp > 0).then(|| format_ms_iso(c.timestamp, tz));
                match c.role.as_str() {
                    "compactionSummary" | "branchSummary" => {
                        let summary_text =
                            c.data.get("summary").and_then(Value::as_str).unwrap_or("");
                        let lbl = if c.role == "compactionSummary" {
                            "压缩摘要"
                        } else {
                            "分支摘要"
                        };
                        let preview = truncate_preview(summary_text, 80);
                        summary_items.push(ContextGroupItemDto {
                            label: lbl.to_owned(),
                            detail: preview.clone(),
                            tokens: tok,
                            estimated: true,
                        });
                        dna.push(DnaItemDto {
                            index: dna.len() + 1,
                            category: "compaction_summary".to_owned(),
                            category_label: lbl.to_owned(),
                            label: lbl.to_owned(),
                            tokens: tok,
                            estimated: true,
                            preview,
                            timestamp: ts,
                        });
                    }
                    "custom" => {
                        let (ctype, preview) = CustomMessage::from_agent_message(msg)
                            .map(|cm| {
                                let text = match cm.content {
                                    CustomMessageContent::Text(t) => t,
                                    CustomMessageContent::Blocks(blocks) => blocks
                                        .into_iter()
                                        .filter_map(|b| match b {
                                            UserContentBlock::Text(t) => Some(t.text),
                                            UserContentBlock::Image(_) => None,
                                        })
                                        .collect::<Vec<_>>()
                                        .join(" "),
                                };
                                (cm.custom_type, truncate_preview(&text, 80))
                            })
                            .unwrap_or_else(|| ("custom".to_owned(), String::new()));
                        hook_items.push(ContextGroupItemDto {
                            label: ctype.clone(),
                            detail: preview.clone(),
                            tokens: tok,
                            estimated: true,
                        });
                        dna.push(DnaItemDto {
                            index: dna.len() + 1,
                            category: "hooks".to_owned(),
                            category_label: "Hooks 注入".to_owned(),
                            label: ctype,
                            tokens: tok,
                            estimated: true,
                            preview,
                            timestamp: ts,
                        });
                    }
                    "bashExecution" => {
                        let cmd = c
                            .data
                            .get("command")
                            .and_then(Value::as_str)
                            .unwrap_or("shell");
                        let out = c.data.get("output").and_then(Value::as_str).unwrap_or("");
                        let preview = truncate_preview(if out.is_empty() { cmd } else { out }, 80);
                        let lbl = format!("bash: {}", truncate_preview(cmd, 32));
                        tool_res_items.push(ContextGroupItemDto {
                            label: lbl.clone(),
                            detail: preview.clone(),
                            tokens: tok,
                            estimated: true,
                        });
                        dna.push(DnaItemDto {
                            index: dna.len() + 1,
                            category: "tool_results".to_owned(),
                            category_label: "工具结果".to_owned(),
                            label: lbl,
                            tokens: tok,
                            estimated: true,
                            preview,
                            timestamp: ts,
                        });
                    }
                    _ => {}
                }
            }
        }
    }

    let dialog_tokens = cur_breakdown
        .messages
        .saturating_add(cur_breakdown.thinking)
        .saturating_add(cur_breakdown.tool_calls);
    let summary_tokens = cur_breakdown
        .compaction_summary
        .saturating_add(cur_breakdown.branch_summary);
    let total_tokens = cur_breakdown
        .system
        .saturating_add(cur_breakdown.hooks)
        .saturating_add(cur_breakdown.tool_definitions)
        .saturating_add(cur_breakdown.skills)
        .saturating_add(cur_breakdown.tool_results)
        .saturating_add(dialog_tokens)
        .saturating_add(summary_tokens);

    let delta_of = |cur: u64, prev: Option<u64>| -> Option<i64> {
        let p = prev?;
        let d = (cur as i64) - (p as i64);
        (d != 0).then_some(d)
    };
    let share_of = |v: u64| {
        if total_tokens == 0 {
            0.0
        } else {
            ((v as f64 / total_tokens as f64) * 1000.0).round() / 10.0
        }
    };

    let prev_dialog = prev_breakdown.map(|p| {
        p.messages
            .saturating_add(p.thinking)
            .saturating_add(p.tool_calls)
    });
    let prev_summary =
        prev_breakdown.map(|p| p.compaction_summary.saturating_add(p.branch_summary));

    let groups = vec![
        ContextGroupDetailDto {
            key: "system".to_owned(),
            label: "系统提示词".to_owned(),
            tokens: cur_breakdown.system,
            share: share_of(cur_breakdown.system),
            delta_tokens: delta_of(cur_breakdown.system, prev_breakdown.map(|p| p.system)),
            items: sys_items,
        },
        ContextGroupDetailDto {
            key: "hooks".to_owned(),
            label: "Hooks 注入".to_owned(),
            tokens: cur_breakdown.hooks,
            share: share_of(cur_breakdown.hooks),
            delta_tokens: delta_of(cur_breakdown.hooks, prev_breakdown.map(|p| p.hooks)),
            items: hook_items,
        },
        ContextGroupDetailDto {
            key: "tool_definitions".to_owned(),
            label: "工具定义".to_owned(),
            tokens: cur_breakdown.tool_definitions,
            share: share_of(cur_breakdown.tool_definitions),
            delta_tokens: delta_of(
                cur_breakdown.tool_definitions,
                prev_breakdown.map(|p| p.tool_definitions),
            ),
            items: tool_def_items,
        },
        ContextGroupDetailDto {
            key: "skills".to_owned(),
            label: "技能注入".to_owned(),
            tokens: cur_breakdown.skills,
            share: share_of(cur_breakdown.skills),
            delta_tokens: delta_of(cur_breakdown.skills, prev_breakdown.map(|p| p.skills)),
            items: skill_items,
        },
        ContextGroupDetailDto {
            key: "tool_results".to_owned(),
            label: "工具结果".to_owned(),
            tokens: cur_breakdown.tool_results,
            share: share_of(cur_breakdown.tool_results),
            delta_tokens: delta_of(
                cur_breakdown.tool_results,
                prev_breakdown.map(|p| p.tool_results),
            ),
            items: tool_res_items,
        },
        ContextGroupDetailDto {
            key: "dialog".to_owned(),
            label: "对话消息".to_owned(),
            tokens: dialog_tokens,
            share: share_of(dialog_tokens),
            delta_tokens: delta_of(dialog_tokens, prev_dialog),
            items: dialog_items,
        },
        ContextGroupDetailDto {
            key: "compaction_summary".to_owned(),
            label: "压缩摘要".to_owned(),
            tokens: summary_tokens,
            share: share_of(summary_tokens),
            delta_tokens: delta_of(summary_tokens, prev_summary),
            items: summary_items,
        },
    ];

    (groups, dna)
}

/// 纯内存单会话详情构建（支持指定 `leaf_id` 切换分支，默认使用标准压缩预留配置）。
#[allow(clippy::too_many_arguments)]
pub fn build_session_detail_from_manager(
    kit_root: &Path,
    runtime: &ModelRuntime,
    default_model_ref: (String, String),
    session_id: &str,
    title: &str,
    manager: &SessionManager,
    requested_leaf_id: Option<&str>,
    ledger: &[BillingLedgerEntry],
    tz_offset_minutes: Option<i32>,
) -> Result<ContextInsightsSessionDto, SessionPoolError> {
    build_session_detail_from_manager_with_reserve(
        kit_root,
        runtime,
        default_model_ref,
        session_id,
        title,
        manager,
        requested_leaf_id,
        ledger,
        tz_offset_minutes,
        CompactionSettings::default().reserve_tokens,
    )
}

/// 纯内存单会话详情构建（支持透传生效中的 `reserve_compact_tokens`）。
#[allow(clippy::too_many_arguments)]
pub fn build_session_detail_from_manager_with_reserve(
    kit_root: &Path,
    runtime: &ModelRuntime,
    default_model_ref: (String, String),
    session_id: &str,
    title: &str,
    manager: &SessionManager,
    requested_leaf_id: Option<&str>,
    ledger: &[BillingLedgerEntry],
    tz_offset_minutes: Option<i32>,
    reserve_compact_tokens: u64,
) -> Result<ContextInsightsSessionDto, SessionPoolError> {
    let cancel = CancellationToken::new();
    build_session_detail_from_manager_with_options(
        kit_root,
        runtime,
        default_model_ref,
        session_id,
        title,
        manager,
        requested_leaf_id,
        ledger,
        tz_offset_minutes,
        reserve_compact_tokens,
        None,
        None,
        &cancel,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_session_detail_from_manager_with_options(
    kit_root: &Path,
    runtime: &ModelRuntime,
    default_model_ref: (String, String),
    session_id: &str,
    title: &str,
    manager: &SessionManager,
    requested_leaf_id: Option<&str>,
    ledger: &[BillingLedgerEntry],
    tz_offset_minutes: Option<i32>,
    reserve_compact_tokens: u64,
    explicit_max_tokens: Option<u64>,
    thinking_budgets: Option<&ThinkingBudgets>,
    cancel: &CancellationToken,
) -> Result<ContextInsightsSessionDto, SessionPoolError> {
    if cancel.is_cancelled() {
        return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
    }
    let pricing = PricingCatalog::from_runtime(kit_root, runtime);
    let skills_root = kit_root.join("app").join("skills");
    let session_cwd_str = manager.get_cwd().trim();
    let session_cwd_opt = (!session_cwd_str.is_empty()).then(|| Path::new(session_cwd_str));
    let tz = resolve_tz(tz_offset_minutes);

    let all_entries = manager.get_entries();
    let by_id: BTreeMap<String, SessionEntry> = all_entries
        .iter()
        .map(|e| (e.id().to_owned(), e.clone()))
        .collect();
    let active_leaf = manager.get_leaf_id().map(str::to_owned);
    let target_leaf = match requested_leaf_id.filter(|s| !s.trim().is_empty()) {
        Some(lid) => {
            if by_id.contains_key(lid) {
                Some(lid.to_owned())
            } else {
                return Err(SessionPoolError::NotFound(
                    "指定的分支叶节点不存在".to_owned(),
                ));
            }
        }
        None => active_leaf.clone(),
    };

    let branch = manager.get_branch(target_leaf.as_deref());
    let mut projection =
        build_session_projection(&all_entries, Some(target_leaf.as_deref()), Some(&by_id));
    cst_kit::image_context::expand_image_env_contexts(&branch, &mut projection.messages);
    let expanded_messages = &projection.messages;

    let tree = manager.get_tree();
    let mut branches = Vec::new();
    // 始终按真实活动位置 `active_leaf` 标定 `is_active` 并补入非叶中间节点，避免切到其他叶后原位置从菜单消失（M1-P1-04）。
    collect_tree_leaves(&tree, active_leaf.as_deref(), &mut branches);
    if let Some(ref alid) = active_leaf
        && !branches.iter().any(|b| b.leaf_id == *alid)
        && let Some(entry) = by_id.get(alid)
    {
        let idx = branches.len() + 1;
        branches.push(SessionBranchOptionDto {
            leaf_id: alid.clone(),
            leaf_index: idx,
            label: "当前位置".to_owned(),
            updated_at: entry.timestamp().to_owned(),
            is_active: true,
        });
    }
    if let Some(ref tlid) = target_leaf
        && !branches.iter().any(|b| b.leaf_id == *tlid)
        && let Some(entry) = by_id.get(tlid)
    {
        let idx = branches.len() + 1;
        branches.push(SessionBranchOptionDto {
            leaf_id: tlid.clone(),
            leaf_index: idx,
            label: "查看位置".to_owned(),
            updated_at: entry.timestamp().to_owned(),
            is_active: active_leaf.as_deref() == Some(tlid.as_str()),
        });
    }

    let (provider, model_id) = projection
        .model
        .as_ref()
        .map(|m| (m.provider.clone(), m.model_id.clone()))
        .unwrap_or(default_model_ref);
    let model = explicit_model(runtime, &provider, &model_id);
    let effective_model = if is_virtual_model(&model) {
        find_latest_response(expanded_messages)
            .and_then(|reply| runtime.get_model(&reply.provider, &reply.model))
            .unwrap_or(model)
    } else {
        model
    };
    let window = effective_model.context_window;
    let latest_thinking = branch
        .iter()
        .rev()
        .find_map(|e| match e {
            SessionEntry::ThinkingLevelChange(t) => Some(t.thinking_level.clone()),
            SessionEntry::Message(m) => match &m.message {
                AgentMessage::Assistant(a) => a.thinking_level.map(|l| l.as_str().to_owned()),
                _ => None,
            },
            _ => None,
        })
        .unwrap_or_else(|| "off".to_owned());

    // 已按真实图片哈希展开围栏，传空映射禁用二次启发式推断，并校验真实技能根与会话工作目录（R1-P1-02 / R1-P2-02）。
    let empty_hooks = HashMap::new();
    let live = live_context_usage_for_branch_with_options(
        &projection,
        &branch,
        window,
        0,
        Some(&empty_hooks),
        Some(&skills_root),
        session_cwd_opt,
    );
    let cur_breakdown = compute_context_breakdown_with_options(
        expanded_messages,
        &branch,
        0,
        Some(&empty_hooks),
        Some(&skills_root),
        session_cwd_opt,
    );
    let (cur_tokens, ctx_window, ctx_percent) = match &live {
        Some(l) => (
            l.tokens,
            l.context_window,
            (l.percent * 10.0).round() / 10.0,
        ),
        None => (0, window, 0.0),
    };

    // 计算倒数第二轮之前的 breakdown，用于展示当前轮各组净变化 deltaTokens
    let prev_assistant_leaf = branch
        .iter()
        .rev()
        .filter_map(|e| match e {
            SessionEntry::Message(m) if matches!(m.message, AgentMessage::Assistant(_)) => {
                Some(e.id())
            }
            _ => None,
        })
        .nth(1);
    let prev_breakdown = prev_assistant_leaf.map(|lid| {
        let prev_branch = manager.get_branch(Some(lid));
        let prev_proj = build_session_projection(&all_entries, Some(Some(lid)), Some(&by_id));
        let mut prev_expanded = prev_proj.messages;
        cst_kit::image_context::expand_image_env_contexts(&prev_branch, &mut prev_expanded);
        compute_context_breakdown_with_options(
            &prev_expanded,
            &prev_branch,
            0,
            Some(&empty_hooks),
            Some(&skills_root),
            session_cwd_opt,
        )
    });

    let (breakdown_groups, dna) = build_context_groups_and_dna(
        expanded_messages,
        &branch,
        prev_breakdown.as_ref(),
        &cur_breakdown,
        &skills_root,
        session_cwd_opt,
        tz,
    );

    // 建立 tool_call_id -> ToolCall、ToolResultMessage 及单次特征缓存，避免子调用与工具表重复拼接整段工具输出（M3-P2-04）。
    let mut tool_calls_by_id: HashMap<&str, &ToolCall> = HashMap::new();
    let mut tool_results_by_id: HashMap<&str, &ToolResultMessage> = HashMap::new();
    for entry in &branch {
        if let SessionEntry::Message(m) = entry {
            match &m.message {
                AgentMessage::Assistant(a) => {
                    for b in &a.content {
                        if let ContentBlock::ToolCall(tc) = b {
                            tool_calls_by_id.insert(tc.id.as_str(), tc);
                        }
                    }
                }
                AgentMessage::ToolResult(tr) => {
                    tool_results_by_id.insert(tr.tool_call_id.as_str(), tr);
                }
                _ => {}
            }
        }
    }
    let mut tool_features_by_id: HashMap<&str, (Option<String>, cst_collect::ToolResultFeatures)> =
        HashMap::with_capacity(tool_results_by_id.len());
    for (&call_id, &tr) in &tool_results_by_id {
        let scope = tool_calls_by_id.get(call_id).and_then(|c| {
            let args_val = Value::Object(c.arguments.clone());
            cst_collect::normalize_tool_scope(&tr.tool_name, &args_val)
        });
        let text = tool_result_plain_text(tr);
        let features = cst_collect::extract_tool_result_features(
            &tr.tool_name,
            scope.as_deref(),
            tr.is_error,
            &text,
            tr.details.as_ref().unwrap_or(&Value::Null),
        );
        tool_features_by_id.insert(call_id, (scope, features));
    }

    let mut total_tokens = 0u64;
    let mut cache_read_sum = 0u64;
    let mut total_input_sum = 0u64;
    let mut tool_calls_count = 0u64;
    let mut cost_tracker = CostTracker::default();
    let mut time_acc = TimeAccumulator::default();
    let mut tool_acc = ToolAccumulator::default();
    let mut cstoa_used = false;
    let mut evolution = Vec::new();
    let mut steps = Vec::new();

    let mut prev_evo_tokens = 0u64;
    let mut running_est_tokens = 0u64;
    let mut running_est_dirty = false;
    let mut turn_number = 0usize;
    let mut prev_thinking: Option<String> = None;
    let mut prev_model_name: Option<String> = None;

    for (entry_idx, entry) in branch.iter().enumerate() {
        if entry_idx & 63 == 0 && cancel.is_cancelled() {
            return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
        }
        let entry_ms = entry_timestamp_ms(entry).unwrap_or(0);
        match entry {
            SessionEntry::Message(m) => {
                match &m.message {
                    AgentMessage::System(_) => {
                        running_est_dirty = true;
                    }
                    AgentMessage::Assistant(a) if is_unsent_assistant_message(a) => {
                        running_est_dirty = true;
                    }
                    _ => {
                        running_est_tokens =
                            running_est_tokens.saturating_add(estimate_tokens(&m.message));
                    }
                }
                match &m.message {
                    AgentMessage::User(_) => {
                        turn_number += 1;
                    }
                    AgentMessage::Assistant(a) => {
                        if a.provider == "cstoa" {
                            cstoa_used = true;
                        }
                        if !a.provider.is_empty() && !a.model.is_empty() {
                            prev_model_name = Some(format!("{}/{}", a.provider, a.model));
                        }
                        if let Some(level) = a.thinking_level {
                            prev_thinking = Some(level.as_str().to_owned());
                        }
                        let msg_tokens = effective_total_tokens(a);
                        let ctx_tok = calculate_context_tokens(&a.usage);
                        let is_valid =
                            !matches!(a.stop_reason, StopReason::Aborted | StopReason::Error);
                        if is_valid {
                            total_tokens = total_tokens.saturating_add(msg_tokens);
                            let total_in = a
                                .usage
                                .input
                                .saturating_add(a.usage.cache_read)
                                .saturating_add(a.usage.cache_write);
                            cache_read_sum = cache_read_sum.saturating_add(a.usage.cache_read);
                            total_input_sum = total_input_sum.saturating_add(total_in);
                            cost_tracker.record(&pricing, a);
                            time_acc.record_assistant(a);

                            // 仅在编辑/分支摘要/自定义消息/系统替换使增量估算失效时重算当步投影，兼顾 O(N) 与精确投影（R3-P1-04 / R3-P1-12）。
                            let after_tokens = if ctx_tok > 0 {
                                running_est_tokens = ctx_tok;
                                running_est_dirty = false;
                                ctx_tok
                            } else if running_est_dirty {
                                let mut step_proj = build_session_projection(
                                    &all_entries,
                                    Some(Some(m.id.as_str())),
                                    Some(&by_id),
                                );
                                let step_branch = manager.get_branch(Some(m.id.as_str()));
                                cst_kit::image_context::expand_image_env_contexts(
                                    &step_branch,
                                    &mut step_proj.messages,
                                );
                                let projected: u64 =
                                    step_proj.messages.iter().map(estimate_tokens).sum();
                                running_est_tokens = projected;
                                running_est_dirty = false;
                                projected
                            } else {
                                running_est_tokens
                            };
                            let delta = checked_signed_delta(after_tokens, prev_evo_tokens);
                            prev_evo_tokens = after_tokens;
                            evolution.push(EvolutionStepDto {
                                step_index: evolution.len() + 1,
                                entry_id: m.id.clone(),
                                kind: "turn".to_owned(),
                                turn_number: turn_number.max(1),
                                tokens_after: after_tokens,
                                delta_tokens: delta,
                                is_compaction: false,
                                compaction_before: None,
                                compaction_after: None,
                                compaction_duration_ms: None,
                                timestamp: m.timestamp.clone(),
                            });
                        }

                        // 收集此轮发起的工具子调用（复用单次预计算的特征，避免大工具输出重复分配）
                        let mut sub_calls = Vec::new();
                        for block in &a.content {
                            let ContentBlock::ToolCall(tc) = block else {
                                continue;
                            };
                            if let Some(&tr) = tool_results_by_id.get(tc.id.as_str()) {
                                let (scope, features) = tool_features_by_id
                                    .get(tc.id.as_str())
                                    .map(|(s, f)| (s.clone(), f.clone()))
                                    .unwrap_or_else(|| {
                                        let args_val = Value::Object(tc.arguments.clone());
                                        let s =
                                            cst_collect::normalize_tool_scope(&tc.name, &args_val);
                                        let text = tool_result_plain_text(tr);
                                        let f = cst_collect::extract_tool_result_features(
                                            &tr.tool_name,
                                            s.as_deref(),
                                            tr.is_error,
                                            &text,
                                            tr.details.as_ref().unwrap_or(&Value::Null),
                                        );
                                        (s, f)
                                    });
                                let (status, status_label, status_detail) = if tr.tool_name
                                    == "pwsh"
                                    && let Some(ek) = tr
                                        .details
                                        .as_ref()
                                        .and_then(|d| d.get("errorKind"))
                                        .and_then(Value::as_str)
                                {
                                    let rule = tr
                                        .details
                                        .as_ref()
                                        .and_then(|d| d.get("rule"))
                                        .and_then(Value::as_str);
                                    let detail = match rule {
                                        Some(r) => Some(format!("{ek} · rule {r}")),
                                        None => Some(ek.to_owned()),
                                    };
                                    (ek.to_owned(), pwsh_error_label(ek).to_owned(), detail)
                                } else if tr.is_error {
                                    ("error".to_owned(), "失败".to_owned(), None)
                                } else if features.is_degraded {
                                    ("degraded".to_owned(), "降级".to_owned(), None)
                                } else if features.is_truncated {
                                    ("truncated".to_owned(), "截断".to_owned(), None)
                                } else {
                                    ("ok".to_owned(), "成功".to_owned(), None)
                                };
                                let nested_dtos = extract_nested_calls_for_tool_result(tr);
                                sub_calls.push(StepSubCallDto {
                                    name: tc.name.clone(),
                                    scope,
                                    status,
                                    status_label,
                                    status_detail,
                                    duration_ms: effective_tool_duration_ms(tr),
                                    result_bytes: features.result_bytes,
                                    nested_calls: nested_dtos,
                                });
                            } else {
                                let args_val = Value::Object(tc.arguments.clone());
                                let scope = cst_collect::normalize_tool_scope(&tc.name, &args_val);
                                sub_calls.push(StepSubCallDto {
                                    name: tc.name.clone(),
                                    scope,
                                    status: "pending".to_owned(),
                                    status_label: "进行中".to_owned(),
                                    status_detail: None,
                                    duration_ms: None,
                                    result_bytes: 0,
                                    nested_calls: Vec::new(),
                                });
                            }
                        }

                        let (st, st_lbl) = stop_reason_label(a.stop_reason);
                        // 若该轮包含被 pwsh 拦截的子调用，在步骤状态摘要中透出拦截细节
                        let blocked_sub = sub_calls.iter().find(|s| s.status == "blocked");
                        let (final_st, final_lbl, final_detail) = if let Some(b) = blocked_sub {
                            (
                                b.status.clone(),
                                b.status_label.clone(),
                                b.status_detail.clone(),
                            )
                        } else {
                            (
                                st.to_owned(),
                                st_lbl.to_owned(),
                                a.error_message.as_deref().map(sanitize_error_detail),
                            )
                        };

                        let has_anomaly = matches!(
                            a.stop_reason,
                            StopReason::Length | StopReason::Error | StopReason::Aborted
                        ) || sub_calls.iter().any(|s| s.status != "ok");
                        let title_text = if !sub_calls.is_empty() {
                            let names: Vec<&str> =
                                sub_calls.iter().map(|s| s.name.as_str()).collect();
                            format!("{} · {}", a.model, names.join(", "))
                        } else {
                            let preview = truncate_preview(&a.text(), 48);
                            if preview.is_empty() {
                                a.model.clone()
                            } else {
                                format!("{} · {preview}", a.model)
                            }
                        };
                        let step_total_in = a
                            .usage
                            .input
                            .saturating_add(a.usage.cache_read)
                            .saturating_add(a.usage.cache_write);
                        steps.push(SessionStepRecordDto {
                            step_number: steps.len() + 1,
                            entry_id: m.id.clone(),
                            kind: "request".to_owned(),
                            category: if has_anomaly {
                                "anomaly".to_owned()
                            } else {
                                "request".to_owned()
                            },
                            title: title_text,
                            status: final_st,
                            status_label: final_lbl,
                            status_detail: final_detail,
                            timestamp: m.timestamp.clone(),
                            duration_ms: a.duration_ms,
                            ttft_ms: a.ttft_ms,
                            thinking_ms: a.thinking_ms,
                            reply_ms: a.reply_ms,
                            tool_args_ms: a.tool_args_ms,
                            context_tokens: (ctx_tok > 0).then_some(ctx_tok),
                            input_tokens: Some(a.usage.input),
                            output_tokens: Some(a.usage.output),
                            cache_read_tokens: Some(a.usage.cache_read),
                            cache_write_tokens: Some(a.usage.cache_write),
                            total_input_tokens: Some(step_total_in),
                            cache_hit_rate: (step_total_in > 0)
                                .then(|| a.usage.cache_read as f64 / step_total_in as f64),
                            sub_calls,
                        });
                    }
                    AgentMessage::ToolResult(tr) => {
                        tool_calls_count = tool_calls_count.saturating_add(1);
                        let dur_ms = effective_tool_duration_ms(tr);
                        time_acc.record_tool_exec(dur_ms);
                        let (result_bytes, is_degraded, is_truncated) = tool_features_by_id
                            .get(tr.tool_call_id.as_str())
                            .map(|(_, f)| (f.result_bytes, f.is_degraded, f.is_truncated))
                            .unwrap_or_else(|| {
                                let call = tool_calls_by_id.get(tr.tool_call_id.as_str()).copied();
                                let args_val = call
                                    .map(|c| Value::Object(c.arguments.clone()))
                                    .unwrap_or(Value::Null);
                                let scope =
                                    cst_collect::normalize_tool_scope(&tr.tool_name, &args_val);
                                let text = tool_result_plain_text(tr);
                                let f = cst_collect::extract_tool_result_features(
                                    &tr.tool_name,
                                    scope.as_deref(),
                                    tr.is_error,
                                    &text,
                                    tr.details.as_ref().unwrap_or(&Value::Null),
                                );
                                (f.result_bytes, f.is_degraded, f.is_truncated)
                            });
                        tool_acc.record(
                            &tr.tool_name,
                            dur_ms.unwrap_or(0),
                            result_bytes,
                            tr.is_error,
                            is_degraded,
                            is_truncated,
                            entry_ms,
                        );
                    }
                    _ => {}
                }
            }
            SessionEntry::Compaction(c) => {
                let after_tokens = c.tokens_after.unwrap_or_else(|| {
                    let step_proj = build_session_projection(
                        &all_entries,
                        Some(Some(c.id.as_str())),
                        Some(&by_id),
                    );
                    step_proj.messages.iter().map(estimate_tokens).sum()
                });
                let before_tokens = if c.tokens_before > 0 {
                    c.tokens_before
                } else {
                    prev_evo_tokens
                };
                let delta = checked_signed_delta(after_tokens, before_tokens);
                prev_evo_tokens = after_tokens;
                running_est_tokens = after_tokens;
                running_est_dirty = false;
                evolution.push(EvolutionStepDto {
                    step_index: evolution.len() + 1,
                    entry_id: c.id.clone(),
                    kind: "compaction".to_owned(),
                    turn_number: turn_number.max(1),
                    tokens_after: after_tokens,
                    delta_tokens: delta,
                    is_compaction: true,
                    compaction_before: Some(before_tokens),
                    compaction_after: Some(after_tokens),
                    compaction_duration_ms: c.duration_ms,
                    timestamp: c.timestamp.clone(),
                });
                steps.push(SessionStepRecordDto {
                    step_number: steps.len() + 1,
                    entry_id: c.id.clone(),
                    kind: "compaction".to_owned(),
                    category: "compaction".to_owned(),
                    title: format!(
                        "上下文压缩（{} → {}）",
                        format_compact_tokens(before_tokens),
                        format_compact_tokens(after_tokens)
                    ),
                    status: "compaction".to_owned(),
                    status_label: "压缩".to_owned(),
                    status_detail: Some(format!(
                        "回收 {}",
                        format_compact_tokens(before_tokens.saturating_sub(after_tokens))
                    )),
                    timestamp: c.timestamp.clone(),
                    duration_ms: c.duration_ms,
                    ttft_ms: None,
                    thinking_ms: None,
                    reply_ms: None,
                    tool_args_ms: None,
                    context_tokens: Some(after_tokens),
                    input_tokens: None,
                    output_tokens: None,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    total_input_tokens: None,
                    cache_hit_rate: None,
                    sub_calls: Vec::new(),
                });
            }
            SessionEntry::BranchSummary(bs) => {
                running_est_dirty = true;
                steps.push(SessionStepRecordDto {
                    step_number: steps.len() + 1,
                    entry_id: bs.id.clone(),
                    kind: "branch_summary".to_owned(),
                    category: "event".to_owned(),
                    title: truncate_preview(&bs.summary, 48),
                    status: "branch_summary".to_owned(),
                    status_label: "分支摘要".to_owned(),
                    status_detail: None,
                    timestamp: bs.timestamp.clone(),
                    duration_ms: None,
                    ttft_ms: None,
                    thinking_ms: None,
                    reply_ms: None,
                    tool_args_ms: None,
                    context_tokens: None,
                    input_tokens: None,
                    output_tokens: None,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    total_input_tokens: None,
                    cache_hit_rate: None,
                    sub_calls: Vec::new(),
                });
            }
            SessionEntry::ContextEdit(ce) => {
                running_est_dirty = true;
                steps.push(SessionStepRecordDto {
                    step_number: steps.len() + 1,
                    entry_id: ce.id.clone(),
                    kind: "context_edit".to_owned(),
                    category: "event".to_owned(),
                    title: format!("编辑条目 {}", ce.target_id),
                    status: "context_edit".to_owned(),
                    status_label: "上下文编辑".to_owned(),
                    status_detail: None,
                    timestamp: ce.timestamp.clone(),
                    duration_ms: None,
                    ttft_ms: None,
                    thinking_ms: None,
                    reply_ms: None,
                    tool_args_ms: None,
                    context_tokens: None,
                    input_tokens: None,
                    output_tokens: None,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    total_input_tokens: None,
                    cache_hit_rate: None,
                    sub_calls: Vec::new(),
                });
            }
            SessionEntry::ModelChange(mc) => {
                let next_name = format!("{}/{}", mc.provider, mc.model_id);
                let detail = Some(match &prev_model_name {
                    Some(prev) => format!("{prev} → {next_name}"),
                    None => next_name.clone(),
                });
                prev_model_name = Some(next_name.clone());
                steps.push(SessionStepRecordDto {
                    step_number: steps.len() + 1,
                    entry_id: mc.id.clone(),
                    kind: "model_change".to_owned(),
                    category: "event".to_owned(),
                    title: format!("切换模型 {next_name}"),
                    status: "model_change".to_owned(),
                    status_label: "切模型".to_owned(),
                    status_detail: detail,
                    timestamp: mc.timestamp.clone(),
                    duration_ms: None,
                    ttft_ms: None,
                    thinking_ms: None,
                    reply_ms: None,
                    tool_args_ms: None,
                    context_tokens: None,
                    input_tokens: None,
                    output_tokens: None,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    total_input_tokens: None,
                    cache_hit_rate: None,
                    sub_calls: Vec::new(),
                });
            }
            SessionEntry::ThinkingLevelChange(tc) => {
                let detail = Some(match &prev_thinking {
                    Some(prev) => format!("{prev} → {}", tc.thinking_level),
                    None => tc.thinking_level.clone(),
                });
                prev_thinking = Some(tc.thinking_level.clone());
                steps.push(SessionStepRecordDto {
                    step_number: steps.len() + 1,
                    entry_id: tc.id.clone(),
                    kind: "thinking_level_change".to_owned(),
                    category: "event".to_owned(),
                    title: format!("切换思考档位 {}", tc.thinking_level),
                    status: "thinking_level_change".to_owned(),
                    status_label: "切档位".to_owned(),
                    status_detail: detail,
                    timestamp: tc.timestamp.clone(),
                    duration_ms: None,
                    ttft_ms: None,
                    thinking_ms: None,
                    reply_ms: None,
                    tool_args_ms: None,
                    context_tokens: None,
                    input_tokens: None,
                    output_tokens: None,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    total_input_tokens: None,
                    cache_hit_rate: None,
                    sub_calls: Vec::new(),
                });
            }
            SessionEntry::CustomMessage(cm) if cm.custom_type == RUNBOOK_EXEC_CUSTOM_TYPE => {
                running_est_dirty = true;
                let status_raw = cm
                    .details
                    .as_ref()
                    .and_then(|d| d.get("status"))
                    .and_then(Value::as_str)
                    .unwrap_or("succeeded");
                let cmd = cm
                    .details
                    .as_ref()
                    .and_then(|d| d.get("command"))
                    .and_then(Value::as_str)
                    .unwrap_or("runbook");
                let dur = cm
                    .details
                    .as_ref()
                    .and_then(|d| d.get("durationMs"))
                    .and_then(Value::as_u64);
                steps.push(SessionStepRecordDto {
                    step_number: steps.len() + 1,
                    entry_id: cm.id.clone(),
                    kind: "runbook_exec".to_owned(),
                    category: "event".to_owned(),
                    title: format!("Runbook · {}", truncate_preview(cmd, 48)),
                    status: status_raw.to_owned(),
                    status_label: runbook_status_label(status_raw).to_owned(),
                    status_detail: None,
                    timestamp: cm.timestamp.clone(),
                    duration_ms: dur,
                    ttft_ms: None,
                    thinking_ms: None,
                    reply_ms: None,
                    tool_args_ms: None,
                    context_tokens: None,
                    input_tokens: None,
                    output_tokens: None,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    total_input_tokens: None,
                    cache_hit_rate: None,
                    sub_calls: Vec::new(),
                });
            }
            SessionEntry::CustomMessage(_) => {
                running_est_dirty = true;
            }
            SessionEntry::Custom(c) if c.custom_type == IMAGE_ENV_CONTEXT_CUSTOM_TYPE => {
                running_est_dirty = true;
            }
            _ => {}
        }
    }

    // 单会话 CSTOA 积分汇总
    let mut cstoa_points = 0u64;
    for entry in ledger {
        if entry.session_id == session_id {
            cstoa_used = true;
            if let Some(pts) = entry.quota_points {
                cstoa_points = cstoa_points.saturating_add(pts);
            }
        }
    }

    let time_breakdown = time_acc.finish();
    let reserve_output_tokens = compute_reserve_output_tokens(
        &effective_model,
        &latest_thinking,
        expanded_messages,
        explicit_max_tokens,
        thinking_budgets,
    );

    Ok(ContextInsightsSessionDto {
        session_id: session_id.to_owned(),
        title: title.to_owned(),
        leaf_id: target_leaf,
        branches,
        provider,
        model: model_id,
        thinking_level: latest_thinking,
        capacity: SessionCapacityDto {
            current_tokens: cur_tokens,
            context_window: ctx_window,
            percent: ctx_percent,
            reserve_compact_tokens,
            reserve_output_tokens,
            breakdown: cur_breakdown,
        },
        kpi: SessionDetailKpiDto {
            total_tokens,
            cache_hit_rate: (total_input_sum > 0)
                .then(|| cache_read_sum as f64 / total_input_sum as f64),
            active_duration_ms: time_breakdown.total_ms,
            tool_calls: tool_calls_count,
            api_cost: cost_tracker.finish(),
        },
        cstoa: SessionCstoaDto {
            used: cstoa_used,
            total_points: cstoa_points,
        },
        evolution,
        breakdown_groups,
        dna,
        time_breakdown,
        steps,
        tools: tool_acc.finish(tz),
    })
}

fn format_compact_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.2}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.1}k", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

/// 锁内最小快照结构：仅在会话互斥锁内拷贝轻量字段，退出锁后再构造只读 `SessionManager` 索引（M3-P1-03）。
struct RawSessionSnapshot {
    cwd: String,
    header: Option<SessionHeader>,
    entries: Vec<SessionEntry>,
    active_leaf: Option<String>,
}

impl RawSessionSnapshot {
    fn capture(sm: &SessionManager) -> Self {
        Self {
            cwd: sm.get_cwd().to_owned(),
            header: sm.get_header().cloned(),
            entries: sm.get_entries(),
            active_leaf: sm.get_leaf_id().map(str::to_owned),
        }
    }

    fn into_manager(self) -> Result<SessionManager, SessionPoolError> {
        let mut file_entries = Vec::with_capacity(self.entries.len() + 1);
        if let Some(h) = self.header {
            file_entries.push(FileEntry::Session(h));
        }
        for e in self.entries {
            file_entries.push(FileEntry::Entry(e));
        }
        let mut copy = SessionManager::in_memory(self.cwd, None, Some(file_entries))
            .map_err(|e| SessionPoolError::Conflict(e.to_string()))?;
        match self.active_leaf {
            Some(lid) => {
                copy.branch(&lid)
                    .map_err(|e| SessionPoolError::Conflict(e.to_string()))?;
            }
            None => copy.reset_leaf(),
        }
        Ok(copy)
    }
}

fn derive_session_title(manager: &SessionManager) -> String {
    if let Some(name) = manager.get_session_name()
        && !name.trim().is_empty()
    {
        return name.trim().to_owned();
    }
    for entry in manager.get_entries() {
        if let SessionEntry::Message(m) = entry
            && let AgentMessage::User(u) = m.message
        {
            let raw = match u.content {
                UserContent::Text(t) => t,
                UserContent::Blocks(blocks) => blocks
                    .into_iter()
                    .filter_map(|b| match b {
                        UserContentBlock::Text(t) => Some(t.text),
                        UserContentBlock::Image(_) => None,
                    })
                    .collect::<Vec<_>>()
                    .join(" "),
            };
            let normalized = super::normalize_session_title_source(&raw);
            if !normalized.is_empty() {
                return normalized;
            }
        }
    }
    "新对话".to_owned()
}

fn derive_updated_at(manager: &SessionManager, path: Option<&Path>) -> (String, u64) {
    if let Some(ts) = manager.get_leaf_entry().map(|e| e.timestamp().to_owned())
        && let Some(ms) = parse_iso_timestamp_ms(&ts)
    {
        return (ts, ms);
    }
    if let Some(last) = manager.get_entries().last() {
        let ts = last.timestamp().to_owned();
        if let Some(ms) = parse_iso_timestamp_ms(&ts) {
            return (ts, ms);
        }
    }
    if let Some(p) = path
        && let Ok(meta) = fs::metadata(p)
        && let Ok(modified) = meta.modified()
        && let Ok(dur) = modified.duration_since(std::time::UNIX_EPOCH)
    {
        let ms = dur.as_millis() as u64;
        return (pi_session::format_iso_timestamp(ms), ms);
    }
    let now = pi_ai::now_ms();
    (pi_session::format_iso_timestamp(now), now)
}

impl SessionPool {
    /// 读取全局上下文洞察（概览 + 构成与工具），按本地自然日区间聚合。
    pub async fn read_insights_overview(
        &self,
        query: InsightsOverviewQuery,
        cancel: CancellationToken,
    ) -> Result<ContextInsightsOverviewDto, SessionPoolError> {
        let kit = self.host.kit();
        let kit_root = kit.root().to_owned();
        let data_dir = kit.data_dir().to_owned();

        // 仅在 slots 锁内克隆轻量句柄，快照、读取与聚合全部放入阻塞池并逐会话流式释放内存（R3-P1-04）。
        let slot_handles: Vec<(String, std::sync::Arc<super::slot::SessionSlot>)> = {
            let slots = self.slots.lock().await;
            slots
                .iter()
                .map(|(id, slot)| (id.clone(), slot.clone()))
                .collect()
        };

        let loaded_ids: BTreeSet<String> = slot_handles.iter().map(|(id, _)| id.clone()).collect();
        let deleted_check = self.clone();
        let runtime = self.host.auth().runtime().clone();
        let default_ref = default_model_reference(&self.settings_manager());
        let cancel_scan = cancel.clone();

        let mut overview = tokio::task::spawn_blocking(move || -> Result<_, SessionPoolError> {
            let Some(ledger) = read_billing_ledger_cancellable(&data_dir, &cancel_scan) else {
                return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
            };
            let mut acc =
                OverviewAccumulator::new(&kit_root, &runtime, default_ref, &ledger, &query, None);

            // 先统一建立磁盘唯一会话与重名会话集合，确保已加载槽位遇到磁盘重名 ID 时同样被拒绝（R3-P0-02）。
            let (unique_saved, duplicate_ids) =
                super::usage::scan_saved_session_paths_safe(&kit_root, &data_dir, &cancel_scan)?;

            for (id, slot) in slot_handles {
                if cancel_scan.is_cancelled() {
                    return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
                }
                if duplicate_ids.contains(&id) {
                    continue;
                }
                if deleted_check.is_deleted_sync(&id)? {
                    continue;
                }
                let raw_snap = slot
                    .session()
                    .with_session_manager(RawSessionSnapshot::capture);
                let Ok(sm) = raw_snap.into_manager() else {
                    continue;
                };
                let title = derive_session_title(&sm);
                let (updated_at, updated_at_ms) = derive_updated_at(&sm, None);
                let transcript = LoadedSessionTranscript {
                    id,
                    title,
                    updated_at,
                    updated_at_ms,
                    manager: sm,
                };
                acc.ingest_session(&transcript, &cancel_scan)?;
            }

            for (id, path) in unique_saved {
                if loaded_ids.contains(&id) {
                    continue;
                }
                if cancel_scan.is_cancelled() {
                    return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
                }
                if deleted_check.is_deleted_sync(&id)? {
                    continue;
                }
                let Some(sm) = super::usage::load_saved_manager_from_path_safe(
                    &kit_root,
                    &data_dir,
                    &id,
                    &path,
                    &cancel_scan,
                )?
                else {
                    continue;
                };
                let title = derive_session_title(&sm);
                let (updated_at, updated_at_ms) = derive_updated_at(&sm, Some(&path));
                let transcript = LoadedSessionTranscript {
                    id,
                    title,
                    updated_at,
                    updated_at_ms,
                    manager: sm,
                };
                acc.ingest_session(&transcript, &cancel_scan)?;
            }

            Ok(acc.finish(None))
        })
        .await
        .map_err(|_| SessionPoolError::Conflict("上下文洞察聚合任务异常退出".to_owned()))??;

        // 仅在区间内确实使用过 CSTOA 且处于在线模式时才请求余额，避免无使用区间平白耗时 1.5s（R4-P1-02）。
        let is_offline = std::env::var("CST_OFFLINE")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        if overview.cstoa.used_in_range && !is_offline && !cancel.is_cancelled() {
            let auth = self.host.auth().clone();
            let sub_cancel = cancel.child_token();
            let res = tokio::time::timeout(
                Duration::from_millis(1500),
                auth.account_snapshot(sub_cancel),
            )
            .await;
            overview.cstoa.balance = res
                .ok()
                .and_then(Result::ok)
                .and_then(|snap| snap.pointer("/quota/balance").and_then(Value::as_u64));
        }

        Ok(overview)
    }

    /// 读取单会话上下文洞察明细（含分支切换、逐步演进、7 组构成、DNA 平铺、6 段耗时、逐轮记录与工具表）。
    pub async fn read_insights_session(
        &self,
        session_id: &str,
        leaf_id: Option<&str>,
        tz_offset_minutes: Option<i32>,
        cancel: CancellationToken,
    ) -> Result<ContextInsightsSessionDto, SessionPoolError> {
        let kit = self.host.kit();
        let kit_root = kit.root().to_owned();
        let data_dir = kit.data_dir().to_owned();
        let runtime = self.host.auth().runtime().clone();
        let default_ref = default_model_reference(&self.settings_manager());
        let reserve_compact_tokens = self
            .settings_manager()
            .get_compaction_settings()
            .reserve_tokens;

        // 仅在异步线程短暂获取加载锁与槽位句柄，把墓碑文件、未落盘快照与磁盘读取全部下沉到阻塞池（M3-P2-02）。
        let loaded_slot = {
            let _loading = self.load_locks.lock(session_id).await;
            self.slots.lock().await.get(session_id).cloned()
        };

        let pool = self.clone();
        let sid = session_id.to_owned();
        let leaf_owned = leaf_id.map(str::to_owned);

        tokio::task::spawn_blocking(move || -> Result<_, SessionPoolError> {
            if cancel.is_cancelled() {
                return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
            }
            if pool.is_deleted_sync(&sid)? {
                return Err(SessionPoolError::NotFound("会话不存在".to_owned()));
            }
            let (manager, explicit_max_tokens, thinking_budgets) = match loaded_slot {
                Some(slot) => {
                    if super::usage::is_duplicate_saved_session_id_safe(
                        &kit_root, &data_dir, &sid, &cancel,
                    )? {
                        return Err(SessionPoolError::NotFound(
                            "会话不存在或 ID 不唯一".to_owned(),
                        ));
                    }
                    let explicit_max = slot.session().agent().max_tokens();
                    let budgets = slot.session().agent().thinking_budgets();
                    // 仅在锁内提取轻量条目快照，退出锁后再建只读索引（M3-P1-03）。
                    let raw_snap = slot
                        .session()
                        .with_session_manager(RawSessionSnapshot::capture);
                    let sm = raw_snap.into_manager()?;
                    (sm, explicit_max, budgets)
                }
                None => match super::usage::read_saved_manager_with_cancel(
                    &kit_root, &data_dir, &sid, &cancel,
                )? {
                    Some(sm) => (sm, None, None),
                    None => {
                        if let Some(unflushed) = pool.read_unflushed_sync(&sid) {
                            let sm = SessionManager::in_memory(unflushed.cwd, None, None)
                                .map_err(|e| SessionPoolError::Conflict(e.to_string()))?;
                            (sm, None, None)
                        } else {
                            return Err(SessionPoolError::NotFound("会话不存在".to_owned()));
                        }
                    }
                },
            };

            let Some(ledger) = read_billing_ledger_cancellable(&data_dir, &cancel) else {
                return Err(SessionPoolError::Conflict("请求已取消".to_owned()));
            };
            let title = derive_session_title(&manager);
            build_session_detail_from_manager_with_options(
                &kit_root,
                &runtime,
                default_ref,
                &sid,
                &title,
                &manager,
                leaf_owned.as_deref(),
                &ledger,
                tz_offset_minutes,
                reserve_compact_tokens,
                explicit_max_tokens,
                thinking_budgets.as_ref(),
                &cancel,
            )
        })
        .await
        .map_err(|_| SessionPoolError::Conflict("读取会话洞察任务异常退出".to_owned()))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_ai::{SystemContent, TextContent, UserMessage};

    async fn make_test_runtime() -> ModelRuntime {
        ModelRuntime::create(pi_runtime::CreateModelRuntimeOptions {
            include_builtins: Some(false),
            refresh_on_create: Some(false),
            ..Default::default()
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    fn make_assistant(
        provider: &str,
        model: &str,
        ts: u64,
        input: u64,
        output: u64,
        cache_read: u64,
        cost_total: f64,
        stop_reason: StopReason,
    ) -> AssistantMessage {
        let mut msg = pi_ai::faux::faux_assistant_message(
            vec![ContentBlock::Text(TextContent::new("ok"))],
            Some(stop_reason),
        );
        msg.provider = provider.to_owned();
        msg.model = model.to_owned();
        msg.timestamp = ts;
        msg.duration_ms = Some(1000);
        msg.ttft_ms = Some(200);
        msg.thinking_ms = Some(100);
        msg.reply_ms = Some(500);
        msg.tool_args_ms = Some(0);
        msg.usage.input = input;
        msg.usage.output = output;
        msg.usage.cache_read = cache_read;
        msg.usage.total_tokens = input + output + cache_read;
        msg.usage.cost.total = cost_total;
        msg
    }

    #[tokio::test]
    async fn overview_filters_by_local_date_splits_currency_and_hides_zero_cstoa() {
        let runtime = make_test_runtime().await;
        let mut sm = SessionManager::in_memory("/tmp".to_owned(), None, None).unwrap();
        // 2026-12-20T18:00:00Z -> UTC+8 = 2026-12-21 02:00:00
        let ts_day2 = chrono::DateTime::parse_from_rfc3339("2026-12-20T18:00:00Z")
            .unwrap()
            .timestamp_millis() as u64;
        // 2026-12-20T10:00:00Z -> UTC+8 = 2026-12-20 18:00:00
        let ts_day1 = chrono::DateTime::parse_from_rfc3339("2026-12-20T10:00:00Z")
            .unwrap()
            .timestamp_millis() as u64;

        sm.append_message(AgentMessage::User(UserMessage {
            content: UserContent::Text("第一天".to_owned()),
            timestamp: ts_day1,
        }))
        .unwrap();
        sm.append_message(AgentMessage::Assistant(make_assistant(
            "deepseek",
            "deepseek-flash",
            ts_day1 + 500,
            1000,
            200,
            3000,
            0.12,
            StopReason::Stop,
        )))
        .unwrap();
        sm.append_message(AgentMessage::User(UserMessage {
            content: UserContent::Text("第二天".to_owned()),
            timestamp: ts_day2,
        }))
        .unwrap();
        sm.append_message(AgentMessage::Assistant(make_assistant(
            "openai",
            "gpt-5",
            ts_day2 + 500,
            2000,
            400,
            0,
            0.45,
            StopReason::Stop,
        )))
        .unwrap();

        let transcript = LoadedSessionTranscript {
            id: "s-tz".to_owned(),
            title: "时区边界测试".to_owned(),
            updated_at: "2026-12-20T18:00:01Z".to_owned(),
            updated_at_ms: ts_day2 + 500,
            manager: sm,
        };

        // 查 UTC+8 的 2026-12-21，只应命中 openai 那条，且零 cstoa 使用
        let overview = build_overview_from_transcripts(
            Path::new("."),
            &runtime,
            ("deepseek".to_owned(), "deepseek-flash".to_owned()),
            &[transcript],
            &[],
            &InsightsOverviewQuery {
                date: Some("2026-12-21".to_owned()),
                tz_offset_minutes: Some(480),
                ..Default::default()
            },
            None,
            Some(NaiveDate::from_ymd_opt(2026, 12, 21).unwrap()),
        );

        assert_eq!(overview.range.session_count, 1);
        assert_eq!(overview.kpi.total_tokens, 2400);
        assert_eq!(overview.kpi.api_cost.usd, 0.45);
        assert_eq!(overview.kpi.api_cost.cny, 0.0);
        assert!(!overview.cstoa.used_in_range);
        assert!(overview.cstoa.balance.is_none());
        assert_eq!(overview.activity_heatmap.len(), 182);
    }

    #[tokio::test]
    async fn session_detail_builds_evolution_delta_oicek_dna_and_offline_cstoa() {
        let runtime = make_test_runtime().await;
        let mut sm = SessionManager::in_memory("/tmp".to_owned(), None, None).unwrap();
        let mut sections = BTreeMap::new();
        sections.insert("preamble".to_owned(), Some("You are CST Pilot.".to_owned()));
        sections.insert(
            "skills".to_owned(),
            Some("<skills>disk</skills>".to_owned()),
        );
        sections.insert("cwd".to_owned(), Some("<cwd>/tmp</cwd>".to_owned()));
        sm.append_message(AgentMessage::System(pi_ai::SystemMessage {
            content: SystemContent::Text(String::new()),
            sections: Some(sections),
            tools_added: None,
            tools_removed: None,
            timestamp: 1,
        }))
        .unwrap();
        let u1 = sm
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Text("检查系统".to_owned()),
                timestamp: 1000,
            }))
            .unwrap();
        sm.append_thinking_level_change("high").unwrap();
        sm.append_message(AgentMessage::Assistant(make_assistant(
            "cstoa",
            "k3-256k",
            2000,
            8_000,
            500,
            12_000,
            0.30,
            StopReason::Stop,
        )))
        .unwrap();
        sm.append_compaction_with_metrics(
            "压缩总结",
            Some(u1),
            20_500,
            Some(4_200),
            Some(620),
            Some("threshold".to_owned()),
            None,
            Some(false),
            None,
        )
        .unwrap();

        let ledger = vec![BillingLedgerEntry {
            session_id: "s-detail".to_owned(),
            request_id: "req-1".to_owned(),
            model: Some("k3-256k".to_owned()),
            timestamp: Some(2000),
            quota_points: Some(680),
            model_authoritative: true,
            timestamp_authoritative: true,
        }];

        let detail = build_session_detail_from_manager(
            Path::new("."),
            &runtime,
            ("cstoa".to_owned(), "k3-256k".to_owned()),
            "s-detail",
            "排查系统",
            &sm,
            None,
            &ledger,
            Some(480),
        )
        .unwrap();

        assert!(detail.cstoa.used);
        assert_eq!(detail.cstoa.total_points, 680);
        assert_eq!(detail.evolution.len(), 2);
        assert!(detail.evolution[1].is_compaction);
        assert!(detail.evolution[1].delta_tokens < 0);
        assert_eq!(detail.evolution[1].compaction_duration_ms, Some(620));
        // 系统提示词 OICeK 3 段
        let sys_group = detail
            .breakdown_groups
            .iter()
            .find(|g| g.key == "system")
            .unwrap();
        assert_eq!(sys_group.items.len(), 3);
        assert_eq!(sys_group.items[1].label, "+ skills");
        // DNA 序列非空且全部标记 estimated
        assert!(!detail.dna.is_empty());
        assert!(detail.dna.iter().all(|d| d.estimated));
        // 首次切档位无历史依据时不虚构旧值（R3-P2-03）
        let think_step = detail
            .steps
            .iter()
            .find(|s| s.kind == "thinking_level_change")
            .unwrap();
        assert_eq!(think_step.status_label, "切档位");
        assert_eq!(think_step.status_detail.as_deref(), Some("high"));
    }

    #[test]
    fn deep_linear_session_tree_does_not_overflow_2mib_stack() {
        // R3-P0-01: 5,000-depth linear session tree must traverse iteratively without stack overflow.
        let handle = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let mut sm = SessionManager::in_memory("/tmp".to_owned(), None, None).unwrap();
                for i in 0..5_000u64 {
                    sm.append_message(AgentMessage::User(UserMessage {
                        content: UserContent::Text(format!("m{i}")),
                        timestamp: 1_765_000_000_000 + i * 10,
                    }))
                    .unwrap();
                }
                let tree = sm.get_tree();
                let mut leaves = Vec::new();
                collect_tree_leaves(&tree, sm.get_leaf_id(), &mut leaves);
                assert_eq!(leaves.len(), 1);
                assert!(leaves[0].is_active);
            })
            .unwrap();
        handle.join().unwrap();
    }

    #[test]
    fn cross_currency_model_fallback_is_blocked_and_credentials_are_redacted() {
        // R3-P0-03: USD model price must never be applied to a CNY provider with the same model ID.
        let usd_model = pi_ai::Model {
            id: "shared-model".to_owned(),
            name: "Shared".to_owned(),
            api: "openai-completions".to_owned(),
            provider: "openai".to_owned(),
            base_url: "https://api.openai.com/v1".to_owned(),
            reasoning: false,
            input: vec![],
            input_limits: None,
            cost: pi_ai::ModelCost {
                input: 10.0,
                output: 30.0,
                cache_read: 0.0,
                cache_write: 0.0,
                tiers: None,
            },
            headers: None,
            model_type: None,
            thinking_level_map: None,
            prompt_cache: None,
            context_window: 128_000,
            max_tokens: 4096,
            sampling_params: None,
            sampling_params_by_thinking_level: None,
            compat: None,
            rank: None,
            label: None,
        };
        let mut models_by_key = HashMap::new();
        let mut models_by_id_currency = HashMap::new();
        models_by_key.insert(
            ("openai".to_owned(), "shared-model".to_owned()),
            usd_model.clone(),
        );
        models_by_id_currency.insert(("shared-model".to_owned(), "USD"), usd_model);
        let catalog = PricingCatalog {
            currency_map: None,
            models_by_key,
            models_by_id_currency,
        };
        let cny_msg = make_assistant(
            "deepseek",
            "shared-model",
            1_765_000_000_000,
            1000,
            500,
            0,
            0.0,
            StopReason::Stop,
        );
        let (currency, cost) = catalog.cost_for_assistant(&cny_msg);
        assert_eq!(currency, "CNY");
        assert_eq!(cost, None, "CNY provider must not borrow USD model pricing");

        // R3-P1-08: Error detail redacts Bearer tokens and API keys before truncation.
        let redacted = sanitize_error_detail(
            "HTTP 401 Authorization: Bearer sk-secret-abcdef1234567890 failed",
        );
        assert!(!redacted.contains("sk-secret"));
        assert!(redacted.contains("[REDACTED]"));
    }

    #[tokio::test]
    async fn manual_compaction_excluded_from_auto_compactions_and_dna_preserves_block_order() {
        let runtime = make_test_runtime().await;
        let mut sm = SessionManager::in_memory("/tmp".to_owned(), None, None).unwrap();
        let u1 = sm
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Text("测试".to_owned()),
                timestamp: 1_765_000_000_000,
            }))
            .unwrap();
        let mut interleaved = pi_ai::faux::faux_assistant_message(
            vec![
                ContentBlock::Text(TextContent::new("第一段正文")),
                ContentBlock::ToolCall(ToolCall {
                    id: "tc1".to_owned(),
                    namespace: None,
                    name: "disk".to_owned(),
                    arguments: serde_json::Map::new(),
                    arguments_error: None,
                    thought_signature: None,
                }),
                ContentBlock::Text(TextContent::new("第二段正文")),
            ],
            Some(StopReason::Stop),
        );
        interleaved.timestamp = 1_765_000_001_000;
        sm.append_message(AgentMessage::Assistant(interleaved))
            .unwrap();
        // Manual compaction must NOT count as autoCompactions; threshold & overflow MUST count.
        sm.append_compaction_with_metrics(
            "manual",
            Some(u1.clone()),
            10_000,
            Some(2_000),
            Some(100),
            Some("manual".to_owned()),
            None,
            Some(false),
            None,
        )
        .unwrap();
        sm.append_compaction_with_metrics(
            "auto1",
            Some(u1.clone()),
            10_000,
            Some(2_000),
            Some(100),
            Some("threshold".to_owned()),
            None,
            Some(false),
            None,
        )
        .unwrap();
        sm.append_compaction_with_metrics(
            "auto2",
            Some(u1),
            10_000,
            Some(2_000),
            Some(100),
            Some("overflow".to_owned()),
            None,
            Some(false),
            None,
        )
        .unwrap();

        let detail = build_session_detail_from_manager(
            Path::new("."),
            &runtime,
            ("openai".to_owned(), "m".to_owned()),
            "s-dna",
            "DNA",
            &sm,
            None,
            &[],
            Some(0),
        )
        .unwrap();
        // Verify interleaved DNA preserves both text blocks around the tool call.
        let cats: Vec<&str> = detail.dna.iter().map(|d| d.category.as_str()).collect();
        assert!(
            cats.windows(3)
                .any(|w| w == ["messages", "tool_calls", "messages"]),
            "interleaved text->tool->text must be preserved in DNA: {cats:?}"
        );

        let overview = build_overview_from_transcripts(
            Path::new("."),
            &runtime,
            ("openai".to_owned(), "m".to_owned()),
            &[LoadedSessionTranscript {
                id: "s-dna".to_owned(),
                title: "DNA".to_owned(),
                updated_at: "2026-12-20T00:00:00Z".to_owned(),
                updated_at_ms: 1_765_000_001_000,
                manager: sm,
            }],
            &[],
            &InsightsOverviewQuery::default(),
            None,
            None,
        );
        assert_eq!(overview.compaction_stats.auto_compactions, 2);
    }

    #[tokio::test]
    async fn r3_regression_suite_projection_nested_auth_unpriced_and_output_clamp() {
        // R3-P1-08: Full Authorization / Proxy-Authorization header values (Basic, multi-param Digest, assignment syntax) must be redacted while preserving subsequent non-sensitive lines.
        let basic_sanitized =
            sanitize_error_detail("HTTP 401\nAuthorization: Basic FAKE_VALUE\nRetry later");
        assert!(
            !basic_sanitized.contains("FAKE_VALUE"),
            "Basic credential leaked: {basic_sanitized}"
        );
        assert!(
            basic_sanitized.contains("Retry later"),
            "non-sensitive line must survive: {basic_sanitized}"
        );
        let digest_sanitized = sanitize_error_detail(
            "HTTP 401\nAuthorization: Digest username=\"u\", response=\"FAKE_DIGEST\"\nSafeLine",
        );
        assert!(
            !digest_sanitized.contains("FAKE_DIGEST") && !digest_sanitized.contains("username"),
            "multi-param Digest credential leaked: {digest_sanitized}"
        );
        assert!(
            digest_sanitized.contains("SafeLine"),
            "next line after Digest must survive: {digest_sanitized}"
        );
        let assign_sanitized = sanitize_error_detail("Authorization=FAKE_ASSIGN ok");
        assert!(
            !assign_sanitized.contains("FAKE_ASSIGN") && assign_sanitized.contains("ok"),
            "assignment Authorization leaked: {assign_sanitized}"
        );
        let proxy_sanitized = sanitize_error_detail(
            "Proxy-Authorization: Digest username=\"u\", response=\"SECRET_PROXY\"\nAfterProxy",
        );
        assert!(
            !proxy_sanitized.contains("SECRET_PROXY") && proxy_sanitized.contains("AfterProxy"),
            "Proxy-Authorization credential leaked: {proxy_sanitized}"
        );

        // R3-P1-07: Mixed nested_calls + details.calls merges by ID, detects nested object degradation
        // (eventlog query.degraded=true & top-level degraded=true even when detail is truncated invalid JSON),
        // and does not count unfinished/unknown as failures in overview.
        let tr = ToolResultMessage {
            tool_call_id: "tc-cm".to_owned(),
            tool_name: "codemode".to_owned(),
            content: vec![UserContentBlock::text("done")],
            details: Some(serde_json::json!({
                "calls": [
                    {
                        "id": "c2",
                        "name": "eventlog",
                        "status": "ok",
                        "durationMs": 40,
                        "detail": "{\"query\":{\"degraded\":true}}"
                    },
                    {
                        "id": "c3",
                        "name": "disk",
                        "status": "ok",
                        "durationMs": 22,
                        "degraded": true,
                        "detail": "{\"truncated_invalid_json\": true"
                    },
                    {
                        "id": "c4",
                        "name": "eventlog",
                        "status": "unfinished",
                        "durationMs": 12
                    }
                ]
            })),
            usage: None,
            nested_calls: Some(pi_ai::NestedToolCalls {
                calls: vec![
                    pi_ai::NestedToolCallRecord {
                        id: "c1".to_owned(),
                        name: "net".to_owned(),
                        arguments: None,
                        arguments_bytes: None,
                        status: "ok".to_owned(),
                        duration_ms: Some(15),
                        error: None,
                    },
                    pi_ai::NestedToolCallRecord {
                        id: "c2".to_owned(),
                        name: "eventlog".to_owned(),
                        arguments: None,
                        arguments_bytes: None,
                        status: "ok".to_owned(),
                        duration_ms: Some(40),
                        error: None,
                    },
                ],
                complete: false,
            }),
            is_error: false,
            timestamp: 10,
            duration_ms: Some(60),
        };
        let merged = extract_nested_calls_for_tool_result(&tr);
        assert_eq!(merged.len(), 4, "must merge c1, c2 and trailing c3, c4");
        assert!(!merged[0].degraded, "c1 must not inherit c2's degradation");
        assert!(
            merged[1].degraded,
            "c2 must detect query.degraded inside legacy detail JSON even when status == ok"
        );
        assert!(
            merged[2].degraded,
            "c3 must detect pre-extracted degraded=true even when detail JSON is truncated"
        );
        assert_eq!(merged[3].name, "eventlog");
        assert_eq!(merged[3].status, "unfinished");

        // R3-P1-11: Total-only usage (total_tokens > 0, all breakdown = 0, cost = 0) must stay unpriced.
        let runtime = make_test_runtime().await;
        let mut catalog = PricingCatalog::from_runtime(Path::new("."), &runtime);
        let priced_model: Model = serde_json::from_value(serde_json::json!({
            "id": "priced-m",
            "name": "priced-m",
            "api": "openai-completions",
            "provider": "deepseek",
            "baseUrl": "https://example.invalid",
            "reasoning": true,
            "input": ["text"],
            "cost": { "input": 1.0, "output": 2.0, "cacheRead": 0.2, "cacheWrite": 1.0 },
            "contextWindow": 100_000,
            "maxTokens": 32_000
        }))
        .unwrap();
        let anthropic_model: Model = serde_json::from_value(serde_json::json!({
            "id": "claude-test",
            "name": "claude-test",
            "api": "anthropic-messages",
            "provider": "anthropic",
            "baseUrl": "https://api.anthropic.com",
            "reasoning": true,
            "input": ["text"],
            "cost": { "input": 1.0, "output": 2.0, "cacheRead": 0.2, "cacheWrite": 1.0 },
            "contextWindow": 100_000,
            "maxTokens": 32_000
        }))
        .unwrap();
        catalog.models_by_key.insert(
            ("deepseek".to_owned(), "priced-m".to_owned()),
            priced_model.clone(),
        );
        let mut total_only_msg =
            make_assistant("deepseek", "priced-m", 1000, 0, 0, 0, 0.0, StopReason::Stop);
        total_only_msg.usage.total_tokens = 12_000;
        let mut tracker = CostTracker::default();
        tracker.record(&catalog, &total_only_msg);
        let dto = tracker.finish();
        assert_eq!(
            dto.priced_models, 0,
            "total-only message without token breakdown must not be counted as priced 0"
        );

        // R3-P2-02: Output reserve matches real request adapters (provider distinction + UTF-16 2/7 estimator on CJK).
        let short_msgs = vec![AgentMessage::User(UserMessage {
            content: UserContent::Text("短请求".to_owned()),
            timestamp: 1,
        })];
        assert_eq!(
            compute_reserve_output_tokens(&priced_model, "low", &short_msgs, Some(2_048), None),
            2_048,
            "openai-completions must NOT add anthropic thinking budget on top of explicit max_tokens"
        );
        assert_eq!(
            compute_reserve_output_tokens(&anthropic_model, "low", &short_msgs, Some(2_048), None),
            4_096,
            "anthropic-messages non-adaptive reasoning must add low thinking budget (2048)"
        );
        // Near-full CJK input without measured usage: UTF-16 length * 2/7 matches build_base_options exactly.
        let long_cjk = "测".repeat(320_000);
        let cjk_msgs = vec![AgentMessage::User(UserMessage {
            content: UserContent::Text(long_cjk),
            timestamp: 2,
        })];
        let expected_cjk = build_base_options(
            &priced_model,
            &normalize_context(&AiContext {
                system_prompt: None,
                messages: convert_to_llm(&cjk_msgs),
                tools: None,
            }),
            None,
        )
        .max_tokens
        .unwrap();
        assert_eq!(
            compute_reserve_output_tokens(&priced_model, "high", &cjk_msgs, None, None),
            expected_cjk,
            "near-full CJK input must match pi-ai build_base_options UTF-16 2/7 clamping"
        );
        assert!(expected_cjk < priced_model.max_tokens);

        // R3-P1-03: Aborted partial assistant text must NOT be counted as resent input on subsequent turns,
        // while yesterday's skill resent today + compaction summary ARE preserved.
        let mut sm = SessionManager::in_memory("/tmp".to_owned(), None, None).unwrap();
        let day1_ms = 1_766_102_400_000u64; // 2025-12-19 00:00:00Z
        let day2_ms = 1_766_188_800_000u64; // 2025-12-20 00:00:00Z
        sm.append_message(AgentMessage::System(pi_ai::SystemMessage {
            content: SystemContent::Text("Day1 system prompt".to_owned()),
            sections: None,
            tools_added: None,
            tools_removed: None,
            timestamp: day1_ms,
        }))
        .unwrap();
        let u1 = sm
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Text(
                    "<skill name=\"net\" location=\"app/skills/net/SKILL.md\">\nnetwork guide content here\n</skill>\n\ncheck wifi"
                        .to_owned(),
                ),
                timestamp: day1_ms + 1_000,
            }))
            .unwrap();
        sm.append_message(AgentMessage::Assistant(make_assistant(
            "deepseek",
            "priced-m",
            day1_ms + 2_000,
            500,
            100,
            0,
            0.01,
            StopReason::Stop,
        )))
        .unwrap();
        sm.append_compaction_with_metrics(
            "Yesterday summary context preserved for today",
            Some(u1),
            10_000,
            Some(2_000),
            Some(120),
            Some("threshold".to_owned()),
            None,
            Some(false),
            None,
        )
        .unwrap();
        sm.append_message(AgentMessage::User(UserMessage {
            content: UserContent::Text("follow up on day 2".to_owned()),
            timestamp: day2_ms + 1_000,
        }))
        .unwrap();
        let mut aborted_big = make_assistant(
            "deepseek",
            "priced-m",
            day2_ms + 1_500,
            0,
            0,
            0,
            0.0,
            StopReason::Aborted,
        );
        aborted_big.content = vec![ContentBlock::Text(TextContent::new("X".repeat(40_000)))];
        sm.append_message(AgentMessage::Assistant(aborted_big))
            .unwrap();
        sm.append_message(AgentMessage::Assistant(make_assistant(
            "deepseek",
            "priced-m",
            day2_ms + 2_000,
            800,
            150,
            400,
            0.02,
            StopReason::Stop,
        )))
        .unwrap();

        let overview_day2 = build_overview_from_transcripts(
            Path::new("."),
            &runtime,
            ("deepseek".to_owned(), "priced-m".to_owned()),
            &[LoadedSessionTranscript {
                id: "s-crossday".to_owned(),
                title: "Cross-day".to_owned(),
                updated_at: "2025-12-20T00:00:02Z".to_owned(),
                updated_at_ms: day2_ms + 2_000,
                manager: sm,
            }],
            &[],
            &InsightsOverviewQuery {
                date: Some("2025-12-20".to_owned()),
                tz_offset_minutes: Some(0),
                ..Default::default()
            },
            None,
            Some(NaiveDate::from_ymd_opt(2025, 12, 20).unwrap()),
        );
        let skills_tok = overview_day2
            .token_composition
            .iter()
            .find(|c| c.key == "skills")
            .map_or(0, |c| c.tokens);
        let comp_tok = overview_day2
            .token_composition
            .iter()
            .find(|c| c.key == "inject_and_summary")
            .map_or(0, |c| c.tokens);
        let msg_tok = overview_day2
            .token_composition
            .iter()
            .find(|c| c.key == "messages")
            .map_or(0, |c| c.tokens);
        assert!(
            skills_tok > 0,
            "yesterday's skill resent in today's request must appear in today's tokenComposition"
        );
        assert!(
            comp_tok > 0,
            "compaction summary projected into today's request must appear in today's tokenComposition"
        );
        assert!(
            msg_tok < 1_000,
            "aborted 40k-char assistant reply must NOT leak into subsequent turn's resent messages, got {msg_tok}"
        );

        // R3-P1-12: ContextEdit deleting a huge tool result updates next missing-usage evolution step.
        let mut sm_edit = SessionManager::in_memory("/tmp".to_owned(), None, None).unwrap();
        sm_edit
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Text("run tool".to_owned()),
                timestamp: 1_766_100_000_000,
            }))
            .unwrap();
        let tr_id = sm_edit
            .append_message(AgentMessage::ToolResult(ToolResultMessage {
                tool_call_id: "tc-big".to_owned(),
                tool_name: "read".to_owned(),
                content: vec![UserContentBlock::text("A".repeat(40_000))],
                details: None,
                usage: None,
                nested_calls: None,
                is_error: false,
                timestamp: 1_766_100_001_000,
                duration_ms: Some(10),
            }))
            .unwrap();
        sm_edit
            .append_message(AgentMessage::Assistant(make_assistant(
                "deepseek",
                "priced-m",
                1_766_100_002_000,
                0,
                0,
                0,
                0.0,
                StopReason::Stop,
            )))
            .unwrap();
        sm_edit.append_context_edit(&tr_id, None).unwrap();
        sm_edit
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Text("continue".to_owned()),
                timestamp: 1_766_100_003_000,
            }))
            .unwrap();
        sm_edit
            .append_message(AgentMessage::Assistant(make_assistant(
                "deepseek",
                "priced-m",
                1_766_100_004_000,
                0,
                0,
                0,
                0.0,
                StopReason::Stop,
            )))
            .unwrap();
        let detail_edit = build_session_detail_from_manager(
            Path::new("."),
            &runtime,
            ("deepseek".to_owned(), "priced-m".to_owned()),
            "s-edit",
            "Edit",
            &sm_edit,
            None,
            &[],
            Some(0),
        )
        .unwrap();
        assert_eq!(detail_edit.evolution.len(), 2);
        assert!(
            detail_edit.evolution[0].tokens_after >= 10_000,
            "step 1 must reflect 40k-char tool result"
        );
        assert!(
            detail_edit.evolution[1].tokens_after < 200,
            "step 2 after ContextEdit Delete must drop deleted tool result tokens, got {}",
            detail_edit.evolution[1].tokens_after
        );
        assert!(detail_edit.evolution[1].delta_tokens < 0);

        // R3-P2-01: Two-year explicit range preserves day-1 usage bucket in daily_trend.
        let mut sm_2y = SessionManager::in_memory("/tmp".to_owned(), None, None).unwrap();
        let first_day_ms = chrono::DateTime::parse_from_rfc3339("2025-01-01T12:00:00Z")
            .unwrap()
            .timestamp_millis() as u64;
        sm_2y
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Text("two years ago".to_owned()),
                timestamp: first_day_ms,
            }))
            .unwrap();
        sm_2y
            .append_message(AgentMessage::Assistant(make_assistant(
                "deepseek",
                "priced-m",
                first_day_ms + 1_000,
                500,
                100,
                0,
                0.01,
                StopReason::Stop,
            )))
            .unwrap();
        let overview_2y = build_overview_from_transcripts(
            Path::new("."),
            &runtime,
            ("deepseek".to_owned(), "priced-m".to_owned()),
            &[LoadedSessionTranscript {
                id: "s-2y".to_owned(),
                title: "Two Year".to_owned(),
                updated_at: "2025-01-01T12:00:01Z".to_owned(),
                updated_at_ms: first_day_ms + 1_000,
                manager: sm_2y,
            }],
            &[],
            &InsightsOverviewQuery {
                from: Some("2025-01-01".to_owned()),
                to: Some("2026-12-31".to_owned()),
                tz_offset_minutes: Some(0),
                ..Default::default()
            },
            None,
            Some(NaiveDate::from_ymd_opt(2026, 12, 31).unwrap()),
        );
        assert_eq!(overview_2y.daily_trend.first().unwrap().date, "2025-01-01");
        assert_eq!(overview_2y.daily_trend.first().unwrap().tokens, 600);
        assert_eq!(overview_2y.daily_trend.last().unwrap().date, "2026-12-31");
        assert_eq!(overview_2y.daily_trend.len(), 730);
    }

    #[tokio::test]
    async fn insights_time_segment_counts_and_model_avg_thinking_ms() {
        let runtime = make_test_runtime().await;
        let mut sm = SessionManager::in_memory("/tmp".to_owned(), None, None).unwrap();
        let t0 = 1_766_100_000_000u64;
        sm.append_message(AgentMessage::User(UserMessage {
            content: UserContent::Text("diagnose network".to_owned()),
            timestamp: t0,
        }))
        .unwrap();
        let mut a1 = make_assistant(
            "deepseek",
            "m-think",
            t0 + 5_000,
            1000,
            200,
            0,
            0.01,
            StopReason::ToolUse,
        );
        a1.ttft_ms = Some(400);
        a1.thinking_ms = Some(1_200);
        a1.reply_ms = Some(800);
        a1.tool_args_ms = Some(300);
        a1.duration_ms = Some(2_700);
        sm.append_message(AgentMessage::Assistant(a1)).unwrap();
        sm.append_message(AgentMessage::ToolResult(ToolResultMessage {
            tool_call_id: "tc-1".to_owned(),
            tool_name: "read".to_owned(),
            content: vec![UserContentBlock::text("ok")],
            details: None,
            usage: None,
            nested_calls: None,
            is_error: false,
            timestamp: t0 + 6_000,
            duration_ms: Some(250),
        }))
        .unwrap();
        let mut a2 = make_assistant(
            "deepseek",
            "m-think",
            t0 + 9_000,
            1200,
            300,
            500,
            0.01,
            StopReason::Stop,
        );
        a2.ttft_ms = Some(600);
        a2.thinking_ms = Some(2_400);
        a2.reply_ms = Some(900);
        a2.tool_args_ms = None;
        a2.duration_ms = Some(3_900);
        sm.append_message(AgentMessage::Assistant(a2)).unwrap();

        let overview = build_overview_from_transcripts(
            Path::new("."),
            &runtime,
            ("deepseek".to_owned(), "m-think".to_owned()),
            &[LoadedSessionTranscript {
                id: "s-timing".to_owned(),
                title: "Timing".to_owned(),
                updated_at: "2025-12-19T00:00:09Z".to_owned(),
                updated_at_ms: t0 + 9_000,
                manager: sm,
            }],
            &[],
            &InsightsOverviewQuery::default(),
            None,
            None,
        );
        let seg_count = |k: &str| {
            overview
                .time_breakdown
                .segments
                .iter()
                .find(|s| s.key == k)
                .map_or(0, |s| s.count)
        };
        assert_eq!(seg_count("wait"), 2);
        assert_eq!(seg_count("think"), 2);
        assert_eq!(seg_count("reply"), 2);
        assert_eq!(seg_count("args"), 1);
        assert_eq!(seg_count("exec"), 1);

        let row = overview
            .models
            .iter()
            .find(|m| m.model == "m-think")
            .expect("model row present");
        assert_eq!(row.avg_thinking_ms, Some(1_800));
    }

    #[tokio::test]
    async fn overview_merges_model_thinking_levels_and_groups_runbooks_by_first_word() {
        let runtime = make_test_runtime().await;
        let mut sm = SessionManager::in_memory("/tmp".to_owned(), None, None).unwrap();
        let t0 = 1_766_100_000_000u64;

        sm.append_thinking_level_change("high").unwrap();
        let mut a_hi = make_assistant(
            "opencode-go",
            "deepseek-v4.1-flash",
            t0 + 1_000,
            1000,
            200,
            300,
            0.05,
            StopReason::Stop,
        );
        a_hi.thinking_level = Some(ModelThinkingLevel::High);
        sm.append_message(AgentMessage::Assistant(a_hi)).unwrap();

        sm.append_thinking_level_change("low").unwrap();
        let mut a_lo = make_assistant(
            "opencode-go",
            "deepseek-v4.1-flash",
            t0 + 2_000,
            500,
            100,
            200,
            0.02,
            StopReason::Stop,
        );
        a_lo.thinking_level = Some(ModelThinkingLevel::Low);
        sm.append_message(AgentMessage::Assistant(a_lo)).unwrap();

        sm.append_custom_message_entry(
            RUNBOOK_EXEC_CUSTOM_TYPE,
            "ok",
            true,
            Some(serde_json::json!({
                "command": "Remove-Item \"$env:LOCALAPPDATA\\Temp\\*\" -Recurse -Force",
                "durationMs": 14_100,
            })),
        )
        .unwrap();
        sm.append_custom_message_entry(
            RUNBOOK_EXEC_CUSTOM_TYPE,
            "ok",
            true,
            Some(serde_json::json!({
                "command": "Remove-Item \"C:\\temp\\NVRTXVoice\" -Recurse -Force",
                "durationMs": 1_500,
            })),
        )
        .unwrap();
        sm.append_custom_message_entry(
            RUNBOOK_EXEC_CUSTOM_TYPE,
            "ok",
            true,
            Some(serde_json::json!({
                "command": "& \"sfc\" /verifyonly",
                "durationMs": 42_000,
            })),
        )
        .unwrap();

        let overview = build_overview_from_transcripts(
            Path::new("."),
            &runtime,
            ("opencode-go".to_owned(), "deepseek-v4.1-flash".to_owned()),
            &[LoadedSessionTranscript {
                id: "s-merge".to_owned(),
                title: "Merge".to_owned(),
                updated_at: "2025-12-19T00:00:05Z".to_owned(),
                updated_at_ms: t0 + 5_000,
                manager: sm,
            }],
            &[],
            &InsightsOverviewQuery::default(),
            None,
            None,
        );

        assert_eq!(overview.models.len(), 1);
        let m = &overview.models[0];
        assert_eq!(m.provider, "opencode-go");
        assert_eq!(m.model, "deepseek-v4.1-flash");
        assert_eq!(m.requests, 2);
        assert_eq!(m.total_tokens, 2_300);

        assert_eq!(overview.runbooks.len(), 2);
        assert_eq!(overview.runbooks[0].command, "Remove-Item");
        assert_eq!(overview.runbooks[0].calls, 2);
        assert_eq!(overview.runbooks[0].total_ms, 15_600);
        assert_eq!(overview.runbooks[1].command, "sfc");
        assert_eq!(overview.runbooks[1].calls, 1);
        assert_eq!(overview.runbooks[1].total_ms, 42_000);
    }

    #[tokio::test]
    async fn r4_regression_partial_pricing_unified_tps_runbook_parsing_interior_leaf_and_step_hit_rate()
     {
        let runtime = make_test_runtime().await;
        let t0 = 1_766_102_400_000u64; // 2025-12-19 00:00:00Z

        // 1. M1-P1-01 + M1-P1-02 + M4-P1-01/02/03:
        //    Same (provider, model): turn 1 priced with reasoning + cache_write + thinking_ms=Some(0),
        //    turn 2 unpriced (total_tokens > 0, cost = 0, unregistered model) without reasoning.
        let mut sm = SessionManager::in_memory("/tmp".to_owned(), None, None).unwrap();
        let _u1 = sm
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Text("turn 1".to_owned()),
                timestamp: t0,
            }))
            .unwrap();
        let mut a1 = make_assistant(
            "opencode-go",
            "unknown-unregistered-model",
            t0 + 1_000,
            100,
            50,
            80,
            0.05,
            StopReason::Stop,
        );
        a1.usage.cache_write = 20;
        a1.usage.total_tokens = 250;
        a1.usage.reasoning = Some(15);
        a1.duration_ms = Some(1_000);
        a1.ttft_ms = Some(100);
        a1.thinking_ms = Some(0);
        let a1_id = sm.append_message(AgentMessage::Assistant(a1)).unwrap();

        let mut a2 = make_assistant(
            "opencode-go",
            "unknown-unregistered-model",
            t0 + 2_000,
            200,
            100,
            0,
            0.0,
            StopReason::Stop,
        );
        a2.usage.total_tokens = 300;
        a2.usage.reasoning = None;
        a2.duration_ms = Some(1_000);
        a2.ttft_ms = Some(200);
        a2.thinking_ms = Some(100);
        a2.reply_ms = Some(0);
        a2.tool_args_ms = Some(0);
        sm.append_message(AgentMessage::Assistant(a2)).unwrap();

        // Add an interior active_leaf test: branch back to u1 -> b1, then leave active leaf at a1 (interior!).
        let _b1 = sm
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Text("tail child".to_owned()),
                timestamp: t0 + 3_000,
            }))
            .unwrap();
        let leaf_b = sm.get_leaf_id().map(str::to_owned).unwrap();
        sm.branch(&a1_id).unwrap();
        assert_eq!(sm.get_leaf_id(), Some(a1_id.as_str()));

        // M1-P1-03: Runbook quoted paths, leading $env: assignment, comments, case folding, blank fallback
        for (cmd, ms) in [
            ("& \"C:\\Program Files\\A.exe\" -x", 100u64),
            ("& \"C:\\Program Files\\B.exe\" -y", 200),
            ("$env:X=1; Get-Item .", 300),
            ("# header comment\nget-item C:\\", 400),
            ("   # only comment   ", 50),
        ] {
            sm.append_custom_message_entry(
                RUNBOOK_EXEC_CUSTOM_TYPE,
                "ok",
                true,
                Some(serde_json::json!({ "command": cmd, "durationMs": ms })),
            )
            .unwrap();
        }
        // Reset active leaf to interior node a1_id (which now has child entries)
        let leaf_after_rb = sm.get_leaf_id().map(str::to_owned).unwrap();
        sm.branch(&a1_id).unwrap();

        let detail_on_b = build_session_detail_from_manager(
            Path::new("."),
            &runtime,
            (
                "opencode-go".to_owned(),
                "unknown-unregistered-model".to_owned(),
            ),
            "s-r4",
            "R4",
            &sm,
            Some(leaf_b.as_str()),
            &[],
            Some(0),
        )
        .unwrap();

        // M1-P1-04: switching to leaf_b must still keep interior active_leaf a1_id in branches as "当前位置"
        let active_branch = detail_on_b
            .branches
            .iter()
            .find(|b| b.leaf_id == a1_id)
            .expect("interior active_leaf must remain selectable in branch menu");
        assert!(active_branch.is_active);
        assert_eq!(active_branch.label, "当前位置");
        assert!(detail_on_b.branches.iter().any(|b| b.leaf_id == leaf_b));
        assert!(
            detail_on_b
                .branches
                .iter()
                .any(|b| b.leaf_id == leaf_after_rb)
        );

        // M4-P1-01 & M4-P1-02: step 1 total_input_tokens = 100 + 80 + 20 = 200 (excludes 50 output),
        // cache_hit_rate = 80 / 200 = 0.40
        let step1 = detail_on_b
            .steps
            .iter()
            .find(|s| s.entry_id == a1_id)
            .expect("step 1 present on leaf_b branch");
        assert_eq!(step1.total_input_tokens, Some(200));
        assert_eq!(step1.cache_write_tokens, Some(20));
        assert_eq!(step1.output_tokens, Some(50));
        assert!((step1.cache_hit_rate.unwrap() - 0.4).abs() < 1e-6);

        // Build overview from leaf_b (includes both a1 and a2) and leaf_after_rb (includes runbooks)
        sm.branch(&leaf_b).unwrap();
        let overview = build_overview_from_transcripts(
            Path::new("."),
            &runtime,
            (
                "opencode-go".to_owned(),
                "unknown-unregistered-model".to_owned(),
            ),
            &[LoadedSessionTranscript {
                id: "s-r4".to_owned(),
                title: "R4".to_owned(),
                updated_at: "2025-12-19T00:00:03Z".to_owned(),
                updated_at_ms: t0 + 3_000,
                manager: sm,
            }],
            &[],
            &InsightsOverviewQuery {
                tz_offset_minutes: Some(0),
                ..Default::default()
            },
            None,
            Some(NaiveDate::from_ymd_opt(2025, 12, 19).unwrap()),
        );

        // M1-P1-01: turn 1 priced ($0.05), turn 2 unpriced -> priced_models = 0 / 1, cost still $0.05
        assert_eq!(overview.kpi.api_cost.total_models, 1);
        assert_eq!(overview.kpi.api_cost.priced_models, 0);
        assert!((overview.kpi.api_cost.usd - 0.05).abs() < 1e-6);

        // M1-P1-02: model row and time breakdown report identical avg_output_tok_per_sec,
        // and Some(0) thinking_ms on turn 1 is averaged with Some(100) on turn 2 -> Some(50) (not dropped as Some(100))
        let m = &overview.models[0];
        assert_eq!(m.avg_thinking_ms, Some(50));
        assert_eq!(
            m.avg_output_tok_per_sec.map(|v| (v * 10.0).round()),
            overview
                .time_breakdown
                .avg_output_tok_per_sec
                .map(|v| (v * 10.0).round())
        );

        // M4-P1-03: turn 1 reported reasoning=15 (out=50), turn 2 unreported (out=100) -> unsplit_output_tokens == 100
        assert_eq!(m.reasoning_tokens, Some(15));
        assert_eq!(m.unsplit_output_tokens, 100);

        // M1-P1-03: verify runbook parsing directly
        assert_eq!(
            extract_runbook_first_word("& \"C:\\Program Files\\A.exe\" -x").as_deref(),
            Some("C:\\Program Files\\A.exe")
        );
        assert_eq!(
            extract_runbook_first_word("& \"C:\\Program Files\\B.exe\" -y").as_deref(),
            Some("C:\\Program Files\\B.exe")
        );
        assert_eq!(
            extract_runbook_first_word("$env:X=1; Get-Item .").as_deref(),
            Some("Get-Item")
        );
        assert_eq!(
            extract_runbook_first_word("# comment\n  Remove-Item foo").as_deref(),
            Some("Remove-Item")
        );
        assert_eq!(extract_runbook_first_word("   # only comment  "), None);

        // M1-P2-01: 182-day heatmap Monday/Sunday/cross-year/leap-day alignment + checked signed delta
        for (y, mo, d, expected_first, expected_last) in [
            (2026, 3, 2, "2025-09-08", "2026-03-08"),  // Monday
            (2026, 3, 1, "2025-09-01", "2026-03-01"),  // Sunday
            (2026, 1, 1, "2025-07-07", "2026-01-04"),  // Cross-year
            (2024, 2, 29, "2023-09-04", "2024-03-03"), // Leap day
        ] {
            let today = NaiveDate::from_ymd_opt(y, mo, d).unwrap();
            let ov = build_overview_from_transcripts(
                Path::new("."),
                &runtime,
                (
                    "opencode-go".to_owned(),
                    "unknown-unregistered-model".to_owned(),
                ),
                &[],
                &[],
                &InsightsOverviewQuery {
                    tz_offset_minutes: Some(0),
                    ..Default::default()
                },
                None,
                Some(today),
            );
            assert_eq!(ov.activity_heatmap.len(), 182);
            assert_eq!(ov.activity_heatmap.first().unwrap().date, expected_first);
            assert_eq!(ov.activity_heatmap.last().unwrap().date, expected_last);
            let first_dt = NaiveDate::parse_from_str(expected_first, "%Y-%m-%d").unwrap();
            assert_eq!(first_dt.weekday(), chrono::Weekday::Mon);
        }

        assert_eq!(checked_signed_delta(u64::MAX, 0), i64::MAX);
        assert_eq!(checked_signed_delta(0, u64::MAX), i64::MIN);
        assert_eq!(checked_signed_delta(100, 250), -150);
    }

    #[tokio::test]
    async fn m1_p2_02_only_valid_sessions_are_counted_consistently() {
        let runtime = make_test_runtime().await;
        let day1_ms = DateTime::parse_from_rfc3339("2026-12-20T10:00:00Z")
            .unwrap()
            .timestamp_millis() as u64;
        let day2_ms = DateTime::parse_from_rfc3339("2026-12-21T10:00:00Z")
            .unwrap()
            .timestamp_millis() as u64;

        // 1. 空会话：零条目
        let sm_empty = SessionManager::in_memory("/tmp".to_owned(), None, None).unwrap();
        let tr_empty = LoadedSessionTranscript {
            id: "s-empty".to_owned(),
            title: "空会话".to_owned(),
            updated_at: "2026-12-20T10:00:00Z".to_owned(),
            updated_at_ms: day1_ms,
            manager: sm_empty,
        };

        // 2. 仅用户消息会话
        let mut sm_user = SessionManager::in_memory("/tmp".to_owned(), None, None).unwrap();
        sm_user
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Text("仅提问".to_owned()),
                timestamp: day1_ms + 1_000,
            }))
            .unwrap();
        let tr_user = LoadedSessionTranscript {
            id: "s-user-only".to_owned(),
            title: "仅用户消息".to_owned(),
            updated_at: "2026-12-20T10:00:01Z".to_owned(),
            updated_at_ms: day1_ms + 1_000,
            manager: sm_user,
        };

        // 3. 仅 Error / Aborted 回复会话
        let mut sm_err = SessionManager::in_memory("/tmp".to_owned(), None, None).unwrap();
        sm_err
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Text("触发失败".to_owned()),
                timestamp: day1_ms + 2_000,
            }))
            .unwrap();
        sm_err
            .append_message(AgentMessage::Assistant(make_assistant(
                "deepseek",
                "deepseek-flash",
                day1_ms + 2_500,
                0,
                0,
                0,
                0.0,
                StopReason::Error,
            )))
            .unwrap();
        sm_err
            .append_message(AgentMessage::Assistant(make_assistant(
                "deepseek",
                "deepseek-flash",
                day1_ms + 3_000,
                0,
                0,
                0,
                0.0,
                StopReason::Aborted,
            )))
            .unwrap();
        let tr_err = LoadedSessionTranscript {
            id: "s-err-only".to_owned(),
            title: "仅失败中止".to_owned(),
            updated_at: "2026-12-20T10:00:03Z".to_owned(),
            updated_at_ms: day1_ms + 3_000,
            manager: sm_err,
        };

        // 4. 有效会话：Day 1 有正常回复，Day 2 仅有 Error 回复
        let mut sm_valid = SessionManager::in_memory("/tmp".to_owned(), None, None).unwrap();
        sm_valid
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Text("正常问题".to_owned()),
                timestamp: day1_ms + 4_000,
            }))
            .unwrap();
        sm_valid
            .append_message(AgentMessage::Assistant(make_assistant(
                "deepseek",
                "deepseek-flash",
                day1_ms + 4_500,
                500,
                100,
                0,
                0.01,
                StopReason::Stop,
            )))
            .unwrap();
        sm_valid
            .append_message(AgentMessage::User(UserMessage {
                content: UserContent::Text("次日重试失败".to_owned()),
                timestamp: day2_ms + 1_000,
            }))
            .unwrap();
        sm_valid
            .append_message(AgentMessage::Assistant(make_assistant(
                "deepseek",
                "deepseek-flash",
                day2_ms + 1_500,
                0,
                0,
                0,
                0.0,
                StopReason::Error,
            )))
            .unwrap();
        let tr_valid = LoadedSessionTranscript {
            id: "s-valid".to_owned(),
            title: "有效会话".to_owned(),
            updated_at: "2026-12-21T10:00:01Z".to_owned(),
            updated_at_ms: day2_ms + 1_500,
            manager: sm_valid,
        };

        let transcripts = [tr_empty, tr_user, tr_err, tr_valid];
        let today = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();

        // 全量区间：仅统计 1 个有效会话
        let ov_all = build_overview_from_transcripts(
            Path::new("."),
            &runtime,
            ("deepseek".to_owned(), "deepseek-flash".to_owned()),
            &transcripts,
            &[],
            &InsightsOverviewQuery {
                tz_offset_minutes: Some(0),
                ..Default::default()
            },
            None,
            Some(today),
        );
        assert_eq!(ov_all.range.total_session_count, 1);
        assert_eq!(ov_all.range.session_count, 1);
        assert_eq!(ov_all.sessions.len(), 1);
        assert_eq!(ov_all.sessions[0].id, "s-valid");

        let heat_day1 = ov_all
            .activity_heatmap
            .iter()
            .find(|d| d.date == "2026-12-20")
            .unwrap();
        let heat_day2 = ov_all
            .activity_heatmap
            .iter()
            .find(|d| d.date == "2026-12-21")
            .unwrap();
        let trend_day1 = ov_all
            .daily_trend
            .iter()
            .find(|d| d.date == "2026-12-20")
            .unwrap();
        let trend_day2 = ov_all
            .daily_trend
            .iter()
            .find(|d| d.date == "2026-12-21")
            .unwrap();
        assert_eq!(heat_day1.sessions, 1);
        assert_eq!(trend_day1.sessions, 1);
        assert_eq!(heat_day1.tokens, 600);
        assert_eq!(trend_day1.tokens, 600);
        assert_eq!(heat_day2.sessions, 0);
        assert_eq!(trend_day2.sessions, 0);
        assert_eq!(heat_day2.tokens, 0);

        // 单日查询 Day 1：仅返回有效会话
        let ov_day1 = build_overview_from_transcripts(
            Path::new("."),
            &runtime,
            ("deepseek".to_owned(), "deepseek-flash".to_owned()),
            &transcripts,
            &[],
            &InsightsOverviewQuery {
                date: Some("2026-12-20".to_owned()),
                tz_offset_minutes: Some(0),
                ..Default::default()
            },
            None,
            Some(today),
        );
        assert_eq!(ov_day1.range.total_session_count, 1);
        assert_eq!(ov_day1.range.session_count, 1);
        assert_eq!(ov_day1.sessions.len(), 1);
        assert_eq!(ov_day1.daily_trend[0].sessions, 1);

        // 单日查询 Day 2：仅有 Error 请求，零有效会话
        let ov_day2 = build_overview_from_transcripts(
            Path::new("."),
            &runtime,
            ("deepseek".to_owned(), "deepseek-flash".to_owned()),
            &transcripts,
            &[],
            &InsightsOverviewQuery {
                date: Some("2026-12-21".to_owned()),
                tz_offset_minutes: Some(0),
                ..Default::default()
            },
            None,
            Some(today),
        );
        assert_eq!(ov_day2.range.total_session_count, 1);
        assert_eq!(ov_day2.range.session_count, 0);
        assert!(ov_day2.sessions.is_empty());
        assert_eq!(ov_day2.daily_trend[0].sessions, 0);
    }
}
