import { useCallback, useEffect, useRef, useState } from "react";
import { apiJson } from "../data/api";
import { subscribeChannelMode, subscribeGlobalEvents, subscribeSessionEvents } from "../data/event-stream";
import type { SessionTotalsSummary } from "../data/insights-api";

type ContextUsageSource = "exact" | "hybrid" | "estimated";

interface ContextBreakdown {
	system: number;
	toolDefinitions?: number;
	messages: number;
	thinking?: number;
	toolCalls?: number;
	toolResults: number;
	skills?: number;
	hooks?: number;
	compactionSummary: number;
	branchSummary: number;
	streamingDelta: number;
}

export interface SessionContextUsage {
	tokens: number | null;
	contextWindow: number;
	percent: number | null;
	source?: ContextUsageSource;
	streamingDeltaTokens?: number;
	breakdown?: ContextBreakdown;
}

interface SessionUsageTokens {
	input: number;
	output: number;
	cacheRead: number;
	cacheWrite: number;
	total: number;
}

interface SessionUsageSummary {
	scope?: string;
	sourceEntryId?: string | null;
	tokens: SessionUsageTokens;
	cacheHitRate: number | null;
}

export interface SessionUsagePayload {
	revision?: number;
	sessionId: string;
	leafId: string | null;
	contextUsage: SessionContextUsage | null;
	usage: SessionUsageSummary | null;
	sessionTotals?: SessionTotalsSummary | null;
}

