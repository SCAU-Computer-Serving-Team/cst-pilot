import { normalizeYmd } from "../insights/format";
import { apiJson } from "./api";

export interface InsightsCurrencyCost {
	cny: number;
	usd: number;
	pricedModels: number;
	totalModels: number;
}

export interface SessionTotalsSummary {
	totalTokens: number;
	cacheHitRate: number | null;
	avgOutputTokPerSec: number | null;
	apiCost: InsightsCurrencyCost;
	cstoaUsed: boolean;
	cstoaPoints: number;
	compactionCount: number;
}

interface InsightsDateRange {
	from: string | null;
	to: string | null;
	sessionCount: number;
	totalSessionCount: number;
}

interface InsightsOverviewKpi {
	totalTokens: number;
	apiCost: InsightsCurrencyCost;
	cacheHitRate: number | null;
	toolCalls: number;
}

export interface InsightsDailyTrendBucket {
	date: string;
	tokens: number;
	cacheHitRate: number | null;
	cstoaPoints: number;
	sessions: number;
}

interface InsightsCstoaModelShare {
	model: string;
	points: number;
	share: number;
}

interface InsightsCstoaOverview {
	usedInRange: boolean;
	balance: number | null;
	totalPoints: number;
	models: InsightsCstoaModelShare[];
}

export interface InsightsHeatmapDay {
	date: string;
	sessions: number;
	tokens: number;
}

interface InsightsModelRow {
	provider: string;
	model: string;
	requests: number;
	totalTokens: number;
	inputTokens: number;
	cacheReadTokens: number;
	cacheWriteTokens: number;
	outputTokens: number;
	reasoningTokens: number | null;
	unsplitOutputTokens?: number;
	cacheHitRate: number | null;
	apiCost: InsightsCurrencyCost;
	avgTtftMs: number | null;
	avgThinkingMs?: number | null;
	avgOutputTokPerSec: number | null;
	totalDurationMs: number;
	truncatedCount: number;
	errorCount: number;
	abortedCount: number;
}

interface InsightsQualitySignals {
	toolFailures: number;
	outputTruncated: number;
	modelErrors: number;
	toolDegraded: number;
	userAborted: number;
	total: number;
}

export interface InsightsSessionRow {
	id: string;
	title: string;
	provider: string;
	model: string;
	thinkingLevel: string;
	currentContextTokens: number;
	contextWindow: number;
	contextPercent: number;
	totalTokens: number;
	apiCost: InsightsCurrencyCost;
	cstoaPoints: number;
	updatedAt: string;
	updatedAtMs: number;
	searchPreview: string;
}

interface InsightsTokenCategory {
	key: string;
	label: string;
	tokens: number;
	share: number;
}

interface InsightsTimeSegment {
	key: string;
	label: string;
	count?: number;
	durationMs: number;
	share: number;
}

interface InsightsTimeBreakdown {
	totalMs: number;
	avgOutputTokPerSec: number | null;
	segments: InsightsTimeSegment[];
}

interface InsightsToolRow {
	name: string;
	calls: number;
	totalMs: number;
	resultBytes: number;
	failures: number;
	degraded: number;
	truncated: number;
	lastUsedAt: string | null;
}

interface InsightsNestedCall {
	name: string;
	calls: number;
	totalMs: number;
	failures: number;
	lastUsedAt: string | null;
}

interface InsightsRunbookRow {
	command: string;
	calls: number;
	totalMs: number;
}

interface InsightsSkillRow {
	name: string;
	loads: number;
	estimatedTokensPerLoad: number;
	lastLoadedAt: string | null;
}

interface InsightsCompactionStats {
	autoCompactions: number;
	contextEdits: number;
	branchSummaries: number;
}

export interface ContextInsightsOverview {
	range: InsightsDateRange;
	kpi: InsightsOverviewKpi;
	dailyTrend: InsightsDailyTrendBucket[];
	cstoa: InsightsCstoaOverview;
	activityHeatmap: InsightsHeatmapDay[];
	models: InsightsModelRow[];
	qualitySignals: InsightsQualitySignals;
	sessions: InsightsSessionRow[];
	tokenComposition: InsightsTokenCategory[];
	timeBreakdown: InsightsTimeBreakdown;
	tools: InsightsToolRow[];
	nestedCalls: InsightsNestedCall[];
	runbooks: InsightsRunbookRow[];
	skills: InsightsSkillRow[];
	compactionStats: InsightsCompactionStats;
}

export interface InsightsContextBreakdown {
	system: number;
	toolDefinitions: number;
	messages: number;
	thinking: number;
	toolCalls: number;
	toolResults: number;
	skills: number;
	hooks: number;
	compactionSummary: number;
	branchSummary: number;
	streamingDelta: number;
}

