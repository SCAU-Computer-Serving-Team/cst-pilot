import type { RefObject } from "react";
import { type ClipboardEvent, type DragEvent, useEffect, useRef, useState } from "react";
import { EDIT_OUTGOING_EVENT } from "../conversation/outgoing-message";
import { EDIT_QUEUE_ITEM_EVENT, type EditQueueItemDetail } from "../conversation/queue-panel";
import { apiJson, sessionPath } from "../data/api";
import type { CapturedEnvContext } from "../data/types";
import { messageOutbox } from "../data/use-message-outbox";
import { useFlipList } from "../shell/use-flip-list";
import { formatStagedImageRef, parseImageHashes } from "./draft-image-references";
import {
	addImage,
	collectDraftImages,
	type DraftImage,
	type DraftImageMeta,
	deleteStagedCaptureIfUnreferenced,
	getOutboxImageMeta,
	loadImages,
	readDraftKeyImageMeta,
	releaseImageHolds,
	setDraftKeyImageMeta,
} from "./draft-images";
import { readSavedDrafts, type SavedDraft } from "./drafts";
export function useComposerDraftImages({
	draftKey,
	sending,
	submitLock,
	editorRevision,
	restoring,
	setMessageId,
	setError,
}: {
	draftKey: string;
	sending: boolean;
	submitLock: RefObject<boolean>;
	editorRevision: RefObject<number>;
	restoring: RefObject<boolean>;
	setMessageId: (id: string) => void;
	setError: (error: string) => void;
}) {
	const [images, setImages] = useState<DraftImage[]>([]);
	const draftImageFlip = useFlipList(images.map((image) => image.url).join("|"));
	const [imagesLoading, setImagesLoading] = useState(true);
	const [attaching, setAttaching] = useState(false);
	const [dragging, setDragging] = useState(false);
	const dragDepth = useRef(0);
	const attachmentBusy = useRef(false);
	const imageGeneration = useRef(0);
	const imagesRef = useRef(images);
	imagesRef.current = images;
	useEffect(() => {
		let active = true;
		imageGeneration.current++;
		imagesRef.current = [];
		setImages([]);
		setImagesLoading(true);
		void Promise.resolve()
			.then(() => parseImageHashes(sessionStorage.getItem(`${draftKey}:images`)))
			.then(async (hashes) => {
				const loaded = await loadImages(hashes, readDraftKeyImageMeta(draftKey, hashes));
				return { hashes, loaded };
			})
			.then(({ hashes, loaded }) => {
				if (active) {
					imagesRef.current = loaded;
					setImages(loaded);
					if (loaded.length < hashes.length) {
						setDraftKeyImageMeta(draftKey, loaded);
						if (loaded.length > 0) {
							sessionStorage.setItem(`${draftKey}:images`, JSON.stringify(loaded.map((image) => image.hash)));
						} else {
							sessionStorage.removeItem(`${draftKey}:images`);
						}
						setError("部分暂存截图已失效或被清理，请重新截图");
					}
				} else
					loaded.forEach((image) => {
						URL.revokeObjectURL(image.url);
					});
			})
			.catch(() => {
				if (active) setError("无法恢复未发送的图片");
			})
			.finally(() => {
				if (active) setImagesLoading(false);
			});
		return () => {
			active = false;
			imageGeneration.current++;
			imagesRef.current.forEach((image) => {
				URL.revokeObjectURL(image.url);
			});
		};
	}, [draftKey, setError]);
	async function attach(
		files: File[],
		envContexts?: readonly (CapturedEnvContext | undefined)[],
		captureIds?: readonly (string | undefined)[],
	): Promise<boolean> {
		if (attachmentBusy.current || imagesLoading || sending || submitLock.current || restoring.current) return false;
		attachmentBusy.current = true;
		setAttaching(true);
		const generation = imageGeneration.current;
		const added: DraftImage[] = [];
		try {
			let total = imagesRef.current.reduce((sum, image) => sum + image.blob.size, 0);
			for (let idx = 0; idx < files.length; idx++) {
				const file = files[idx]!;
				const image = await addImage(file, total, envContexts?.[idx], captureIds?.[idx]);
				total += file.size;
				added.push(image);
			}
			if (generation !== imageGeneration.current) {
				added.forEach((image) => {
					URL.revokeObjectURL(image.url);
				});
				return false;
			}
			const next = [...imagesRef.current, ...added];
			editorRevision.current++;
			setDraftKeyImageMeta(draftKey, next);
			sessionStorage.setItem(`${draftKey}:images`, JSON.stringify(next.map((image) => image.hash)));
			draftImageFlip.capture();
			imagesRef.current = next;
			setImages(next);
			setMessageId(crypto.randomUUID());
			setError("");
			return true;
		} catch (cause) {
			added.forEach((image) => {
				URL.revokeObjectURL(image.url);
			});
			if (generation === imageGeneration.current) setError(cause instanceof Error ? cause.message : "无法添加图片");
			return false;
		} finally {
			await releaseImageHolds(added).catch(() => {});
			attachmentBusy.current = false;
			setAttaching(false);
		}
	}
	function removeImage(index: number): boolean {
		if (sending || submitLock.current || attaching || restoring.current) return false;
		const removed = imagesRef.current[index];
		if (!removed) return false;
		URL.revokeObjectURL(removed.url);
		const next = imagesRef.current.filter((_, at) => at !== index);
		editorRevision.current++;
		setDraftKeyImageMeta(draftKey, next);
		sessionStorage.setItem(`${draftKey}:images`, JSON.stringify(next.map((image) => image.hash)));
		deleteStagedCaptureIfUnreferenced(removed.captureId);
		draftImageFlip.capture();
		imagesRef.current = next;
		setImages(next);
		void collectDraftImages().catch(() => {});
		setMessageId(crypto.randomUUID());
		return true;
	}
	function hasDraggedFiles(event: DragEvent<HTMLElement>): boolean {
		return (
			Array.from(event.dataTransfer?.types ?? []).includes("Files") || (event.dataTransfer?.files?.length ?? 0) > 0
		);
	}
	function dragEnter(event: DragEvent<HTMLElement>) {
		if (!hasDraggedFiles(event)) return;
		event.preventDefault();
		dragDepth.current++;
		setDragging(true);
	}
	function dragOver(event: DragEvent<HTMLElement>) {
		if (!hasDraggedFiles(event)) return;
		event.preventDefault();
		event.dataTransfer.dropEffect = "copy";
		if (!dragging) setDragging(true);
	}
	function dragLeave(event: DragEvent<HTMLElement>) {
		if (!hasDraggedFiles(event) && !dragging) return;
		dragDepth.current = Math.max(0, dragDepth.current - 1);
		if (dragDepth.current === 0) setDragging(false);
	}
	function dropFiles(event: DragEvent<HTMLElement>) {
		dragDepth.current = 0;
		setDragging(false);
		const files = [...(event.dataTransfer?.files ?? [])];
		if (!files.length) return;
		event.preventDefault();
		event.stopPropagation();
		void attach(files);
	}
	function paste(event: ClipboardEvent<HTMLDivElement>) {
		const files = [...event.clipboardData.items]
			.filter((item) => item.kind === "file")
			.map((item) => item.getAsFile())
			.filter((file): file is File => !!file);
		if (files.length) {
			event.preventDefault();
			void attach(files);
			return;
		}
		const plain = event.clipboardData.getData("text/plain");
		if (plain) {
			event.preventDefault();
			document.execCommand("insertText", false, plain);
		}
	}

	function stripImageEnv(index: number): boolean {
		if (sending || submitLock.current || attaching || restoring.current) return false;
		const target = imagesRef.current[index];
		if (!target?.envContext) return false;
		const next = imagesRef.current.map((img, idx) =>
			idx === index
				? {
						...img,
						hash: img.captureId ? formatStagedImageRef(img.captureId, true) : img.hash,
						envContext: undefined,
					}
				: img,
		);
		editorRevision.current++;
		setDraftKeyImageMeta(draftKey, next);
		sessionStorage.setItem(`${draftKey}:images`, JSON.stringify(next.map((image) => image.hash)));
		imagesRef.current = next;
		setImages(next);
		setMessageId(crypto.randomUUID());
		return true;
	}

	return {
		images,
		draftImageFlip,
		imagesLoading,
		attaching,
		dragging,
		attachmentBusy,
		imageGeneration,
		imagesRef,
		setImages,
		attach,
		removeImage,
		stripImageEnv,
		dragEnter,
		dragOver,
		dragLeave,
		dropFiles,
		paste,
	};
}

