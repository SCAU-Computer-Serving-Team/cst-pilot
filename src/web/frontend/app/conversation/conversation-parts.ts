import { specialToolKind } from "../cards/tool-kind.ts";
import type { OutgoingMessage } from "../data/message-outbox.ts";
import type { ContentPart, Message, QueueItem } from "../data/web-state";

type Thinking = Extract<ContentPart, { type: "thinking" }>;
type Call = Extract<ContentPart, { type: "toolCall" }>;

/** 将展开后的 `<skill name="...">...</skill>` 用户消息还原为简洁的 `/skill:<name>` 展示形态。 */
export function formatSkillUserText(raw: string): string {
	const trimmed = raw.trimStart();
	if (!trimmed.startsWith("<skill")) return raw;
	const openEnd = trimmed.indexOf(">");
	if (openEnd < 0) return raw;
	const closeIdx = trimmed.indexOf("</skill>", openEnd + 1);
	if (closeIdx < 0) return raw;
	const header = trimmed.slice(0, openEnd);
	const nameMatch = /\bname="([^"]+)"/.exec(header);
	const skillName = nameMatch?.[1]?.trim();
	const tail = trimmed.slice(closeIdx + "</skill>".length).trim();
	if (skillName) return tail ? `/skill:${skillName} ${tail}` : `/skill:${skillName}`;
	return tail || raw;
}

/** 消息的纯文本：字符串原样，数组取全部文本段拼接。 */
export const textOf = (message: Message) =>
	typeof message.content === "string"
		? message.content
		: message.content
				.filter((part): part is Extract<ContentPart, { type: "text" }> => part.type === "text")
				.map((part) => part.text)
				.join("\n");
export type ConversationPart =
	| { kind: "thinking"; part: Thinking }
	| { kind: "text"; text: string }
	| { kind: "tools"; calls: Call[] }
	| { kind: "special"; call: Call }
	| { kind: "image"; part: Extract<ContentPart, { type: "image" }> };

/** The model can put prose before and after a tool call in the same assistant message. */
export function orderedParts(content: ContentPart[]): ConversationPart[] {
	const parts: ConversationPart[] = [];
	for (const part of content) {
		const last = parts.at(-1);
		if (part.type === "image") parts.push({ kind: "image", part });
		else if (part.type === "thinking") parts.push({ kind: "thinking", part });
		else if (part.type === "toolCall") {
			if (specialToolKind(part)) parts.push({ kind: "special", call: part });
			else if (last?.kind === "tools") last.calls.push(part);
			else parts.push({ kind: "tools", calls: [part] });
		} else if (part.type === "text") {
			if (last?.kind === "text") last.text += `\n${part.text}`;
			else parts.push({ kind: "text", text: part.text });
		}
	}
	return parts;
}

/** Returns true when a queue entry is an active steering interrupt waiting to cut in. */
export function isSteeringQueueItem(item: Pick<QueueItem, "status" | "delivery">): boolean {
	return item.delivery === "steer" && (item.status === "delivering" || item.status === "pending");
}

/** Show active steering items (pinned first), pending queue items, and recoverable failures. */
export function visibleQueueItems(items: readonly QueueItem[]): QueueItem[] {
	const visible = items.filter(
		(item) =>
			item.status === "failed" ||
			isSteeringQueueItem(item) ||
			(item.status === "pending" && item.delivery !== "direct"),
	);
	const steering = visible.filter(isSteeringQueueItem);
	if (!steering.length) return visible;
	return [...steering, ...visible.filter((item) => !isSteeringQueueItem(item))];
}

/** 投递期间，气泡与队列只展示一处。 */
export function conversationDelivery(
	outgoing: readonly OutgoingMessage[],
	items: readonly QueueItem[],
	running: boolean,
	paused: boolean,
	committedIds: ReadonlySet<string>,
) {
	const outgoingIds = new Set(outgoing.map((item) => item.id));
	const firstPending = !running && !paused ? items.find((item) => item.status === "pending") : undefined;
	const immediateId = firstPending && outgoingIds.has(firstPending.id) ? firstPending.id : undefined;
	const suppressedIds = new Set(committedIds);
	if (immediateId) suppressedIds.add(immediateId);
	const queueItems = visibleQueueItems(items).filter((item) => !suppressedIds.has(item.id));
	const queueVisibleIds = new Set(queueItems.map((item) => item.id));
	return {
		queueItems,
		suppressedIds,
		outgoing: outgoing.filter((item) => !queueVisibleIds.has(item.id)),
	};
}

export type TurnEntry = { id?: string; message: Message };
/** 一轮回答：一条用户消息加上其后全部助手消息（agent 循环里一轮可含多条助手消息）。分支总结自成一块。 */
export type Turn = { user?: TurnEntry; assistants: TurnEntry[]; summary?: TurnEntry };

/** 允许进入对话流与滑窗计数的消息角色白名单；排除 toolResult 与内部元数据角色（如 system）。 */
export function isConversationMessage(message: { role?: unknown }): boolean {
	return (
		message.role === "user" ||
		message.role === "assistant" ||
		message.role === "branchSummary" ||
		message.role === "compactionSummary"
	);
}

/** 按用户消息切分轮次；开头的孤立助手消息（例如被截断的历史）自成一轮，分支总结与上下文压缩独占一块。 */
export function groupTurns(entries: TurnEntry[]): Turn[] {
	const turns: Turn[] = [];
	for (const entry of entries) {
		if (entry.message.role === "user") turns.push({ user: entry, assistants: [] });
		else if (entry.message.role === "branchSummary" || entry.message.role === "compactionSummary")
			turns.push({ summary: entry, assistants: [] });
		else if (entry.message.role === "assistant") {
			const last = turns.at(-1);
			if (last && !last.summary) last.assistants.push(entry);
			else turns.push({ assistants: [entry] });
		}
	}
	return turns;
}

