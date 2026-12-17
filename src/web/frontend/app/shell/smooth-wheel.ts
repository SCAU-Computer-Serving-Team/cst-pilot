import { type RefObject, useEffect, useRef } from "react";

const SPRING_OMEGA = 22.0;
const HIGH_RES_OMEGA = 36.0;
const INITIAL_VELOCITY_RATIO = 0.62;
const RAPID_WINDOW_MS = 160;
const ACCEL_PER_NOTCH = 0.28;
const MAX_ACCEL_MULTIPLIER = 3.2;
const BLUR_DEADZONE_PX_S = 1400;
const BLUR_RAMP_SPAN_PX_S = 3400;
const MAX_DIRECTIONAL_BLUR_Y_PX = 0.85;
const BLUR_EPS_PX = 0.05;
const MAX_DT_SECS = 0.05;
const DEFAULT_DT0_SECS = 1 / 120;
const LINE_HEIGHT_PX = 32;
const WHEEL_KEYS = new Set(["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", " "]);
const SVG_NS = "http://www.w3.org/2000/svg";

interface VerticalBlurSlot {
	id: string;
	feBlur: SVGFEGaussianBlurElement;
	release: () => void;
}

let blurSvgRoot: SVGSVGElement | null = null;
let blurDefsRoot: SVGDefsElement | null = null;
let blurFilterSeq = 0;
let blurSlotCount = 0;

function acquireVerticalBlurSlot(): VerticalBlurSlot | null {
	if (typeof document === "undefined" || !document.body) return null;
	if (!blurSvgRoot || !blurSvgRoot.isConnected) {
		const svg = document.createElementNS(SVG_NS, "svg");
		svg.setAttribute("aria-hidden", "true");
		svg.setAttribute("data-cst-scroll-blur-defs", "true");
		svg.style.position = "fixed";
		svg.style.width = "0";
		svg.style.height = "0";
		svg.style.pointerEvents = "none";
		svg.style.overflow = "hidden";
		const defs = document.createElementNS(SVG_NS, "defs");
		svg.appendChild(defs);
		document.body.appendChild(svg);
		blurSvgRoot = svg;
		blurDefsRoot = defs;
	}
	const defs = blurDefsRoot;
	if (!defs) return null;
	const id = `cst-scroll-blur-${++blurFilterSeq}`;
	const filter = document.createElementNS(SVG_NS, "filter");
	filter.setAttribute("id", id);
	filter.setAttribute("x", "-2%");
	filter.setAttribute("y", "-6%");
	filter.setAttribute("width", "104%");
	filter.setAttribute("height", "112%");
	filter.setAttribute("color-interpolation-filters", "sRGB");
	const feBlur = document.createElementNS(SVG_NS, "feGaussianBlur");
	feBlur.setAttribute("stdDeviation", "0 0");
	feBlur.setAttribute("edgeMode", "duplicate");
	filter.appendChild(feBlur);
	defs.appendChild(filter);
	blurSlotCount += 1;
	let released = false;
	return {
		id,
		feBlur,
		release: () => {
			if (released) return;
			released = true;
			filter.remove();
			blurSlotCount = Math.max(0, blurSlotCount - 1);
			if (blurSlotCount === 0 && blurSvgRoot) {
				blurSvgRoot.remove();
				blurSvgRoot = null;
				blurDefsRoot = null;
			}
		},
	};
}

export type WheelInputKind = "discrete" | "high-res-wheel" | "native";

/**
 * Classifies browser WheelEvent inputs so precision touchpads pass straight through to the
 * browser compositor (1:1 zero latency), while discrete stepped mouse wheels and free-spin
 * high-res wheels get smooth critically damped spring motion at native display refresh rate.
 */
export function classifyWheelInput(
	deltaMode: number,
	deltaX: number,
	deltaY: number,
	intervalMs: number,
): WheelInputKind {
	if (Math.abs(deltaY) < 1e-4) return "native";
	if (Math.abs(deltaX) > Math.abs(deltaY) * 0.25) return "native";
	if (deltaMode === 1 || deltaMode === 2) {
		return Math.abs(deltaY) < 1.25 && intervalMs < 40 ? "high-res-wheel" : "discrete";
	}
	const absY = Math.abs(deltaY);
	if (absY < 48) return "native";
	if (absY < 85 && intervalMs < 35) return "high-res-wheel";
	return "discrete";
}

