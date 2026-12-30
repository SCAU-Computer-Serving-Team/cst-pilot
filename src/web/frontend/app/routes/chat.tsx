import { Button, Popover } from "@heroui/react";
import {
	CheckCircle2,
	CircleAlert,
	EllipsisVertical,
	ExternalLink,
	FileDown,
	GitBranch,
	MessageSquare,
} from "lucide-react";
import {
	type KeyboardEvent as ReactKeyboardEvent,
	useCallback,
	useEffect,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { Link, useLocation, useNavigate, useParams, useSearchParams, useViewTransitionState } from "react-router";
import { Composer, type ComposerConfig } from "../composer/composer";
import {
	deleteOutboxImageMeta,
	releaseOutboxImagePreviews,
	setOutboxImageMeta,
	setOutboxImagePreviews,
} from "../composer/draft-images";
import { Conversation, type LocateRequest } from "../conversation/conversation";
import { conversationDelivery } from "../conversation/conversation-parts";
import { QuestionPanel } from "../conversation/question-panel";
import { QueuePanel } from "../conversation/queue-panel";
import { rewindAndResendUserTurn } from "../conversation/retry-user-turn";
import type { UserImagePart } from "../conversation/user-message";
import { apiJson, sessionPath } from "../data/api";
import type { PendingBitLocker } from "../data/bitlocker-state";
import { presentError } from "../data/error-presenter";
import { subscribeSessionEvents } from "../data/event-stream";
import { outgoingFor, useMessageOutbox } from "../data/use-message-outbox";
import {
	invalidateCachedSessionDetail,
	type SessionDetail,
	useSessionDetail,
	useSessionTitle,
} from "../data/web-state";
import { ErrorNotice } from "../shell/error-notice";
import { consumeFirstTurnHandoff } from "../shell/first-turn-transition";
import { KbdFocusOverlay, useKeyboardFocusStyle, usePointerMutex } from "../shell/kbd-focus";
import { readDurationMs } from "../shell/motion-tokens";
import { Notification } from "../shell/notification";
import { hasOpenDismissiblePanel, usePanelDismiss } from "../shell/panel-dismiss";
import { sampleSessions } from "../shell/sample-sessions";
import { displaySessionTitle } from "../shell/session-list";
import { SessionTitleMotion } from "../shell/session-title-motion";
import { SidebarHeaderToggle, useWorkspaceShell } from "../shell/workspace-shell-context";
import { branchSummaryChoice, type NavigateResult, summaryBody, summaryTagText } from "../tree/branch-summary";

const EMPTY_REQUESTS: PendingBitLocker[] = [];
const NOOP_FORK = () => {};

type ChatToast = {
	kind: "success" | "warning" | "danger";
	message: string;
	duration: number;
	key: number;
	actionLabel?: string;
	onAction?: () => void;
};

export default function Chat() {
	const { sessionId } = useParams();
	return <SessionChat key={sessionId} sessionId={sessionId} />;
}

function SessionChat({ sessionId }: { sessionId: string | undefined }) {
	const navigate = useNavigate();
	const [params] = useSearchParams();
	const example =
		params.get("preview") === "1" ? sampleSessions.find((session) => session.id === sessionId) : undefined;
	const {
		detail: loadedDetail,
		streaming,
		error,
		loadError,
		synchronized,
		refresh,
		recordRunbookExecution,
	} = useSessionDetail(example ? undefined : sessionId);
	const { outbox, records } = useMessageOutbox();
	const outgoing = useMemo(() => (example ? [] : outgoingFor(records, sessionId)), [records, sessionId, example]);
	const pendingDetail = useMemo<SessionDetail | undefined>(
		() =>
			sessionId
				? {
						id: sessionId,
						entries: [],
						messages: [],
						running: false,
						queue: { version: 0, paused: false, items: [] },
						ui: [],
					}
				: undefined,
		[sessionId],
	);
	const detail = loadedDetail ?? (outgoing.length ? pendingDetail : undefined);
	useEffect(() => {
		if (!loadedDetail || example) return;
		try {
			const messages = loadedDetail.entries.length
				? loadedDetail.entries.map(({ message }) => message)
				: loadedDetail.messages;
			const hasPendingContent = messages.some((message) => Boolean(message.contentPending));
			outbox.observe(
				loadedDetail.id,
				loadedDetail.queue.items,
				messages.flatMap((message) =>
					message.clientMessageId && !message.contentPending ? [message.clientMessageId] : [],
				),
				{ confirmedSnapshot: synchronized && !hasPendingContent },
			);
		} catch {
			/* 本地清理失败时保留备份，下一次同步重试。 */
		}
	}, [loadedDetail, example, outbox, synchronized]);
	// 共享分支、重新生成与普通提交操作锁，通过 ref 保持传给 Conversation 的回调引用稳定，流式期间不破坏历史轮次 memo。
	const turnActionBusyRef = useRef(false);
	const [turnActionBusy, setTurnActionBusy] = useState(false);
	const composerSubmittingRef = useRef(false);
	const [composerSubmitting, setComposerSubmitting] = useState(false);
	const handleComposerSubmittingChange = useCallback((submitting: boolean) => {
		composerSubmittingRef.current = submitting;
		setComposerSubmitting(submitting);
	}, []);
	const syncPending = !example && !synchronized;
	const syncPendingRef = useRef(syncPending);
	syncPendingRef.current = syncPending;
	const sessionMutationBusy = turnActionBusy || composerSubmitting || syncPending;
	const runningNow = Boolean(detail?.running || streaming);
	const runningRef = useRef(runningNow);
	runningRef.current = runningNow;
	const outgoingCountRef = useRef(outgoing.length);
	outgoingCountRef.current = outgoing.length;
	const loadedEntriesRef = useRef(loadedDetail?.entries);
	loadedEntriesRef.current = loadedDetail?.entries;
	const active = useRef(false);
	useLayoutEffect(() => {
		active.current = true;
		return () => {
			active.current = false;
		};
	}, []);
	const [messageMenuOpen, setMessageMenuOpen] = useState(false);
	const messageMenuTrigger = useRef<HTMLButtonElement>(null);
	const messageMenuRef = useRef<HTMLDivElement>(null);
	const messageMenuItemRefs = useRef<Map<string, HTMLElement>>(new Map());
	const kbdStyle = useKeyboardFocusStyle();
	const [messageMenuKbdActive, setMessageMenuKbdActive] = useState(false);
	const [messageMenuActiveId, setMessageMenuActiveId] = useState<string | null>(null);
	const clearMessageMenuKbd = useCallback(() => setMessageMenuKbdActive(false), []);
	usePointerMutex(messageMenuOpen && messageMenuKbdActive, clearMessageMenuKbd);
	const registerMessageMenuItem = useCallback(
		(id: string) => (node: HTMLElement | null) => {
			if (node) messageMenuItemRefs.current.set(id, node);
			else messageMenuItemRefs.current.delete(id);
		},
		[],
	);
	const shell = useWorkspaceShell();
	const appActiveRef = useRef(Boolean(shell?.appActive));
	appActiveRef.current = Boolean(shell?.appActive);
	usePanelDismiss(messageMenuOpen, () => setMessageMenuOpen(false), messageMenuTrigger, messageMenuTrigger);
	useEffect(() => {
		if (!messageMenuOpen) {
			setMessageMenuKbdActive(false);
			setMessageMenuActiveId(null);
		}
	}, [messageMenuOpen]);
	useEffect(() => {
		if (shell?.appActive) setMessageMenuOpen(false);
	}, [shell?.appActive]);
	function handleMessageMenuKeyDown(event: ReactKeyboardEvent<HTMLElement>) {
		if (event.nativeEvent.isComposing || event.keyCode === 229) return;
		if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
		const container = messageMenuRef.current;
		if (!container) return;
		const items = Array.from(
			container.querySelectorAll<HTMLElement>('[role="menuitem"]:not(:disabled):not([aria-disabled="true"])'),
		);
		if (!items.length) return;
		event.preventDefault();
		event.stopPropagation();
		const activeEl = document.activeElement as HTMLElement | null;
		const curIdx = activeEl ? items.indexOf(activeEl) : -1;
		let nextIdx = 0;
		if (event.key === "Home") nextIdx = 0;
		else if (event.key === "End") nextIdx = items.length - 1;
		else if (event.key === "ArrowDown") nextIdx = curIdx < 0 ? 0 : (curIdx + 1) % items.length;
		else nextIdx = curIdx <= 0 ? items.length - 1 : curIdx - 1;
		const nextItem = items[nextIdx];
		if (!nextItem) return;
		setMessageMenuKbdActive(true);
		setMessageMenuActiveId(nextItem.dataset.menuId ?? null);
		nextItem.focus({ preventScroll: true });
	}
	const [liveCompacting, setLiveCompacting] = useState<boolean | null>(null);
	const snapshotCompacting = Boolean((detail as { compacting?: boolean } | undefined)?.compacting);
	useEffect(() => {
		setLiveCompacting(null);
		if (!sessionId || example) return;
		const sub = subscribeSessionEvents(sessionId, (name, data) => {
			if (name === "reset" || name === "open") {
				setLiveCompacting(null);
				return;
			}
			if (name !== "session") return;
			try {
				const change = JSON.parse(data ?? "null");
				if (change?.type === "compaction_start") setLiveCompacting(true);
				else if (change?.type === "compaction_end") setLiveCompacting(false);
			} catch {
				/* 忽略无关事件 */
			}
		});
		return () => sub.close();
	}, [sessionId, example]);
	const compacting = liveCompacting ?? snapshotCompacting;
	const location = useLocation();
	const [toast, setToast] = useState<ChatToast | null>(null);
	const [locateRequest, setLocateRequest] = useState<LocateRequest | null>(null);
	const showToast = useCallback(
		(kind: ChatToast["kind"], message: string, duration = 2600, action?: { label: string; onPress: () => void }) => {
			setToast((current) => ({
				kind,
				message,
				duration,
				key: (current?.key ?? 0) + 1,
				actionLabel: action?.label,
				onAction: action?.onPress,
			}));
		},
		[],
	);
	const showSuccess = useCallback((message: string) => showToast("success", message, 2200), [showToast]);
	// 消费路由 state：分支成功提示、侧栏搜索命中定位、历史分支自动切换后的「返回原分支」提示。
	useEffect(() => {
		const state = location.state as {
			forkNotice?: boolean;
			locateEntryId?: string;
			locateQuery?: string;
			locateNonce?: number;
			historyBranch?: { previousLeafId: string; targetLeaf: string };
		} | null;
		if (!state) return;
		let consumed = false;
		if (state.forkNotice) {
			showToast("success", "已从当前节点分支新会话", 2600);
			consumed = true;
		}
		if (state.locateEntryId) {
			setLocateRequest({
				entryId: state.locateEntryId,
				query: state.locateQuery ?? "",
				nonce: state.locateNonce ?? Date.now(),
			});
			consumed = true;
		}
		if (state.historyBranch?.previousLeafId && state.historyBranch.targetLeaf && sessionId) {
			const { previousLeafId, targetLeaf } = state.historyBranch;
			showToast("success", "已切换至历史分支", 5000, {
				label: "返回原分支",
				onPress: () => {
					setToast(null);
					void apiJson(sessionPath(sessionId, "/tree/navigate"), {
						method: "POST",
						body: { entryId: previousLeafId, expectedLeafId: targetLeaf },
					})
						.then(() => {
							invalidateCachedSessionDetail(sessionId);
							return refresh();
						})
						.then(() => showSuccess("已返回原分支"))
						.catch((cause) =>
							showToast("danger", cause instanceof Error ? cause.message : "返回原分支失败", 4000),
						);
				},
			});
			consumed = true;
		}
		if (consumed) {
			navigate(location.pathname + location.search, { replace: true, state: null });
		}
	}, [location.pathname, location.search, location.state, navigate, refresh, sessionId, showSuccess, showToast]);
	const transitioning = useViewTransitionState(location.pathname);
	const entrance = useRef<{ id: string; snapshot: boolean } | null>(null);
	if (entrance.current?.id !== sessionId) entrance.current = null;
	if (detail && entrance.current?.id !== detail.id) {
		const captured = document
			.getAnimations()
			.some(
				(animation) =>
					animation.effect instanceof KeyframeEffect &&
					animation.effect.pseudoElement?.startsWith("::view-transition-"),
			);
		entrance.current = { id: detail.id, snapshot: transitioning && !captured };
	}
	const composerAreaRef = useRef<HTMLDivElement>(null);
	const [firstTurnEntering, setFirstTurnEntering] = useState(false);
	useLayoutEffect(() => {
		const handoff = consumeFirstTurnHandoff(sessionId);
		const area = composerAreaRef.current;
		if (!handoff || !area) return;
		const endRect = area.getBoundingClientRect();
		const dy = handoff.composerTop - endRect.top;
		const startWidth = Math.min(handoff.composerWidth, endRect.width);
		if (Math.abs(dy) < 2 && Math.abs(endRect.width - startWidth) < 2) return;

		setFirstTurnEntering(true);
		area.style.transition = "none";
		area.style.maxWidth = `${startWidth.toFixed(2)}px`;
		area.style.transform = `translate3d(0, ${dy.toFixed(2)}px, 0)`;
		area.style.zIndex = "4";
		area.style.willChange = "transform, max-width";
		void area.offsetHeight;

		const flipMs = readDurationMs(document.documentElement, "--flip-move", 250);
		area.style.transition = `transform ${flipMs}ms var(--ease-in-out), max-width ${flipMs}ms var(--ease-in-out)`;
		area.style.maxWidth = `${endRect.width.toFixed(2)}px`;
		area.style.transform = "translate3d(0, 0, 0)";

		let cleaned = false;
		const cleanup = () => {
			if (cleaned) return;
			cleaned = true;
			area.style.removeProperty("transition");
			area.style.removeProperty("max-width");
			area.style.removeProperty("transform");
			area.style.removeProperty("z-index");
			area.style.removeProperty("will-change");
			setFirstTurnEntering(false);
		};
		const onEnd = (ev: TransitionEvent) => {
			if (ev.target === area && (ev.propertyName === "transform" || ev.propertyName === "max-width")) {
				cleanup();
			}
		};
		area.addEventListener("transitionend", onEnd);
		const fallback = window.setTimeout(cleanup, Math.max(280, flipMs + 50));
		return () => {
			area.removeEventListener("transitionend", onEnd);
			window.clearTimeout(fallback);
			cleanup();
		};
	}, [sessionId]);
	const [linearEntering, setLinearEntering] = useState(true);
	const entranceId = detail?.id;
	useEffect(() => {
		if (!entranceId) return;
		const duration = readDurationMs(document.documentElement, "--fast", 150);
		const timer = window.setTimeout(() => setLinearEntering(false), duration);
		return () => window.clearTimeout(timer);
	}, [entranceId]);
	const rawTitle = useSessionTitle(sessionId, example?.title ?? "会话", !example);
	const optimisticTitle = !example && sessionId ? shell?.aiRenameOptimisticTitles.get(sessionId) : undefined;
	const title = displaySessionTitle(optimisticTitle ?? rawTitle);
	const isAiRenaming = Boolean(!example && sessionId && shell?.aiRenamingIds.has(sessionId));
	const aiRenameReveal = !example && sessionId ? shell?.aiRenameReveals.get(sessionId) : undefined;
	const clearAiRenameReveal = useCallback(() => {
		if (sessionId) shell?.clearAiRenameReveal(sessionId);
	}, [shell, sessionId]);
	const [summarizing, setSummarizing] = useState(false);
	const startedSummary = useRef("");
	const choice = useMemo(() => (example ? undefined : branchSummaryChoice(params)), [example, params]);
	const summaryRoute = useRef(location.key);
	useLayoutEffect(() => {
		summaryRoute.current = location.key;
	}, [location.key]);
	const clearChoice = useCallback(() => {
		if (!sessionId || !active.current || appActiveRef.current || summaryRoute.current !== location.key) return false;
		navigate(`/s/${encodeURIComponent(sessionId)}`, { replace: true });
		return true;
	}, [navigate, sessionId, location.key]);
	const runSummary = useCallback(
		async (entryId: string, customInstructions?: string) => {
			if (!sessionId) return false;
			setSummarizing(true);
			try {
				const result = await apiJson<NavigateResult>(sessionPath(sessionId, "/tree/navigate"), {
					method: "POST",
					idempotencyKey: crypto.randomUUID(),
					body: summaryBody(entryId, customInstructions),
				});
				if (result.cancelled) showToast("warning", "已取消分支总结，会话位置没有变化。", 3500);
				return !result.cancelled;
			} catch (cause) {
				showToast("danger", cause instanceof Error ? cause.message : "分支总结未完成", 4500);
				return false;
			} finally {
				setSummarizing(false);
				await refresh();
			}
		},
		[sessionId, refresh, showToast],
	);
	// 选「总结」时树页只留下地址参数，真正的导航请求在这里发起：叶指针未动之前，那段分支还在。
	useEffect(() => {
		if (choice?.mode !== "summarize" || startedSummary.current === choice.entryId) return;
		startedSummary.current = choice.entryId;
		void (async () => {
			await runSummary(choice.entryId);
			clearChoice();
		})();
	}, [choice, runSummary, clearChoice]);
	async function cancelSummary() {
		if (!sessionId) return;
		try {
			await apiJson(sessionPath(sessionId, "/tree/abort"), { method: "POST" });
		} catch {
			/* 总结可能刚好结束，不是错误 */
		}
	}
	// 依赖 detail 而非每次渲染新建：流式 tick 间 entries 引用稳定，下游 memo 才能跳过历史轮次。
	const entries = useMemo(
		() => (detail ? (detail.entries?.length ? detail.entries : detail.messages.map((message) => ({ message }))) : []),
		[detail],
	);
	const queue = detail?.queue;
	const delivery = useMemo(() => {
		const committedIds = new Set(
			entries.flatMap(({ message }) => (message.clientMessageId ? [message.clientMessageId] : [])),
		);
		return conversationDelivery(outgoing, queue?.items ?? [], runningNow, queue?.paused ?? false, committedIds);
	}, [entries, outgoing, queue, runningNow]);
	const queued = delivery.queueItems.some((item) => item.status === "pending");
	async function send(text: string, config: ComposerConfig) {
		if (!sessionId || syncPendingRef.current) throw new Error("会话尚未就绪");
		if (turnActionBusyRef.current) throw new Error("正在切换分支，请稍后重试");
		const { messageId, imageMetas, imagePreviews, ...payload } = config;
		if (imageMetas) setOutboxImageMeta(messageId, imageMetas);
		if (imagePreviews?.length) setOutboxImagePreviews(messageId, imagePreviews);
		try {
			outbox.enqueue({ ...payload, id: messageId, sessionId, text });
		} catch (error) {
			deleteOutboxImageMeta(messageId);
			releaseOutboxImagePreviews(messageId);
			throw error;
		}
	}
	const stop = useCallback(async () => {
		if (!sessionId) return;
		await apiJson(sessionPath(sessionId, "/abort"), { method: "POST" });
		await refresh();
	}, [refresh, sessionId]);
	// 级联 Esc 第 5 级：生成期间即使焦点在排队栏、底栏或消息流中，按 Esc 也能停止流式输出。
	useEffect(() => {
		if (example || !runningNow || shell?.appActive || shell?.overlay) return;
		const onEscape = (event: KeyboardEvent) => {
			if (
				event.key !== "Escape" ||
				event.defaultPrevented ||
				event.isComposing ||
				event.keyCode === 229 ||
				hasOpenDismissiblePanel() ||
				document.querySelector(
					'.palette-scrim, .standby-scrim, .summary-scrim, dialog[open], .session-menu, .popover:not([data-exiting="true"]), .select__popover:not([data-exiting="true"]), [data-slot="popover-dialog"], [role="dialog"], [role="alertdialog"], [role="menu"]',
				)
			) {
				return;
			}
			const active = document.activeElement;
			if (
				active instanceof HTMLElement &&
				active.closest(".composer-input, .user-edit-input, .user-bubble--editing")
			)
				return;
			event.preventDefault();
			void stop();
		};
		window.addEventListener("keydown", onEscape);
		return () => window.removeEventListener("keydown", onEscape);
	}, [example, runningNow, shell?.appActive, shell?.overlay, stop]);
	async function command(name: "compact", text: string) {
		if (!sessionId || syncPendingRef.current) throw new Error("会话尚未就绪");
		if (name === "compact")
			await apiJson(sessionPath(sessionId, "/compact"), { method: "POST", body: { instructions: text } });
		await refresh();
	}
	const forkDirectly = useCallback(
		async (explicitEntryId?: string) => {
			if (!sessionId || syncPendingRef.current || turnActionBusyRef.current || composerSubmittingRef.current) return;
			if (runningRef.current) {
				showToast("warning", "请等待当前回复完成后再分支新会话。", 3200);
				return;
			}
			const targetEntryId =
				explicitEntryId ??
				[...(loadedEntriesRef.current ?? [])]
					.reverse()
					.find(
						(entry) =>
							entry.id &&
							entry.message.role === "assistant" &&
							entry.message.stopReason != null &&
							entry.message.stopReason !== "toolUse",
					)?.id;
			if (!targetEntryId) {
				showToast("warning", "当前会话尚无可用于分支的已完成回复。", 3200);
				return;
			}
			turnActionBusyRef.current = true;
			setTurnActionBusy(true);
			try {
				const created = await apiJson<{ id: string }>(sessionPath(sessionId, "/fork"), {
					method: "POST",
					body: { entryId: targetEntryId },
				});
				if (!created?.id) throw new Error("后台未返回新会话 ID。");
				if (active.current && !appActiveRef.current)
					navigate(`/s/${encodeURIComponent(created.id)}`, { state: { forkNotice: true } });
			} catch (cause) {
				if (active.current)
					showToast("danger", cause instanceof Error ? cause.message : "分支会话失败，请重试", 4500);
			} finally {
				turnActionBusyRef.current = false;
				if (active.current) setTurnActionBusy(false);
			}
		},
		[sessionId, navigate, showToast],
	);
	const handleConversationFork = useCallback(
		(entryId: string) => {
			void forkDirectly(entryId);
		},
		[forkDirectly],
	);
	// 修改用户消息或重新生成回复（对齐桌面端 retry_user_turn 与 PaRHN）：先校验发件箱可写，再定位节点并确保重发入箱。
	const retryUserTurn = useCallback(
		async (userEntryId: string, nextText: string, userImages: UserImagePart[]): Promise<boolean> => {
			if (
				!sessionId ||
				example ||
				syncPendingRef.current ||
				turnActionBusyRef.current ||
				composerSubmittingRef.current
			)
				return false;
			if (runningRef.current) {
				showToast("warning", "请等待当前回复完成后再重新生成。", 3200);
				return false;
			}
			if (outgoingCountRef.current > 0) {
				showToast("warning", "请先等待待发送消息完成或处理后再重新生成。", 3200);
				return false;
			}
			if (!nextText.trim() && userImages.length === 0) return false;
			turnActionBusyRef.current = true;
			setTurnActionBusy(true);
			try {
				const resent = await rewindAndResendUserTurn(sessionId, userEntryId, nextText, userImages, outbox);
				if (resent && active.current) void refresh().catch(() => {});
				return resent;
			} catch (cause) {
				if (active.current)
					showToast("danger", cause instanceof Error ? cause.message : "重新生成失败，请重试", 4500);
				return false;
			} finally {
				turnActionBusyRef.current = false;
				if (active.current) setTurnActionBusy(false);
			}
		},
		[sessionId, example, refresh, outbox, showToast],
	);
	return (
		<main className="chat-main" data-first-turn-enter={firstTurnEntering ? "true" : undefined}>
			{toast && (
				<Notification
					className="chat-toast"
					label={toast.message}
					kind={toast.kind}
					duration={toast.duration}
					lifetimeKey={toast.key}
					onDismiss={() => setToast(null)}
				>
					{toast.kind === "success" ? (
						<CheckCircle2 size={16} aria-hidden="true" />
					) : (
						<CircleAlert size={16} aria-hidden="true" />
					)}
					<span className="notification-message">{toast.message}</span>
					{toast.actionLabel && toast.onAction && (
						<button type="button" className="notification-action-btn" onClick={toast.onAction}>
							{toast.actionLabel}
						</button>
					)}
				</Notification>
			)}
			<header className="chat-header">
				<SidebarHeaderToggle />
				<MessageSquare size={16} aria-hidden="true" />
				<h1 className="chat-title" aria-busy={isAiRenaming || undefined}>
					<SessionTitleMotion
						title={title}
						renaming={isAiRenaming}
						reveal={aiRenameReveal}
						onRevealDone={clearAiRenameReveal}
					/>
				</h1>
				{example && <span className="preview-tag">设计预览 · 示例数据</span>}
				{!example && (
					<Popover isOpen={messageMenuOpen} onOpenChange={setMessageMenuOpen}>
						<Button
							ref={messageMenuTrigger}
							variant="ghost"
							isIconOnly
							className="btn-icon sm-28 chat-menu-trigger"
							aria-label="消息菜单"
							data-open={messageMenuOpen || undefined}
						>
							<EllipsisVertical size={16} aria-hidden="true" />
						</Button>
						<Popover.Content
							placement="bottom end"
							offset={6}
							className="tier-2-glass tier-2-menu chat-more-popover"
						>
							<Popover.Dialog aria-label="消息菜单" className="tier-2-menu-list">
								<div
									ref={messageMenuRef}
									role="menu"
									aria-label="消息菜单"
									className="tier-2-menu-list"
									data-kbd-active={messageMenuKbdActive ? "true" : undefined}
									onKeyDown={handleMessageMenuKeyDown}
								>
									<Link
										ref={registerMessageMenuItem("tree")}
										role="menuitem"
										data-menu-id="tree"
										className="menu-row"
										to={`/s/${sessionId}/tree`}
										viewTransition
										onFocus={() => setMessageMenuActiveId("tree")}
										onClick={() => setMessageMenuOpen(false)}
									>
										<GitBranch size={16} aria-hidden="true" />
										<span>分支树</span>
									</Link>
									<Link
										ref={registerMessageMenuItem("export")}
										role="menuitem"
										data-menu-id="export"
										className="menu-row"
										to={`/s/${sessionId}/export`}
										viewTransition
										onFocus={() => setMessageMenuActiveId("export")}
										onClick={() => setMessageMenuOpen(false)}
									>
										<FileDown size={16} aria-hidden="true" />
										<span>导出会话</span>
									</Link>
									<hr className="menu-sep" />
									<button
										ref={registerMessageMenuItem("share")}
										role="menuitem"
										data-menu-id="share"
										type="button"
										className="menu-row"
										disabled
										title="计划中"
									>
										<ExternalLink size={16} aria-hidden="true" />
										<span>分享</span>
									</button>
									<KbdFocusOverlay
										containerRef={messageMenuRef}
										itemRefs={messageMenuItemRefs}
										targetId={messageMenuOpen && messageMenuKbdActive ? messageMenuActiveId : null}
										style={kbdStyle}
										tone="neutral"
										railPlacement="inside"
									/>
								</div>
							</Popover.Dialog>
						</Popover.Content>
					</Popover>
				)}
			</header>
			{error && detail && ((syncPending && loadError) || presentError(error).kind !== "connection") && (
				<ErrorNotice message={error} onRetry={() => void refresh()} />
			)}
			<div className="chat-message-surface">
				{detail ? (
					<div
						key={detail.id}
						className="chat-loaded"
						data-session-id={detail.id}
						data-snapshot-entered={
							entrance.current?.snapshot || (!loadedDetail && outgoing.length > 0) || undefined
						}
						data-linear-text-enter={
							linearEntering &&
							!firstTurnEntering &&
							!entrance.current?.snapshot &&
							!detail.running &&
							!streaming &&
							outgoing.length === 0
								? "true"
								: undefined
						}
					>
						<Conversation
							id={detail.id}
							entries={entries}
							outgoing={delivery.outgoing}
							requests={detail.bitlocker?.requests ?? EMPTY_REQUESTS}
							runbookExecutions={detail.runbookExecutions}
							deprecatedRunbooks={detail.deprecatedRunbooks}
							onRunbookExecution={example ? undefined : recordRunbookExecution}
							streaming={streaming}
							running={runningNow}
							autoRetry={detail.autoRetry ?? null}
							actionBusy={sessionMutationBusy}
							summarizing={summarizing}
							compacting={compacting}
							locate={locateRequest}
							refresh={refresh}
							onCancelSummary={cancelSummary}
							onFork={example ? NOOP_FORK : handleConversationFork}
							onRetryTurn={example ? undefined : retryUserTurn}
							onNotice={showSuccess}
						/>
					</div>
				) : (
					<div className="chat-empty">
						{example ? (
							"此会话暂无对话示例。"
						) : error ? (
							<ErrorNotice message={error} onRetry={() => void refresh()} />
						) : (
							<output className="session-pending" aria-label="会话加载中" />
						)}
					</div>
				)}
			</div>
			<div ref={composerAreaRef} className="chat-composer-area">
				{detail?.ui.map((question) => (
					<QuestionPanel key={question.requestId} id={detail.id} question={question} refresh={refresh} />
				))}
				{detail && (
					<QueuePanel
						id={detail.id}
						queue={detail.queue}
						suppressedIds={delivery.suppressedIds}
						disabled={sessionMutationBusy}
						refresh={refresh}
					/>
				)}
				<Composer
					key={sessionId}
					sessionId={sessionId}
					busy={turnActionBusy || syncPending}
					onSubmittingChange={handleComposerSubmittingChange}
					queueActive={!example && queued}
					contextUsage={detail?.contextUsage}
					running={runningNow}
					summaryTag={choice?.mode === "custom" ? { label: summaryTagText, onCancel: clearChoice } : undefined}
					onSummary={
						choice?.mode === "custom"
							? async (instructions) => {
									return (await runSummary(choice.entryId, instructions)) && clearChoice();
								}
							: undefined
					}
					onSend={example ? undefined : send}
					onStop={example ? undefined : stop}
					onCommand={example ? undefined : command}
					onFork={example ? undefined : () => void forkDirectly()}
				/>
			</div>
		</main>
	);
}
