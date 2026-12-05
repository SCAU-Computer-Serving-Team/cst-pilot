import { Button } from "@heroui/react";
import { Check, Copy, Pencil, RotateCcw } from "lucide-react";
import { Fragment, useEffect, useMemo, useRef, useState } from "react";
import type { OutgoingMessage } from "../data/message-outbox";
import { messageOutbox } from "../data/use-message-outbox";
import type { ContentPart, Message } from "../data/web-state";
import { IconSwap } from "../shell/icon-swap";
import { handleTextFieldVerticalArrow } from "../shell/input-shortcuts";
import { matchQuery } from "../shell/search-matcher";
import { ActionTooltip } from "../shell/tooltip-group";
import { useCopyFeedback } from "../shell/use-copy-feedback";
import { useWorkspaceShell } from "../shell/workspace-shell-context";
import { textOf } from "./conversation-parts";
import { MessageImage } from "./message-image";
import { OutgoingImages, OutgoingStatus } from "./outgoing-message";
import type { TranscriptFormat } from "./transcript-disclosure";

export type UserImagePart = Extract<ContentPart, { type: "image" }>;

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
	const mounted = useRef(true);
	const shell = useWorkspaceShell();
	const tooltipsDisabled = Boolean(shell?.appActive);
	useEffect(() => {
		mounted.current = true;
		return () => {
			mounted.current = false;
		};
	}, []);
	useEffect(() => {
		if (!editing) return;
		const el = editInputRef.current;
		if (!el) return;
		el.focus();
		el.setSelectionRange(el.value.length, el.value.length);
	}, [editing]);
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
	const userImages: UserImagePart[] = Array.isArray(message.content)
		? message.content.filter((part): part is UserImagePart => part.type === "image")
		: [];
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
				{editing ? (
					<div className="user-edit-card">
						<textarea
							ref={editInputRef}
							className="user-edit-input"
							aria-label="修改消息内容"
							rows={Math.min(10, Math.max(2, draft.split("\n").length))}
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
						{highlightedOriginal}
						{outgoing ? (
							<OutgoingImages hashes={outgoing.images} />
						) : (
							userImages.map((part, index) => (
								<MessageImage key={`${index}-${part.mimeType}`} part={part} index={index} format={format} />
							))
						)}
					</div>
				)}
				{!format && !outgoing && !editing && (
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
				{outgoing && <OutgoingStatus item={outgoing} />}
			</div>
		</div>
	);
}