function normalizeWheelDeltaPx(deltaMode: number, deltaY: number, viewportHeight: number): number {
	if (deltaMode === 1) return deltaY * LINE_HEIGHT_PX;
	if (deltaMode === 2) return deltaY * Math.max(viewportHeight * 0.85, 240);
	return deltaY;
}

/**
 * Analytical closed-form critically damped spring matching Desktop GPUI and Built-in TUI physics:
 * peak velocity at t=0 (zero ease-in sluggishness), strictly monotonic zero overshoot,
 * bounded rapid-flick acceleration (up to 3.2x), instant momentum cancellation on reversal,
 * and velocity-gated pure vertical motion blur (0px at <=1400px/s, quadratic up to 0.85px on fast flicks).
 */
export class SmoothWheelPhysics {
	active = false;
	current = 0;
	target = 0;
	velocity = 0;
	private omega = SPRING_OMEGA;
	private lastTickMs: number | null = null;
	private lastWheelMs: number | null = null;
	private lastWheelDir = 0;
	private rapidStreak = 0;
	private preSteppedDt = 0;

	cancel(): void {
		this.active = false;
		this.velocity = 0;
		this.omega = SPRING_OMEGA;
		this.lastTickMs = null;
		this.lastWheelDir = 0;
		this.rapidStreak = 0;
		this.preSteppedDt = 0;
	}

	/**
	 * Pure vertical motion-blur radius in CSS pixels: strictly 0px inside reading speeds
	 * (`|vy| <= 1400 px/s`) or under reduced motion, rising quadratically to `<= 0.85px` during
	 * fast scroll bursts so normal browsing stays razor-sharp and fast flicks feel silky.
	 */
	directionalBlurYPx(reducedMotion: boolean): number {
		if (reducedMotion || !this.active) return 0;
		const speed = Math.abs(this.velocity);
		if (speed <= BLUR_DEADZONE_PX_S) return 0;
		const t = Math.min(1, (speed - BLUR_DEADZONE_PX_S) / BLUR_RAMP_SPAN_PX_S);
		return t * t * MAX_DIRECTIONAL_BLUR_Y_PX;
	}

	private integrate(dt: number): void {
		const omega = this.omega;
		const x = this.current - this.target;
		const v = this.velocity;
		const e = Math.exp(-omega * dt);
		const nextX = (x + (v + omega * x) * dt) * e;
		const nextV = (v - omega * (v + omega * x) * dt) * e;
		this.current = this.target + nextX;
		this.velocity = nextV;
	}

	onWheelDelta(
		nowMs: number,
		deltaPx: number,
		currentTop: number,
		maxScroll: number,
		maxLeadPx: number,
		posEps: number,
		dt0Secs: number,
		highRes: boolean,
	): number {
		const maxVal = Math.max(0, maxScroll);
		const cur = Math.min(Math.max(currentTop, 0), maxVal);
		const dir = deltaPx > 0 ? 1 : deltaPx < 0 ? -1 : 0;
		const prevWheelMs = this.lastWheelMs;
		this.lastWheelMs = nowMs;

		// Programmatic scrolling has a target but no preceding wheel event.
		const motionDir = this.lastWheelDir || (this.active ? Math.sign(this.target - cur || this.velocity) : 0);
		const reversed = dir !== 0 && motionDir !== 0 && dir !== motionDir;
		const rapidSameDir =
			!highRes &&
			dir !== 0 &&
			dir === this.lastWheelDir &&
			prevWheelMs !== null &&
			nowMs - prevWheelMs <= RAPID_WINDOW_MS;

		if (reversed) {
			this.rapidStreak = 0;
			this.current = cur;
			this.target = cur;
			this.velocity = 0;
			this.preSteppedDt = 0;
		} else if (rapidSameDir) {
			this.rapidStreak = Math.min(this.rapidStreak + 1, 12);
		} else {
			this.rapidStreak = 0;
		}
		if (dir !== 0) {
			this.lastWheelDir = dir;
		}

		const accel = highRes ? 1.0 : Math.min(1.0 + this.rapidStreak * ACCEL_PER_NOTCH, MAX_ACCEL_MULTIPLIER);
		const scaledDelta = deltaPx * accel;
		this.omega = highRes ? HIGH_RES_OMEGA : SPRING_OMEGA;

		if (!this.active) {
			this.current = cur;
			this.target = cur;
			this.velocity = 0;
		} else if (this.lastTickMs !== null && !reversed) {
			const elapsed = Math.max(0, (nowMs - this.lastTickMs) / 1000);
			const dt = Math.min(Math.max(0, elapsed - this.preSteppedDt), MAX_DT_SECS);
			if (dt > 1e-4) {
				this.integrate(dt);
				this.current = Math.min(Math.max(this.current, 0), maxVal);
			}
			this.preSteppedDt = 0;
		}

		const nextTarget = Math.min(
			Math.max(this.target + scaledDelta, Math.max(0, this.current - maxLeadPx)),
			Math.min(maxVal, this.current + maxLeadPx),
		);
		this.target = Math.min(Math.max(nextTarget, 0), maxVal);

		if (Math.abs(this.target - this.current) <= posEps) {
			this.current = this.target;
			this.cancel();
			return this.current;
		}

		const kickVel = (this.target - this.current) * this.omega * INITIAL_VELOCITY_RATIO;
		if (Math.abs(this.velocity) < Math.abs(kickVel) || Math.sign(this.velocity) !== Math.sign(kickVel)) {
			this.velocity = kickVel;
		}

		const dt0 = Math.min(Math.max(dt0Secs, 1 / 360), 1 / 60);
		this.integrate(dt0);
		this.current = Math.min(Math.max(this.current, 0), maxVal);
		this.active = true;
		this.lastTickMs = nowMs;
		this.preSteppedDt = dt0;
		return this.current;
	}

