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
	return `${prefix}${roundedTokens.toLocaleString("zh-CN")} / ${contextWindow.toLocaleString("zh-CN")} (${pctText})`;
}
