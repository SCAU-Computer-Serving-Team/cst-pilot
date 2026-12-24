import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { TreeNode } from "../tree/branch-tree";
import { apiJson, hasActiveForegroundRequests, runBackgroundRequest, waitForForegroundIdle } from "./api";
import { type BitLockerSnapshot, newestBitLocker } from "./bitlocker-state";
import type { AutoRetryState } from "./error-presenter";
import {
	type GlobalEventHandler,
	resumeEventStreamFromStandby,
	subscribeChannelMode,
	subscribeGlobalEvents,
	subscribeSessionEvents,
} from "./event-stream";
import { OptimisticSessionDeletion } from "./optimistic-session-deletion";
import { recentSessionIds, SessionDetailCache } from "./session-cache";
import { SessionDetailSync } from "./session-detail-sync";
import {
	applyCodemodeProgress,
	applyRetryLifecycleEvent,
	commitMessage,
	containsAssistant,
	isRetryLifecycleEvent,
} from "./session-stream";
import { StreamHealth } from "./stream-health";
import { StreamPacer } from "./stream-player";
import { scalarSpansToUtf16 } from "./text-spans";
import type { CapturedEnvContext, Message, RunbookExecution } from "./types";

export type { AutoRetryState } from "./error-presenter";
export type { ContentPart, Message, RunbookExecution } from "./types";
export type { GlobalEventHandler };

export type SessionRow = { id: string; title: string; updatedAt?: string; running: boolean };
/** /api/models 返回的模型条目：reasoning 标记是否支持思考强度。 */
export type Model = { id: string; provider: string; name: string; reasoning: boolean; thinkingLevels?: string[] };
export type QueueItem = {
	id: string;
	text: string;
	skill?: string;
	status: "pending" | "delivering" | "delivered" | "failed" | "cancelled";
	delivery: "direct" | "queue" | "steer";
	images: { id: string; mimeType: string; envContext?: CapturedEnvContext }[];
	sequence: number;
	uncertain?: boolean;
	error?: string;
};
export type InboxSnapshot = { version: number; paused: boolean; items: QueueItem[] };
export type Question = {
	requestId: string;
	kind: "select" | "confirm" | "input" | "editor";
	title: string;
	options?: string[];
	message?: string;
	prefill?: string;
};
export type SessionDetail = {
	id: string;
	streamingAssistant?: Message | null;
	bitlocker?: BitLockerSnapshot;
	messages: Message[];
	entries: { id: string; parentId?: string | null; message: Message }[];
	running: boolean;
	autoRetry?: AutoRetryState | null;
	contextUsage?: { tokens: number | null; contextWindow: number; percent: number | null } | null;
	queue: InboxSnapshot;
	ui: Question[];
	runbookExecutions?: RunbookExecution[];
	deprecatedRunbooks?: Record<string, string | null>;
	runbookExecAvailable?: boolean;
};

function upsertRunbookExecution(list: RunbookExecution[] | undefined, execution: RunbookExecution): RunbookExecution[] {
	const current = list ?? [];
	const idx = current.findIndex((item) => item.runId === execution.runId);
	if (idx >= 0) {
		if (execution.status === "running") {
			return current;
		}
		const copy = current.slice();
		copy[idx] = execution;
		return copy;
	}
	return [...current, execution];
}

function updateRunbookExecutionOutput(
	list: RunbookExecution[] | undefined,
	runId: string,
	output: string,
): RunbookExecution[] | undefined {
	if (!list?.length) return undefined;
	const idx = list.findIndex((item) => item.runId === runId);
	if (idx < 0 || list[idx].status !== "running") return undefined;
	const copy = list.slice();
	copy[idx] = { ...copy[idx], output };
	return copy;
}

const sessionDetails = new SessionDetailCache(
	(id, options) => {
		const read = () =>
			apiJson<SessionDetail>(`/api/sessions/${encodeURIComponent(id)}`, {
				background: options?.background,
				signal: options
					? AbortSignal.any([options.signal, AbortSignal.timeout(15_000)])
					: AbortSignal.timeout(15_000),
			});
		return options?.background ? runBackgroundRequest(read) : read();
	},
	{
		capacity: 20,
		paceMs: 20,
		isForegroundBusy: hasActiveForegroundRequests,
		waitForForegroundIdle,
	},
);

