import type { InsightsCurrencyCost, InsightsSessionCapacity } from "../data/insights-api";

export function fmtTokens(n: number): string {
	if (!Number.isFinite(n) || n <= 0) return "0";
	if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
	if (n >= 100_000) return `${Math.round(n / 1_000)}k`;
	if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
	return Math.round(n).toLocaleString("en-US");
}

export function fmtDeltaTokens(delta: number | null | undefined): string {
	if (delta == null || delta === 0) return "";
	const sign = delta > 0 ? "+" : "-";
	return `${sign}${fmtTokens(Math.abs(delta))}`;
}

export function fmtPercent(ratio: number | null | undefined): string {
	if (ratio == null || !Number.isFinite(ratio)) return "—";
	return `${(Math.max(0, Math.min(1, ratio)) * 100).toFixed(1)}%`;
}

export function fmtDurationMs(ms: number | null | undefined): string {
	if (ms == null || !Number.isFinite(ms) || ms <= 0) return "0ms";
	if (ms < 1_000) return `${Math.round(ms)}ms`;
	const roundedDeciSec = Math.round(ms / 100) / 10;
	if (roundedDeciSec < 60) return `${roundedDeciSec.toFixed(1)}s`;
	const wholeSec = Math.round(ms / 1_000);
	const mins = Math.floor(wholeSec / 60);
	const remSec = wholeSec % 60;
	if (mins < 60) return `${mins}m ${remSec}s`;
	const hrs = Math.floor(mins / 60);
	const remMin = mins % 60;
	return `${hrs}h ${remMin}m`;
}

