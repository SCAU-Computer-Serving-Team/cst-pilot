import { TriangleAlert } from "lucide-react";
import { type FormEvent, type RefObject, useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useDialogFocusTrap } from "./dialog-focus";
import { ErrorNotice } from "./error-notice";
import { handleTextFieldVerticalArrow } from "./input-shortcuts";
import { type DialogActionItem, KbdFocusOverlay, useDialogActionNav } from "./kbd-focus";
import { readDurationMs, readEasing } from "./motion-tokens";
import { useWorkspaceShell } from "./workspace-shell-context";

const RENAME_DIALOG_ACTIONS: readonly DialogActionItem[] = [
	{ id: "cancel", tone: "neutral" },
	{ id: "submit", tone: "accent" },
];

const TITLE_FAILURE_DIALOG_ACTIONS: readonly DialogActionItem[] = [{ id: "ok", tone: "accent" }];

export type TitleGenerationFailureItem = {
	sessionId: string;
	title: string;
	reason: string;
	automatic?: boolean;
};

/** 软件端通道接管（appActive）时立即同步关闭原生顶层 <dialog> 并卸载，避免盖在待机遮罩之上。 */
export function useStandbyDialogClose(dialogRef: RefObject<HTMLDialogElement | null>, onDismiss: () => void): void {
	const shell = useWorkspaceShell();
	const dismissRef = useRef(onDismiss);
	dismissRef.current = onDismiss;
	useEffect(() => {
		if (!shell?.appActive) return;
		if (dialogRef.current?.open) dialogRef.current.close();
		dismissRef.current();
	}, [shell?.appActive, dialogRef]);
}

/** 构造脱离原生顶层的纯视觉退场副本，使原生 `<dialog>` 可在关闭首帧立即 `close()` 解锁并归焦。 */
function spawnInertDialogExitGhost(modal: HTMLDialogElement): void {
	const motion = window.matchMedia("(prefers-reduced-motion: reduce)");
	if (motion.matches) return;
	const rect = modal.getBoundingClientRect();
	if (rect.width <= 0 || rect.height <= 0) return;

	const style = getComputedStyle(modal);
	const parsedOpacity = Number.parseFloat(style.opacity);
	const startOpacity = Number.isFinite(parsedOpacity) ? Math.min(1, Math.max(0, parsedOpacity)) : 1;
	const startTransform = style.transform === "none" ? "scale(1)" : style.transform;
	const scale = style.getPropertyValue("--scale-modal").trim() || "0.96";
	const easing = readEasing(modal);
	const duration = readDurationMs(modal, "--duration-quick", 150);

	// 退场副本使用未缩放布局尺寸并以原中心点对齐，避免入场中途取消时叠加二次 scale 产生跳变。
	const unscaledWidth = modal.offsetWidth || rect.width;
	const unscaledHeight = modal.offsetHeight || rect.height;
	const left = rect.left + (rect.width - unscaledWidth) / 2;
	const top = rect.top + (rect.height - unscaledHeight) / 2;

	const layer = document.createElement("div");
	layer.className = "dialog-exit-layer";
	layer.setAttribute("aria-hidden", "true");
	layer.inert = true;

	const backdrop = document.createElement("div");
	backdrop.className = "dialog-exit-backdrop tier-3-scrim";
	layer.appendChild(backdrop);

	const ghostCard = document.createElement("div");
	ghostCard.className = `${modal.className} dialog-exit-card`;
	ghostCard.style.left = `${left}px`;
	ghostCard.style.top = `${top}px`;
	ghostCard.style.width = `${unscaledWidth}px`;
	ghostCard.style.height = `${unscaledHeight}px`;

	const sourceInputs = modal.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>("input, textarea");
	for (const child of Array.from(modal.childNodes)) {
		ghostCard.appendChild(child.cloneNode(true));
	}
	const clonedInputs = ghostCard.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>("input, textarea");
	sourceInputs.forEach((src, index) => {
		const dst = clonedInputs[index];
		if (!dst) return;
		if (
			src instanceof HTMLInputElement &&
			dst instanceof HTMLInputElement &&
			(src.type === "checkbox" || src.type === "radio")
		) {
			dst.checked = src.checked;
		} else {
			dst.value = src.value;
		}
	});
	for (const el of ghostCard.querySelectorAll<HTMLElement>("[id], [role], [aria-labelledby], [aria-describedby]")) {
		el.removeAttribute("id");
		el.removeAttribute("role");
		el.removeAttribute("aria-labelledby");
		el.removeAttribute("aria-describedby");
	}
	layer.appendChild(ghostCard);
	document.body.appendChild(layer);

	const cardAnim = ghostCard.animate(
		[
			{ opacity: startOpacity, transform: startTransform },
			{ opacity: 0, transform: `scale(${scale})` },
		],
		{ duration, easing, fill: "forwards" },
	);
	const rawBackdropOpacity = Number.parseFloat(getComputedStyle(modal, "::backdrop").opacity);
	const backdropOpacity = Number.isFinite(rawBackdropOpacity) ? rawBackdropOpacity : startOpacity;
	const backdropAnim = backdrop.animate([{ opacity: backdropOpacity }, { opacity: 0 }], {
		duration,
		easing,
		fill: "forwards",
	});

	let removed = false;
	const cleanup = () => {
		if (removed) return;
		removed = true;
		motion.removeEventListener("change", onReduceMotion);
		cardAnim.cancel();
		backdropAnim.cancel();
		layer.remove();
	};
	const onReduceMotion = () => {
		if (motion.matches) cleanup();
	};
	motion.addEventListener("change", onReduceMotion);
	if (motion.matches) {
		cleanup();
		return;
	}
	void cardAnim.finished.then(cleanup, cleanup);
}