export type SearchContentKind = "user" | "assistant" | "tool" | "summary";

export type SearchMatchSpan = { start: number; end: number };

export type TitleSearchMatch = {
	sessionId: string;
	title: string;
	updatedAt?: string;
	score: number;
};

type ContentSearchBestHit = {
	entryId: string;
	kind: SearchContentKind;
	snippet: string;
	onActiveBranch: boolean;
	branchLeafId?: string;
	spans: SearchMatchSpan[];
};

export type ContentSearchMatch = {
	sessionId: string;
	title: string;
	updatedAt?: string;
	hitCount: number;
	score: number;
	bestHit: ContentSearchBestHit;
};

export type SessionSearchResponse = {
	query: string;
	snapshotToken: string;
	titleMatches: TitleSearchMatch[];
	titleTotal: number;
	titleHasMore: boolean;
	contentMatches: ContentSearchMatch[];
	contentTotal: number;
	contentHasMore: boolean;
};

export function getCachedSessionDetails(): ReadonlyMap<string, SessionDetail> {
	return sessionDetails.snapshotDetails();
}

export function invalidateCachedSessionDetail(id: string): void {
	sessionDetails.remove(id);
}

/** 侧边栏悬停/聚焦时优先插队预取单个会话详情。 */
export function prefetchSessionDetail(id: string): void {
	void sessionDetails.prefetch(id);
}

export async function searchSessionsApi(
	params: {
		query: string;
		activeSessionId?: string;
		titleOffset?: number;
		titleLimit?: number;
		contentOffset?: number;
		contentLimit?: number;
		snapshotToken?: string;
	},
	signal?: AbortSignal,
): Promise<SessionSearchResponse> {
	const search = new URLSearchParams();
	search.set("q", params.query);
	if (params.activeSessionId) search.set("activeSessionId", params.activeSessionId);
	if (params.titleOffset !== undefined) search.set("titleOffset", String(params.titleOffset));
	if (params.titleLimit !== undefined) search.set("titleLimit", String(params.titleLimit));
	if (params.contentOffset !== undefined) search.set("contentOffset", String(params.contentOffset));
	if (params.contentLimit !== undefined) search.set("contentLimit", String(params.contentLimit));
	if (params.snapshotToken) search.set("snapshotToken", params.snapshotToken);
	const raw = await apiJson<SessionSearchResponse>(`/api/sessions/search?${search.toString()}`, { signal });
	return {
		...raw,
		contentMatches: raw.contentMatches.map((item) => ({
			...item,
			bestHit: {
				...item.bestHit,
				spans: scalarSpansToUtf16(item.bestHit.snippet, item.bestHit.spans ?? []),
			},
		})),
	};
}

type AppStatePayload = {
	sessions: SessionRow[];
	stage: string;
	channelMode?: string;
	desktopAttached?: boolean;
	elevated?: boolean;
	commands?: string[];
};

let knownSessions: readonly SessionRow[] = [];
let knownSessionsLoaded = false;
const knownSessionsListeners = new Set<() => void>();
let knownCommands: string[] | null = null;
const knownCommandsListeners = new Set<() => void>();
let knownElevated: boolean | undefined;
const knownElevatedListeners = new Set<() => void>();
let pendingAppState: Promise<AppStatePayload> | null = null;

function publishKnownSessions(rows: readonly SessionRow[]): void {
	knownSessions = rows;
	knownSessionsLoaded = true;
	for (const listener of knownSessionsListeners) listener();
}

function publishKnownCommands(commands: readonly string[]): void {
	knownCommands = [...commands];
	for (const listener of knownCommandsListeners) listener();
}

function publishKnownElevated(elevated: boolean | undefined): void {
	if (typeof elevated !== "boolean" || knownElevated === elevated) return;
	knownElevated = elevated;
	for (const listener of knownElevatedListeners) listener();
}

