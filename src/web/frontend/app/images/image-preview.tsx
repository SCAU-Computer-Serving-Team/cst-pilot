import { Check, ChevronLeft, ChevronRight, Copy, Layers, Trash2 } from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { CapturedEnvContext } from "../data/types";
import { useDialogFocusTrap } from "../shell/dialog-focus";
import { IconSwap } from "../shell/icon-swap";
import { readDurationMs, readEasing } from "../shell/motion-tokens";
import { projectMomentum } from "../shell/use-drawer-gesture";
import { useWorkspaceShell } from "../shell/workspace-shell-context";

export type PreviewQueueItem = {
	id: string;
	src: string;
	alt: string;
	byteSize?: number;
	envContext?: CapturedEnvContext;
};

const LIGHTBOX_MIN_ZOOM = 0.25;
const LIGHTBOX_MAX_ZOOM = 5;
const imageByteSizeCache = new Map<string, number>();

function estimateDataUrlBytes(src: string): number | null {
	if (!src.startsWith("data:")) return null;
	const commaIdx = src.indexOf(",");
	if (commaIdx < 0) return null;
	const meta = src.slice(0, commaIdx);
	const data = src.slice(commaIdx + 1);
	if (meta.includes(";base64")) {
		const trimmed = data.replace(/\s+/g, "");
		const pad = trimmed.endsWith("==") ? 2 : trimmed.endsWith("=") ? 1 : 0;
		return Math.max(0, Math.floor((trimmed.length * 3) / 4) - pad);
	}
	try {
		return new TextEncoder().encode(decodeURIComponent(data)).byteLength;
	} catch {
		return data.length;
	}
}

