import { Brain, ChevronDown } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { AnimatedCollapse } from "../cards/animated-collapse";
import { ToolGroup } from "../cards/tool-card";
import type { ResolvedToolCall } from "../cards/tool-state";
import type { ContentPart, Message } from "../data/web-state";
import { CodeBlock } from "../shell/code-block";
import type { TurnPart } from "./conversation-parts";
import { Markdown } from "./markdown";
import { RunningLight } from "./running-light";
import { StreamWords } from "./stream-words";
import { TranscriptDisclosure, type TranscriptFormat } from "./transcript-disclosure";
import { hasExpandableProcessItems, mergeConsecutiveToolParts } from "./turn-segments";

const THINKING_SETTLE_MS = 560;
type ThinkingStreamPhase = "idle" | "live" | "settling" | "done";

function Thinking({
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
	const isLive = !format && live;
	// 曾经走过流式逐词渲染的思考块在定稿或切入工具后继续保留词节点，并让尾词 500ms 上浮自然收束。
	const [phase, setPhase] = useState<ThinkingStreamPhase>(isLive ? "live" : "idle");
	if (isLive && phase !== "live") setPhase("live");
	else if (!isLive && phase === "live") setPhase("settling");

	useEffect(() => {
		if (phase !== "settling") return;
		const timer = window.setTimeout(() => setPhase("done"), THINKING_SETTLE_MS);
		return () => window.clearTimeout(timer);
	}, [phase]);

	const streamMounted = phase !== "idle";
	const streaming = !format && (phase === "live" || phase === "settling");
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
				<section
					className="tool-text"
					data-streaming={streaming ? "true" : undefined}
					data-streamed={streamMounted ? "true" : undefined}
				>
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
	workingEnter = false,
	results,
	format,
	forceOpen = false,
	locateToolCallId,
}: {
	parts: TurnPart[];
	live: boolean;
	label: string;
	waiting: boolean;
	workingEnter?: boolean;
	results: Map<string, Map<string, Message>>;
	format?: TranscriptFormat;
	forceOpen?: boolean;
	locateToolCallId?: string;
}) {
	const [open, setOpen] = useState(format === "png" || live || forceOpen),
		[touched, setTouched] = useState(false),
		[opened, setOpened] = useState(!!format || live || forceOpen);
	const renderedItems = useMemo(() => mergeConsecutiveToolParts(parts, results), [parts, results]);
	const expandable = hasExpandableProcessItems(renderedItems);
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
	const renderBody = () => (
		<div className="turn-process-body">
			{renderedItems.map((item) => {
				if (item.kind === "thinking")
					return <Thinking key={item.key} part={item.part} live={live && item.final} format={format} />;
				if (item.kind === "tools")
					return (
						<ToolGroup
							key={item.key}
							items={item.items as ResolvedToolCall[]}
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
	);
	if (format) {
		if (!expandable) {
			return (
				<div className="turn-process">
					<div className="turn-process-head turn-process-head--static">
						<RunningLight active={false}>{label}</RunningLight>
					</div>
				</div>
			);
		}
		return (
			<TranscriptDisclosure
				format={format}
				className="turn-process"
				triggerClassName="turn-process-head"
				heading={<RunningLight active={false}>{label}</RunningLight>}
				isExpanded={open}
				onExpandedChange={(value) => {
					setTouched(true);
					if (value) setOpened(true);
					setOpen(value);
				}}
			>
				{opened && renderBody()}
			</TranscriptDisclosure>
		);
	}
	// 交互模式保持同一 `.turn-process` 根容器与 `<RunningLight>` 实例，避免首次到达思考/工具时卸载重挂并重放 part-in 闪烁。
	const bodyOpen = expandable ? open : waiting;
	return (
		<div
			className="turn-process"
			data-expanded={expandable && open ? "true" : undefined}
			data-working-enter={workingEnter ? "true" : undefined}
		>
			<button
				type="button"
				className={`turn-process-head${expandable ? "" : " turn-process-head--static"}`}
				aria-expanded={expandable ? open : undefined}
				aria-disabled={!expandable || undefined}
				tabIndex={expandable ? 0 : -1}
				onClick={() => {
					if (!expandable) return;
					const next = !open;
					setTouched(true);
					if (next) setOpened(true);
					setOpen(next);
				}}
			>
				<RunningLight active={live}>{label}</RunningLight>
				{expandable && (
					<span className="turn-process-chev" data-expanded={open ? "true" : undefined} aria-hidden="true">
						<ChevronDown size={16} />
					</span>
				)}
			</button>
			<AnimatedCollapse open={bodyOpen} className="turn-process-collapse" keepMounted>
				{(opened || waiting) && renderBody()}
			</AnimatedCollapse>
		</div>
	);
}
