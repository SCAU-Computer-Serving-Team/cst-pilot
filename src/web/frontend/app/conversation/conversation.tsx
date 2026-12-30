import { Button } from "@heroui/react";
import { ArrowDown, Check, Copy, GitFork, LoaderCircle, RotateCcw, X } from "lucide-react";
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { matchToolResults } from "../cards/match-results";
import { collectDeprecatedRunbooks } from "../cards/special-tool-data";
import type { PendingBitLocker } from "../data/bitlocker-state";
import { formatAutoRetryBadge } from "../data/error-presenter";
import type { OutgoingMessage } from "../data/message-outbox";
import type { AutoRetryState, Message, RunbookExecution } from "../data/web-state";
import { IconSwap } from "../shell/icon-swap";
import { setSessionHardwareSampling } from "../shell/shader-gate";
import { useSmoothWheel } from "../shell/smooth-wheel";
import { ActionTooltip } from "../shell/tooltip-group";
import { useCopyFeedback } from "../shell/use-copy-feedback";
import { usePresenceExit } from "../shell/use-presence-exit";
import { useWorkspaceShell } from "../shell/workspace-shell-context";
import { AssistantContent } from "./assistant-content";
import {
	activeShownTurnIndex,
	activeTurnIndex,
	assistantErrors,
	formatDurationDecimal,
	formatLiveSeconds,
	groupTurns,
	isConversationMessage,
	splitTurn,
	type Turn,
	textOf,
} from "./conversation-parts";
import { canUnfollowScroll, remainingScrollBelow, shouldShowBackToBottom } from "./conversation-scroll";
import { SummaryEntry } from "./summary-entry";
import { useVirtualTurns } from "./use-virtual-turns";
import { type UserImagePart, UserMessage } from "./user-message";

const NO_OUTGOING: readonly OutgoingMessage[] = [];