export function useServerElevated(): boolean | undefined {
	const [elevated, setElevated] = useState<boolean | undefined>(() => knownElevated);
	useEffect(() => {
		if (knownElevated !== undefined) setElevated(knownElevated);
		const sync = () => setElevated(knownElevated);
		knownElevatedListeners.add(sync);
		return () => {
			knownElevatedListeners.delete(sync);
		};
	}, []);
	return elevated;
}

function fetchAppState(forceFresh = false): Promise<AppStatePayload> {
	if (!forceFresh && pendingAppState) return pendingAppState;
	const request = apiJson<AppStatePayload>("/api/state").finally(() => {
		if (pendingAppState === request) pendingAppState = null;
	});
	pendingAppState = request;
	return request;
}

/** 共享斜杠命令列表：复用 `/api/state` 响应，避免输入框每次挂载重复请求。 */
export function useCommands(fallback: readonly string[]): string[] {
	const [commands, setCommands] = useState<string[] | null>(() => knownCommands);
	useEffect(() => {
		if (knownCommands !== null) setCommands(knownCommands);
		const sync = () => setCommands(knownCommands);
		knownCommandsListeners.add(sync);
		let active = true;
		if (knownCommands === null) {
			fetchAppState(false)
				.then((state) => {
					if (Array.isArray(state.commands)) {
						publishKnownCommands(state.commands);
					} else if (active) {
						setCommands([...fallback]);
					}
				})
				.catch(() => {
					if (active && knownCommands === null) setCommands([...fallback]);
				});
		}
		return () => {
			active = false;
			knownCommandsListeners.delete(sync);
		};
	}, [fallback]);
	return commands ?? [];
}

/** 订阅全局事件流：通过聚合流或单流回退分发；enabled 为 false 时不占连接。 */
export function useGlobalEvents(onEvent: GlobalEventHandler, enabled = true) {
	const handler = useRef(onEvent);
	handler.current = onEvent;
	useEffect(() => {
		if (!enabled) return;
		return subscribeGlobalEvents((name, event) => handler.current(name, event));
	}, [enabled]);
}

