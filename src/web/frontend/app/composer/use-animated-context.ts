import { useEffect, useRef, useState } from "react";
import { CONTEXT_SPRING_OMEGA, stepCriticallyDampedSpring } from "./context-spring";

export interface AnimatedContextInput {
	sessionKey: string;
	active: boolean;
	tokens: number | null;
	percent: number | null;
	cacheHitRate: number | null;
}

export interface AnimatedContextDisplay {
	tokens: number | null;
	percent: number | null;
	barRatio: number;
	cacheHitRate: number | null;
}

interface ScalarSpring {
	pos: number;
	vel: number;
	target: number;
	hasValue: boolean;
}

function emptySpring(): ScalarSpring {
	return { pos: 0, vel: 0, target: 0, hasValue: false };
}

function prefersReducedMotion(): boolean {
	return typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

/**
 * 同步驱动 h5jG6d 浮层内的 token 数值、百分比、进度条与缓存命中率。
 * - 切会话、首次出现数值、浮层从关闭重新展开或减少动效开启时立即对齐，避免虚假从 0 爬升或重放陈旧数值；
 * - 浮层打开期间收到流式/工具/压缩更新时，所有读数与进度条沿同一临界阻尼弹簧平滑追随，零过冲且可随时无顿挫重定向。
 */
export function useAnimatedContextMetrics(input: AnimatedContextInput): AnimatedContextDisplay {
	const { sessionKey, active, tokens, percent, cacheHitRate } = input;
	const targetPct = percent == null ? null : Math.max(0, Math.min(100, percent));
	const targetCachePct = cacheHitRate == null ? null : Math.max(0, Math.min(100, cacheHitRate * 100));

	const [display, setDisplay] = useState<AnimatedContextDisplay>(() => ({
		tokens,
		percent: targetPct,
		barRatio: (targetPct ?? 0) / 100,
		cacheHitRate,
	}));

	const stateRef = useRef<{
		sessionKey: string;
		wasActive: boolean;
		tokens: ScalarSpring;
		percent: ScalarSpring;
		cachePct: ScalarSpring;
		rafId: number | null;
		lastMs: number | null;
	}>({
		sessionKey,
		wasActive: active,
		tokens: emptySpring(),
		percent: emptySpring(),
		cachePct: emptySpring(),
		rafId: null,
		lastMs: null,
	});

	useEffect(() => {
		const st = stateRef.current;
		const stopRaf = () => {
			if (st.rafId != null) {
				window.cancelAnimationFrame(st.rafId);
				st.rafId = null;
			}
			st.lastMs = null;
		};

		const sessionChanged = st.sessionKey !== sessionKey;
		const reopened = active && !st.wasActive;
		const reduced = prefersReducedMotion();
		st.sessionKey = sessionKey;
		st.wasActive = active;

		const snapAll = () => {
			stopRaf();
			if (tokens == null) {
				st.tokens = emptySpring();
			} else {
				st.tokens = { pos: tokens, vel: 0, target: tokens, hasValue: true };
			}
			if (targetPct == null) {
				st.percent = emptySpring();
			} else {
				st.percent = { pos: targetPct, vel: 0, target: targetPct, hasValue: true };
			}
			if (targetCachePct == null) {
				st.cachePct = emptySpring();
			} else {
				st.cachePct = { pos: targetCachePct, vel: 0, target: targetCachePct, hasValue: true };
			}
			setDisplay({
				tokens,
				percent: targetPct,
				barRatio: (targetPct ?? 0) / 100,
				cacheHitRate,
			});
		};

		// 浮层关闭、切会话、刚展开或开启减少动效时直接同步，零 rAF 占用。
		if (!active || sessionChanged || reopened || reduced) {
			snapAll();
			return stopRaf;
		}

		let needsAnim = false;
		const syncScalar = (slot: ScalarSpring, next: number | null, posEps: number, velEps: number) => {
			if (next == null) {
				slot.hasValue = false;
				slot.pos = 0;
				slot.vel = 0;
				slot.target = 0;
				return;
			}
			if (!slot.hasValue) {
				slot.hasValue = true;
				slot.pos = next;
				slot.vel = 0;
				slot.target = next;
				return;
			}
			slot.target = next;
			if (Math.abs(slot.pos - next) > posEps || Math.abs(slot.vel) > velEps) {
				needsAnim = true;
			} else {
				slot.pos = next;
				slot.vel = 0;
			}
		};

		syncScalar(st.tokens, tokens, 0.45, 10.0);
		syncScalar(st.percent, targetPct, 0.02, 0.5);
		syncScalar(st.cachePct, targetCachePct, 0.02, 0.5);

		if (!needsAnim) {
			stopRaf();
			setDisplay({
				tokens,
				percent: targetPct,
				barRatio: (targetPct ?? 0) / 100,
				cacheHitRate,
			});
			return stopRaf;
		}

		const tick = (nowMs: number) => {
			const dtSec = st.lastMs == null ? 1 / 60 : (nowMs - st.lastMs) / 1000;
			st.lastMs = nowMs;

			let stillMoving = false;
			if (st.tokens.hasValue) {
				const next = stepCriticallyDampedSpring(
					st.tokens.pos,
					st.tokens.vel,
					st.tokens.target,
					dtSec,
					CONTEXT_SPRING_OMEGA,
					0.45,
					10.0,
				);
				st.tokens.pos = Math.max(0, next.pos);
				st.tokens.vel = next.vel;
				if (!next.settled) stillMoving = true;
			}
			if (st.percent.hasValue) {
				const next = stepCriticallyDampedSpring(
					st.percent.pos,
					st.percent.vel,
					st.percent.target,
					dtSec,
					CONTEXT_SPRING_OMEGA,
					0.02,
					0.5,
				);
				st.percent.pos = Math.max(0, Math.min(100, next.pos));
				st.percent.vel = next.vel;
				if (!next.settled) stillMoving = true;
			}
			if (st.cachePct.hasValue) {
				const next = stepCriticallyDampedSpring(
					st.cachePct.pos,
					st.cachePct.vel,
					st.cachePct.target,
					dtSec,
					CONTEXT_SPRING_OMEGA,
					0.02,
					0.5,
				);
				st.cachePct.pos = Math.max(0, Math.min(100, next.pos));
				st.cachePct.vel = next.vel;
				if (!next.settled) stillMoving = true;
			}

			setDisplay({
				tokens: st.tokens.hasValue ? Math.round(st.tokens.pos) : null,
				percent: st.percent.hasValue ? st.percent.pos : null,
				barRatio: st.percent.hasValue ? st.percent.pos / 100 : 0,
				cacheHitRate: st.cachePct.hasValue ? st.cachePct.pos / 100 : null,
			});

			if (stillMoving) {
				st.rafId = window.requestAnimationFrame(tick);
			} else {
				st.rafId = null;
				st.lastMs = null;
			}
		};

		if (st.rafId == null) {
			st.lastMs = null;
			st.rafId = window.requestAnimationFrame(tick);
		}
		return stopRaf;
	}, [sessionKey, active, tokens, targetPct, targetCachePct, cacheHitRate]);

	return display;
}
