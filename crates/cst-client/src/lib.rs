#![warn(unreachable_pub)]

//! UI-agnostic local client library for `cst-desktop` (Phase 9) and `cst-tui` (Phase 10).
//!
//! Coordinates per-kit desktop single-instance wakeup, UAC / `server.json` bidirectional identity
//! verification, isolated `/api/app/events` keepalive + `/api/events/stream` multiplex state
//! reduction, shared `WorkspaceState` (`ComposerDraft` + `48 MiB` image budget), optimistic
//! `SessionOutbox`, and 17-tool `tool_presenter` data projections.

pub mod bitlocker;
pub mod bootstrap;
pub mod conversation;
pub mod error;
pub mod http;
pub mod insights;
pub mod outbox;
pub mod queue;
pub mod runtime;
pub mod session_store;
pub(crate) mod sse;
pub mod state;
pub mod tool_presenter;
pub mod voice_fsm;
pub mod workspace;

pub use bootstrap::{
    BootstrapOptions, DesktopInstanceGuard, DesktopInstanceOutcome, PendingServerLaunch,
    ServerLaunchOutcome, VerifiedServerEndpoint, acquire_or_activate_desktop_instance,
    ensure_server_running, probe_or_spawn_server, recover_pending_update_transaction,
};
pub use cst_search::{
    ContentSearchBestHitDto, ContentSearchMatchDto, MatchSpan, SearchContentKind,
    SessionSearchResponseDto, TitleSearchMatchDto,
};
pub use error::ClientError;
pub use http::AppHttpClient;
pub use insights::{
    ContextInsightsOverviewDto, ContextInsightsSessionDto, InsightsBranchOptionDto,
    InsightsCompactionStatsDto, InsightsContextBreakdownDto, InsightsContextGroupDetailDto,
    InsightsContextGroupItemDto, InsightsCstoaModelShareDto, InsightsCstoaOverviewDto,
    InsightsCurrencyCostDto, InsightsDailyTrendBucketDto, InsightsDateRangeDto, InsightsDnaItemDto,
    InsightsEvolutionStepDto, InsightsHeatmapDayDto, InsightsModelRowDto, InsightsNestedCallDto,
    InsightsOverviewKpiDto, InsightsQualitySignalsDto, InsightsRunbookDto,
    InsightsSessionCapacityDto, InsightsSessionCstoaDto, InsightsSessionDetailKpiDto,
    InsightsSessionRowDto, InsightsSessionStepRecordDto, InsightsSkillRowDto,
    InsightsStepNestedCallDto, InsightsStepSubCallDto, InsightsTimeBreakdownDto,
    InsightsTimeSegmentDto, InsightsTokenCategoryDto, InsightsToolRowDto,
};
pub use outbox::{ExitCheckReport, OutboxItem, OutboxItemState, SessionOutbox, WebSwitchCheck};
pub use runtime::{
    ClientBootstrapResult, ClientHandle, ClientRuntimeOptions, CstClient, OpReceipt,
    PendingClientBootstrap, PreparedBootstrap, ReconcileReport, SendSubmissionOutcome, VoiceStream,
};
pub use session_store::{FinishLoadingOutcome, SessionStore, SessionViewSnapshot};
pub use state::{
    AccountStatusDto, AppHealthDto, AutoNamingEffectiveModelDto, AutoNamingModelRefDto,
    AutoNamingSettingsDto, ChannelModeDto, ClientSnapshot, CodemodeSettingsDto,
    ConnectionProbeResultDto, DEFAULT_TUI_FONT_SIZE, DeepSeekSearchSettingsDto, DefaultViewDto,
    DesktopSettingsDto, DesktopSettingsPatchDto, ExaSettingsDto, KeyboardFocusStyleDto,
    LifecycleReportDto, MAX_TUI_FONT_SIZE, MIN_TUI_FONT_SIZE, MissingKeyClaimDto, ModelChoiceDto,
    ModelScopeMatchDto, ModelScopeRuleDto, ModelsSnapshot, ProviderStatusDto, PwshShellCloseAllDto,
    PwshShellLaunchDto, RecentExportFileDto, RecentExportSummary, ResetSessionTitleResultDto,
    RunbookExecutionDto, SessionSummary, ThemeModeDto, TitleGenerationFailedEventDto,
    TuiSettingsDto, TuiSettingsPatchDto, UiHintsDto, UpdateChannelDto, UpdatePhaseDto,
    UpdateStateDto, UpdateStatusDto, VoicePackageStateDto, VoicePackageStatusDto,
    VoicePolishModelDto, VoicePolishModelOptionDto, VoicePolishRequestDto, VoicePolishResponseDto,
    VoicePolishTestResponseDto, VoiceSettingsDto, VoiceStreamChunkDto, VoiceStreamStartDto,
    VoiceTranscribeResultDto, VoiceTriggerModeDto, WebOpenDto, WebSearchProvidersDto,
    WebSearchSettingsDto, WebSearchSsrfDto,
};
pub use tool_presenter::{
    CardStatus, CodemodeNestedCallView, CommandItem, FieldRow, ListingItem, NoticeStatus,
    RunbookStepPolicyView, SpecialStatus, SpecialToolKind, SpecialToolView, ToolBlock,
    ToolCallInput, ToolCardView, ToolPresenterCache, ToolResultInput, ToolRunState,
    is_standalone_tool, map_special_tool, map_tool, special_tool_kind, split_tool_calls,
};
pub use workspace::{
    ComposerDraft, DEFAULT_GLOBAL_IMAGE_BUDGET_BYTES, DraftKey, ImageBudgetPool, InlineToken,
    MAX_IMAGE_DIMENSION_PX, MAX_SUBMISSION_IMAGE_BYTES, SendMode, SharedImageHandle,
    WorkspaceState, WorkspaceView,
};
