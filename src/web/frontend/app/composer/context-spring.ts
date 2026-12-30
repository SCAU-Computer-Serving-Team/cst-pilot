/**
 * 临界阻尼弹簧数值插值器（omega = 14 rad/s，零过冲、速度连续可中断）。
 * 用于 h5jG6d 上下文容量数字、百分比、进度条与缓存命中率的同步平滑过渡。
 */

export const CONTEXT_SPRING_OMEGA = 14.0;
const MAX_STEP_DT_SEC = 0.05;

export interface SpringStepResult {
	pos: number;
	vel: number;
	settled: boolean;
}

export function stepCriticallyDampedSpring(
	pos: number,
	vel: number,
	target: number,
	dtSec: number,
	omega: number = CONTEXT_SPRING_OMEGA,
	posEps: number = 0.02,
	velEps: number = 0.1,
): SpringStepResult {
	if (!Number.isFinite(target)) {
		return { pos: 0, vel: 0, settled: true };
	}
	if (!Number.isFinite(pos) || !Number.isFinite(vel)) {
		return { pos: target, vel: 0, settled: true };
	}
	const dt = Math.max(0, Math.min(dtSec, MAX_STEP_DT_SEC));
	const x0 = pos - target;
	if (Math.abs(x0) <= posEps && Math.abs(vel) <= velEps) {
		return { pos: target, vel: 0, settled: true };
	}
	if (dt === 0) {
		return { pos, vel, settled: false };
	}
	const c1 = x0;
	const c2 = vel + omega * x0;
	const decay = Math.exp(-omega * dt);
	const nextPos = target + (c1 + c2 * dt) * decay;
	const nextVel = (c2 - omega * (c1 + c2 * dt)) * decay;
	if (Math.abs(nextPos - target) <= posEps && Math.abs(nextVel) <= velEps) {
		return { pos: target, vel: 0, settled: true };
	}
	return { pos: nextPos, vel: nextVel, settled: false };
}

export interface ContextBreakdownInput {
	system?: number;
	toolDefinitions?: number;
	messages?: number;
	thinking?: number;
	toolCalls?: number;
	toolResults?: number;
	skills?: number;
	hooks?: number;
	compactionSummary?: number;
	branchSummary?: number;
	streamingDelta?: number;
}

export interface ContextBreakdownSegment {
	key: string;
	label: string;
	value: number;
	pctLabel: string;
	color: string;
}

export function formatCompactTokens(tokens: number): string {
	if (!Number.isFinite(tokens) || tokens <= 0) return "0";
	if (tokens >= 1_000_000) return `${(tokens / 1_000_000).toFixed(2)}M`;
	if (tokens >= 100_000) return `${Math.round(tokens / 1_000)}k`;
	if (tokens >= 1_000) return `${(tokens / 1_000).toFixed(1)}k`;
	return Math.round(tokens).toLocaleString("en-US");
}

export function formatContextCapacityText(
	tokens: number | null,
	contextWindow: number,
	percent: number | null,
	estimated: boolean,
): string {
	if (tokens == null) return "用量未知";
	const roundedTokens = Math.max(0, Math.round(tokens));
	const prefix = estimated ? "~" : "";
	const pctText = percent == null ? "占比未知" : `${prefix}${Math.max(0, Math.min(100, percent)).toFixed(1)}%`;
	return `${prefix}${formatCompactTokens(roundedTokens)} / ${formatCompactTokens(contextWindow)}（${pctText}）`;
}

/** 按真实返回的非零字段正序生成堆叠条与明细段，映射与上下文洞察一致的语义色，不伪造空字段。 */
export function buildContextBreakdownSegments(breakdown: ContextBreakdownInput | null | undefined): {
	segments: ContextBreakdownSegment[];
	total: number;
} {
	if (!breakdown) return { segments: [], total: 0 };
	const compaction = Math.max(0, breakdown.compactionSummary ?? 0);
	const branch = Math.max(0, breakdown.branchSummary ?? 0);
	const dialog = Math.max(0, breakdown.messages ?? 0) + Math.max(0, breakdown.streamingDelta ?? 0);
	const raw = [
		{
			key: "system",
			label: "系统提示词",
			value: Math.max(0, breakdown.system ?? 0),
			color: "var(--context-cat-sys)",
		},
		{
			key: "tool_definitions",
			label: "工具定义",
			value: Math.max(0, breakdown.toolDefinitions ?? 0),
			color: "var(--context-cat-tool-def)",
		},
		{
			key: "skills",
			label: "技能注入",
			value: Math.max(0, breakdown.skills ?? 0),
			color: "var(--context-cat-skill)",
		},
		{
			key: "hooks",
			label: "Hooks 注入",
			value: Math.max(0, breakdown.hooks ?? 0),
			color: "var(--context-cat-inject)",
		},
		{ key: "compaction_summary", label: "压缩摘要", value: compaction, color: "var(--context-cat-summary)" },
		{ key: "branch_summary", label: "分支摘要", value: branch, color: "var(--context-cat-summary)" },
		{ key: "messages", label: "对话消息", value: dialog, color: "var(--context-cat-dialog)" },
		{
			key: "thinking",
			label: "模型思考",
			value: Math.max(0, breakdown.thinking ?? 0),
			color: "var(--context-cat-thinking)",
		},
		{
			key: "tool_calls",
			label: "工具调用",
			value: Math.max(0, breakdown.toolCalls ?? 0),
			color: "var(--context-cat-tool-call)",
		},
		{
			key: "tool_results",
			label: "工具结果",
			value: Math.max(0, breakdown.toolResults ?? 0),
			color: "var(--context-cat-tool-result)",
		},
	].filter((item) => item.value > 0);
	const total = raw.reduce((sum, item) => sum + item.value, 0);
	const segments: ContextBreakdownSegment[] = raw.map((item) => {
		const rounded = total > 0 ? Math.round((item.value / total) * 100) : 0;
		const pctLabel = rounded === 0 && item.value > 0 ? "<1%" : `${rounded}%`;
		return { ...item, pctLabel };
	});
	return { segments, total };
}