/**
 * 关闭首帧立即退出原生 `<dialog>` 模态锁并卸载归焦，同时由无交互、无语义的同位置视觉副本完成 150ms 淡出；
 * 减少动态开启时跳过退场副本直接关闭。保持与 `CredentialDialog` 相同的导出签名。
 */
export function useAnimatedDialogClose(dialogRef: RefObject<HTMLDialogElement | null>) {
	const [closing, setClosing] = useState(false);
	const mounted = useRef(false);
	const closingRef = useRef(false);

	useEffect(() => {
		mounted.current = true;
		return () => {
			mounted.current = false;
		};
	}, []);

	const requestClose = useCallback(
		(onDone: () => void) => {
			if (!mounted.current || closingRef.current) return;
			closingRef.current = true;
			setClosing(true);
			const modal = dialogRef.current;
			const motion = window.matchMedia("(prefers-reduced-motion: reduce)");
			if (modal?.open && !motion.matches) {
				spawnInertDialogExitGhost(modal);
			}
			if (modal?.open) modal.close();
			onDone();
		},
		[dialogRef],
	);
	return { requestClose, closing };
}

export function restorePreviousFocus(element: HTMLDialogElement | null, previous: Element | null): void {
	const active = document.activeElement;
	const focusRemainedInDialog = !active || active === document.body || Boolean(element?.contains(active));
	if (element?.open) element.close();
	if (
		focusRemainedInDialog &&
		!document.querySelector(".standby-scrim") &&
		previous instanceof HTMLElement &&
		previous !== document.body &&
		previous.isConnected &&
		!previous.closest("[inert]")
	) {
		previous.focus({ preventScroll: true });
	}
}

export function ConfirmDialog({
	title,
	description,
	cancelLabel = "取消",
	confirmLabel,
	danger = false,
	busy = false,
	onCancel,
	onConfirm,
}: {
	title: string;
	description: string;
	cancelLabel?: string;
	confirmLabel: string;
	danger?: boolean;
	busy?: boolean;
	onCancel: () => void;
	onConfirm: () => void;
}) {
	const dialog = useRef<HTMLDialogElement>(null);
	const cancel = useRef<HTMLButtonElement>(null);
	const titleId = useId();
	const descId = useId();
	const { requestClose, closing } = useAnimatedDialogClose(dialog);
	const actions = useMemo<readonly DialogActionItem[]>(
		() => [
			{ id: "cancel", tone: "neutral" },
			{ id: "confirm", tone: danger ? "danger" : "accent" },
		],
		[danger],
	);
	const actionNav = useDialogActionNav(actions, { initialId: "cancel", disabled: busy || closing });
	useDialogFocusTrap(dialog, cancel);
	useStandbyDialogClose(dialog, onCancel);
	useEffect(() => {
		const previous = document.activeElement;
		const element = dialog.current;
		element?.showModal();
		cancel.current?.focus();
		return () => restorePreviousFocus(element, previous);
	}, []);
	return createPortal(
		<dialog
			ref={dialog}
			className="tier-3-dialog exit-dialog confirm-dialog"
			aria-labelledby={titleId}
			aria-describedby={descId}
			onKeyDown={actionNav.onDialogKeyDown}
			onCancel={(event) => {
				event.preventDefault();
				if (!busy && !closing) requestClose(onCancel);
			}}
		>
			<div className={`dialog-title-row ${danger ? "dialog-title-row--danger" : "dialog-title-row--info"}`}>
				{danger && <TriangleAlert size={16} aria-hidden="true" />}
				<h2 id={titleId}>{title}</h2>
			</div>
			<p id={descId} className="exit-description">
				{description}
			</p>
			<div
				ref={actionNav.containerRef}
				className="exit-actions kbd-focus-scope kbd-dialog-actions"
				data-kbd-active={actionNav.kbdActive ? "true" : "false"}
			>
				<button
					type="button"
					ref={actionNav.registerButton("cancel", cancel)}
					className="tier-1-btn-outline"
					disabled={busy || closing}
					onPointerDown={actionNav.onButtonPointerDown}
					onFocus={() => actionNav.onButtonFocus("cancel")}
					onClick={() => requestClose(onCancel)}
				>
					{cancelLabel}
				</button>
				<button
					type="button"
					ref={actionNav.registerButton("confirm")}
					className={danger ? "tier-1-btn-danger solid-danger exit-confirm" : "tier-1-btn-primary dialog-primary"}
					disabled={busy || closing}
					onPointerDown={actionNav.onButtonPointerDown}
					onFocus={() => actionNav.onButtonFocus("confirm")}
					onClick={() => requestClose(onConfirm)}
				>
					{confirmLabel}
				</button>
				<KbdFocusOverlay
					containerRef={actionNav.containerRef}
					itemRefs={actionNav.itemRefs}
					targetId={actionNav.targetId}
					style={actionNav.kbdStyle}
					tone={actionNav.activeTone}
					railPlacement="bottom"
					bracketOutset={3}
				/>
			</div>
		</dialog>,
		document.body,
	);
}

