import { useCallback, useEffect, useRef, useState } from "react";
import { apiJson } from "../data/api";
import { subscribeChannelMode, subscribeGlobalEvents, subscribeSessionEvents } from "../data/event-stream";

type ContextUsageSource = "exact" | "hybrid" | "estimated";

interface ContextBreakdown {
	system: number;
	messages: number;
	toolResults: number;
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
		let receivedDirectPush = false;

		const applyIfFresh = (incoming: SessionUsagePayload) => {
			if (incoming.sessionId !== sessionId) return;
			const rev = typeof incoming.revision === "number" ? incoming.revision : 0;
			if (rev > 0 && rev < latestRevision) return;
			if (rev > latestRevision) latestRevision = rev;
			setPayload(incoming);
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
					if (!request.signal.aborted) applyIfFresh(data);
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
				schedule();
				return;
			}
			if (name !== "session") return;
			try {
				const change = JSON.parse(data ?? "null");
				if (change?.type === "context_usage_updated") {
					receivedDirectPush = true;
					applyIfFresh({
						revision: typeof change.revision === "number" ? change.revision : 0,
						sessionId: typeof change.sessionId === "string" ? change.sessionId : sessionId,
						leafId: typeof change.leafId === "string" ? change.leafId : null,
						contextUsage: (change.contextUsage as SessionContextUsage | null) ?? null,
						usage: (change.usage as SessionUsageSummary | null) ?? null,
					});
					return;
				}
				if (
					!receivedDirectPush &&
					(change?.type === "compaction_end" ||
						change?.type === "session_tree" ||
						(change?.type === "message_end" && change.message?.role === "assistant") ||
						change?.type === "turn_end" ||
						change?.type === "agent_end")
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
