import { playableText } from "./stream-player.ts";
import type { Message, SessionDetail } from "./web-state";

export type RetryLifecycleEvent = {
	type: string;
	attempt?: unknown;
	maxAttempts?: unknown;
	delayMs?: unknown;
	errorMessage?: unknown;
	provider?: unknown;
	scheduledAt?: unknown;
	willRetry?: unknown;
};

export function isRetryLifecycleEvent({ type }: RetryLifecycleEvent): boolean {
	return ["agent_start", "agent_end", "agent_settled", "auto_retry_start", "auto_retry_end"].includes(type);
}

export function applyRetryLifecycleEvent(
	state: SessionDetail,
	change: RetryLifecycleEvent,
	nowMs: number,
): SessionDetail {
	switch (change.type) {
		case "agent_start":
			return {
				...state,
				running: true,
				autoRetry: state.autoRetry ? { ...state.autoRetry, inFlight: true } : state.autoRetry,
			};
		case "agent_end":
			if (change.willRetry === true) return { ...state, running: true };
			return { ...state, running: false, autoRetry: null };
		case "agent_settled":
			return { ...state, running: false, autoRetry: null };
		case "auto_retry_end":
			return { ...state, autoRetry: null };
		case "auto_retry_start":
			return {
				...state,
				running: true,
				autoRetry: {
					attempt: typeof change.attempt === "number" ? change.attempt : 1,
					maxAttempts: typeof change.maxAttempts === "number" ? change.maxAttempts : 0,
					delayMs: typeof change.delayMs === "number" ? change.delayMs : 0,
					errorMessage: typeof change.errorMessage === "string" ? change.errorMessage : "",
					provider: typeof change.provider === "string" ? change.provider : null,
					scheduledAt: typeof change.scheduledAt === "number" ? change.scheduledAt : nowMs,
					inFlight: false,
				},
			};
		default:
			return state;
	}
}

/** message_end 按角色和时间承接完整消息，避免等待 HTTP 快照期间清空或错配轮次。 */
export function commitMessage(state: SessionDetail, message: Message): SessionDetail {
	const same = (candidate: Message) => {
		if (candidate.role !== message.role) return false;
		if (candidate.clientMessageId && message.clientMessageId)
			return candidate.clientMessageId === message.clientMessageId;
		return candidate.timestamp === message.timestamp && candidate.toolCallId === message.toolCallId;
	};
	const merge = (previous: Message) => (message.contentPending && !previous.contentPending ? previous : message);
	const messages = state.messages.some(same)
		? state.messages.map((item) => (same(item) ? merge(item) : item))
		: [...state.messages, message];
	const entries = state.entries.some((item) => same(item.message))
		? state.entries.map((item) => (same(item.message) ? { ...item, message: merge(item.message) } : item))
		: [
				...state.entries,
				{
					id: `stream-${message.role}-${message.clientMessageId ?? message.timestamp}-${message.toolCallId ?? ""}`,
					message,
				},
			];
	return { ...state, messages, entries };
}

export function applyCodemodeProgress(
	state: SessionDetail,
	id: string,
	startedAt: number,
	partialDetails: unknown,
): SessionDetail {
	// Tool IDs can repeat in later turns. Patch the latest matching assistant only.
	let index = state.entries.length - 1;
	for (; index >= 0; index--) {
		const { message } = state.entries[index]!;
		if (
			message.role === "assistant" &&
			Array.isArray(message.content) &&
			message.content.some((part) => part.type === "toolCall" && part.id === id && part.name === "codemode")
		)
			break;
	}
	const entry = state.entries[index];
	if (!entry || !Array.isArray(entry.message.content)) return state;
	let changed = false;
	const content = entry.message.content.map((part) => {
		if (
			part.type !== "toolCall" ||
			part.name !== "codemode" ||
			part.id !== id ||
			part.execution?.endedAt !== undefined
		)
			return part;
		changed = true;
		return {
			...part,
			execution: {
				...part.execution,
				startedAt: part.execution?.startedAt ?? startedAt,
				partialDetails: partialDetails ?? part.execution?.partialDetails,
			},
		};
	});
	if (!changed) return state;
	const message = { ...entry.message, content };
	const entries = state.entries.slice();
	entries[index] = { ...entry, message };
	const messages = state.messages.map((old) =>
		old.role === "assistant" && old.timestamp === message.timestamp ? message : old,
	);
	return { ...state, entries, messages };
}

export function containsAssistant(state: SessionDetail, message: Message): boolean {
	return state.entries.some(
		({ message: item }) =>
			item.role === "assistant" &&
			item.timestamp === message.timestamp &&
			playableText(item).startsWith(playableText(message)),
	);
}
