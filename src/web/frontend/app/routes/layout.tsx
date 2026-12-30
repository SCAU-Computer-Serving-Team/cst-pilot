import { CheckCircle2, CircleAlert, Globe, PanelLeft } from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Outlet, useLocation, useNavigate, useSearchParams, useViewTransitionState } from "react-router";
import { AccountProvider } from "../account/use-account";
import { type CaptureNoticeAction, FloatingCaptureProvider } from "../capture/floating-capture-context";
import { collectTitleWordEndIndices, splitStreamTokens } from "../conversation/stream-word-tokens";
import { apiJson, sessionPath } from "../data/api";
import { MessageOutboxRecovery } from "../data/use-message-outbox";
import { type SessionDetail, useGlobalEvents } from "../data/web-state";
import { CommandPalette } from "../palette/command-palette";
import {
	extractActiveSessionId,
	insightsHrefForSession,
	type PaletteMode,
	type PaletteTarget,
	type RecentExportSummary,
	willPaletteTargetChangeRoute,
} from "../palette/palette-model";
import { BlueHour } from "../shell/blue-hour";
import { ConnectionStatus } from "../shell/connection-status";
import { focusableElements, resolveDialogTabTarget } from "../shell/dialog-focus";
import { captureFirstTurnHandoff, subscribeFirstTurnExit } from "../shell/first-turn-transition";
import { hasActiveBlockingModal, hasActiveBlockingPopover, resolveGlobalShellShortcut } from "../shell/input-shortcuts";
import { Notification, NotificationRegion } from "../shell/notification";
import {
	type AiRenameTarget,
	aiRenameSessions,
	createAiRenameScheduler,
	formatTitleFailureNotice,
	MAX_AI_RENAME_CONCURRENCY,
	sanitizeTitleFailureReason,
} from "../shell/session-ai-rename";
import { SessionsProvider, useWorkspaceSessions } from "../shell/sessions-context";
import { reconcileHardwareSamplingSessions } from "../shell/shader-gate";
import { BrandArcs, Sidebar } from "../shell/shell";
import { useSidebarMotion } from "../shell/sidebar-motion";
import { ActionTooltip } from "../shell/tooltip-group";
import { useDrawerGesture } from "../shell/use-drawer-gesture";
import { type PresenceState, usePresenceExit } from "../shell/use-presence-exit";
import { type AiRenameReveal, WorkspaceShellProvider } from "../shell/workspace-shell-context";

/** 侧栏折叠偏好：1 = 收起，0 = 展开；无记录时按窗口宽度定初值。 */
const SIDEBAR_KEY = "cst-ui-sidebar";
/** 窄屏（≤960px）全站侧栏统一转为浮层抽屉，避免设置页与工作台断点冲突。 */
const NARROW_QUERY = "(max-width: 960px)";

function useMediaQuery(query: string) {
	const [matches, setMatches] = useState(() => window.matchMedia(query).matches);
	useEffect(() => {
		const list = window.matchMedia(query);
		setMatches(list.matches);
		const onChange = () => setMatches(list.matches);
		list.addEventListener("change", onChange);
		return () => list.removeEventListener("change", onChange);
	}, [query]);
	return matches;
}

/** 通道待机全屏遮罩 + 居中 384px 卡片（对齐 cst-pilot-web.pen `sYHwZ` / `WO6NQ`）。 */
function ChannelStandbyOverlay({
	exiting,
	state,
	standaloneWeb,
	surfaceRef,
	onRefresh,
}: {
	exiting: boolean;
	state: PresenceState;
	standaloneWeb: boolean;
	surfaceRef: (node: HTMLElement | null) => void;
	onRefresh: () => Promise<void> | void;
}) {
	const cardRef = useRef<HTMLDivElement>(null);
	const actionRef = useRef<HTMLButtonElement>(null);
	const restoreTimerRef = useRef<number | null>(null);
	const [checking, setChecking] = useState(false);
	// 使用 useLayoutEffect 在关闭首帧同步撤销 Tab 限制并回焦，避免被动效果延迟拦截按键或错抢新浮层焦点。
	useLayoutEffect(() => {
		if (restoreTimerRef.current !== null) {
			window.clearTimeout(restoreTimerRef.current);
			restoreTimerRef.current = null;
		}
		if (exiting) return;
		const previous = document.activeElement;
		actionRef.current?.focus({ preventScroll: true });
		// 原生顶层 <dialog> 在同一提交中关闭时可能竞争焦点，下一任务兜底确保待机主按钮持焦。
		const focusTimer = window.setTimeout(() => {
			if (
				cardRef.current &&
				!cardRef.current.closest("[inert]") &&
				!cardRef.current.contains(document.activeElement)
			) {
				actionRef.current?.focus({ preventScroll: true });
			}
		}, 0);
		const onKeyDown = (event: KeyboardEvent) => {
			if (
				event.defaultPrevented ||
				event.key !== "Tab" ||
				event.ctrlKey ||
				event.altKey ||
				event.metaKey ||
				event.isComposing ||
				event.keyCode === 229 ||
				!cardRef.current ||
				cardRef.current.closest("[inert]")
			)
				return;
			const items = focusableElements(cardRef.current);
			const active =
				document.activeElement instanceof HTMLElement && cardRef.current.contains(document.activeElement)
					? document.activeElement
					: null;
			const target = resolveDialogTabTarget(items, active, event.shiftKey);
			if (!target) return;
			event.preventDefault();
			if (target === "dialog") cardRef.current.focus();
			else target.focus();
		};
		window.addEventListener("keydown", onKeyDown, true);
		return () => {
			window.clearTimeout(focusTimer);
			window.removeEventListener("keydown", onKeyDown, true);
			if (previous instanceof HTMLElement && previous !== document.body && previous.isConnected) {
				const restore = () => {
					restoreTimerRef.current = null;
					if (document.querySelector("dialog[open], .standby-scrim, .summary-scrim, .palette-scrim")) return;
					if (previous.isConnected && !previous.closest("[inert]")) {
						previous.focus({ preventScroll: true });
					}
				};
				restore();
				if (document.activeElement !== previous) {
					restoreTimerRef.current = window.setTimeout(restore, 0);
				}
			}
		};
	}, [exiting]);
	useEffect(() => {
		return () => {
			if (restoreTimerRef.current !== null) {
				window.clearTimeout(restoreTimerRef.current);
				restoreTimerRef.current = null;
			}
		};
	}, []);
	async function handleRefresh() {
		if (checking || exiting) return;
		setChecking(true);
		try {
			await onRefresh();
		} finally {
			setChecking(false);
		}
	}
	return (
		<div
			ref={surfaceRef}
			className="standby-layer"
			data-state={state}
			data-exiting={exiting ? "true" : undefined}
			inert={exiting || undefined}
			aria-hidden={exiting || undefined}
		>
			<div
				className={exiting ? "standby-backdrop tier-3-scrim" : "standby-scrim standby-backdrop tier-3-scrim"}
				aria-hidden="true"
			/>
			<div
				ref={cardRef}
				className="standby-card tier-3-dialog"
				role="alertdialog"
				aria-modal="true"
				aria-labelledby="channel-standby-title"
				aria-describedby="channel-standby-desc"
				tabIndex={exiting ? undefined : -1}
			>
				<div className="dialog-title-row dialog-title-row--info">
					<Globe size={16} aria-hidden="true" />
					<h2 id="channel-standby-title">{standaloneWeb ? "需要本机访问凭证" : "软件端正在使用中"}</h2>
				</div>
				<p id="channel-standby-desc">
					{standaloneWeb
						? "当前页面缺少有效访问会话，草稿已保留。请使用启动命令行输出的带票据地址重新打开 Web 界面。"
						: "Web 界面处于待机状态，草稿已保留。从软件端打开 Web 后可继续操作。"}
				</p>
				<div className="standby-actions">
					<button
						ref={actionRef}
						type="button"
						className="tier-1-btn-primary"
						disabled={checking || exiting}
						onClick={() => void handleRefresh()}
					>
						{checking ? "正在检查…" : "重新检查"}
					</button>
				</div>
			</div>
		</div>
	);
}