/** 实时跟踪当前会话上下文与用量：优先接收 SSE 直推的 context_usage_updated，按 revision 防乱序，冷启动与重连走 /usage 兜底。 */
export function useSessionUsage(sessionId: string | undefined, enabled: boolean) {
	const [payload, setPayload] = useState<SessionUsagePayload | null>(null);
	const subscription = useRef<{ id: string; refresh: () => void } | null>(null);

	useEffect(() => {
		setPayload(null);
		if (!sessionId || !enabled) return;
		let controller: AbortController | undefined;
		let timer: number | undefined;
		let latestRevision = 0;
		let latestTotalsRevision = 0;
		// 严格区分字段缺失(undefined)、明确空根(null)与具名叶(string)，避免把空根当通配符（R4-P1-03）。
		let latestLeaf: string | null | undefined;
		let totalsLeaf: string | null | undefined;

		const applyIfFresh = (incoming: SessionUsagePayload & { hasLeafId?: boolean }, fromHttp: boolean) => {
			if (incoming.sessionId !== sessionId) return;
			const rev = typeof incoming.revision === "number" ? incoming.revision : 0;
			const hasLeaf = incoming.hasLeafId !== false;
			const incomingLeaf: string | null | undefined = hasLeaf ? (incoming.leafId ?? null) : undefined;
			const acceptLive = rev === 0 || rev >= latestRevision;
			const hasTotals = incoming.sessionTotals !== undefined;
			const leafChanged = acceptLive && hasLeaf && latestLeaf !== undefined && incomingLeaf !== latestLeaf;
			const nextLeaf: string | null | undefined = acceptLive ? (hasLeaf ? incomingLeaf : latestLeaf) : latestLeaf;
			const totalsMatchTargetLeaf =
				incomingLeaf === undefined || nextLeaf === undefined || incomingLeaf === nextLeaf;
			const acceptTotals =
				fromHttp && hasTotals && totalsMatchTargetLeaf && (rev === 0 || rev >= latestTotalsRevision);

			if (!acceptLive && !acceptTotals) return;
			if (acceptLive) {
				if (rev > latestRevision) latestRevision = rev;
				if (hasLeaf) latestLeaf = incomingLeaf;
				if (leafChanged) {
					latestTotalsRevision = 0;
					totalsLeaf = undefined;
				}
			}
			if (acceptTotals) {
				if (rev > latestTotalsRevision) latestTotalsRevision = rev;
				totalsLeaf = nextLeaf;
			}
			const keepExistingTotals =
				!hasTotals && !leafChanged && totalsLeaf !== undefined && nextLeaf !== undefined && totalsLeaf === nextLeaf;

			setPayload((prev) => {
				if (!acceptLive) {
					if (!prev || !acceptTotals) return prev;
					return {
						...prev,
						sessionTotals: incoming.sessionTotals,
					};
				}
				const nextTotals = acceptTotals
					? incoming.sessionTotals
					: keepExistingTotals
						? prev?.sessionTotals
						: undefined;
				return {
					...incoming,
					leafId: (nextLeaf ?? null) as string | null,
					sessionTotals: nextTotals,
				};
			});

			// 在同步事件处理路径直接调度补拉，绝不在 React 状态更新函数内写标志位（R4-P1-03）。
			if (leafChanged && !fromHttp) {
				schedule();
			}
		};

		const refresh = () => {
			window.clearTimeout(timer);
			timer = undefined;
			controller?.abort();
			const request = new AbortController();
			controller = request;
			void apiJson<SessionUsagePayload>(`/api/sessions/${encodeURIComponent(sessionId)}/usage`, {
				signal: request.signal,
			})
				.then((data) => {
					if (!request.signal.aborted) applyIfFresh(data, true);
				})
				.catch(() => {
					/* 保留当前读数，等待下次触发或重连。 */
				});
		};
		const schedule = () => {
			timer ??= window.setTimeout(refresh, 60);
		};
		subscription.current = { id: sessionId, refresh };
		refresh();
		let sawGlobalError = false;
		let sawSessionError = false;
		const stopMode = subscribeChannelMode((mode) => {
			if (mode === "app_active") {
				sawGlobalError = true;
				sawSessionError = true;
			}
		});
		const stopGlobal = subscribeGlobalEvents((name, event) => {
			if (name === "error") {
				sawGlobalError = true;
				return;
			}
			if (name === "open") {
				if (sawGlobalError) {
					sawGlobalError = false;
					schedule();
				}
				return;
			}
			if (name === "reset") {
				sawGlobalError = false;
				latestRevision = 0;
				latestTotalsRevision = 0;
				totalsLeaf = undefined;
				schedule();
				return;
			}
			if (name !== "state") return;
			try {
				const change = JSON.parse(event?.data ?? "null");
				if (change?.type === "usage_changed" && change.sessionId === sessionId) schedule();
			} catch {
				/* 忽略格式异常的全局事件。 */
			}
		});
		const session = subscribeSessionEvents(sessionId, (name, data) => {
			if (name === "error") {
				sawSessionError = true;
				return;
			}
			if (name === "open") {
				if (sawSessionError) {
					sawSessionError = false;
					schedule();
				}
				return;
			}
			if (name === "reset") {
				sawSessionError = false;
				latestRevision = 0;
				latestTotalsRevision = 0;
				totalsLeaf = undefined;
				schedule();
				return;
			}
			if (name !== "session") return;
			try {
				const change = JSON.parse(data ?? "null");
				if (change?.type === "context_usage_updated") {
					const hasLeafId = Object.hasOwn(change, "leafId");
					applyIfFresh(
						{
							revision: typeof change.revision === "number" ? change.revision : 0,
							sessionId: typeof change.sessionId === "string" ? change.sessionId : sessionId,
							leafId: typeof change.leafId === "string" && change.leafId.length > 0 ? change.leafId : null,
							hasLeafId,
							contextUsage: (change.contextUsage as SessionContextUsage | null) ?? null,
							usage: (change.usage as SessionUsageSummary | null) ?? null,
						},
						false,
					);
					return;
				}
				if (change?.type === "entry_appended") {
					const entryId =
						typeof change.entry?.id === "string" && change.entry.id.length > 0 ? change.entry.id : null;
					const parentId =
						typeof change.entry?.parentId === "string" && change.entry.parentId.length > 0
							? change.entry.parentId
							: null;
					if (entryId) {
						// 若追加的条目父节点并非当前叶，说明发生切分支，立刻失效旧分支累计并补拉（R4-P1-03）。
						if (latestLeaf !== undefined && parentId !== latestLeaf) {
							latestTotalsRevision = 0;
							totalsLeaf = undefined;
							setPayload((prev) => (prev ? { ...prev, leafId: entryId, sessionTotals: undefined } : prev));
							schedule();
						}
						latestLeaf = entryId;
					}
					return;
				}
				if (
					change?.type === "compaction_end" ||
					change?.type === "session_tree" ||
					(change?.type === "message_end" && change.message?.role === "assistant") ||
					change?.type === "turn_end" ||
					change?.type === "agent_end"
				) {
					schedule();
				}
			} catch {
				schedule();
			}
		});
		return () => {
			subscription.current = null;
			stopMode();
			stopGlobal();
			session.close();
			window.clearTimeout(timer);
			controller?.abort();
		};
	}, [sessionId, enabled]);

	const refresh = useCallback(() => {
		const current = subscription.current;
		if (enabled && current && current.id === sessionId) current.refresh();
	}, [sessionId, enabled]);

	return { payload: enabled && payload?.sessionId === sessionId ? payload : null, refresh };
}
