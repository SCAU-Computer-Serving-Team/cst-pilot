import { CircleAlert, CircleX, Clock3, Globe, LockKeyhole, Monitor, Shield, TriangleAlert } from "lucide-react";
import { memo, useState } from "react";
import { RunningCorner, RunningLight } from "../conversation/running-light";
import { TranscriptDisclosure, type TranscriptFormat } from "../conversation/transcript-disclosure";
import { type PendingBitLocker, requestForCall } from "../data/bitlocker-state";
import type { Message, RunbookExecution } from "../data/web-state";
import { CodeBlock } from "../shell/code-block";
import { ActionTooltip } from "../shell/tooltip-group";
import { BitLockerInput } from "./bitlocker-input";
import { CodemodeGroupCard } from "./codemode-card";
import { RunbookCard } from "./runbook-card";
import { CopyButton, StateIcon, ToolDetails } from "./special-tool-controls";
import { mapSpecialTool, type SpecialToolCall, type SpecialToolView } from "./special-tool-data";

function formatPct(value: number): string {
	const clamped = Math.max(0, Math.min(100, value));
	const rounded = Math.round(clamped);
	return Math.abs(clamped - rounded) < 0.05 ? `${rounded}%` : `${clamped.toFixed(1)}%`;
}

function Overview({ view }: { view: Extract<SpecialToolView, { kind: "sys-overview" }> }) {
	return (
		<>
			<p className="special-tool-machine">{view.machine || "机型信息未获取"}</p>
			<div className="special-tool-meters">
				{[
					{
						label: "CPU",
						value: view.cpu,
						note: view.cores === null ? "逻辑核心未知" : `${view.cores} 个逻辑核心`,
					},
					{ label: "内存", value: view.memory, note: view.capacity },
				].map((meter) => (
					<section className="special-tool-meter" key={meter.label}>
						<div>
							<span>{meter.label}</span>
							<strong>{meter.value === null ? "未获取" : formatPct(meter.value)}</strong>
						</div>
						{meter.value === null ? (
							<span className="special-tool-meter-empty" />
						) : (
							(() => {
								const clamped = Math.max(0, Math.min(100, meter.value));
								return (
									<div
										className="special-tool-bar special-tool-bar--meter"
										role="progressbar"
										aria-label={`${meter.label}占用`}
										aria-valuemin={0}
										aria-valuemax={100}
										aria-valuenow={clamped}
									>
										<span
											className="special-tool-bar-fill"
											style={{ transform: `scaleX(${clamped / 100})` }}
										/>
									</div>
								);
							})()
						)}
						<small>{meter.note}</small>
					</section>
				))}
			</div>
		</>
	);
}
function BitLockerResult({ view }: { view: Extract<SpecialToolView, { kind: "bitlocker" }> }) {
	return (
		<div className="special-tool-targets">
			{view.volumes.map((volume, index) => {
				const showProgress =
					volume.percentage !== null &&
					((volume.conversionCode !== null && volume.conversionCode >= 2 && volume.conversionCode <= 5) ||
						(volume.percentage > 0 && volume.percentage < 100 && volume.conversionCode !== 0));
				return (
					<div className="special-tool-target" key={`${volume.id}-${index}`}>
						<strong>{volume.drive}</strong>
						<div>
							<span>{volume.conversion}</span>
							<small>{volume.lock}</small>
							{volume.reason && <small>{volume.reason}</small>}
							{volume.percentage !== null && <small>加密比例 {Math.round(volume.percentage)}%</small>}
							{showProgress && volume.percentage !== null && (
								<div
									className="special-tool-bar"
									role="progressbar"
									aria-label={`${volume.drive}加密比例`}
									aria-valuemin={0}
									aria-valuemax={100}
									aria-valuenow={Math.max(0, Math.min(100, volume.percentage))}
								>
									<span
										className="special-tool-bar-fill"
										style={{ transform: `scaleX(${Math.max(0, Math.min(100, volume.percentage)) / 100})` }}
									/>
								</div>
							)}
						</div>
					</div>
				);
			})}
		</div>
	);
}
export const SpecialTool = memo(function SpecialTool({
	call,
	result,
	live = false,
	sessionId,
	entryId,
	requests = [],
	runbookExecutions,
	deprecatedRunbooks,
	onRunbookExecution,
	format,
}: {
	call: SpecialToolCall;
	result?: Message;
	live?: boolean;
	sessionId?: string;
	entryId?: string;
	requests?: PendingBitLocker[];
	runbookExecutions?: RunbookExecution[];
	deprecatedRunbooks?: Record<string, string | undefined>;
	onRunbookExecution?: (execution: RunbookExecution) => void;
	format?: TranscriptFormat;
}) {
	const [searchOpen, setSearchOpen] = useState(false);
	const [freshEnter, setFreshEnter] = useState(
		() =>
			live &&
			!format &&
			!(typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches),
	);
	const request = requestForCall(requests, call.id, entryId);
	const [finishedRequest, setFinishedRequest] = useState<string>();
	const pending = request && finishedRequest !== request.requestId ? request : undefined;
	const view = mapSpecialTool(call, result, live || !!pending);
	if (!view) return null;
	if (view.kind === "codemode") {
		return <CodemodeGroupCard items={[{ call, result, live }]} format={format} />;
	}
	if (view.kind === "runbook") {
		const effectiveView =
			view.runbookId && deprecatedRunbooks && Object.hasOwn(deprecatedRunbooks, view.runbookId)
				? { ...view, deprecated: true, deprecatedReason: deprecatedRunbooks[view.runbookId] }
				: view;
		return (
			<RunbookCard
				key={JSON.stringify([sessionId, entryId, call.id, format])}
				view={effectiveView}
				call={call}
				sessionId={sessionId}
				entryId={entryId}
				runbookExecutions={runbookExecutions}
				onRunbookExecution={onRunbookExecution}
				freshEnter={freshEnter}
				onAnimationEnd={() => setFreshEnter(false)}
				format={format}
			/>
		);
	}
	const Icon =
		view.kind === "sys-overview"
			? Monitor
			: view.kind === "web-search"
				? Globe
				: view.scope === "unlock"
					? LockKeyhole
					: Shield;
	const status = pending ? "pending" : view.status;
	const summary = pending ? (pending.kind === "password" ? "等待输入" : "等待确认") : view.summary;
	if (view.kind === "web-search") {
		const isRunning = status === "running" || status === "pending";
		const isError = status === "error";
		const hasIssue =
			!isRunning &&
			(isError ||
				view.errors.length > 0 ||
				status === "degraded" ||
				status === "unknown" ||
				status === "interrupted");
		const hasUnstructuredRaw = view.unstructured && !view.errors.length && Boolean(view.raw);
		const hasDetails = view.queries.length > 0 || view.fields.length > 0 || hasUnstructuredRaw;
		const displayTitle =
			!view.title.trim() || view.title.trim() === "联网检索"
				? isRunning
					? "正在联网检索"
					: status === "success"
						? "已联网检索"
						: "联网检索"
				: view.title;
		const hasSummaryCount = view.queries.length === 0 && !isRunning && Boolean(summary.trim());
		const countText =
			view.queries.length > 0
				? `${view.queries.length} 个关键词`
				: isRunning
					? "正在检索"
					: hasSummaryCount
						? summary.replace(/[\r\n]+/g, " ")
						: view.successful !== null
							? `${view.successful} 个关键词`
							: "0 个关键词";
		const warnReasonText = hasIssue
			? view.errors.length > 0
				? view.errors.join("；")
				: isError
					? "联网检索失败。"
					: "部分检索词未能返回完整网页摘要。"
			: "";
		const headingContent = (
			<>
				<Globe size={14} aria-hidden="true" />
				<span className="special-tool-search-title">
					{isRunning ? <RunningLight active>{displayTitle}</RunningLight> : displayTitle}
				</span>
			</>
		);
		const issueIcon = isError ? (
			<CircleX size={14} className="special-tool-state special-tool-state--error" aria-hidden="true" />
		) : (
			<TriangleAlert size={14} className="special-tool-state special-tool-state--warning" aria-hidden="true" />
		);
		const suffixContent = (
			<output className="special-tool-status" data-active={isRunning || undefined}>
				{isRunning ? (
					<StateIcon status="running" size={14} />
				) : hasIssue ? (
					format ? (
						<span className="special-tool-state-wrap" title={warnReasonText}>
							{issueIcon}
						</span>
					) : (
						<ActionTooltip label={warnReasonText}>
							<span className="special-tool-state-wrap">{issueIcon}</span>
						</ActionTooltip>
					)
				) : status === "success" ? (
					<StateIcon status="success" size={14} />
				) : null}
				<span className="special-tool-search-count">{countText}</span>
			</output>
		);
		return (
			<section
				className="special-tool special-tool--web-search"
				data-state={status}
				data-fresh={freshEnter || undefined}
				data-tool-call-id={call.id}
				onAnimationEnd={(event) => {
					if (event.target === event.currentTarget) setFreshEnter(false);
				}}
			>
				<RunningCorner active={isRunning} />
				{hasDetails ? (
					<TranscriptDisclosure
						format={format}
						className="special-tool-search"
						triggerClassName="special-tool-search-trigger"
						heading={headingContent}
						suffix={suffixContent}
						indicatorSize={12}
						isExpanded={searchOpen}
						onExpandedChange={setSearchOpen}
					>
						<div>
							{view.queries.map((query, index) => (
								<p key={`${index}-${query}`}>{query}</p>
							))}
							{view.fields.map((field, index) => (
								<p key={`${index}-${field.label}`}>
									{field.label}：{field.value}
								</p>
							))}
							{hasUnstructuredRaw && <CodeBlock className="special-tool-raw">{view.raw}</CodeBlock>}
						</div>
					</TranscriptDisclosure>
				) : (
					<div className="special-tool-search">
						<div className="special-tool-search-trigger special-tool-search-trigger--static">
							{headingContent}
							{suffixContent}
						</div>
					</div>
				)}
			</section>
		);
	}
	return (
		<section
			className={`special-tool special-tool--${view.kind}`}
			data-state={status}
			data-fresh={freshEnter || undefined}
			data-tool-call-id={call.id}
			onAnimationEnd={(event) => {
				if (event.target === event.currentTarget) setFreshEnter(false);
			}}
		>
			<RunningCorner active={status === "running" || status === "pending"} />
			<header className="special-tool-heading">
				<Icon size={18} aria-hidden="true" />
				<h3>{view.title}</h3>
				<output className="special-tool-status" key={status}>
					{view.kind === "sys-overview" ? (
						<StateIcon status={status} errorIcon="alert" interruptedIcon="warning" />
					) : (
						<StateIcon status={status} />
					)}
					<span>{summary}</span>
				</output>
			</header>
			{view.kind === "sys-overview" && <Overview view={view} />}
			{view.kind === "bitlocker" && (
				<>
					{pending?.kind === "password" &&
						(() => {
							const keyProtectors = pending.targets.flatMap((t) => t.keyProtectors.filter((k) => k.type === 3));
							if (keyProtectors.length === 0) return null;
							return (
								<div className="special-tool-keyids">
									{keyProtectors.map((key) => (
										<div key={key.id}>
											<small>密钥 ID</small>
											<span title={key.id}>{key.id}</span>
											<CopyButton value={key.id} label="复制恢复密钥 ID" compact />
										</div>
									))}
								</div>
							);
						})()}
					{pending && sessionId && (
						<BitLockerInput
							key={pending.requestId}
							id={sessionId}
							request={pending}
							onDone={() => setFinishedRequest(pending.requestId)}
						/>
					)}
					{result && <BitLockerResult view={view} />}
					{!pending && status === "unknown" && view.volumes.length === 0 && view.errors.length === 0 && (
						<p className="special-tool-result-error">
							<CircleAlert size={14} aria-hidden="true" />
							<span>操作中断且未采集到目标卷确认状态，请核对磁盘当前锁定与加密情况。</span>
						</p>
					)}
				</>
			)}
			{(view.kind === "bitlocker"
				? !pending && view.errors.length > 0
				: (status === "error" || status === "unknown" || status === "degraded") && view.errors.length > 0) && (
				<p
					className="special-tool-result-error"
					data-danger={view.kind !== "bitlocker" && status === "error" ? "true" : undefined}
				>
					<CircleAlert size={14} aria-hidden="true" />
					<span>{view.errors[0]}</span>
				</p>
			)}
			<footer className="special-tool-footer">
				{view.kind === "sys-overview" && (
					<small>
						<Clock3 size={12} aria-hidden="true" />
						{view.uptime ? `已运行 ${view.uptime}` : "运行时间未采集"}
					</small>
				)}
				<ToolDetails view={view} call={call} request={pending} format={format} />
			</footer>
		</section>
	);
});