export function useSessions() {
	const [sessions, setSessions] = useState<SessionRow[]>([]);
	const [stage, setStage] = useState("");
	const [desktopAttached, setDesktopAttached] = useState(false);
	const [desktopAttachedKnown, setDesktopAttachedKnown] = useState(false);
	const [error, setError] = useState("");
	const currentRows = useRef<SessionRow[]>([]);
	const deletions = useRef(new OptimisticSessionDeletion());
	const preloaded = useRef(false);
	const sawStreamError = useRef(false);
	const updateRows = useCallback((rows: SessionRow[]) => {
		currentRows.current = rows;
		publishKnownSessions(rows);
		setSessions(rows);
	}, []);
	const requestSequence = useRef(0);
	const refreshTimer = useRef<number | undefined>(undefined);
	const runRefresh = useCallback(
		async (forceFresh: boolean) => {
			const sequence = ++requestSequence.current;
			try {
				const state = await fetchAppState(forceFresh);
				if (sequence !== requestSequence.current) return;
				if (Array.isArray(state.commands)) publishKnownCommands(state.commands);
				publishKnownElevated(state.elevated);
				const nextStage = state.channelMode === "app_active" ? "app_active" : state.stage;
				const rows = deletions.current.reconcile(state.sessions);
				updateRows(rows);
				if (nextStage !== "preview" && nextStage !== "app_active") {
					resumeEventStreamFromStandby();
					sessionDetails.reconcile(state.sessions);
					const runningIds = new Set(rows.filter((row) => row.running).map((row) => row.id));
					const topTen = recentSessionIds(rows);
					const preloadTargets = preloaded.current
						? topTen.filter((id) => !sessionDetails.isFresh(id) && !runningIds.has(id))
						: topTen;
					preloaded.current = true;
					if (preloadTargets.length > 0) {
						void sessionDetails.preload(preloadTargets);
					}
				}
				if (typeof state.desktopAttached === "boolean") {
					setDesktopAttached(state.desktopAttached);
					setDesktopAttachedKnown(true);
				}
				setStage(nextStage);
				setError("");
			} catch (cause) {
				if (sequence === requestSequence.current)
					setError(cause instanceof Error ? cause.message : "会话列表加载失败");
			}
		},
		[updateRows],
	);
	const refresh = useCallback(() => runRefresh(true), [runRefresh]);
	useEffect(() => {
		void runRefresh(false);
		const unsubMode = subscribeChannelMode((mode) => {
			if (mode === "app_active") {
				setStage("app_active");
				setError("");
			}
		});
		return () => {
			unsubMode();
			++requestSequence.current;
			window.clearTimeout(refreshTimer.current);
		};
	}, [runRefresh]);
	useGlobalEvents(
		(name, event) => {
			if (name === "error") {
				sawStreamError.current = true;
				setError("连接已断开，请确认 CST Pilot 服务仍在运行。");
				return;
			}
			if (name === "open") {
				setError("");
				if (!sawStreamError.current) {
					if (!stage) void runRefresh(false);
					return;
				}
				sawStreamError.current = false;
			} else if (name === "reset") {
				sawStreamError.current = false;
			} else if (name === "state") {
				try {
					const payload = JSON.parse(event?.data ?? "null");
					if (payload?.type === "channel_mode_changed") {
						if (payload.mode === "app_active") {
							setStage("app_active");
							setError("");
							return;
						}
						void refresh();
						return;
					}
					if (payload?.type !== "sessions_changed") return;
					if (typeof payload.sessionId === "string") sessionDetails.markStale(payload.sessionId);
				} catch {
					return;
				}
			}
			window.clearTimeout(refreshTimer.current);
			refreshTimer.current = window.setTimeout(() => {
				void refresh();
			}, 40);
		},
		stage !== "preview" && stage !== "app_active",
	);
	const beginDeletion = useCallback(
		(ids: readonly string[]) => {
			for (const id of ids) sessionDetails.remove(id);
			++requestSequence.current;
			updateRows(deletions.current.begin(currentRows.current, ids));
		},
		[updateRows],
	);
	const settleDeletion = useCallback(
		(deleted: readonly string[], failed: readonly string[]) => {
			++requestSequence.current;
			updateRows(deletions.current.settle(currentRows.current, deleted, failed));
		},
		[updateRows],
	);
	return {
		sessions,
		stage,
		desktopAttached,
		standaloneWeb: desktopAttachedKnown && !desktopAttached,
		error,
		refresh,
		beginDeletion,
		settleDeletion,
	};
}