interface InsightsBranchOption {
	leafId: string;
	leafIndex: number;
	label: string;
	updatedAt: string;
	isActive: boolean;
}

export interface InsightsSessionCapacity {
	currentTokens: number;
	contextWindow: number;
	percent: number;
	reserveCompactTokens: number;
	reserveOutputTokens: number;
	breakdown: InsightsContextBreakdown;
}

interface InsightsSessionDetailKpi {
	totalTokens: number;
	cacheHitRate: number | null;
	activeDurationMs: number;
	toolCalls: number;
	apiCost: InsightsCurrencyCost;
}

interface InsightsSessionCstoa {
	used: boolean;
	totalPoints: number;
}

export interface InsightsEvolutionStep {
	stepIndex: number;
	entryId: string;
	kind: string;
	turnNumber: number;
	tokensAfter: number;
	deltaTokens: number;
	isCompaction: boolean;
	compactionBefore?: number | null;
	compactionAfter?: number | null;
	compactionDurationMs?: number | null;
	timestamp: string;
}

interface InsightsContextGroupItem {
	label: string;
	detail: string;
	tokens: number;
	estimated: boolean;
}

interface InsightsContextGroupDetail {
	key: string;
	label: string;
	tokens: number;
	share: number;
	deltaTokens?: number | null;
	items: InsightsContextGroupItem[];
}

export interface InsightsDnaItem {
	index: number;
	category: string;
	categoryLabel: string;
	label: string;
	tokens: number;
	estimated: boolean;
	preview: string;
	timestamp?: string | null;
}

interface InsightsStepNestedCall {
	name: string;
	status: string;
	statusLabel: string;
	durationMs: number | null;
	degraded: boolean;
}

interface InsightsStepSubCall {
	name: string;
	scope: string | null;
	status: string;
	statusLabel: string;
	statusDetail: string | null;
	durationMs: number | null;
	resultBytes: number;
	nestedCalls: InsightsStepNestedCall[];
}

interface InsightsSessionStepRecord {
	stepNumber: number;
	entryId: string;
	kind: string;
	category: string;
	title: string;
	status: string;
	statusLabel: string;
	statusDetail: string | null;
	timestamp: string;
	durationMs: number | null;
	ttftMs: number | null;
	thinkingMs: number | null;
	replyMs: number | null;
	toolArgsMs: number | null;
	contextTokens: number | null;
	inputTokens: number | null;
	outputTokens: number | null;
	cacheReadTokens: number | null;
	cacheWriteTokens?: number | null;
	totalInputTokens?: number | null;
	cacheHitRate?: number | null;
	subCalls: InsightsStepSubCall[];
}

export interface ContextInsightsSessionDetail {
	sessionId: string;
	title: string;
	leafId: string | null;
	branches: InsightsBranchOption[];
	provider: string;
	model: string;
	thinkingLevel: string;
	capacity: InsightsSessionCapacity;
	kpi: InsightsSessionDetailKpi;
	cstoa: InsightsSessionCstoa;
	evolution: InsightsEvolutionStep[];
	breakdownGroups: InsightsContextGroupDetail[];
	dna: InsightsDnaItem[];
	timeBreakdown: InsightsTimeBreakdown;
	steps: InsightsSessionStepRecord[];
	tools: InsightsToolRow[];
}

export interface InsightsOverviewParams {
	from?: string | null;
	to?: string | null;
	date?: string | null;
}

export function fetchInsightsOverview(
	params: InsightsOverviewParams,
	signal?: AbortSignal,
): Promise<ContextInsightsOverview> {
	const search = new URLSearchParams();
	const date = normalizeYmd(params.date);
	if (date) {
		search.set("date", date);
	} else {
		let from = normalizeYmd(params.from);
		let to = normalizeYmd(params.to);
		if (from && to && from > to) [from, to] = [to, from];
		if (from) search.set("from", from);
		if (to) search.set("to", to);
	}
	const qs = search.toString();
	return apiJson<ContextInsightsOverview>(qs ? `/api/insights/overview?${qs}` : "/api/insights/overview", { signal });
}

export function fetchInsightsSession(
	sessionId: string,
	leafId?: string | null,
	signal?: AbortSignal,
): Promise<ContextInsightsSessionDetail> {
	const search = new URLSearchParams();
	if (leafId) search.set("leafId", leafId);
	const qs = search.toString();
	const base = `/api/insights/sessions/${encodeURIComponent(sessionId)}`;
	return apiJson<ContextInsightsSessionDetail>(qs ? `${base}?${qs}` : base, { signal });
}