	animateTo(
		nowMs: number,
		currentTop: number,
		targetTop: number,
		maxScroll: number,
		posEps: number,
		dt0Secs: number,
	): number | null {
		const maxVal = Math.max(0, maxScroll);
		const cur = Math.min(Math.max(currentTop, 0), maxVal);
		const goal = Math.min(Math.max(targetTop, 0), maxVal);
		if (Math.abs(goal - cur) <= posEps) {
			this.cancel();
			return null;
		}
		this.current = cur;
		this.target = goal;
		this.omega = SPRING_OMEGA;
		this.velocity = (goal - cur) * SPRING_OMEGA * INITIAL_VELOCITY_RATIO;
		this.lastWheelDir = 0;
		this.rapidStreak = 0;

		const dt0 = Math.min(Math.max(dt0Secs, 1 / 360), 1 / 60);
		this.integrate(dt0);
		this.current = Math.min(Math.max(this.current, 0), maxVal);
		this.active = true;
		this.lastTickMs = nowMs;
		this.preSteppedDt = dt0;
		return this.current;
	}

	advanceFrame(
		nowMs: number,
		maxScroll: number,
		posEps: number,
		velEps: number,
	): { position: number; keepGoing: boolean } | null {
		if (!this.active) return null;
		const maxVal = Math.max(0, maxScroll);
		this.target = Math.min(Math.max(this.target, 0), maxVal);

		let dt = DEFAULT_DT0_SECS;
		if (this.lastTickMs !== null) {
			const rawDt = Math.max(0, (nowMs - this.lastTickMs) / 1000);
			if (this.preSteppedDt > 0) {
				const residual = rawDt - this.preSteppedDt;
				this.preSteppedDt = 0;
				if (residual <= 0.0005) {
					this.lastTickMs = nowMs;
					return { position: this.current, keepGoing: true };
				}
				dt = Math.min(residual, MAX_DT_SECS);
			} else {
				dt = Math.min(rawDt, MAX_DT_SECS);
			}
		}
		this.lastTickMs = nowMs;

		if (dt > 1e-5) {
			this.integrate(dt);
		}

		let hitBoundary = false;
		if (this.current <= 0 && this.target <= 0) {
			this.current = 0;
			hitBoundary = true;
		} else if (this.current >= maxVal && this.target >= maxVal) {
			this.current = maxVal;
			hitBoundary = true;
		} else {
			this.current = Math.min(Math.max(this.current, 0), maxVal);
		}

		const remaining = Math.abs(this.target - this.current);
		if (hitBoundary || (remaining <= posEps && Math.abs(this.velocity) <= velEps)) {
			const finalPos = this.target;
			this.current = finalPos;
			this.cancel();
			return { position: finalPos, keepGoing: false };
		}
		return { position: this.current, keepGoing: true };
	}
}

