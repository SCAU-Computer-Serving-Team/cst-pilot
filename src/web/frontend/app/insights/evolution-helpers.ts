import type { InsightsContextBreakdown, InsightsDnaItem, InsightsEvolutionStep } from "../data/insights-api.ts";
import { normalizeYmd } from "./format.ts";

export interface EvolutionTick {
	idx: number;
	label: string;
	compact: boolean;
}

/**
 * 为上下文演进图生成去重后的 X 轴轮次刻度：
 * 同一轮次包含多步时仅标首步，不再连续出现重复的「第 1 轮」。
 */
export function buildEvolutionTicks(evolution: readonly InsightsEvolutionStep[]): EvolutionTick[] {
	const n = evolution.length;
	if (n === 0) return [];

	const distinct: EvolutionTick[] = [];
	const seenLabels = new Set<string>();
	for (let i = 0; i < n; i++) {
		const step = evolution[i];
		const turn = step.turnNumber || step.stepIndex;
		const label = step.isCompaction ? "压缩" : `第 ${turn} 轮`;
		if (seenLabels.has(label)) continue;
		seenLabels.add(label);
		distinct.push({ idx: i, label, compact: step.isCompaction });
	}

	if (distinct.length <= 6) return distinct;

	const selected = new Map<number, EvolutionTick>();
	for (let k = 0; k < 6; k++) {
		const pos = Math.round((k * (distinct.length - 1)) / 5);
		const tick = distinct[pos];
		if (tick) selected.set(tick.idx, tick);
	}
	const compactionTick = distinct.find((t) => t.compact);
	if (compactionTick && !selected.has(compactionTick.idx) && selected.size >= 6) {
		// 用压缩刻度替换距离最近的非首尾刻度，保证压缩节点可见且总数不超 6 个。
		const candidates = [...selected.values()].filter(
			(t) => t.idx !== distinct[0]?.idx && t.idx !== distinct[distinct.length - 1]?.idx,
		);
		let nearest: EvolutionTick | undefined;
		let nearestDist = Infinity;
		for (const c of candidates) {
			const dist = Math.abs(c.idx - compactionTick.idx);
			if (dist < nearestDist) {
				nearestDist = dist;
				nearest = c;
			}
		}
		if (nearest) selected.delete(nearest.idx);
		selected.set(compactionTick.idx, compactionTick);
	}
	return [...selected.values()].sort((a, b) => a.idx - b.idx);
}

interface StackBand {
	color: string;
	tokens: number;
}

const DELTA_STACK_ORDER: readonly { key: string; color: string }[] = [
	{ key: "tools", color: "var(--insight-cat-tool-result)" },
	{ key: "dialog", color: "var(--insight-cat-dialog)" },
	{ key: "inject", color: "var(--insight-cat-inject)" },
	{ key: "sys", color: "var(--insight-cat-sys)" },
	{ key: "summary", color: "var(--insight-cat-summary)" },
];

function bucketForDnaCategory(category: string): string {
	switch (category) {
		case "tool_results":
		case "tool_calls":
			return "tools";
		case "messages":
		case "thinking":
			return "dialog";
		case "hooks":
		case "skills":
			return "inject";
		case "compaction_summary":
			return "summary";
		default:
			return "sys";
	}
}

function parseTs(ts?: string | null): number | null {
	if (!ts) return null;
	const ms = Date.parse(ts);
	return Number.isFinite(ms) ? ms : null;
}

/**
 * 在 Delta 模式下为正向增量柱构建按类别堆叠的多色硬边渐变：
 * 优先聚合该步时间窗口内的 DNA 项，缺失时回退至会话上下文构成占比。
 */
