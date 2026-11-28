import type { ContentPart, Message } from "../data/web-state";
import type { CardView } from "./map-tool";
import { isStandaloneTool } from "./tool-kind.ts";

export { isStandaloneTool } from "./tool-kind.ts";

type Call = Extract<ContentPart, { type: "toolCall" }>;
export type ResolvedToolCall = { call: Call; result: Message | undefined };
export type ToolState = CardView["status"] | "pending" | "running" | "interrupted";

export function toolState(
	result: Message | undefined,
	status: CardView["status"] | undefined,
	live = false,
	started = true,
): ToolState {
	if (!result) return live ? (started ? "running" : "pending") : "interrupted";
	return result.isError ? "error" : (status ?? "success");
}

export function splitResolvedToolCalls(
	items: ResolvedToolCall[],
): { kind: "group" | "standalone"; items: ResolvedToolCall[] }[] {
	const segments: { kind: "group" | "standalone"; items: ResolvedToolCall[] }[] = [];
	for (const item of items) {
		const kind = isStandaloneTool(item.call, item.result) ? "standalone" : "group";
		const last = segments.at(-1);
		if (kind === "group" && last?.kind === "group") last.items.push(item);
		else segments.push({ kind, items: [item] });
	}
	return segments;
}

export function splitToolCalls(
	calls: Call[],
	results: Map<string, Message>,
): { kind: "group" | "standalone"; calls: Call[] }[] {
	return splitResolvedToolCalls(calls.map((call) => ({ call, result: results.get(call.id) }))).map(
		({ kind, items }) => ({
			kind,
			calls: items.map(({ call }) => call),
		}),
	);
}