/**
 * 运行中正在推进的一轮：始终是最新一轮，分支总结块不参与判定。
 * 插话落盘后，运行中的就是这条新轮次；以 toolUse 收尾的旧轮次可能是 /tree 回退或中止留下的尾巴，不算运行中。
 */
export function activeTurnIndex(turns: Turn[], running: boolean): number {
	if (!running) return -1;
	let last = turns.length - 1;
	while (last >= 0 && turns[last]!.summary) last -= 1; // 分支总结块不参与活动轮次判定
	return last;
}

function isSettledTurn(turn: Turn): boolean {
	if (turn.summary) return true;
	const last = turn.assistants.at(-1);
	if (!last) return false;
	return last.message.stopReason != null && last.message.stopReason !== "toolUse";
}

/**
 * 计算合并乐观发件箱后的实时工作轮次索引：
 * - 服务端正在执行旧的未完成轮次时，排队中的乐观消息不会抢占当前工作轮次；
 * - 尚未收到 `agent_start`，或已收到 `agent_start` 但新用户消息尚未进入 `entries`（旧轮次已完成或为空）时，
 *   持续保持末尾发送中/待同步的乐观轮次为活动轮次，避免 `<AssistantTurn>` 卸载重挂与误标旧轮次。
 */
export function activeShownTurnIndex(
	turns: Turn[],
	pendingStates: readonly ("waiting" | "sending" | "unknown" | "failed" | "accepted")[],
	running: boolean,
): number {
	let latestPending = -1;
	for (let i = pendingStates.length - 1; i >= 0; i -= 1) {
		const state = pendingStates[i];
		if (state === "waiting" || state === "sending" || state === "accepted") {
			latestPending = turns.length + i;
			break;
		}
	}
	if (!running) return latestPending;
	const formalActive = activeTurnIndex(turns, true);
	if (latestPending >= 0 && (formalActive < 0 || isSettledTurn(turns[formalActive]!))) {
		return latestPending;
	}
	return formalActive;
}

/** 运行中耗时按整秒递增（0..999ms 为 1 秒，1000..1999ms 为 2 秒），与桌面端一致，避免在 1 秒停滞两拍。 */
export function liveElapsedDurationMs(elapsedMs: number): number {
	return (Math.floor(Math.max(0, elapsedMs) / 1000) + 1) * 1000;
}

/** Live chat shows the final state of a turn; exports retain errors from earlier attempts. */
export function assistantErrors(turn: Turn, exportTranscript: boolean): TurnEntry[] {
	const candidates = exportTranscript ? turn.assistants : turn.assistants.slice(-1);
	return candidates.filter(
		({ message }) =>
			message.stopReason !== "aborted" && (message.stopReason === "error" || Boolean(message.errorMessage)),
	);
}

export type TurnPart = { entry: TurnEntry; final: boolean; part: ConversationPart };

/** 最后一条助手消息的末尾非空文本放在过程外；末尾思考不遮住正文，工具调用仍划分过程边界。 */
export function splitTurn(assistants: TurnEntry[]): { process: TurnPart[]; finalText: string } {
	const process: TurnPart[] = [];
	let finalText = "";
	assistants.forEach((entry, index) => {
		const final = index === assistants.length - 1;
		const content: ContentPart[] =
			typeof entry.message.content === "string"
				? [{ type: "text", text: entry.message.content }]
				: entry.message.content;
		const parts = orderedParts(content);
		let finalIndex = parts.length - 1;
		while (finalIndex >= 0) {
			const part = parts[finalIndex];
			if (part.kind !== "thinking" && (part.kind !== "text" || part.text.trim())) break;
			finalIndex -= 1;
		}
		parts.forEach((part, partIndex) => {
			if (final && partIndex === finalIndex && part.kind === "text") {
				finalText = part.text;
				return;
			}
			if (part.kind === "text" && !part.text.trim()) return;
			process.push({ entry, final, part });
		});
	});
	return { process, finalText };
}

/** 轮次耗时：不足 1 秒写「不足 1 秒」，超过 1 分钟写「N 分 M 秒」。 */
export function formatDuration(ms: number): string {
	const seconds = Math.round(Math.max(0, ms) / 1000);
	if (seconds < 1) return "不足 1 秒";
	if (seconds < 60) return `${seconds} 秒`;
	const minutes = Math.floor(seconds / 60);
	const rest = seconds % 60;
	return rest ? `${minutes} 分 ${rest} 秒` : `${minutes} 分钟`;
}

/** 完成后耗时：保留 1 位小数秒（如 `3.4s`、`0.0s`），对齐桌面端 `format_duration_zh`。 */
export function formatDurationDecimal(ms: number): string {
	const safe = Math.max(0, ms);
	const tenths = Math.floor(safe / 100) + (safe % 100 >= 50 ? 1 : 0);
	return `${Math.floor(tenths / 10)}.${tenths % 10}s`;
}

/** 运行中耗时：按整秒递增（`1s`、`2s`），对齐桌面端 `format_live_duration_zh`。 */
export function formatLiveSeconds(ms: number): string {
	const secs = Math.floor(Math.max(0, ms) / 1000) + 1;
	return `${secs}s`;
}