export function buildDeltaBarGradient(
	stepIndex: number,
	topPx: number,
	zeroPx: number,
	evolution: readonly InsightsEvolutionStep[],
	dna?: readonly InsightsDnaItem[],
	breakdown?: InsightsContextBreakdown,
): string {
	const height = zeroPx - topPx;
	if (height <= 0) return "var(--insight-cat-tool-result)";

	const totals: Record<string, number> = { tools: 0, dialog: 0, inject: 0, sys: 0, summary: 0 };
	const curStep = evolution[stepIndex];
	const curTs = parseTs(curStep?.timestamp);
	const prevTs = stepIndex > 0 ? parseTs(evolution[stepIndex - 1]?.timestamp) : null;

	if (dna && dna.length > 0 && curTs !== null) {
		for (const item of dna) {
			if (item.tokens <= 0) continue;
			const itemTs = parseTs(item.timestamp);
			if (itemTs === null) {
				if (stepIndex === 0) totals[bucketForDnaCategory(item.category)] += item.tokens;
				continue;
			}
			const afterPrev = prevTs === null ? true : itemTs > prevTs;
			if (afterPrev && itemTs <= curTs) {
				totals[bucketForDnaCategory(item.category)] += item.tokens;
			}
		}
	}

	let sum = Object.values(totals).reduce((a, b) => a + b, 0);
	if (sum <= 0 && breakdown) {
		totals.tools = breakdown.toolResults + breakdown.toolCalls;
		totals.dialog = breakdown.messages + breakdown.thinking;
		totals.inject = breakdown.hooks + breakdown.skills;
		totals.sys = breakdown.system + breakdown.toolDefinitions;
		totals.summary = breakdown.compactionSummary + breakdown.branchSummary;
		sum = Object.values(totals).reduce((a, b) => a + b, 0);
	}

	const bands: StackBand[] = [];
	for (const def of DELTA_STACK_ORDER) {
		if (totals[def.key] > 0) bands.push({ color: def.color, tokens: totals[def.key] });
	}
	if (bands.length === 0 || sum <= 0) return "var(--insight-cat-tool-result)";
	if (bands.length === 1) return bands[0].color;

	// 自底向上（零线至柱顶）按占比堆叠，再换算为 linear-gradient(to bottom, ...) 的像素色标。
	const stops: string[] = [];
	let cursorBottom = zeroPx;
	const placed: { color: string; y0: number; y1: number }[] = [];
	for (let i = 0; i < bands.length; i++) {
		const band = bands[i];
		const bandH = i === bands.length - 1 ? cursorBottom - topPx : (band.tokens / sum) * height;
		const y0 = Math.max(topPx, cursorBottom - bandH);
		placed.push({ color: band.color, y0, y1: cursorBottom });
		cursorBottom = y0;
	}
	placed.reverse();
	for (const seg of placed) {
		stops.push(`${seg.color} ${seg.y0.toFixed(2)}px ${seg.y1.toFixed(2)}px`);
	}
	return `linear-gradient(to bottom, ${stops.join(", ")})`;
}

/** 将 DNA 项映射至来源步列文案（对齐 09 > TZjWL：「会话初始化」或「第 X 轮 · 步 Y」）。 */
export function resolveDnaSourceStep(seg: InsightsDnaItem, evolution: readonly InsightsEvolutionStep[]): string {
	if (seg.category === "system" || seg.category === "tool_definitions") {
		return "会话初始化";
	}
	const itemTs = parseTs(seg.timestamp);
	if (itemTs === null || evolution.length === 0) {
		return seg.category === "hooks" || seg.category === "skills" ? "会话初始化" : `步 #${seg.index}`;
	}
	let matched = evolution[0];
	for (const step of evolution) {
		const stepTs = parseTs(step.timestamp);
		if (stepTs !== null && stepTs <= itemTs) {
			matched = step;
		} else if (stepTs !== null && stepTs > itemTs) {
			// 若该 DNA 项时间戳落在首步之前则归入首步；否则落入包含它的当前步。
			if (matched === evolution[0] && (parseTs(matched.timestamp) ?? Infinity) > itemTs) {
				matched = step;
			}
			break;
		}
	}
	const turn = matched.turnNumber || 1;
	return `第 ${turn} 轮 · 步 ${matched.stepIndex}`;
}

/** 兼容 YYYY/MM/DD 与 YYYY-MM-DD 输入并规范化为 ISO YYYY-MM-DD。 */
export function parseSlashOrIsoDate(raw: string | null | undefined): string | null {
	if (!raw) return null;
	const normalized = raw.trim().replaceAll("/", "-");
	return normalizeYmd(normalized);
}