function AssistantTurnImpl({
	id,
	turn,
	live,
	autoRetry,
	actionsDisabled,
	resultsByTurn,
	requests,
	runbookExecutions,
	deprecatedRunbooks,
	onRunbookExecution,
	locateEntryId,
	locateToolCallId,
	onFork,
	onRetryTurn,
	onNotice,
	onError,
}: {
	id: string;
	turn: Turn;
	live: boolean;
	autoRetry?: AutoRetryState | null;
	actionsDisabled: boolean;
	resultsByTurn: Map<string, Map<string, Message>>;
	requests: PendingBitLocker[];
	runbookExecutions?: RunbookExecution[];
	deprecatedRunbooks?: Record<string, string | undefined>;
	onRunbookExecution?: (execution: RunbookExecution) => void;
	locateEntryId?: string;
	locateToolCallId?: string;
	onFork: (entryId: string) => void;
	onRetryTurn?: (entryId: string, text: string, images: UserImagePart[]) => Promise<boolean>;
	onNotice?: (message: string) => void;
	onError: (text: string) => void;
}) {
	const last = turn.assistants.at(-1);
	// 完成时间由服务端随会话保存，刷新和切换页面沿用同一工作区间。
	const [now, setNow] = useState(() => Date.now());
	const { copied, copy } = useCopyFeedback({
		onCopied: () => onNotice?.("已复制回答"),
		onError: () => onError("无法复制，请检查浏览器权限。"),
	});
	const shell = useWorkspaceShell();
	const tooltipsDisabled = Boolean(shell?.appActive);
	const work = turn.assistants.map(({ message }) => message.work).filter((value) => value !== undefined);
	const observedStart = turn.user?.message.timestamp ?? work[0]?.startedAt ?? turn.assistants[0]?.message.timestamp;
	const [firstStart] = useState(() => observedStart ?? now);
	const startedAt = live ? firstStart : (observedStart ?? firstStart);
	const endedAt = work.length ? Math.max(...work.map((value) => value.endedAt)) : undefined;
	useEffect(() => {
		if (!live) return;
		let timer: number | null = null;
		const stop = () => {
			if (timer !== null) {
				window.clearTimeout(timer);
				timer = null;
			}
		};
		const schedule = () => {
			stop();
			if (document.hidden) return;
			const current = Date.now();
			setNow(current);
			const elapsedMs = Math.max(0, current - startedAt);
			const delay = 1000 - (elapsedMs % 1000);
			timer = window.setTimeout(schedule, Math.max(16, delay));
		};
		const onVisibility = () => {
			if (document.hidden) stop();
			else schedule();
		};
		schedule();
		document.addEventListener("visibilitychange", onVisibility);
		return () => {
			stop();
			document.removeEventListener("visibilitychange", onVisibility);
		};
	}, [live, startedAt]);
	const durationMs = live ? Math.max(0, now - startedAt) : Math.max((endedAt ?? startedAt) - startedAt, 0);
	const userEntryId = turn.user?.id;
	const userText = turn.user ? textOf(turn.user.message) : "";
	const userImages: UserImagePart[] =
		turn.user && Array.isArray(turn.user.message.content)
			? turn.user.message.content.filter((part): part is UserImagePart => part.type === "image")
			: [];
	const canRetry =
		!actionsDisabled && !!userEntryId && !!onRetryTurn && (Boolean(userText.trim()) || userImages.length > 0);
	const turnErrors = assistantErrors(turn, false);
	const { finalText } = splitTurn(turn.assistants);
	const isErrorTurn = !live && (last?.message.stopReason === "error" || (turnErrors.length > 0 && !finalText.trim()));
	const baseProcessLabel = live
		? `工作中 ${formatLiveSeconds(durationMs)}`
		: `已工作 ${formatDurationDecimal(durationMs)}`;
	const firstProcessLabel =
		live && autoRetry ? `${baseProcessLabel} · ${formatAutoRetryBadge(autoRetry)}` : baseProcessLabel;
	const settled = Boolean(last?.id && last.message.stopReason != null && last.message.stopReason !== "toolUse");
	return (
		<AssistantContent
			id={id}
			turn={turn}
			live={live}
			autoRetry={live ? autoRetry : null}
			nowMs={now}
			resultsByTurn={resultsByTurn}
			requests={requests}
			runbookExecutions={runbookExecutions}
			deprecatedRunbooks={deprecatedRunbooks}
			onRunbookExecution={onRunbookExecution}
			locateEntryId={locateEntryId}
			locateToolCallId={locateToolCallId}
			firstProcessLabel={firstProcessLabel}
			durationMs={durationMs}
		>
			{(live || settled) && (
				<div className="answer-actions" data-live-disabled={live ? "true" : undefined}>
					<ActionTooltip label={copied && !live ? "已复制" : "复制"} isDisabled={tooltipsDisabled || live}>
						<Button
							variant="ghost"
							isIconOnly
							className="btn-icon xs-24"
							isDisabled={live || !last?.id}
							data-copied={copied && !live ? true : undefined}
							aria-label={copied && !live ? "已复制回答" : "复制回答"}
							onPress={() => {
								if (!live && last) void copy(textOf(last.message));
							}}
						>
							<IconSwap
								active={copied && !live}
								size={14}
								idle={<Copy size={14} aria-hidden="true" />}
								swapped={<Check size={14} aria-hidden="true" />}
							/>
						</Button>
					</ActionTooltip>
					{!isErrorTurn && (
						<ActionTooltip label="从此处分支新会话" isDisabled={tooltipsDisabled || live}>
							<Button
								variant="ghost"
								isIconOnly
								className="btn-icon xs-24"
								isDisabled={live || actionsDisabled || !last?.id}
								aria-label="从此处分支新会话"
								onPress={() => {
									if (!live && last?.id) onFork(last.id);
								}}
							>
								<GitFork size={14} aria-hidden="true" />
							</Button>
						</ActionTooltip>
					)}
					<ActionTooltip label="重新生成" isDisabled={tooltipsDisabled || live}>
						<Button
							variant="ghost"
							isIconOnly
							className="btn-icon xs-24"
							isDisabled={live || !canRetry}
							aria-label="重新生成"
							onPress={() => {
								if (!live && userEntryId && onRetryTurn) void onRetryTurn(userEntryId, userText, userImages);
							}}
						>
							<RotateCcw size={14} aria-hidden="true" />
						</Button>
					</ActionTooltip>
					{!live && last && (
						<span className="answer-timestamp">
							{new Date(last.message.timestamp).toLocaleTimeString("zh-CN", {
								hour: "2-digit",
								minute: "2-digit",
							})}
						</span>
					)}
				</div>
			)}
		</AssistantContent>
	);
}
// 轮次按条目引用比较：流式刷新只替换正在生成的条目，历史轮次整体跳过重渲染（含 Markdown 重解析）。
const AssistantTurn = memo(
	AssistantTurnImpl,
	(prev, next) =>
		prev.live === next.live &&
		prev.autoRetry === next.autoRetry &&
		prev.actionsDisabled === next.actionsDisabled &&
		prev.id === next.id &&
		prev.resultsByTurn === next.resultsByTurn &&
		prev.requests === next.requests &&
		prev.runbookExecutions === next.runbookExecutions &&
		prev.deprecatedRunbooks === next.deprecatedRunbooks &&
		prev.onRunbookExecution === next.onRunbookExecution &&
		prev.locateEntryId === next.locateEntryId &&
		prev.locateToolCallId === next.locateToolCallId &&
		prev.onFork === next.onFork &&
		prev.onRetryTurn === next.onRetryTurn &&
		prev.onNotice === next.onNotice &&
		prev.onError === next.onError &&
		prev.turn.user === next.turn.user &&
		prev.turn.assistants.length === next.turn.assistants.length &&
		prev.turn.assistants.every((entry, index) => entry === next.turn.assistants[index]),
);