export function fmtBytes(bytes: number): string {
	if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
	if (bytes < 1024) return `${Math.round(bytes)} B`;
	if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
	return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

export function fmtCostParts(cost: InsightsCurrencyCost): { primary: string; secondary: string | null } {
	const hasCny = cost.cny > 0;
	const hasUsd = cost.usd > 0;
	if (hasCny && hasUsd) {
		return { primary: `¥${cost.cny.toFixed(2)}`, secondary: `$${cost.usd.toFixed(2)}` };
	}
	if (hasUsd) {
		return { primary: `$${cost.usd.toFixed(2)}`, secondary: null };
	}
	return { primary: `¥${cost.cny.toFixed(2)}`, secondary: null };
}

export function fmtCostInline(cost: InsightsCurrencyCost): string {
	const { primary, secondary } = fmtCostParts(cost);
	return secondary ? `${primary} · ${secondary}` : primary;
}

export function fmtDateSlash(ymd: string): string {
	return ymd.replaceAll("-", "/");
}

export function fmtDateMd(ymd: string): string {
	const parts = ymd.split("-");
	if (parts.length === 3) return `${parts[1]}/${parts[2]}`;
	return ymd;
}

export function fmtRelativeTime(iso: string | null | undefined): string {
	if (!iso) return "—";
	const t = Date.parse(iso);
	if (!Number.isFinite(t)) return "—";
	const diffSec = Math.max(0, Math.floor((Date.now() - t) / 1000));
	if (diffSec < 60) return "刚刚";
	if (diffSec < 3600) return `${Math.floor(diffSec / 60)} 分钟前`;
	if (diffSec < 86_400) return `${Math.floor(diffSec / 3600)} 小时前`;
	const days = Math.floor(diffSec / 86_400);
	if (days < 30) return `${days} 天前`;
	const d = new Date(t);
	const m = String(d.getMonth() + 1).padStart(2, "0");
	const day = String(d.getDate()).padStart(2, "0");
	return `${m}/${day}`;
}

export function normalizeYmd(raw: string | null | undefined): string | null {
	if (!raw) return null;
	const trimmed = raw.trim();
	if (!/^\d{4}-\d{2}-\d{2}$/.test(trimmed)) return null;
	const [y, m, d] = trimmed.split("-").map(Number);
	const dt = new Date(y, m - 1, d);
	if (dt.getFullYear() !== y || dt.getMonth() !== m - 1 || dt.getDate() !== d) {
		return null;
	}
	return trimmed;
}

export function todayLocalYmd(): string {
	const d = new Date();
	const y = d.getFullYear();
	const m = String(d.getMonth() + 1).padStart(2, "0");
	const day = String(d.getDate()).padStart(2, "0");
	return `${y}-${m}-${day}`;
}

export function shiftLocalYmd(ymd: string, deltaDays: number): string {
	const [y, m, d] = ymd.split("-").map(Number);
	const dt = new Date(y, (m || 1) - 1, (d || 1) + deltaDays);
	return `${dt.getFullYear()}-${String(dt.getMonth() + 1).padStart(2, "0")}-${String(dt.getDate()).padStart(2, "0")}`;
}

export function fmtRangeTriggerLabel(from: string | null, to: string | null, date: string | null): string {
	if (date) return fmtDateSlash(date);
	if (!from && !to) return "全部时间";
	const today = todayLocalYmd();
	const yesterday = shiftLocalYmd(today, -1);
	if (from && to && from === yesterday && to === yesterday) return "昨天";
	if (from && to && to === today) {
		const diff = Math.round((Date.parse(`${to}T00:00:00`) - Date.parse(`${from}T00:00:00`)) / 86_400_000);
		if (diff === 0) return "今天";
		if (diff === 6) return "最近 7 天";
		if (diff === 13) return "最近 14 天";
		if (diff === 29) return "最近 30 天";
	}
	if (from && to) return `${fmtDateMd(from)} – ${fmtDateMd(to)}`;
	if (from) return `${fmtDateMd(from)} 起`;
	return `截至 ${fmtDateMd(to ?? today)}`;
}

export function fmtRangeTriggerParts(
	from: string | null,
	to: string | null,
	date: string | null,
): { prefix: string; range: string | null } {
	if (date) return { prefix: "单日", range: fmtDateSlash(date) };
	if (!from && !to) return { prefix: "全部时间", range: null };
	const today = todayLocalYmd();
	const yesterday = shiftLocalYmd(today, -1);
	const fmtSpan = (f: string, t: string) =>
		f.slice(0, 4) === t.slice(0, 4)
			? `${fmtDateSlash(f)} – ${fmtDateMd(t)}`
			: `${fmtDateSlash(f)} – ${fmtDateSlash(t)}`;
	if (from && to && from === yesterday && to === yesterday) {
		return { prefix: "昨天", range: fmtDateSlash(yesterday) };
	}
	if (from && to && to === today) {
		const diff = Math.round((Date.parse(`${to}T00:00:00`) - Date.parse(`${from}T00:00:00`)) / 86_400_000);
		if (diff === 0) return { prefix: "今天", range: fmtDateSlash(today) };
		if (diff === 6) return { prefix: "近 7 天", range: fmtSpan(from, to) };
		if (diff === 13) return { prefix: "近 14 天", range: fmtSpan(from, to) };
		if (diff === 29) return { prefix: "近 30 天", range: fmtSpan(from, to) };
	}
	if (from && to) return { prefix: "自定义", range: fmtSpan(from, to) };
	if (from) return { prefix: "自定义", range: `${fmtDateSlash(from)} 起` };
	return { prefix: "自定义", range: `截至 ${fmtDateSlash(to ?? today)}` };
}

export function fmtTimeSegmentLabel(key: string, fallback: string): string {
	switch (key) {
		case "wait":
			return "模型等待";
		case "think":
			return "模型思考";
		case "reply":
			return "模型回复";
		case "args":
			return "工具参数";
		case "exec":
			return "工具执行";
		case "other":
			return "其他开销";
		default:
			return fallback;
	}
}

export interface DailyTrendLayout {
	gapPx: number;
	minWidthPx: number | undefined;
}

export function computeDailyTrendLayout(count: number): DailyTrendLayout {
	if (count <= 0) return { gapPx: 12, minWidthPx: undefined };
	if (count > 30) {
		const gapPx = 2;
		const minBarPx = 8;
		return { gapPx, minWidthPx: count * minBarPx + (count - 1) * gapPx + 12 };
	}
	if (count > 14) {
		const gapPx = 4;
		const minBarPx = 10;
		return { gapPx, minWidthPx: count * minBarPx + (count - 1) * gapPx + 12 };
	}
	return { gapPx: 12, minWidthPx: undefined };
}

interface CapacityRulerSegment {
	key: string;
	label: string;
	tokens: number;
	weight: number;
	color: string;
	reserve: boolean;
	clamped?: boolean;
}

export interface CapacityRulerLayout {
	usedSegments: CapacityRulerSegment[];
	freeTokens: number;
	reserveSegments: CapacityRulerSegment[];
	legendItems: CapacityRulerSegment[];
	reservesClamped: boolean;
}

export function computeCapacityRuler(capacity: InsightsSessionCapacity): CapacityRulerLayout {
	const b = capacity.breakdown;
	const rawUsed: CapacityRulerSegment[] = [
		{
			key: "tool_results",
			label: "工具结果",
			tokens: b.toolResults,
			weight: 0,
			color: "var(--insight-cat-tool-result)",
			reserve: false,
		},
		{
			key: "dialog",
			label: "对话",
			tokens: b.messages + b.thinking + b.toolCalls,
			weight: 0,
			color: "var(--insight-cat-dialog)",
			reserve: false,
		},
		{
			key: "sys_def",
			label: "系统与定义",
			tokens: b.system + b.toolDefinitions,
			weight: 0,
			color: "var(--insight-cat-tool-def)",
			reserve: false,
		},
		{
			key: "hooks",
			label: "Hooks 注入",
			tokens: b.hooks,
			weight: 0,
			color: "var(--insight-cat-inject)",
			reserve: false,
		},
		{
			key: "skills",
			label: "技能注入",
			tokens: b.skills,
			weight: 0,
			color: "var(--insight-cat-skill)",
			reserve: false,
		},
		{
			key: "summary",
			label: "压缩摘要",
			tokens: b.compactionSummary + b.branchSummary,
			weight: 0,
			color: "var(--insight-cat-summary)",
			reserve: false,
		},
	];
	const win = Math.max(0, capacity.contextWindow);
	const occupied = Math.min(Math.max(0, capacity.currentTokens), win);
	const rawUsedSum = rawUsed.reduce((sum, it) => sum + Math.max(0, it.tokens), 0);
	const remaining = Math.max(0, win - occupied);
	const resOut = Math.max(0, capacity.reserveOutputTokens);
	const resComp = Math.max(0, capacity.reserveCompactTokens);
	const drawOut = Math.min(resOut, remaining);
	const drawComp = Math.min(resComp, Math.max(0, remaining - drawOut));
	const freeTokens = Math.max(0, remaining - drawOut - drawComp);
	const reservesClamped = resComp + resOut > remaining;

	const usedSegments: CapacityRulerSegment[] = [];
	if (occupied > 0) {
		if (rawUsedSum > 0) {
			const ratio = occupied / rawUsedSum;
			for (const item of rawUsed) {
				if (item.tokens > 0) {
					usedSegments.push({ ...item, weight: item.tokens * ratio });
				}
			}
		} else {
			usedSegments.push({
				key: "occupied_unsplit",
				label: "已占用（未拆分）",
				tokens: occupied,
				weight: occupied,
				color: "var(--insight-bar-2)",
				reserve: false,
			});
		}
	}

	const reserveSegments: CapacityRulerSegment[] = [];
	if (drawComp > 0) {
		reserveSegments.push({
			key: "reserve_compact",
			label: "压缩预留",
			tokens: resComp,
			weight: drawComp,
			color: "var(--insight-reserve-compact)",
			reserve: true,
			clamped: reservesClamped && drawComp < resComp,
		});
	}
	if (drawOut > 0) {
		reserveSegments.push({
			key: "reserve_output",
			label: "输出预留",
			tokens: resOut,
			weight: drawOut,
			color: "var(--insight-reserve-output)",
			reserve: true,
			clamped: reservesClamped && drawOut < resOut,
		});
	}

	const legendItems: CapacityRulerSegment[] = [];
	if (occupied > 0 && rawUsedSum === 0) {
		legendItems.push({
			key: "occupied_unsplit",
			label: "已占用（未拆分）",
			tokens: occupied,
			weight: occupied,
			color: "var(--insight-bar-2)",
			reserve: false,
		});
	}
	for (const item of rawUsed) {
		if (item.tokens > 0) legendItems.push(item);
	}
	if (resComp > 0) {
		legendItems.push({
			key: "reserve_compact",
			label: "压缩预留",
			tokens: resComp,
			weight: drawComp,
			color: "var(--insight-reserve-compact)",
			reserve: true,
			clamped: reservesClamped && drawComp < resComp,
		});
	}
	if (resOut > 0) {
		legendItems.push({
			key: "reserve_output",
			label: "输出预留",
			tokens: resOut,
			weight: drawOut,
			color: "var(--insight-reserve-output)",
			reserve: true,
			clamped: reservesClamped && drawOut < resOut,
		});
	}

	return { usedSegments, freeTokens, reserveSegments, legendItems, reservesClamped };
}

export interface SearchPageRequest {
	query: string;
	titleOffset: number;
	titleLimit: number;
	contentOffset: number;
	contentLimit: number;
	snapshotToken?: string;
}

export interface SearchPageResponse {
	snapshotToken?: string;
	titleMatches: { sessionId: string }[];
	contentMatches: { sessionId: string }[];
	titleHasMore?: boolean;
	contentHasMore?: boolean;
}

/**
 * 收集跨页全文检索命中的会话 ID。
 * 快照令牌换代时清空旧页集合与偏移并从新首页重新累计，避免漏读第 11–60 条或静默截断。
 */
export async function collectSearchSessionIds(
	fetcher: (req: SearchPageRequest, signal?: AbortSignal) => Promise<SearchPageResponse>,
	query: string,
	signal?: AbortSignal,
	options?: { pageSize?: number; maxPages?: number; maxRestarts?: number },
): Promise<Set<string>> {
	const pageSize = options?.pageSize ?? 50;
	const maxPages = options?.maxPages ?? 200;
	const maxRestarts = options?.maxRestarts ?? 3;
	const ids = new Set<string>();
	let titleOffset = 0;
	let contentOffset = 0;
	let snapshotToken: string | undefined;
	let restarts = 0;

	for (let page = 0; page < maxPages; page++) {
		if (signal?.aborted) return ids;
		const res = await fetcher(
			{
				query,
				titleOffset,
				titleLimit: pageSize,
				contentOffset,
				contentLimit: pageSize,
				snapshotToken,
			},
			signal,
		);
		if (signal?.aborted) return ids;
		const nextToken = res.snapshotToken || undefined;
		if (snapshotToken && nextToken && nextToken !== snapshotToken) {
			restarts += 1;
			if (restarts > maxRestarts) break;
			ids.clear();
			titleOffset = 0;
			contentOffset = 0;
		}
		if (nextToken) snapshotToken = nextToken;
		const gotTitles = res.titleMatches.length;
		const gotContents = res.contentMatches.length;
		for (const item of res.titleMatches) ids.add(item.sessionId);
		for (const item of res.contentMatches) ids.add(item.sessionId);
		titleOffset += gotTitles;
		contentOffset += gotContents;
		const hasMoreTitle = Boolean(res.titleHasMore) && gotTitles > 0;
		const hasMoreContent = Boolean(res.contentHasMore) && gotContents > 0;
		if (!hasMoreTitle && !hasMoreContent) break;
	}
	return ids;
}
