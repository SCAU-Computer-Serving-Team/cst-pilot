import { Button } from "@heroui/react";
import { Check, CircleAlert, Copy, Pencil, RotateCcw } from "lucide-react";
import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { OutgoingMessage } from "../data/message-outbox";
import { messageOutbox } from "../data/use-message-outbox";
import type { ContentPart, Message } from "../data/web-state";
import type { PreviewQueueItem } from "../images/image-preview";
import { IconSwap } from "../shell/icon-swap";
import { handleTextFieldVerticalArrow } from "../shell/input-shortcuts";
import { readEasing } from "../shell/motion-tokens";
import { matchQuery } from "../shell/search-matcher";
import { ActionTooltip } from "../shell/tooltip-group";
import { useCopyFeedback } from "../shell/use-copy-feedback";
import { useWorkspaceShell } from "../shell/workspace-shell-context";
import { textOf } from "./conversation-parts";
import { MessageImage, SUPPORTED_MESSAGE_IMAGE_MIME } from "./message-image";
import { OutgoingStatus, UserBubbleImages, useOutgoingStatusVisible } from "./outgoing-message";
import type { TranscriptFormat } from "./transcript-disclosure";

export type UserImagePart = Extract<ContentPart, { type: "image" }>;
const NO_IMAGE_HASHES: string[] = [];

/** 乐观气泡与正式气泡共享组件和 key；确认只更新内容，不重新播放入场。 */
export function UserMessage({
	entryId,
	message,
	outgoing,
	fresh = false,
	running = false,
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
	useEffect(() => {
		if (!entering) return;
		const motion = window.matchMedia("(prefers-reduced-motion: reduce)");
		const sync = () => {
			if (motion.matches) setEntering(false);
		};
		sync();
		motion.addEventListener("change", sync);
		return () => motion.removeEventListener("change", sync);
	}, [entering]);
	const { copied, copy } = useCopyFeedback({
		onCopied: () => onNotice?.("已复制消息内容"),
		onError: () => onError?.("无法复制，请检查浏览器权限。"),
	});
	const [editing, setEditing] = useState(false);
	const [submitting, setSubmitting] = useState(false);
	const [draft, setDraft] = useState("");
	const editButtonRef = useRef<HTMLButtonElement>(null);
	const editInputRef = useRef<HTMLTextAreaElement>(null);
	const morphRef = useRef<HTMLDivElement>(null);
	const morphPrevRectRef = useRef<{ width: number; height: number } | null>(null);
	const morphAnimRef = useRef<Animation | null>(null);
	const mounted = useRef(true);
	const shell = useWorkspaceShell();
	const tooltipsDisabled = Boolean(shell?.appActive);
	useEffect(() => {
		mounted.current = true;
		return () => {
			mounted.current = false;
			morphAnimRef.current?.cancel();
		};
	}, []);
	useEffect(() => {
		if (!editing) return;
		const el = editInputRef.current;
		if (!el) return;
		el.focus();
		el.setSelectionRange(el.value.length, el.value.length);
	}, [editing]);
	// 进入/退出编辑态及增减行输入时，按右对齐锚点平滑过渡气泡宽高（200ms ease-out，可随时打断）
	useLayoutEffect(() => {
		const morphEl = morphRef.current;
		if (!morphEl) return;
		const textarea = editInputRef.current;
		if (editing && textarea && draft.length >= 0) {
			textarea.style.height = "auto";
			const nextTaH = Math.min(240, Math.max(48, textarea.scrollHeight));
			textarea.style.height = `${nextTaH}px`;
		}
		const reduced = typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
		const liveRect = morphAnimRef.current ? morphEl.getBoundingClientRect() : null;
		if (morphAnimRef.current) {
			morphAnimRef.current.cancel();
			morphAnimRef.current = null;
			morphEl.removeAttribute("data-morphing");
		}
		const targetRect = morphEl.getBoundingClientRect();
		const prev = liveRect ? { width: liveRect.width, height: liveRect.height } : morphPrevRectRef.current;
		morphPrevRectRef.current = { width: targetRect.width, height: targetRect.height };
		if (
			reduced ||
			!prev ||
			prev.width <= 0 ||
			prev.height <= 0 ||
			targetRect.width <= 0 ||
			targetRect.height <= 0 ||
			typeof morphEl.animate !== "function"
		) {
			return;
		}
		if (Math.abs(prev.width - targetRect.width) <= 1 && Math.abs(prev.height - targetRect.height) <= 1) {
			return;
		}
		morphEl.setAttribute("data-morphing", "true");
		const anim = morphEl.animate(
			[
				{ width: `${prev.width}px`, height: `${prev.height}px` },
				{ width: `${targetRect.width}px`, height: `${targetRect.height}px` },
			],
			{
				duration: 200,
				easing: readEasing(morphEl),
			},
		);
		morphAnimRef.current = anim;
		const clearMorph = () => {
			if (morphAnimRef.current === anim) {
				morphAnimRef.current = null;
				morphEl.removeAttribute("data-morphing");
			}
		};
		anim.onfinish = clearMorph;
		anim.oncancel = clearMorph;
	}, [editing, draft]);
	const originalText = textOf(message);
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
	const canMutate = !running && !submitting && !!entryId && !!onRetryTurn;
	const canRetry = canMutate && (Boolean(originalText.trim()) || userImages.length > 0);
	const canSubmitEdit = canMutate && (Boolean(draft.trim()) || userImages.length > 0);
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
				<div className="user-bubble-row">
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
					<div ref={morphRef} className="user-bubble-morph" data-editing={editing || undefined}>
						{editing ? (
							<div className="user-edit-card">
								<textarea
									ref={editInputRef}
									className="user-edit-input"
									aria-label="修改消息内容"
									rows={2}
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
								<div className="user-edit-actions">
									<button
										type="button"
										className="tier-1-btn-outline user-edit-btn"
										disabled={submitting}
										onClick={cancelEdit}
									>
										取消
									</button>
									<button
										type="button"
										className="tier-1-btn-primary user-edit-btn"
										disabled={!canSubmitEdit}
										onClick={() => void submitEdit()}
									>
										{submitting ? "正在生成…" : "保存并重新生成"}
									</button>
								</div>
							</div>
						) : (
							<div className="user-bubble">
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
								{originalText.trim().length > 0 && (
									<div className="user-bubble-text">{highlightedOriginal}</div>
								)}
							</div>
						)}
					</div>
				</div>
				{!format && !editing && !outgoing && (
					<div className="user-bubble-actions">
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
								onPress={() => {
									setDraft(originalText);
									setEditing(true);
								}}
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
