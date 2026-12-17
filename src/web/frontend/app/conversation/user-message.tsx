import { Button } from "@heroui/react";
import { Check, CircleAlert, Copy, Loader2, Pencil, RotateCcw, X } from "lucide-react";
import { Fragment, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { OutgoingMessage } from "../data/message-outbox";
import { messageOutbox } from "../data/use-message-outbox";
import type { ContentPart, Message } from "../data/web-state";
import type { PreviewQueueItem } from "../images/image-preview";
import { IconSwap } from "../shell/icon-swap";
import { handleTextFieldVerticalArrow } from "../shell/input-shortcuts";
import { matchQuery } from "../shell/search-matcher";
import { ActionTooltip } from "../shell/tooltip-group";
import { useCopyFeedback } from "../shell/use-copy-feedback";
import { useWorkspaceShell } from "../shell/workspace-shell-context";
import { formatSkillUserText, textOf } from "./conversation-parts";
import { MessageImage, SUPPORTED_MESSAGE_IMAGE_MIME } from "./message-image";
import { OutgoingStatus, UserBubbleImages, useOutgoingStatusVisible } from "./outgoing-message";
import type { TranscriptFormat } from "./transcript-disclosure";
import { userTurnEditControls } from "./user-turn-edit";

export type UserImagePart = Extract<ContentPart, { type: "image" }>;
const NO_IMAGE_HASHES: string[] = [];
const BUBBLE_H_CHROME = 34; // 16px * 2 padding + 1px * 2 border
const BUBBLE_V_CHROME = 26; // 12px * 2 padding + 1px * 2 border
const BUBBLE_MIN_CONTENT_W = 40;
const BUBBLE_MAX_W = 640;
const BUBBLE_GAP = 8;
const BUBBLE_LINE_H = 24;
const BUBBLE_IMAGE_W = 120;
const BUBBLE_IMAGE_H = 88;

/** 乐观气泡与正式气泡共享组件和 key；确认只更新内容，不重新播放入场。 */
export function UserMessage({
	entryId,
	message,
	outgoing,
	fresh = false,
	running = false,
	submitDisabled = false,
	format,
	locateQuery,
	locateFading = false,
	onRetryTurn,
	onNotice,
	onError,
}: {
	entryId?: string;
	message: Message;
	outgoing?: OutgoingMessage;
	fresh?: boolean;
	running?: boolean;
	submitDisabled?: boolean;
	format?: TranscriptFormat;
	locateQuery?: string;
	locateFading?: boolean;
	onRetryTurn?: (entryId: string, text: string, images: UserImagePart[]) => Promise<boolean>;
	onNotice?: (message: string) => void;
	onError?: (message: string) => void;
}) {
	const [entering, setEntering] = useState(() => {
		if (format) return false;
		if (typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches) return false;
		return message.clientMessageId ? messageOutbox().claimEntrance(message.clientMessageId) : fresh;
	});
	const [actionsEntering, setActionsEntering] = useState(() => entering);
	useEffect(() => {
		if (!entering && !actionsEntering) return;
		const motion = window.matchMedia("(prefers-reduced-motion: reduce)");
		const sync = () => {
			if (motion.matches) {
				setEntering(false);
				setActionsEntering(false);
			}
		};
		sync();
		motion.addEventListener("change", sync);
		return () => motion.removeEventListener("change", sync);
	}, [entering, actionsEntering]);
	const { copied, copy } = useCopyFeedback({
		onCopied: () => onNotice?.("已复制消息内容"),
		onError: () => onError?.("无法复制，请检查浏览器权限。"),
	});
	const [editing, setEditing] = useState(false);
	const [sizing, setSizing] = useState(false);
	const [submitting, setSubmitting] = useState(false);
	const [draft, setDraft] = useState("");
	const { closeEditor, allowSubmit } = userTurnEditControls(running, submitDisabled, submitting);
	const editButtonRef = useRef<HTMLButtonElement>(null);
	const rowRef = useRef<HTMLDivElement>(null);
	const bubbleRef = useRef<HTMLDivElement>(null);
	const viewTextRef = useRef<HTMLDivElement>(null);
	const editInputRef = useRef<HTMLTextAreaElement>(null);
	const lineProbeRef = useRef<HTMLSpanElement>(null);
	const wrapProbeRef = useRef<HTMLDivElement>(null);
	const lastTargetSizeRef = useRef<{ w: number; h: number }>({ w: 0, h: 0 });
	const settleTimerRef = useRef<number | null>(null);
	const mounted = useRef(true);
	const shell = useWorkspaceShell();
	const tooltipsDisabled = Boolean(shell?.appActive);
	const originalText = formatSkillUserText(textOf(message));
	const clearSettleTimer = useCallback(() => {
		if (settleTimerRef.current !== null) {
			window.clearTimeout(settleTimerRef.current);
			settleTimerRef.current = null;
		}
	}, []);
	const releaseBubbleSizing = useCallback(() => {
		clearSettleTimer();
		const bubbleEl = bubbleRef.current;
		if (bubbleEl) {
			bubbleEl.style.removeProperty("--bubble-w");
			bubbleEl.style.removeProperty("--bubble-h");
			bubbleEl.removeAttribute("data-sizing");
			const imagesEl = bubbleEl.querySelector<HTMLElement>(".user-bubble-images");
			if (imagesEl) imagesEl.style.removeProperty("max-width");
		}
		if (viewTextRef.current) viewTextRef.current.style.removeProperty("width");
		lastTargetSizeRef.current = { w: 0, h: 0 };
		setSizing(false);
	}, [clearSettleTimer]);
	const measureAndApplyBubbleSize = useCallback((text: string, isEditingMode: boolean, instant: boolean) => {
		const bubbleEl = bubbleRef.current;
		const rowEl = rowRef.current;
		const lineProbe = lineProbeRef.current;
		const wrapProbe = wrapProbeRef.current;
		if (!bubbleEl || !rowEl || !lineProbe || !wrapProbe) return;
		const reduced = typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
		const rowW = Math.floor(rowEl.clientWidth || BUBBLE_MAX_W);
		const maxBubbleW = Math.max(120, Math.min(BUBBLE_MAX_W, rowW));
		const maxContentW = Math.max(BUBBLE_MIN_CONTENT_W, maxBubbleW - BUBBLE_H_CHROME);

		const imagesEl = bubbleEl.querySelector<HTMLElement>(".user-bubble-images");
		const imageCount = imagesEl ? imagesEl.children.length : 0;
		const perRow = Math.max(1, Math.floor((maxContentW + BUBBLE_GAP) / (BUBBLE_IMAGE_W + BUBBLE_GAP)));
		const imgCols = imageCount > 0 ? Math.min(imageCount, perRow) : 0;
		const imgRows = imageCount > 0 ? Math.ceil(imageCount / perRow) : 0;
		const imagesW = imgCols > 0 ? imgCols * BUBBLE_IMAGE_W + (imgCols - 1) * BUBBLE_GAP : 0;
		const imagesH = imgRows > 0 ? imgRows * BUBBLE_IMAGE_H + (imgRows - 1) * BUBBLE_GAP : 0;

		const showText = isEditingMode || text.trim().length > 0;
		let textContentW = 0;
		let textContentH = 0;
		if (showText) {
			lineProbe.textContent = text.length > 0 ? text : " ";
			const rawLineW = Math.ceil(lineProbe.getBoundingClientRect().width);
			const caretHeadroom = isEditingMode ? 2 : 0;
			textContentW = Math.max(BUBBLE_MIN_CONTENT_W, Math.min(maxContentW, rawLineW + caretHeadroom));
		}
		const contentW = Math.max(
			isEditingMode ? BUBBLE_MIN_CONTENT_W : 0,
			Math.min(maxContentW, Math.max(textContentW, imagesW)),
		);

		if (showText) {
			wrapProbe.style.width = `${Math.max(BUBBLE_MIN_CONTENT_W, contentW)}px`;
			wrapProbe.textContent = text.length === 0 ? " " : text.endsWith("\n") ? `${text}\u200b` : text;
			textContentH = Math.max(BUBBLE_LINE_H, Math.ceil(wrapProbe.getBoundingClientRect().height));
		}

		if (imagesEl && imageCount > 0) {
			imagesEl.style.maxWidth = `${contentW}px`;
		}

		const inputEl = editInputRef.current;
		if (isEditingMode && inputEl) {
			inputEl.style.width = `${contentW}px`;
			inputEl.style.height = `${textContentH}px`;
			const taScrollH = Math.ceil(inputEl.scrollHeight);
			if (taScrollH > textContentH) {
				textContentH = taScrollH;
				inputEl.style.height = `${textContentH}px`;
			}
			inputEl.scrollTop = 0;
			inputEl.scrollLeft = 0;
		} else if (!isEditingMode && showText && viewTextRef.current) {
			viewTextRef.current.style.width = `${contentW}px`;
		}

		const innerH = imagesH > 0 && textContentH > 0 ? imagesH + BUBBLE_GAP + textContentH : imagesH + textContentH;
		const targetW = Math.min(
			maxBubbleW,
			Math.max(BUBBLE_MIN_CONTENT_W + BUBBLE_H_CHROME, contentW + BUBBLE_H_CHROME),
		);
		const targetH = Math.max(BUBBLE_LINE_H + BUBBLE_V_CHROME, innerH + BUBBLE_V_CHROME);
		const prev = lastTargetSizeRef.current;
		const changed = Math.abs(prev.w - targetW) > 0.5 || Math.abs(prev.h - targetH) > 0.5;
		if (!changed && !instant) return;
		lastTargetSizeRef.current = { w: targetW, h: targetH };

		if (instant || reduced) {
			bubbleEl.setAttribute("data-sizing", "instant");
			bubbleEl.style.setProperty("--bubble-w", `${targetW}px`);
			bubbleEl.style.setProperty("--bubble-h", `${targetH}px`);
			void bubbleEl.offsetHeight;
			bubbleEl.setAttribute("data-sizing", "active");
		} else {
			if (bubbleEl.getAttribute("data-sizing") !== "active") bubbleEl.setAttribute("data-sizing", "active");
			bubbleEl.style.setProperty("--bubble-w", `${targetW}px`);
			bubbleEl.style.setProperty("--bubble-h", `${targetH}px`);
		}
	}, []);
	useEffect(() => {
		mounted.current = true;
		return () => {
			mounted.current = false;
			clearSettleTimer();
		};
	}, [clearSettleTimer]);
	useEffect(() => {
		if (!editing) return;
		const el = editInputRef.current;
		if (!el) return;
		el.focus({ preventScroll: true });
		el.setSelectionRange(el.value.length, el.value.length);
	}, [editing]);
	useEffect(() => {
		if (editing && closeEditor) setEditing(false);
	}, [editing, closeEditor]);
	// 对齐模型选择器 .t-resize 机制：以 CSS 变量驱动气泡宽高 300ms ease-out 连续重算，不取消重建动画、不内置滚动条。
	useLayoutEffect(() => {
		if (!sizing) return;
		if (editing) {
			clearSettleTimer();
			measureAndApplyBubbleSize(draft, true, false);
			return;
		}
		const reduced = typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
		if (reduced) {
			releaseBubbleSizing();
			return;
		}
		const prev = lastTargetSizeRef.current;
		measureAndApplyBubbleSize(originalText, false, false);
		const next = lastTargetSizeRef.current;
		if (Math.abs(prev.w - next.w) <= 1 && Math.abs(prev.h - next.h) <= 1) {
			releaseBubbleSizing();
			return;
		}
		clearSettleTimer();
		settleTimerRef.current = window.setTimeout(() => {
			if (mounted.current) releaseBubbleSizing();
		}, 340);
	}, [clearSettleTimer, draft, editing, measureAndApplyBubbleSize, originalText, releaseBubbleSizing, sizing]);
	useEffect(() => {
		if (!editing) return;
		const rowEl = rowRef.current;
		if (!rowEl || typeof ResizeObserver === "undefined") return;
		let lastRowW = Math.floor(rowEl.clientWidth || BUBBLE_MAX_W);
		// 仅响应行宽变化（窗口缩放），避免气泡自身高度过渡触发 instant 复位。
		const ro = new ResizeObserver(() => {
			const nextRowW = Math.floor(rowEl.clientWidth || BUBBLE_MAX_W);
			if (nextRowW === lastRowW) return;
			lastRowW = nextRowW;
			measureAndApplyBubbleSize(editInputRef.current?.value ?? "", true, true);
		});
		ro.observe(rowEl);
		return () => ro.disconnect();
	}, [editing, measureAndApplyBubbleSize]);
	const highlightedOriginal = useMemo(() => {
		if (!locateQuery?.trim() || !originalText) return originalText;
		const hit = matchQuery(originalText, locateQuery);
		if (!hit?.spans.length) return originalText;
		const nodes: React.ReactNode[] = [];
		let cursor = 0;
		for (const span of hit.spans) {
			const start = Math.max(cursor, Math.min(span.start, originalText.length));
			const end = Math.max(start, Math.min(span.end, originalText.length));
			if (start > cursor) nodes.push(<Fragment key={`p-${cursor}`}>{originalText.slice(cursor, start)}</Fragment>);
			if (end > start) {
				nodes.push(
					<mark key={`m-${start}`} className="locate-inline-mark" data-fading={locateFading || undefined}>
						{originalText.slice(start, end)}
					</mark>,
				);
			}
			cursor = end;
		}
		if (cursor < originalText.length)
			nodes.push(<Fragment key={`t-${cursor}`}>{originalText.slice(cursor)}</Fragment>);
		return nodes;
	}, [locateFading, locateQuery, originalText]);
	const userImages: UserImagePart[] = useMemo(
		() =>
			Array.isArray(message.content)
				? message.content.filter((part): part is UserImagePart => part.type === "image")
				: [],
		[message.content],
	);
	const displayUserImages = useMemo(
		() => userImages.filter((part) => SUPPORTED_MESSAGE_IMAGE_MIME.has(part.mimeType)),
		[userImages],
	);
	const userImageQueue = useMemo<PreviewQueueItem[]>(
		() =>
			displayUserImages.map((part, idx) => ({
				id: `${message.clientMessageId ?? entryId ?? "user"}-${idx}`,
				src: `data:${part.mimeType};base64,${part.data}`,
				alt: `附图 ${idx + 1}`,
				envContext: part.envContext,
			})),
		[displayUserImages, entryId, message.clientMessageId],
	);
	const outgoingStatusVisible = useOutgoingStatusVisible(outgoing);
	const canMutate = allowSubmit && !!entryId && !!onRetryTurn;
	const canRetry = canMutate && (Boolean(originalText.trim()) || userImages.length > 0);
	const canSubmitEdit = canMutate && (Boolean(draft.trim()) || userImages.length > 0);
	function enterEdit() {
		clearSettleTimer();
		const bubbleEl = bubbleRef.current;
		if (bubbleEl) {
			const rect = bubbleEl.getBoundingClientRect();
			const startW = Math.ceil(rect.width);
			const startH = Math.ceil(rect.height);
			if (startW > 0 && startH > 0) {
				lastTargetSizeRef.current = { w: startW, h: startH };
				bubbleEl.setAttribute("data-sizing", "instant");
				bubbleEl.style.setProperty("--bubble-w", `${startW}px`);
				bubbleEl.style.setProperty("--bubble-h", `${startH}px`);
				void bubbleEl.offsetHeight;
				bubbleEl.setAttribute("data-sizing", "active");
			}
		}
		setSizing(true);
		setDraft(originalText);
		setEditing(true);
	}
	function cancelEdit() {
		if (submitting) return;
		setEditing(false);
		requestAnimationFrame(() => editButtonRef.current?.focus({ preventScroll: true }));
	}
	async function submitEdit() {
		if (!entryId || !onRetryTurn || !canSubmitEdit) return;
		const trimmedDraft = draft.trim();
		if (trimmedDraft === originalText.trim()) {
			cancelEdit();
			return;
		}
		setSubmitting(true);
		try {
			const ok = await onRetryTurn(entryId, trimmedDraft, userImages);
			if (mounted.current && ok) setEditing(false);
		} finally {
			if (mounted.current) setSubmitting(false);
		}
	}
	return (
		<div
			className="user-line"
			data-fresh={entering || undefined}
			data-message-id={message.clientMessageId}
			onAnimationEnd={(event) => {
				if (event.animationName === "message-rise") setEntering(false);
			}}
		>
			<div className="user-message-content">
				<div ref={rowRef} className="user-bubble-row">
					{!format &&
						!editing &&
						outgoing &&
						outgoingStatusVisible &&
						(outgoing.state === "failed" || outgoing.state === "unknown") && (
							<span
								className="outgoing-fault-badge"
								data-kind={outgoing.state === "failed" ? "danger" : "warning"}
								aria-hidden="true"
							>
								<CircleAlert size={16} />
							</span>
						)}
					<div
						ref={bubbleRef}
						className={editing ? "user-bubble user-bubble--editing" : "user-bubble"}
						data-editing={editing || undefined}
					>
						{format ? (
							displayUserImages.length > 0 && (
								<div className="user-bubble-export-images">
									{displayUserImages.map((part, index) => (
										<MessageImage
											key={`${index}-${part.mimeType}`}
											part={part}
											index={index}
											format={format}
										/>
									))}
								</div>
							)
						) : (
							<UserBubbleImages
								hashes={outgoing?.images ?? NO_IMAGE_HASHES}
								messageId={message.clientMessageId}
								committed={userImageQueue}
							/>
						)}
						{editing ? (
							<textarea
								ref={editInputRef}
								className="user-edit-input"
								aria-label="修改消息内容"
								rows={1}
								disabled={submitting}
								value={draft}
								onChange={(event) => setDraft(event.target.value)}
								onKeyDown={(event) => {
									if (event.nativeEvent.isComposing || event.keyCode === 229) return;
									if (event.key === "Escape") {
										event.preventDefault();
										cancelEdit();
										return;
									}
									if (event.key === "Enter" && (!event.shiftKey || event.ctrlKey || event.metaKey)) {
										event.preventDefault();
										void submitEdit();
										return;
									}
									handleTextFieldVerticalArrow(event);
								}}
							/>
						) : (
							originalText.trim().length > 0 && (
								<div ref={viewTextRef} className="user-bubble-text">
									{highlightedOriginal}
								</div>
							)
						)}
					</div>
					{sizing && (
						<div className="user-edit-probe-host" aria-hidden="true">
							<span ref={lineProbeRef} className="user-edit-probe user-edit-probe--line" />
							<div ref={wrapProbeRef} className="user-edit-probe user-edit-probe--wrap" />
						</div>
					)}
				</div>
				{!format && !outgoing && (
					<div
						className="user-bubble-actions"
						data-fresh={actionsEntering || undefined}
						onAnimationEnd={(event) => {
							if (event.animationName === "user-actions-in") setActionsEntering(false);
						}}
					>
						{editing ? (
							<>
								<ActionTooltip label="取消编辑" isDisabled={tooltipsDisabled}>
									<Button
										variant="ghost"
										isIconOnly
										className="btn-icon xs-24"
										isDisabled={submitting}
										aria-label="取消编辑"
										onPress={cancelEdit}
									>
										<X size={14} aria-hidden="true" />
									</Button>
								</ActionTooltip>
								<ActionTooltip
									label={submitting ? "正在重新生成…" : "确认修改并重新生成"}
									isDisabled={tooltipsDisabled}
								>
									<Button
										variant="ghost"
										isIconOnly
										className="btn-icon xs-24 user-edit-confirm"
										isDisabled={!canSubmitEdit}
										aria-label="确认修改并重新生成"
										onPress={() => void submitEdit()}
									>
										{submitting ? (
											<Loader2 size={14} className="icon-spin" aria-hidden="true" />
										) : (
											<Check size={14} aria-hidden="true" />
										)}
									</Button>
								</ActionTooltip>
							</>
						) : (
							<>
								<ActionTooltip label={copied ? "已复制" : "复制"} isDisabled={tooltipsDisabled}>
									<Button
										variant="ghost"
										isIconOnly
										className="btn-icon xs-24"
										data-copied={copied || undefined}
										aria-label={copied ? "已复制消息" : "复制消息"}
										onPress={() => void copy(originalText)}
									>
										<IconSwap
											active={copied}
											size={14}
											idle={<Copy size={14} aria-hidden="true" />}
											swapped={<Check size={14} aria-hidden="true" />}
										/>
									</Button>
								</ActionTooltip>
								<ActionTooltip label="修改消息" isDisabled={tooltipsDisabled}>
									<Button
										ref={editButtonRef}
										variant="ghost"
										isIconOnly
										className="btn-icon xs-24"
										isDisabled={!canMutate}
										aria-label="修改消息"
										onPress={enterEdit}
									>
										<Pencil size={14} aria-hidden="true" />
									</Button>
								</ActionTooltip>
								<ActionTooltip label="重新生成" isDisabled={tooltipsDisabled}>
									<Button
										variant="ghost"
										isIconOnly
										className="btn-icon xs-24"
										isDisabled={!canRetry}
										aria-label="重新生成"
										onPress={() => {
											if (entryId && onRetryTurn) void onRetryTurn(entryId, originalText, userImages);
										}}
									>
										<RotateCcw size={14} aria-hidden="true" />
									</Button>
								</ActionTooltip>
							</>
						)}
					</div>
				)}
				{!format && !editing && outgoing && !outgoingStatusVisible && (
					<div className="user-bubble-actions user-bubble-actions--placeholder" aria-hidden="true" />
				)}
				{outgoing && <OutgoingStatus item={outgoing} visible={outgoingStatusVisible} />}
			</div>
		</div>
	);
}
