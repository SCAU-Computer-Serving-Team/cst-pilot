import {
	Archive,
	Check,
	ChevronRight,
	CircleCheck,
	CircleHelp,
	CircleX,
	Copy,
	ExternalLink,
	FileTerminal,
	FileText,
	Info,
	LoaderCircle,
	Play,
	ShieldAlert,
	Square,
	TriangleAlert,
} from "lucide-react";
import { type ReactNode, type RefObject, useEffect, useRef } from "react";
import { RunningCorner, RunningLight } from "../conversation/running-light";
import type { TranscriptFormat } from "../conversation/transcript-disclosure";
import { type RunbookExecution, useServerElevated } from "../data/web-state";
import { KbdFocusOverlay, type KeyboardFocusTone, type KeyboardRailPlacement } from "../shell/kbd-focus";
import { ActionTooltip } from "../shell/tooltip-group";
import { useCopyFeedback } from "../shell/use-copy-feedback";
import { AnimatedCollapse } from "./animated-collapse";
import { CopyButton, StateIcon, ToolDetails } from "./special-tool-controls";
import {
	canStartRunbookStep,
	runbookShellLabel,
	type SpecialStatus,
	type SpecialToolCall,
	type SpecialToolView,
} from "./special-tool-data";
import { useRunbookCard } from "./use-runbook-card";

type RunbookVisualState = "idle" | "confirming" | "running" | "succeeded" | "failed" | "blocked";

function isPowerShell(shell: string): boolean {
	const lower = shell.trim().toLowerCase();
	return lower === "powershell" || lower === "pwsh";
}

function TriIconSwap<K extends string>({
	active,
	items,
}: {
	active: K;
	items: ReadonlyArray<{ key: K; icon: ReactNode }>;
}) {
	return (
		<span className="icon-swap" style={{ width: 16, height: 16 }} aria-hidden="true">
			{items.map(({ key, icon }) => (
				<span key={key} className="icon-swap-layer" data-shown={active === key}>
					{icon}
				</span>
			))}
		</span>
	);
}

function RunbookStepLeftAction({
	command,
	isPs,
	index,
	buttonRef,
}: {
	command: string;
	isPs: boolean;
	index: number;
	buttonRef?: (el: HTMLButtonElement | null) => void;
}) {
	const { status, copy } = useCopyFeedback();
	const copied = status === "copied";
	const label = copied
		? "已复制"
		: isPs
			? `复制第 ${index + 1} 条命令（仅兼容内置 Pwsh 7）`
			: `复制第 ${index + 1} 条命令`;
	return (
		<>
			<ActionTooltip label={label}>
				<button
					ref={buttonRef}
					type="button"
					className="btn-icon rb-action-btn special-tool-copy-btn"
					data-rb-kbd-id={`left-${index}`}
					data-rb-kbd-rail="bottom"
					aria-label={label}
					data-copied={copied || undefined}
					onClick={() => void copy(command)}
				>
					<TriIconSwap
						active={copied ? "copied" : "copy"}
						items={[
							{ key: "copy", icon: <Copy size={16} aria-hidden="true" /> },
							{ key: "copied", icon: <Check size={16} aria-hidden="true" /> },
						]}
					/>
				</button>
			</ActionTooltip>
			<output className={status === "error" ? "special-tool-copy-error" : "visually-hidden"}>
				{status === "copied" ? "已复制" : status === "error" ? "复制失败，请手动选择复制" : ""}
			</output>
		</>
	);
}

