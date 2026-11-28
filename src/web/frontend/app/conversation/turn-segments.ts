import { isStandaloneTool } from "../cards/tool-kind.ts";
import type { ContentPart, Message } from "../data/web-state";
import type { TurnPart } from "./conversation-parts";
export type TurnSegment = { kind: "process" | "visible"; parts: TurnPart[]; key: string };

type ToolCall = Extract<ContentPart, { type: "toolCall" }>;

export type RenderedProcessItem =
	| { kind: "thinking"; key: string; part: Extract<ContentPart, { type: "thinking" }>; final: boolean }
	| { kind: "text"; key: string; text: string }
	| { kind: "tools"; key: string; items: { call: ToolCall; result: Message | undefined }[]; final: boolean };

/** 合并相邻助手消息中的连续普通工具调用，同时保留每条调用各自对应消息的结果配对，避免重复 callId 串用。 */
export function mergeConsecutiveToolParts(
	parts: TurnPart[],
	results: Map<string, Map<string, Message>>,
): RenderedProcessItem[] {
	const items: RenderedProcessItem[] = [];
	for (let index = 0; index < parts.length; index++) {
		const { entry, final, part } = parts[index]!;
		const key = `${entry.message.timestamp}-${index}`;
		if (part.kind === "thinking") {
			items.push({ kind: "thinking", key, part: part.part, final });
			continue;
		}
		if (part.kind === "text") {
			items.push({ kind: "text", key, text: part.text });
			continue;
		}
		if (part.kind === "tools") {
			const entryResults = results.get(entry.id ?? `stamp:${entry.message.timestamp}`);
			const resolved = part.calls.map((call) => ({ call, result: entryResults?.get(call.id) }));
			const prev = items.at(-1);
			if (prev?.kind === "tools") {
				prev.items.push(...resolved);
				prev.final = prev.final || final;
			} else {
				items.push({ kind: "tools", key, items: resolved, final });
			}
		}
	}
	return items;
}

function ordinaryResults(parts: TurnPart[], results: Map<string, Map<string, Message>>): (Message | undefined)[] {
	const calls: (Message | undefined)[] = [];
	for (const { entry, part } of parts) {
		if (part.kind !== "tools") continue;
		const entryResults = results.get(entry.id ?? `stamp:${entry.message.timestamp}`);
		for (const call of part.calls) {
			const result = entryResults?.get(call.id);
			if (!isStandaloneTool(call, result)) calls.push(result);
		}
	}
	return calls;
}

/** 只有实际普通调用才显示调用数；思考、正文与独立图片保留各自内容入口。 */
export function processSegmentLabel(
	parts: TurnPart[],
	results: Map<string, Map<string, Message>>,
	live: boolean,
): string | undefined {
	const calls = ordinaryResults(parts, results);
	const completed = calls.filter((result) => result !== undefined).length;
	if (calls.length) {
		if (!completed) return live ? `正在调用 ${calls.length} 个工具` : "检查未完成";
		return completed === calls.length
			? `已完成 ${completed} 次工具调用`
			: `已完成 ${completed} / ${calls.length} 次工具调用`;
	}
	const meaningful = parts.filter(({ part }) =>
		part.kind === "thinking"
			? part.part.redacted || part.part.thinking.trim()
			: part.kind === "tools" && part.calls.length,
	);
	if (!meaningful.length) return undefined;
	return meaningful.every(({ part }) => part.kind === "thinking") ? "思考过程" : "处理过程";
}
/** 特殊组件、附图与助手正文持续外显；相邻思考与普通工具独立折叠，始终保留第一段工作时长入口。 */
export function turnSegments(process: TurnPart[]): TurnSegment[] {
	const segments: TurnSegment[] = [];
	for (const item of process) {
		if (item.part.kind === "text" && !item.part.text.trim()) continue;
		const kind =
			item.part.kind === "special" || item.part.kind === "image" || item.part.kind === "text"
				? "visible"
				: "process";
		const previous = segments.at(-1);
		if (previous?.kind === kind) previous.parts.push(item);
		else
			segments.push({
				kind,
				parts: [item],
				key: `${kind}-${item.entry.message.timestamp}-${segments.length}`,
			});
	}
	if (!segments.length || segments[0]?.kind !== "process")
		segments.unshift({ kind: "process", parts: [], key: "process-start" });
	segments[0]!.key = "process-start";
	return segments;
}
