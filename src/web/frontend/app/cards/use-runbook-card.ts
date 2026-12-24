import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { TranscriptFormat } from "../conversation/transcript-disclosure";
import { ApiFailure, apiJson, openPwshShell, sessionPath } from "../data/api";
import type { RunbookExecution } from "../data/web-state";
import {
	type KeyboardFocusTone,
	type KeyboardRailPlacement,
	useKeyboardFocusStyle,
	usePointerMutex,
} from "../shell/kbd-focus";
import { hasOpenDismissiblePanel } from "../shell/panel-dismiss";
import {
	canStartRunbookStep,
	RunbookConfirmStack,
	runbookExecutionMatchesCard,
	type SpecialToolCall,
	type SpecialToolView,
} from "./special-tool-data";

const runbookConfirmStack = new RunbookConfirmStack();

export function useRunbookCard({
	view,
	call,
	sessionId,
	entryId,
	runbookExecutions,
	onRunbookExecution,
	format,
}: {
	view: Extract<SpecialToolView, { kind: "runbook" }>;
	call: SpecialToolCall;
	sessionId?: string;
	entryId?: string;
	runbookExecutions?: RunbookExecution[];
	onRunbookExecution?: (execution: RunbookExecution) => void;
	format?: TranscriptFormat;
}) {
	const [busy, setBusy] = useState(false);
	const [shellBusy, setShellBusy] = useState(false);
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
	const deprecated = view.deprecated === true;
	const deprecatedRef = useRef(deprecated);
	deprecatedRef.current = deprecated;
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
	useEffect(() => {
		if (!deprecated) return;
		runbookConfirmStack.close(confirmCard);
		setConfirmingOrder([]);
		setKbdTarget((target) => (target && !kbdItemRefs.current.get(target.id)?.isConnected ? null : target));
	}, [deprecated, confirmCard]);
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
			if (deprecatedRef.current) return;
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
					if (!deprecatedRef.current && playEl?.isConnected) {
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
			if (status === "running" || status === "blocked" || !canStartRunbookStep(view, step)) {
				cancelConfirm(step, false);
			}
		}
	}, [cancelConfirm, confirmingOrder, stepExecs, view]);

	// 二次确认态按 Esc 仅取消栈顶确认并在 1 帧内将焦点交回该步的 play 按钮；让位给弹窗/浮层/输入法
	useEffect(() => {
		if (confirmingOrder.length === 0 || format || deprecated) return;
		const onKeyDown = (event: KeyboardEvent) => {
			const topStepIdx = runbookConfirmStack.topStep(confirmCard);
			if (
				topStepIdx === undefined ||
				deprecatedRef.current ||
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
	}, [confirmingOrder, format, deprecated, cancelConfirm, confirmCard]);

	async function runStep(stepIndex: number, confirmed: boolean) {
		if (!canStartRunbookStep(view, stepIndex) || !sessionId || !entryId || pendingStep[stepIndex]) return;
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
		if (deprecated || !sessionId || !runId) return;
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
		if (deprecated || !sessionId || !entryId || busy) return;
		setBusy(true);
		setFeedback("");
		key.current ??= crypto.randomUUID();
		try {
			await apiJson(sessionPath(sessionId, "/runbook/open"), {
				method: "POST",
				body: { entryId, toolCallId: callId },
				idempotencyKey: key.current,
			});
			setFeedback("已发起打开");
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
		if (deprecated || !sessionId || !entryId || busy) return;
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

	async function openShell() {
		if (shellBusy) return;
		setShellBusy(true);
		setFeedback("");
		try {
			const res = await openPwshShell();
			setFeedback(`已打开内置 PowerShell 终端（${res.elevated ? "管理员" : "普通权限"}）`);
		} catch (cause) {
			if (cause instanceof ApiFailure) setFeedback(cause.message);
			else setFeedback("无法打开内置 PowerShell 终端，请检查服务端状态后重试。");
		} finally {
			setShellBusy(false);
		}
	}

	return {
		busy,
		shellBusy,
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
		openShell,
	};
}
