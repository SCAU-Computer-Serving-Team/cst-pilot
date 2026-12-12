import { type RefObject, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";

const VIRTUALIZE_THRESHOLD = 20;
const DEFAULT_TURN_HEIGHT_PX = 260;
const OVERSCAN_PX = 1200;

export interface VirtualWindowInput {
	keys: readonly string[];
	heights: ReadonlyMap<string, number>;
	defaultHeight?: number;
	gapPx: number;
	scrollTop: number;
	viewportHeight: number;
	overscanPx?: number;
	anchorKey?: string;
}

export interface VirtualWindowResult {
	startIndex: number;
	endIndex: number;
	topSpacerPx: number;
	bottomSpacerPx: number;
	totalHeight: number;
	offsets: number[];
}

/**
 * Computes the mounted turn slice and exact top/bottom spacer padding for variable-height
 * conversation turns. Short conversations (<= 20 turns) mount all turns with zero overhead.
 */
export function computeVirtualWindow({
	keys,
	heights,
	defaultHeight = DEFAULT_TURN_HEIGHT_PX,
	gapPx,
	scrollTop,
	viewportHeight,
	overscanPx = OVERSCAN_PX,
	anchorKey,
}: VirtualWindowInput): VirtualWindowResult {
	const count = keys.length;
	if (count === 0) {
		return {
			startIndex: 0,
			endIndex: -1,
			topSpacerPx: 0,
			bottomSpacerPx: 0,
			totalHeight: 0,
			offsets: [],
		};
	}

	const offsets = new Array<number>(count);
	let cursor = 0;
	for (let i = 0; i < count; i++) {
		offsets[i] = cursor;
		const h = heights.get(keys[i] ?? "") ?? defaultHeight;
		cursor += h + (i + 1 < count ? gapPx : 0);
	}
	const totalHeight = cursor;

	if (count <= VIRTUALIZE_THRESHOLD || viewportHeight <= 1) {
		return {
			startIndex: 0,
			endIndex: count - 1,
			topSpacerPx: 0,
			bottomSpacerPx: 0,
			totalHeight,
			offsets,
		};
	}

	// After a prepend the old scrollTop belongs to a different turn. Mount around
	// the reading anchor first, then let the caller align its measured DOM position.
	const anchorIndex = anchorKey === undefined ? -1 : keys.indexOf(anchorKey);
	const top = offsets[anchorIndex] ?? scrollTop;
	const minY = Math.max(0, top - overscanPx);
	const maxY = top + viewportHeight + overscanPx;

	// Binary search for first item whose bottom edge >= minY.
	let lo = 0;
	let hi = count - 1;
	while (lo < hi) {
		const mid = (lo + hi) >>> 1;
		const h = heights.get(keys[mid] ?? "") ?? defaultHeight;
		if ((offsets[mid] ?? 0) + h < minY) {
			lo = mid + 1;
		} else {
			hi = mid;
		}
	}
	const startIndex = lo;

	// Binary search for last item whose top edge <= maxY.
	lo = startIndex;
	hi = count - 1;
	while (lo < hi) {
		const mid = (lo + hi + 1) >>> 1;
		if ((offsets[mid] ?? 0) <= maxY) {
			lo = mid;
		} else {
			hi = mid - 1;
		}
	}
	const endIndex = lo;

	const topSpacerPx = offsets[startIndex] ?? 0;
	const lastMountedBottom = (offsets[endIndex] ?? 0) + (heights.get(keys[endIndex] ?? "") ?? defaultHeight);
	const bottomSpacerPx = Math.max(0, totalHeight - lastMountedBottom);

	return {
		startIndex,
		endIndex,
		topSpacerPx,
		bottomSpacerPx,
		totalHeight,
		offsets,
	};
}

export interface UseVirtualTurnsParams {
	containerRef: RefObject<HTMLDivElement | null>;
	keys: readonly string[];
	gapPx: number;
	followingRef: RefObject<boolean>;
	anchorKey?: string;
	resetKey: string;
}

export interface UseVirtualTurnsReturn {
	startIndex: number;
	endIndex: number;
	topSpacerPx: number;
	bottomSpacerPx: number;
	observeTurnNode: (key: string, node: HTMLDivElement | null) => void;
	getEstimatedOffset: (index: number) => number;
	syncNow: (force?: boolean) => void;
}

export function useVirtualTurns({
	containerRef,
	keys,
	gapPx,
	followingRef,
	anchorKey,
	resetKey,
}: UseVirtualTurnsParams): UseVirtualTurnsReturn {
	const heightsRef = useRef<Map<string, number>>(new Map());
	const nodesByKeyRef = useRef<Map<string, HTMLDivElement>>(new Map());
	const keyByNodeRef = useRef<WeakMap<Element, string>>(new WeakMap());
	const observerRef = useRef<ResizeObserver | null>(null);
	const keysRef = useRef(keys);
	keysRef.current = keys;
	const gapRef = useRef(gapPx);
	gapRef.current = gapPx;

	const pendingScrollCompRef = useRef(0);
	const rangeRef = useRef({ startIndex: 0, endIndex: Math.max(0, keys.length - 1) });
	const [viewportState, setViewportState] = useState({ scrollTop: 0, viewportHeight: 0, measureTick: 0 });
	const rafSyncRef = useRef<number | null>(null);
	const prevResetKeyRef = useRef(resetKey);

	if (prevResetKeyRef.current !== resetKey) {
		prevResetKeyRef.current = resetKey;
		heightsRef.current.clear();
		pendingScrollCompRef.current = 0;
	}

	const computeCurrent = useCallback(
		(scrollTop: number, viewportHeight: number) =>
			computeVirtualWindow({
				keys: keysRef.current,
				heights: heightsRef.current,
				gapPx: gapRef.current,
				scrollTop,
				viewportHeight,
			}),
		[],
	);

	const syncNow = useCallback(
		(force = false) => {
			const el = containerRef.current;
			if (!el) return;
			const scrollTop = el.scrollTop;
			const viewportHeight = el.clientHeight;
			const next = computeCurrent(scrollTop, viewportHeight);
			setViewportState((prev) => {
				const prevRange = rangeRef.current;
				const rangeChanged = prevRange.startIndex !== next.startIndex || prevRange.endIndex !== next.endIndex;
				const vpChanged = Math.abs(prev.viewportHeight - viewportHeight) > 1;
				if (!force && !rangeChanged && !vpChanged) return prev;
				return { scrollTop, viewportHeight, measureTick: prev.measureTick };
			});
		},
		[computeCurrent, containerRef],
	);

	const scheduleMeasureTick = useCallback(() => {
		if (rafSyncRef.current !== null) return;
		rafSyncRef.current = requestAnimationFrame(() => {
			rafSyncRef.current = null;
			const el = containerRef.current;
			setViewportState((prev) => ({
				scrollTop: el ? el.scrollTop : prev.scrollTop,
				viewportHeight: el ? el.clientHeight : prev.viewportHeight,
				measureTick: prev.measureTick + 1,
			}));
		});
	}, [containerRef]);

	// Initialize shared ResizeObserver once to track variable-height turns (Markdown, images, cards).
	useEffect(() => {
		if (typeof ResizeObserver === "undefined") return;
		const observer = new ResizeObserver((entries) => {
			let anyChanged = false;
			const container = containerRef.current;
			const curKeys = keysRef.current;
			const firstMountedKey = curKeys[rangeRef.current.startIndex];
			const firstMountedNode = firstMountedKey ? nodesByKeyRef.current.get(firstMountedKey) : null;
			const anchorThreshold = firstMountedNode ? firstMountedNode.offsetTop : 0;

			for (const entry of entries) {
				const key = keyByNodeRef.current.get(entry.target);
				if (!key) continue;
				const nextHeight = Math.round(
					entry.borderBoxSize?.[0]?.blockSize ?? (entry.target as HTMLElement).offsetHeight,
				);
				if (nextHeight <= 0) continue;
				const prevHeight = heightsRef.current.get(key) ?? DEFAULT_TURN_HEIGHT_PX;
				if (Math.abs(nextHeight - prevHeight) >= 1) {
					heightsRef.current.set(key, nextHeight);
					anyChanged = true;
					// Compensate scrollTop when a turn above the current viewport changes height
					// while scrolling upward through unmeasured history.
					if (container && !followingRef.current) {
						const el = entry.target as HTMLElement;
						if (el.offsetTop + prevHeight <= container.scrollTop + 4 && el.offsetTop >= anchorThreshold) {
							pendingScrollCompRef.current += nextHeight - prevHeight;
						}
					}
				}
			}
			if (anyChanged) {
				scheduleMeasureTick();
			}
		});
		observerRef.current = observer;
		for (const node of nodesByKeyRef.current.values()) {
			observer.observe(node);
		}
		return () => {
			observer.disconnect();
			observerRef.current = null;
			if (rafSyncRef.current !== null) {
				cancelAnimationFrame(rafSyncRef.current);
				rafSyncRef.current = null;
			}
		};
	}, [containerRef, followingRef, scheduleMeasureTick]);

	// Listen for container scroll and resize with rAF coalescing (zero per-frame React renders
	// while scrolling inside the 1200px overscan buffer).
	useEffect(() => {
		const el = containerRef.current;
		if (!el) return;
		syncNow();

		let scrollRaf: number | null = null;
		const onScroll = () => {
			if (scrollRaf !== null) return;
			scrollRaf = requestAnimationFrame(() => {
				scrollRaf = null;
				syncNow();
			});
		};
		el.addEventListener("scroll", onScroll, { passive: true });

		let ro: ResizeObserver | null = null;
		if (typeof ResizeObserver !== "undefined") {
			ro = new ResizeObserver(() => syncNow());
			ro.observe(el);
		}
		return () => {
			el.removeEventListener("scroll", onScroll);
			if (scrollRaf !== null) cancelAnimationFrame(scrollRaf);
			ro?.disconnect();
		};
	}, [containerRef, syncNow]);

	const windowResult = computeVirtualWindow({
		keys,
		heights: heightsRef.current,
		gapPx,
		scrollTop: viewportState.scrollTop,
		viewportHeight: viewportState.viewportHeight,
		anchorKey,
	});
	rangeRef.current = { startIndex: windowResult.startIndex, endIndex: windowResult.endIndex };

	// Apply accumulated scroll anchor compensation synchronously before paint so upward
	// scrolling through newly measured variable-height turns never jumps visually.
	useLayoutEffect(() => {
		const delta = pendingScrollCompRef.current;
		if (delta === 0) return;
		pendingScrollCompRef.current = 0;
		const el = containerRef.current;
		if (el && !followingRef.current) {
			el.scrollTop += delta;
		}
	});

	const observeTurnNode = useCallback((key: string, node: HTMLDivElement | null) => {
		const prev = nodesByKeyRef.current.get(key);
		if (prev && prev !== node) {
			observerRef.current?.unobserve(prev);
			nodesByKeyRef.current.delete(key);
		}
		if (node) {
			nodesByKeyRef.current.set(key, node);
			keyByNodeRef.current.set(node, key);
			observerRef.current?.observe(node);
			const measured = Math.round(node.offsetHeight);
			if (measured > 0) {
				heightsRef.current.set(key, measured);
			}
		}
	}, []);

	const getEstimatedOffset = useCallback((index: number) => {
		const curKeys = keysRef.current;
		const clamped = Math.min(Math.max(0, index), Math.max(0, curKeys.length - 1));
		let y = 0;
		for (let i = 0; i < clamped; i++) {
			y += (heightsRef.current.get(curKeys[i] ?? "") ?? DEFAULT_TURN_HEIGHT_PX) + gapRef.current;
		}
		return y;
	}, []);

	return {
		startIndex: windowResult.startIndex,
		endIndex: windowResult.endIndex,
		topSpacerPx: windowResult.topSpacerPx,
		bottomSpacerPx: windowResult.bottomSpacerPx,
		observeTurnNode,
		getEstimatedOffset,
		syncNow,
	};
}
