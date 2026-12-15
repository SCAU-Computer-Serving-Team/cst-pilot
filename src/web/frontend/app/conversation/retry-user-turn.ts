import {
	addImage,
	type DraftImage,
	deleteOutboxImageMeta,
	releaseImageHolds,
	releaseOutboxImagePreviews,
	setOutboxImageMeta,
	setOutboxImagePreviews,
} from "../composer/draft-images.ts";
import { apiJson, sessionPath } from "../data/api.ts";
import type { MessageOutbox } from "../data/message-outbox.ts";
import { validateMessageLength } from "../data/message-text.ts";
import type { NavigateResult } from "../tree/branch-summary.ts";
import type { UserImagePart } from "./user-message.tsx";

function imagePartToFile(part: UserImagePart, index: number): File {
	try {
		const raw = atob(part.data.trim());
		const bytes = new Uint8Array(raw.length);
		for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
		const ext = part.mimeType.split("/")[1] || "png";
		return new File([bytes], `turn-image-${index}.${ext}`, { type: part.mimeType });
	} catch {
		throw new Error("无法读取历史消息的附图。");
	}
}

export async function rewindAndResendUserTurn(
	sessionId: string,
	entryId: string,
	text: string,
	userImages: readonly UserImagePart[],
	outbox: Pick<MessageOutbox, "verifyWritable" | "enqueue">,
): Promise<boolean> {
	validateMessageLength(text);
	const held: DraftImage[] = [];
	try {
		let totalBytes = 0;
		for (const part of userImages) {
			const file = imagePartToFile(part, held.length);
			held.push(await addImage(file, totalBytes, part.envContext));
			totalBytes += file.size;
		}
		const record = {
			id: crypto.randomUUID(),
			sessionId,
			text,
			serialized: text,
			images: held.map((image) => image.hash),
		};
		// 先确认本地发件箱可写，再回退会话叶节点。
		outbox.verifyWritable(record);
		const nav = await apiJson<NavigateResult>(sessionPath(sessionId, "/tree/navigate"), {
			method: "POST",
			idempotencyKey: crypto.randomUUID(),
			body: { entryId, summarize: false },
		});
		if (nav?.cancelled) return false;
		// 服务端已回退；即使当前页已卸载，也要把新消息交给全局发件箱。
		setOutboxImageMeta(
			record.id,
			held.map((image) => (image.envContext ? { envContext: image.envContext } : undefined)),
		);
		if (held.length) setOutboxImagePreviews(record.id, held);
		try {
			outbox.enqueue(record);
		} catch (error) {
			deleteOutboxImageMeta(record.id);
			releaseOutboxImagePreviews(record.id);
			throw error;
		}
		return true;
	} finally {
		for (const image of held) URL.revokeObjectURL(image.url);
		if (held.length) void releaseImageHolds(held).catch(() => {});
	}
}