export type LocateRequest = {
	entryId: string;
	query: string;
	nonce: number;
};

export function Conversation({
	id,
	entries,
	streaming,
	requests,
	runbookExecutions,
	deprecatedRunbooks: snapshotDeprecatedRunbooks,
	onRunbookExecution,
	running,
	autoRetry = null,
	actionBusy = false,
	summarizing,
	compacting = false,
	locate = null,
	refresh,
	onCancelSummary,
	onFork,
	onRetryTurn,
	onNotice,
	outgoing = NO_OUTGOING,
}: {
	id: string;
	outgoing?: readonly OutgoingMessage[];
	entries: { id?: string; message: Message }[];
	streaming?: Message;
	requests: PendingBitLocker[];
	runbookExecutions?: RunbookExecution[];
	deprecatedRunbooks?: Record<string, string | null>;
	onRunbookExecution?: (execution: RunbookExecution) => void;
	running: boolean;
	autoRetry?: AutoRetryState | null;
	actionBusy?: boolean;
	summarizing: boolean;
	compacting?: boolean;
	locate?: LocateRequest | null;
	refresh: () => Promise<void>;
	onCancelSummary: () => Promise<void>;
	onFork: (entryId: string) => void;
	onRetryTurn?: (entryId: string, text: string, images: UserImagePart[]) => Promise<boolean>;
	onNotice?: (message: string) => void;
}) {
	const actionsDisabled = running || actionBusy;
	const scroll = useRef<HTMLDivElement>(null);
	const virtualTrackRef = useRef<HTMLDivElement>(null);
	const scrollCheckRaf = useRef<number | null>(null);
	const followingRef = useRef(true);
	const showBackToBottomRef = useRef(false);
	const lastScrollTopRef = useRef(0);
	const [following, setFollowing] = useState(true);
	const [showBackToBottom, setShowBackToBottom] = useState(false);
	const syncBackToBottom = useCallback((nextFollowing: boolean, el: HTMLElement | null) => {
		const scrollable = el ? canUnfollowScroll(el.scrollHeight, el.clientHeight) : false;
		const effectiveFollowing = scrollable ? nextFollowing : true;
		if (followingRef.current !== effectiveFollowing) {
			followingRef.current = effectiveFollowing;
			setFollowing(effectiveFollowing);
		}
		const remainingBelow = el ? remainingScrollBelow(el.scrollHeight, el.scrollTop, el.clientHeight) : 0;
		const nextShow = shouldShowBackToBottom(effectiveFollowing, remainingBelow);
		if (showBackToBottomRef.current !== nextShow) {
			showBackToBottomRef.current = nextShow;
			setShowBackToBottom(nextShow);
		}
	}, []);
	const updateFollowing = useCallback(
		(next: boolean) => {
			syncBackToBottom(next, scroll.current);
		},
		[syncBackToBottom],
	);
	const backToBottomPresence = usePresenceExit(showBackToBottom);
	const [error, setError] = useState("");
	const [visibleCount, setVisibleCount] = useState(80);
	const prependAnchor = useRef<{ key: string; top: number } | null>(null);
	const [mountedAt] = useState(() => Date.now());
	const resultsByTurn = useMemo(() => matchToolResults(entries), [entries]);
	const deprecatedRunbooks = useMemo(
		() => collectDeprecatedRunbooks(entries, snapshotDeprecatedRunbooks),
		[entries, snapshotDeprecatedRunbooks],
	);
	const history = useMemo(() => entries.filter(({ message }) => isConversationMessage(message)), [entries]);

	// 解析搜索命中定位：若命中工具输出，先映射回对应的 assistant toolCall 所在轮次。
	const locateResolved = useMemo(() => {
		if (!locate?.entryId) return null;
		let toolCallId: string | undefined;
		let targetHistoryIndex = history.findIndex((item) => item.id === locate.entryId);
		if (targetHistoryIndex < 0) {
			const rawTool = entries.find((item) => item.id === locate.entryId && item.message.role === "toolResult");
			if (rawTool?.message.toolCallId) {
				toolCallId = rawTool.message.toolCallId;
				targetHistoryIndex = history.findIndex(
					(item) =>
						item.message.role === "assistant" &&
						Array.isArray(item.message.content) &&
						item.message.content.some((part) => part.type === "toolCall" && part.id === toolCallId),
				);
			}
		}
		if (targetHistoryIndex < 0) return null;
		return {
			entryId: locate.entryId,
			query: locate.query,
			nonce: locate.nonce,
			toolCallId,
			targetHistoryIndex,
			targetEntryId: history[targetHistoryIndex]?.id,
		};
	}, [entries, history, locate]);

	const [activeLocate, setActiveLocate] = useState<{
		entryId: string;
		targetEntryId?: string;
		toolCallId?: string;
		query: string;
		nonce: number;
		fading: boolean;
	} | null>(null);
	const appliedLocateNonce = useRef<number | null>(null);

	// 目标在截断窗外时立即扩窗并暂停跟随底部。
	useEffect(() => {
		if (!locateResolved) return;
		const needed = history.length - locateResolved.targetHistoryIndex + 4;
		if (needed > visibleCount) {
			setVisibleCount(needed);
		}
		if (appliedLocateNonce.current !== locateResolved.nonce) {
			appliedLocateNonce.current = locateResolved.nonce;
			updateFollowing(false);
			setActiveLocate({
				entryId: locateResolved.entryId,
				targetEntryId: locateResolved.targetEntryId,
				toolCallId: locateResolved.toolCallId,
				query: locateResolved.query,
				nonce: locateResolved.nonce,
				fading: false,
			});
		}
	}, [history.length, locateResolved, updateFollowing, visibleCount]);

	const sliceStart = useMemo(() => {
		let start = Math.max(0, history.length - visibleCount);
		while (start > 0 && history[start]?.message.role === "assistant") start--;
		return start;
	}, [history, visibleCount]);
	const display = useMemo(() => {
		const shown = history.slice(sliceStart);
		if (!streaming) return shown;
		const active = shown.findIndex(
			({ message }) => message.role === "assistant" && message.timestamp === streaming.timestamp,
		);
		if (active >= 0) {
			const copy = shown.slice();
			copy[active] = { ...copy[active], message: streaming };
			return copy;
		}
		return [...shown, { message: streaming }];
	}, [history, sliceStart, streaming]);
	const turns = useMemo(() => groupTurns(display), [display]);
	const active = activeTurnIndex(turns, running);
	const hardwareSamplingActive = useMemo(() => {
		if (!running || active < 0) return false;
		const liveTurn = turns[active];
		if (!liveTurn) return false;
		for (const entry of liveTurn.assistants) {
			const content = entry.message.content;
			if (!Array.isArray(content)) continue;
			const key = entry.id ?? `stamp:${entry.message.timestamp}`;
			const matched = resultsByTurn.get(key);
			for (const part of content) {
				if (part.type !== "toolCall" || part.name !== "sys") continue;
				const scope = part.arguments?.scope;
				if (scope !== "gpu" && scope !== "sensor") continue;
				if (!part.execution?.result && !matched?.has(part.id)) return true;
			}
		}
		return false;
	}, [running, active, turns, resultsByTurn]);
	useEffect(() => {
		if (!id) return;
		setSessionHardwareSampling(id, hardwareSamplingActive);
	}, [id, hardwareSamplingActive]);
	const pendingTurns = useMemo(
		() => outgoing.filter((item) => !history.some(({ message }) => message.clientMessageId === item.id)),
		[history, outgoing],
	);
	const outgoingById = useMemo(() => new Map(pendingTurns.map((item) => [item.id, item])), [pendingTurns]);
	const shownActive = useMemo(
		() =>
			activeShownTurnIndex(
				turns,
				pendingTurns.map((item) => item.state),
				running,
			),
		[pendingTurns, running, turns],
	);
	const shownTurns: Turn[] = useMemo(
		() => [
			...turns,
			...pendingTurns.map((item) => ({
				user: {
					message: {
						role: "user" as const,
						content: item.text,
						timestamp: item.createdAt,
						clientMessageId: item.id,
					},
				},
				assistants: [],
			})),
		],
		[pendingTurns, turns],
	);
	const turnKeys = useMemo(
		() =>
			shownTurns.map(
				(turn, turnIndex) =>
					`turn-${turn.user?.message.clientMessageId ?? turn.user?.message.timestamp ?? turn.summary?.message.timestamp ?? turn.assistants[0]?.message.timestamp ?? turnIndex}`,
			),
		[shownTurns],
	);

	const locateMatchId = activeLocate?.targetEntryId ?? activeLocate?.entryId;
	const locatedTurnIndex = useMemo(() => {
		if (!locateMatchId) return -1;
		return shownTurns.findIndex(
			(turn) =>
				turn.summary?.id === locateMatchId ||
				turn.user?.id === locateMatchId ||
				turn.assistants.some((entry) => entry.id === locateMatchId),
		);
	}, [locateMatchId, shownTurns]);

	const virtualTurns = useVirtualTurns({
		containerRef: scroll,
		keys: turnKeys,
		gapPx: 24,
		followingRef,
		anchorKey: prependAnchor.current?.key,
		resetKey: id,
	});

	const smoothWheel = useSmoothWheel(scroll, {
		blurTargetRef: virtualTrackRef,
		onUserWheel: (deltaY) => {
			const el = scroll.current;
			if (deltaY < 0 && el && canUnfollowScroll(el.scrollHeight, el.clientHeight)) {
				syncBackToBottom(false, el);
			}
		},
		onUserInterrupt: (source, key) => {
			const el = scroll.current;
			if (
				source === "key" &&
				key &&
				["ArrowUp", "PageUp", "Home"].includes(key) &&
				el &&
				canUnfollowScroll(el.scrollHeight, el.clientHeight)
			) {
				syncBackToBottom(false, el);
			}
		},
		onSettle: (settledTop, maxScroll, lastDeltaY) => {
			lastScrollTopRef.current = settledTop;
			const el = scroll.current;
			const nextFollowing =
				maxScroll <= 1 || (lastDeltaY > 1 && maxScroll > 0.5 && maxScroll - settledTop <= 28)
					? true
					: followingRef.current;
			syncBackToBottom(nextFollowing, el);
		},
	});

	const activeLocateNonce = activeLocate?.nonce ?? null;
	const locatedTurnIndexRef = useRef(locatedTurnIndex);
	locatedTurnIndexRef.current = locatedTurnIndex;
	const virtualTurnsRef = useRef(virtualTurns);
	virtualTurnsRef.current = virtualTurns;
	// 定位高亮保持 1.3s，随后 500ms 平滑消退并恢复常态（共 1.8s）。
	useEffect(() => {
		if (activeLocateNonce === null) return;
		const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
		smoothWheel.cancel();
		let refineFrame = 0;
		const frame = requestAnimationFrame(() => {
			const container = scroll.current;
			const targetIdx = locatedTurnIndexRef.current;
			if (container && targetIdx >= 0) {
				const el = container.querySelector<HTMLElement>('[data-located-turn="true"]');
				if (!el) {
					const estTop = virtualTurnsRef.current.getEstimatedOffset(targetIdx);
					container.scrollTop = Math.max(0, estTop - container.clientHeight * 0.35);
					lastScrollTopRef.current = container.scrollTop;
					virtualTurnsRef.current.syncNow();
					refineFrame = requestAnimationFrame(() => {
						const mounted = container.querySelector<HTMLElement>('[data-located-turn="true"]');
						mounted?.scrollIntoView({ behavior: reducedMotion ? "auto" : "smooth", block: "center" });
					});
					return;
				}
				el.scrollIntoView({ behavior: reducedMotion ? "auto" : "smooth", block: "center" });
			}
		});
		const fadeTimer = window.setTimeout(() => {
			setActiveLocate((cur) => (cur && cur.nonce === activeLocateNonce ? { ...cur, fading: true } : cur));
		}, 1300);
		const clearTimer = window.setTimeout(() => {
			setActiveLocate((cur) => (cur && cur.nonce === activeLocateNonce ? null : cur));
		}, 1800);
		return () => {
			cancelAnimationFrame(frame);
			if (refineFrame) cancelAnimationFrame(refineFrame);
			window.clearTimeout(fadeTimer);
			window.clearTimeout(clearTimer);
		};
	}, [activeLocateNonce, smoothWheel]);

	function goToBottom() {
		smoothWheel.animateToBottom(() => {
			if (scroll.current) {
				lastScrollTopRef.current = scroll.current.scrollTop;
			}
			updateFollowing(true);
		});
	}

	useEffect(() => {
		return () => {
			if (scrollCheckRaf.current !== null) {
				cancelAnimationFrame(scrollCheckRaf.current);
				scrollCheckRaf.current = null;
			}
		};
	}, []);
	// biome-ignore lint/correctness/useExhaustiveDependencies: visibleCount 增载后同步补偿滚动位置
	useLayoutEffect(() => {
		const anchor = prependAnchor.current;
		const container = scroll.current;
		if (!anchor || !container) return;
		prependAnchor.current = null;
		const target = container.querySelector<HTMLElement>(`[data-turn-key="${CSS.escape(anchor.key)}"]`);
		if (!target) return;
		const delta = target.getBoundingClientRect().top - anchor.top;
		if (delta !== 0) {
			container.scrollTop += delta;
			lastScrollTopRef.current = container.scrollTop;
		}
		virtualTurns.syncNow(true);
	}, [visibleCount]);
	useEffect(() => {
		const el = scroll.current;
		if (!el || typeof ResizeObserver === "undefined") return;
		const observer = new ResizeObserver(() => {
			syncBackToBottom(followingRef.current, scroll.current);
		});
		observer.observe(el);
		if (virtualTrackRef.current) observer.observe(virtualTrackRef.current);
		return () => observer.disconnect();
	}, [syncBackToBottom]);
	// biome-ignore lint/correctness/useExhaustiveDependencies: entries 与 streaming 只作为滚动触发信号，不在 effect 体内读取
	useLayoutEffect(() => {
		const el = scroll.current;
		if (!el) return;
		if (following && followingRef.current) {
			el.scrollTo({ top: el.scrollHeight });
			lastScrollTopRef.current = el.scrollTop;
			virtualTurns.syncNow();
		}
		syncBackToBottom(followingRef.current, el);
	}, [entries, streaming, following, outgoing, virtualTurns.endIndex, syncBackToBottom]);
	const mountedSlice =
		virtualTurns.endIndex >= virtualTurns.startIndex
			? shownTurns.slice(virtualTurns.startIndex, virtualTurns.endIndex + 1)
			: [];
	return (
		<>
			<div
				className="conversation"
				ref={scroll}
				onScroll={() => {
					if (scrollCheckRaf.current !== null) return;
					scrollCheckRaf.current = requestAnimationFrame(() => {
						scrollCheckRaf.current = null;
						const el = scroll.current;
						if (!el) return;
						const prevTop = lastScrollTopRef.current;
						const curTop = el.scrollTop;
						lastScrollTopRef.current = curTop;
						if (smoothWheel.isAnimating()) {
							syncBackToBottom(followingRef.current, el);
							return;
						}
						const dist = remainingScrollBelow(el.scrollHeight, curTop, el.clientHeight);
						let nextFollowing = followingRef.current;
						if (!canUnfollowScroll(el.scrollHeight, el.clientHeight)) {
							nextFollowing = true;
						} else if (curTop < prevTop - 0.5 && dist >= 0.5) {
							nextFollowing = false;
						} else if (!nextFollowing && curTop > prevTop + 0.5 && dist <= 2) {
							nextFollowing = true;
						} else if (nextFollowing && dist >= 100) {
							nextFollowing = false;
						}
						syncBackToBottom(nextFollowing, el);
					});
				}}
			>
				{sliceStart > 0 && (
					<Button
						variant="ghost"
						className="btn-ghost show-earlier"
						onPress={() => {
							const container = scroll.current;
							if (container) {
								smoothWheel.cancel();
								const containerTop = container.getBoundingClientRect().top;
								const firstVisible = [...container.querySelectorAll<HTMLElement>("[data-turn-key]")].find(
									(node) => node.getBoundingClientRect().bottom > containerTop + 4,
								);
								if (firstVisible?.dataset.turnKey) {
									prependAnchor.current = {
										key: firstVisible.dataset.turnKey,
										top: firstVisible.getBoundingClientRect().top,
									};
								}
							}
							setVisibleCount((count) => count + 80);
							updateFollowing(false);
						}}
					>
						显示更早的消息（剩余 {sliceStart} 条）
					</Button>
				)}
				<div
					ref={virtualTrackRef}
					className="conversation-virtual-track"
					style={{
						paddingTop: virtualTurns.topSpacerPx > 0 ? virtualTurns.topSpacerPx : undefined,
						paddingBottom: virtualTurns.bottomSpacerPx > 0 ? virtualTurns.bottomSpacerPx : undefined,
					}}
				>
					{mountedSlice.map((turn, offsetIndex) => {
						const turnIndex = virtualTurns.startIndex + offsetIndex;
						const turnKey = turnKeys[turnIndex] ?? `turn-${turnIndex}`;
						if (turn.summary) {
							const isLocatedSummary = Boolean(locateMatchId && turn.summary.id === locateMatchId);
							return (
								<div
									className="turn-summary-wrap"
									key={turnKey}
									ref={(node) => virtualTurns.observeTurnNode(turnKey, node)}
									data-turn-key={turnKey}
									data-located-turn={isLocatedSummary ? "true" : undefined}
									data-locate-fading={isLocatedSummary && activeLocate?.fading ? "true" : undefined}
								>
									<SummaryEntry entry={turn.summary} forceOpen={isLocatedSummary} />
								</div>
							);
						}
						const live = turnIndex === shownActive;
						const isLocatedUser = Boolean(locateMatchId && turn.user?.id === locateMatchId);
						const isLocatedAssistant = Boolean(
							locateMatchId && turn.assistants.some((entry) => entry.id === locateMatchId),
						);
						const isLocatedTurn = isLocatedUser || isLocatedAssistant;
						return (
							<div
								className="turn"
								key={turnKey}
								ref={(node) => virtualTurns.observeTurnNode(turnKey, node)}
								data-turn-key={turnKey}
								data-located-turn={isLocatedTurn ? "true" : undefined}
								data-locate-fading={isLocatedTurn && activeLocate?.fading ? "true" : undefined}
							>
								{turn.user && (
									<UserMessage
										entryId={turn.user.id}
										message={turn.user.message}
										outgoing={outgoingById.get(turn.user.message.clientMessageId ?? "")}
										fresh={turn.user.message.timestamp >= mountedAt - 2000}
										running={running}
										submitDisabled={actionBusy}
										locateQuery={isLocatedUser ? activeLocate?.query : undefined}
										locateFading={isLocatedUser && Boolean(activeLocate?.fading)}
										onRetryTurn={onRetryTurn}
										onNotice={onNotice}
										onError={setError}
									/>
								)}
								{(turn.assistants.length > 0 || live) && (
									<AssistantTurn
										id={id}
										turn={turn}
										live={live}
										autoRetry={live ? autoRetry : null}
										actionsDisabled={actionsDisabled}
										resultsByTurn={resultsByTurn}
										requests={requests}
										runbookExecutions={runbookExecutions}
										deprecatedRunbooks={deprecatedRunbooks}
										onRunbookExecution={onRunbookExecution}
										locateEntryId={isLocatedAssistant ? activeLocate?.entryId : undefined}
										locateToolCallId={isLocatedAssistant ? activeLocate?.toolCallId : undefined}
										onFork={onFork}
										onRetryTurn={onRetryTurn}
										onNotice={onNotice}
										onError={setError}
									/>
								)}
							</div>
						);
					})}
				</div>
				{compacting && (
					<output className="summary-pending">
						<LoaderCircle
							size={16}
							className="tool-status-icon tool-status-icon--running summary-pending-spin"
							aria-hidden="true"
						/>
						<span className="t-shimmer" data-text="正在压缩上下文…">
							正在压缩上下文…
						</span>
					</output>
				)}
				{summarizing && (
					<output className="summary-pending">
						<LoaderCircle
							size={16}
							className="tool-status-icon tool-status-icon--running summary-pending-spin"
							aria-hidden="true"
						/>
						<span className="t-shimmer" data-text="正在总结所选分支…">
							正在总结所选分支…
						</span>
						<ActionTooltip label="取消总结">
							<Button
								variant="ghost"
								isIconOnly
								className="btn-icon sm-28 summary-cancel"
								aria-label="取消分支总结"
								onPress={() => void onCancelSummary()}
							>
								<X size={14} aria-hidden="true" />
							</Button>
						</ActionTooltip>
					</output>
				)}
				{error && (
					<p role="alert" className="message-error">
						{error}
						<Button
							variant="ghost"
							className="btn-ghost"
							onPress={() => {
								setError("");
								void refresh();
							}}
						>
							关闭
						</Button>
					</p>
				)}
			</div>
			{backToBottomPresence.mounted && (
				<Button
					ref={backToBottomPresence.surfaceRef}
					className="back-to-bottom"
					data-state={backToBottomPresence.state}
					data-hiding={backToBottomPresence.exiting || undefined}
					aria-hidden={backToBottomPresence.exiting || undefined}
					inert={backToBottomPresence.exiting || undefined}
					onPress={goToBottom}
				>
					<ArrowDown size={16} aria-hidden="true" />
					<span>回到底部</span>
				</Button>
			)}
		</>
	);
}
