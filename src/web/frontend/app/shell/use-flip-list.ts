import { useCallback, useLayoutEffect, useRef } from "react";
import { readDurationMs, readEasing } from "./motion-tokens";

/**
 * 轻量可中断 WAAPI FLIP 列表补位 Hook（对齐 storybook.html `flip`：250ms --ease-in-out）。
 * - 重排、插入或删除前调用 `capture()` 采样各元素当前屏幕坐标；
 * - 布局提交后以合成层 `translate3d` 从当前位置滑移到新位置，连续触发时从当前可视位置无缝接续。
 */
export function useFlipList(orderKey: string, durationToken = "--normal", fallbackMs = 250) {
	const itemsRef = useRef<Map<string, HTMLElement>>(new Map());
	const prevRectsRef = useRef<Map<string, DOMRect>>(new Map());
	const animationsRef = useRef<Map<HTMLElement, Animation>>(new Map());

	const register = useCallback(
		(key: string) => (node: HTMLElement | null) => {
			if (node) itemsRef.current.set(key, node);
			else itemsRef.current.delete(key);
		},
		[],
	);

	const capture = useCallback(() => {
		const snapshot = new Map<string, DOMRect>();
		for (const [key, el] of itemsRef.current) {
			if (el.isConnected) snapshot.set(key, el.getBoundingClientRect());
		}
		prevRectsRef.current = snapshot;
	}, []);

	// biome-ignore lint/correctness/useExhaustiveDependencies: orderKey 作为列表重排触发信号。
	useLayoutEffect(() => {
		const prevRects = prevRectsRef.current;
		prevRectsRef.current = new Map();
		if (prevRects.size === 0) return;
		if (typeof window === "undefined" || window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;

		const duration = readDurationMs(document.documentElement, durationToken, fallbackMs);
		if (duration <= 0) return;
		const easing = readEasing(document.documentElement, "--ease-in-out", "cubic-bezier(0.45, 0, 0.55, 1)");

		for (const [key, el] of itemsRef.current) {
			if (!el.isConnected || typeof el.animate !== "function") continue;
			const before = prevRects.get(key);
			if (!before) continue;
			const existing = animationsRef.current.get(el);
			existing?.cancel();
			animationsRef.current.delete(el);
			const after = el.getBoundingClientRect();
			const dx = before.left - after.left;
			const dy = before.top - after.top;
			if (Math.abs(dx) < 0.5 && Math.abs(dy) < 0.5) continue;
			const anim = el.animate(
				[{ transform: `translate3d(${dx}px, ${dy}px, 0)` }, { transform: "translate3d(0, 0, 0)" }],
				{ duration, easing },
			);
			animationsRef.current.set(el, anim);
			void anim.finished.finally(() => {
				if (animationsRef.current.get(el) === anim) animationsRef.current.delete(el);
			});
		}
	}, [orderKey, durationToken, fallbackMs]);

	useLayoutEffect(
		() => () => {
			for (const anim of animationsRef.current.values()) anim.cancel();
			animationsRef.current.clear();
		},
		[],
	);

	return { register, capture, itemsRef };
}