export function SessionRenameDialog({
	initialTitle,
	onCancel,
	onSubmit,
}: {
	initialTitle: string;
	onCancel: () => void;
	onSubmit: (nextTitle: string) => Promise<void>;
}) {
	const dialog = useRef<HTMLDialogElement>(null);
	const input = useRef<HTMLInputElement>(null);
	const titleId = useId();
	const [name, setName] = useState(initialTitle);
	const [busy, setBusy] = useState(false);
	const [error, setError] = useState("");
	const { requestClose, closing } = useAnimatedDialogClose(dialog);
	const actionNav = useDialogActionNav(RENAME_DIALOG_ACTIONS, {
		requireButtonFocus: true,
		disabled: busy || closing,
	});
	useDialogFocusTrap(dialog, input);
	useStandbyDialogClose(dialog, onCancel);
	useEffect(() => {
		const previous = document.activeElement;
		const element = dialog.current;
		element?.showModal();
		input.current?.focus();
		input.current?.select();
		return () => restorePreviousFocus(element, previous);
	}, []);
	async function submit(event: FormEvent<HTMLFormElement>) {
		event.preventDefault();
		if (busy || closing || !dialog.current?.open) return;
		const trimmed = name.trim();
		if (!trimmed) return;
		if (trimmed === initialTitle) {
			requestClose(onCancel);
			return;
		}
		setBusy(true);
		setError("");
		try {
			await onSubmit(trimmed);
			requestClose(onCancel);
		} catch (cause) {
			setError(cause instanceof Error ? cause.message : "重命名失败");
			setBusy(false);
			requestAnimationFrame(() => input.current?.focus());
		}
	}
	return createPortal(
		<dialog
			ref={dialog}
			className="tier-3-dialog exit-dialog session-rename-dialog"
			aria-labelledby={titleId}
			onKeyDown={actionNav.onDialogKeyDown}
			onCancel={(event) => {
				event.preventDefault();
				if (!busy && !closing) requestClose(onCancel);
			}}
		>
			<div className="dialog-title-row">
				<h2 id={titleId}>重命名会话</h2>
			</div>
			<form className="dialog-form" onSubmit={(event) => void submit(event)}>
				<input
					ref={input}
					type="text"
					className="dialog-text-input"
					aria-label="会话名称"
					value={name}
					disabled={busy || closing}
					onChange={(event) => setName(event.target.value)}
					onKeyDown={(event) => {
						if (event.key === "Enter" && (event.nativeEvent.isComposing || event.keyCode === 229)) {
							event.preventDefault();
							return;
						}
						handleTextFieldVerticalArrow(event);
					}}
				/>
				{error && <ErrorNotice message={error} />}
				<div
					ref={actionNav.containerRef}
					className="exit-actions kbd-focus-scope kbd-dialog-actions"
					data-kbd-active={actionNav.kbdActive ? "true" : "false"}
				>
					<button
						type="button"
						ref={actionNav.registerButton("cancel")}
						className="tier-1-btn-outline"
						disabled={busy || closing}
						onPointerDown={actionNav.onButtonPointerDown}
						onFocus={() => actionNav.onButtonFocus("cancel")}
						onClick={() => requestClose(onCancel)}
					>
						取消
					</button>
					<button
						type="submit"
						ref={actionNav.registerButton("submit")}
						className="tier-1-btn-primary dialog-primary"
						disabled={busy || closing || !name.trim()}
						onPointerDown={actionNav.onButtonPointerDown}
						onFocus={() => actionNav.onButtonFocus("submit")}
					>
						{busy ? "正在保存…" : "保存"}
					</button>
					<KbdFocusOverlay
						containerRef={actionNav.containerRef}
						itemRefs={actionNav.itemRefs}
						targetId={actionNav.targetId}
						style={actionNav.kbdStyle}
						tone={actionNav.activeTone}
						railPlacement="bottom"
						bracketOutset={3}
					/>
				</div>
			</form>
		</dialog>,
		document.body,
	);
}

