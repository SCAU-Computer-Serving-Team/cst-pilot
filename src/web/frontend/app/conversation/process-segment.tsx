import { Brain } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { ToolGroup } from "../cards/tool-card";
import type { ContentPart, Message } from "../data/web-state";
import { CodeBlock } from "../shell/code-block";
import type { TurnPart } from "./conversation-parts";
import { Markdown } from "./markdown";
import { RunningLight } from "./running-light";
import { StreamWords } from "./stream-words";
import { TranscriptDisclosure, type TranscriptFormat } from "./transcript-disclosure";

type ToolCall = Extract<ContentPart, { type: "toolCall" }>;

type RenderedProcessItem =
	| { kind: "thinking"; key: string; part: Extract<ContentPart, { type: "thinking" }>; final: boolean }
	| { kind: "text"; key: string; text: string }
	| { kind: "tools"; key: string; calls: ToolCall[]; results: Map<string, Message>; final: boolean };

function mergeConsecutiveToolParts(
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
			const prev = items.at(-1);
			if (prev?.kind === "tools") {
				prev.calls.push(...part.calls);
				prev.final = prev.final || final;
				if (entryResults) {
					for (const [callId, message] of entryResults) prev.results.set(callId, message);
				}
			} else {
				const mergedResults = new Map<string, Message>();
				if (entryResults) {
					for (const [callId, message] of entryResults) mergedResults.set(callId, message);
				}
				items.push({ kind: "tools", key, calls: [...part.calls], results: mergedResults, final });
			}
		}
	}
	return items;
}

export function Thinking({
	part,
	live,
	format,
}: {
	part: Extract<ContentPart, { type: "thinking" }>;
	live: boolean;
	format?: TranscriptFormat;
}) {
	const [expanded, setExpanded] = useState(format === "png");
	const [opened, setOpened] = useState(!!format);
	// 曾经走过流式逐词渲染的思考块在定稿或切入工具后继续保留词节点，避免清空用户选区。
	const [streamMounted, setStreamMounted] = useState(!format && live);
	if (!format && live && !streamMounted) setStreamMounted(true);
	const streaming = !format && live;
	return (
		<TranscriptDisclosure
			format={format}
			className="thinking-line"
			triggerClassName="thinking-trigger"
			isDisabled={part.redacted}
			isExpanded={expanded}
			onExpandedChange={(value) => {
				setExpanded(value);
				if (value) setOpened(true);
			}}
			heading={
				<>
					<Brain size={16} aria-hidden="true" />
					<RunningLight active={live}>{`已思考${part.redacted ? " · 内容不可用" : ""}`}</RunningLight>
				</>
			}
		>
			{opened && !part.redacted && (
				<section className="tool-text" data-streaming={streaming ? "true" : undefined}>
					<CodeBlock className="tool-raw">
						{format || !streamMounted ? part.thinking : <StreamWords text={part.thinking} />}
					</CodeBlock>
				</section>
			)}
		</TranscriptDisclosure>
	);
}

export function ProcessSegment({
	parts,
	live,
	label,
	waiting,
	results,
	format,
	forceOpen = false,
	locateToolCallId,
}: {
	parts: TurnPart[];
	live: boolean;
	label: string;
	waiting: boolean;
	results: Map<string, Map<string, Message>>;
	format?: TranscriptFormat;
	forceOpen?: boolean;
	locateToolCallId?: string;
}) {
	const [open, setOpen] = useState(format === "png" || live || forceOpen),
		[touched, setTouched] = useState(false),
		[opened, setOpened] = useState(!!format || live || forceOpen);
	const renderedItems = useMemo(() => mergeConsecutiveToolParts(parts, results), [parts, results]);
	// 运行时或搜索命中定位时立即挂载；首次展开后保留节点和工具内部状态。
	if ((live || forceOpen) && !opened) setOpened(true);
	useEffect(() => {
		if (forceOpen) {
			setTouched(true);
			setOpened(true);
			setOpen(true);
		}
	}, [forceOpen]);
	useEffect(() => {
		if (!touched) setOpen(format === "png" || live);
	}, [format, live, touched]);
	return (
		<TranscriptDisclosure
			format={format}
			className="turn-process"
			triggerClassName="turn-process-head"
			heading={<RunningLight active={live}>{label}</RunningLight>}
			isExpanded={open}
			onExpandedChange={(value) => {
				setTouched(true);
				if (value) setOpened(true);
				setOpen(value);
			}}
		>
			{opened && (
				<div className="turn-process-body">
					{renderedItems.map((item) => {
						if (item.kind === "thinking")
							return <Thinking key={item.key} part={item.part} live={live && item.final} format={format} />;
						if (item.kind === "tools")
							return (
								<ToolGroup
									key={item.key}
									calls={item.calls}
									results={item.results}
									live={live && item.final}
									format={format}
									locateToolCallId={locateToolCallId}
								/>
							);
						return <Markdown key={item.key} text={item.text} />;
					})}
					{waiting && (
						<span className="t-shimmer" data-text="......">
							......
						</span>
					)}
				</div>
			)}
		</TranscriptDisclosure>
	);
}