/** 工作台外壳：侧栏只挂载一次，路由切换时不再重建，避免会话列表闪空。 */
export default function WorkspaceLayout() {
	const { pathname } = useLocation();
	const [params] = useSearchParams();
	const preview = params.get("preview") === "1";
	const home = pathname === "/";
	const [startup, setStartup] = useState(true);
	// 离开首屏路径后不恢复启动标记，站内返回只使用页面转场。
	const startupPath = useRef<string | null>(pathname);
	if (startupPath.current !== pathname) startupPath.current = null;
	const initialPage = startupPath.current === pathname;
	useEffect(() => {
		if (!startup) return;
		if (window.location.hash === "#cst-web-start")
			window.history.replaceState(window.history.state, "", window.location.pathname + window.location.search);
		const timer = window.setTimeout(() => setStartup(false), 1200);
		return () => window.clearTimeout(timer);
	}, [startup]);
	const settings = pathname === "/settings" || pathname.startsWith("/settings/");
	const homeTransition = useViewTransitionState("/");
	const chatTransition = useViewTransitionState("/s/*");
	const accountTransition = useViewTransitionState("/account");
	const exportTransition = useViewTransitionState("/s/:sessionId/export");
	const settingsBoundary = settings && (homeTransition || chatTransition || accountTransition);
	const sessionTransition = chatTransition && !homeTransition && !settingsBoundary && !settings;
	const routeTransition = useViewTransitionState(pathname);
	// 同一路径固定一次入场策略，快照结束后不补播局部动效。
	const entry = useRef({ pathname, local: !routeTransition });
	if (entry.current.pathname !== pathname) entry.current = { pathname, local: !routeTransition };
	if (routeTransition || homeTransition) entry.current.local = false;
	const [settledHome, setSettledHome] = useState(home);
	const homeExit = homeTransition && settledHome;
	useEffect(() => {
		if (!homeTransition) setSettledHome(home);
	}, [home, homeTransition]);
	const narrow = useMediaQuery(NARROW_QUERY);
	const [collapsed, setCollapsed] = useState(() => {
		const stored = localStorage.getItem(SIDEBAR_KEY);
		if (stored) return stored === "1";
		return window.matchMedia(NARROW_QUERY).matches;
	});
	const motion = useSidebarMotion(collapsed);
	const captureMotion = motion.capture;
	const changeCollapsed = useCallback(
		(value: boolean, persist = true) => {
			captureMotion();
			setStartup(false);
			if (persist) {
				localStorage.setItem(SIDEBAR_KEY, value ? "1" : "0");
			}
			setCollapsed(value);
		},
		[captureMotion],
	);
	const overlayLayout = narrow;
	const overlay = overlayLayout && !collapsed;
	return (
		<SessionsProvider>
			<WorkspaceShell
				pathname={pathname}
				preview={preview}
				collapsed={collapsed}
				settings={settings}
				overlayLayout={overlayLayout}
				overlay={overlay}
				startup={startup}
				initialPage={initialPage}
				home={home}
				homeTransition={homeTransition}
				exportTransition={exportTransition}
				settingsBoundary={settingsBoundary}
				sessionTransition={sessionTransition}
				routeTransition={routeTransition}
				routeEntry={entry.current.local}
				homeExit={homeExit}
				motionRoot={motion.root}
				changeCollapsed={changeCollapsed}
			/>
		</SessionsProvider>
	);
}

const OVERLAY_ESC_GUARD =
	'dialog[open], .session-menu, .popover, [data-slot="popover-dialog"], .summary-scrim, .palette-scrim, .sidebar[data-managing]';

type ShellToast = {
	kind: "success" | "warning" | "danger";
	message: string;
	duration: number;
	key: number;
	action?: { label: string; to: string };
	actions?: CaptureNoticeAction[];
};

