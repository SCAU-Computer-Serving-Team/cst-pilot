import { encodeImages, getOutboxImageMeta, loadImages } from "../composer/draft-images.ts";
import { apiJson, sessionPath } from "./api.ts";
import { type OutgoingMessage, parseMessageReceipt } from "./message-outbox.ts";

export class SendPreparationError extends Error {}

export async function sendOutboxMessage(item: OutgoingMessage) {
	if (!item.sessionId) throw new Error("会话尚未确认");
	const metas = getOutboxImageMeta(item.id);
	const images = await loadImages(item.images, metas);
	try {
		if (images.length !== item.images.length)
			throw new SendPreparationError("待发送图片不完整，请恢复图片后重新提交。");
		const result = await apiJson<{ item: unknown }>(sessionPath(item.sessionId, "/messages"), {
			method: "POST",
			signal: AbortSignal.timeout(15_000),
			idempotencyKey: item.id,
			body: {
				id: item.id,
				text: item.text,
				delivery: "queue",
				images: await encodeImages(images),
				...(item.skill ? { skill: item.skill } : {}),
			},
		});
		const accepted = parseMessageReceipt(result?.item);
		if (accepted.id !== item.id) throw new Error("发送回执无效，请核对发送结果。");
		return accepted;
	} finally {
		for (const image of images) URL.revokeObjectURL(image.url);
	}
}
