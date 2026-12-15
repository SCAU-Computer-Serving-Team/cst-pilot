import type { InboxSnapshot } from "../data/web-state";

export function queuedIdsOf(queue: InboxSnapshot): string[] {
	return queue.items.filter((item) => item.status === "pending" && item.delivery === "queue").map((item) => item.id);
}

/**
 * Reconciles a pending user reorder intent against the latest confirmed queue snapshot.
 * Returns null if the intent no longer changes the confirmed order.
 */
export function reconcilePendingOrder(
	confirmed: InboxSnapshot,
	desiredIds: string[],
	suppressedIds?: ReadonlySet<string>,
): string[] | null {
	const currentIds = queuedIdsOf(confirmed);
	if (currentIds.length < 2) return null;
	const visible = currentIds.filter((id) => !suppressedIds?.has(id));
	const visibleSet = new Set(visible);
	const reordered = [...new Set([...desiredIds, ...visible].filter((id) => visibleSet.has(id)))];
	const order = reordered.values();
	const merged = currentIds.map((id) => (suppressedIds?.has(id) ? id : (order.next().value ?? id)));
	return merged.every((id, index) => id === currentIds[index]) ? null : merged;
}

/**
 * Accepts an incoming queue snapshot only when its version is at least the confirmed version.
 */
export function acceptNewerQueue(current: InboxSnapshot, incoming?: InboxSnapshot | null): InboxSnapshot {
	if (!incoming || typeof incoming.version !== "number") return current;
	return incoming.version >= current.version ? incoming : current;
}