export function useSessionTree(id: string | undefined) {
	const [data, setData] = useState<{ id: string; tree?: TreeNode[]; leafId: string | null; error: string }>();
	const refreshRef = useRef<{ id: string; run: () => Promise<void> } | null>(null);
	useEffect(() => {
		setData(undefined);
		if (!id) return;
		let controller: AbortController | undefined;
		const setError = (error: string) =>
			setData((current) => ({ id, leafId: null, ...(current?.id === id ? current : undefined), error }));
		let treeLoadFailed = false;
		const refresh = async () => {
			controller?.abort();
			const request = new AbortController();
			controller = request;
			try {
				const result = await apiJson<{ tree: TreeNode[]; leafId: string | null }>(
					`/api/sessions/${encodeURIComponent(id)}/tree`,
					{ signal: request.signal },
				);
				if (!request.signal.aborted) {
					treeLoadFailed = false;
					setData({ ...result, id, error: "" });
				}
			} catch (cause) {
				if (!request.signal.aborted) {
					treeLoadFailed = true;
					setError(cause instanceof Error ? cause.message : "无法读取分支树");
				}
			}
		};
		refreshRef.current = { id, run: refresh };
		void refresh();
		// message_end、agent_end、session_tree 常同帧到达：尾随去抖合并成一次拉取。
		let refreshTimer: number | undefined;
		const scheduleRefresh = () => {
			window.clearTimeout(refreshTimer);
			refreshTimer = window.setTimeout(() => {
				void refresh();
			}, 80);
		};
		let sawStreamError = false;
		const stopMode = subscribeChannelMode((mode) => {
			if (mode === "app_active") {
				sawStreamError = true;
			}
		});
		const sub = subscribeSessionEvents(id, (name, data) => {
			if (name === "open") {
				if (!treeLoadFailed) setError("");
				if (sawStreamError) {
					sawStreamError = false;
					void refresh();
				}
				return;
			}
			if (name === "session") {
				try {
					const change = JSON.parse(data ?? "null");
					if (["message_end", "agent_end", "session_tree", "compaction_end"].includes(change?.type))
						scheduleRefresh();
				} catch {
					scheduleRefresh();
				}
				return;
			}
			if (name === "reset") {
				sawStreamError = false;
				treeLoadFailed = false;
				void refresh();
				return;
			}
			if (name === "not_found") {
				treeLoadFailed = true;
				setError(data || "会话不存在");
				return;
			}
			if (name === "error") {
				sawStreamError = true;
				setError("事件流已断开，请确认 CST Pilot 服务仍在运行；恢复后页面会自动同步。");
			}
		});
		return () => {
			refreshRef.current = null;
			window.clearTimeout(refreshTimer);
			controller?.abort();
			stopMode();
			sub.close();
		};
	}, [id]);
	const refresh = useCallback(async () => {
		const current = refreshRef.current;
		if (current && current.id === id) await current.run();
	}, [id]);
	const current = data?.id === id ? data : undefined;
	return { tree: current?.tree, leafId: current?.leafId ?? null, error: current?.error ?? "", refresh };
}

/** 会话标题：直接订阅共享会话列表，仅在列表尚未载入时共用一次 `/api/state` 请求。 */
export function useSessionTitle(sessionId: string | undefined, initial: string, enabled = true) {
	const [title, setTitle] = useState(() => knownSessions.find((row) => row.id === sessionId)?.title ?? initial);
	useEffect(() => {
		if (!sessionId) {
			setTitle(initial);
			return;
		}
		const syncFromKnown = () => {
			const matched = knownSessions.find((row) => row.id === sessionId);
			if (matched) setTitle(matched.title);
			else if (knownSessionsLoaded) setTitle("新对话");
		};
		setTitle(knownSessions.find((row) => row.id === sessionId)?.title ?? initial);
		knownSessionsListeners.add(syncFromKnown);
		let active = true;
		if (enabled && !knownSessionsLoaded) {
			fetchAppState(false)
				.then((state) => {
					if (!active) return;
					if (!knownSessionsLoaded && Array.isArray(state.sessions)) {
						publishKnownSessions(state.sessions);
					}
					if (knownCommands === null && Array.isArray(state.commands)) {
						publishKnownCommands(state.commands);
					}
					syncFromKnown();
				})
				.catch(() => undefined);
		}
		return () => {
			active = false;
			knownSessionsListeners.delete(syncFromKnown);
		};
	}, [initial, sessionId, enabled]);
	return title;
}

