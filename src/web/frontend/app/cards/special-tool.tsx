import {
	Check,
	ChevronRight,
	CircleAlert,
	CircleCheck,
	CircleHelp,
	CircleX,
	Clock3,
	Copy,
	ExternalLink,
	FileTerminal,
	FileText,
	Globe,
	Info,
	LoaderCircle,
	LockKeyhole,
	Monitor,
	Play,
	Shield,
	ShieldAlert,
	Square,
	X,
} from "lucide-react";
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { RunningCorner } from "../conversation/running-light";
import { TranscriptDisclosure, type TranscriptFormat } from "../conversation/transcript-disclosure";
import { ApiFailure, apiJson, sessionPath } from "../data/api";
import { type PendingBitLocker, requestForCall } from "../data/bitlocker-state";
import type { Message, RunbookExecution } from "../data/web-state";
import { CodeBlock } from "../shell/code-block";
import { IconSwap } from "../shell/icon-swap";
import {
	KbdFocusOverlay,
	type KeyboardFocusTone,
	type KeyboardRailPlacement,
	useKeyboardFocusStyle,
	usePointerMutex,
} from "../shell/kbd-focus";
import { hasOpenDismissiblePanel } from "../shell/panel-dismiss";
import { useCopyFeedback } from "../shell/use-copy-feedback";
import { BitLockerInput } from "./bitlocker-input";
import { CodemodeGroupCard } from "./codemode-card";
import {
	mapSpecialTool,
	RunbookConfirmStack,
	runbookExecutionMatchesCard,
	type SpecialStatus,
	type SpecialToolCall,
	type SpecialToolView,
	specialToolKind,
} from "./special-tool-data";

