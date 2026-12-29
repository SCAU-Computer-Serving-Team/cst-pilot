use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsCurrencyCostDto {
    #[serde(default)]
    pub cny: f64,
    #[serde(default)]
    pub usd: f64,
    #[serde(default)]
    pub priced_models: usize,
    #[serde(default)]
    pub total_models: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsDateRangeDto {
    pub from: Option<String>,
    pub to: Option<String>,
    #[serde(default)]
    pub session_count: usize,
    #[serde(default)]
    pub total_session_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsOverviewKpiDto {
    #[serde(default)]
    pub total_tokens: u64,
    #[serde(default)]
    pub api_cost: InsightsCurrencyCostDto,
    pub cache_hit_rate: Option<f64>,
    #[serde(default)]
    pub tool_calls: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsDailyTrendBucketDto {
    pub date: String,
    #[serde(default)]
    pub tokens: u64,
    pub cache_hit_rate: Option<f64>,
    #[serde(default)]
    pub cstoa_points: u64,
    #[serde(default)]
    pub sessions: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsCstoaModelShareDto {
    pub model: String,
    #[serde(default)]
    pub points: u64,
    #[serde(default)]
    pub share: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsCstoaOverviewDto {
    #[serde(default)]
    pub used_in_range: bool,
    pub balance: Option<u64>,
    #[serde(default)]
    pub total_points: u64,
    #[serde(default)]
    pub models: Vec<InsightsCstoaModelShareDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsHeatmapDayDto {
    pub date: String,
    #[serde(default)]
    pub sessions: usize,
    #[serde(default)]
    pub tokens: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsModelRowDto {
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub requests: u64,
    #[serde(default)]
    pub total_tokens: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    pub reasoning_tokens: Option<u64>,
    #[serde(default)]
    pub unsplit_output_tokens: u64,
    pub cache_hit_rate: Option<f64>,
    #[serde(default)]
    pub api_cost: InsightsCurrencyCostDto,
    pub avg_ttft_ms: Option<u64>,
    #[serde(default)]
    pub avg_thinking_ms: Option<u64>,
    pub avg_output_tok_per_sec: Option<f64>,
    #[serde(default)]
    pub total_duration_ms: u64,
    #[serde(default)]
    pub truncated_count: u64,
    #[serde(default)]
    pub error_count: u64,
    #[serde(default)]
    pub aborted_count: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsQualitySignalsDto {
    #[serde(default)]
    pub tool_failures: u64,
    #[serde(default)]
    pub output_truncated: u64,
    #[serde(default)]
    pub model_errors: u64,
    #[serde(default)]
    pub tool_degraded: u64,
    #[serde(default)]
    pub user_aborted: u64,
    #[serde(default)]
    pub total: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsSessionRowDto {
    pub id: String,
    pub title: String,
    pub provider: String,
    pub model: String,
    pub thinking_level: String,
    #[serde(default)]
    pub current_context_tokens: u64,
    #[serde(default)]
    pub context_window: u64,
    #[serde(default)]
    pub context_percent: f64,
    #[serde(default)]
    pub total_tokens: u64,
    #[serde(default)]
    pub api_cost: InsightsCurrencyCostDto,
    #[serde(default)]
    pub cstoa_points: u64,
    pub updated_at: String,
    #[serde(default)]
    pub updated_at_ms: u64,
    #[serde(default)]
    pub search_preview: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsTokenCategoryDto {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub tokens: u64,
    #[serde(default)]
    pub share: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsTimeSegmentDto {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub count: u64,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub share: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsTimeBreakdownDto {
    #[serde(default)]
    pub total_ms: u64,
    pub avg_output_tok_per_sec: Option<f64>,
    #[serde(default)]
    pub segments: Vec<InsightsTimeSegmentDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsToolRowDto {
    pub name: String,
    #[serde(default)]
    pub calls: u64,
    #[serde(default)]
    pub total_ms: u64,
    #[serde(default)]
    pub result_bytes: u64,
    #[serde(default)]
    pub failures: u64,
    #[serde(default)]
    pub degraded: u64,
    #[serde(default)]
    pub truncated: u64,
    pub last_used_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsNestedCallDto {
    pub name: String,
    #[serde(default)]
    pub calls: u64,
    #[serde(default)]
    pub total_ms: u64,
    #[serde(default)]
    pub failures: u64,
    pub last_used_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsRunbookDto {
    pub command: String,
    #[serde(default)]
    pub calls: u64,
    #[serde(default)]
    pub total_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsSkillRowDto {
    pub name: String,
    #[serde(default)]
    pub loads: u64,
    #[serde(default)]
    pub estimated_tokens_per_load: u64,
    pub last_loaded_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsCompactionStatsDto {
    #[serde(default)]
    pub auto_compactions: u64,
    #[serde(default)]
    pub context_edits: u64,
    #[serde(default)]
    pub branch_summaries: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextInsightsOverviewDto {
    #[serde(default)]
    pub range: InsightsDateRangeDto,
    #[serde(default)]
    pub kpi: InsightsOverviewKpiDto,
    #[serde(default)]
    pub daily_trend: Vec<InsightsDailyTrendBucketDto>,
    #[serde(default)]
    pub cstoa: InsightsCstoaOverviewDto,
    #[serde(default)]
    pub activity_heatmap: Vec<InsightsHeatmapDayDto>,
    #[serde(default)]
    pub models: Vec<InsightsModelRowDto>,
    #[serde(default)]
    pub quality_signals: InsightsQualitySignalsDto,
    #[serde(default)]
    pub sessions: Vec<InsightsSessionRowDto>,
    #[serde(default)]
    pub token_composition: Vec<InsightsTokenCategoryDto>,
    #[serde(default)]
    pub time_breakdown: InsightsTimeBreakdownDto,
    #[serde(default)]
    pub tools: Vec<InsightsToolRowDto>,
    #[serde(default)]
    pub nested_calls: Vec<InsightsNestedCallDto>,
    #[serde(default)]
    pub runbooks: Vec<InsightsRunbookDto>,
    #[serde(default)]
    pub skills: Vec<InsightsSkillRowDto>,
    #[serde(default)]
    pub compaction_stats: InsightsCompactionStatsDto,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsContextBreakdownDto {
    #[serde(default)]
    pub system: u64,
    #[serde(default)]
    pub tool_definitions: u64,
    #[serde(default)]
    pub messages: u64,
    #[serde(default)]
    pub thinking: u64,
    #[serde(default)]
    pub tool_calls: u64,
    #[serde(default)]
    pub tool_results: u64,
    #[serde(default)]
    pub skills: u64,
    #[serde(default)]
    pub hooks: u64,
    #[serde(default)]
    pub compaction_summary: u64,
    #[serde(default)]
    pub branch_summary: u64,
    #[serde(default)]
    pub streaming_delta: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsBranchOptionDto {
    pub leaf_id: String,
    #[serde(default)]
    pub leaf_index: usize,
    pub label: String,
    pub updated_at: String,
    #[serde(default)]
    pub is_active: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsSessionCapacityDto {
    #[serde(default)]
    pub current_tokens: u64,
    #[serde(default)]
    pub context_window: u64,
    #[serde(default)]
    pub percent: f64,
    #[serde(default)]
    pub reserve_compact_tokens: u64,
    #[serde(default)]
    pub reserve_output_tokens: u64,
    #[serde(default)]
    pub breakdown: InsightsContextBreakdownDto,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsSessionDetailKpiDto {
    #[serde(default)]
    pub total_tokens: u64,
    pub cache_hit_rate: Option<f64>,
    #[serde(default)]
    pub active_duration_ms: u64,
    #[serde(default)]
    pub tool_calls: u64,
    #[serde(default)]
    pub api_cost: InsightsCurrencyCostDto,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsSessionCstoaDto {
    #[serde(default)]
    pub used: bool,
    #[serde(default)]
    pub total_points: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsEvolutionStepDto {
    #[serde(default)]
    pub step_index: usize,
    pub entry_id: String,
    pub kind: String,
    #[serde(default)]
    pub turn_number: usize,
    #[serde(default)]
    pub tokens_after: u64,
    #[serde(default)]
    pub delta_tokens: i64,
    #[serde(default)]
    pub is_compaction: bool,
    pub compaction_before: Option<u64>,
    pub compaction_after: Option<u64>,
    pub compaction_duration_ms: Option<u64>,
    pub timestamp: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsContextGroupItemDto {
    pub label: String,
    pub detail: String,
    #[serde(default)]
    pub tokens: u64,
    #[serde(default)]
    pub estimated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsContextGroupDetailDto {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub tokens: u64,
    #[serde(default)]
    pub share: f64,
    pub delta_tokens: Option<i64>,
    #[serde(default)]
    pub items: Vec<InsightsContextGroupItemDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsDnaItemDto {
    #[serde(default)]
    pub index: usize,
    pub category: String,
    pub category_label: String,
    pub label: String,
    #[serde(default)]
    pub tokens: u64,
    #[serde(default)]
    pub estimated: bool,
    pub preview: String,
    pub timestamp: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsStepNestedCallDto {
    pub name: String,
    pub status: String,
    pub status_label: String,
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub degraded: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsStepSubCallDto {
    pub name: String,
    pub scope: Option<String>,
    pub status: String,
    pub status_label: String,
    pub status_detail: Option<String>,
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub result_bytes: u64,
    #[serde(default)]
    pub nested_calls: Vec<InsightsStepNestedCallDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightsSessionStepRecordDto {
    #[serde(default)]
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
    #[serde(default)]
    pub sub_calls: Vec<InsightsStepSubCallDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextInsightsSessionDto {
    pub session_id: String,
    pub title: String,
    pub leaf_id: Option<String>,
    #[serde(default)]
    pub branches: Vec<InsightsBranchOptionDto>,
    pub provider: String,
    pub model: String,
    pub thinking_level: String,
    #[serde(default)]
    pub capacity: InsightsSessionCapacityDto,
    #[serde(default)]
    pub kpi: InsightsSessionDetailKpiDto,
    #[serde(default)]
    pub cstoa: InsightsSessionCstoaDto,
    #[serde(default)]
    pub evolution: Vec<InsightsEvolutionStepDto>,
    #[serde(default)]
    pub breakdown_groups: Vec<InsightsContextGroupDetailDto>,
    #[serde(default)]
    pub dna: Vec<InsightsDnaItemDto>,
    #[serde(default)]
    pub time_breakdown: InsightsTimeBreakdownDto,
    #[serde(default)]
    pub steps: Vec<InsightsSessionStepRecordDto>,
    #[serde(default)]
    pub tools: Vec<InsightsToolRowDto>,
}
