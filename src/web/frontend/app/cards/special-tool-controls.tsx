import { Check, CircleAlert, CircleCheck, CircleX, Clock3, Copy, LoaderCircle } from "lucide-react";
import { useState } from "react";
import { TranscriptDisclosure, type TranscriptFormat } from "../conversation/transcript-disclosure";
import type { PendingBitLocker } from "../data/bitlocker-state";
import { CodeBlock } from "../shell/code-block";
import { IconSwap } from "../shell/icon-swap";
import { ActionTooltip } from "../shell/tooltip-group";
import { useCopyFeedback } from "../shell/use-copy-feedback";
import type { SpecialStatus, SpecialToolCall, SpecialToolView } from "./special-tool-data";

export function StateIcon({ status, size = 12, title }: { status: SpecialStatus; size?: number; title?: string }) {
	const Icon =
		status === "running"
			? LoaderCircle
			: status === "pending" || status === "cancelled" || status === "interrupted"
				? Clock3
				: status === "success"
					? CircleCheck
					: status === "error"
						? CircleX
						: CircleAlert;
	const el = <Icon size={size} className={`special-tool-state special-tool-state--${status}`} aria-hidden="true" />;
	return title ? (
		<span className="special-tool-state-wrap" title={title}>
			{el}
		</span>
	) : (
		el
	);
}
export function CopyButton({ value, label, compact = false }: { value: string; label: string; compact?: boolean }) {
	const { status, copy } = useCopyFeedback();
	const iconSize = compact ? 14 : 16;
	return (
		<>
			<ActionTooltip label={status === "copied" ? "已复制" : label}>
				<button
					type="button"
					className={`btn-icon${compact ? " xs-24" : ""} special-tool-copy-btn`}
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
	const args = Object.entries(call.arguments)
		.filter(([key]) => key !== "recoveryPassword" && key !== "items")
		.map(([key, value]) => `${key}: ${JSON.stringify(value)}`)
		.join(", ");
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
				<dl>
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
				{view.errors.map((error, index) => (
					<p className="special-tool-detail-error" key={`${index}-${error}`}>
						<CircleAlert size={14} aria-hidden="true" />
						<span>{error}</span>
					</p>
				))}
				{view.raw && <CodeBlock className="special-tool-raw">{view.raw}</CodeBlock>}
			</div>
		</TranscriptDisclosure>
	);
}