export function useSessionDetail(id: string | undefined) {
	const activeId = useRef(id);
	activeId.current = id;
	const syncRef = useRef<{ id: string; sync: SessionDetailSync } | undefined>(undefined);
	const [detail, setDetail] = useState<SessionDetail | undefined>(() => sessionDetails.peek(id));
	const [streaming, setStreaming] = useState<Message>();
	const pacer = useMemo(() => new StreamPacer(setStreaming), []);
	const bitlockerState = useRef<BitLockerSnapshot>(detail?.bitlocker ?? { revision: -1, requests: [] });
	const [streamError, setStreamError] = useState("");
	const [loadError, setLoadError] = useState("");
	const [confirmedId, setConfirmedId] = useState<string>();
	const refresh = useCallback(async () => {
		const current = syncRef.current;
		if (current && current.id === id) await current.sync.refresh();
	}, [id]);
	useEffect(() => {
		const cached = sessionDetails.peek(id);
		const freshIdleHit = Boolean(id && cached && !cached.running && sessionDetails.isFresh(id));
		setConfirmedId(undefined);
		setDetail(cached);
		setStreaming(undefined);
		setStreamError("");
		setLoadError("");
		bitlockerState.current = cached?.bitlocker ?? { revision: -1, requests: [] };
		if (!id) return;

		const sync = new SessionDetailSync({
			load: (signal) => sessionDetails.load(id, true, { signal }),
			invalidateCache: () => sessionDetails.markStale(id, true),
			setSynchronized: (ready) => setConfirmedId(ready ? id : undefined),
			reportError: (cause) => {
				if (activeId.current === id) setLoadError(cause instanceof Error ? cause.message : "无法读取会话");
			},
			apply: (state) => {
				if (activeId.current !== id) return;
				bitlockerState.current = newestBitLocker(bitlockerState.current, state.bitlocker);
				const next = sessionDetails.put({ ...state, bitlocker: bitlockerState.current });
				setDetail(next);
				const live = next.streamingAssistant;
				if (next.running && live && !containsAssistant(next, live)) {
					pacer.restore(live);
				} else {
					if (!next.running) pacer.reset();
					setStreaming((message) =>
						next.running && message && !containsAssistant(next, message) ? message : undefined,
					);
				}
				setLoadError("");
			},
		});
		syncRef.current = { id, sync };
		// 新鲜空闲缓存可直接绘制；否则首屏同时发起读取和订阅。
		if (!freshIdleHit) void sync.refresh();
		let refreshTimer: number | undefined;
		const scheduleRefresh = () => {
			window.clearTimeout(refreshTimer);
			refreshTimer = window.setTimeout(() => {
				void sync.refresh();
			}, 80);
		};
		let sub: { close: () => void; reconnect: () => void } | undefined;
		const health = new StreamHealth(() => {
			disconnect();
			sub?.reconnect();
		});
		const disconnect = () => {
			health.stop();
			window.clearTimeout(refreshTimer);
			sync.disconnect();
			setLoadError("");
		};
		const stopMode = subscribeChannelMode((mode) => {
			if (mode === "app_active") disconnect();
		});
		sub = subscribeSessionEvents(id, (name, data) => {
			if (activeId.current !== id) return;
			if (name === "open") {
				health.pulse();
				setStreamError("");
				sync.open();
				return;
			}
			if (name === "heartbeat") {
				health.pulse();
				return;
			}
			if (name === "session") {
				health.pulse();
				try {
					const change = JSON.parse(data ?? "null");
					if (change.type === "session_tree" || change.type === "compaction_end") sync.invalidate();
					if (change.type === "message_update" && change.message?.role === "assistant")
						pacer.update(change.message);
					if (
						change.type === "message_end" &&
						["assistant", "user", "toolResult"].includes(change.message?.role)
					) {
						if (change.message.role === "assistant") pacer.reset();
						sync.supersede();
						setDetail((state) => {
							if (!state) return state;
							const committed = commitMessage(state, change.message);
							const next =
								change.message.role === "assistant" && change.message.stopReason !== "error"
									? { ...committed, autoRetry: null }
									: committed;
							sessionDetails.patch(next);
							return next;
						});
						if (change.message.role === "assistant") setStreaming(undefined);
					}
					if (isRetryLifecycleEvent(change)) {
						sync.supersede();
						const receivedAt = Date.now();
						setDetail((state) => {
							if (!state || state.id !== id) return state;
							const next = applyRetryLifecycleEvent(state, change, receivedAt);
							sessionDetails.patch(next);
							return next;
						});
					}
					if (change.type === "bitlocker_requests_changed") {
						bitlockerState.current = newestBitLocker(bitlockerState.current, change);
						setDetail((state) => (state ? { ...state, bitlocker: bitlockerState.current } : state));
					}
					if (change.type === "ui_requests")
						setDetail((state) => (state ? { ...state, ui: change.questions } : state));
					if (
						(change.type === "runbook_exec_start" || change.type === "runbook_exec_end") &&
						change.execution &&
						typeof change.execution.runId === "string"
					) {
						sync.supersede();
						const execution = change.execution as RunbookExecution;
						setDetail((state) => {
							if (!state) return state;
							const next = {
								...state,
								runbookExecutions: upsertRunbookExecution(state.runbookExecutions, execution),
							};
							sessionDetails.patch(next);
							return next;
						});
						scheduleRefresh();
					}
					if (
						change.type === "runbook_exec_update" &&
						typeof change.runId === "string" &&
						typeof change.output === "string"
					) {
						const runId = change.runId as string;
						const output = change.output as string;
						setDetail((state) => {
							if (!state) return state;
							const nextList = updateRunbookExecutionOutput(state.runbookExecutions, runId, output);
							if (!nextList) return state;
							const next = { ...state, runbookExecutions: nextList };
							sessionDetails.patch(next);
							return next;
						});
					}
					if (
						(change.type === "tool_execution_start" || change.type === "tool_execution_update") &&
						!change.parentToolCallId &&
						change.toolName === "codemode" &&
						typeof change.toolCallId === "string"
					) {
						sync.supersede();
						const startedAt = typeof change.startedAt === "number" ? change.startedAt : Date.now();
						setDetail((state) => {
							if (!state) return state;
							const next = applyCodemodeProgress(
								state,
								change.toolCallId,
								startedAt,
								change.partialResult?.details,
							);
							if (next !== state) sessionDetails.patch(next);
							return next;
						});
					}
					if (
						[
							"message_start",
							"message_end",
							"agent_end",
							"agent_start",
							"agent_settled",
							"auto_retry_start",
							"auto_retry_end",
							"session_tree",
							"compaction_end",
							"tool_execution_start",
							"tool_execution_end",
							"tool_execution_update",
						].includes(change.type)
					) {
						if (change.type === "agent_end") pacer.flush();
						scheduleRefresh();
					}
				} catch {
					scheduleRefresh();
				}
				return;
			}
			if (name === "queue") {
				health.pulse();
				try {
					const queue: InboxSnapshot | null = JSON.parse(data ?? "null");
					if (typeof queue?.version !== "number") throw new Error("队列版本无效");
					if (sessionDetails.applyQueue(id, queue)) {
						setDetail((state) => (state?.id === id ? { ...state, queue } : state));
					}
				} catch {
					void sync.refresh();
				}
				return;
			}
			if (name === "reset") {
				sessionDetails.resetQueue(id);
				sync.invalidate();
				health.pulse();
				pacer.reset();
				void sync.refresh();
				return;
			}
			if (name === "not_found") {
				disconnect();
				setStreamError(data || "会话不存在");
				return;
			}
			if (name === "error") {
				disconnect();
				setStreamError("事件流已断开，请确认 CST Pilot 服务仍在运行；恢复后页面会自动同步。");
			}
		});
		const onPageShow = (event: PageTransitionEvent) => {
			if (!event.persisted) return;
			disconnect();
			sub?.reconnect();
		};
		window.addEventListener("pageshow", onPageShow);
		return () => {
			window.removeEventListener("pageshow", onPageShow);
			syncRef.current = undefined;
			sync.dispose();
			pacer.reset();
			window.clearTimeout(refreshTimer);
			health.stop();
			stopMode();
			sub?.close();
			sub = undefined;
		};
	}, [id, pacer]);
	const recordRunbookExecution = useCallback(
		(execution: RunbookExecution) => {
			if (!id || activeId.current !== id) return;
			setDetail((state) => {
				if (!state || state.id !== id) return state;
				const next = {
					...state,
					runbookExecutions: upsertRunbookExecution(state.runbookExecutions, execution),
				};
				sessionDetails.patch(next);
				return next;
			});
			void refresh();
		},
		[id, refresh],
	);
	const currentDetail = detail?.id === id ? detail : sessionDetails.peek(id);
	return {
		detail: currentDetail,
		streaming: currentDetail ? streaming : undefined,
		synchronized: confirmedId !== undefined && confirmedId === id,
		error: loadError || streamError,
		loadError,
		refresh,
		setDetail,
		recordRunbookExecution,
	};
}