export function TitleGenerationFailureDialog({
	failures,
	onClose,
}: {
	failures: readonly TitleGenerationFailureItem[];
	onClose: () => void;
}) {
	const dialog = useRef<HTMLDialogElement>(null);
	const okRef = useRef<HTMLButtonElement>(null);
	const titleId = useId();
	const descId = useId();
	const { requestClose, closing } = useAnimatedDialogClose(dialog);
	const actionNav = useDialogActionNav(TITLE_FAILURE_DIALOG_ACTIONS, { initialId: "ok", disabled: closing });
	useDialogFocusTrap(dialog, okRef);
	useStandbyDialogClose(dialog, onClose);
	useEffect(() => {
		const previous = document.activeElement;
		const element = dialog.current;
		element?.showModal();
		okRef.current?.focus();
		return () => restorePreviousFocus(element, previous);
	}, []);

	if (!failures.length) return null;
	const single = failures.length === 1 ? failures[0]! : null;
	const allAutomatic = failures.every((item) => item.automatic);
	const heading = single
		? single.automatic
			? "自动命名失败"
			: "AI 重命名失败"
		: allAutomatic
			? `${failures.length} 个会话自动命名失败`
			: `${failures.length} 个会话 AI 重命名失败`;

	return createPortal(
		<dialog
			ref={dialog}
			className="tier-3-dialog exit-dialog title-failure-dialog"
			aria-labelledby={titleId}
			aria-describedby={descId}
			onKeyDown={actionNav.onDialogKeyDown}
			onCancel={(event) => {
				event.preventDefault();
				if (!closing) requestClose(onClose);
			}}
		>
			<div className="dialog-title-row dialog-title-row--warning">
				<TriangleAlert size={16} aria-hidden="true" />
				<h2 id={titleId}>{heading}</h2>
			</div>
			{single ? (
				<>
					{single.title.trim() && <p className="title-failure-session">{single.title.trim()}</p>}
					<p id={descId} className="exit-description">
						{single.reason}
					</p>
				</>
			) : (
				<>
					<p id={descId} className="exit-description">
						以下会话未能生成标题，已保留原标题：
					</p>
					<section
						className="title-failure-list-region"
						// biome-ignore lint/a11y/noNoninteractiveTabindex: 可滚动失败列表支持键盘聚焦与上下滚动浏览。
						tabIndex={0}
						aria-label="失败会话列表"
						onKeyDown={(event) => {
							if (event.key !== "Tab" && event.key !== "Escape") {
								event.stopPropagation();
							}
						}}
					>
						<ul className="title-failure-list">
							{failures.map((item) => (
								<li key={`${item.sessionId}:${item.reason}`}>
									<strong>{item.title.trim() || "新对话"}</strong>
									<span>{item.reason}</span>
								</li>
							))}
						</ul>
					</section>
				</>
			)}
			<div
				ref={actionNav.containerRef}
				className="exit-actions kbd-focus-scope kbd-dialog-actions"
				data-kbd-active={actionNav.kbdActive ? "true" : "false"}
			>
				<button
					type="button"
					ref={actionNav.registerButton("ok", okRef)}
					className="tier-1-btn-primary dialog-primary"
					disabled={closing}
					onPointerDown={actionNav.onButtonPointerDown}
					onFocus={() => actionNav.onButtonFocus("ok")}
					onClick={() => requestClose(onClose)}
				>
					知道了
				</button>
				<KbdFocusOverlay
					containerRef={actionNav.containerRef}
					itemRefs={actionNav.itemRefs}
					targetId={actionNav.targetId}
					style={actionNav.kbdStyle}
					tone={actionNav.activeTone}
					railPlacement="bottom"
					bracketOutset={3}
				/>
			</div>
		</dialog>,
		document.body,
	);
}
