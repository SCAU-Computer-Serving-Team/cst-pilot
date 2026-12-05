import { type RefObject, useLayoutEffect } from "react";
import { readDurationMs, readEasing } from "./motion-tokens";

const DRAG_INTENT_PX = 8;
const DISMISS_DISTANCE_RATIO = 0.35;
const DISMISS_VELOCITY_PX_PER_SEC = 380;
const VELOCITY_WINDOW_MS = 90;

/** Apple 风格边界橡皮筋阻尼：拖过自然边界越远阻力越大，消除硬撞墙感。 */
export function rubberband(overshoot: number, dimension: number, constant = 0.32): number {
	if (dimension <= 0) return 0;
	return (overshoot * dimension * constant) / (dimension + constant * Math.abs(overshoot));
}

/** 速度动量投射（指数衰减模型，决定轻甩是否越过收起阈值）。 */
export function projectMomentum(velocityPxPerSec: number, decelerationRate = 0.992): number {
	return ((velocityPxPerSec / 1000) * decelerationRate) / (1 - decelerationRate);
}

/**
 * 窄屏侧栏抽屉 1:1 跟手滑退与遮罩联动 Hook：
 * - 拖拽期间直接写 `element.style.transform` 与遮罩 `opacity`，零 React 重渲染、零继承 CSS 变量重算；
 * - 向右过拖触发渐进橡皮筋阻尼，向左轻甩或过阈按实时位置与速度交接给 WAAPI 收尾；
 * - 纵向滑动列表时自动让位给原生滚动。
 */
