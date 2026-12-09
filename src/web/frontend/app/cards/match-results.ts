import type { Message } from "../data/web-state";

type Entry = { id?: string; message: Message };

/** Tool-call IDs identify a call within a turn; they can be reused in later turns. */
export function matchToolResults(entries: Entry[]): Map<string, Map<string, Message>> {
	const groups = new Map<string, Map<string, Message>>();
	const pending = new Map<string, string>();
	let key: string | undefined;
	for (const { id, message } of entries) {
		if (message.role === "assistant" || message.role === "user") {
			key = undefined;
			pending.clear();
		}
		if (message.role === "assistant" && Array.isArray(message.content)) {
			key = id ?? `stamp:${message.timestamp}`;
			for (const call of message.content) {
				if (call.type !== "toolCall") continue;
				if (!groups.has(key)) groups.set(key, new Map());
				if (call.execution?.result) groups.get(key)?.set(call.id, call.execution.result);
				pending.set(call.id, call.name);
			}
		} else if (key && message.role === "toolResult" && message.toolCallId) {
			const name = pending.get(message.toolCallId);
			if (!name || (message.toolName && name !== message.toolName)) continue;
			pending.delete(message.toolCallId);
			groups.get(key)?.set(message.toolCallId, message);
		}
	}
	return groups;
}
