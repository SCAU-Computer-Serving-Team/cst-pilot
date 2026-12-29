import { isStandaloneTool, specialToolKind } from "../cards/tool-kind.ts";
import type { ContentPart, Message } from "../data/web-state";
import type { TurnPart } from "./conversation-parts";
export type TurnSegment = { kind: "process" | "visible"; parts: TurnPart[]; key: string };

type ToolCall = Extract<ContentPart, { type: "toolCall" }>;

export type VisibleRenderItem =
	| { kind: "part"; key: string; item: TurnPart; partIndex: number }
	| { kind: "codemode-group"; key: string; items: (TurnPart & { part: { kind: "special"; call: ToolCall } })[] };

function isCodemodeTurnPart(
	item: TurnPart | undefined,
): item is TurnPart & { part: { kind: "special"; call: ToolCall } } {
	return Boolean(item && item.part.kind === "special" && specialToolKind(item.part.call) === "codemode");
}

/** 将同一 visible 段内相邻的 codemode 合并为单张可翻页大卡，其余元素保持原位。 */
export function groupVisibleParts(parts: TurnPart[]): VisibleRenderItem[] {
	const out: VisibleRenderItem[] = [];
	for (let partIndex = 0; partIndex < parts.length; partIndex++) {
		const item = parts[partIndex]!;
		if (isCodemodeTurnPart(item)) {
			const prev = out.at(-1);
			if (prev?.kind === "codemode-group") {
				prev.items.push(item);
			} else {
				out.push({
					kind: "codemode-group",
					key: `codemode-group-${item.entry.message.timestamp}-${item.part.call.id}`,
					items: [item],
				});
			}
			continue;
		}
		out.push({
			kind: "part",
			key: `${item.entry.id ?? item.entry.message.timestamp}-${partIndex}`,
			item,
			partIndex,
		});
	}
	return out;
}

export type RenderedProcessItem =
	| { kind: "thinking"; key: string; part: Extract<ContentPart, { type: "thinking" }>; final: boolean }
	| { kind: "text"; key: string; text: string }
	| { kind: "tools"; key: string; items: { call: ToolCall; result: Message | undefined }[]; final: boolean };

/** 过程段存在实际可展示的思考、正文或工具条目时才可折叠展开，空过程段与桌面端保持静态头部。 */
export function hasExpandableProcessItems(items: readonly RenderedProcessItem[]): boolean {
	return items.length > 0;
}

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
export type TurnSegmentOptions = {
	/** 空过程且仅含报错，或等待门控尚未打开/已跳过时，不强行注入顶部空过程分割行。 */
	omitEmptyLeadingProcess?: boolean;
};

/** 特殊组件、附图与助手正文持续外显；相邻思考与普通工具独立折叠，按需保留第一段工作时长入口。 */
export function turnSegments(process: TurnPart[], options: TurnSegmentOptions = {}): TurnSegment[] {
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
	if (!segments.length && options.omitEmptyLeadingProcess) return [];
	if (!segments.length || segments[0]?.kind !== "process")
		segments.unshift({ kind: "process", parts: [], key: "process-start" });
	segments[0]!.key = "process-start";

	// 若同轮多条 codemode 之间仅隔可折叠的过程段（思考和/或普通只读工具如 pwsh/read），
	// 将其归入前序 process 段以保持多脚本同卡合并，不丢弃思考文本与工具记录。
	const merged: TurnSegment[] = [];
	for (let i = 0; i < segments.length; i++) {
		const current = segments[i]!;
		const prev = merged.at(-1);
		const next = segments[i + 1];
		if (
			current.kind === "process" &&
			current.parts.length > 0 &&
			prev?.kind === "visible" &&
			isCodemodeTurnPart(prev.parts.at(-1)) &&
			next?.kind === "visible" &&
			isCodemodeTurnPart(next.parts[0])
		) {
			let targetProcess: TurnSegment | undefined;
			for (let j = merged.length - 1; j >= 0; j--) {
				if (merged[j]?.kind === "process") {
					targetProcess = merged[j];
					break;
				}
			}
			if (targetProcess) {
				targetProcess.parts.push(...current.parts);
				prev.parts.push(...next.parts);
				i += 1;
				continue;
			}
		}
		merged.push(current);
	}
	return merged;
}