export function useDrawerGesture({
	active,
	drawerRef,
	backdropRef,
	onDismiss,
}: {
	active: boolean;
	drawerRef: RefObject<HTMLElement | null>;
	backdropRef: RefObject<HTMLDivElement | null>;
	onDismiss: () => void;
}) {
	useLayoutEffect(() => {
		if (!active) return;
		const drawer = drawerRef.current;
		if (!drawer) return;

		let pointerId: number | null = null;
		let startX = 0;
		let startY = 0;
		let width = 248;
		let dragging = false;
		let lockedVertical = false;
		let currentDx = 0;
		let samples: Array<{ x: number; t: number }> = [];
		let activeAnims: Animation[] = [];
		let originDx = 0;
		let suppressClick = false;
		const motion = window.matchMedia("(prefers-reduced-motion: reduce)");

		const cancelAnims = () => {
			for (const anim of activeAnims) anim.cancel();
			activeAnims = [];
		};

		const clearInline = () => {
			drawer.style.removeProperty("transform");
			drawer.style.removeProperty("transition");
			const backdrop = backdropRef.current;
			if (backdrop) {
				backdrop.style.removeProperty("opacity");
				backdrop.style.removeProperty("transition");
			}
		};

		const computeVelocity = (now: number): number => {
			const cutoff = now - VELOCITY_WINDOW_MS;
			while (samples.length && samples[0]!.t < cutoff) samples.shift();
			if (samples.length < 2) return 0;
			const first = samples[0]!;
			const last = samples[samples.length - 1]!;
			const dt = last.t - first.t;
			if (dt <= 0) return 0;
			return ((last.x - first.x) / dt) * 1000;
		};

		const onPointerDown = (event: PointerEvent) => {
			if (pointerId !== null) return;
			if (event.pointerType === "mouse" && event.button !== 0) return;
			suppressClick = false;
			const target = event.target as HTMLElement | null;
			if (target?.closest("input, textarea, select, [contenteditable='true']")) return;
			pointerId = event.pointerId;
			startX = event.clientX;
			startY = event.clientY;
			width = Math.max(180, drawer.getBoundingClientRect().width || 248);
			dragging = false;
			lockedVertical = false;
			currentDx = 0;
			samples = [{ x: event.clientX, t: event.timeStamp }];
		};

		const onPointerMove = (event: PointerEvent) => {
			if (pointerId !== event.pointerId || lockedVertical) return;
			const rawDx = event.clientX - startX;
			const rawDy = event.clientY - startY;
			if (!dragging) {
				const absX = Math.abs(rawDx);
				const absY = Math.abs(rawDy);
				if (absX < DRAG_INTENT_PX && absY < DRAG_INTENT_PX) return;
				if (absY > absX) {
					lockedVertical = true;
					pointerId = null;
					return;
				}
				const transform = getComputedStyle(drawer).transform;
				originDx = transform === "none" ? 0 : new DOMMatrixReadOnly(transform).m41;
				cancelAnims();
				dragging = true;
				suppressClick = true;
				drawer.style.transition = "none";
				if (backdropRef.current) backdropRef.current.style.transition = "none";
				try {
					drawer.setPointerCapture(event.pointerId);
				} catch {
					/* 合成事件不支持捕获时静默降级 */
				}
			}
			const proposed = rawDx + originDx;
			const anchor = Math.max(0, originDx);
			const dx =
				proposed <= anchor ? Math.max(-width, proposed) : anchor + rubberband(proposed - anchor, width, 0.25);
			currentDx = dx;
			drawer.style.transform = `translate3d(${dx}px, 0, 0)`;
			const backdrop = backdropRef.current;
			if (backdrop) {
				const progress = Math.max(0, Math.min(1, 1 + Math.min(0, dx) / width));
				backdrop.style.opacity = String(progress);
			}
			samples.push({ x: event.clientX, t: event.timeStamp });
			if (samples.length > 8) samples.shift();
		};

		const finishDrag = (event: PointerEvent, cancelled: boolean) => {
			if (pointerId !== event.pointerId) return;
			const wasDragging = dragging;
			const dx = currentDx;
			pointerId = null;
			dragging = false;
			lockedVertical = false;
			try {
				if (drawer.hasPointerCapture(event.pointerId)) drawer.releasePointerCapture(event.pointerId);
			} catch {
				/* 忽略释放失败 */
			}
			if (!wasDragging) return;

			const velocity = cancelled ? 0 : computeVelocity(event.timeStamp);
			const projected = dx + projectMomentum(velocity, 0.992);
			const shouldDismiss =
				!cancelled &&
				(dx <= -width * DISMISS_DISTANCE_RATIO ||
					velocity <= -DISMISS_VELOCITY_PX_PER_SEC ||
					projected <= -width * 0.55);

			const backdrop = backdropRef.current;
			const currentOpacity = backdrop ? Number.parseFloat(backdrop.style.opacity || "1") : 1;

			if (shouldDismiss) {
				// Keep the dragged pose until the closed state commits. Cleanup hands it to the CSS exit transition.
				void getComputedStyle(drawer).transform;
				onDismiss();
				return;
			}
			clearInline();
			if (motion.matches || typeof drawer.animate !== "function") return;

			const duration = readDurationMs(drawer, "--normal", 240);
			const easing = readEasing(drawer);
			const dAnim = drawer.animate(
				[{ transform: `translate3d(${dx}px, 0, 0)` }, { transform: "translate3d(0, 0, 0)" }],
				{ duration, easing },
			);
			const batch = [dAnim];
			if (backdrop)
				batch.push(backdrop.animate([{ opacity: currentOpacity }, { opacity: 1 }], { duration, easing }));
			activeAnims = batch;
			void Promise.allSettled(batch.map((anim) => anim.finished)).then(() => {
				if (activeAnims === batch) activeAnims = [];
			});
		};

		const onPointerUp = (event: PointerEvent) => finishDrag(event, false);
		const onPointerCancel = (event: PointerEvent) => finishDrag(event, true);
		const onLostCapture = (event: PointerEvent) => {
			if (event.target === drawer) finishDrag(event, true);
		};
		const onClick = (event: MouseEvent) => {
			if (!suppressClick || event.detail === 0) return;
			suppressClick = false;
			event.preventDefault();
			event.stopPropagation();
		};
		const onMotionChange = () => {
			if (motion.matches) cancelAnims();
		};

		drawer.addEventListener("pointerdown", onPointerDown);
		drawer.addEventListener("pointermove", onPointerMove);
		drawer.addEventListener("lostpointercapture", onLostCapture);
		drawer.addEventListener("click", onClick, true);
		window.addEventListener("pointerup", onPointerUp);
		window.addEventListener("pointercancel", onPointerCancel);
		motion.addEventListener("change", onMotionChange);
		return () => {
			cancelAnims();
			clearInline();
			drawer.removeEventListener("pointerdown", onPointerDown);
			drawer.removeEventListener("pointermove", onPointerMove);
			drawer.removeEventListener("lostpointercapture", onLostCapture);
			drawer.removeEventListener("click", onClick, true);
			window.removeEventListener("pointerup", onPointerUp);
			window.removeEventListener("pointercancel", onPointerCancel);
			motion.removeEventListener("change", onMotionChange);
			if (pointerId !== null && drawer.hasPointerCapture(pointerId)) drawer.releasePointerCapture(pointerId);
		};
	}, [active, drawerRef, backdropRef, onDismiss]);
}
