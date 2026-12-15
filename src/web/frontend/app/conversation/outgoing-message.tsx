import { Button } from "@heroui/react";
import { CircleAlert, Clock3 } from "lucide-react";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Link } from "react-router";
import {
	type DraftImage,
	getOutboxImageMeta,
	getOutboxImagePreviews,
	holdOutboxImagePreviews,
	loadImages,
	type OutboxImagePreview,
} from "../composer/draft-images";
import { presentError } from "../data/error-presenter";
import { isWaitingItemBlocked, type OutgoingMessage } from "../data/message-outbox";
import { messageOutbox, useMessageOutbox } from "../data/use-message-outbox";
import { PreviewableImage, type PreviewQueueItem } from "../images/image-preview";
import { ConfirmDialog } from "../shell/app-dialogs";

export const EDIT_OUTGOING_EVENT = "cst-edit-outgoing";
const WAITING_REVEAL_DELAY_MS = 200;
const labels = {
	waiting: "等待提交",
	sending: "发送中…",
	unknown: "发送结果待确认",
	failed: "发送失败",
	accepted: "已接受，正在同步…",
};

/**
 * 避免新入箱消息在 `waiting -> sending` 的 1 微任务间隙闪现「等待提交 / 编辑 / 移除」造成气泡跳动：
 * 仅当存在同会话前置未确认项（真正排队阻塞）或停留 waiting 超过阈值时才展示状态条。
 */
export function useOutgoingStatusVisible(item?: OutgoingMessage): boolean {
	const { records } = useMessageOutbox();
	const blocked = item ? isWaitingItemBlocked(item, records) : false;
	const [waitingElapsed, setWaitingElapsed] = useState(false);
	const isUnblockedWaiting = item?.state === "waiting" && !blocked;
	useEffect(() => {
		if (!isUnblockedWaiting) {
			setWaitingElapsed(false);
			return;
		}
		const timer = window.setTimeout(() => setWaitingElapsed(true), WAITING_REVEAL_DELAY_MS);
		return () => window.clearTimeout(timer);
	}, [isUnblockedWaiting]);
	if (!item || item.state === "sending" || item.state === "accepted") return false;
	if (item.state === "waiting") return blocked || waitingElapsed;
	return true;
}