function formatImageByteSize(bytes: number): string {
	if (bytes < 1024) return `${bytes} B`;
	if (bytes < 1024 * 1024) {
		const kb = bytes / 1024;
		return kb < 10 ? `${kb.toFixed(1)} KB` : `${Math.round(kb)} KB`;
	}
	return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function formatEnvCopyText(env: CapturedEnvContext): string {
	const lines: string[] = [];
	const fg = env.foregroundWindow;
	if (fg) {
		lines.push(`前台窗口：${fg.title || "（无标题）"}`);
		const proc = fg.processName || "未知";
		lines.push(fg.pid ? `进程：${proc} (PID ${fg.pid})` : `进程：${proc}`);
		if (fg.executablePath) lines.push(`路径：${fg.executablePath}`);
		if ((fg.width ?? 0) > 0) {
			const dpiPct = Math.round(((fg.dpi || 96) / 96) * 100);
			lines.push(`尺寸：${fg.width} × ${fg.height} · DPI ${dpiPct}%`);
		}
	}
	if (env.uiTextSummary?.length) {
		lines.push("界面文本摘要：");
		for (const item of env.uiTextSummary) {
			lines.push(`- ${item}`);
		}
	}
	const sys = env.systemState;
	if (sys) {
		const loadParts: string[] = [];
		if (sys.cpuUsedPercent !== undefined) loadParts.push(`CPU ${sys.cpuUsedPercent}%`);
		if (sys.memoryUsedPercent !== undefined) {
			loadParts.push(
				sys.memoryUsedMb !== undefined && sys.memoryTotalMb !== undefined
					? `内存 ${sys.memoryUsedPercent}% (${sys.memoryUsedMb}/${sys.memoryTotalMb} MB)`
					: `内存 ${sys.memoryUsedPercent}%`,
			);
		}
		if (loadParts.length) lines.push(`负载：${loadParts.join(" · ")}`);
		if (sys.networkSummary) lines.push(`网络：${sys.networkSummary}`);
		if (sys.monitors?.length) lines.push(`屏幕：${sys.monitors.join("；")}`);
	}
	return lines.join("\n");
}

async function copyImageSrcToClipboard(src: string): Promise<boolean> {
	if (typeof navigator === "undefined" || !navigator.clipboard?.write || typeof ClipboardItem === "undefined") {
		return false;
	}
	try {
		const resp = await fetch(src);
		const blob = await resp.blob();
		let pngBlob = blob;
		if (blob.type !== "image/png") {
			const bitmap = await createImageBitmap(blob);
			try {
				const canvas = document.createElement("canvas");
				canvas.width = bitmap.width;
				canvas.height = bitmap.height;
				const ctx = canvas.getContext("2d");
				if (!ctx) return false;
				ctx.drawImage(bitmap, 0, 0);
				pngBlob = await new Promise<Blob>((resolve, reject) => {
					canvas.toBlob((out) => (out ? resolve(out) : reject(new Error("PNG encode failed"))), "image/png");
				});
			} finally {
				bitmap.close();
			}
		}
		await navigator.clipboard.write([new ClipboardItem({ "image/png": pngBlob })]);
		return true;
	} catch {
		return false;
	}
}

/** 所有本地图片共用预览入口；支持单图或隔离队列（悬浮队列 / 对话多媒体队列）翻页与队列内删除。 */
export function PreviewableImage({
	src,
	alt,
	className,
	buttonClassName = "image-open",
	label = `预览${alt}`,
	envContext,
	onStripEnv,
	queue,
	queueIndex = 0,
	onStripEnvAt,
	onDeleteAt,
	showEnvDrawerWhenBlank = false,
}: {
	src: string;
	alt: string;
	className?: string;
	buttonClassName?: string;
	label?: string;
	envContext?: CapturedEnvContext;
	onStripEnv?: () => void;
	queue?: readonly PreviewQueueItem[];
	queueIndex?: number;
	onStripEnvAt?: (index: number) => void;
	onDeleteAt?: (index: number) => void;
	showEnvDrawerWhenBlank?: boolean;
}) {
	const trigger = useRef<HTMLButtonElement>(null);
	const image = useRef<HTMLImageElement>(null);
	const [opened, setOpened] = useState(false);
	const shell = useWorkspaceShell();
	const appActiveRef = useRef(Boolean(shell?.appActive));
	const focusFrame = useRef(0);
	appActiveRef.current = Boolean(shell?.appActive);
	useEffect(() => () => cancelAnimationFrame(focusFrame.current), []);
	const restoreFocus = useCallback(() => {
		if (appActiveRef.current) return;
		cancelAnimationFrame(focusFrame.current);
		if (trigger.current?.isConnected && !trigger.current.closest("[inert]")) {
			trigger.current.focus({ preventScroll: true });
			return;
		}
		focusFrame.current = requestAnimationFrame(() => {
			if (!appActiveRef.current && trigger.current?.isConnected && !trigger.current.closest("[inert]")) {
				trigger.current.focus({ preventScroll: true });
			}
		});
	}, []);
	const close = useCallback(
		(alreadyFocused = false) => {
			setOpened(false);
			if (!alreadyFocused) restoreFocus();
		},
		[restoreFocus],
	);

	const effectiveQueue: readonly PreviewQueueItem[] =
		queue && queue.length > 0 ? queue : [{ id: src, src, alt, envContext }];
	const clampedInitial = Math.max(0, Math.min(queueIndex, effectiveQueue.length - 1));

	return (
		<>
			<button
				ref={trigger}
				type="button"
				className={`${buttonClassName}${envContext ? " image-open--has-env" : ""}`}
				aria-label={label}
				onClick={() => {
					if (image.current?.naturalWidth) setOpened(true);
				}}
			>
				<img ref={image} src={src} alt={alt} className={className} />
				{envContext && (
					<span className="image-env-badge" aria-hidden="true">
						<Layers size={10} strokeWidth={2.1} aria-hidden="true" />
						<span>环境</span>
					</span>
				)}
			</button>
			{opened &&
				image.current &&
				createPortal(
					<ImagePreview
						image={image.current}
						queue={effectiveQueue}
						initialIndex={clampedInitial}
						onStripEnvAt={onStripEnvAt ?? (onStripEnv ? () => onStripEnv() : undefined)}
						onDeleteAt={onDeleteAt}
						showEnvDrawerWhenBlank={showEnvDrawerWhenBlank}
						onBeginClose={restoreFocus}
						onClose={close}
					/>,
					document.body,
				)}
		</>
	);
}

/** 独立灯箱入口：用于悬浮截图队列与输入框草稿队列预览（支持 ←/→ 切图、环境抽屉折叠、Ctrl+C 复制与队列内删除）。 */
export function QueueImageLightbox({
	queue,
	initialIndex = 0,
	returnFocusTo,
	fallbackFocusTo,
	onStripEnvAt,
	onDeleteAt,
	onClose,
}: {
	queue: readonly PreviewQueueItem[];
	initialIndex?: number;
	returnFocusTo?: HTMLElement | null;
	fallbackFocusTo?: HTMLElement | null;
	onStripEnvAt?: (index: number) => void;
	onDeleteAt?: (index: number) => void;
	onClose: () => void;
}) {
	const shell = useWorkspaceShell();
	const appActiveRef = useRef(Boolean(shell?.appActive));
	appActiveRef.current = Boolean(shell?.appActive);
	const capturedFocusRef = useRef<HTMLElement | null>(null);
	if (capturedFocusRef.current === null && typeof document !== "undefined") {
		capturedFocusRef.current =
			returnFocusTo ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
	}
	const fallbackFocusRef = useRef<HTMLElement | null>(fallbackFocusTo ?? null);
	fallbackFocusRef.current = fallbackFocusTo ?? null;
	const focusFrame = useRef(0);
	useEffect(() => () => cancelAnimationFrame(focusFrame.current), []);

	const restoreFocus = useCallback(() => {
		if (appActiveRef.current) return;
		const tryFocus = () => {
			if (appActiveRef.current) return false;
			const target = returnFocusTo ?? capturedFocusRef.current;
			if (target?.isConnected && !target.closest("[inert]")) {
				target.focus({ preventScroll: true });
				return true;
			}
			const fallback = fallbackFocusRef.current;
			if (fallback?.isConnected && !fallback.closest("[inert]")) {
				fallback.focus({ preventScroll: true });
				return true;
			}
			return false;
		};
		cancelAnimationFrame(focusFrame.current);
		if (tryFocus()) return;
		focusFrame.current = requestAnimationFrame(() => {
			void tryFocus();
		});
	}, [returnFocusTo]);

	const handleClose = useCallback(
		(alreadyFocused = false) => {
			onClose();
			if (!alreadyFocused) restoreFocus();
		},
		[onClose, restoreFocus],
	);

	if (queue.length === 0) return null;
	return createPortal(
		<ImagePreview
			image={null}
			queue={queue}
			initialIndex={Math.max(0, Math.min(initialIndex, queue.length - 1))}
			onStripEnvAt={onStripEnvAt}
			onDeleteAt={onDeleteAt}
			showEnvDrawerWhenBlank
			onBeginClose={restoreFocus}
			onClose={handleClose}
		/>,
		document.body,
	);
}

function ImagePreview({
	image,
	queue,
	initialIndex,
	onStripEnvAt,
	onDeleteAt,
	showEnvDrawerWhenBlank,
	onBeginClose,
	onClose,
}: {
	image: HTMLImageElement | null;
	queue: readonly PreviewQueueItem[];
	initialIndex: number;
	onStripEnvAt?: (index: number) => void;
	onDeleteAt?: (index: number) => void;
	showEnvDrawerWhenBlank: boolean;
	onBeginClose: () => void;
	onClose: (alreadyFocused?: boolean) => void;
}) {
	const [activeIndex, setActiveIndex] = useState(initialIndex);
	const clampedIndex = Math.max(0, Math.min(activeIndex, Math.max(0, queue.length - 1)));
	const current = queue[clampedIndex];
	const anyEnvInQueue = queue.some((item) => Boolean(item.envContext));
	const canHaveDrawer =
		Boolean(current?.envContext) || (showEnvDrawerWhenBlank && (anyEnvInQueue || Boolean(onDeleteAt)));
	const [drawerOpen, setDrawerOpen] = useState(() => Boolean(queue[initialIndex]?.envContext));
	const [view, setView] = useState({ scale: 1, x: 0, y: 0 });
	const [spaceHeld, setSpaceHeld] = useState(false);
	const [panning, setPanning] = useState(false);
	const [outgoingSlide, setOutgoingSlide] = useState<{
		key: string;
		src: string;
		alt: string;
		dir: -1 | 1;
	} | null>(null);
	const [measuredBytes, setMeasuredBytes] = useState<number | null>(() => {
		const item = queue[initialIndex];
		if (!item) return null;
		if (typeof item.byteSize === "number" && item.byteSize >= 0) return item.byteSize;
		const cached = imageByteSizeCache.get(item.src);
		if (cached !== undefined) return cached;
		return estimateDataUrlBytes(item.src);
	});
	const [copiedImage, setCopiedImage] = useState(false);
	const [copiedEnv, setCopiedEnv] = useState(false);
	const copyImgTimer = useRef<number | null>(null);
	const copyEnvTimer = useRef<number | null>(null);
	const outgoingTimer = useRef<number | null>(null);
	const currentIdRef = useRef<string | undefined>(current?.id);
	currentIdRef.current = current?.id;
	const prevSlideRef = useRef<{ id: string; src: string; alt: string; index: number } | null>(
		current ? { id: current.id, src: current.src, alt: current.alt, index: clampedIndex } : null,
	);
	const pendingSlideDirRef = useRef<-1 | 0 | 1>(0);
	const dialog = useRef<HTMLDialogElement>(null);
	const zoom = useRef<HTMLDivElement>(null);
	const canvasRef = useRef<HTMLDivElement>(null);
	const slideLayerRef = useRef<HTMLDivElement>(null);
	const scrim = useRef<HTMLDivElement>(null);
	const counterRef = useRef<HTMLSpanElement>(null);
	const requestClose = useRef<(immediate?: boolean) => void>(() => {});
	const onBeginCloseRef = useRef(onBeginClose);
	const onCloseRef = useRef(onClose);
	const exitingLayerRef = useRef(false);
	const closedRef = useRef(false);
	const viewRef = useRef(view);
	viewRef.current = view;
	const spaceHeldRef = useRef(spaceHeld);
	spaceHeldRef.current = spaceHeld;
	const panDragRef = useRef<{
		pointerId: number;
		startX: number;
		startY: number;
		baseX: number;
		baseY: number;
	} | null>(null);
	const shell = useWorkspaceShell();
	onBeginCloseRef.current = onBeginClose;
	onCloseRef.current = onClose;
	useDialogFocusTrap(dialog, dialog);

	const resetView = useCallback(() => {
		setView({ scale: 1, x: 0, y: 0 });
		setPanning(false);
		panDragRef.current = null;
	}, []);

	useEffect(() => {
		return () => {
			if (copyImgTimer.current !== null) window.clearTimeout(copyImgTimer.current);
			if (copyEnvTimer.current !== null) window.clearTimeout(copyEnvTimer.current);
			if (outgoingTimer.current !== null) window.clearTimeout(outgoingTimer.current);
		};
	}, []);

	// 切换队列项或删除当前项后重置缩放、平移与复制反馈态，并计算当前图片体积
	const currentSlideId = current?.id;
	const currentSrc = current?.src;
	const currentByteSize = current?.byteSize;
	useEffect(() => {
		if (currentSlideId === undefined || currentSrc === undefined) return;
		if (copyImgTimer.current !== null) {
			window.clearTimeout(copyImgTimer.current);
			copyImgTimer.current = null;
		}
		if (copyEnvTimer.current !== null) {
			window.clearTimeout(copyEnvTimer.current);
			copyEnvTimer.current = null;
		}
		setCopiedImage(false);
		setCopiedEnv(false);
		resetView();

		if (typeof currentByteSize === "number" && currentByteSize >= 0) {
			setMeasuredBytes(currentByteSize);
			return;
		}
		const cached = imageByteSizeCache.get(currentSrc);
		if (cached !== undefined) {
			setMeasuredBytes(cached);
			return;
		}
		const dataSize = estimateDataUrlBytes(currentSrc);
		if (dataSize !== null) {
			imageByteSizeCache.set(currentSrc, dataSize);
			setMeasuredBytes(dataSize);
			return;
		}
		let cancelled = false;
		setMeasuredBytes(null);
		void fetch(currentSrc)
			.then((resp) => {
				const headerLen = Number(resp.headers.get("content-length") ?? "");
				if (Number.isFinite(headerLen) && headerLen > 0) return headerLen;
				return resp.blob().then((b) => b.size);
			})
			.then((size) => {
				if (cancelled || !Number.isFinite(size) || size < 0) return;
				imageByteSizeCache.set(currentSrc, size);
				setMeasuredBytes(size);
			})
			.catch(() => {});
		return () => {
			cancelled = true;
		};
	}, [currentSlideId, currentSrc, currentByteSize, resetView]);

	useEffect(() => {
		if (queue.length === 0) {
			requestClose.current(true);
		} else if (activeIndex >= queue.length) {
			setActiveIndex(queue.length - 1);
		}
	}, [queue.length, activeIndex]);

	useEffect(() => {
		if (shell?.appActive) requestClose.current(true);
	}, [shell?.appActive]);

	// 队列切图方向动效（180ms ease-out 位移+交叉淡入，可随时打断；减少动态效果时仅交叉淡入）
	const currentAlt = current?.alt ?? "";
	useLayoutEffect(() => {
		if (currentSlideId === undefined || currentSrc === undefined) return;
		const prev = prevSlideRef.current;
		prevSlideRef.current = { id: currentSlideId, src: currentSrc, alt: currentAlt, index: clampedIndex };
		if (!prev || prev.id === currentSlideId) return;
		const dir: -1 | 1 =
			pendingSlideDirRef.current !== 0 ? pendingSlideDirRef.current : clampedIndex < prev.index ? -1 : 1;
		pendingSlideDirRef.current = 0;

		const reduced = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
		setOutgoingSlide({ key: `${prev.id}-${Date.now()}`, src: prev.src, alt: prev.alt, dir });
		if (outgoingTimer.current !== null) window.clearTimeout(outgoingTimer.current);
		outgoingTimer.current = window.setTimeout(
			() => {
				setOutgoingSlide(null);
				outgoingTimer.current = null;
			},
			reduced ? 120 : 185,
		);

		const layer = slideLayerRef.current;
		if (!layer) return;
		for (const anim of layer.getAnimations()) anim.cancel();
		const easing = dialog.current ? readEasing(dialog.current) : "cubic-bezier(0.22, 1, 0.36, 1)";
		if (reduced) {
			layer.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 120, easing });
		} else {
			layer.animate(
				[
					{ opacity: 0, transform: `translate3d(${dir * 28}px, 0, 0) scale(0.985)` },
					{ opacity: 1, transform: "translate3d(0, 0, 0) scale(1)" },
				],
				{ duration: 180, easing },
			);
		}
	}, [currentSlideId, currentSrc, currentAlt, clampedIndex]);

	const stepQueue = useCallback(
		(delta: -1 | 1) => {
			pendingSlideDirRef.current = delta;
			resetView();
			setActiveIndex((prev) => {
				if (queue.length <= 1) return 0;
				const next = prev + delta;
				if (next < 0) return 0;
				if (next >= queue.length) return queue.length - 1;
				return next;
			});
		},
		[queue.length, resetView],
	);

	const handleCopyImage = useCallback(() => {
		if (!current) return;
		const targetId = current.id;
		void copyImageSrcToClipboard(current.src).then((ok) => {
			if (!ok || currentIdRef.current !== targetId) return;
			setCopiedImage(true);
			if (copyImgTimer.current !== null) window.clearTimeout(copyImgTimer.current);
			copyImgTimer.current = window.setTimeout(() => {
				setCopiedImage(false);
				copyImgTimer.current = null;
			}, 1600);
		});
	}, [current]);

	const handleCopyEnv = useCallback(() => {
		if (!current?.envContext) return;
		const text = formatEnvCopyText(current.envContext);
		if (!text) return;
		const targetId = current.id;
		void navigator.clipboard?.writeText(text).then(
			() => {
				if (currentIdRef.current !== targetId) return;
				setCopiedEnv(true);
				if (copyEnvTimer.current !== null) window.clearTimeout(copyEnvTimer.current);
				copyEnvTimer.current = window.setTimeout(() => {
					setCopiedEnv(false);
					copyEnvTimer.current = null;
				}, 1600);
			},
			() => {},
		);
	}, [current]);

	useEffect(() => {
		const onKeyDown = (event: KeyboardEvent) => {
			if (event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
			if (event.code === "Space" && !event.ctrlKey && !event.metaKey && !event.altKey) {
				event.preventDefault();
				if (!spaceHeldRef.current) setSpaceHeld(true);
				return;
			}
			if ((event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && event.key.toLowerCase() === "c") {
				const sel = window.getSelection();
				if (sel && sel.toString().length > 0) return;
				event.preventDefault();
				handleCopyImage();
				return;
			}
			if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
			if (event.key === "ArrowLeft") {
				if (queue.length > 1) {
					event.preventDefault();
					stepQueue(-1);
				}
			} else if (event.key === "ArrowRight") {
				if (queue.length > 1) {
					event.preventDefault();
					stepQueue(1);
				}
			}
		};
		const onKeyUp = (event: KeyboardEvent) => {
			if (event.code === "Space") {
				// 空格仅控制进入抓手状态；松开空格不中断正在进行的拖图，拖图由指针抬起/失捕获/窗口失焦结束（P2-01）
				setSpaceHeld(false);
			}
		};
		const onWindowBlur = () => {
			setSpaceHeld(false);
			setPanning(false);
			panDragRef.current = null;
		};
		window.addEventListener("keydown", onKeyDown, true);
		window.addEventListener("keyup", onKeyUp, true);
		window.addEventListener("blur", onWindowBlur);
		return () => {
			window.removeEventListener("keydown", onKeyDown, true);
			window.removeEventListener("keyup", onKeyUp, true);
			window.removeEventListener("blur", onWindowBlur);
		};
	}, [queue.length, stepQueue, handleCopyImage]);

	useEffect(() => {
		const canvasEl = canvasRef.current;
		if (!canvasEl) return;
		const onWheel = (event: WheelEvent) => {
			const rect = canvasEl.getBoundingClientRect();
			if (
				event.clientX < rect.left ||
				event.clientX > rect.right ||
				event.clientY < rect.top ||
				event.clientY > rect.bottom
			) {
				return;
			}
			event.preventDefault();
			if (event.ctrlKey || event.metaKey) {
				const rawZoomDelta = Math.abs(event.deltaY) > 1e-4 ? event.deltaY : event.deltaX;
				if (Math.abs(rawZoomDelta) <= 1e-4) return;
				const factor = rawZoomDelta < 0 ? 1.15 : 1 / 1.15;
				const mx = event.clientX - (rect.left + rect.width / 2);
				const my = event.clientY - (rect.top + rect.height / 2);
				setView((prev) => {
					const nextScale = Math.min(
						LIGHTBOX_MAX_ZOOM,
						Math.max(LIGHTBOX_MIN_ZOOM, prev.scale * factor),
					);
					if (Math.abs(nextScale - prev.scale) < 1e-4) return prev;
					const ratio = nextScale / prev.scale;
					const nextX = Math.max(-3200, Math.min(3200, mx - (mx - prev.x) * ratio));
					const nextY = Math.max(-3200, Math.min(3200, my - (my - prev.y) * ratio));
					return { scale: nextScale, x: nextX, y: nextY };
				});
				return;
			}
			const unitScale =
				event.deltaMode === 1 ? 28 : event.deltaMode === 2 ? rect.height * 0.85 : 1;
			let dx = event.deltaX * unitScale;
			let dy = event.deltaY * unitScale;
			if (event.shiftKey && Math.abs(dx) < 1e-4) {
				dx = dy;
				dy = 0;
			}
			if (Math.abs(dx) < 1e-4 && Math.abs(dy) < 1e-4) return;
			setView((prev) => {
				const nextX = Math.max(-3200, Math.min(3200, prev.x - dx));
				const nextY = Math.max(-3200, Math.min(3200, prev.y - dy));
				if (Math.abs(nextX - prev.x) < 1e-4 && Math.abs(nextY - prev.y) < 1e-4) return prev;
				return { scale: prev.scale, x: nextX, y: nextY };
			});
		};
		canvasEl.addEventListener("wheel", onWheel, { passive: false });
		return () => canvasEl.removeEventListener("wheel", onWheel);
	}, []);

	useLayoutEffect(() => {
		const modal = dialog.current;
		const content = zoom.current;
		const background = scrim.current;
		if (!modal || !content || !background) return;
		const motion = window.matchMedia("(prefers-reduced-motion: reduce)");
		const visibility = image ? image.style.visibility : "";
		const overflow = document.documentElement.style.overflow;
		const initialWidth = window.innerWidth;
		let animation: Animation | undefined;
		let fade: Animation | undefined;
		let counterFade: Animation | undefined;
		let closing = false;
		const cancelAnimations = () => {
			animation?.cancel();
			fade?.cancel();
			counterFade?.cancel();
			animation = undefined;
			fade = undefined;
			counterFade = undefined;
		};
		const clearInline = () => {
			content.style.removeProperty("transform");
			background.style.removeProperty("opacity");
			counterRef.current?.style.removeProperty("opacity");
		};
		const transform = () => {
			if (!image) return "scale(0.96)";
			const source = image.getBoundingClientRect();
			const target = content.getBoundingClientRect();
			if (!image.isConnected || !source.width || !source.height || !target.width || !target.height) return "none";
			return `translate(${source.left + source.width / 2 - target.left - target.width / 2}px, ${source.top + source.height / 2 - target.top - target.height / 2}px) scale(${source.width / target.width}, ${source.height / target.height})`;
		};
		const options = (token: string, fallbackMs: number) => ({
			duration: readDurationMs(modal, token, fallbackMs),
			easing: readEasing(modal),
		});
		modal.showModal();
		modal.focus({ preventScroll: true });
		document.documentElement.style.overflow = "hidden";
		if (!motion.matches) {
			animation = content.animate([{ transform: transform() }, { transform: "none" }], options("--normal", 240));
			fade = background.animate([{ opacity: 0 }, { opacity: 1 }], options("--normal", 240));
			if (counterRef.current) {
				counterFade = counterRef.current.animate(
					[
						{ opacity: 0, transform: "translateY(4px)" },
						{ opacity: 1, transform: "translateY(0)" },
					],
					options("--normal", 240),
				);
			}
		}
		if (image) image.style.visibility = "hidden";
		closedRef.current = false;
		let focusRestored = false;
		const finishExit = () => {
			if (closedRef.current) return;
			closedRef.current = true;
			exitingLayerRef.current = false;
			modal.removeAttribute("data-exiting");
			modal.inert = false;
			if (modal.open) modal.close();
			onCloseRef.current(focusRestored);
		};
		const close = (immediate = false) => {
			if (closing && !immediate) return;
			closing = true;
			const currentTransform = getComputedStyle(content).transform;
			const opacity = getComputedStyle(background).opacity;
			const counterEl = counterRef.current;
			const counterOpacity = counterEl ? getComputedStyle(counterEl).opacity : "1";
			cancelAnimations();
			clearInline();
			document.documentElement.style.overflow = overflow;
			if (immediate || motion.matches) {
				finishExit();
				return;
			}
			const targetTransform = transform();
			exitingLayerRef.current = true;
			if (modal.open) modal.close();
			modal.setAttribute("data-exiting", "true");
			modal.inert = true;
			modal.show();
			focusRestored = true;
			onBeginCloseRef.current();
			animation = content.animate(
				[{ transform: currentTransform }, { transform: targetTransform }],
				options("--fast", 150),
			);
			fade = background.animate([{ opacity }, { opacity: 0 }], options("--fast", 150));
			if (counterEl) {
				counterFade = counterEl.animate(
					[
						{ opacity: counterOpacity, transform: "translateY(0)" },
						{ opacity: 0, transform: "translateY(4px)" },
					],
					options("--fast", 150),
				);
			}
			void animation.finished.then(finishExit, () => {});
		};
		requestClose.current = close;

		let pointerId: number | null = null;
		let startX = 0;
		let startY = 0;
		let dragging = false;
		let lastDy = 0;
		let startTransform = new DOMMatrixReadOnly();
		let startOpacity = 1;
		let startCounterOpacity = 1;
		let samples: Array<{ y: number; t: number }> = [];

		const computeVelocityY = (now: number) => {
			const cutoff = now - 90;
			while (samples.length && samples[0]!.t < cutoff) samples.shift();
			if (samples.length < 2) return 0;
			const first = samples[0]!;
			const last = samples[samples.length - 1]!;
			const dt = last.t - first.t;
			return dt > 0 ? ((last.y - first.y) / dt) * 1000 : 0;
		};

		const onPointerDown = (event: PointerEvent) => {
			const v = viewRef.current;
			const isTransformed = Math.abs(v.scale - 1) > 0.005 || Math.abs(v.x) > 0.5 || Math.abs(v.y) > 0.5;
			if (closing || pointerId !== null || spaceHeldRef.current || isTransformed) return;
			if (event.pointerType === "mouse" && event.button !== 0) return;
			const targetEl = event.target as HTMLElement | null;
			// 仅排除导航、工具栏与其他命令按钮；允许适应窗口模式下直接从图片本体下拉关闭（C05）
			if (targetEl?.closest("button, .image-preview-toolbar, .image-preview-nav")) return;
			pointerId = event.pointerId;
			startX = event.clientX;
			startY = event.clientY;
			dragging = false;
			lastDy = 0;
			samples = [{ y: event.clientY, t: event.timeStamp }];
		};
		const onPointerMove = (event: PointerEvent) => {
			if (pointerId !== event.pointerId || closing) return;
			const dx = event.clientX - startX;
			const dy = event.clientY - startY;
			if (!dragging) {
				if (Math.hypot(dx, dy) < 8) return;
				const tr = getComputedStyle(content).transform;
				startTransform = tr === "none" ? new DOMMatrixReadOnly() : new DOMMatrixReadOnly(tr);
				startOpacity = Number(getComputedStyle(background).opacity);
				startCounterOpacity = counterRef.current ? Number(getComputedStyle(counterRef.current).opacity) : 1;
				cancelAnimations();
				dragging = true;
				try {
					content.setPointerCapture(event.pointerId);
				} catch {
					/* 合成事件不支持捕获时静默降级 */
				}
			}
			lastDy = dy;
			const absY = Math.abs(dy);
			const dragScale = Math.max(0.84, 1 - absY / 1400);
			const dragOpacity = Math.max(0.15, 1 - absY / 420);
			content.style.transform = `translate3d(${startTransform.m41 + dx * 0.25}px, ${startTransform.m42 + dy}px, 0) scale(${startTransform.m11 * dragScale}, ${startTransform.m22 * dragScale})`;
			background.style.opacity = String(startOpacity * dragOpacity);
			if (counterRef.current) {
				counterRef.current.style.opacity = String(startCounterOpacity * Math.max(0, 1 - absY / 160));
			}
			samples.push({ y: event.clientY, t: event.timeStamp });
			if (samples.length > 8) samples.shift();
		};
		const finishDrag = (event: PointerEvent, cancelled: boolean) => {
			if (pointerId !== event.pointerId) return;
			const wasDragging = dragging;
			const dy = lastDy;
			pointerId = null;
			dragging = false;
			try {
				if (content.hasPointerCapture(event.pointerId)) content.releasePointerCapture(event.pointerId);
			} catch {
				/* 忽略释放失败 */
			}
			if (!wasDragging) return;
			const vy = cancelled ? 0 : computeVelocityY(event.timeStamp);
			const projected = dy + projectMomentum(vy, 0.99);
			if (!cancelled && (Math.abs(dy) >= 96 || Math.abs(vy) >= 520 || Math.abs(projected) >= 180)) {
				close(false);
				return;
			}
			const currentTransform = content.style.transform || "none";
			const currentBg = background.style.opacity || "1";
			const currentCounter = counterRef.current?.style.opacity || "1";
			clearInline();
			if (motion.matches) return;
			animation = content.animate(
				[{ transform: currentTransform }, { transform: "none" }],
				options("--normal", 240),
			);
			fade = background.animate([{ opacity: currentBg }, { opacity: 1 }], options("--normal", 240));
			if (counterRef.current) {
				counterFade = counterRef.current.animate(
					[{ opacity: currentCounter }, { opacity: 1 }],
					options("--normal", 240),
				);
			}
		};
		const onPointerUp = (event: PointerEvent) => finishDrag(event, false);
		const onPointerCancel = (event: PointerEvent) => finishDrag(event, true);
		const onLostCapture = (event: PointerEvent) => {
			if (event.target === content) finishDrag(event, true);
		};

		content.addEventListener("pointerdown", onPointerDown);
		content.addEventListener("pointermove", onPointerMove);
		content.addEventListener("lostpointercapture", onLostCapture);
		window.addEventListener("pointerup", onPointerUp);
		window.addEventListener("pointercancel", onPointerCancel);

		const reduceMotion = () => {
			if (!motion.matches) return;
			cancelAnimations();
			if (!dragging) clearInline();
			if (closing) finishExit();
		};
		const onResize = () => {
			if (Math.abs(window.innerWidth - initialWidth) > 2) close(false);
		};
		window.addEventListener("resize", onResize);
		motion.addEventListener("change", reduceMotion);
		return () => {
			cancelAnimations();
			clearInline();
			exitingLayerRef.current = false;
			modal.removeAttribute("data-exiting");
			modal.inert = false;
			content.removeEventListener("pointerdown", onPointerDown);
			content.removeEventListener("pointermove", onPointerMove);
			content.removeEventListener("lostpointercapture", onLostCapture);
			window.removeEventListener("pointerup", onPointerUp);
			window.removeEventListener("pointercancel", onPointerCancel);
			if (pointerId !== null && content.hasPointerCapture(pointerId)) content.releasePointerCapture(pointerId);
			window.removeEventListener("resize", onResize);
			motion.removeEventListener("change", reduceMotion);
			if (image) image.style.visibility = visibility;
			document.documentElement.style.overflow = overflow;
			if (modal.open) modal.close();
		};
	}, [image]);

	if (!current) return null;
	const envContext = current.envContext;
	const hasPrev = clampedIndex > 0;
	const hasNext = clampedIndex < queue.length - 1;
	const showDrawerPanel = canHaveDrawer && drawerOpen;

	const sys = envContext?.systemState;
	const loadSummary = (() => {
		if (!sys) return "";
		const parts: string[] = [];
		if (sys.cpuUsedPercent !== undefined) parts.push(`CPU ${sys.cpuUsedPercent}%`);
		if (sys.memoryUsedPercent !== undefined) {
			parts.push(
				sys.memoryUsedMb !== undefined && sys.memoryTotalMb !== undefined
					? `内存 ${sys.memoryUsedPercent}% (${sys.memoryUsedMb}/${sys.memoryTotalMb} MB)`
					: `内存 ${sys.memoryUsedPercent}%`,
			);
		}
		return parts.join(" · ");
	})();

	const isFit = Math.abs(view.scale - 1) < 0.005 && Math.abs(view.x) < 0.5 && Math.abs(view.y) < 0.5;
	const fileSizeLabel = measuredBytes !== null ? formatImageByteSize(measuredBytes) : "—";

	return (
		// biome-ignore lint/a11y/useKeyWithClickEvents: dialog 原生 Esc 与内部按钮提供键盘操作，背景点击仅处理鼠标。
		<dialog
			ref={dialog}
			tabIndex={-1}
			className="image-preview"
			data-panning={panning ? "true" : "false"}
			aria-label="图片预览"
			onClose={() => {
				if (!exitingLayerRef.current && !closedRef.current) {
					closedRef.current = true;
					onClose(false);
				}
			}}
			onCancel={(event) => {
				event.preventDefault();
				requestClose.current(false);
			}}
			onClick={(event) => {
				event.stopPropagation();
				const targetEl = event.target as HTMLElement | null;
				if (
					event.target === event.currentTarget ||
					targetEl?.classList.contains("image-preview-stack") ||
					targetEl?.classList.contains("image-preview-stage")
				) {
					requestClose.current(false);
				}
			}}
		>
			<div ref={scrim} className="tier-3-scrim image-preview-scrim" aria-hidden="true" />
			<div className="image-preview-stack">
				{queue.length > 1 && (
					<span ref={counterRef} className="image-preview-counter" aria-live="polite">
						{clampedIndex + 1} / {queue.length}
					</span>
				)}

				<div className="image-preview-stage" data-drawer-open={showDrawerPanel ? "true" : "false"}>
					{/* 左侧独立图片卡片（含底栏图片大小 / 适应窗口 / 复制图片 / 删除 / 环境信息开关） */}
					<div ref={zoom} className="image-preview-card">
						<div
							ref={canvasRef}
							role="application"
							aria-label="图片预览画布"
							className="image-preview-canvas"
							data-space-pan={spaceHeld ? "true" : "false"}
							data-panning={panning ? "true" : "false"}
							onDoubleClick={(event) => {
								const targetEl = event.target as HTMLElement | null;
								if (targetEl?.closest("button")) return;
								event.stopPropagation();
								resetView();
							}}
							onPointerDown={(event) => {
								if (event.button !== 0) return;
								const targetEl = event.target as HTMLElement | null;
								if (targetEl?.closest("button")) return;
								const isTransformed =
									Math.abs(viewRef.current.scale - 1) >= 0.005 ||
									Math.abs(viewRef.current.x) >= 0.5 ||
									Math.abs(viewRef.current.y) >= 0.5;
								if (!spaceHeldRef.current && !isTransformed) return;
								event.stopPropagation();
								panDragRef.current = {
									pointerId: event.pointerId,
									startX: event.clientX,
									startY: event.clientY,
									baseX: viewRef.current.x,
									baseY: viewRef.current.y,
								};
								setPanning(true);
								try {
									event.currentTarget.setPointerCapture(event.pointerId);
								} catch {
									/* 合成事件不支持捕获时静默降级 */
								}
							}}
							onPointerMove={(event) => {
								const drag = panDragRef.current;
								if (!drag || drag.pointerId !== event.pointerId) return;
								event.stopPropagation();
								const nextX = Math.max(-3200, Math.min(3200, drag.baseX + (event.clientX - drag.startX)));
								const nextY = Math.max(-3200, Math.min(3200, drag.baseY + (event.clientY - drag.startY)));
								setView((prev) => ({ ...prev, x: nextX, y: nextY }));
							}}
							onPointerUp={(event) => {
								const drag = panDragRef.current;
								if (!drag || drag.pointerId !== event.pointerId) return;
								panDragRef.current = null;
								setPanning(false);
								try {
									if (event.currentTarget.hasPointerCapture(event.pointerId)) {
										event.currentTarget.releasePointerCapture(event.pointerId);
									}
								} catch {
									/* 忽略释放失败 */
								}
							}}
							onPointerCancel={() => {
								panDragRef.current = null;
								setPanning(false);
							}}
							onLostPointerCapture={() => {
								panDragRef.current = null;
								setPanning(false);
							}}
						>
							{queue.length > 1 && (
								<button
									type="button"
									className="image-preview-nav image-preview-nav--prev"
									aria-label="上一张图片"
									disabled={!hasPrev}
									onClick={(event) => {
										event.stopPropagation();
										stepQueue(-1);
									}}
								>
									<ChevronLeft size={18} aria-hidden="true" />
								</button>
							)}
							{outgoingSlide && (
								<div
									key={outgoingSlide.key}
									className="image-preview-outgoing"
									data-dir={outgoingSlide.dir > 0 ? "next" : "prev"}
									aria-hidden="true"
								>
									<img src={outgoingSlide.src} alt="" draggable={false} />
								</div>
							)}
							<div ref={slideLayerRef} className="image-preview-slide-layer">
								<div
									className="image-preview-zoom"
									style={
										isFit
											? undefined
											: { transform: `translate3d(${view.x}px, ${view.y}px, 0) scale(${view.scale})` }
									}
								>
									<img src={current.src} alt={current.alt} draggable={false} />
								</div>
							</div>
							{queue.length > 1 && (
								<button
									type="button"
									className="image-preview-nav image-preview-nav--next"
									aria-label="下一张图片"
									disabled={!hasNext}
									onClick={(event) => {
										event.stopPropagation();
										stepQueue(1);
									}}
								>
									<ChevronRight size={18} aria-hidden="true" />
								</button>
							)}
						</div>

						<div className="image-preview-toolbar">
							<div className="image-preview-toolbar-left">
								<span className="image-preview-size-badge" title="图片大小">
									{fileSizeLabel}
								</span>
								<button type="button" className="image-preview-tool-btn" onClick={resetView}>
									适应窗口
								</button>
								<button
									type="button"
									className="image-preview-tool-btn"
									data-copied={copiedImage ? "true" : "false"}
									aria-label="复制图片"
									onClick={handleCopyImage}
								>
									<IconSwap
										active={copiedImage}
										idle={<Copy size={13} />}
										swapped={<Check size={13} />}
										size={13}
									/>
									<span>{copiedImage ? "已复制" : "复制图片"}</span>
								</button>
								{onDeleteAt && (
									<button
										type="button"
										className="image-preview-tool-btn image-preview-tool-btn--danger"
										aria-label="删除当前图片"
										onClick={() => {
											const nextLen = queue.length - 1;
											onDeleteAt(clampedIndex);
											if (nextLen <= 0) {
												requestClose.current(true);
											} else if (clampedIndex >= nextLen) {
												pendingSlideDirRef.current = -1;
												setActiveIndex(nextLen - 1);
											} else {
												pendingSlideDirRef.current = 1;
											}
										}}
									>
										<Trash2 size={13} aria-hidden="true" />
										<span>删除</span>
									</button>
								)}
							</div>

							{canHaveDrawer && (
								<button
									type="button"
									className="image-preview-tool-btn image-preview-env-toggle"
									data-open={drawerOpen ? "true" : "false"}
									aria-expanded={drawerOpen}
									onClick={() => setDrawerOpen((v) => !v)}
								>
									<Layers size={13} aria-hidden="true" />
									<span>环境信息</span>
								</button>
							)}
						</div>
					</div>

					{/* 右侧独立 340px 环境信息卡片（支持平滑展开/收起，对齐 BMALi / dEfYg） */}
					{canHaveDrawer && (
						<div className="image-env-drawer-shell" data-open={drawerOpen ? "true" : "false"}>
							<aside
								className="image-env-drawer"
								aria-label="附带环境信息"
								aria-hidden={!drawerOpen}
								inert={!drawerOpen || undefined}
							>
								<header className="image-env-drawer-head">
									<div className="image-env-drawer-title">
										<Layers size={15} className="image-env-drawer-title-icon" aria-hidden="true" />
										<strong>附带环境信息</strong>
									</div>
									<div className="image-env-drawer-head-actions">
										{envContext && (
											<button
												type="button"
												className="image-env-copy-btn"
												aria-label={copiedEnv ? "已复制环境信息" : "复制环境信息"}
												title={copiedEnv ? "已复制" : "复制环境信息"}
												data-copied={copiedEnv ? "true" : "false"}
												onClick={handleCopyEnv}
											>
												<IconSwap
													active={copiedEnv}
													idle={<Copy size={13} />}
													swapped={<Check size={13} />}
													size={13}
												/>
											</button>
										)}
										{envContext ? (
											onStripEnvAt ? (
												<button
													type="button"
													className="image-env-strip-btn"
													onClick={() => onStripEnvAt(clampedIndex)}
												>
													移出文本
												</button>
											) : (
												<span className="image-env-readonly-tag">只读</span>
											)
										) : (
											<span className="image-env-readonly-tag">空白</span>
										)}
									</div>
								</header>
								<div className="image-env-drawer-body">
									{envContext ? (
										<>
											<section className="image-env-group">
												<h4>前台窗口</h4>
												<dl className="image-env-kv">
													<div>
														<dt>标题</dt>
														<dd>{envContext.foregroundWindow?.title || "（无标题）"}</dd>
													</div>
													<div>
														<dt>进程</dt>
														<dd>
															{envContext.foregroundWindow?.processName || "未知"}
															{envContext.foregroundWindow?.pid
																? ` (PID ${envContext.foregroundWindow.pid})`
																: ""}
														</dd>
													</div>
													<div>
														<dt>路径</dt>
														<dd className="image-env-mono">
															{envContext.foregroundWindow?.executablePath || "未获取"}
														</dd>
													</div>
													<div>
														<dt>尺寸</dt>
														<dd className="image-env-mono">
															{(envContext.foregroundWindow?.width ?? 0) > 0
																? `${envContext.foregroundWindow?.width} × ${envContext.foregroundWindow?.height} · DPI ${Math.round(((envContext.foregroundWindow?.dpi || 96) / 96) * 100)}%`
																: "未知"}
														</dd>
													</div>
												</dl>
											</section>

											<section className="image-env-group">
												<h4>无障碍文本摘要</h4>
												<div className="image-env-summary-box">
													{envContext.uiTextSummary && envContext.uiTextSummary.length > 0 ? (
														envContext.uiTextSummary.map((line, idx) => (
															<p key={`${idx}-${line.slice(0, 16)}`}>{line}</p>
														))
													) : (
														<p className="image-env-summary-empty">无可提取文本</p>
													)}
												</div>
											</section>

											<section className="image-env-group">
												<h4>系统瞬时状态</h4>
												<dl className="image-env-kv">
													<div>
														<dt>负载</dt>
														<dd className="image-env-mono">{loadSummary || "未采集"}</dd>
													</div>
													<div>
														<dt>网络</dt>
														<dd>{sys?.networkSummary || "未采集"}</dd>
													</div>
													<div>
														<dt>屏幕</dt>
														<dd>{sys?.monitors?.length ? sys.monitors.join("；") : "未采集"}</dd>
													</div>
												</dl>
											</section>
										</>
									) : (
										<p className="image-env-blank">该图片未附带环境信息</p>
									)}
								</div>
							</aside>
						</div>
					)}
				</div>
			</div>
		</dialog>
	);
}