function canNestedScrollableConsume(target: EventTarget | null, container: HTMLElement, deltaY: number): boolean {
	let node = target instanceof HTMLElement ? target : target instanceof Node ? target.parentElement : null;
	while (node && node !== container) {
		const style = window.getComputedStyle(node);
		const overflowY = style.overflowY;
		if (
			(overflowY === "auto" || overflowY === "scroll" || overflowY === "overlay") &&
			node.scrollHeight > node.clientHeight + 1
		) {
			const maxTop = node.scrollHeight - node.clientHeight;
			if ((deltaY < 0 && node.scrollTop > 0.5) || (deltaY > 0 && node.scrollTop < maxTop - 0.5)) {
				return true;
			}
		}
		node = node.parentElement;
	}
	return false;
}

export interface SmoothWheelOptions {
	blurTargetRef?: RefObject<HTMLElement | null>;
	attachKey?: unknown;
	onUserWheel?: (deltaY: number) => void;
	onUserInterrupt?: (source: "pointer" | "touch" | "key", key?: string) => void;
	onSettle?: (settledTop: number, maxScroll: number, lastDeltaY: number) => void;
}

export interface SmoothWheelHandle {
	cancel: () => void;
	animateToBottom: (onDone?: () => void) => void;
	isAnimating: () => boolean;
}

/**
 * Attaches high-refresh-rate critically damped spring mouse-wheel smoothing and velocity-gated
 * pure vertical motion blur to a scrollable container while leaving precision trackpads,
 * pinch-zoom, nested scrollables, and `prefers-reduced-motion: reduce` untouched.
 */
