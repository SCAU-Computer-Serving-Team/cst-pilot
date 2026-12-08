import { playableText } from "./stream-player.ts";
import type { Message, SessionDetail } from "./web-state";

/** message_end 按角色和时间承接完整消息，避免等待 HTTP 快照期间清空或错配轮次。 */
export function commitMessage(state: SessionDetail, message: Message): SessionDetail {
	const same = (candidate: Message) =>
		candidate.role === message.role &&
		candidate.timestamp === message.timestamp &&
		candidate.toolCallId === message.toolCallId;
	const messages = state.messages.some(same)
		? state.messages.map((item) => (same(item) ? message : item))
		: [...state.messages, message];
	const entries = state.entries.some((item) => same(item.message))
		? state.entries.map((item) => (same(item.message) ? { ...item, message } : item))
		: [...state.entries, { id: `stream-${message.role}-${message.timestamp}-${message.toolCallId ?? ""}`, message }];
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