export function useComposerDraftEditing({
	draftKey,
	sessionId,
	imagesLoading,
	attaching,
	attachmentBusy,
	imageGeneration,
	imagesRef,
	setImages,
	restoring,
	submitLock,
	editorRevision,
	readEditor,
	renderEditor,
	setSavedCount,
	setError,
}: {
	draftKey: string;
	sessionId?: string;
	imagesLoading: boolean;
	attaching: boolean;
	attachmentBusy: RefObject<boolean>;
	imageGeneration: RefObject<number>;
	imagesRef: RefObject<DraftImage[]>;
	setImages: (images: DraftImage[]) => void;
	restoring: RefObject<boolean>;
	submitLock: RefObject<boolean>;
	editorRevision: RefObject<number>;
	readEditor: (withChips: boolean) => string;
	renderEditor: (serialized: string) => void;
	setSavedCount: (count: number) => void;
	setError: (error: string) => void;
}) {
	const [pendingEditId, setPendingEditId] = useState<string | null>(null);
	const [pendingQueueEdit, setPendingQueueEdit] = useState<EditQueueItemDetail | null>(null);
	const queueEditBusy = useRef(false);
	async function replaceDraft(
		draft: SavedDraft,
		saveCurrent: boolean,
		removeFromQueue?: () => Promise<unknown>,
		imageMetas?: readonly (DraftImageMeta | undefined)[],
	) {
		if (restoring.current || submitLock.current || imagesLoading || attachmentBusy.current)
			throw new Error("请等待当前操作完成");
		restoring.current = true;
		const revision = editorRevision.current;
		const generation = imageGeneration.current;
		let loaded: DraftImage[] = [];
		try {
			loaded = await loadImages(draft.images, imageMetas);
			if (loaded.length !== draft.images.length) throw new Error("图片不完整，请保留发送记录并重新添加图片。");
			if (revision !== editorRevision.current || generation !== imageGeneration.current)
				throw new Error("草稿已更新，请重新点击编辑。");
			if (removeFromQueue) await removeFromQueue();
			const saved = readSavedDrafts(sessionStorage, draftKey);
			if (removeFromQueue && (revision !== editorRevision.current || generation !== imageGeneration.current)) {
				saved.push(draft);
				sessionStorage.setItem(`${draftKey}:saved`, JSON.stringify(saved));
				if (generation === imageGeneration.current) setSavedCount(saved.length);
				return;
			}
			if (!saveCurrent) saved.pop();
			const current = { text: readEditor(true), images: imagesRef.current.map((image) => image.hash) };
			if (current.text || current.images.length) saved.push(current);
			sessionStorage.setItem(`${draftKey}:saved`, JSON.stringify(saved));
			sessionStorage.setItem(draftKey, draft.text);
			sessionStorage.setItem(`${draftKey}:images`, JSON.stringify(draft.images));
			setDraftKeyImageMeta(draftKey, loaded);
			for (const image of imagesRef.current) URL.revokeObjectURL(image.url);
			imagesRef.current = loaded;
			setImages(loaded);
			loaded = [];
			renderEditor(draft.text);
			setSavedCount(saved.length);
			setError("");
			void collectDraftImages().catch(() => {});
		} finally {
			restoring.current = false;
			for (const image of loaded) URL.revokeObjectURL(image.url);
		}
	}
	function performOutgoingEdit(targetId: string) {
		const outbox = messageOutbox();
		const item = outbox.getSnapshot().find((entry) => entry.id === targetId);
		if (!item || (sessionId ? item.sessionId !== sessionId : !item.fromHome)) return;
		if (item.state !== "failed" && !(item.state === "waiting" && !item.attempted)) return;
		try {
			outbox.beginEdit(item.id);
		} catch (cause) {
			setError(cause instanceof Error ? cause.message : "消息状态已变化");
			return;
		}
		void replaceDraft({ text: item.serialized, images: item.images }, true, undefined, getOutboxImageMeta(item.id))
			.then(() => outbox.completeEdit(item.id))
			.catch((cause: unknown) => setError(cause instanceof Error ? cause.message : "无法恢复消息"))
			.finally(() => outbox.endEdit(item.id));
	}
	async function performQueueItemEdit(detail: EditQueueItemDetail) {
		if (!sessionId || detail.sessionId !== sessionId || queueEditBusy.current) return;
		if (restoring.current || submitLock.current || imagesLoading || attachmentBusy.current) {
			setError("请等待当前操作完成");
			return;
		}
		queueEditBusy.current = true;
		const revision = editorRevision.current;
		const generation = imageGeneration.current;
		const held: DraftImage[] = [];
		try {
			let totalBytes = 0;
			for (const image of detail.images) {
				const response = await fetch(sessionPath(sessionId, `/attachments/${encodeURIComponent(image.id)}`));
				if (!response.ok) throw new Error("无法读取排队消息的附图");
				const file = new File([await response.blob()], image.id, { type: image.mimeType });
				held.push(await addImage(file, totalBytes, image.envContext));
				totalBytes += file.size;
			}
			if (revision !== editorRevision.current || generation !== imageGeneration.current) {
				throw new Error("草稿已更新，请重新点击编辑。");
			}
			const serialized = detail.skill ? `/skill:${detail.skill} ${detail.text}` : detail.text;
			const metas: (DraftImageMeta | undefined)[] = held.map((img) =>
				img.envContext ? { envContext: img.envContext } : undefined,
			);
			await replaceDraft(
				{ text: serialized, images: held.map((image) => image.hash) },
				true,
				() =>
					apiJson(sessionPath(detail.sessionId, `/queue/${encodeURIComponent(detail.itemId)}`), {
						method: "DELETE",
						body: { version: detail.version },
					}),
				metas,
			);
		} catch (cause) {
			setError(cause instanceof Error ? cause.message : "无法编辑排队消息");
		} finally {
			queueEditBusy.current = false;
			for (const image of held) URL.revokeObjectURL(image.url);
			if (held.length) void releaseImageHolds(held).catch(() => {});
			void detail.refresh().catch(() => {});
		}
	}
	// biome-ignore lint/correctness/useExhaustiveDependencies: 事件读写当前会话 DOM 和 refs，不随输入内容重新订阅。
	useEffect(() => {
		const edit = (event: Event) => {
			if (!(event instanceof CustomEvent) || typeof event.detail !== "string") return;
			const outbox = messageOutbox();
			const item = outbox.getSnapshot().find((entry) => entry.id === event.detail);
			if (!item || (sessionId ? item.sessionId !== sessionId : !item.fromHome)) return;
			if (item.state !== "failed" && !(item.state === "waiting" && !item.attempted)) return;
			if (readEditor(true) || imagesRef.current.length) {
				setPendingEditId(item.id);
				return;
			}
			performOutgoingEdit(item.id);
		};
		const editQueue = (event: Event) => {
			if (!(event instanceof CustomEvent) || !event.detail || typeof event.detail !== "object") return;
			const detail = event.detail as EditQueueItemDetail;
			if (!sessionId || detail.sessionId !== sessionId) return;
			if (readEditor(true) || imagesRef.current.length) {
				setPendingQueueEdit(detail);
				return;
			}
			void performQueueItemEdit(detail);
		};
		window.addEventListener(EDIT_OUTGOING_EVENT, edit);
		window.addEventListener(EDIT_QUEUE_ITEM_EVENT, editQueue);
		return () => {
			window.removeEventListener(EDIT_OUTGOING_EVENT, edit);
			window.removeEventListener(EDIT_QUEUE_ITEM_EVENT, editQueue);
		};
	}, [draftKey, sessionId, imagesLoading, attaching]);

	return {
		pendingEditId,
		setPendingEditId,
		pendingQueueEdit,
		setPendingQueueEdit,
		replaceDraft,
		performOutgoingEdit,
		performQueueItemEdit,
	};
}
