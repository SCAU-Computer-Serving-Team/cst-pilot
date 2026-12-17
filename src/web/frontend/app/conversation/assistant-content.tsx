import type { ReactNode } from "react";
import { CodemodeGroupCard } from "../cards/codemode-card";
import { SpecialTool } from "../cards/special-tool";
import type { PendingBitLocker } from "../data/bitlocker-state";
import type { AutoRetryState, Message, RunbookExecution } from "../data/web-state";
import type { PreviewQueueItem } from "../images/image-preview";
import { ErrorNotice } from "../shell/error-notice";
import { assistantErrors, splitTurn, type Turn } from "./conversation-parts";
import { Markdown } from "./markdown";
import { MessageImage, SUPPORTED_MESSAGE_IMAGE_MIME } from "./message-image";
import { ProcessSegment } from "./process-segment";
import type { TranscriptFormat } from "./transcript-disclosure";
import { groupVisibleParts, processSegmentLabel, turnSegments } from "./turn-segments";

/** 聊天和导出共用整轮结构，间距、过程层级和引导线始终由同一组组件负责。 */
export function AssistantContent({
	id,
	turn,
	live = false,
	resultsByTurn,
	requests,
	runbookExecutions,
	deprecatedRunbooks,
	onRunbookExecution,
	firstProcessLabel = "已完成",
	autoRetry = null,
	nowMs,
	format,
	locateEntryId,
	locateToolCallId,
	children,
}: {
	id?: string;
	turn: Turn;
	live?: boolean;
	resultsByTurn: Map<string, Map<string, Message>>;
	requests: PendingBitLocker[];
	runbookExecutions?: RunbookExecution[];
	deprecatedRunbooks?: Record<string, string | undefined>;
	onRunbookExecution?: (execution: RunbookExecution) => void;
	firstProcessLabel?: string;
	autoRetry?: AutoRetryState | null;
	nowMs?: number;
	format?: TranscriptFormat;
	locateEntryId?: string;
	locateToolCallId?: string;
	children?: ReactNode;
}) {
	const { process, finalText } = splitTurn(turn.assistants);
	const last = turn.assistants.at(-1);
	const errors = assistantErrors(turn, Boolean(format));
	const activeRetry = live && !format && !finalText.trim() ? autoRetry : null;
	return (
		<article className="assistant-block assistant-turn" data-live={live || undefined}>
			{turnSegments(process).map((segment, index) => {
				if (segment.kind === "visible") {
					const groupedVisible = groupVisibleParts(segment.parts);
					const segmentImages: PreviewQueueItem[] = [];
					const imageQueueIndexByPart = new Map<string, number>();
					for (const visible of groupedVisible) {
						if (visible.kind === "codemode-group") continue;
						const { entry, part } = visible.item;
						if (part.kind === "image" && SUPPORTED_MESSAGE_IMAGE_MIME.has(part.part.mimeType)) {
							const key = `${entry.id ?? entry.message.timestamp}-${visible.partIndex}`;
							imageQueueIndexByPart.set(key, segmentImages.length);
							segmentImages.push({
								id: key,
								src: `data:${part.part.mimeType};base64,${part.part.data}`,
								alt: `附图 ${segmentImages.length + 1}`,
								envContext: part.part.envContext,
							});
						}
					}
					return (
						<div className="turn-visible" key={segment.key}>
							{groupedVisible.map((visible) => {
								if (visible.kind === "codemode-group") {
									return (
										<CodemodeGroupCard
											key={visible.key}
											items={visible.items.map(({ entry, final, part }) => ({
												call: part.call,
												result: resultsByTurn
													.get(entry.id ?? `stamp:${entry.message.timestamp}`)
													?.get(part.call.id),
												live: live && final,
											}))}
											format={format}
										/>
									);
								}
								const { entry, final, part } = visible.item;
								const partIndex = visible.partIndex;
								const imageKey = `${entry.id ?? entry.message.timestamp}-${partIndex}`;
								const qIdx = imageQueueIndexByPart.get(imageKey) ?? 0;
								return part.kind === "special" ? (
									<SpecialTool
										key={`${entry.message.timestamp}-${part.call.id}`}
										call={part.call}
										sessionId={id}
										entryId={entry.id}
										requests={requests}
										runbookExecutions={runbookExecutions}
										deprecatedRunbooks={deprecatedRunbooks}
										onRunbookExecution={onRunbookExecution}
										result={resultsByTurn
											.get(entry.id ?? `stamp:${entry.message.timestamp}`)
											?.get(part.call.id)}
										live={live && final}
										format={format}
									/>
								) : part.kind === "image" ? (
									<MessageImage
										key={`${entry.message.timestamp}-image-${partIndex}`}
										part={part.part}
										index={qIdx}
										format={format}
										queue={segmentImages}
										queueIndex={qIdx}
									/>
								) : part.kind === "text" && part.text.trim() ? (
									<Markdown
										key={`${entry.message.timestamp}-text-${partIndex}`}
										text={part.text}
										live={live && final}
									/>
								) : null;
							})}
						</div>
					);
				}
				const label = index === 0 ? firstProcessLabel : processSegmentLabel(segment.parts, resultsByTurn, live);
				const segmentHasLocate = Boolean(
					(locateToolCallId &&
						segment.parts.some(
							({ part }) => part.kind === "tools" && part.calls.some((call) => call.id === locateToolCallId),
						)) ||
						(locateEntryId &&
							segment.parts.some(({ entry, part }) => part.kind === "text" && entry.id === locateEntryId)),
				);
				return label ? (
					<ProcessSegment
						key={segment.key}
						parts={segment.parts}
						live={live}
						label={label}
						waiting={live && !process.length && !finalText}
						results={resultsByTurn}
						format={format}
						forceOpen={segmentHasLocate}
						locateToolCallId={locateToolCallId}
					/>
				) : null;
			})}
			{finalText && <Markdown text={finalText} live={live} />}
			{errors.length > 0
				? errors.map(({ id: entryId, message }, idx) => (
						<ErrorNotice
							key={entryId ?? message.timestamp}
							model
							autoRetry={idx + 1 === errors.length ? activeRetry : null}
							nowMs={nowMs}
							format={format}
							message={message.errorMessage || "模型调用失败，请检查登录状态和模型设置。"}
						/>
					))
				: activeRetry && (
						<ErrorNotice
							key={`auto-retry-${activeRetry.attempt}`}
							model
							autoRetry={activeRetry}
							nowMs={nowMs}
							message={activeRetry.errorMessage || "模型调用失败，正在自动重试。"}
						/>
					)}
			{last?.message.stopReason === "aborted" && <p className="message-warning">已停止生成</p>}
			{last?.message.steered && last?.message.stopReason !== "aborted" && (
				<p className="message-steered">已转向新指令</p>
			)}
			{children}
		</article>
	);
}
