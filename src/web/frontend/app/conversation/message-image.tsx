import type { ContentPart } from "../data/web-state";
import { PreviewableImage, type PreviewQueueItem } from "../images/image-preview";
import type { TranscriptFormat } from "./transcript-disclosure";

export const SUPPORTED_MESSAGE_IMAGE_MIME = new Set(["image/png", "image/jpeg", "image/gif", "image/webp"]);

/** 对话附图共用尺寸与格式校验；导出保留图片并移除放大操作，支持历史多图队列翻页（B13）。 */
export function MessageImage({
	part,
	index = 0,
	format,
	queue,
	queueIndex,
}: {
	part: Extract<ContentPart, { type: "image" }>;
	index?: number;
	format?: TranscriptFormat;
	queue?: readonly PreviewQueueItem[];
	queueIndex?: number;
}) {
	if (!SUPPORTED_MESSAGE_IMAGE_MIME.has(part.mimeType)) return null;
	const src = `data:${part.mimeType};base64,${part.data}`;
	const alt = `附图 ${index + 1}`;
	return format ? (
		<img className="message-image" src={src} alt={alt} />
	) : (
		<PreviewableImage
			className="message-image"
			src={src}
			alt={alt}
			envContext={part.envContext}
			queue={queue}
			queueIndex={queueIndex ?? index}
		/>
	);
}
