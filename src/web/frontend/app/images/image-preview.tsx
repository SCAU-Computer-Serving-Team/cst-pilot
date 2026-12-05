import { X } from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useDialogFocusTrap } from "../shell/dialog-focus";
import { readDurationMs, readEasing } from "../shell/motion-tokens";
import { projectMomentum } from "../shell/use-drawer-gesture";
import { useWorkspaceShell } from "../shell/workspace-shell-context";

/** 所有本地图片共用预览入口；仅在打开时挂载模态与动效监听。 */
export function PreviewableImage({
	src,
	alt,
	className,
	buttonClassName = "image-open",
	label = `预览${alt}`,
}: {
	src: string;
	alt: string;
	className?: string;
	buttonClassName?: string;
	label?: string;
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
	return (
		<>
			<button
				ref={trigger}
				type="button"
				className={buttonClassName}
				aria-label={label}
				onClick={() => {
					if (image.current?.naturalWidth) setOpened(true);
				}}
			>
				<img ref={image} src={src} alt={alt} className={className} />
			</button>
			{opened &&
				image.current &&
				createPortal(
					<ImagePreview image={image.current} onBeginClose={restoreFocus} onClose={close} />,
					document.body,
				)}
		</>
	);
}

function ImagePreview({
	image,
	onBeginClose,
	onClose,
}: {
	image: HTMLImageElement;
	onBeginClose: () => void;
	onClose: (alreadyFocused?: boolean) => void;
}) {
	const dialog = useRef<HTMLDialogElement>(null);
	const zoom = useRef<HTMLButtonElement>(null);
	const scrim = useRef<HTMLDivElement>(null);
	const closeBtn = useRef<HTMLButtonElement>(null);
	const requestClose = useRef<(immediate?: boolean) => void>(() => {});
	const onBeginCloseRef = useRef(onBeginClose);
	const onCloseRef = useRef(onClose);
	const exitingLayerRef = useRef(false);
	const closedRef = useRef(false);
	const suppressClick = useRef(false);
	const shell = useWorkspaceShell();
	onBeginCloseRef.current = onBeginClose;
	onCloseRef.current = onClose;
	useDialogFocusTrap(dialog);
	useEffect(() => {
		if (shell?.appActive) requestClose.current(true);
	}, [shell?.appActive]);
	useLayoutEffect(() => {
		const modal = dialog.current;
		const content = zoom.current;
		const background = scrim.current;
		const closeControl = closeBtn.current;
		if (!modal || !content || !background || !closeControl) return;
		const motion = window.matchMedia("(prefers-reduced-motion: reduce)");
		const visibility = image.style.visibility;
		const overflow = document.documentElement.style.overflow;
		const initialWidth = window.innerWidth;
		let animation: Animation | undefined;
		let fade: Animation | undefined;
		let closeFade: Animation | undefined;
		let closing = false;
		const cancelAnimations = () => {
			animation?.cancel();
			fade?.cancel();
			closeFade?.cancel();
			animation = undefined;
			fade = undefined;
			closeFade = undefined;
		};
		const clearInline = () => {
			content.style.removeProperty("transform");
			background.style.removeProperty("opacity");
			closeControl.style.removeProperty("opacity");
		};
		const transform = () => {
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
		document.documentElement.style.overflow = "hidden";
		if (!motion.matches) {
			animation = content.animate([{ transform: transform() }, { transform: "none" }], options("--normal", 240));
			fade = background.animate([{ opacity: 0 }, { opacity: 1 }], options("--normal", 240));
			closeFade = closeControl.animate(
				[
					{ opacity: 0, transform: "scale(0.92)" },
					{ opacity: 1, transform: "scale(1)" },
				],
				options("--normal", 240),
			);
		}
		image.style.visibility = "hidden";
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
			const current = getComputedStyle(content).transform;
			const opacity = getComputedStyle(background).opacity;
			const closeStyle = getComputedStyle(closeControl);
			const closeOpacity = closeStyle.opacity;
			const closeTransform = closeStyle.transform;
			cancelAnimations();
			clearInline();
			document.documentElement.style.overflow = overflow;
			if (immediate || motion.matches) {
				finishExit();
				return;
			}
			// 必须在清掉拖拽位移后重测目标回到源图的变换，避免原位置叠加旧 transform。
			const targetTransform = transform();
			// 首帧释放原生模态顶层并立即归焦（DESIGN.md），退场动画在无交互视觉层完成。
			exitingLayerRef.current = true;
			if (modal.open) modal.close();
			modal.setAttribute("data-exiting", "true");
			modal.inert = true;
			modal.show();
			focusRestored = true;
			onBeginCloseRef.current();
			animation = content.animate([{ transform: current }, { transform: targetTransform }], options("--fast", 150));
			fade = background.animate([{ opacity }, { opacity: 0 }], options("--fast", 150));
			closeFade = closeControl.animate(
				[
					{ opacity: closeOpacity, transform: closeTransform },
					{ opacity: 0, transform: "scale(0.92)" },
				],
				options("--fast", 150),
			);
			void animation.finished.then(finishExit, () => {});
		};
		requestClose.current = close;

		// 1:1 纵向拖拽收起预览：跟手位移 + 遮罩联动 + 速度动量交接。
		let pointerId: number | null = null;
		let startX = 0;
		let startY = 0;
		let dragging = false;
		let lastDy = 0;
		let startTransform = new DOMMatrixReadOnly();
		let startOpacity = 1;
		let startCloseOpacity = 1;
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
			if (closing || pointerId !== null) return;
			if (event.pointerType === "mouse" && event.button !== 0) return;
			suppressClick.current = false;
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
				const transform = getComputedStyle(content).transform;
				startTransform = transform === "none" ? new DOMMatrixReadOnly() : new DOMMatrixReadOnly(transform);
				startOpacity = Number(getComputedStyle(background).opacity);
				startCloseOpacity = Number(getComputedStyle(closeControl).opacity);
				cancelAnimations();
				dragging = true;
				suppressClick.current = true;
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
			closeControl.style.opacity = String(startCloseOpacity * Math.max(0, 1 - absY / 160));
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
			const currentClose = closeControl.style.opacity || "1";
			clearInline();
			if (motion.matches) return;
			animation = content.animate(
				[{ transform: currentTransform }, { transform: "none" }],
				options("--normal", 240),
			);
			fade = background.animate([{ opacity: currentBg }, { opacity: 1 }], options("--normal", 240));
			closeFade = closeControl.animate([{ opacity: currentClose }, { opacity: 1 }], options("--normal", 240));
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
		// 仅水平宽度变化时收回预览，避免移动端地址栏显隐引发高度抖动误关。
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
			image.style.visibility = visibility;
			document.documentElement.style.overflow = overflow;
			if (modal.open) modal.close();
		};
	}, [image]);
	return (
		// biome-ignore lint/a11y/useKeyWithClickEvents: dialog 原生 Esc 与内部关闭按钮提供键盘操作，背景点击仅处理鼠标。
		<dialog
			ref={dialog}
			className="image-preview"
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
				if (event.target === event.currentTarget) requestClose.current(false);
			}}
		>
			<div ref={scrim} className="tier-3-scrim image-preview-scrim" aria-hidden="true" />
			<button
				ref={closeBtn}
				type="button"
				className="image-preview-close"
				aria-label="关闭图片预览"
				onClick={() => requestClose.current(false)}
			>
				<X size={22} aria-hidden="true" />
			</button>
			<button
				ref={zoom}
				type="button"
				className="image-preview-zoom"
				aria-label="收起图片"
				onClick={(event) => {
					if (event.detail > 0 && suppressClick.current) {
						suppressClick.current = false;
						return;
					}
					requestClose.current(false);
				}}
			>
				<img
					src={image.currentSrc || image.src}
					alt={image.alt}
					width={image.naturalWidth}
					height={image.naturalHeight}
					draggable={false}
				/>
			</button>
		</dialog>
	);
}
