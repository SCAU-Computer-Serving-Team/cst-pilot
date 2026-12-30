import { Eye, GripVertical, Layers, Plus, X } from "lucide-react";
import {
	createContext,
	type ReactNode,
	type PointerEvent as ReactPointerEvent,
	useCallback,
	useContext,
	useEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { useLocation, useNavigate } from "react-router";
import {
	deleteStagedCaptureBestEffort,
	getWebCaptureClaimantId,
	type StagedCaptureImage,
	stripCaptureEnv,
} from "../composer/draft-images";
import { draftKey as makeDraftKey } from "../composer/drafts";
import { apiJson } from "../data/api";
import type { CapturedEnvContext } from "../data/types";
import { useGlobalEvents } from "../data/web-state";
import { type PreviewQueueItem, QueueImageLightbox } from "../images/image-preview";
import { activeChatSessionIdFromPath } from "../shell/session-list";
import { ActionTooltip } from "../shell/tooltip-group";
import { usePresenceExit } from "../shell/use-presence-exit";
import { useWorkspaceShell } from "../shell/workspace-shell-context";

const MAX_FLOATING_CAPTURES = 12;
const DOCK_DRAG_THRESHOLD_PX = 5;

function hitTestDropTarget(
	clientX: number,
	clientY: number,
): {
	sessionId: string | null;
	composerEl: HTMLElement | null;
} {
	if (typeof document === "undefined") return { sessionId: null, composerEl: null };
	const rows = document.querySelectorAll<HTMLElement>("[data-capture-drop-session-id]");
	for (const row of rows) {
		if (row.closest("[inert], [aria-hidden='true']")) continue;
		const r = row.getBoundingClientRect();
		if (r.width <= 0 || r.height <= 0) continue;
		if (clientX >= r.left && clientX <= r.right && clientY >= r.top && clientY <= r.bottom) {
			const sid = row.getAttribute("data-capture-drop-session-id");
			if (sid) return { sessionId: sid, composerEl: null };
		}
	}
	const composers = document.querySelectorAll<HTMLElement>(".composer");
	for (const el of composers) {
		if (el.closest("[inert], [aria-hidden='true']")) continue;
		const r = el.getBoundingClientRect();
		if (r.width <= 0 || r.height <= 0) continue;
		if (clientX >= r.left && clientX <= r.right && clientY >= r.top && clientY <= r.bottom) {
			return { sessionId: null, composerEl: el };
		}
	}
	return { sessionId: null, composerEl: null };
}

export type CapturedGroupItem = StagedCaptureImage & {
	url: string;
	mimeType: string;
	trigger?: string;
	focusApp?: boolean;
};

type ComposerCaptureReceiver = {
	draftKey: string;
	onReceive: (items: CapturedGroupItem[]) => Promise<boolean> | boolean;
};

type FloatingCaptureContextValue = {
	floatingQueue: readonly CapturedGroupItem[];
	hoveredDropSessionId: string | null;
	registerComposer: (receiver: ComposerCaptureReceiver) => () => void;
	insertFloatingIntoSession: (sessionId?: string) => void;
	clearFloatingQueue: () => void;
};

const FloatingCaptureContext = createContext<FloatingCaptureContextValue | null>(null);

export function useFloatingCaptures() {
	return useContext(FloatingCaptureContext);
}

function isComposerRoute(pathname: string): boolean {
	return pathname === "/" || activeChatSessionIdFromPath(pathname) !== null;
}

function activeSessionIdFromPath(pathname: string): string | undefined {
	return activeChatSessionIdFromPath(pathname) ?? undefined;
}

export type CaptureNoticeAction = {
	label: string;
	dismissOnClick?: boolean;
	onClick: () => void;
};

export function FloatingCaptureProvider({
	children,
	onNotice,
}: {
	children: ReactNode;
	onNotice?: (message: string, kind: "success" | "warning", actions?: CaptureNoticeAction[]) => void;
}) {
	const location = useLocation();
	const navigate = useNavigate();
	const shell = useWorkspaceShell();
	const [floatingQueue, setFloatingQueue] = useState<CapturedGroupItem[]>([]);
	const [lightboxOpen, setLightboxOpen] = useState(false);
	const [isDraggingDock, setIsDraggingDock] = useState(false);
	const [isSnappingDock, setIsSnappingDock] = useState(false);
	const [windowBlurred, setWindowBlurred] = useState(
		() => typeof document !== "undefined" && (!document.hasFocus() || document.visibilityState !== "visible"),
	);
	const [hoveredDropSessionId, setHoveredDropSessionId] = useState<string | null>(null);

	const dockElRef = useRef<HTMLElement | null>(null);
	const dockOffsetRef = useRef({ x: 0, y: 0 });
	const snapRafRef = useRef<number | null>(null);
	const suppressClickRef = useRef(false);
	const hoveredComposerElRef = useRef<HTMLElement | null>(null);
	const hoveredSessionIdRef = useRef<string | null>(null);
	const dockDragRef = useRef<{
		pointerId: number;
		startX: number;
		startY: number;
		baseX: number;
		baseY: number;
		dragging: boolean;
		lastX: number;
		lastY: number;
		lastTime: number;
		vx: number;
		vy: number;
	} | null>(null);

	const floatingQueueRef = useRef<CapturedGroupItem[]>([]);
	floatingQueueRef.current = floatingQueue;
	const locationPathRef = useRef(location.pathname);
	locationPathRef.current = location.pathname;
	const receiverRef = useRef<ComposerCaptureReceiver | null>(null);
	const pendingForRouteRef = useRef<Map<string, CapturedGroupItem[]>>(new Map());
	const consumedCaptureIds = useRef<Set<string>>(new Set());
	const inFlightCaptureIds = useRef<Set<string>>(new Set());
	const claims = useRef<AbortController | null>(null);
	useEffect(() => {
		const controller = new AbortController();
		claims.current = controller;
		return () => controller.abort();
	}, []);
	const deferredVisibleCaptures = useRef<Array<{ captureId: string; originTabId?: string; originDraftKey?: string }>>(
		[],
	);
	const lockedQuickTargetsRef = useRef<Map<string, string | null>>(new Map());
	const claimantIdRef = useRef<string>(getWebCaptureClaimantId());
	const pendingRevokeTimers = useRef<Set<number>>(new Set());
	const pendingRevokeUrls = useRef<Set<string>>(new Set());
	const dockTriggerRef = useRef<HTMLElement | null>(null);
	const onNoticeRef = useRef(onNotice);
	onNoticeRef.current = onNotice;
	const appActiveRef = useRef(Boolean(shell?.appActive));
	appActiveRef.current = Boolean(shell?.appActive);

	const markConsumed = useCallback((captureId: string) => {
		consumedCaptureIds.current.add(captureId);
		if (consumedCaptureIds.current.size > 64) {
			const first = consumedCaptureIds.current.values().next().value;
			if (first) consumedCaptureIds.current.delete(first);
		}
	}, []);

	const revokeItemsDeferred = useCallback((items: readonly CapturedGroupItem[]) => {
		if (!items.length) return;
		const urls = items.map((item) => item.url);
		for (const url of urls) pendingRevokeUrls.current.add(url);
		if (typeof window === "undefined" || claims.current?.signal.aborted) {
			for (const url of urls) {
				pendingRevokeUrls.current.delete(url);
				URL.revokeObjectURL(url);
			}
			return;
		}
		const timer = window.setTimeout(() => {
			pendingRevokeTimers.current.delete(timer);
			for (const url of urls) {
				if (pendingRevokeUrls.current.delete(url)) URL.revokeObjectURL(url);
			}
		}, 260);
		pendingRevokeTimers.current.add(timer);
	}, []);

	const restoreToFloatingQueue = useCallback((items: readonly CapturedGroupItem[]) => {
		if (!items.length) return;
		if (claims.current?.signal.aborted) {
			for (const item of items) URL.revokeObjectURL(item.url);
			return;
		}
		setFloatingQueue((prev) => {
			const next = [...items, ...prev];
			while (next.length > MAX_FLOATING_CAPTURES) {
				const evicted = next.pop();
				if (evicted) {
					deleteStagedCaptureBestEffort(evicted.id);
					URL.revokeObjectURL(evicted.url);
				}
			}
			floatingQueueRef.current = next;
			return next;
		});
	}, []);

	const deliverToReceiver = useCallback(
		async (receiver: ComposerCaptureReceiver, items: CapturedGroupItem[]): Promise<void> => {
			try {
				const ok = await Promise.resolve(receiver.onReceive(items));
				if (ok) {
					revokeItemsDeferred(items);
					return;
				}
			} catch {
				// 接收失败和拒绝接收都保留截图。
			}
			restoreToFloatingQueue(items);
		},
		[restoreToFloatingQueue, revokeItemsDeferred],
	);

	const flushPendingToReceiver = useCallback(
		(receiver: ComposerCaptureReceiver) => {
			const queued = pendingForRouteRef.current.get(receiver.draftKey);
			if (!queued?.length) return;
			pendingForRouteRef.current.delete(receiver.draftKey);
			deliverToReceiver(receiver, queued);
		},
		[deliverToReceiver],
	);

	const registerComposer = useCallback(
		(receiver: ComposerCaptureReceiver) => {
			receiverRef.current = receiver;
			flushPendingToReceiver(receiver);
			return () => {
				if (receiverRef.current === receiver) {
					receiverRef.current = null;
				}
			};
		},
		[flushPendingToReceiver],
	);

	const clearFloatingQueue = useCallback(() => {
		const current = floatingQueueRef.current;
		if (!current.length) return;
		for (const item of current) {
			deleteStagedCaptureBestEffort(item.id);
		}
		revokeItemsDeferred(current);
		floatingQueueRef.current = [];
		setFloatingQueue([]);
		setLightboxOpen(false);
	}, [revokeItemsDeferred]);

	const removeFloatingAt = useCallback(
		(index: number) => {
			const target = floatingQueueRef.current[index];
			if (!target) return;
			deleteStagedCaptureBestEffort(target.id);
			revokeItemsDeferred([target]);
			const next = floatingQueueRef.current.filter((_, idx) => idx !== index);
			floatingQueueRef.current = next;
			setFloatingQueue(next);
			if (next.length === 0) setLightboxOpen(false);
		},
		[revokeItemsDeferred],
	);

	const stripFloatingEnvAt = useCallback((index: number) => {
		const next = floatingQueueRef.current.map((item, idx) => (idx === index ? stripCaptureEnv(item) : item));
		floatingQueueRef.current = next;
		setFloatingQueue(next);
		onNoticeRef.current?.("已移出附带环境文本，降级为普通图片", "success");
	}, []);

	const insertFloatingIntoSession = useCallback(
		(sessionId?: string) => {
			const rawItems = floatingQueueRef.current;
			if (!rawItems.length) return;
			// 主动点击悬浮窗加号或拖拽至会话：显式要求在目标输入框就绪后交接输入焦点（C07）
			const items = rawItems.map((item) => ({ ...item, focusApp: true }));
			floatingQueueRef.current = [];
			setFloatingQueue([]);
			setLightboxOpen(false);

			const targetSessionId = sessionId ?? activeSessionIdFromPath(locationPathRef.current);
			const targetKey = makeDraftKey(targetSessionId);
			const targetPath = targetSessionId ? `/s/${encodeURIComponent(targetSessionId)}` : "/";

			if (receiverRef.current && receiverRef.current.draftKey === targetKey) {
				deliverToReceiver(receiverRef.current, items);
				return;
			}

			const existing = pendingForRouteRef.current.get(targetKey) ?? [];
			pendingForRouteRef.current.set(targetKey, [...existing, ...items]);
			if (locationPathRef.current !== targetPath) {
				navigate(targetPath, { viewTransition: true });
			}
		},
		[deliverToReceiver, navigate],
	);

	const ackCaptureWithRetry = useCallback(async (captureId: string, claimant: string): Promise<void> => {
		const url = `/api/capture/${encodeURIComponent(captureId)}/ack?claimant=${encodeURIComponent(claimant)}`;
		try {
			await apiJson(url, { method: "POST" });
		} catch {
			// 短暂连接中断时再重试一次幂等 ACK
			await apiJson(url, { method: "POST" }).catch(() => {});
		}
	}, []);

	const claimCapture = useCallback(
		(captureId: string, originTabId?: string, originDraftKey?: string) => {
			const signal = claims.current?.signal;
			if (appActiveRef.current || !signal || signal.aborted) return;
			if (consumedCaptureIds.current.has(captureId) || inFlightCaptureIds.current.has(captureId)) return;
			// 降级无 SharedWorker 场景下，隐藏标签页不得抢先领取，待恢复可见再领取（B01）
			if (typeof document !== "undefined" && document.visibilityState !== "visible") {
				if (!deferredVisibleCaptures.current.some((item) => item.captureId === captureId)) {
					if (deferredVisibleCaptures.current.length >= 16) deferredVisibleCaptures.current.shift();
					deferredVisibleCaptures.current.push({ captureId, originTabId, originDraftKey });
				}
				return;
			}

			// 仅采信触发时锁定的来源（手动剪刀 originTabId+originDraftKey 或快截 t=0 capture_started）；
			// 切标签页、换会话、隐藏态触发或缺少触发锁定时一律落入浮窗，严禁直插错草稿（P1-03）。
			const claimant = claimantIdRef.current;
			const quickLocked = lockedQuickTargetsRef.current.get(captureId);
			lockedQuickTargetsRef.current.delete(captureId);
			let lockedDraftKey: string | null = null;
			if (originTabId) {
				if (originTabId === claimant) {
					lockedDraftKey = originDraftKey ?? quickLocked ?? null;
				}
			} else if (quickLocked !== undefined) {
				lockedDraftKey = quickLocked;
			}

			inFlightCaptureIds.current.add(captureId);

			void apiJson<{
				id: string;
				mimeType: string;
				dataBase64: string;
				trigger?: string;
				envContext?: CapturedEnvContext;
				focusApp?: boolean;
			}>(`/api/capture/${encodeURIComponent(captureId)}?claimant=${encodeURIComponent(claimant)}`, { signal })
				.then(async (cap) => {
					if (signal.aborted) return;
					// 先校验并解码，再交付至目标草稿或可见浮窗；全部落位后再标记已消费并发送 /ack（P1-06）
					const binary = atob(cap.dataBase64);
					if (binary.length === 0) throw new Error("截图数据为空");
					const bytes = new Uint8Array(binary.length);
					for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
					const mimeType = cap.mimeType || "image/png";
					if (!/^image\/(png|jpeg|webp|gif)$/.test(mimeType)) {
						throw new Error(`不支持的截图格式：${mimeType}`);
					}
					const ext = mimeType === "image/webp" ? "webp" : mimeType === "image/jpeg" ? "jpg" : "png";
					const file = new File([bytes], `screenshot-${cap.id}.${ext}`, { type: mimeType });
					const item: CapturedGroupItem = {
						id: cap.id,
						file,
						url: URL.createObjectURL(file),
						mimeType,
						trigger: cap.trigger,
						envContext: cap.envContext,
						focusApp: cap.focusApp,
					};

					const currentPath = locationPathRef.current;
					const currentDraftKey = isComposerRoute(currentPath)
						? makeDraftKey(activeSessionIdFromPath(currentPath))
						: null;

					if (!appActiveRef.current && lockedDraftKey && currentDraftKey === lockedDraftKey) {
						if (receiverRef.current && receiverRef.current.draftKey === lockedDraftKey) {
							await deliverToReceiver(receiverRef.current, [item]);
						} else {
							const existing = pendingForRouteRef.current.get(lockedDraftKey) ?? [];
							pendingForRouteRef.current.set(lockedDraftKey, [...existing, item]);
						}
					} else {
						// 非对话页、跨标签页或触发后切离原会话：压入右下角精简悬浮窗队列，严禁误投其他会话
						setFloatingQueue((prev) => {
							const next = [...prev, item];
							while (next.length > MAX_FLOATING_CAPTURES) {
								const evicted = next.shift();
								if (evicted) {
									deleteStagedCaptureBestEffort(evicted.id);
									URL.revokeObjectURL(evicted.url);
								}
							}
							floatingQueueRef.current = next;
							return next;
						});
					}

					markConsumed(captureId);
					void ackCaptureWithRetry(captureId, claimant);
				})
				.catch((cause) => {
					if (signal.aborted) return;
					const status =
						cause && typeof cause === "object" && "status" in cause
							? (cause as { status?: number }).status
							: undefined;
					if (status === 409 || status === 404 || status === 410) {
						markConsumed(captureId);
						if (status === 409) return;
					}
					onNoticeRef.current?.(cause instanceof Error ? cause.message : "读取截图数据失败", "warning");
				})
				.finally(() => {
					inFlightCaptureIds.current.delete(captureId);
				});
		},
		[ackCaptureWithRetry, deliverToReceiver, markConsumed],
	);

	// 恢复可见时补领挂起的截图事件
	useEffect(() => {
		if (typeof document === "undefined" || typeof window === "undefined") return;
		const flushDeferred = () => {
			if (appActiveRef.current || document.visibilityState !== "visible") return;
			if (!deferredVisibleCaptures.current.length) return;
			const queued = deferredVisibleCaptures.current.splice(0, deferredVisibleCaptures.current.length);
			for (const entry of queued) claimCapture(entry.captureId, entry.originTabId, entry.originDraftKey);
		};
		document.addEventListener("visibilitychange", flushDeferred);
		window.addEventListener("focus", flushDeferred);
		return () => {
			document.removeEventListener("visibilitychange", flushDeferred);
			window.removeEventListener("focus", flushDeferred);
		};
	}, [claimCapture]);

	// 持久化监听全局 capture_started / capture_ready / capture_oversized / capture_failed（P1-03 / P1-06 / P1-07）
	useGlobalEvents((name, raw) => {
		if (name !== "state" || !raw?.data) return;
		let payload: {
			type?: string;
			target?: string;
			captureId?: string;
			originTabId?: string;
			originDraftKey?: string;
			message?: string;
			fileName?: string;
			downloadUrl?: string;
		};
		try {
			payload = JSON.parse(raw.data) as typeof payload;
		} catch {
			return;
		}
		if (payload.target !== "web") return;
		if (payload.type === "capture_started" && payload.captureId) {
			const currentPath = locationPathRef.current;
			const locked = isComposerRoute(currentPath) ? makeDraftKey(activeSessionIdFromPath(currentPath)) : null;
			if (lockedQuickTargetsRef.current.size >= 32) {
				const oldest = lockedQuickTargetsRef.current.keys().next().value;
				if (oldest !== undefined) lockedQuickTargetsRef.current.delete(oldest);
			}
			lockedQuickTargetsRef.current.set(payload.captureId, locked);
			return;
		}
		if (payload.type === "capture_oversized") {
			if (payload.captureId) lockedQuickTargetsRef.current.delete(payload.captureId);
			const actions: CaptureNoticeAction[] = [];
			const downloadUrl = payload.downloadUrl;
			const fileName = payload.fileName;
			if (typeof downloadUrl === "string" && downloadUrl.startsWith("/api/capture/saved/")) {
				actions.push({
					label: "保存原图",
					onClick: () => {
						if (typeof document === "undefined") return;
						const link = document.createElement("a");
						link.href = downloadUrl;
						if (fileName) link.download = fileName;
						link.rel = "noopener";
						link.style.display = "none";
						document.body.appendChild(link);
						link.click();
						link.remove();
					},
				});
			}
			actions.push({
				label: "切至高档",
				dismissOnClick: true,
				onClick: () => {
					void apiJson("/api/settings/capture", {
						method: "PATCH",
						body: { compression: { preset: "high" } },
					})
						.then(() => {
							onNoticeRef.current?.("已切换图像质量为「高」，可重新截图", "success");
						})
						.catch((cause) => {
							onNoticeRef.current?.(cause instanceof Error ? cause.message : "切换图像质量失败", "warning");
						});
				},
			});
			onNoticeRef.current?.(
				payload.message || "截图超出 12 MiB 对话上限，原图已保存，可下载原图或切至「高」档重截",
				"warning",
				actions,
			);
			return;
		}
		if (payload.type === "capture_blocked") {
			onNoticeRef.current?.(payload.message || "截图已取消", "warning");
			return;
		}
		if (payload.type === "capture_failed") {
			onNoticeRef.current?.(payload.message || "截图失败", "warning");
			return;
		}
		if (payload.type !== "capture_ready" || !payload.captureId) return;
		claimCapture(payload.captureId, payload.originTabId, payload.originDraftKey);
	}, !shell?.appActive);

	// 页面关闭（非 bfcache 冻结）时尽量清理未挂载到草稿的悬浮队列暂存文件（B06 / P1-06）
	useEffect(() => {
		if (typeof window === "undefined") return;
		const onPageHide = (event: PageTransitionEvent) => {
			if (event.persisted) return;
			const items = floatingQueueRef.current;
			if (!items.length) return;
			const claimant = encodeURIComponent(claimantIdRef.current);
			for (const item of items) {
				void fetch(`/api/capture/${encodeURIComponent(item.id)}?claimant=${claimant}`, {
					method: "DELETE",
					keepalive: true,
					credentials: "same-origin",
					headers: { "X-CST-Web-Request": "1" },
				}).catch(() => {});
			}
		};
		window.addEventListener("pagehide", onPageHide);
		return () => window.removeEventListener("pagehide", onPageHide);
	}, []);

	const clearComposerDropHighlight = useCallback(() => {
		if (hoveredComposerElRef.current) {
			hoveredComposerElRef.current.removeAttribute("data-capture-drop");
			hoveredComposerElRef.current = null;
		}
	}, []);

	const cancelSnapAnimation = useCallback(() => {
		if (snapRafRef.current !== null) {
			cancelAnimationFrame(snapRafRef.current);
			snapRafRef.current = null;
		}
		setIsSnappingDock(false);
	}, []);

	const resetDockDragVisual = useCallback(() => {
		cancelSnapAnimation();
		clearComposerDropHighlight();
		dockDragRef.current = null;
		dockOffsetRef.current = { x: 0, y: 0 };
		hoveredSessionIdRef.current = null;
		setHoveredDropSessionId(null);
		setIsDraggingDock(false);
		if (dockElRef.current) {
			dockElRef.current.style.removeProperty("transform");
		}
	}, [cancelSnapAnimation, clearComposerDropHighlight]);

	const launchCurvedSnapBack = useCallback(
		(startX: number, startY: number, vx: number, vy: number) => {
			cancelSnapAnimation();
			const el = dockElRef.current;
			const reduced = typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
			if (!el || reduced || (Math.abs(startX) < 1 && Math.abs(startY) < 1)) {
				dockOffsetRef.current = { x: 0, y: 0 };
				el?.style.removeProperty("transform");
				setIsSnappingDock(false);
				return;
			}
			const dx = -startX;
			const dy = -startY;
			const dist = Math.hypot(dx, dy);
			let nx = 0;
			let ny = -1;
			let arcAmp = 0;
			let progressVel = 0;
			let lateralVel = 0;
			if (dist > 10) {
				const ux = dx / dist;
				const uy = dy / dist;
				nx = -uy;
				ny = ux;
				if (ny > 0.05 || (Math.abs(ny) <= 0.05 && nx > 0)) {
					nx = -nx;
					ny = -ny;
				}
				arcAmp = Math.max(18, Math.min(68, dist * 0.16));
				progressVel = Math.max(-2.5, Math.min(4.0, (vx * ux + vy * uy) / dist));
				lateralVel = Math.max(-900, Math.min(900, vx * nx + vy * ny));
			}
			let progress = 0;
			let lateral = 0;
			let lastTime = performance.now();
			setIsSnappingDock(true);

			const tick = (now: number) => {
				const node = dockElRef.current;
				if (!node) {
					snapRafRef.current = null;
					setIsSnappingDock(false);
					return;
				}
				const dt = Math.max(0.001, Math.min(0.032, (now - lastTime) / 1000));
				lastTime = now;
				const subDt = dt * 0.5;
				for (let i = 0; i < 2; i++) {
					const accP = 300 * (1 - progress) - 26 * progressVel;
					progressVel += accP * subDt;
					progress += progressVel * subDt;

					const accL = -260 * lateral - 24 * lateralVel;
					lateralVel += accL * subDt;
					lateral += lateralVel * subDt;
				}
				if (
					Math.abs(1 - progress) < 0.002 &&
					Math.abs(progressVel) < 0.02 &&
					Math.abs(lateral) < 0.4 &&
					Math.abs(lateralVel) < 6
				) {
					dockOffsetRef.current = { x: 0, y: 0 };
					node.style.removeProperty("transform");
					snapRafRef.current = null;
					setIsSnappingDock(false);
					return;
				}
				const pClamped = Math.max(0, Math.min(1, progress));
				const arc = arcAmp * 4 * pClamped * (1 - pClamped);
				const offset = arc + lateral;
				const x = startX * (1 - progress) + nx * offset;
				const y = startY * (1 - progress) + ny * offset;
				dockOffsetRef.current = { x, y };
				node.style.transform = `translate3d(${x.toFixed(2)}px, ${y.toFixed(2)}px, 0)`;
				snapRafRef.current = requestAnimationFrame(tick);
			};
			snapRafRef.current = requestAnimationFrame(tick);
		},
		[cancelSnapAnimation],
	);

	// 窗口失焦、页面隐藏或系统减少动效开启时停止悬浮浮动并平滑归位（P2-02）
	useEffect(() => {
		if (typeof window === "undefined" || typeof document === "undefined") return;
		const syncBlur = () => {
			const blurred = !document.hasFocus() || document.visibilityState !== "visible";
			setWindowBlurred(blurred);
			if (blurred && snapRafRef.current !== null) {
				resetDockDragVisual();
			}
		};
		const onBlur = () => {
			setWindowBlurred(true);
			if (snapRafRef.current !== null) resetDockDragVisual();
		};
		const onFocus = () => setWindowBlurred(document.visibilityState !== "visible");
		const mql = window.matchMedia?.("(prefers-reduced-motion: reduce)");
		const onReducedChange = () => {
			if (mql?.matches && snapRafRef.current !== null) resetDockDragVisual();
		};
		window.addEventListener("blur", onBlur);
		window.addEventListener("focus", onFocus);
		document.addEventListener("visibilitychange", syncBlur);
		mql?.addEventListener?.("change", onReducedChange);
		return () => {
			window.removeEventListener("blur", onBlur);
			window.removeEventListener("focus", onFocus);
			document.removeEventListener("visibilitychange", syncBlur);
			mql?.removeEventListener?.("change", onReducedChange);
		};
	}, [resetDockDragVisual]);

	// 卸载时释放本地 blob URL（不删除服务端暂存文件，避免热重载误删）
	useEffect(() => {
		return () => {
			if (snapRafRef.current !== null) cancelAnimationFrame(snapRafRef.current);
			clearComposerDropHighlight();
			for (const timer of pendingRevokeTimers.current) window.clearTimeout(timer);
			pendingRevokeTimers.current.clear();
			for (const url of pendingRevokeUrls.current) URL.revokeObjectURL(url);
			pendingRevokeUrls.current.clear();
			for (const item of floatingQueueRef.current) URL.revokeObjectURL(item.url);
			for (const list of pendingForRouteRef.current.values()) {
				for (const item of list) URL.revokeObjectURL(item.url);
			}
		};
	}, [clearComposerDropHighlight]);

	const lightboxItems = useMemo<PreviewQueueItem[]>(
		() =>
			floatingQueue.map((item, idx) => ({
				id: item.id,
				src: item.url,
				alt: `暂存截图 ${idx + 1}`,
				byteSize: item.file.size,
				envContext: item.envContext,
			})),
		[floatingQueue],
	);

	const value = useMemo<FloatingCaptureContextValue>(
		() => ({
			floatingQueue,
			hoveredDropSessionId,
			registerComposer,
			insertFloatingIntoSession,
			clearFloatingQueue,
		}),
		[floatingQueue, hoveredDropSessionId, registerComposer, insertFloatingIntoSession, clearFloatingQueue],
	);

	const latestItem = floatingQueue[floatingQueue.length - 1];
	const extraCount = Math.max(0, floatingQueue.length - 1);
	const dockData = useMemo(
		() =>
			!shell?.appActive && latestItem
				? {
						url: latestItem.url,
						hasEnv: Boolean(latestItem.envContext),
						count: floatingQueue.length,
						extraCount,
					}
				: null,
		[shell?.appActive, latestItem, floatingQueue.length, extraCount],
	);
	const dockPresence = usePresenceExit(dockData, 150);
	const renderedDock = dockPresence.value;
	const bindDockRef = useCallback(
		(node: HTMLElement | null) => {
			dockElRef.current = node;
			dockPresence.surfaceRef(node);
		},
		[dockPresence.surfaceRef],
	);

	const openDockLightbox = useCallback((triggerEl: HTMLElement | null) => {
		dockTriggerRef.current = triggerEl;
		setLightboxOpen(true);
	}, []);

	const finishDockPointer = useCallback(
		(event: ReactPointerEvent<HTMLElement>, cancelled: boolean) => {
			const drag = dockDragRef.current;
			if (!drag || drag.pointerId !== event.pointerId) return;
			dockDragRef.current = null;
			try {
				if (event.currentTarget.hasPointerCapture(event.pointerId)) {
					event.currentTarget.releasePointerCapture(event.pointerId);
				}
			} catch {
				/* 忽略释放失败 */
			}
			const wasDragging = drag.dragging;
			const vx = drag.vx;
			const vy = drag.vy;
			const curOffset = dockOffsetRef.current;
			const hit = wasDragging && !cancelled ? hitTestDropTarget(event.clientX, event.clientY) : null;
			clearComposerDropHighlight();
			hoveredSessionIdRef.current = null;
			setHoveredDropSessionId(null);
			setIsDraggingDock(false);
			if (!wasDragging) return;

			if (hit?.sessionId) {
				resetDockDragVisual();
				insertFloatingIntoSession(hit.sessionId);
				return;
			}
			if (hit?.composerEl) {
				resetDockDragVisual();
				insertFloatingIntoSession();
				return;
			}
			launchCurvedSnapBack(curOffset.x, curOffset.y, cancelled ? 0 : vx, cancelled ? 0 : vy);
		},
		[clearComposerDropHighlight, insertFloatingIntoSession, launchCurvedSnapBack, resetDockDragVisual],
	);

	return (
		<FloatingCaptureContext.Provider value={value}>
			{children}
			{dockPresence.mounted && renderedDock && (
				<section
					ref={bindDockRef}
					className="tier-2-glass floating-capture-dock"
					data-state={dockPresence.state}
					data-dragging={isDraggingDock ? "true" : undefined}
					data-snapping={isSnappingDock ? "true" : undefined}
					data-blurred={windowBlurred ? "true" : undefined}
					inert={dockPresence.exiting || undefined}
					aria-hidden={dockPresence.exiting || undefined}
					aria-label={`暂存截图悬浮窗，共 ${renderedDock.count} 张`}
					onPointerDown={(event) => {
						if (dockPresence.exiting) return;
						if (event.pointerType === "mouse" && event.button !== 0) return;
						const targetEl = event.target as HTMLElement | null;
						if (targetEl?.closest(".floating-capture-icon-btn")) return;
						// 在取消悬浮 CSS 动画前吸收当前实时 translate 垂直位移，保证在最高点抓起无跳变（P2-02）
						let liveBobY = 0;
						if (snapRafRef.current === null && typeof window !== "undefined") {
							const tr = window.getComputedStyle(event.currentTarget).translate;
							if (tr && tr !== "none") {
								const parts = tr.trim().split(/\s+/);
								const parsedY = Number.parseFloat(parts[1] ?? "0");
								if (Number.isFinite(parsedY)) liveBobY = parsedY;
							}
						}
						// 支持回弹中途随时重新抓起
						cancelSnapAnimation();
						suppressClickRef.current = false;
						const baseX = dockOffsetRef.current.x;
						const baseY = dockOffsetRef.current.y + liveBobY;
						dockOffsetRef.current = { x: baseX, y: baseY };
						if (Math.abs(baseX) > 0.01 || Math.abs(baseY) > 0.01) {
							event.currentTarget.style.transform = `translate3d(${baseX.toFixed(2)}px, ${baseY.toFixed(2)}px, 0)`;
						}
						dockDragRef.current = {
							pointerId: event.pointerId,
							startX: event.clientX,
							startY: event.clientY,
							baseX,
							baseY,
							dragging: false,
							lastX: event.clientX,
							lastY: event.clientY,
							lastTime: performance.now(),
							vx: 0,
							vy: 0,
						};
					}}
					onPointerMove={(event) => {
						const drag = dockDragRef.current;
						if (!drag || drag.pointerId !== event.pointerId) return;
						const dx = event.clientX - drag.startX;
						const dy = event.clientY - drag.startY;
						if (!drag.dragging) {
							if (Math.hypot(dx, dy) < DOCK_DRAG_THRESHOLD_PX) return;
							drag.dragging = true;
							suppressClickRef.current = true;
							setIsDraggingDock(true);
							try {
								event.currentTarget.setPointerCapture(event.pointerId);
							} catch {
								/* 合成事件不支持捕获时静默降级 */
							}
						}
						const now = performance.now();
						const dt = (now - drag.lastTime) / 1000;
						if (dt > 0.001) {
							const ivx = (event.clientX - drag.lastX) / dt;
							const ivy = (event.clientY - drag.lastY) / dt;
							drag.vx = drag.vx * 0.45 + ivx * 0.55;
							drag.vy = drag.vy * 0.45 + ivy * 0.55;
						}
						drag.lastX = event.clientX;
						drag.lastY = event.clientY;
						drag.lastTime = now;

						const ox = drag.baseX + dx;
						const oy = drag.baseY + dy;
						dockOffsetRef.current = { x: ox, y: oy };
						event.currentTarget.style.transform = `translate3d(${ox.toFixed(2)}px, ${oy.toFixed(2)}px, 0)`;

						const hit = hitTestDropTarget(event.clientX, event.clientY);
						if (hoveredSessionIdRef.current !== hit.sessionId) {
							hoveredSessionIdRef.current = hit.sessionId;
							setHoveredDropSessionId(hit.sessionId);
						}
						if (hoveredComposerElRef.current !== hit.composerEl) {
							if (hoveredComposerElRef.current) {
								hoveredComposerElRef.current.removeAttribute("data-capture-drop");
							}
							hoveredComposerElRef.current = hit.composerEl;
							if (hit.composerEl) {
								hit.composerEl.setAttribute("data-capture-drop", "true");
							}
						}
					}}
					onPointerUp={(event) => finishDockPointer(event, false)}
					onPointerCancel={(event) => finishDockPointer(event, true)}
					onLostPointerCapture={(event) => finishDockPointer(event, true)}
				>
					<div className="floating-capture-header">
						<span className="floating-capture-grip" title="拖动悬浮窗至会话或输入框插入" aria-hidden="true">
							<GripVertical size={12} />
						</span>
						<div className="floating-capture-actions">
							<ActionTooltip label="预览">
								<button
									type="button"
									className="floating-capture-icon-btn"
									aria-label="预览暂存截图"
									onClick={(event) => openDockLightbox(event.currentTarget)}
								>
									<Eye size={14} aria-hidden="true" />
								</button>
							</ActionTooltip>
							<ActionTooltip label={isComposerRoute(location.pathname) ? "添加到当前会话" : "添加到新会话"}>
								<button
									type="button"
									className="floating-capture-icon-btn floating-capture-icon-btn--add"
									aria-label="添加到会话"
									onClick={() => {
										resetDockDragVisual();
										insertFloatingIntoSession();
									}}
								>
									<Plus size={14} aria-hidden="true" />
								</button>
							</ActionTooltip>
							<span className="floating-capture-actions-sep" aria-hidden="true" />
							<ActionTooltip label="关闭并删除">
								<button
									type="button"
									className="floating-capture-icon-btn floating-capture-icon-btn--close"
									aria-label="关闭并删除暂存截图"
									onClick={() => {
										resetDockDragVisual();
										clearFloatingQueue();
									}}
								>
									<X size={14} aria-hidden="true" />
								</button>
							</ActionTooltip>
						</div>
					</div>
					<div className="floating-capture-body">
						<button
							type="button"
							className={`floating-capture-thumb${renderedDock.hasEnv ? " floating-capture-thumb--has-env" : ""}`}
							aria-label="点击预览暂存截图"
							onClick={(event) => {
								if (suppressClickRef.current) {
									suppressClickRef.current = false;
									return;
								}
								openDockLightbox(event.currentTarget);
							}}
						>
							<img key={renderedDock.url} src={renderedDock.url} alt="暂存截图缩略图" draggable={false} />
							{renderedDock.hasEnv && (
								<span className="image-env-badge" aria-hidden="true">
									<Layers size={12} strokeWidth={2.1} aria-hidden="true" />
									<span>环境</span>
								</span>
							)}
						</button>
						{renderedDock.extraCount > 0 && (
							<button
								type="button"
								className="floating-capture-more"
								title={`另有 ${renderedDock.extraCount} 张截图，点击预览队列`}
								aria-label={`查看其余 ${renderedDock.extraCount} 张暂存截图`}
								onClick={(event) => {
									if (suppressClickRef.current) {
										suppressClickRef.current = false;
										return;
									}
									openDockLightbox(event.currentTarget);
								}}
							>
								+{renderedDock.extraCount}
							</button>
						)}
					</div>
				</section>
			)}
			{lightboxOpen && floatingQueue.length > 0 && (
				<QueueImageLightbox
					queue={lightboxItems}
					initialIndex={floatingQueue.length - 1}
					returnFocusTo={dockTriggerRef.current}
					onStripEnvAt={stripFloatingEnvAt}
					onDeleteAt={removeFloatingAt}
					onClose={() => setLightboxOpen(false)}
				/>
			)}
		</FloatingCaptureContext.Provider>
	);
}
