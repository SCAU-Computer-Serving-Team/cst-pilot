import { Check, CircleAlert, CircleCheck, CircleX, Clock3, Copy, LoaderCircle, TriangleAlert } from "lucide-react";
import { type CSSProperties, useState } from "react";
import { TranscriptDisclosure, type TranscriptFormat } from "../conversation/transcript-disclosure";
import type { PendingBitLocker } from "../data/bitlocker-state";
import { CodeBlock } from "../shell/code-block";
import { IconSwap } from "../shell/icon-swap";
import { ActionTooltip } from "../shell/tooltip-group";
import { useCopyFeedback } from "../shell/use-copy-feedback";
import type { SpecialStatus, SpecialToolCall, SpecialToolView } from "./special-tool-data";

export function StateIcon({
	status,
	size = 12,
	title,
	errorIcon = "x",
	interruptedIcon = "clock",
}: {
	status: SpecialStatus;
	size?: number;
	title?: string;
	errorIcon?: "x" | "alert";
	interruptedIcon?: "clock" | "warning";
}) {
	const Icon =
		status === "running"
			? LoaderCircle
			: status === "pending" || status === "cancelled"
				? Clock3
				: status === "interrupted"
					? interruptedIcon === "warning"
						? TriangleAlert
						: Clock3
					: status === "success"
						? CircleCheck
						: status === "error"
							? errorIcon === "alert"
								? CircleAlert
								: CircleX
							: CircleAlert;
	const stateClass = status === "interrupted" && interruptedIcon === "warning" ? "warning" : status;
	const el = (
		<Icon size={size} className={`special-tool-state special-tool-state--${stateClass}`} aria-hidden="true" />
	);
	return title ? (
		<span className="special-tool-state-wrap" title={title}>
			{el}
		</span>
	) : (
		el
	);
}
export function CopyButton({
	value,
	label,
	compact = false,
	size,
}: {
	value: string;
	label: string;
	compact?: boolean;
	size?: "sm-28" | "xs-24";
}) {
	const { status, copy } = useCopyFeedback();
	const resolvedSize = size ?? (compact ? "xs-24" : undefined);
	const iconSize = resolvedSize ? 14 : 16;
	return (
		<>
			<ActionTooltip label={status === "copied" ? "已复制" : label}>
				<button
					type="button"
					className={`btn-icon${resolvedSize ? ` ${resolvedSize}` : ""} special-tool-copy-btn`}
					aria-label={status === "copied" ? "已复制" : label}
					data-copied={status === "copied" || undefined}
					onClick={() => void copy(value)}
				>
					<IconSwap
						active={status === "copied"}
						size={iconSize}
						idle={<Copy size={iconSize} aria-hidden="true" />}
						swapped={<Check size={iconSize} aria-hidden="true" />}
					/>
				</button>
			</ActionTooltip>
			<output className={status === "error" ? "special-tool-copy-error" : "visually-hidden"}>
				{status === "copied" ? "已复制" : status === "error" ? "复制失败，请手动选择复制" : ""}
			</output>
		</>
	);
}

function alignedLabelColPx(fields: readonly { label: string }[]): number {
	let maxW = 0;
	for (const f of fields) {
		let w = 0;
		for (const ch of f.label.trim()) {
			w += ch.charCodeAt(0) < 128 ? 6.0 : 12.2;
		}
		if (w > maxW) maxW = w;
	}
	if (maxW <= 38) return 72;
	if (maxW <= 54) return 84;
	return Math.min(112, Math.max(84, Math.ceil(maxW + 10)));
}

export function ToolDetails({
	view,
	call,
	request,
	format,
}: {
	view: SpecialToolView;
	call: SpecialToolCall;
	request?: PendingBitLocker;
	format?: TranscriptFormat;
}) {
	const [open, setOpen] = useState(false);
	const rawArgs =
		view.kind === "sys-overview" && call.arguments.scope === undefined
			? { scope: "overview", ...call.arguments }
			: call.arguments;
	const args = Object.entries(rawArgs)
		.filter(([key]) => key !== "recoveryPassword" && key !== "items")
		.map(([key, value]) => `${key}: ${JSON.stringify(value)}`)
		.join(", ");
	const detailErrors = view.kind === "runbook" ? [] : view.kind === "bitlocker" ? view.errors.slice(1) : view.errors;
	const errorIsDanger = view.kind === "bitlocker" ? view.status !== "unknown" : view.status === "error";
	const labelColWidth = alignedLabelColPx([
		...view.fields,
		...(request?.targets.map(() => ({ label: "固定目标" })) ?? []),
	]);
	return (
		<TranscriptDisclosure
			format={format}
			className="special-tool-details"
			triggerClassName="special-tool-detail-trigger"
			heading="详情"
			indicatorSize={12}
			isExpanded={open}
			onExpandedChange={setOpen}
		>
			<div className="special-tool-detail-body">
				<code className="special-tool-invocation">
					{call.name}({args})
				</code>
				<dl style={{ "--special-label-width": `${labelColWidth}px` } as CSSProperties}>
					{view.fields.map((f, index) => (
						<div className="special-tool-field" key={`${f.label}-${index}`}>
							<dt>{f.label}</dt>
							<dd>{f.value}</dd>
						</div>
					))}
					{request?.targets.map((target) => (
						<div className="special-tool-field" key={target.volumeId}>
							<dt>固定目标</dt>
							<dd>
								{target.drive ?? "无盘符"} · {target.volumeId}
							</dd>
						</div>
					))}
				</dl>
				{detailErrors.map((error, index) => (
					<p
						className="special-tool-detail-error"
						data-danger={errorIsDanger ? "true" : undefined}
						key={`${index}-${error}`}
					>
						{errorIsDanger ? (
							<CircleAlert size={14} aria-hidden="true" />
						) : (
							<TriangleAlert size={14} aria-hidden="true" />
						)}
						<span>{error}</span>
					</p>
				))}
				{view.raw && <CodeBlock className="special-tool-raw">{view.raw}</CodeBlock>}
			</div>
		</TranscriptDisclosure>
	);
}