export function useSmoothWheel(ref: RefObject<HTMLElement | null>, options?: SmoothWheelOptions): SmoothWheelHandle {
	const optionsRef = useRef(options);
	optionsRef.current = options;
	const attachKey = options?.attachKey ?? true;

	const stateRef = useRef({
		physics: new SmoothWheelPhysics(),
		rafId: null as number | null,
		lastAppliedTop: null as number | null,
		lastDeltaY: 0,
		lastWheelTs: null as number | null,
		estimatedFrameSecs: DEFAULT_DT0_SECS,
		lastRafTs: null as number | null,
		settleCallback: null as (() => void) | null,
		blurSlot: null as VerticalBlurSlot | null,
		appliedBlurTarget: null as HTMLElement | null,
		lastBlurAttr: "",
	});

	const controllerRef = useRef<{
		handle: SmoothWheelHandle;
		scheduleTick: () => void;
		syncBlur: (reducedMotion: boolean) => void;
		releaseBlurSlot: () => void;
	} | null>(null);

	if (controllerRef.current === null) {
		const clearBlur = () => {
			const st = stateRef.current;
			if (st.appliedBlurTarget) {
				st.appliedBlurTarget.style.filter = "";
				st.appliedBlurTarget = null;
			}
			if (st.blurSlot && st.lastBlurAttr !== "0 0") {
				st.blurSlot.feBlur.setAttribute("stdDeviation", "0 0");
				st.lastBlurAttr = "0 0";
			}
		};

		const syncBlur = (reducedMotion: boolean) => {
			const st = stateRef.current;
			const blurY = st.physics.directionalBlurYPx(reducedMotion);
			if (blurY < BLUR_EPS_PX) {
				clearBlur();
				return;
			}
			const explicitTarget = optionsRef.current?.blurTargetRef;
			const target = explicitTarget ? explicitTarget.current : ref.current;
			if (!target || (!explicitTarget && target.classList.contains("tier-2-glass"))) {
				clearBlur();
				return;
			}
			if (!st.blurSlot) {
				st.blurSlot = acquireVerticalBlurSlot();
			}
			const slot = st.blurSlot;
			if (!slot) {
				clearBlur();
				return;
			}
			if (st.appliedBlurTarget && st.appliedBlurTarget !== target) {
				st.appliedBlurTarget.style.filter = "";
			}
			const snapped = Math.round(blurY * 20) / 20;
			const nextAttr = `0 ${snapped.toFixed(2)}`;
			if (st.lastBlurAttr !== nextAttr) {
				slot.feBlur.setAttribute("stdDeviation", nextAttr);
				st.lastBlurAttr = nextAttr;
			}
			const filterUrl = `url(#${slot.id})`;
			if (st.appliedBlurTarget !== target || target.style.filter !== filterUrl) {
				target.style.filter = filterUrl;
				st.appliedBlurTarget = target;
			}
		};

		const releaseBlurSlot = () => {
			clearBlur();
			const st = stateRef.current;
			if (st.blurSlot) {
				st.blurSlot.release();
				st.blurSlot = null;
				st.lastBlurAttr = "";
			}
		};

		const stop = () => {
			const st = stateRef.current;
			if (st.rafId !== null) {
				cancelAnimationFrame(st.rafId);
				st.rafId = null;
			}
			st.physics.cancel();
			st.lastAppliedTop = null;
			st.lastDeltaY = 0;
			st.lastRafTs = null;
			st.settleCallback = null;
			clearBlur();
		};

		const scheduleTick = () => {
			const st = stateRef.current;
			if (st.rafId !== null) return;
			const tick = (nowMs: number) => {
				st.rafId = null;
				const el = ref.current;
				if (!el || !st.physics.active) {
					stop();
					return;
				}
				if (st.lastRafTs !== null) {
					const interval = (nowMs - st.lastRafTs) / 1000;
					if (interval >= 1 / 360 && interval <= 1 / 40) {
						st.estimatedFrameSecs = st.estimatedFrameSecs * 0.75 + interval * 0.25;
					}
				}
				st.lastRafTs = nowMs;

				// Read layout metrics once before writing scrollTop (zero layout thrashing).
				const currentTop = el.scrollTop;
				const maxScroll = Math.max(0, el.scrollHeight - el.clientHeight);
				if (st.lastAppliedTop !== null && Math.abs(currentTop - st.lastAppliedTop) > 2.5) {
					stop();
					return;
				}
				const dpr = Math.max(window.devicePixelRatio || 1, 1);
				const posEps = Math.min(Math.max(0.5 / dpr, 0.2), 0.5);
				const velEps = 18;
				const step = st.physics.advanceFrame(nowMs, maxScroll, posEps, velEps);
				if (!step) {
					stop();
					return;
				}
				el.scrollTop = step.position;
				st.lastAppliedTop = el.scrollTop;
				if (step.keepGoing) {
					syncBlur(window.matchMedia("(prefers-reduced-motion: reduce)").matches);
					st.rafId = requestAnimationFrame(tick);
				} else {
					const lastDelta = st.lastDeltaY;
					const done = st.settleCallback;
					st.lastAppliedTop = null;
					st.lastDeltaY = 0;
					st.lastRafTs = null;
					st.settleCallback = null;
					clearBlur();
					done?.();
					optionsRef.current?.onSettle?.(el.scrollTop, maxScroll, lastDelta);
				}
			};
			st.rafId = requestAnimationFrame(tick);
		};

		controllerRef.current = {
			scheduleTick,
			syncBlur,
			releaseBlurSlot,
			handle: {
				cancel: stop,
				isAnimating: () => stateRef.current.physics.active,
				animateToBottom: (onDone?: () => void) => {
					const el = ref.current;
					if (!el) return;
					stop();
					const maxScroll = Math.max(0, el.scrollHeight - el.clientHeight);
					const reduced = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
					if (reduced || maxScroll <= 0.5) {
						el.scrollTop = maxScroll;
						onDone?.();
						return;
					}
					const runwayCap = Math.max(el.clientHeight * 2.5, 960);
					let curTop = el.scrollTop;
					if (maxScroll - curTop > runwayCap) {
						curTop = Math.max(0, maxScroll - Math.max(el.clientHeight * 1.6, 480));
						el.scrollTop = curTop;
					}
					const st = stateRef.current;
					const nowMs = performance.now();
					const dpr = Math.max(window.devicePixelRatio || 1, 1);
					const posEps = Math.min(Math.max(0.5 / dpr, 0.2), 0.5);
					const next = st.physics.animateTo(nowMs, curTop, maxScroll, maxScroll, posEps, st.estimatedFrameSecs);
					if (next === null) {
						el.scrollTop = maxScroll;
						onDone?.();
						return;
					}
					st.lastDeltaY = maxScroll - curTop;
					st.settleCallback = onDone ?? null;
					el.scrollTop = next;
					st.lastAppliedTop = el.scrollTop;
					syncBlur(false);
					scheduleTick();
				},
			},
		};
	}

	const controller = controllerRef.current;

	// biome-ignore lint/correctness/useExhaustiveDependencies: attachKey triggers rebinding when conditionally mounted scrollables appear
	useEffect(() => {
		const el = ref.current;
		if (!el) return;
		const st = stateRef.current;
		const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");

		const cancelAndNotify = (source: "pointer" | "touch" | "key", key?: string) => {
			controller.handle.cancel();
			optionsRef.current?.onUserInterrupt?.(source, key);
		};

		const onReducedMotionChange = () => {
			if (!reducedMotion.matches || !st.physics.active) return;
			const target = st.physics.target;
			const done = st.settleCallback;
			controller.handle.cancel();
			el.scrollTop = target;
			done?.();
		};

		const onWheel = (event: WheelEvent) => {
			if (event.ctrlKey || event.metaKey || event.defaultPrevented) return;
			if (canNestedScrollableConsume(event.target, el, event.deltaY)) return;

			const nowMs = performance.now();
			const intervalMs = st.lastWheelTs === null ? 1000 : nowMs - st.lastWheelTs;
			st.lastWheelTs = nowMs;

			const kind = classifyWheelInput(event.deltaMode, event.deltaX, event.deltaY, intervalMs);
			const deltaPx = normalizeWheelDeltaPx(event.deltaMode, event.deltaY, el.clientHeight);
			optionsRef.current?.onUserWheel?.(deltaPx);

			if (reducedMotion.matches || kind === "native") {
				controller.handle.cancel();
				return;
			}

			const maxScroll = Math.max(0, el.scrollHeight - el.clientHeight);
			if (maxScroll <= 0.5) {
				controller.handle.cancel();
				return;
			}

			const curTop = el.scrollTop;
			const atEdge = (deltaPx < 0 && curTop <= 0.5) || (deltaPx > 0 && curTop >= maxScroll - 0.5);
			if (atEdge) {
				controller.handle.cancel();
				return;
			}

			event.preventDefault();
			if (st.physics.active && st.lastAppliedTop !== null && Math.abs(curTop - st.lastAppliedTop) > 2.5) {
				st.physics.cancel();
			}

			const dpr = Math.max(window.devicePixelRatio || 1, 1);
			const posEps = Math.min(Math.max(0.5 / dpr, 0.2), 0.5);
			const maxLead = Math.max(el.clientHeight * 1.8, 24 * LINE_HEIGHT_PX);
			const nextTop = st.physics.onWheelDelta(
				nowMs,
				deltaPx,
				curTop,
				maxScroll,
				maxLead,
				posEps,
				st.estimatedFrameSecs,
				kind === "high-res-wheel",
			);
			st.lastDeltaY = deltaPx;
			st.settleCallback = null;
			el.scrollTop = nextTop;
			st.lastAppliedTop = el.scrollTop;
			controller.syncBlur(reducedMotion.matches);

			if (st.physics.active) {
				controller.scheduleTick();
			}
		};

		const onPointerDown = () => cancelAndNotify("pointer");
		const onTouchStart = () => cancelAndNotify("touch");
		const onKeyDown = (event: KeyboardEvent) => {
			if (WHEEL_KEYS.has(event.key)) {
				cancelAndNotify("key", event.key);
			}
		};

		reducedMotion.addEventListener("change", onReducedMotionChange);
		el.addEventListener("wheel", onWheel, { passive: false });
		el.addEventListener("pointerdown", onPointerDown, { passive: true });
		el.addEventListener("touchstart", onTouchStart, { passive: true });
		el.addEventListener("keydown", onKeyDown);

		return () => {
			controller.handle.cancel();
			controller.releaseBlurSlot();
			reducedMotion.removeEventListener("change", onReducedMotionChange);
			el.removeEventListener("wheel", onWheel);
			el.removeEventListener("pointerdown", onPointerDown);
			el.removeEventListener("touchstart", onTouchStart);
			el.removeEventListener("keydown", onKeyDown);
		};
	}, [ref, attachKey, controller]);

	return controller.handle;
}