function WorkspaceShell({
	pathname,
	preview,
	collapsed,
	settings,
	overlayLayout,
	overlay,
	startup,
	initialPage,
	home,
	homeTransition,
	exportTransition,
	settingsBoundary,
	sessionTransition,
	routeTransition,
	routeEntry,
	homeExit,
	motionRoot,
	changeCollapsed,
}: {
	pathname: string;
	preview: boolean;
	collapsed: boolean;
	settings: boolean;
	overlayLayout: boolean;
	overlay: boolean;
	startup: boolean;
	initialPage: boolean;
	home: boolean;
	homeTransition: boolean;
	exportTransition: boolean;
	settingsBoundary: boolean;
	sessionTransition: boolean;
	routeTransition: boolean;
	routeEntry: boolean;
	homeExit: boolean;
	motionRoot: React.RefObject<HTMLDivElement | null>;
	changeCollapsed: (value: boolean, persist?: boolean) => void;
}) {
	const navigate = useNavigate();
	const sessionsState = useWorkspaceSessions();
	const sessionsRef = useRef(sessionsState.sessions);
	sessionsRef.current = sessionsState.sessions;
	const refreshSessions = sessionsState.refresh;
	const appActive = !preview && sessionsState.stage === "app_active";
	const activeChannel = !preview && !appActive;
	const appActiveRef = useRef(appActive);
	appActiveRef.current = appActive;
	const channelEpochRef = useRef(0);
	const prevAppActiveRef = useRef(appActive);
	if (prevAppActiveRef.current !== appActive) {
		prevAppActiveRef.current = appActive;
		channelEpochRef.current += 1;
	}
	const activeSessionId = useMemo(() => (preview ? undefined : extractActiveSessionId(pathname)), [pathname, preview]);
	const hasActiveSession = activeSessionId !== undefined;
	const lastWorkspacePathRef = useRef("/");
	if (!settings && pathname !== "/account" && pathname !== "/_export") {
		lastWorkspacePathRef.current = pathname;
	}
	const lastWorkspacePath = lastWorkspacePathRef.current;

	useEffect(() => {
		const runningIds = new Set(sessionsState.sessions.filter((row) => row.running).map((row) => row.id));
		reconcileHardwareSamplingSessions(runningIds);
	}, [sessionsState.sessions]);
	const sidebarRef = useRef<HTMLElement | null>(null);
	const backdropRef = useRef<HTMLDivElement | null>(null);
	const collapseButtonRef = useRef<HTMLButtonElement | null>(null);
	const expandButtonRef = useRef<HTMLButtonElement | null>(null);
	const restoreExpandFocusRef = useRef(false);
	const paletteReturnFocusRef = useRef<HTMLElement | null>(null);
	const paletteNavigatedRef = useRef(false);
	const prevPaletteOpenRef = useRef(false);
	const pendingStandbyForkRef = useRef<string | null>(null);
	const expandSidebar = useCallback(() => changeCollapsed(false, !overlayLayout), [changeCollapsed, overlayLayout]);
	const closeSidebar = useCallback(
		(restoreFocus: boolean) => {
			restoreExpandFocusRef.current = restoreFocus;
			changeCollapsed(true, !overlayLayout);
		},
		[changeCollapsed, overlayLayout],
	);

	// 全局双快捷面板（Ctrl+P / Ctrl+O）与全局快捷键状态。
	const [paletteMode, setPaletteMode] = useState<PaletteMode | null>(null);
	const dismissOverlayDrawer = useCallback(() => closeSidebar(true), [closeSidebar]);
	useDrawerGesture({
		active: overlay && !appActive && paletteMode === null,
		drawerRef: sidebarRef,
		backdropRef,
		onDismiss: dismissOverlayDrawer,
	});
	const [recentExports, setRecentExports] = useState<RecentExportSummary[]>([]);
	const [shellToast, setShellToast] = useState<ShellToast | null>(null);
	const compactBusyRef = useRef(false);
	const forkBusyRef = useRef(false);
	const exportOpenBusyRef = useRef(false);
	const aiRenameInFlightRef = useRef(new Map<string, number>());
	const aiRenameNextTokenRef = useRef(1);
	const [aiRenamingIds, setAiRenamingIds] = useState<ReadonlySet<string>>(() => new Set());
	const syncAiRenamingIds = useCallback(() => {
		if (!mountedRef.current) return;
		setAiRenamingIds(new Set(aiRenameInFlightRef.current.keys()));
	}, []);
	const [aiRenameReveals, setAiRenameReveals] = useState<ReadonlyMap<string, AiRenameReveal>>(() => new Map());
	const aiRenameRevealKeyRef = useRef(0);
	const revealTimersRef = useRef(new Map<string, number>());
	const [optimisticTitleEntries, setOptimisticTitleEntries] = useState<
		ReadonlyMap<string, { title: string; prevTitle: string }>
	>(() => new Map());
	const optimisticTitleEntriesRef = useRef(optimisticTitleEntries);
	optimisticTitleEntriesRef.current = optimisticTitleEntries;
	const aiRenameOptimisticTitles = useMemo<ReadonlyMap<string, string>>(() => {
		const map = new Map<string, string>();
		for (const [id, entry] of optimisticTitleEntries) {
			map.set(id, entry.title);
		}
		return map;
	}, [optimisticTitleEntries]);
	const recentManualRevealRef = useRef(new Map<string, string>());
	const prevSessionTitlesRef = useRef<Map<string, string> | null>(null);
	const clearAiRenameReveal = useCallback((sessionId: string) => {
		const timer = revealTimersRef.current.get(sessionId);
		if (timer !== undefined) {
			window.clearTimeout(timer);
			revealTimersRef.current.delete(sessionId);
		}
		setAiRenameReveals((current) => {
			if (!current.has(sessionId)) return current;
			const next = new Map(current);
			next.delete(sessionId);
			return next;
		});
	}, []);
	const triggerAiRenameReveal = useCallback(
		(sessionId: string, title: string) => {
			const trimmed = title.trim();
			if (!sessionId || !trimmed || !mountedRef.current) return;
			const existingTimer = revealTimersRef.current.get(sessionId);
			if (existingTimer !== undefined) {
				window.clearTimeout(existingTimer);
				revealTimersRef.current.delete(sessionId);
			}
			const key = ++aiRenameRevealKeyRef.current;
			setAiRenameReveals((current) => {
				const next = new Map(current);
				next.set(sessionId, { title: trimmed, key });
				return next;
			});
			const wordCount = collectTitleWordEndIndices(splitStreamTokens(trimmed)).length;
			const fallbackMs = Math.max(1500, wordCount * 48 + 700);
			const timer = window.setTimeout(() => {
				revealTimersRef.current.delete(sessionId);
				if (mountedRef.current) clearAiRenameReveal(sessionId);
			}, fallbackMs);
			revealTimersRef.current.set(sessionId, timer);
		},
		[clearAiRenameReveal],
	);
	const aiRenameSchedulerRef = useRef(createAiRenameScheduler(MAX_AI_RENAME_CONCURRENCY));
	const aiRenameAbortRef = useRef<AbortController | null>(null);
	const autoRenameFailBatchRef = useRef<{ count: number; expiresAt: number; keys: Set<string> }>({
		count: 0,
		expiresAt: 0,
		keys: new Set(),
	});
	const mountedRef = useRef(true);
	useEffect(() => {
		mountedRef.current = true;
		return () => {
			mountedRef.current = false;
			aiRenameAbortRef.current?.abort();
			aiRenameAbortRef.current = null;
			for (const timer of revealTimersRef.current.values()) {
				window.clearTimeout(timer);
			}
			revealTimersRef.current.clear();
		};
	}, []);
	const showShellToast = useCallback(
		(kind: ShellToast["kind"], message: string, duration = 2600, action?: ShellToast["action"]) => {
			setShellToast((current) => ({ kind, message, duration, action, key: (current?.key ?? 0) + 1 }));
		},
		[],
	);

	// 列表刷新后自动清理已落地的乐观标题，并检测首屏加载后的自动命名（空/「新对话」 -> 非空新标题）。
	useEffect(() => {
		const byId = new Map(sessionsState.sessions.map((row) => [row.id, (row.title ?? "").trim()]));
		const supersededIds: string[] = [];
		for (const [id, entry] of optimisticTitleEntriesRef.current) {
			const serverTitle = byId.get(id);
			if (
				serverTitle !== undefined &&
				serverTitle !== "" &&
				serverTitle !== entry.title &&
				serverTitle !== entry.prevTitle
			) {
				supersededIds.push(id);
			}
		}
		setOptimisticTitleEntries((current) => {
			if (!current.size) return current;
			let changed = false;
			const next = new Map(current);
			for (const [id, entry] of current) {
				const serverTitle = byId.get(id);
				if (
					serverTitle === undefined ||
					serverTitle === entry.title ||
					(serverTitle !== "" && serverTitle !== entry.prevTitle)
				) {
					next.delete(id);
					changed = true;
				}
			}
			return changed ? next : current;
		});
		for (const id of supersededIds) {
			clearAiRenameReveal(id);
		}
		// 若活跃揭示动画期间服务端标题已被手动改写为另一值，立即清除过期揭示动画。
		const prevTitlesSnapshot = prevSessionTitlesRef.current;
		if (prevTitlesSnapshot) {
			for (const [id, nextTitle] of byId) {
				const prevTitle = prevTitlesSnapshot.get(id);
				if (prevTitle !== undefined && nextTitle !== prevTitle) {
					setAiRenameReveals((current) => {
						const existing = current.get(id);
						if (!existing || existing.title === nextTitle) return current;
						const timer = revealTimersRef.current.get(id);
						if (timer !== undefined) {
							window.clearTimeout(timer);
							revealTimersRef.current.delete(id);
						}
						const next = new Map(current);
						next.delete(id);
						return next;
					});
				}
			}
		}

		if (preview || appActive || sessionsState.stage === "" || sessionsState.stage === "app_active") {
			prevSessionTitlesRef.current = null;
			return;
		}
		const nextTitles = byId;
		const prevTitles = prevSessionTitlesRef.current;
		prevSessionTitlesRef.current = nextTitles;
		if (!prevTitles) return;
		for (const [id, nextTitle] of nextTitles) {
			const prevTitle = prevTitles.get(id);
			if (
				prevTitle !== undefined &&
				(prevTitle === "" || prevTitle === "新对话") &&
				nextTitle !== "" &&
				nextTitle !== "新对话"
			) {
				if (recentManualRevealRef.current.get(id) === nextTitle) {
					recentManualRevealRef.current.delete(id);
				} else {
					triggerAiRenameReveal(id, nextTitle);
				}
			}
		}
	}, [appActive, clearAiRenameReveal, preview, sessionsState.sessions, sessionsState.stage, triggerAiRenameReveal]);

	const runAiRename = useCallback(
		(targets: readonly AiRenameTarget[]) => {
			if (preview || appActiveRef.current || !targets.length) return;
			const eligible: AiRenameTarget[] = [];
			const seen = new Set<string>();
			for (const target of targets) {
				if (!target.id || seen.has(target.id) || aiRenameInFlightRef.current.has(target.id)) continue;
				seen.add(target.id);
				eligible.push(target);
			}
			if (!eligible.length) {
				showShellToast("warning", "正在生成会话标题，请稍候", 2400);
				return;
			}
			const batchToken = aiRenameNextTokenRef.current++;
			for (const item of eligible) aiRenameInFlightRef.current.set(item.id, batchToken);
			syncAiRenamingIds();
			const originEpoch = channelEpochRef.current;
			if (!aiRenameAbortRef.current || aiRenameAbortRef.current.signal.aborted) {
				aiRenameAbortRef.current = new AbortController();
			}
			const signal = aiRenameAbortRef.current.signal;
			void (async () => {
				try {
					const result = await aiRenameSessions(eligible, {
						concurrency: MAX_AI_RENAME_CONCURRENCY,
						signal,
						scheduler: aiRenameSchedulerRef.current,
						onItemSuccess: (item) => {
							if (mountedRef.current && !appActiveRef.current && channelEpochRef.current === originEpoch) {
								const nextTitle = item.name?.trim();
								if (nextTitle) {
									const prevTitle =
										sessionsRef.current.find((row) => row.id === item.id)?.title?.trim() ?? item.title.trim();
									setOptimisticTitleEntries((current) => {
										const next = new Map(current);
										next.set(item.id, { title: nextTitle, prevTitle });
										return next;
									});
									recentManualRevealRef.current.set(item.id, nextTitle);
									triggerAiRenameReveal(item.id, nextTitle);
								}
								void refreshSessions();
							}
						},
						onItemSettled: (id) => {
							if (aiRenameInFlightRef.current.get(id) === batchToken) {
								aiRenameInFlightRef.current.delete(id);
								syncAiRenamingIds();
							}
						},
					});
					if (
						result.failed.length > 0 &&
						mountedRef.current &&
						!appActiveRef.current &&
						channelEpochRef.current === originEpoch
					) {
						showShellToast(
							"danger",
							formatTitleFailureNotice({
								kind: eligible.length > 1 ? "manual_batch" : "manual_single",
								succeededCount: result.succeeded.length,
								items: result.failed.map((item) => ({
									sessionId: item.id,
									title: item.title,
									reason: item.reason,
								})),
							}),
							4500,
						);
					}
				} finally {
					let changed = false;
					for (const item of eligible) {
						if (aiRenameInFlightRef.current.get(item.id) === batchToken) {
							aiRenameInFlightRef.current.delete(item.id);
							changed = true;
						}
					}
					if (changed) syncAiRenamingIds();
				}
			})();
		},
		[preview, refreshSessions, showShellToast, syncAiRenamingIds, triggerAiRenameReveal],
	);

	const shellContext = useMemo(
		() => ({
			collapsed,
			overlay,
			appActive,
			lastWorkspacePath,
			expandSidebar,
			expandButtonRef,
			runAiRename,
			aiRenamingIds,
			aiRenameReveals,
			clearAiRenameReveal,
			aiRenameOptimisticTitles,
		}),
		[
			collapsed,
			overlay,
			appActive,
			lastWorkspacePath,
			expandSidebar,
			runAiRename,
			aiRenamingIds,
			aiRenameReveals,
			clearAiRenameReveal,
			aiRenameOptimisticTitles,
		],
	);

	useEffect(() => {
		if (appActive) {
			aiRenameAbortRef.current?.abort();
			aiRenameAbortRef.current = null;
			if (aiRenameInFlightRef.current.size > 0) {
				aiRenameInFlightRef.current.clear();
				setAiRenamingIds(new Set());
			}
			for (const timer of revealTimersRef.current.values()) {
				window.clearTimeout(timer);
			}
			revealTimersRef.current.clear();
			setAiRenameReveals((current) => (current.size ? new Map() : current));
			setOptimisticTitleEntries((current) => (current.size ? new Map() : current));
			recentManualRevealRef.current.clear();
			prevSessionTitlesRef.current = null;
			setPaletteMode(null);
			autoRenameFailBatchRef.current.count = 0;
			autoRenameFailBatchRef.current.expiresAt = 0;
			autoRenameFailBatchRef.current.keys.clear();
			return;
		}
		if (pendingStandbyForkRef.current) {
			const dest = pendingStandbyForkRef.current;
			pendingStandbyForkRef.current = null;
			showShellToast("success", "已创建分支会话", 5000, { label: "打开分支会话", to: dest });
		}
	}, [appActive, showShellToast]);

	useGlobalEvents((name, event) => {
		if (name !== "state" || appActiveRef.current) return;
		try {
			const payload = JSON.parse(event?.data ?? "null");
			if (payload?.type !== "title_generation_failed") return;
			// 全局 SSE 仅消费自动命名失败事件，手动触发错误由写接口返回值直接呈递。
			if (payload.automatic !== true) return;
			const sessionId = typeof payload.sessionId === "string" ? payload.sessionId : "";
			const title =
				typeof payload.title === "string" && payload.title.trim()
					? payload.title.trim()
					: sessionsRef.current.find((row) => row.id === sessionId)?.title?.trim() || "新对话";
			const reason = sanitizeTitleFailureReason(
				typeof payload.reason === "string" ? payload.reason : "",
				"自动生成会话标题失败，请稍后重试。",
			);
			// Q6：后台自动命名失败降级为顶部通知，短窗口内连续失败做合并计数。
			const now = Date.now();
			const batch = autoRenameFailBatchRef.current;
			if (now > batch.expiresAt) {
				batch.count = 0;
				batch.keys.clear();
			}
			const dedupKey = sessionId || `${title}:${reason}`;
			if (!batch.keys.has(dedupKey)) {
				batch.keys.add(dedupKey);
				batch.count += 1;
			}
			batch.expiresAt = now + 4500;
			const items = Array.from({ length: batch.count }, () => ({ sessionId, title, reason }));
			showShellToast("warning", formatTitleFailureNotice({ kind: "automatic", succeededCount: 0, items }), 4500);
		} catch {
			/* 忽略与标题生成无关的事件负载。 */
		}
	}, activeChannel);

	// 快捷面板实际由开转关时由外壳统一归还打开前焦点，避免开发模式 StrictMode 重复清理丢失原触发元素。
	useEffect(() => {
		const isOpen = paletteMode !== null && !appActive;
		const wasOpen = prevPaletteOpenRef.current;
		prevPaletteOpenRef.current = isOpen;
		if (!wasOpen || isOpen) return;
		const target = paletteReturnFocusRef.current;
		const navigated = paletteNavigatedRef.current;
		paletteReturnFocusRef.current = null;
		paletteNavigatedRef.current = false;
		if (navigated || appActive || !target || target === document.body || !target.isConnected) return;
		const restore = () => {
			if (document.querySelector(".standby-scrim")) return;
			if (target.isConnected && !target.closest("[inert]")) {
				target.focus({ preventScroll: true });
			}
		};
		restore();
		if (document.activeElement !== target) window.setTimeout(restore, 0);
	}, [paletteMode, appActive]);

	useEffect(() => {
		if (paletteMode !== "quick_open" || !activeChannel) return;
		const controller = new AbortController();
		void apiJson<{ exports?: RecentExportSummary[] }>("/api/exports/recent?limit=20", { signal: controller.signal })
			.then((data) => {
				if (!controller.signal.aborted && Array.isArray(data?.exports)) {
					setRecentExports(data.exports);
				}
			})
			.catch(() => {
				/* 离线或暂无导出记录时保持当前列表，不阻断会话快速切换。 */
			});
		return () => controller.abort();
	}, [paletteMode, activeChannel]);

	const globalShortcutStateRef = useRef({
		activeChannel,
		paletteMode,
		collapsed,
		overlay,
		changeCollapsed,
		closeSidebar,
		navigate,
	});
	globalShortcutStateRef.current = {
		activeChannel,
		paletteMode,
		collapsed,
		overlay,
		changeCollapsed,
		closeSidebar,
		navigate,
	};

	// 常驻 window 捕获阶段监听：在页面激活期间永不随路由或面板开关卸载重绑，独立于当前焦点元素。
	useLayoutEffect(() => {
		const onGlobalKeyDown = (event: KeyboardEvent) => {
			const state = globalShortcutStateRef.current;
			if (!state.activeChannel) return;
			const action = resolveGlobalShellShortcut(event);
			if (!action) return;
			if (hasActiveBlockingModal(document)) return;
			if (state.paletteMode === null && hasActiveBlockingPopover(document)) return;

			if (action === "palette_commands" || action === "palette_quick_open") {
				event.preventDefault();
				event.stopPropagation();
				if (!event.repeat) {
					if (state.paletteMode === null) {
						paletteNavigatedRef.current = false;
						paletteReturnFocusRef.current =
							document.activeElement instanceof HTMLElement && document.activeElement !== document.body
								? document.activeElement
								: null;
					}
					const nextMode: PaletteMode = action === "palette_commands" ? "commands" : "quick_open";
					setPaletteMode((current) => (current === nextMode ? null : nextMode));
				}
				return;
			}

			if (state.paletteMode !== null) return;
			event.preventDefault();
			event.stopPropagation();
			if (event.repeat) return;

			if (action === "toggle_sidebar") {
				if (!state.collapsed && state.overlay) state.closeSidebar(true);
				else state.changeCollapsed(!state.collapsed);
				return;
			}
			if (action === "open_settings") {
				if (state.overlay) state.closeSidebar(false);
				state.navigate("/settings", { viewTransition: true, state: { enterSettingsFromKbd: true } });
				return;
			}
			if (action === "new_session") {
				if (state.overlay) state.closeSidebar(false);
				state.navigate("/", { viewTransition: true });
			}
		};
		window.addEventListener("keydown", onGlobalKeyDown, true);
		return () => window.removeEventListener("keydown", onGlobalKeyDown, true);
	}, []);

	const executePaletteTarget = useCallback(
		(target: PaletteTarget) => {
			paletteNavigatedRef.current = willPaletteTargetChangeRoute(target, pathname, activeSessionId);
			setPaletteMode(null);
			if (overlay && target.kind !== "toggle_sidebar") closeSidebar(false);
			switch (target.kind) {
				case "new_session":
					navigate("/", { viewTransition: true });
					return;
				case "open_insights":
					navigate(insightsHrefForSession(activeSessionId), { viewTransition: true });
					return;
				case "all_sessions":
					navigate("/sessions", { viewTransition: true });
					return;
				case "toggle_sidebar":
					if (!collapsed && overlay) closeSidebar(true);
					else changeCollapsed(!collapsed);
					return;
				case "open_settings":
					navigate("/settings", { viewTransition: true, state: { enterSettingsFromKbd: true } });
					return;
				case "open_session":
					navigate(`/s/${encodeURIComponent(target.sessionId)}`, { viewTransition: true });
					return;
				case "slash_export":
					if (activeSessionId)
						navigate(`/s/${encodeURIComponent(activeSessionId)}/export`, { viewTransition: true });
					return;
				case "slash_tree":
					if (activeSessionId)
						navigate(`/s/${encodeURIComponent(activeSessionId)}/tree`, { viewTransition: true });
					return;
				case "slash_compact": {
					if (!activeSessionId) return;
					if (compactBusyRef.current) {
						showShellToast("warning", "正在压缩上下文，请稍候", 2400);
						return;
					}
					const sid = activeSessionId;
					const originEpoch = channelEpochRef.current;
					compactBusyRef.current = true;
					void (async () => {
						try {
							await apiJson(sessionPath(sid, "/compact"), { method: "POST", body: { instructions: "" } });
							if (!mountedRef.current || appActiveRef.current || channelEpochRef.current !== originEpoch) return;
							const livePath = window.location.pathname;
							const expectedPath = `/s/${encodeURIComponent(sid)}`;
							if (extractActiveSessionId(livePath) === sid && livePath !== expectedPath) {
								navigate(expectedPath, { viewTransition: true });
							}
							showShellToast("success", "已完成上下文压缩", 2400);
						} catch (cause) {
							if (mountedRef.current && !appActiveRef.current && channelEpochRef.current === originEpoch) {
								showShellToast("danger", cause instanceof Error ? cause.message : "上下文压缩未完成", 4000);
							}
						} finally {
							compactBusyRef.current = false;
						}
					})();
					return;
				}
				case "slash_fork": {
					if (!activeSessionId) return;
					if (forkBusyRef.current) {
						showShellToast("warning", "正在创建分支会话，请稍候", 2400);
						return;
					}
					const sid = activeSessionId;
					const originPath = window.location.pathname;
					const originEpoch = channelEpochRef.current;
					forkBusyRef.current = true;
					void (async () => {
						try {
							const detail = await apiJson<SessionDetail>(sessionPath(sid));
							if (!mountedRef.current || appActiveRef.current || channelEpochRef.current !== originEpoch) return;
							if (detail.running) {
								showShellToast("warning", "请等待当前回复完成后再分支新会话。", 3200);
								return;
							}
							const targetEntryId = [...(detail.entries ?? [])]
								.reverse()
								.find(
									(entry) =>
										entry.id &&
										entry.message.role === "assistant" &&
										entry.message.stopReason != null &&
										entry.message.stopReason !== "toolUse",
								)?.id;
							if (!targetEntryId) {
								showShellToast("warning", "当前会话尚无可用于分支的已完成回复。", 3200);
								return;
							}
							const created = await apiJson<{ id: string }>(sessionPath(sid, "/fork"), {
								method: "POST",
								body: { entryId: targetEntryId },
							});
							if (!created?.id) throw new Error("后台未返回新会话 ID。");
							if (!mountedRef.current) return;
							const dest = `/s/${encodeURIComponent(created.id)}`;
							if (appActiveRef.current) {
								// 分支在待机期间创建成功：保留新分支地址，待恢复 Web 通道后通过通知提供入口。
								pendingStandbyForkRef.current = dest;
								return;
							}
							if (window.location.pathname === originPath && channelEpochRef.current === originEpoch) {
								navigate(dest, { state: { forkNotice: true } });
							} else {
								showShellToast("success", "已创建分支会话", 5000, { label: "打开分支会话", to: dest });
							}
						} catch (cause) {
							if (mountedRef.current && !appActiveRef.current && channelEpochRef.current === originEpoch) {
								showShellToast("danger", cause instanceof Error ? cause.message : "分支会话失败，请重试", 4500);
							}
						} finally {
							forkBusyRef.current = false;
						}
					})();
					return;
				}
				case "ai_rename": {
					if (!activeSessionId) return;
					const title = sessionsRef.current.find((row) => row.id === activeSessionId)?.title?.trim() || "新对话";
					runAiRename([{ id: activeSessionId, title }]);
					return;
				}
				case "open_export": {
					if (exportOpenBusyRef.current) return;
					const originEpoch = channelEpochRef.current;
					exportOpenBusyRef.current = true;
					void (async () => {
						try {
							await apiJson(`/api/exports/${encodeURIComponent(target.exportId)}/open`, {
								method: "POST",
								body: {},
							});
							if (mountedRef.current && !appActiveRef.current && channelEpochRef.current === originEpoch) {
								showShellToast("success", "已打开导出所在目录", 2400);
							}
						} catch (cause) {
							if (mountedRef.current && !appActiveRef.current && channelEpochRef.current === originEpoch) {
								showShellToast("danger", cause instanceof Error ? cause.message : "无法打开导出目录", 4000);
							}
						} finally {
							exportOpenBusyRef.current = false;
						}
					})();
				}
			}
		},
		[
			activeSessionId,
			collapsed,
			changeCollapsed,
			closeSidebar,
			navigate,
			overlay,
			pathname,
			runAiRename,
			showShellToast,
		],
	);

	// 窄屏浮层抽屉展开时将焦点移入收起钮并限制 Tab 在抽屉内循环；Esc 收起后归还至展开钮。
	useEffect(() => {
		if (!overlay || appActive || paletteMode !== null) return;
		const focusDrawer = () => {
			const drawer = sidebarRef.current;
			if (!drawer || drawer.contains(document.activeElement)) return;
			if (document.querySelector('dialog[open], .session-menu, .popover:not([data-exiting="true"])')) return;
			(collapseButtonRef.current ?? focusableElements(drawer)[0])?.focus({ preventScroll: true });
		};
		focusDrawer();
		const timer = window.setTimeout(focusDrawer, 0);
		const onTabCapture = (event: KeyboardEvent) => {
			if (
				event.key !== "Tab" ||
				event.ctrlKey ||
				event.altKey ||
				event.metaKey ||
				event.isComposing ||
				event.keyCode === 229
			)
				return;
			const drawer = sidebarRef.current;
			if (!drawer) return;
			if (
				document.querySelector(
					'dialog[open], .palette-scrim, .standby-scrim, .session-menu, .popover:not([data-exiting="true"]), [data-slot="popover-dialog"]',
				)
			) {
				return;
			}
			const items = focusableElements(drawer);
			const active =
				document.activeElement instanceof HTMLElement && drawer.contains(document.activeElement)
					? document.activeElement
					: null;
			const target = resolveDialogTabTarget(items, active, event.shiftKey);
			if (!target) return;
			event.preventDefault();
			if (target === "dialog") collapseButtonRef.current?.focus({ preventScroll: true });
			else target.focus({ preventScroll: true });
		};
		const onEscape = (event: KeyboardEvent) => {
			if (event.key !== "Escape" || event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
			if (document.querySelector(OVERLAY_ESC_GUARD)) return;
			event.preventDefault();
			closeSidebar(true);
		};
		window.addEventListener("keydown", onTabCapture, true);
		window.addEventListener("keydown", onEscape);
		return () => {
			window.clearTimeout(timer);
			window.removeEventListener("keydown", onTabCapture, true);
			window.removeEventListener("keydown", onEscape);
		};
	}, [overlay, appActive, paletteMode, closeSidebar]);

	useEffect(() => {
		if (!collapsed || !restoreExpandFocusRef.current) return;
		restoreExpandFocusRef.current = false;
		const focusExpand = () => {
			if (document.querySelector(".standby-scrim, .palette-scrim")) return;
			const btn = expandButtonRef.current;
			if (btn?.isConnected && !btn.closest("[inert]")) btn.focus({ preventScroll: true });
		};
		focusExpand();
		const timer = window.setTimeout(focusExpand, 0);
		return () => window.clearTimeout(timer);
	}, [collapsed]);

	const standbyPresence = usePresenceExit(appActive ? true : null);
	const [firstTurnExit, setFirstTurnExit] = useState<{
		key: number;
		sessionId: string;
		composerHeight: number;
	} | null>(null);
	useEffect(() => {
		let timer: number | null = null;
		const unsub = subscribeFirstTurnExit(({ sessionId, composerHeight }) => {
			if (timer !== null) window.clearTimeout(timer);
			setFirstTurnExit((prev) => ({ key: (prev?.key ?? 0) + 1, sessionId, composerHeight }));
			timer = window.setTimeout(() => {
				timer = null;
				setFirstTurnExit(null);
			}, 260);
		});
		return () => {
			unsub();
			if (timer !== null) window.clearTimeout(timer);
		};
	}, []);
	useEffect(() => {
		if (home) setFirstTurnExit(null);
	}, [home]);
	const showFirstTurnExit = !home && firstTurnExit !== null && activeSessionId === firstTurnExit.sessionId;
	const memoizedOutlet = useMemo(() => <Outlet />, []);

	return (
		<AccountProvider enabled={activeChannel}>
			<WorkspaceShellProvider value={shellContext}>
				<FloatingCaptureProvider
					onNotice={(message, kind, actions) =>
						setShellToast({
							kind,
							message,
							duration: actions?.length ? 8000 : kind === "success" ? 2600 : 3800,
							key: Date.now(),
							actions,
						})
					}
				>
					<NotificationRegion
						contentInset={collapsed || overlayLayout ? 0 : 248}
						hasHeader={!home}
						inert={overlay || appActive || paletteMode !== null}
					>
						{shellToast && (
							<Notification
								className="palette-toast"
								label={shellToast.message}
								kind={shellToast.kind}
								duration={shellToast.duration}
								lifetimeKey={shellToast.key}
								onDismiss={() => {
									autoRenameFailBatchRef.current.count = 0;
									autoRenameFailBatchRef.current.expiresAt = 0;
									autoRenameFailBatchRef.current.keys.clear();
									setShellToast(null);
								}}
							>
								{shellToast.kind === "success" ? (
									<CheckCircle2 size={16} aria-hidden="true" />
								) : (
									<CircleAlert size={16} aria-hidden="true" />
								)}
								<span className="notification-message">{shellToast.message}</span>
								{shellToast.action && (
									<button
										type="button"
										className="notice-action"
										onClick={() => {
											const dest = shellToast.action!.to;
											setShellToast(null);
											if (overlay) closeSidebar(false);
											navigate(dest, { viewTransition: true });
										}}
									>
										{shellToast.action.label}
									</button>
								)}
								{shellToast.actions?.map((act) => (
									<button
										key={act.label}
										type="button"
										className="notice-action"
										onClick={() => {
											if (act.dismissOnClick) setShellToast(null);
											act.onClick();
										}}
									>
										{act.label}
									</button>
								))}
							</Notification>
						)}
						<div
							ref={motionRoot}
							inert={appActive || paletteMode !== null}
							aria-hidden={appActive || paletteMode !== null || undefined}
							data-startup={(startup && initialPage && !homeTransition && !collapsed) || undefined}
							data-home-startup={(startup && initialPage && home && !homeTransition) || undefined}
							data-startup-origin={(initialPage && home) || undefined}
							data-export-transition={exportTransition || undefined}
							data-home-transition={homeTransition || undefined}
							data-settings-boundary={settingsBoundary || undefined}
							data-session-transition={sessionTransition || undefined}
							data-content-transition={(routeTransition && !homeTransition && !settingsBoundary) || undefined}
							data-route-entry={routeEntry || undefined}
							data-home-exit={homeExit || undefined}
							data-view-transitions={typeof document.startViewTransition === "function"}
							className={`app-layout ${home ? "home-layout" : "chat-layout"} ${settings ? "settings-layout" : ""} ${collapsed ? "sidebar-collapsed" : ""}`}
						>
							<div
								ref={backdropRef}
								className="sidebar-backdrop tier-3-scrim"
								data-open={overlay ? "true" : "false"}
								aria-hidden="true"
								onClick={() => closeSidebar(true)}
							/>
							<Sidebar
								preview={preview}
								startup={initialPage && !homeTransition && !collapsed}
								collapsed={collapsed}
								overlay={overlay}
								sidebarRef={sidebarRef}
								collapseButtonRef={collapseButtonRef}
								onCollapse={() => closeSidebar(overlay)}
								onNavigate={overlay ? () => closeSidebar(false) : undefined}
							/>
							{/* 仅主页无 44px 顶栏时保留左上角浮置展开钮（Q1Ljc / E5nOOw）；非主页统一内联至 44px 页头（MKlBE）。 */}
							{home && collapsed && (
								<ActionTooltip label="展开侧栏" placement="right">
									<button
										ref={expandButtonRef}
										type="button"
										className="sidebar-restore"
										aria-label="展开侧栏"
										onClick={expandSidebar}
									>
										<PanelLeft size={16} aria-hidden="true" />
									</button>
								</ActionTooltip>
							)}
							<div
								className="workspace-content"
								data-first-turn-exit={showFirstTurnExit ? "true" : undefined}
								inert={overlay || undefined}
								aria-hidden={overlay || undefined}
							>
								{(home || showFirstTurnExit) && (
									<div
										className="home-backdrop"
										data-first-turn-exiting={showFirstTurnExit ? "true" : undefined}
										aria-hidden="true"
									>
										<BlueHour kind="home" paused={appActive || showFirstTurnExit} />
									</div>
								)}
								{showFirstTurnExit && (
									<div key={firstTurnExit.key} className="home-first-turn-exit" aria-hidden="true">
										<div className="home-first-turn-overlay">
											<div className="home-center">
												<div className="home-greeting">
													<BrandArcs />
													<h1>我该如何协助您？</h1>
												</div>
												<div
													style={{
														height: `${Math.max(88, Math.round(firstTurnExit.composerHeight))}px`,
														width: "100%",
													}}
												/>
											</div>
											<span className="home-footnote">@cst-pilot</span>
										</div>
									</div>
								)}
								<ConnectionStatus enabled={activeChannel} />
								{activeChannel && (
									<MessageOutboxRecovery
										onBeforeHomeNavigate={(sessionId) => Boolean(captureFirstTurnHandoff(sessionId))}
									/>
								)}
								{memoizedOutlet}
							</div>
						</div>
						{paletteMode !== null && !appActive && (
							<CommandPalette
								mode={paletteMode}
								sessions={sessionsState.sessions}
								activeSessionId={activeSessionId}
								hasActiveSession={hasActiveSession}
								recentExports={recentExports}
								onExecute={executePaletteTarget}
								onDismiss={() => setPaletteMode(null)}
							/>
						)}
						{standbyPresence.mounted && (
							<ChannelStandbyOverlay
								exiting={standbyPresence.exiting}
								state={standbyPresence.state}
								standaloneWeb={sessionsState.standaloneWeb}
								surfaceRef={standbyPresence.surfaceRef}
								onRefresh={() => sessionsState.refresh()}
							/>
						)}
					</NotificationRegion>
				</FloatingCaptureProvider>
			</WorkspaceShellProvider>
		</AccountProvider>
	);
}
