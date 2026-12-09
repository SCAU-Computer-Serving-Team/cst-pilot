import { CircleAlert, Clock3, Globe, LockKeyhole, Monitor, Shield } from "lucide-react";
import { memo, useState } from "react";
import { RunningCorner } from "../conversation/running-light";
import { TranscriptDisclosure, type TranscriptFormat } from "../conversation/transcript-disclosure";
import { type PendingBitLocker, requestForCall } from "../data/bitlocker-state";
import type { Message, RunbookExecution } from "../data/web-state";
import { CodeBlock } from "../shell/code-block";
import { BitLockerInput } from "./bitlocker-input";
import { CodemodeGroupCard } from "./codemode-card";
import { RunbookCard } from "./runbook-card";
import { CopyButton, StateIcon, ToolDetails } from "./special-tool-controls";
import { mapSpecialTool, type SpecialToolCall, type SpecialToolView, specialToolKind } from "./special-tool-data";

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
							<strong>{meter.value === null ? "未获取" : `${meter.value}%`}</strong>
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
			{view.volumes.map((volume, index) => (
				<div className="special-tool-target" key={`${volume.id}-${index}`}>
					<strong>{volume.drive}</strong>
					<div>
						<span>{view.scope === "unlock" ? volume.lock : volume.conversion}</span>
						<small>{view.scope === "unlock" ? volume.conversion : volume.lock}</small>
						{volume.reason && <small>{volume.reason}</small>}
						{view.scope === "decrypt" && volume.percentage !== null && (
							<>
								<small>加密比例 {volume.percentage}%</small>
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
							</>
						)}
					</div>
				</div>
			))}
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
		const isBranchDeprecated = Boolean(view.runbookId && deprecatedRunbooks && view.runbookId in deprecatedRunbooks);
		const branchDeprecatedReason = view.runbookId ? deprecatedRunbooks?.[view.runbookId] : undefined;
		const effectiveView =
			isBranchDeprecated || branchDeprecatedReason !== undefined
				? {
						...view,
						deprecated: view.deprecated || isBranchDeprecated,
						deprecatedReason: view.deprecatedReason ?? branchDeprecatedReason,
					}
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
	if (view.kind === "web-search")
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
				<RunningCorner active={status === "running" || status === "pending"} />
				<TranscriptDisclosure
					format={format}
					className="special-tool-search"
					triggerClassName="special-tool-search-trigger"
					heading={
						<>
							<Globe size={14} aria-hidden="true" />
							<span>{summary}</span>
							<StateIcon
								status={status}
								size={16}
								title={
									(status === "degraded" || status === "error") && view.errors[0] ? view.errors[0] : undefined
								}
							/>
						</>
					}
					suffix={<small>{view.queries.length} 个关键词</small>}
					indicatorSize={12}
					isExpanded={searchOpen}
					onExpandedChange={setSearchOpen}
				>
					<div>
						{view.queries.map((query, index) => (
							<p key={`${index}-${query}`}>{query}</p>
						))}
						{view.unstructured && !view.errors.length && view.raw && (
							<CodeBlock className="special-tool-raw">{view.raw}</CodeBlock>
						)}
						{view.errors.map((error, index) => (
							<p key={`${index}-${error}`} className="special-tool-detail-error">
								<CircleAlert size={14} aria-hidden="true" />
								<span>{error}</span>
							</p>
						))}
					</div>
				</TranscriptDisclosure>
			</section>
		);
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
					<StateIcon status={status} />
					<span>{summary}</span>
				</output>
			</header>
			{view.kind === "sys-overview" && view.status !== "error" && <Overview view={view} />}
			{view.kind === "bitlocker" && (
				<>
					{pending?.kind === "password" && (
						<div className="special-tool-keyids">
							{pending.targets
								.flatMap((t) => t.keyProtectors.filter((k) => k.type === 3))
								.map((key) => (
									<div key={key.id}>
										<small>密钥 ID</small>
										<span title={key.id}>{key.id}</span>
										<CopyButton value={key.id} label="复制恢复密钥 ID" compact />
									</div>
								))}
							{pending.targets.every((t) => !t.keyProtectors.some((k) => k.type === 3)) && (
								<small>密钥 ID 未获取</small>
							)}
						</div>
					)}
					{pending && sessionId && (
						<BitLockerInput
							key={pending.requestId}
							id={sessionId}
							request={pending}
							onDone={() => setFinishedRequest(pending.requestId)}
						/>
					)}
					{result && <BitLockerResult view={view} />}
				</>
			)}
			{(status === "error" || status === "unknown" || status === "degraded") && view.errors.length > 0 && (
				<p className="special-tool-result-error">
					<CircleAlert size={14} aria-hidden="true" />
					<span>{view.errors[0]}</span>
				</p>
			)}
			<footer className="special-tool-footer">
				{view.kind === "sys-overview" && view.status !== "error" && view.uptime && (
					<small>
						<Clock3 size={12} aria-hidden="true" />
						已运行 {view.uptime}
					</small>
				)}
				<ToolDetails view={view} call={call} request={pending} format={format} />
			</footer>
		</section>
	);
});
export const isSpecialTool = (call: SpecialToolCall) => specialToolKind(call) !== undefined;