function StateIcon({ status, size = 12, title }: { status: SpecialStatus; size?: number; title?: string }) {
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
function CopyButton({ value, label, compact = false }: { value: string; label: string; compact?: boolean }) {
	const { status, copy } = useCopyFeedback();
	const iconSize = compact ? 14 : 16;
	return (
		<>
			<button
				type="button"
				className={`btn-icon${compact ? " xs-24" : ""} special-tool-copy-btn`}
				aria-label={status === "copied" ? "已复制" : label}
				title={status === "copied" ? "已复制" : label}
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
			<output className={status === "error" ? "special-tool-copy-error" : "visually-hidden"}>
				{status === "copied" ? "已复制" : status === "error" ? "复制失败，请手动选择复制" : ""}
			</output>
		</>
	);
}
function ToolDetails({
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
type RunbookVisualState = "idle" | "confirming" | "running" | "succeeded" | "failed" | "blocked";

function isPowerShell(shell: string): boolean {
	const lower = shell.trim().toLowerCase();
	return lower === "powershell" || lower === "pwsh";
}

function plainShellLabel(shell: string): string {
	const lower = shell.trim().toLowerCase();
	if (lower === "powershell" || lower === "pwsh") return "PowerShell";
	if (lower === "cmd") return "cmd";
	return "环境未知";
}

function RunbookStepLeftAction({
	command,
	index,
	confirming,
	onCancel,
	buttonRef,
	onArrowRight,
}: {
	command: string;
	index: number;
	confirming: boolean;
	onCancel: () => void;
	buttonRef?: (el: HTMLButtonElement | null) => void;
	onArrowRight?: () => void;
}) {
	const { status, copy } = useCopyFeedback();
	const copied = !confirming && status === "copied";
	const label = confirming ? "取消运行" : copied ? "已复制" : `复制第 ${index + 1} 条命令`;
	return (
		<>
			<button
				ref={buttonRef}
				type="button"
				className="btn-icon rb-action-btn special-tool-copy-btn"
				data-rb-kbd-id={`left-${index}`}
				data-rb-kbd-rail="bottom"
				aria-label={label}
				title={confirming ? "取消运行（Esc）" : label}
				data-copied={copied || undefined}
				onKeyDown={(event) => {
					if (confirming && event.key === "ArrowRight" && !event.altKey && !event.ctrlKey && !event.metaKey) {
						event.preventDefault();
						onArrowRight?.();
					}
				}}
				onClick={() => {
					if (confirming) onCancel();
					else void copy(command);
				}}
			>
				<IconSwap
					active={confirming || copied}
					size={16}
					idle={<Copy size={16} aria-hidden="true" />}
					swapped={confirming ? <X size={16} aria-hidden="true" /> : <Check size={16} aria-hidden="true" />}
				/>
			</button>
			<output className={status === "error" ? "special-tool-copy-error" : "visually-hidden"}>
				{status === "copied" ? "已复制" : status === "error" ? "复制失败，请手动选择复制" : ""}
			</output>
		</>
	);
}

function riskTierPlainLabel(level: string): string {
	const lower = level.trim().toLowerCase();
	if (lower === "safe" || lower === "安全") return "安全";
	if (lower === "low" || lower === "低风险" || lower === "较安全") return "较安全";
	if (lower === "confirm" || lower === "需确认" || lower === "需人工确认") return "需确认";
	return level || "安全";
}

function formatRunbookDuration(durationMs: number, startedAt: string, isRunning: boolean, nowMs: number): string {
	let ms = durationMs;
	if (isRunning && startedAt) {
		const started = Date.parse(startedAt);
		if (Number.isFinite(started)) ms = Math.max(0, nowMs - started);
	}
	if (ms < 1000) return `${Math.max(0.1, ms / 1000).toFixed(1)}s`;
	if (ms < 60_000) return `${(ms / 1000).toFixed(1)}s`;
	const secs = Math.floor(ms / 1000);
	return `${Math.floor(secs / 60)}m ${secs % 60}s`;
}

function formatRunbookLocalTime(iso: string): string {
	if (!iso?.trim()) return "—";
	const d = new Date(iso);
	if (Number.isNaN(d.getTime())) return iso;
	const pad = (n: number) => String(n).padStart(2, "0");
	return `${d.getFullYear()}/${pad(d.getMonth() + 1)}/${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

const runbookConfirmStack = new RunbookConfirmStack();

function RunbookCard({
	view,
	call,
	sessionId,
	entryId,
	runbookExecutions,
	onRunbookExecution,
	freshEnter,
	onAnimationEnd,
	format,
}: {
	view: Extract<SpecialToolView, { kind: "runbook" }>;
	call: SpecialToolCall;
	sessionId?: string;
	entryId?: string;
	runbookExecutions?: RunbookExecution[];
	onRunbookExecution?: (execution: RunbookExecution) => void;
	freshEnter: boolean;
	onAnimationEnd: () => void;
	format?: TranscriptFormat;
}) {
	const [busy, setBusy] = useState(false);
	const [feedback, setFeedback] = useState("");
	const [exportedDelivery, setExportedDelivery] = useState<typeof view.delivery>(undefined);
	const [confirmingOrder, setConfirmingOrder] = useState<number[]>([]);
	const [expandedMap, setExpandedMap] = useState<Record<number, boolean>>({});
	const [pendingStep, setPendingStep] = useState<Record<number, boolean>>({});
	const [nowMs, setNowMs] = useState(() => Date.now());
	const key = useRef<string | undefined>(undefined);
	const cardRef = useRef<HTMLElement | null>(null);
	const kbdItemRefs = useRef(new Map<string, HTMLElement>());
	const leftBtnRefs = useRef(new Map<number, HTMLButtonElement>());
	const playBtnRefs = useRef(new Map<number, HTMLButtonElement>());
	const kbdStyle = useKeyboardFocusStyle();
	const [kbdTarget, setKbdTarget] = useState<{
		id: string;
		tone: KeyboardFocusTone;
		rail: KeyboardRailPlacement;
	} | null>(null);
	const kbdActiveRef = useRef(false);
	kbdActiveRef.current = kbdTarget !== null;
	usePointerMutex(!format && kbdTarget !== null, () => setKbdTarget(null));

	const focusKbdControl = useCallback(
		(id: string, element: HTMLElement | undefined, tone: KeyboardFocusTone, rail: KeyboardRailPlacement) => {
			if (!element) return;
			kbdItemRefs.current.set(id, element);
			setKbdTarget({ id, tone, rail });
			element.focus();
		},
		[],
	);

	const delivery = view.delivery ?? exportedDelivery;
	const wasUiExported = !view.delivery && !!exportedDelivery;
	const callId = call.id;

	const confirmCard = useRef(Symbol()).current;
	const liveConfirmCard = useRef<symbol | undefined>(undefined);
	useEffect(() => {
		liveConfirmCard.current = confirmCard;
		return () => {
			liveConfirmCard.current = undefined;
			runbookConfirmStack.close(confirmCard);
		};
	}, [confirmCard]);
	// 匹配每条命令的最新执行记录（单一真值来源：session detail 的 runbookExecutions）
	const stepExecs = useMemo(() => {
		const matched = (runbookExecutions ?? []).filter((execution) =>
			runbookExecutionMatchesCard(execution, {
				entryId,
				toolCallId: callId,
				runbookId: view.runbookId,
				version: view.version,
			}),
		);
		return view.commands.map((_, idx) => {
			let serverLatest: RunbookExecution | undefined;
			for (const ex of matched) {
				if (ex.stepIndex === idx) {
					if (!serverLatest || ex.startedAt >= serverLatest.startedAt) serverLatest = ex;
				}
			}
			return serverLatest;
		});
	}, [runbookExecutions, entryId, callId, view.runbookId, view.version, view.commands]);

	const hasRunningStep = stepExecs.some((ex) => ex?.status === "running");

	// 运行中按 100ms 刷新本卡片计时（页面隐藏时暂停）
	useEffect(() => {
		if (!hasRunningStep || format) return;
		let timer: number | null = null;
		const start = () => {
			if (document.hidden) return;
			setNowMs(Date.now());
			if (timer === null) timer = window.setInterval(() => setNowMs(Date.now()), 100);
		};
		const stop = () => {
			if (timer !== null) {
				window.clearInterval(timer);
				timer = null;
			}
		};
		const onVis = () => {
			if (document.hidden) stop();
			else start();
		};
		start();
		document.addEventListener("visibilitychange", onVis);
		return () => {
			stop();
			document.removeEventListener("visibilitychange", onVis);
		};
	}, [hasRunningStep, format]);

	const openConfirm = useCallback(
		(stepIndex: number) => {
			runbookConfirmStack.open(confirmCard, stepIndex);
			setConfirmingOrder((prev) => [...prev.filter((idx) => idx !== stepIndex), stepIndex]);
		},
		[confirmCard],
	);

	const cancelConfirm = useCallback(
		(stepIndex: number, restoreFocus: boolean) => {
			runbookConfirmStack.close(confirmCard, stepIndex);
			setConfirmingOrder((prev) => prev.filter((idx) => idx !== stepIndex));
			if (restoreFocus) {
				const keepKbd = kbdActiveRef.current;
				requestAnimationFrame(() => {
					const playEl = playBtnRefs.current.get(stepIndex);
					if (playEl) {
						if (keepKbd) {
							kbdItemRefs.current.set(`right-${stepIndex}`, playEl);
							setKbdTarget({ id: `right-${stepIndex}`, tone: "neutral", rail: "bottom" });
						}
						playEl.focus();
					}
				});
			}
		},
		[confirmCard],
	);

	useEffect(() => {
		for (const step of confirmingOrder) {
			const status = stepExecs[step]?.status;
			if (status === "running" || status === "blocked" || !view.stepPolicies[step]?.executable) {
				cancelConfirm(step, false);
			}
		}
	}, [cancelConfirm, confirmingOrder, stepExecs, view.stepPolicies]);

	// 二次确认态按 Esc 仅取消栈顶确认并在 1 帧内将焦点交回该步的 play 按钮；让位给弹窗/浮层/输入法
	useEffect(() => {
		if (confirmingOrder.length === 0 || format) return;
		const onKeyDown = (event: KeyboardEvent) => {
			const topStepIdx = runbookConfirmStack.topStep(confirmCard);
			if (
				topStepIdx === undefined ||
				event.key !== "Escape" ||
				event.defaultPrevented ||
				event.isComposing ||
				event.keyCode === 229 ||
				event.altKey ||
				event.ctrlKey ||
				event.metaKey ||
				event.shiftKey ||
				hasOpenDismissiblePanel() ||
				document.querySelector(
					'.palette-scrim, .standby-scrim, .summary-scrim, dialog[open], .session-menu, .popover:not([data-exiting="true"]), .select__popover:not([data-exiting="true"]), [data-slot="popover-dialog"], [role="dialog"], [role="alertdialog"], [role="menu"]',
				)
			) {
				return;
			}
			event.preventDefault();
			event.stopImmediatePropagation();
			cancelConfirm(topStepIdx, true);
		};
		window.addEventListener("keydown", onKeyDown);
		return () => window.removeEventListener("keydown", onKeyDown);
	}, [confirmingOrder, format, cancelConfirm, confirmCard]);

	async function runStep(stepIndex: number, confirmed: boolean) {
		if (!sessionId || !entryId || pendingStep[stepIndex]) return;
		setPendingStep((prev) => ({ ...prev, [stepIndex]: true }));
		cancelConfirm(stepIndex, false);
		setFeedback("");
		try {
			const res = await apiJson<{ runId: string; status: string; execution?: RunbookExecution }>(
				sessionPath(sessionId, "/runbook/run"),
				{
					method: "POST",
					body: { entryId, toolCallId: callId, stepIndex, confirmed },
				},
			);
			if (res.execution) {
				const exec = res.execution;
				onRunbookExecution?.(exec);
				if (exec.status === "blocked" && liveConfirmCard.current === confirmCard) {
					setExpandedMap((prev) => ({ ...prev, [stepIndex]: true }));
				}
			}
		} catch (cause) {
			if (liveConfirmCard.current !== confirmCard) return;
			if (cause instanceof ApiFailure && cause.code === "confirmation_required") {
				openConfirm(stepIndex);
			} else if (cause instanceof ApiFailure) {
				setFeedback(cause.message);
			} else {
				setFeedback("发起运行失败，请检查服务端状态后重试。");
			}
		} finally {
			if (liveConfirmCard.current === confirmCard) {
				setPendingStep((prev) => ({ ...prev, [stepIndex]: false }));
			}
		}
	}

	async function cancelRun(runId: string) {
		if (!sessionId || !runId) return;
		setFeedback("");
		try {
			await apiJson(sessionPath(sessionId, "/runbook/cancel"), {
				method: "POST",
				body: { runId },
			});
		} catch (cause) {
			if (cause instanceof ApiFailure) setFeedback(cause.message);
			else setFeedback("中止请求未确认，请稍后观察状态。");
		}
	}

	async function openFile() {
		if (!sessionId || !entryId || busy) return;
		setBusy(true);
		setFeedback("");
		key.current ??= crypto.randomUUID();
		try {
			if (wasUiExported) {
				const res = await apiJson<{ launched?: boolean; launchError?: string }>(
					sessionPath(sessionId, "/runbook/export"),
					{
						method: "POST",
						body: { entryId, toolCallId: callId, open: true },
						idempotencyKey: key.current,
					},
				);
				setFeedback(
					res.launched === false ? (res.launchError ?? "无法启动记事本，请手动打开清单。") : "已发起打开",
				);
			} else {
				await apiJson(sessionPath(sessionId, "/runbook/open"), {
					method: "POST",
					body: { entryId, toolCallId: callId },
					idempotencyKey: key.current,
				});
				setFeedback("已发起打开");
			}
			key.current = undefined;
		} catch (cause) {
			if (cause instanceof ApiFailure && cause.code?.startsWith("runbook_")) {
				key.current = undefined;
				setFeedback(cause.message);
			} else if (cause instanceof ApiFailure && (cause.status === 400 || cause.status === 409)) {
				key.current = undefined;
				setFeedback("请核对清单和记事本。核对后可重新发起打开。");
			} else setFeedback("打开结果未确认。请核对记事本，再重试原请求。");
		} finally {
			setBusy(false);
		}
	}

	async function exportAndOpen() {
		if (!sessionId || !entryId || busy) return;
		setBusy(true);
		setFeedback("");
		key.current ??= crypto.randomUUID();
		try {
			const res = await apiJson<{
				launched?: boolean;
				launchError?: string;
				runbook?: { file?: string; name?: string; levelLabel?: string; items?: number };
			}>(sessionPath(sessionId, "/runbook/export"), {
				method: "POST",
				body: { entryId, toolCallId: callId, open: true },
				idempotencyKey: key.current,
			});
			if (res.runbook?.file) {
				setExportedDelivery({
					file: res.runbook.file,
					name: res.runbook.name ?? "命令清单.txt",
					level: res.runbook.levelLabel ?? view.level,
					count: typeof res.runbook.items === "number" ? res.runbook.items : view.count,
				});
			}
			setFeedback(
				res.launched === false
					? (res.launchError ?? "已导出清单，但无法启动记事本，可点击左下文件名重试。")
					: "已导出并打开",
			);
			key.current = undefined;
		} catch (cause) {
			if (cause instanceof ApiFailure && cause.code?.startsWith("runbook_")) {
				key.current = undefined;
				setFeedback(cause.message);
			} else if (cause instanceof ApiFailure && (cause.status === 400 || cause.status === 409)) {
				key.current = undefined;
				setFeedback("导出失败，请核对方案版本后重试。");
			} else setFeedback("导出结果未确认。请检查清单目录或重试。");
		} finally {
			setBusy(false);
		}
	}

	// 计算卡片顶栏状态摘要
	let runningCount = 0;
	let executedCount = 0;
	let failedCount = 0;
	let blockedCount = 0;
	for (let i = 0; i < view.commands.length; i++) {
		const ex = stepExecs[i];
		const staticBlocked = Boolean(view.stepPolicies[i]?.blockedReason);
		if (ex) {
			if (ex.status === "running") runningCount++;
			else if (ex.status === "succeeded") executedCount++;
			else if (ex.status === "blocked") blockedCount++;
			else {
				executedCount++;
				failedCount++;
			}
		} else if (staticBlocked) {
			blockedCount++;
		}
	}

	let headerStatus: SpecialStatus = view.status;
	let headerSummary = view.summary;
	let headerBlockedIcon = false;
	if (view.status === "error") {
		headerStatus = "error";
		headerSummary = "生成失败";
	} else if (view.status === "running" || view.status === "pending") {
		headerStatus = view.status;
		headerSummary = "生成中";
	} else if (view.status !== "success") {
		headerStatus = view.status;
		headerSummary = view.summary || "状态未确认";
	} else if (runningCount > 0) {
		headerStatus = "running";
		headerSummary = executedCount > 0 ? `已执行 ${executedCount} / ${view.commands.length}` : "运行中";
	} else if (blockedCount > 0 && executedCount === 0) {
		headerStatus = "error";
		headerSummary = `${blockedCount} 拦截`;
		headerBlockedIcon = true;
	} else if (executedCount > 0 || blockedCount > 0) {
		const parts: string[] = [];
		if (failedCount > 0 && executedCount === failedCount) {
			parts.push(`${failedCount} 失败`);
		} else if (executedCount > 0) {
			parts.push(`已执行 ${executedCount} / ${view.commands.length}`);
			if (failedCount > 0) parts.push(`${failedCount} 失败`);
		}
		if (blockedCount > 0) parts.push(`${blockedCount} 拦截`);
		if (failedCount > 0) {
			headerStatus = "error";
		} else if (blockedCount > 0) {
			headerStatus = "error";
			headerBlockedIcon = true;
		} else {
			headerStatus = "success";
		}
		headerSummary = parts.join(" · ");
	} else {
		headerStatus = "success";
		headerSummary = "已生成";
	}

	const modeText = format
		? null
		: !view.execAvailable
			? "当前环境无 PowerShell 5.1 · 仅支持复制"
			: !view.machineMatched
				? "历史设备清单 · 仅支持复制"
				: "点击右侧图标在管理员终端运行";

	const footerFileLabel = delivery
		? delivery.name?.trim() || delivery.file.split(/[/\\]/).pop() || "命令清单.txt"
		: "导出 .txt";

	return (
		<section
			ref={cardRef}
			className={`special-tool special-tool--runbook${format ? "" : " kbd-focus-scope"}`}
			data-state={headerStatus}
			data-fresh={freshEnter || undefined}
			data-tool-call-id={callId}
			data-kbd-active={!format && kbdTarget !== null ? "true" : undefined}
			onPointerDownCapture={() => {
				if (!format && kbdTarget !== null) setKbdTarget(null);
			}}
			onFocusCapture={(event) => {
				if (format) return;
				const target = event.target instanceof HTMLElement ? event.target : null;
				if (!target) return;
				const explicitId = target.dataset.rbKbdId;
				const kbdId =
					explicitId ?? (target.classList.contains("special-tool-detail-trigger") ? "footer-details" : null);
				if (!kbdId) return;
				kbdItemRefs.current.set(kbdId, target);
				if (target.matches(":focus-visible") || kbdActiveRef.current) {
					const tone = (target.dataset.rbKbdTone as KeyboardFocusTone | undefined) ?? "neutral";
					const rail =
						(target.dataset.rbKbdRail as KeyboardRailPlacement | undefined) ??
						(kbdId === "footer-details" ? "bottom" : "inside");
					setKbdTarget({ id: kbdId, tone, rail });
				}
			}}
			onBlurCapture={(event) => {
				if (format) return;
				if (!cardRef.current?.contains(event.relatedTarget as Node | null)) {
					setKbdTarget(null);
				}
			}}
			onAnimationEnd={(event) => {
				if (event.target === event.currentTarget) onAnimationEnd();
			}}
		>
			<RunningCorner active={view.status === "running" || view.status === "pending"} />
			<header className="special-tool-heading">
				<FileTerminal size={18} aria-hidden="true" />
				<h3>{view.title || "修复命令清单"}</h3>
				<output className="special-tool-status" key={`${headerStatus}-${headerSummary}`}>
					{headerBlockedIcon ? (
						<ShieldAlert size={12} className="special-tool-state special-tool-state--error" aria-hidden="true" />
					) : (
						<StateIcon status={headerStatus} />
					)}
					<span>{headerSummary}</span>
				</output>
			</header>
			{view.status === "success" && (
				<div className="special-tool-runbook-meta">
					<span>{riskTierPlainLabel(view.level)}</span>
					<span>{view.count ?? view.commands.length} 条命令</span>
					{modeText && <span>{modeText}</span>}
				</div>
			)}
			<ol className="special-tool-commands">
				{view.commands.map((command, index) => {
					const isPs = isPowerShell(command.shell);
					const policy = view.stepPolicies[index];
					const exec = stepExecs[index];
					const staticBlockedReason = policy?.blockedReason;
					const isConfirming =
						!format &&
						policy?.executable === true &&
						confirmingOrder.includes(index) &&
						exec?.status !== "running";

					let visualState: RunbookVisualState = "idle";
					if (exec?.status === "running") visualState = "running";
					else if (exec?.status === "blocked" || (!exec && staticBlockedReason)) visualState = "blocked";
					else if (isConfirming) visualState = "confirming";
					else if (exec?.status === "succeeded") visualState = "succeeded";
					else if (exec) visualState = "failed";

					const requiresConfirm =
						policy?.requiresConfirm ?? (view.level.toLowerCase() === "confirm" || view.level === "需确认");
					const canExecute =
						!format &&
						isPs &&
						view.status === "success" &&
						view.execAvailable &&
						view.machineMatched &&
						visualState !== "blocked" &&
						policy?.executable === true &&
						Boolean(sessionId && entryId);

					const isRunning = visualState === "running";
					const isBlocked = visualState === "blocked";
					const hasExecRecordOrStaticBlock = Boolean(exec) || Boolean(staticBlockedReason);
					const hasExecBlock = !isConfirming && hasExecRecordOrStaticBlock;
					const defaultExpanded =
						isBlocked || exec?.status === "failed" || exec?.status === "timed_out" || Boolean(format);
					const expanded = Boolean(format) || (expandedMap[index] ?? defaultExpanded);

					const execStatus = exec?.status ?? "blocked";
					let collapsedTitle = "PowerShell · 未通过安全审查";
					let expandedTitle = "PowerShell · 未通过安全审查";
					let rightMeta = "已拦截";
					if (execStatus === "running") {
						collapsedTitle = "PowerShell · 运行中";
						expandedTitle = "PowerShell · 运行中";
						rightMeta = exec ? formatRunbookDuration(exec.durationMs, exec.startedAt, true, nowMs) : "0.1s";
					} else if (execStatus === "succeeded") {
						const code = exec?.exitCode ?? 0;
						collapsedTitle = `PowerShell · 已完成 · 退出码 ${code}`;
						expandedTitle = "PowerShell · 已完成";
						rightMeta = exec ? formatRunbookDuration(exec.durationMs, exec.startedAt, false, nowMs) : "";
					} else if (execStatus === "timed_out") {
						collapsedTitle = "PowerShell · 执行超时";
						expandedTitle = "PowerShell · 执行超时";
						rightMeta = exec ? formatRunbookDuration(exec.durationMs, exec.startedAt, false, nowMs) : "";
					} else if (execStatus === "cancelled") {
						collapsedTitle = "PowerShell · 已中止";
						expandedTitle = "PowerShell · 已中止";
						rightMeta = exec ? formatRunbookDuration(exec.durationMs, exec.startedAt, false, nowMs) : "";
					} else if (execStatus === "failed") {
						const suffix = exec?.exitCode != null ? ` · 退出码 ${exec.exitCode}` : "";
						collapsedTitle = `PowerShell · 执行失败${suffix}`;
						expandedTitle = "PowerShell · 执行失败";
						rightMeta = exec ? formatRunbookDuration(exec.durationMs, exec.startedAt, false, nowMs) : "";
					}

					const execIcon = (size: number) =>
						execStatus === "running" ? (
							<LoaderCircle size={size} className="rb-exec-ico--running" aria-hidden="true" />
						) : execStatus === "succeeded" ? (
							<CircleCheck size={size} className="rb-exec-ico--succeeded" aria-hidden="true" />
						) : execStatus === "blocked" ? (
							<ShieldAlert size={size} className="rb-exec-ico--blocked" aria-hidden="true" />
						) : (
							<CircleX size={size} className="rb-exec-ico--failed" aria-hidden="true" />
						);

					const playTitle =
						isBlocked || staticBlockedReason
							? "未通过安全审查，已禁止运行"
							: !view.machineMatched
								? "历史设备清单，不支持在本机直接运行"
								: !view.execAvailable
									? "当前环境未检测到 Windows PowerShell 5.1"
									: requiresConfirm
										? "点击确认后运行"
										: "在管理员 PowerShell 5.1 中运行";

					const timeDisplay = exec ? formatRunbookLocalTime(exec.finishedAt || exec.startedAt) : "—";
					const reasonText = (exec ? exec.errorSummary : staticBlockedReason) ?? "";
					const statusNote = exec?.statusNote || "";

					return (
						<li key={`${index}-${command.command}`}>
							<div className="special-tool-command-heading">
								<strong>{command.summary || `步骤 ${index + 1}`}</strong>
								<small>{plainShellLabel(command.shell)}</small>
							</div>
							<div className="special-tool-command-line" data-step-state={visualState}>
								<code>{command.command}</code>
								{!format && (
									<div className="rb-cmd-actions">
										<RunbookStepLeftAction
											command={command.command}
											index={index}
											confirming={isConfirming}
											onCancel={() => cancelConfirm(index, true)}
											buttonRef={(el) => {
												if (el) {
													leftBtnRefs.current.set(index, el);
													kbdItemRefs.current.set(`left-${index}`, el);
												} else {
													leftBtnRefs.current.delete(index);
													kbdItemRefs.current.delete(`left-${index}`);
												}
											}}
											onArrowRight={() => {
												focusKbdControl(
													`right-${index}`,
													playBtnRefs.current.get(index),
													"accent",
													"bottom",
												);
											}}
										/>
										{isPs && (
											<button
												ref={(el) => {
													if (el) {
														playBtnRefs.current.set(index, el);
														kbdItemRefs.current.set(`right-${index}`, el);
													} else {
														playBtnRefs.current.delete(index);
														kbdItemRefs.current.delete(`right-${index}`);
													}
												}}
												type="button"
												data-rb-kbd-id={`right-${index}`}
												data-rb-kbd-tone={isConfirming ? "accent" : "neutral"}
												data-rb-kbd-rail="bottom"
												className={`btn-icon rb-action-btn ${
													isConfirming
														? "rb-action-btn--confirm"
														: isRunning
															? "rb-action-btn--stop"
															: "rb-action-btn--play"
												}`}
												aria-label={
													isConfirming ? "确认运行此命令" : isRunning ? "中止运行中的命令" : playTitle
												}
												title={isConfirming ? "确认运行" : isRunning ? "中止运行" : playTitle}
												disabled={
													Boolean(pendingStep[index]) ||
													(!isConfirming && !(isRunning && exec) && !canExecute)
												}
												onKeyDown={(event) => {
													if (
														isConfirming &&
														event.key === "ArrowLeft" &&
														!event.altKey &&
														!event.ctrlKey &&
														!event.metaKey
													) {
														event.preventDefault();
														focusKbdControl(
															`left-${index}`,
															leftBtnRefs.current.get(index),
															"neutral",
															"bottom",
														);
													}
												}}
												onClick={() => {
													if (isRunning && exec) void cancelRun(exec.runId);
													else if (isConfirming) void runStep(index, true);
													else if (requiresConfirm) openConfirm(index);
													else void runStep(index, false);
												}}
											>
												<IconSwap
													active={isConfirming || isRunning}
													size={16}
													idle={<Play size={16} aria-hidden="true" />}
													swapped={
														isRunning ? (
															<Square size={15} aria-hidden="true" />
														) : (
															<Check size={16} aria-hidden="true" />
														)
													}
												/>
											</button>
										)}
									</div>
								)}
							</div>
							{!format && (isConfirming || !hasExecRecordOrStaticBlock) && (
								<div className="rb-slot-wrap" data-open={isConfirming ? "true" : "false"}>
									<div className="rb-slot-inner">
										<div
											className="rb-confirm-row"
											role={isConfirming ? "alert" : undefined}
											aria-hidden={!isConfirming || undefined}
										>
											<CircleHelp size={14} aria-hidden="true" />
											<span>此命令有不可逆的影响，请确认是否选择运行</span>
										</div>
									</div>
								</div>
							)}
							{hasExecBlock &&
								(!expanded ? (
									<button
										ref={(el) => {
											if (el) kbdItemRefs.current.set(`exec-${index}`, el);
											else kbdItemRefs.current.delete(`exec-${index}`);
										}}
										type="button"
										className="rb-exec-collapsed"
										data-rb-kbd-id={`exec-${index}`}
										data-rb-kbd-rail="outside"
										aria-expanded={false}
										onClick={() => setExpandedMap((prev) => ({ ...prev, [index]: true }))}
									>
										<span className="rb-exec-collapsed-left">
											{execIcon(14)}
											<span>{collapsedTitle}</span>
										</span>
										<span className="rb-exec-collapsed-right">
											<span>{rightMeta}</span>
											<ChevronRight size={14} aria-hidden="true" />
										</span>
									</button>
								) : (
									<div className="rb-exec-expanded">
										<div className="rb-exec-rail-col">
											{execIcon(16)}
											<span className="rb-exec-rail" aria-hidden="true" />
										</div>
										<div className="rb-exec-body">
											{format ? (
												<div className="rb-exec-header rb-exec-header--static">
													<span>{expandedTitle}</span>
													<span className="rb-exec-collapsed-right">
														<span>{rightMeta}</span>
													</span>
												</div>
											) : (
												<button
													ref={(el) => {
														if (el) kbdItemRefs.current.set(`exec-${index}`, el);
														else kbdItemRefs.current.delete(`exec-${index}`);
													}}
													type="button"
													className="rb-exec-header"
													data-rb-kbd-id={`exec-${index}`}
													data-rb-kbd-rail="outside"
													aria-expanded={true}
													onClick={() => setExpandedMap((prev) => ({ ...prev, [index]: false }))}
												>
													<span>{expandedTitle}</span>
													<span className="rb-exec-collapsed-right">
														<span>{rightMeta}</span>
														<ChevronRight
															size={14}
															className="rb-exec-chev rb-exec-chev--open"
															aria-hidden="true"
														/>
													</span>
												</button>
											)}
											{(isBlocked || !isRunning) && (
												<div className="rb-exec-fields">
													{isBlocked ? (
														<>
															<div className="rb-exec-field">
																<span className="rb-exec-field-key">状态</span>
																<span className="rb-exec-field-val rb-exec-field-val--danger">
																	已拦截（未执行）
																</span>
															</div>
															<div className="rb-exec-field">
																<span className="rb-exec-field-key">时间</span>
																<span className="rb-exec-field-val">{timeDisplay}</span>
															</div>
														</>
													) : (
														<>
															{exec?.exitCode != null && (
																<div className="rb-exec-field">
																	<span className="rb-exec-field-key">退出码</span>
																	<span
																		className={`rb-exec-field-val ${
																			execStatus === "succeeded"
																				? "rb-exec-field-val--ok"
																				: "rb-exec-field-val--danger"
																		}`}
																	>
																		{exec.exitCode}
																	</span>
																</div>
															)}
															<div className="rb-exec-field">
																<span className="rb-exec-field-key">时间</span>
																<span className="rb-exec-field-val">{timeDisplay}</span>
															</div>
														</>
													)}
												</div>
											)}
											{reasonText && (
												<div className="rb-exec-notice rb-exec-notice--danger">
													{isBlocked ? (
														<ShieldAlert size={14} aria-hidden="true" />
													) : (
														<CircleX size={14} aria-hidden="true" />
													)}
													<span>{reasonText}</span>
												</div>
											)}
											{statusNote && (
												<div className="rb-exec-notice">
													<Info size={14} aria-hidden="true" />
													<span>{statusNote}</span>
												</div>
											)}
											{!isBlocked && exec?.output ? (
												<div className="rb-exec-output-wrap">
													{!format && (
														<div className="rb-exec-output-copy">
															<CopyButton
																value={exec.output}
																label={`复制第 ${index + 1} 条命令输出`}
																compact
															/>
														</div>
													)}
													<pre className={`rb-exec-output${format ? " rb-exec-output--export" : ""}`}>
														{exec.output}
													</pre>
												</div>
											) : (
												!isBlocked &&
												isRunning && (
													<pre className={`rb-exec-output${format ? " rb-exec-output--export" : ""}`}>
														等待终端输出…
													</pre>
												)
											)}
											{!isRunning && Boolean(exec) && (
												<div className="rb-exec-notice">
													<Info size={14} aria-hidden="true" />
													<span>
														{isBlocked
															? "拦截结果已写入下次对话上下文（不触发模型调用）。"
															: "结果已写入下次对话上下文（不触发模型调用）。"}
													</span>
												</div>
											)}
										</div>
									</div>
								))}
						</li>
					);
				})}
			</ol>
			<output className={feedback ? "special-tool-feedback" : "visually-hidden"}>{feedback}</output>
			{(view.status === "error" || view.status === "unknown" || view.status === "degraded") &&
				view.errors.length > 0 && (
					<p className="special-tool-result-error">
						<CircleAlert size={14} aria-hidden="true" />
						<span>{view.errors[0]}</span>
					</p>
				)}
			<footer className="special-tool-footer">
				{!format && view.status === "success" && (
					<button
						ref={(el) => {
							if (el) kbdItemRefs.current.set("footer-file", el);
							else kbdItemRefs.current.delete("footer-file");
						}}
						type="button"
						className="special-tool-footer-action"
						data-rb-kbd-id="footer-file"
						data-rb-kbd-tone="accent"
						data-rb-kbd-rail="bottom"
						disabled={!sessionId || !entryId || busy}
						onClick={() => void (delivery ? openFile() : exportAndOpen())}
					>
						<FileText size={14} aria-hidden="true" />
						<span>{busy ? (delivery ? "打开中" : "导出中") : footerFileLabel}</span>
						<ExternalLink size={12} aria-hidden="true" />
					</button>
				)}
				<ToolDetails view={view} call={call} format={format} />
			</footer>
			{!format && (
				<KbdFocusOverlay
					containerRef={cardRef}
					itemRefs={kbdItemRefs}
					targetId={kbdTarget?.id ?? null}
					style={kbdStyle}
					tone={kbdTarget?.tone ?? "neutral"}
					railPlacement={kbdTarget?.rail ?? "bottom"}
					bracketOutset={3}
				/>
			)}
		</section>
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
		return (
			<RunbookCard
				key={JSON.stringify([sessionId, entryId, call.id, format])}
				view={view}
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
