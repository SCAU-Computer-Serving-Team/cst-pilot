export const RECENT_SESSION_LIMIT = 20;

/** 归一化会话展示标题，兼容缺省或纯空白标题并回退为「新对话」。 */
export function displaySessionTitle(title?: string | null): string {
	return (title ?? "").trim() || "新对话";
}

export function orderedSessions<T extends { updatedAt?: string }>(sessions: readonly T[]): T[] {
	const timestamp = (value?: string) => {
		const time = Date.parse(value ?? "");
		return Number.isFinite(time) ? time : -Infinity;
	};
	return [...sessions].sort((a, b) => timestamp(b.updatedAt) - timestamp(a.updatedAt));
}

/**
 * 按更新时间倒序筛选侧栏最近会话（与桌面端 `filter_recent_sidebar_sessions` 对齐）：
 * 忽略大小写与首尾空白，空标题按「新对话」参与匹配，默认上限 20 条。
 */
export function filterRecentSessions<T extends { title?: string; updatedAt?: string }>(
	sessions: readonly T[],
	query: string,
	limit = RECENT_SESSION_LIMIT,
): T[] {
	const sorted = orderedSessions(sessions);
	const normalized = query.trim().toLowerCase();
	const matched = normalized
		? sorted.filter((session) => {
				const title = session.title?.trim() || "新对话";
				return title.toLowerCase().includes(normalized);
			})
		: sorted;
	return matched.slice(0, limit);
}

export function formatSessionRowTime(updatedAt?: string, now = new Date()): string {
	const time = Date.parse(updatedAt ?? "");
	if (!Number.isFinite(time)) return "";
	const date = new Date(time);
	const startOfToday = new Date(now);
	startOfToday.setHours(0, 0, 0, 0);
	const startOfYesterday = new Date(startOfToday);
	startOfYesterday.setDate(startOfYesterday.getDate() - 1);
	if (time >= startOfToday.getTime()) {
		return `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
	}
	if (time >= startOfYesterday.getTime()) {
		return "昨天";
	}
	const month = String(date.getMonth() + 1).padStart(2, "0");
	const day = String(date.getDate()).padStart(2, "0");
	if (date.getFullYear() === now.getFullYear()) {
		return `${month}/${day}`;
	}
	return `${date.getFullYear()}/${month}/${day}`;
}

export function groupSessions<T extends { updatedAt?: string }>(sessions: readonly T[], now = new Date()) {
	const start = new Date(now);
	start.setHours(0, 0, 0, 0);
	const week = new Date(start);
	week.setDate(week.getDate() - 6);
	const month = new Date(start);
	month.setDate(month.getDate() - 29);
	const groups: { id: string; label: string; sessions: T[] }[] = [
		{ id: "today", label: "今天", sessions: [] },
		{ id: "week", label: "最近一周", sessions: [] },
		{ id: "month", label: "最近一个月", sessions: [] },
		{ id: "earlier", label: "更早", sessions: [] },
	];
	for (const session of orderedSessions(sessions)) {
		const time = Date.parse(session.updatedAt ?? "");
		const index = time >= start.getTime() ? 0 : time >= week.getTime() ? 1 : time >= month.getTime() ? 2 : 3;
		groups[index].sessions.push(session);
	}
	return groups.filter((group) => group.sessions.length > 0);
}

export type CompletedUnreadSnapshot = {
	runningIds: ReadonlySet<string>;
	unreadIds: ReadonlySet<string>;
};

export function createCompletedUnreadSnapshot(): CompletedUnreadSnapshot {
	return { runningIds: new Set(), unreadIds: new Set() };
}

/** 仅匹配会话正文对话页 `/s/:id`，子页 `/tree`、`/export` 返回 null。 */
export function activeChatSessionIdFromPath(pathname: string): string | null {
	const match = /^\/s\/([^/]+)\/?$/.exec(pathname);
	if (!match) return null;
	try {
		return decodeURIComponent(match[1]);
	} catch {
		return match[1];
	}
}

function sameStringSet(a: ReadonlySet<string>, b: ReadonlySet<string>): boolean {
	if (a.size !== b.size) return false;
	for (const item of a) {
		if (!b.has(item)) return false;
	}
	return true;
}

/**
 * 同步后台完成未读集合（与桌面端 `CompletedUnreadTracker::reconcile` 对齐）：
 * - 非当前对话会话由 `running: true` 转为 `running: false` 时记入未读集合；
 * - 会话重新开始运行、切入其对话正文或被移除时立即清除未读标记。
 */
export function reconcileCompletedUnread(
	prev: CompletedUnreadSnapshot,
	sessions: readonly { id: string; running?: boolean }[],
	activeChatSessionId: string | null,
): CompletedUnreadSnapshot {
	const nextRunning = new Set<string>();
	const nextUnread = new Set<string>(prev.unreadIds);
	const present = new Set<string>();

	for (const session of sessions) {
		present.add(session.id);
		const isActiveChat = activeChatSessionId === session.id;
		if (session.running) {
			nextRunning.add(session.id);
			nextUnread.delete(session.id);
		} else if (isActiveChat) {
			nextUnread.delete(session.id);
		} else if (prev.runningIds.has(session.id)) {
			nextUnread.add(session.id);
		}
	}

	for (const id of nextUnread) {
		if (!present.has(id)) nextUnread.delete(id);
	}
	if (activeChatSessionId) {
		nextUnread.delete(activeChatSessionId);
	}

	if (sameStringSet(prev.runningIds, nextRunning) && sameStringSet(prev.unreadIds, nextUnread)) {
		return prev;
	}
	return { runningIds: nextRunning, unreadIds: nextUnread };
}

export function markCompletedSessionRead(prev: CompletedUnreadSnapshot, sessionId: string): CompletedUnreadSnapshot {
	if (!prev.unreadIds.has(sessionId)) return prev;
	const nextUnread = new Set(prev.unreadIds);
	nextUnread.delete(sessionId);
	return { runningIds: prev.runningIds, unreadIds: nextUnread };
}