function riskTierPlainLabel(level: string): string {
	const trimmed = level.trim();
	const lower = trimmed.toLowerCase();
	if (lower === "safe" || lower === "安全") return "安全";
	if (lower === "low" || lower === "低风险" || lower === "较安全") return "较安全";
	if (lower === "confirm" || lower === "需确认" || lower === "需人工确认") return "需确认";
	return trimmed || "风险档未知";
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

function fluentOrbitWindow(phase: number): { head: number; span: number } {
	const p = ((phase % 1) + 1) % 1;
	const ease = (() => {
		const u = Math.max(0, Math.min(1, p));
		return u * u * (3 - 2 * u);
	})();
	const headLead = p + 0.14 * Math.sin(2 * Math.PI * p) + 0.08 * ease - 0.08 * p;
	const tailFollow = p - 0.14 - 0.06 * Math.cos(2 * Math.PI * p);
	const span = Math.max(0.13, Math.min(0.28, headLead - tailFollow));
	return { head: ((headLead % 1) + 1) % 1, span };
}

const orbitSlices = Array.from({ length: 18 }, (_, index) => ({
	index,
	opacity: (((index + 0.5) / 18) ** 1.8 * 0.92).toFixed(3),
}));

function RunbookOrbitBorder({ boxRef }: { boxRef: RefObject<HTMLDivElement | null> }) {
	const svgRef = useRef<SVGSVGElement | null>(null);

	useEffect(() => {
		const svg = svgRef.current;
		const box = boxRef.current;
		if (!svg || !box) return;

		const mq = window.matchMedia("(prefers-reduced-motion: reduce)");
		let phase = 0;
		let lastMs = performance.now();
		let frame: number | undefined;
		let timer: number | undefined;
		let visible = false;
		let disposed = false;
		let perim = 0;
		let topLen = 0;
		const glowRects = Array.from(svg.querySelectorAll("rect[data-glow]"));
		const trailRects = Array.from(svg.querySelectorAll("rect[data-trail]"));
		const canAnimate = () => !disposed && visible && !document.hidden && !mq.matches;
		const paint = () => {
			if (!perim) return;
			const { head, span } = fluentOrbitWindow(phase);
			const arcLen = Math.min(260, Math.min(perim * 0.45, Math.max(48, perim * span)));
			const headDist = topLen * 0.5 + head * perim;
			const glowLen = arcLen * 0.22;
			const glowStart = headDist - glowLen;
			const glowOffset = -(((glowStart % perim) + perim) % perim);
			const glowPattern = `${glowLen.toFixed(2)} ${perim.toFixed(2)}`;
			for (const rect of glowRects) {
				rect.setAttribute("stroke-dasharray", glowPattern);
				rect.setAttribute("stroke-dashoffset", glowOffset.toFixed(2));
			}
			const segLen = arcLen / trailRects.length + 0.8;
			const pattern = `${segLen.toFixed(2)} ${perim.toFixed(2)}`;
			for (const [index, rect] of trailRects.entries()) {
				const segStart = headDist - (1 - index / trailRects.length) * arcLen;
				const offset = -(((segStart % perim) + perim) % perim);
				rect.setAttribute("stroke-dasharray", pattern);
				rect.setAttribute("stroke-dashoffset", offset.toFixed(2));
			}
		};
		const resize = () => {
			const w = box.clientWidth + 2;
			const h = box.clientHeight + 2;
			if (w < 8 || h < 8) {
				perim = 0;
				topLen = 0;
				return;
			}
			const rw = Math.max(1, w - 1.5);
			const rh = Math.max(1, h - 1.5);
			const r = Math.max(0, Math.min(3.5, rw * 0.5, rh * 0.5));
			topLen = Math.max(0, rw - 2 * r);
			const sideLen = Math.max(0, rh - 2 * r);
			perim = 2 * topLen + 2 * sideLen + 2 * Math.PI * r;
			svg.setAttribute("viewBox", `0 0 ${w} ${h}`);
			const rwStr = String(rw);
			const rhStr = String(rh);
			for (const rect of [...glowRects, ...trailRects]) {
				rect.setAttribute("width", rwStr);
				rect.setAttribute("height", rhStr);
			}
			paint();
		};
		const stop = () => {
			if (frame !== undefined) cancelAnimationFrame(frame);
			if (timer !== undefined) window.clearTimeout(timer);
			frame = timer = undefined;
		};
		const schedule = () => {
			if (document.hasFocus()) frame = requestAnimationFrame(step);
			else timer = window.setTimeout(() => step(performance.now()), 80);
		};
		const step = (now: number) => {
			frame = timer = undefined;
			if (!canAnimate()) return;
			phase = (phase + Math.max(0, now - lastMs) / 1450) % 1;
			lastMs = now;
			paint();
			schedule();
		};
		const syncLoop = () => {
			stop();
			if (!canAnimate()) return;
			lastMs = performance.now();
			resize();
			schedule();
		};
		const io = new IntersectionObserver(([entry]) => {
			visible = entry?.isIntersecting === true;
			syncLoop();
		});
		const ro = new ResizeObserver(() => {
			if (canAnimate()) resize();
		});
		io.observe(box);
		ro.observe(box);
		window.addEventListener("focus", syncLoop);
		window.addEventListener("blur", syncLoop);
		document.addEventListener("visibilitychange", syncLoop);
		mq.addEventListener("change", syncLoop);
		syncLoop();

		return () => {
			disposed = true;
			stop();
			io.disconnect();
			ro.disconnect();
			window.removeEventListener("focus", syncLoop);
			window.removeEventListener("blur", syncLoop);
			document.removeEventListener("visibilitychange", syncLoop);
			mq.removeEventListener("change", syncLoop);
		};
	}, [boxRef]);

	return (
		<svg ref={svgRef} className="rb-orbit-svg" aria-hidden="true">
			<rect
				data-glow="true"
				x="0.75"
				y="0.75"
				rx="3.5"
				ry="3.5"
				strokeDasharray="0 1000"
				strokeLinecap="round"
				strokeWidth="5"
				stroke="var(--text-primary)"
				fill="none"
				opacity="0.08"
			/>
			<rect
				data-glow="true"
				x="0.75"
				y="0.75"
				rx="3.5"
				ry="3.5"
				strokeDasharray="0 1000"
				strokeLinecap="round"
				strokeWidth="3"
				stroke="var(--text-primary)"
				fill="none"
				opacity="0.18"
			/>
			{orbitSlices.map(({ index, opacity }) => (
				<rect
					key={index}
					data-trail="true"
					x="0.75"
					y="0.75"
					rx="3.5"
					ry="3.5"
					strokeDasharray="0 1000"
					strokeLinecap="round"
					strokeWidth="1.25"
					stroke="var(--text-primary)"
					fill="none"
					opacity={opacity}
				/>
			))}
		</svg>
	);
}

function RunbookCommandLine({
	command,
	stepState,
	runningOrbit,
	children,
}: {
	command: string;
	stepState: RunbookVisualState;
	runningOrbit: boolean;
	children?: React.ReactNode;
}) {
	const boxRef = useRef<HTMLDivElement | null>(null);
	return (
		<div ref={boxRef} className="special-tool-command-line" data-step-state={stepState}>
			{runningOrbit && <RunbookOrbitBorder boxRef={boxRef} />}
			<code>{command}</code>
			{children}
		</div>
	);
}

export function RunbookCard({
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
	const {
		busy,
		feedback,
		confirmingOrder,
		expandedMap,
		setExpandedMap,
		pendingStep,
		nowMs,
		cardRef,
		kbdItemRefs,
		leftBtnRefs,
		playBtnRefs,
		kbdStyle,
		kbdTarget,
		setKbdTarget,
		kbdActiveRef,
		focusKbdControl,
		delivery,
		callId,
		stepExecs,
		openConfirm,
		cancelConfirm,
		runStep,
		cancelRun,
		openFile,
		exportAndOpen,
	} = useRunbookCard({ view, call, sessionId, entryId, runbookExecutions, onRunbookExecution, format });
	const serverElevated = useServerElevated();
	const resolvedElevated = view.elevated ?? serverElevated;

	const isDeprecated = Boolean(view.deprecated);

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
	if (isDeprecated) {
		headerStatus = view.status;
		headerSummary = "已废弃";
	} else if (view.status === "error") {
		headerStatus = "error";
		headerSummary = "已安全拦截";
		headerBlockedIcon = true;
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

	const modeText =
		format || isDeprecated
			? null
			: view.execDisabled
				? "已禁用本机运行 · 仅支持复制"
				: view.legacyEngine
					? "历史 5.1 清单 · 请重新生成后运行"
					: !view.execAvailable
						? "内置 Pwsh 7 运行时不可用 · 仅支持复制"
						: !view.machineMatched
							? "历史设备清单 · 仅支持复制"
							: resolvedElevated === true
								? "点击右侧图标运行 · 内置 Pwsh 7 · 管理员"
								: resolvedElevated === false
									? "点击右侧图标运行 · 内置 Pwsh 7 · 普通权限"
									: "点击右侧图标运行 · 内置 Pwsh 7";

	const footerFileLabel = delivery
		? delivery.name?.trim() || delivery.file.split(/[/\\]/).pop() || "命令清单.txt"
		: "导出 .txt";

	return (
		<section
			ref={cardRef}
			className={`special-tool special-tool--runbook${format ? "" : " kbd-focus-scope"}`}
			data-state={headerStatus}
			data-deprecated={isDeprecated || undefined}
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
			<RunningCorner active={!format && !isDeprecated && (view.status === "running" || view.status === "pending")} />
			<header className="special-tool-heading">
				<FileTerminal size={18} aria-hidden="true" />
				<h3>{view.title || "修复命令清单"}</h3>
				<output
					className="special-tool-status"
					data-running-phase={
						headerStatus === "running" || headerStatus === "pending"
							? runningCount > 0
								? "step"
								: "card"
							: undefined
					}
					key={`${headerStatus}-${headerSummary}`}
				>
					{isDeprecated ? (
						<Archive size={12} className="special-tool-state rb-deprecated-state" aria-hidden="true" />
					) : headerBlockedIcon ? (
						<ShieldAlert size={12} className="special-tool-state special-tool-state--error" aria-hidden="true" />
					) : headerStatus === "running" || headerStatus === "pending" ? (
						<LoaderCircle
							size={12}
							className="special-tool-state special-tool-state--running"
							aria-hidden="true"
						/>
					) : (
						<StateIcon status={headerStatus} />
					)}
					<span>{headerSummary}</span>
				</output>
			</header>
			{view.status === "success" && (
				<div className="special-tool-runbook-meta">
					<span>{riskTierPlainLabel(view.level)}</span>
					<span>{view.commands.length} 条命令</span>
					{modeText && <span>{modeText}</span>}
				</div>
			)}
			<ol className="special-tool-commands">
				{view.commands.map((command, index) => {
					const isPs = isPowerShell(command.shell);
					const policy = view.stepPolicies[index];
					const exec = stepExecs[index];
					const staticBlockedReason = policy?.blockedReason;
					const allowed = !format && isPs && Boolean(sessionId && entryId) && canStartRunbookStep(view, index);
					const isConfirming =
						allowed &&
						confirmingOrder.includes(index) &&
						exec?.status !== "running" &&
						exec?.status !== "blocked";

					let visualState: RunbookVisualState = "idle";
					if (isDeprecated) visualState = "idle";
					else if (exec?.status === "running") visualState = "running";
					else if (exec?.status === "blocked" || (!exec && staticBlockedReason)) visualState = "blocked";
					else if (isConfirming) visualState = "confirming";
					else if (exec?.status === "succeeded") visualState = "succeeded";
					else if (exec) visualState = "failed";

					const requiresConfirm =
						policy?.requiresConfirm ?? (view.level.toLowerCase() === "confirm" || view.level === "需确认");
					const canExecute = allowed && visualState !== "blocked";

					const isRunning = !isDeprecated && visualState === "running";
					const isBlocked = !isDeprecated
						? visualState === "blocked"
						: exec?.status === "blocked" || (!exec && Boolean(staticBlockedReason));
					const hasExecRecordOrStaticBlock = Boolean(exec) || Boolean(staticBlockedReason);
					const hasExecBlock = !isConfirming && hasExecRecordOrStaticBlock;
					const defaultExpanded =
						isBlocked || exec?.status === "failed" || exec?.status === "timed_out" || Boolean(format);
					const expanded = Boolean(format) || (expandedMap[index] ?? defaultExpanded);

					const execStatus = exec?.status ?? "blocked";
					let collapsedTitle = "未通过安全审查";
					let expandedTitle = "未通过安全审查";
					let rightMeta = "已拦截";
					if (execStatus === "running") {
						collapsedTitle = "运行中";
						expandedTitle = "运行中";
						rightMeta = exec ? formatRunbookDuration(exec.durationMs, exec.startedAt, true, nowMs) : "0.1s";
					} else if (execStatus === "succeeded") {
						collapsedTitle = "已完成";
						expandedTitle = "已完成";
						rightMeta = exec ? formatRunbookDuration(exec.durationMs, exec.startedAt, false, nowMs) : "";
					} else if (execStatus === "timed_out") {
						collapsedTitle = "执行超时";
						expandedTitle = "执行超时";
						rightMeta = exec ? formatRunbookDuration(exec.durationMs, exec.startedAt, false, nowMs) : "";
					} else if (execStatus === "cancelled") {
						collapsedTitle = "已中止";
						expandedTitle = "已中止";
						rightMeta = exec ? formatRunbookDuration(exec.durationMs, exec.startedAt, false, nowMs) : "";
					} else if (execStatus === "failed") {
						const suffix = exec?.exitCode != null ? ` · 退出码 ${exec.exitCode}` : "";
						collapsedTitle = `执行失败${suffix}`;
						expandedTitle = "执行失败";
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
							: view.execDisabled
								? "已通过配置禁用命令清单运行"
								: view.legacyEngine
									? "历史 5.1 清单，请重新生成后再运行"
									: !view.machineMatched
										? "历史设备清单，不支持在本机直接运行"
										: !view.execAvailable
											? "内置 Pwsh 7 运行时不可用"
											: requiresConfirm
												? "点击确认后运行"
												: "运行（内置 Pwsh 7）";

					const timeDisplay = exec ? formatRunbookLocalTime(exec.finishedAt || exec.startedAt) : "—";
					const reasonText = (exec ? exec.errorSummary : staticBlockedReason) ?? "";
					const statusNote = exec?.statusNote || "";

					return (
						<li key={`${index}-${command.command}`}>
							<div className="special-tool-command-heading">
								<strong>{command.summary || `步骤 ${index + 1}`}</strong>
								<small>{runbookShellLabel(command.shell, view.legacyEngine)}</small>
							</div>
							<RunbookCommandLine
								command={command.command}
								stepState={visualState}
								runningOrbit={!format && !isDeprecated && isRunning}
							>
								{!format && (
									<div className="rb-cmd-actions">
										{isConfirming ? (
											<>
												<button
													ref={(el) => {
														if (el) {
															leftBtnRefs.current.set(index, el);
															kbdItemRefs.current.set(`confirm-cancel-${index}`, el);
														} else {
															leftBtnRefs.current.delete(index);
															kbdItemRefs.current.delete(`confirm-cancel-${index}`);
														}
													}}
													type="button"
													className="tier-1-btn-outline rb-confirm-btn cjk"
													data-rb-kbd-id={`confirm-cancel-${index}`}
													data-rb-kbd-tone="neutral"
													data-rb-kbd-rail="bottom"
													aria-label="取消确认"
													onKeyDown={(event) => {
														if (
															event.key === "ArrowRight" &&
															!event.altKey &&
															!event.ctrlKey &&
															!event.metaKey
														) {
															event.preventDefault();
															focusKbdControl(
																`confirm-run-${index}`,
																playBtnRefs.current.get(index),
																"accent",
																"bottom",
															);
														}
													}}
													onClick={() => cancelConfirm(index, true)}
												>
													取消
												</button>
												<button
													ref={(el) => {
														if (el) {
															playBtnRefs.current.set(index, el);
															kbdItemRefs.current.set(`confirm-run-${index}`, el);
														} else {
															playBtnRefs.current.delete(index);
															kbdItemRefs.current.delete(`confirm-run-${index}`);
														}
													}}
													type="button"
													className="tier-1-btn-danger solid-danger rb-confirm-btn rb-confirm-btn--run cjk"
													data-rb-kbd-id={`confirm-run-${index}`}
													data-rb-kbd-tone="accent"
													data-rb-kbd-rail="bottom"
													aria-label="确认运行此命令"
													disabled={Boolean(pendingStep[index])}
													onKeyDown={(event) => {
														if (
															event.key === "ArrowLeft" &&
															!event.altKey &&
															!event.ctrlKey &&
															!event.metaKey
														) {
															event.preventDefault();
															focusKbdControl(
																`confirm-cancel-${index}`,
																leftBtnRefs.current.get(index),
																"neutral",
																"bottom",
															);
														}
													}}
													onClick={() => void runStep(index, true)}
												>
													确认运行
												</button>
											</>
										) : (
											<>
												<RunbookStepLeftAction
													command={command.command}
													isPs={isPs && !view.legacyEngine}
													index={index}
													buttonRef={(el) => {
														if (el) {
															leftBtnRefs.current.set(index, el);
															kbdItemRefs.current.set(`left-${index}`, el);
														} else {
															leftBtnRefs.current.delete(index);
															kbdItemRefs.current.delete(`left-${index}`);
														}
													}}
												/>
												{isPs && !isDeprecated && (
													<ActionTooltip label={isRunning ? "中止运行" : playTitle}>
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
															data-rb-kbd-tone="neutral"
															data-rb-kbd-rail="bottom"
															className={`btn-icon rb-action-btn ${
																isRunning ? "rb-action-btn--stop" : "rb-action-btn--play"
															}`}
															aria-label={isRunning ? "中止运行中的命令" : playTitle}
															disabled={
																Boolean(pendingStep[index]) || (!(isRunning && exec) && !canExecute)
															}
															onClick={() => {
																if (isRunning && exec) void cancelRun(exec.runId);
																else if (requiresConfirm) openConfirm(index);
																else void runStep(index, false);
															}}
														>
															<TriIconSwap
																active={isRunning ? "stop" : "play"}
																items={[
																	{ key: "play", icon: <Play size={16} aria-hidden="true" /> },
																	{ key: "stop", icon: <Square size={14} aria-hidden="true" /> },
																]}
															/>
														</button>
													</ActionTooltip>
												)}
											</>
										)}
									</div>
								)}
							</RunbookCommandLine>
							{!format && !isDeprecated && (requiresConfirm || isConfirming) && (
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
							<AnimatedCollapse open={hasExecBlock} className="rb-exec-slot-collapse">
								<div className="rb-exec-section">
									{format ? (
										<div className="rb-exec-header rb-exec-header--static" data-open="true">
											<span className="rb-exec-left">
												<span className="rb-exec-ico">{execIcon(14)}</span>
												<span className="rb-exec-title">{expandedTitle}</span>
											</span>
											<span className="rb-exec-right">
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
											data-open={expanded ? "true" : "false"}
											aria-expanded={expanded}
											onClick={() => setExpandedMap((prev) => ({ ...prev, [index]: !expanded }))}
										>
											<span className="rb-exec-left">
												<span className="rb-exec-ico">{execIcon(14)}</span>
												<span className="rb-exec-title">
													{isRunning ? (
														<RunningLight active>
															{expanded ? expandedTitle : collapsedTitle}
														</RunningLight>
													) : expanded ? (
														expandedTitle
													) : (
														collapsedTitle
													)}
												</span>
											</span>
											<span className="rb-exec-right">
												<span>{rightMeta}</span>
												<span className="rb-exec-chev" aria-hidden="true">
													<ChevronRight size={14} />
												</span>
											</span>
										</button>
									)}
									<AnimatedCollapse open={expanded} className="rb-exec-collapse">
										<div className="rb-exec-detail-inner">
											<div className="rb-exec-rail-col">
												<span className="rb-exec-rail" aria-hidden="true" />
											</div>
											<div className="rb-exec-body">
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
																	size="sm-28"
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
									</AnimatedCollapse>
								</div>
							</AnimatedCollapse>
						</li>
					);
				})}
			</ol>
			<output className="visually-hidden">{feedback}</output>
			{view.errors.map((err, errIdx) => (
				<p
					className="special-tool-result-error"
					data-danger={view.status === "error" ? "true" : undefined}
					key={`${errIdx}-${err}`}
				>
					{view.status === "error" ? (
						<ShieldAlert size={14} aria-hidden="true" />
					) : (
						<TriangleAlert size={14} aria-hidden="true" />
					)}
					<span>{err}</span>
				</p>
			))}
			<footer className="special-tool-footer">
				{isDeprecated ? (
					<small className="rb-deprecated-reason" title={view.deprecatedReason}>
						<Archive size={14} aria-hidden="true" />
						<span>{view.deprecatedReason || "该清单已废弃"}</span>
					</small>
				) : (
					!format &&
					view.status === "success" && (
						<div className="special-tool-footer-actions">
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
						</div>
					)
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