/** 同一条消息从本地图片切到完整快照时，保留缩略图节点与已打开的灯箱。 */
export function UserBubbleImages({
	hashes,
	messageId,
	committed,
}: {
	hashes: string[];
	messageId?: string;
	committed: readonly PreviewQueueItem[];
}) {
	const [cached] = useState<readonly OutboxImagePreview[] | undefined>(() =>
		messageId ? getOutboxImagePreviews(messageId) : undefined,
	);
	const [loadedImages, setLoadedImages] = useState<DraftImage[]>([]);
	const lastHashes = useRef(hashes);
	if (hashes.length > 0) lastHashes.current = hashes;
	const imageHashes = lastHashes.current;
	const [ready, setReady] = useState<readonly PreviewQueueItem[]>([]);
	const awaitingDecode = committed.length > 0 && committed !== ready && Boolean(cached?.length || loadedImages.length);
	const needsAsyncLoad = Boolean(!cached?.length && imageHashes.length && (committed.length === 0 || awaitingDecode));
	const useCached = Boolean(cached?.length && (committed.length === 0 || awaitingDecode));
	useLayoutEffect(() => {
		if (useCached && messageId && cached) return holdOutboxImagePreviews(messageId, cached);
	}, [cached, messageId, useCached]);
	useEffect(() => {
		if (!awaitingDecode) return;
		let active = true;
		void Promise.allSettled(
			committed.map((item) => {
				const image = new Image();
				image.src = item.src;
				return image.decode();
			}),
		).then(() => {
			if (active) setReady(committed);
		});
		return () => {
			active = false;
		};
	}, [awaitingDecode, committed]);
	useEffect(() => {
		if (!needsAsyncLoad) return;
		let active = true;
		let loaded: DraftImage[] = [];
		void loadImages(imageHashes, messageId ? getOutboxImageMeta(messageId) : undefined)
			.then((result) => {
				loaded = result;
				if (active) setLoadedImages(result);
				else for (const image of result) URL.revokeObjectURL(image.url);
			})
			.catch(() => {});
		return () => {
			active = false;
			for (const image of loaded) URL.revokeObjectURL(image.url);
		};
	}, [imageHashes, messageId, needsAsyncLoad]);
	const images = useCached ? cached : loadedImages;
	const queue = useMemo<readonly PreviewQueueItem[]>(
		() =>
			committed.length && !awaitingDecode
				? committed
				: (images ?? []).map((image, idx) => ({
						id: `${messageId ?? "user"}-${idx}`,
						src: image.url,
						alt: `附图 ${idx + 1}`,
						envContext: image.envContext,
					})),
		[awaitingDecode, committed, images, messageId],
	);
	if (queue.length === 0) return null;
	return (
		<div className="user-bubble-images">
			{queue.map((image, index) => (
				<PreviewableImage
					key={image.id}
					className="message-image"
					src={image.src}
					alt={image.alt}
					envContext={image.envContext}
					queue={queue}
					queueIndex={index}
				/>
			))}
		</div>
	);
}
export function OutgoingStatus({ item, visible }: { item: OutgoingMessage; visible?: boolean }) {
	const [busy, setBusy] = useState(false);
	const [error, setError] = useState("");
	const [confirmRemove, setConfirmRemove] = useState(false);
	const outbox = messageOutbox();
	const inferredVisible = useOutgoingStatusVisible(visible === undefined ? item : undefined);
	const shouldShow = visible ?? inferredVisible;
	async function act(action: () => Promise<void> | void) {
		if (busy) return;
		setBusy(true);
		try {
			await action();
			setError("");
		} catch (cause) {
			setError(cause instanceof Error ? cause.message : "操作未完成，请重试");
		} finally {
			setBusy(false);
		}
	}
	if (!shouldShow) return null;
	const editable = item.state === "failed" || (item.state === "waiting" && !item.attempted);
	const uncertain = item.state === "unknown";
	return (
		<div className="outgoing-status" data-state={item.state}>
			<div className="outgoing-actions">
				<output>
					{item.state === "failed" || uncertain ? (
						<CircleAlert size={14} aria-hidden="true" />
					) : (
						<Clock3 size={14} aria-hidden="true" />
					)}
					{labels[item.state]}
				</output>
				{uncertain && (
					<Button variant="ghost" isDisabled={busy} onPress={() => void act(() => outbox.check(item.id))}>
						核对状态
					</Button>
				)}
				{(item.state === "failed" || uncertain) && (
					<Button variant="ghost" isDisabled={busy} onPress={() => void act(() => outbox.retry(item.id))}>
						重试
					</Button>
				)}
				{editable && (
					<Button
						variant="ghost"
						isDisabled={busy}
						onPress={() => window.dispatchEvent(new CustomEvent(EDIT_OUTGOING_EVENT, { detail: item.id }))}
					>
						编辑
					</Button>
				)}
				{(editable || uncertain) && (
					<Button
						variant="ghost"
						isDisabled={busy}
						onPress={() => {
							if (uncertain) {
								setConfirmRemove(true);
								return;
							}
							void act(() => outbox.remove(item.id));
						}}
					>
						移除
					</Button>
				)}
				{item.state === "failed" && /凭据|API.?key|所选模型/i.test(item.error ?? "") && (
					<Link to="/settings">配置模型</Link>
				)}
				{item.fromHome && item.sessionId && <Link to={`/s/${item.sessionId}`}>打开会话</Link>}
			</div>
			{(() => {
				const raw = error || item.error;
				if (!raw) return null;
				const formatted = presentError(raw, { input: true });
				return (
					<p role="alert">
						{formatted.description ? `${formatted.title}：${formatted.description}` : formatted.title}
					</p>
				);
			})()}
			{uncertain && <p>核对完成前请原样重试，避免重复发送。</p>}
			{confirmRemove && (
				<ConfirmDialog
					title="移除待确认消息？"
					description="发送结果尚未确认。移除本地记录无法撤回已到达后端的消息，后续可能仍出现回复。"
					confirmLabel="移除"
					danger
					busy={busy}
					onCancel={() => setConfirmRemove(false)}
					onConfirm={() => {
						setConfirmRemove(false);
						void act(() => outbox.remove(item.id));
					}}
				/>
			)}
		</div>
	);
}
